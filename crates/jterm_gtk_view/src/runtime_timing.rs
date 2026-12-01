//! Opt-in bounded GTK runtime diagnostics. Each owner emits one summary when
//! it is released. Durations from Rust and GDK occupy separate clock scopes.

use gtk4::gdk;
use jterm_engine::frame::Stamp;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const UPPER_US: [u64; 14] = [
    10, 25, 50, 100, 250, 500, 1000, 2000, 4000, 8000, 16000, 33000, 66000, 132000,
];

#[repr(usize)]
#[derive(Clone, Copy)]
pub(crate) enum Stage {
    WorkerLockWait,
    WorkerLockHeld,
    PtyDrive,
    ViewportCapture,
    PaintPreparation,
    GdkRefreshInterval,
    GdkFrameToPresentation,
}

const STAGES: [&str; 7] = [
    "worker_lock_wait",
    "worker_lock_held",
    "pty_drive",
    "viewport_capture",
    "paint_preparation",
    "gdk_refresh_interval",
    "gdk_frame_to_presentation",
];

#[derive(Default)]
struct Samples {
    buckets: [[u64; UPPER_US.len() + 1]; STAGES.len()],
    pty_bytes: u64,
    viewport_budget_deferrals: u64,
    viewport_busy: u64,
    unavailable_presentations: u64,
    last_presented: Option<(i64, Stamp)>,
}

#[derive(Default)]
pub(crate) struct RuntimeTiming(Mutex<Samples>);

impl RuntimeTiming {
    pub(crate) fn configured() -> Option<Arc<Self>> {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        ENABLED
            .get_or_init(|| std::env::var_os("JTERM_GTK_TIMING").is_some_and(|value| value == "1"))
            .then(|| Arc::new(Self::default()))
    }

    pub(crate) fn observe(&self, stage: Stage, duration: Duration) {
        self.update(|samples| samples.observe(stage, duration));
    }

    pub(crate) fn worker_cycle(
        &self,
        start: Instant,
        acquired: Instant,
        driven: Instant,
        captured: Instant,
        unlocked: Instant,
        bytes: usize,
    ) {
        self.update(|samples| {
            samples.observe(Stage::WorkerLockWait, acquired - start);
            samples.observe(Stage::WorkerLockHeld, unlocked - acquired);
            samples.observe(Stage::PtyDrive, driven - acquired);
            samples.observe(Stage::ViewportCapture, captured - driven);
            samples.pty_bytes = samples.pty_bytes.saturating_add(bytes as u64);
        });
    }

    pub(crate) fn viewport_budget_deferral(&self) {
        self.update(|samples| {
            samples.viewport_budget_deferrals = samples.viewport_budget_deferrals.saturating_add(1);
        });
    }

    pub(crate) fn viewport_busy(&self) {
        self.update(|samples| samples.viewport_busy = samples.viewport_busy.saturating_add(1));
    }

    pub(crate) fn unavailable_presentation(&self) {
        self.update(|samples| {
            samples.unavailable_presentations = samples.unavailable_presentations.saturating_add(1);
        });
    }

    fn presented(&self, timings: &gdk::FrameTimings, stamp: Stamp) {
        let feedback = timings.presentation_time();
        let frame_time = timings.frame_time();
        if feedback == 0 || frame_time == 0 || feedback < frame_time {
            self.unavailable_presentation();
            return;
        }
        self.update(|samples| {
            samples.observe(
                Stage::GdkFrameToPresentation,
                Duration::from_micros((feedback - frame_time) as u64),
            );
            if let Ok(interval) = u64::try_from(timings.refresh_interval()) {
                if interval > 0 {
                    samples.observe(Stage::GdkRefreshInterval, Duration::from_micros(interval));
                }
            }
            samples.last_presented = Some((timings.frame_counter(), stamp));
        });
    }

    fn update(&self, update: impl FnOnce(&mut Samples)) {
        if let Ok(mut samples) = self.0.lock() {
            update(&mut samples);
        }
    }
}

