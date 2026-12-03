//! Optional fixed-size counters. No input bytes, strings or per-event traces.

use super::{WriteError, WriteOrigin};
use std::{
    fmt,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[allow(
    deprecated,
    reason = "fetch_update preserves the Rust 1.89 MSRV; try_update requires a newer compiler"
)]
fn add(counter: &AtomicU64, value: u64) {
    // Atomic::try_update is unavailable on the runtime's Rust 1.89 MSRV.
    #[allow(deprecated)]
    let _ = counter.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |before| {
        Some(before.saturating_add(value))
    });
}

#[derive(Default)]
struct Histogram {
    buckets: [AtomicU64; 32],
    count: AtomicU64,
    total_ns: AtomicU64,
    maximum_ns: AtomicU64,
}

/// Histogram bucket `i` has an upper bound of `2^i` microseconds. The final
/// bucket also includes overflow. Snapshots are approximate during concurrent I/O.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimingHistogram {
    pub buckets: [u64; 32],
    pub count: u64,
    pub total_ns: u64,
    pub maximum_ns: u64,
}

impl fmt::Display for TimingHistogram {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{{\"buckets\":{:?},\"count\":{},\"total_ns\":{},\"maximum_ns\":{}}}",
            self.buckets, self.count, self.total_ns, self.maximum_ns
        )
    }
}

impl Histogram {
    fn record(&self, duration: Duration) {
        let ns = duration.as_nanos().min(u128::from(u64::MAX)) as u64;
        let micros = ns.div_ceil(1000).max(1);
        let bucket = (64 - (micros - 1).leading_zeros()).min(31) as usize;
        add(&self.buckets[bucket], 1);
        add(&self.count, 1);
        add(&self.total_ns, ns);
        self.maximum_ns.fetch_max(ns, Ordering::Relaxed);
    }

    fn snapshot(&self) -> TimingHistogram {
        TimingHistogram {
            buckets: std::array::from_fn(|index| self.buckets[index].load(Ordering::Relaxed)),
            count: self.count.load(Ordering::Relaxed),
            total_ns: self.total_ns.load(Ordering::Relaxed),
            maximum_ns: self.maximum_ns.load(Ordering::Relaxed),
        }
    }
}

/// Queue and write timing for one actor. This describes admission and kernel
/// writes. Child consumption, echo and presentation require independent witnesses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputTimingSnapshot {
    pub diagnostic_id: u64,
    /// User, parser reply, paste. Counts include calls coalesced into one record.
    pub admitted_calls: [u64; 3],
    pub admitted_bytes: [u64; 3],
    /// Full, too large, closed. Empty input and advisory admission checks are excluded.
    pub rejected_calls: [u64; 3],
    pub peak_queued_bytes: u64,
    pub peak_queued_records: u64,
    pub discarded_queued_bytes: u64,
    pub written_bytes: u64,
    pub partial_writes: u64,
    pub would_block: u64,
    pub write_errors: u64,
    /// Age of the oldest queued record in a live actor snapshot. No pending
    /// record and the final detached aggregate both report None.
    pub oldest_pending_wait_ns: Option<u64>,
    pub queue_wait: TimingHistogram,
    pub record_residence: TimingHistogram,
    pub transport_lock_wait: TimingHistogram,
    pub transport_write_critical_section: TimingHistogram,
}

impl fmt::Display for InputTimingSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let oldest = self
            .oldest_pending_wait_ns
            .map(|value| value.to_string())
            .unwrap_or_else(|| "null".into());
        write!(formatter, concat!(
            "{{\"schema\":\"jterm-runtime-input-timing/1\",",
            "\"scope\":\"actor_fifo_admission_and_kernel_write\",",
            "\"clock_domain\":\"process_monotonic\",",
            "\"histogram_buckets\":\"upper_power_of_two_microseconds_last_overflow\",",
            "\"diagnostic_id\":{},\"admitted_calls\":{:?},\"admitted_bytes\":{:?},",
            "\"rejected_calls\":{:?},\"peak_queued_bytes\":{},\"peak_queued_records\":{},",
            "\"discarded_queued_bytes\":{},\"written_bytes\":{},\"partial_writes\":{},",
            "\"would_block\":{},\"write_errors\":{},\"oldest_pending_wait_ns\":{},\"queue_wait\":{},",
            "\"record_residence\":{},\"transport_lock_wait\":{},",
            "\"transport_write_critical_section\":{}}}"),
            self.diagnostic_id, self.admitted_calls, self.admitted_bytes,
            self.rejected_calls, self.peak_queued_bytes, self.peak_queued_records,
            self.discarded_queued_bytes, self.written_bytes, self.partial_writes,
            self.would_block, self.write_errors, oldest, self.queue_wait,
            self.record_residence, self.transport_lock_wait, self.transport_write_critical_section)
    }
}

pub(super) struct InputTiming {
    id: u64,
    admitted_calls: [AtomicU64; 3],
    admitted_bytes: [AtomicU64; 3],
    rejected_calls: [AtomicU64; 3],
    peak_bytes: AtomicU64,
    peak_records: AtomicU64,
    discarded: AtomicU64,
    written: AtomicU64,
    partial: AtomicU64,
    blocked: AtomicU64,
    errors: AtomicU64,
    queue_wait: Histogram,
    residence: Histogram,
    lock_wait: Histogram,
    critical_section: Histogram,
}

impl InputTiming {
    pub(super) fn enabled() -> Option<Box<Self>> {
        (std::env::var_os("JTERM_RUNTIME_TIMING").as_deref() == Some(std::ffi::OsStr::new("1")))
            .then(|| Box::new(Self::new()))
    }

