//! Opt-in bounded GTK runtime diagnostics. Each owner emits one summary when
//! it is released. Durations from Rust and GDK occupy separate clock scopes.

use gtk4::gdk;
use jterm_engine::frame::{Screen, Stamp};
use jterm_runtime::pty_session::OutputBacklog;
use std::collections::VecDeque;
use std::fmt::Write;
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
    InputLockWait,
    InputLockHeld,
    InspectLockWait,
    InspectLockHeld,
}

const STAGES: [&str; 11] = [
    "worker_lock_wait",
    "worker_lock_held",
    "pty_drive",
    "viewport_capture",
    "paint_preparation",
    "gdk_refresh_interval",
    "gdk_frame_to_presentation",
    "input_lock_wait",
    "input_lock_held",
    "inspect_lock_wait",
    "inspect_lock_held",
];

const PRESENTATION_TRACE_LIMIT: usize = 8_192;

#[derive(Clone, Copy)]
struct PreparedFrame {
    stamp: Stamp,
    input_revision: u64,
}

enum TraceEvent {
    Input {
        revision: u64,
        admitted_us: i64,
    },
    Frame {
        prepared: PreparedFrame,
        counter: Option<i64>,
        frame_us: Option<i64>,
        presented_us: Option<i64>,
        refresh_us: Option<i64>,
        status: &'static str,
    },
}

#[derive(Default)]
struct PresentationTrace {
    events: Vec<TraceEvent>,
    dropped: u64,
}

impl PresentationTrace {
    fn push(&mut self, event: TraceEvent) {
        if self.events.len() == PRESENTATION_TRACE_LIMIT {
            self.dropped = self.dropped.saturating_add(1);
        } else {
            self.events.push(event);
        }
    }

    fn json(&self) -> String {
        fn number(value: Option<i64>) -> String {
            value.map_or_else(|| "null".to_owned(), |number| number.to_string())
        }

        let mut output = format!(
            "{{\"clock\":\"glib_monotonic_us\",\"dropped\":{},\"events\":[",
            self.dropped
        );
        for (index, event) in self.events.iter().enumerate() {
            if index > 0 {
                output.push(',');
            }
            match event {
                TraceEvent::Input {
                    revision,
                    admitted_us,
                } => {
                    let _ = write!(output, "{{\"event\":\"input\",\"revision\":{revision},\"admitted_us\":{admitted_us}}}");
                }
                TraceEvent::Frame {
                    prepared,
                    counter,
                    frame_us,
                    presented_us,
                    refresh_us,
                    status,
                } => {
                    let stamp = prepared.stamp;
                    let screen = match stamp.screen {
                        Screen::Primary => "primary",
                        Screen::Alternate => "alternate",
                    };
                    let _ = write!(output, "{{\"event\":\"frame\",\"epoch\":{},\"layout\":{},\"revision\":{},\"screen\":\"{screen}\",\"last_admitted_input_revision\":{},\"frame_counter\":{},\"frame_time_us\":{},\"presented_us\":{},\"refresh_us\":{},\"status\":\"{status}\"}}", stamp.epoch, stamp.layout, stamp.revision, prepared.input_revision,
                        number(*counter), number(*frame_us), number(*presented_us), number(*refresh_us));
                }
            }
        }
        output.push_str("]}");
        output
    }
}

#[derive(Default)]
struct OutputQueueSamples {
    count: u64,
    peak_queued_events: usize,
    peak_unread_chunk_bytes: usize,
    reply_budget_blocked_cycles: u64,
}

#[derive(Default)]
struct Samples {
    buckets: [[u64; UPPER_US.len() + 1]; STAGES.len()],
    pty_bytes: u64,
    viewport_budget_deferrals: u64,
    viewport_busy: u64,
    unavailable_presentations: u64,
    last_presented: Option<(i64, Stamp)>,
    trace: Option<PresentationTrace>,
    output_queue: OutputQueueSamples,
}

#[derive(Default)]
pub(crate) struct RuntimeTiming(Mutex<Samples>);