impl Drop for RuntimeTiming {
    fn drop(&mut self) {
        use std::fmt::Write;
        self.update(|samples| {
            let mut stages = String::new();
            for (name, buckets) in STAGES.iter().zip(&samples.buckets) {
                if !stages.is_empty() {
                    stages.push(',');
                }
                let _ = write!(stages, "\"{name}\":{buckets:?}");
            }
            let last_presented = samples.last_presented.map_or_else(
                || "null".to_owned(),
                |(counter, stamp)| format!(
                    "{{\"frame_counter\":{counter},\"epoch\":{},\"layout\":{},\"revision\":{}}}",
                    stamp.epoch, stamp.layout, stamp.revision,
                ),
            );
            eprintln!(
                "JTERM_GTK_TIMING {{\"schema\":\"jterm-gtk-timing/1\",\"bucket_upper_us\":{UPPER_US:?},\
                 \"last_bucket\":\"overflow\",\"worker_scope\":\"process_rust_monotonic\",\
                 \"presentation_scope\":\"gdk_software_feedback\",\"stages\":{{{stages}}},\"pty_bytes\":{},\
                 \"viewport_budget_deferrals\":{},\"viewport_busy\":{},\"unavailable_presentations\":{},\"last_presented\":{last_presented}}}",
                samples.pty_bytes,
                samples.viewport_budget_deferrals,
                samples.viewport_busy,
                samples.unavailable_presentations,
            );
        });
    }
}

impl Samples {
    fn observe(&mut self, stage: Stage, duration: Duration) {
        let value = duration.as_micros();
        let bucket = UPPER_US.partition_point(|&upper| u128::from(upper) < value);
        let slot = &mut self.buckets[stage as usize][bucket];
        *slot = slot.saturating_add(1);
    }
}

/// No frame-clock wake is requested for timing. Drain already-completed
/// feedback on normal frames and report pending entries on detach as unavailable.
#[derive(Default)]
pub(crate) struct PresentationTiming {
    prepared: Option<Stamp>,
    pending: VecDeque<(gdk::FrameTimings, Stamp)>,
}

impl PresentationTiming {
    pub(crate) fn prepared(&mut self, stamp: Stamp) {
        self.prepared = Some(stamp);
    }

    pub(crate) fn after_paint(&mut self, clock: &gdk::FrameClock, sink: &RuntimeTiming) {
        self.collect(sink);
        let Some(stamp) = self.prepared.take() else {
            return;
        };
        if let Some(timings) = clock.current_timings() {
            if self.pending.len() == 8 {
                self.pending.pop_front();
                sink.unavailable_presentation();
            }
            self.pending.push_back((timings, stamp));
            self.collect(sink);
        } else {
            sink.unavailable_presentation();
        }
    }

    pub(crate) fn detach(&mut self, sink: &RuntimeTiming) {
        self.collect(sink);
        for _ in self.pending.drain(..) {
            sink.unavailable_presentation();
        }
        if self.prepared.take().is_some() {
            sink.unavailable_presentation();
        }
    }

    fn collect(&mut self, sink: &RuntimeTiming) {
        self.pending.retain(|(timings, stamp)| {
            if !timings.is_complete() {
                return true;
            }
            sink.presented(timings, *stamp);
            false
        });
    }
}

pub(crate) fn preparation_budget(refresh_millihertz: i32) -> Duration {
    u64::try_from(refresh_millihertz)
        .ok()
        .filter(|rate| *rate > 0)
        .map_or(Duration::from_millis(8), |rate| {
            Duration::from_nanos(500_000_000_000 / rate)
        })
}

#[cfg(test)]
#[test]
fn preparation_budget_is_half_a_reported_refresh_period_with_an_explicit_fallback() {
    assert_eq!(preparation_budget(60_000).as_nanos(), 8_333_333);
    assert_eq!(preparation_budget(120_000).as_nanos(), 4_166_666);
    assert_eq!(preparation_budget(144_000).as_nanos(), 3_472_222);
    assert_eq!(preparation_budget(0), Duration::from_millis(8));
    assert_eq!(preparation_budget(-1), Duration::from_millis(8));
}