    pub(super) fn new() -> Self {
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            admitted_calls: std::array::from_fn(|_| AtomicU64::new(0)),
            admitted_bytes: std::array::from_fn(|_| AtomicU64::new(0)),
            rejected_calls: std::array::from_fn(|_| AtomicU64::new(0)),
            peak_bytes: AtomicU64::new(0),
            peak_records: AtomicU64::new(0),
            discarded: AtomicU64::new(0),
            written: AtomicU64::new(0),
            partial: AtomicU64::new(0),
            blocked: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            queue_wait: Histogram::default(),
            residence: Histogram::default(),
            lock_wait: Histogram::default(),
            critical_section: Histogram::default(),
        }
    }

    pub(super) fn admitted(
        &self,
        origin: WriteOrigin,
        bytes: usize,
        queued: usize,
        records: usize,
    ) {
        let index = match origin {
            WriteOrigin::User => 0,
            WriteOrigin::Reply => 1,
            WriteOrigin::Paste => 2,
        };
        add(&self.admitted_calls[index], 1);
        add(&self.admitted_bytes[index], bytes as u64);
        self.peak_bytes.fetch_max(queued as u64, Ordering::Relaxed);
        self.peak_records
            .fetch_max(records as u64, Ordering::Relaxed);
    }

    pub(super) fn rejected(&self, error: &WriteError) {
        let index = match error {
            WriteError::Full { .. } => 0,
            WriteError::TooLarge { .. } => 1,
            WriteError::Closed => 2,
        };
        add(&self.rejected_calls[index], 1);
    }

    pub(super) fn dequeued(&self, age: Duration) {
        self.queue_wait.record(age);
    }

    pub(super) fn finished(&self, age: Duration) {
        self.residence.record(age);
    }

    pub(super) fn discarded(&self, bytes: usize) {
        add(&self.discarded, bytes as u64);
    }

    pub(super) fn transport(&self, wait: Duration, critical_section: Duration) {
        self.lock_wait.record(wait);
        self.critical_section.record(critical_section);
    }

    pub(super) fn written(&self, bytes: usize, requested: usize) {
        add(&self.written, bytes as u64);
        add(&self.partial, u64::from(bytes < requested));
    }

    pub(super) fn blocked(&self) {
        add(&self.blocked, 1);
    }

    pub(super) fn error(&self) {
        add(&self.errors, 1);
    }

    pub(super) fn snapshot(&self) -> InputTimingSnapshot {
        InputTimingSnapshot {
            diagnostic_id: self.id,
            admitted_calls: std::array::from_fn(|i| self.admitted_calls[i].load(Ordering::Relaxed)),
            admitted_bytes: std::array::from_fn(|i| self.admitted_bytes[i].load(Ordering::Relaxed)),
            rejected_calls: std::array::from_fn(|i| self.rejected_calls[i].load(Ordering::Relaxed)),
            peak_queued_bytes: self.peak_bytes.load(Ordering::Relaxed),
            peak_queued_records: self.peak_records.load(Ordering::Relaxed),
            discarded_queued_bytes: self.discarded.load(Ordering::Relaxed),
            written_bytes: self.written.load(Ordering::Relaxed),
            partial_writes: self.partial.load(Ordering::Relaxed),
            would_block: self.blocked.load(Ordering::Relaxed),
            write_errors: self.errors.load(Ordering::Relaxed),
            oldest_pending_wait_ns: None,
            queue_wait: self.queue_wait.snapshot(),
            record_residence: self.residence.snapshot(),
            transport_lock_wait: self.lock_wait.snapshot(),
            transport_write_critical_section: self.critical_section.snapshot(),
        }
    }
}

impl Drop for InputTiming {
    fn drop(&mut self) {
        let value = self.snapshot();
        // The host chooses the log sink. Callers can also sample while live.
        log::info!(target: "jterm_runtime::timing",
            "{value}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histograms_keep_boundary_and_overflow_samples_without_growing() {
        let histogram = Histogram::default();
        for ns in [0, 1000, 1001, 2000, 2001, u64::MAX] {
            histogram.record(Duration::from_nanos(ns));
        }
        let value = histogram.snapshot();
        assert_eq!(value.count, 6);
        assert_eq!(value.buckets[0..3], [2, 2, 1]);
        assert_eq!(value.buckets[31], 1);
        assert_eq!(value.total_ns, u64::MAX);
        assert_eq!(value.maximum_ns, u64::MAX);
    }

    #[test]
    fn queue_counters_preserve_origin_rejections_and_coalesced_record_age() {
        use super::super::{WriteQueue, WriteQueueLimits};
        let mut queue = WriteQueue::new(WriteQueueLimits::PRODUCTION);
        queue.timing = Some(Box::new(InputTiming::new()));
        queue
            .try_enqueue_input(WriteOrigin::User, b"abc".as_slice().into())
            .unwrap();
        queue
            .try_enqueue_input(WriteOrigin::Reply, b"reply".as_slice().into())
            .unwrap();
        let message = queue.take().unwrap();
        queue.finish(&message);
        queue.close();
        assert_eq!(queue.try_enqueue(vec![1]), Err(WriteError::Closed));
        let snapshot = queue.timing.as_ref().unwrap().snapshot();
        assert_eq!(snapshot.admitted_calls, [1, 1, 0]);
        assert_eq!(snapshot.admitted_bytes, [3, 5, 0]);
        assert_eq!(snapshot.rejected_calls, [0, 0, 1]);
        assert_eq!(snapshot.peak_queued_bytes, 8);
        assert_eq!(snapshot.peak_queued_records, 2);
        assert_eq!(snapshot.discarded_queued_bytes, 5);
        assert_eq!(snapshot.queue_wait.count, 1);
        assert_eq!(snapshot.record_residence.count, 1);
    }
}