impl RuntimeTiming {
    pub(crate) fn configured() -> Option<Arc<Self>> {
        static ENABLED: OnceLock<(bool, bool)> = OnceLock::new();
        let (summary, trace) = *ENABLED.get_or_init(|| {
            let enabled = |name| std::env::var_os(name).is_some_and(|value| value == "1");
            (
                enabled("JTERM_GTK_TIMING"),
                enabled("JTERM_GTK_PRESENTATION_TRACE"),
            )
        });
        (summary || trace).then(|| {
            Arc::new(Self(Mutex::new(Samples {
                trace: trace.then(PresentationTrace::default),
                ..Samples::default()
            })))
        })
    }

    pub(crate) fn input_admitted(&self, revision: u64) {
        self.update(|samples| {
            if let Some(trace) = &mut samples.trace {
                trace.push(TraceEvent::Input {
                    revision,
                    admitted_us: gtk4::glib::monotonic_time(),
                });
            }
        });
    }

    pub(crate) fn observe(&self, stage: Stage, duration: Duration) {
        self.update(|samples| samples.observe(stage, duration));
    }

    pub(crate) fn observe_frontend_lock(
        &self,
        wait_stage: Stage,
        held_stage: Stage,
        waited: Duration,
        held: Duration,
    ) {
        self.update(|samples| {
            samples.observe(wait_stage, waited);
            samples.observe(held_stage, held);
        });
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

    pub(crate) fn observe_output_queue(&self, backlog: OutputBacklog) {
        self.update(|samples| {
            let queue = &mut samples.output_queue;
            queue.count = queue.count.saturating_add(1);
            queue.peak_queued_events = queue.peak_queued_events.max(backlog.queued_events);
            queue.peak_unread_chunk_bytes = queue
                .peak_unread_chunk_bytes
                .max(backlog.unread_chunk_bytes);
            queue.reply_budget_blocked_cycles = queue
                .reply_budget_blocked_cycles
                .saturating_add(u64::from(backlog.reply_budget_blocked));
        });
    }

    pub(crate) fn viewport_busy(&self) {
        self.update(|samples| samples.viewport_busy = samples.viewport_busy.saturating_add(1));
    }

    fn unavailable_presentation(
        &self,
        frame: PreparedFrame,
        timings: Option<&gdk::FrameTimings>,
        status: &'static str,
    ) {
        self.update(|samples| {
            samples.unavailable_presentations = samples.unavailable_presentations.saturating_add(1);
            samples.record_frame(frame, timings, None, status);
        });
    }

    fn complete_timing(&self, timings: &gdk::FrameTimings, frame: PreparedFrame) {
        let feedback = timings.presentation_time();
        let frame_time = timings.frame_time();
        if feedback == 0 || frame_time == 0 || feedback < frame_time {
            self.unavailable_presentation(frame, Some(timings), "backend_feedback_unavailable");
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
            samples.last_presented = Some((timings.frame_counter(), frame.stamp));
            // Older Wayland backends can complete timings from the frame
            // callback before an actual presentation receipt arrives.
            samples.record_frame(frame, Some(timings), Some(feedback), "gdk_timestamp");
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
            let queue = &samples.output_queue;
            eprintln!(
                "JTERM_GTK_TIMING {{\"schema\":\"jterm-gtk-timing/1\",\"bucket_upper_us\":{UPPER_US:?},\
                 \"last_bucket\":\"overflow\",\"worker_scope\":\"process_rust_monotonic\",\
                 \"presentation_scope\":\"gdk_software_feedback\",\"stages\":{{{stages}}},\"pty_bytes\":{},\
                 \"viewport_budget_deferrals\":{},\"viewport_busy\":{},\"unavailable_presentations\":{},\"last_presented\":{last_presented},\
                 \"output_queue\":{{\"samples\":{},\"sampled_peak_queued_events\":{},\"sampled_peak_unread_chunk_bytes\":{},\"reply_budget_blocked_cycles\":{}}}}}",
                samples.pty_bytes,
                samples.viewport_budget_deferrals,
                samples.viewport_busy,
                samples.unavailable_presentations,
                queue.count,
                queue.peak_queued_events,
                queue.peak_unread_chunk_bytes,
                queue.reply_budget_blocked_cycles,
            );
            if let Some(trace) = &samples.trace {
                eprintln!("JTERM_GTK_PRESENTATION_TRACE {}", trace.json());
            }
        });
    }
}

impl Samples {
    fn record_frame(
        &mut self,
        prepared: PreparedFrame,
        timings: Option<&gdk::FrameTimings>,
        presented_us: Option<i64>,
        status: &'static str,
    ) {
        if let Some(trace) = &mut self.trace {
            trace.push(TraceEvent::Frame {
                prepared,
                counter: timings.map(|t| t.frame_counter()),
                frame_us: timings.map(|t| t.frame_time()).filter(|&time| time > 0),
                presented_us,
                refresh_us: timings
                    .map(|t| t.refresh_interval())
                    .filter(|&time| time > 0),
                status,
            });
        }
    }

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
    prepared: Option<PreparedFrame>,
    pending: VecDeque<(gdk::FrameTimings, PreparedFrame)>,
}

impl PresentationTiming {
    pub(crate) fn prepared(&mut self, stamp: Stamp, input_revision: u64) {
        self.prepared = Some(PreparedFrame {
            stamp,
            input_revision,
        });
    }

    pub(crate) fn after_paint(&mut self, clock: &gdk::FrameClock, sink: &RuntimeTiming) {
        self.collect(sink);
        let Some(frame) = self.prepared.take() else {
            return;
        };
        if let Some(timings) = clock.current_timings() {
            if self.pending.len() == 8 {
                if let Some((timings, frame)) = self.pending.pop_front() {
                    sink.unavailable_presentation(frame, Some(&timings), "pending_limit");
                }
            }
            self.pending.push_back((timings, frame));
            self.collect(sink);
        } else {
            sink.unavailable_presentation(frame, None, "frame_timing_unavailable");
        }
    }

    pub(crate) fn detach(&mut self, sink: &RuntimeTiming) {
        self.collect(sink);
        for (timings, frame) in self.pending.drain(..) {
            sink.unavailable_presentation(frame, Some(&timings), "closed_before_feedback");
        }
        if let Some(frame) = self.prepared.take() {
            sink.unavailable_presentation(frame, None, "closed_before_paint");
        }
    }

    fn collect(&mut self, sink: &RuntimeTiming) {
        self.pending.retain(|(timings, frame)| {
            if !timings.is_complete() {
                return true;
            }
            sink.complete_timing(timings, *frame);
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

#[cfg(test)]
#[test]
fn presentation_trace_retains_input_and_frame_ids_and_reports_overflow() {
    let mut samples = Samples {
        trace: Some(PresentationTrace::default()),
        ..Samples::default()
    };
    let trace = samples.trace.as_mut().unwrap();
    trace.push(TraceEvent::Input {
        revision: 6,
        admitted_us: 100,
    });
    samples.record_frame(
        PreparedFrame {
            stamp: Stamp {
                epoch: 11,
                layout: 12,
                revision: 13,
                screen: Screen::Alternate,
            },
            input_revision: 6,
        },
        None,
        None,
        "frame_timing_unavailable",
    );
    let trace = samples.trace.as_mut().unwrap();
    for revision in 7..PRESENTATION_TRACE_LIMIT as u64 + 7 {
        trace.push(TraceEvent::Input {
            revision,
            admitted_us: 101,
        });
    }
    assert_eq!(trace.events.len(), PRESENTATION_TRACE_LIMIT);
    assert_eq!(trace.dropped, 2);
    let json = trace.json();
    assert!(json.contains(r#""clock":"glib_monotonic_us","dropped":2"#));
    assert!(json.contains(r#""event":"input","revision":6,"admitted_us":100"#));
    assert!(json.contains(r#""epoch":11,"layout":12,"revision":13,"screen":"alternate","last_admitted_input_revision":6"#));
    assert!(json.contains(r#""frame_counter":null,"frame_time_us":null,"presented_us":null,"refresh_us":null,"status":"frame_timing_unavailable""#));
}
