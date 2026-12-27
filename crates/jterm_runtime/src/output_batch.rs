//! Bytes retain their native reader identity through frame slicing and parking.
pub use crate::reply_owner::ReplyOwner;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const MAX_ORIGIN_SPANS: usize = 1024;
static NEXT_SOURCE: AtomicU64 = AtomicU64::new(1);

fn allocate_epoch(counter: &AtomicU64) -> Option<u64> {
    let mut current = counter.load(Ordering::Relaxed);
    loop {
        let next = current.checked_add(1)?;
        match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Some(current),
            Err(observed) => current = observed,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputOrigin {
    pub source: u64,
    pub sequence: u64,
    pub read_at: Instant,
    pub total: usize,
    pub reply_owner: Option<ReplyOwner>,
}

/// One allocation per reader, not per UI owner or presentation frame.
pub struct OutputSource {
    source: Option<u64>,
    next: Option<u64>,
}

impl Default for OutputSource {
    fn default() -> Self {
        Self {
            source: allocate_epoch(&NEXT_SOURCE),
            next: Some(1),
        }
    }
}

impl OutputSource {
    pub fn epoch(&self) -> Option<u64> {
        self.source
    }

    pub fn coalesced(&mut self, bytes: Vec<u8>, first_read_at: Option<Instant>) -> OutputBuffer {
        match first_read_at {
            Some(read_at) => self.batch(bytes, read_at),
            None => OutputBuffer::from_parts(bytes, None),
        }
    }

    #[cfg(all(unix, feature = "session-actor"))]
    pub(crate) fn coalesced_owned(
        &mut self,
        bytes: Vec<u8>,
        at: Option<Instant>,
        owner: Option<ReplyOwner>,
    ) -> OutputBuffer {
        let mut output = self.coalesced(bytes, at);
        for span in &mut output.spans {
            if let Some(origin) = &mut span.origin {
                origin.reply_owner = owner.filter(|owner| owner.source == origin.source);
            }
        }
        output
    }

    pub fn batch(&mut self, bytes: Vec<u8>, read_at: Instant) -> OutputBuffer {
        let origin = if bytes.is_empty() {
            None
        } else {
            self.source.zip(self.next).map(|(source, sequence)| {
                self.next = sequence.checked_add(1);
                OutputOrigin {
                    source,
                    sequence,
                    read_at,
                    total: bytes.len(),
                    reply_owner: None,
                }
            })
        };
        OutputBuffer::from_parts(bytes, origin)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OriginSpan {
    len: usize,
    origin: Option<OutputOrigin>,
    offset: usize,
    quarantined: bool,
}

#[derive(Clone, Debug, Default)]
pub struct OutputBuffer {
    // A deque lets a small frame take a prefix without copying the unread
    // suffix. Both append and compaction restore contiguity before returning
    // so as_bytes() always exposes a single slice.
    bytes: VecDeque<u8>,
    spans: VecDeque<OriginSpan>,
}

#[derive(Clone, Copy, Debug)]
pub struct OutputFragment<'a> {
    pub bytes: &'a [u8],
    pub origin: Option<OutputOrigin>,
    pub offset: usize,
    pub quarantined: bool,
}

// Reclaim substantial slack only at a quarter full or less.
fn compact_sparse<T>(storage: &mut VecDeque<T>) {
    const MIN_RECLAIM_BYTES: usize = 16 * 1024;
    let unused = storage.capacity() - storage.len();
    if storage.len() <= storage.capacity() / 4
        && unused * std::mem::size_of::<T>() >= MIN_RECLAIM_BYTES
    {
        storage.shrink_to_fit();
        storage.make_contiguous();
    }
}

impl OutputBuffer {
    pub fn from_parts(bytes: Vec<u8>, origin: Option<OutputOrigin>) -> Self {
        let spans = if bytes.is_empty() {
            VecDeque::new()
        } else {
            VecDeque::from([OriginSpan {
                len: bytes.len(),
                origin,
                offset: 0,
                quarantined: false,
            }])
        };
        Self {
            bytes: bytes.into(),
            spans,
        }
    }
    pub fn len(&self) -> usize {
        self.bytes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
    pub fn as_bytes(&self) -> &[u8] {
        let (bytes, wrapped) = self.bytes.as_slices();
        debug_assert!(wrapped.is_empty());
        bytes
    }
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes.into()
    }
    pub fn extend(&mut self, mut other: Self) {
        // The first reader batch can retain its allocation. Multiple spans
        // still pass through append, which may need to coalesce provenance.
        if self.bytes.is_empty() && self.spans.is_empty() && other.spans.len() == 1 {
            *self = other;
            return;
        }
        self.append(&mut other);
    }

    /// Fill a partial frame without appending an entire read. An empty
    /// frame can reuse scratch across a parked batch with several origins.
    /// For a mixed frame keep append's handling of merges and overflow.
    #[cfg(all(unix, feature = "session-actor"))]
    pub(crate) fn try_fill_from(&mut self, other: &mut Self, budget: usize) -> bool {
        let take = budget.saturating_sub(self.len());
        if take == 0 || take >= other.len() {
            return false;
        }
        if self.is_empty() {
            // With no earlier bytes, split_off can copy a smaller suffix.
            if take > other.len() / 2 {
                return false;
            }
        } else {
            // Appending a whole read and splitting again would copy the
            // suffix twice, even when the frame takes most of the read.
            if self.spans.len() >= MAX_ORIGIN_SPANS || other.spans.len() != 1 {
                return false;
            }
            let origin = other.spans[0].origin;
            if origin.is_none() || self.spans.back().is_some_and(|last| last.origin == origin) {
                return false;
            }
        }

        self.bytes.extend(&other.as_bytes()[..take]);
        self.bytes.make_contiguous();
        other.bytes.drain(..take);
        // A mixed frame can take nearly the whole read. Avoid retaining
        // a large allocation for a tiny suffix until the next poll.
        if take > other.len() {
            compact_sparse(&mut other.bytes);
        }
        other.move_prefix_spans(take, &mut self.spans);
        true
    }

    /// Only keep a modest scratch buffer between slices of the same batch.
    #[cfg(all(unix, feature = "session-actor"))]
    pub(crate) fn recycle_prefix(mut self) -> Self {
        if self.bytes.capacity() > 64 * 1024 || self.spans.capacity() > 4 {
            return Self::default();
        }
        self.bytes.clear();
        self.spans.clear();
        self
    }

    pub fn append(&mut self, other: &mut Self) {
        self.bytes.append(&mut other.bytes);
        self.bytes.make_contiguous();
        for span in other.spans.drain(..) {
            if let Some(last) = self.spans.back_mut() {
                if last.origin == span.origin
                    && last.quarantined == span.quarantined
                    && (last.origin.is_none()
                        || last.offset.checked_add(last.len) == Some(span.offset))
                {
                    last.len += span.len;
                    continue;
                }
            }
            if self.spans.len() == MAX_ORIGIN_SPANS {
                // Admission would immediately discard every origin. Avoid
                // doubling the table and retaining it for a single span.
                self.spans = VecDeque::from([OriginSpan {
                    len: self.bytes.len(),
                    origin: None,
                    offset: 0,
                    quarantined: true,
                }]);
                return;
            }
            self.spans.push_back(span);
        }
    }
    pub fn split_off(&mut self, at: usize) -> Self {
        assert!(at <= self.len());
        if at == 0 {
            return std::mem::take(self);
        }
        if at == self.len() {
            return Self::default();
        }
        // Move at most the smaller side of the split. Ordered output can
        // consume one large reader batch over hundreds of small frame polls.
        let bytes = if at <= self.len() / 2 {
            let prefix = self.as_bytes()[..at].to_vec();
            self.bytes.drain(..at);
            std::mem::replace(&mut self.bytes, prefix.into())
        } else {
            let mut suffix = self.bytes.split_off(at);
            suffix.make_contiguous();
            suffix
        };
        let mut left = VecDeque::new();
        self.move_prefix_spans(at, &mut left);
        Self {
            bytes,
            spans: std::mem::replace(&mut self.spans, left),
        }
    }
    fn move_prefix_spans(&mut self, mut remaining: usize, left: &mut VecDeque<OriginSpan>) {
        while remaining > 0 {
            let span = self.spans.front_mut().unwrap();
            if span.len <= remaining {
                remaining -= span.len;
                left.push_back(self.spans.pop_front().unwrap());
            } else {
                left.push_back(OriginSpan {
                    len: remaining,
                    ..*span
                });
                span.offset += remaining;
                span.len -= remaining;
                break;
            }
        }
    }
    pub fn quarantine(&mut self) {
        // A parked tail can outlive many frames.
        compact_sparse(&mut self.bytes);
        compact_sparse(&mut self.spans);
        for span in &mut self.spans {
            span.quarantined = true;
        }
    }
    pub fn fragments(&self) -> impl Iterator<Item = OutputFragment<'_>> {
        let mut start = 0;
        let bytes = self.as_bytes();
        self.spans.iter().map(move |span| {
            let bytes = &bytes[start..start + span.len];
            start += span.len;
            OutputFragment {
                bytes,
                origin: span.origin,
                offset: span.offset,
                quarantined: span.quarantined,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slices_and_park_keep_one_original_batch() {
        let mut source = OutputSource::default();
        let at = Instant::now();
        let mut first = source.batch(b"abcdef".to_vec(), at);
        let mut tail = first.split_off(2);
        assert_eq!(first.fragments().next().unwrap().offset, 0);
        assert_eq!(tail.fragments().next().unwrap().offset, 2);
        assert_eq!(tail.fragments().next().unwrap().origin.unwrap().read_at, at);
        first.quarantine();
        tail.quarantine();
        first.append(&mut tail);
        assert_eq!(first.as_bytes(), b"abcdef");
        assert_eq!(first.spans.len(), 1);
        assert!(first.spans[0].quarantined);
        let whole = first.split_off(0);
        assert!(first.is_empty());
        let mut whole = whole;
        assert!(whole.split_off(whole.len()).is_empty());
        assert_eq!(whole.fragments().next().unwrap().origin.unwrap().total, 6);
    }
    #[test]
    fn multiple_reads_remain_distinct_and_empty_does_not_allocate() {
        let mut source = OutputSource::default();
        let at = Instant::now();
        assert!(source.batch(vec![], at).is_empty());
        let mut data = source.batch(vec![1], at);
        data.extend(source.batch(vec![2], at));
        let origins: Vec<_> = data
            .fragments()
            .map(|f| f.origin.unwrap().sequence)
            .collect();
        assert_eq!(origins, [1, 2]);
    }
    #[test]
    fn overflow_loses_only_provenance_and_recovers_at_later_batch() {
        let mut source = OutputSource::default();
        let mut data = OutputBuffer::default();
        for _ in 0..=MAX_ORIGIN_SPANS {
            data.extend(source.batch(vec![42], Instant::now()));
        }
        assert_eq!(data.len(), MAX_ORIGIN_SPANS + 1);
        assert_eq!(data.spans.len(), 1);
        assert!(data.spans.capacity() < MAX_ORIGIN_SPANS / 4);
        assert!(data.spans[0].origin.is_none());
        assert!(data.spans[0].quarantined);
        data.extend(source.batch(vec![7], Instant::now()));
        assert_eq!(data.spans.len(), 2);
        assert!(data.spans[1].origin.is_some());
    }
    #[cfg(all(unix, feature = "session-actor"))]
    #[test]
    fn frame_scratch_reuses_small_slices_and_releases_large_allocations() {
        let mut source = OutputSource::default();
        let mut large = source.batch(vec![7; 1024 * 1024], Instant::now());
        let mut frame = OutputBuffer::default();
        assert!(frame.try_fill_from(&mut large, 4096));
        let bytes = frame.as_bytes().as_ptr();
        let spans = frame.spans.as_slices().0.as_ptr();
        frame = frame.recycle_prefix();
        assert!(frame.try_fill_from(&mut large, 4096));
        assert_eq!(frame.as_bytes().as_ptr(), bytes);
        assert_eq!(frame.spans.as_slices().0.as_ptr(), spans);
        assert_eq!(frame.fragments().next().unwrap().offset, 4096);
        frame = frame.recycle_prefix();
        assert!(frame.try_fill_from(&mut large, 65537));
        assert_eq!(frame.recycle_prefix().bytes.capacity(), 0);

        let mut many = OutputBuffer::default();
        for _ in 0..MAX_ORIGIN_SPANS {
            many.extend(source.batch(vec![1], Instant::now()));
        }
        assert!(!many.try_fill_from(&mut large, MAX_ORIGIN_SPANS + 1));
        assert_eq!(many.recycle_prefix().spans.capacity(), 0);
    }

    #[cfg(all(unix, feature = "session-actor"))]
    #[test]
    fn mixed_frame_does_not_retain_a_large_read_for_a_tiny_suffix() {
        let mut source = OutputSource::default();
        let mut prefix = source.batch(vec![1; 512], Instant::now());
        let mut rest = source.batch(vec![2; 65536], Instant::now());
        let origin = rest.spans[0].origin;
        assert!(prefix.try_fill_from(&mut rest, 65536));
        assert!(rest.bytes.capacity() <= 1024);
        assert_eq!(rest.as_bytes(), &[2; 512]);
        assert_eq!(rest.spans[0].offset, 65536 - 512);
        assert_eq!(rest.spans[0].origin, origin);
        assert!(!rest.spans[0].quarantined);
    }

    #[cfg(all(unix, feature = "session-actor"))]
    #[test]
    fn frame_scratch_preserves_mixed_origins_across_every_short_cut() {
        let mut source = OutputSource::default();
        let mut batch = source.batch(b"first".to_vec(), Instant::now());
        batch.extend(OutputBuffer::from_parts(b"???".to_vec(), None));
        batch.quarantine();
        batch.extend(source.batch(b"last-origin".to_vec(), Instant::now()));
        let mut frame = OutputBuffer::default();
        for take in 1..=batch.len() / 2 {
            let mut expected = batch.clone();
            let suffix = expected.split_off(take);
            let mut rest = batch.clone();
            assert!(frame.try_fill_from(&mut rest, take));
            assert_eq!(frame.bytes, expected.bytes);
            assert_eq!(frame.spans, expected.spans);
            assert_eq!(rest.bytes, suffix.bytes);
            assert_eq!(rest.spans, suffix.spans);
            frame = frame.recycle_prefix();
        }
    }

    #[test]
    fn every_split_point_preserves_bytes_and_source_spans() {
        let mut source = OutputSource::default();
        let mut data = OutputBuffer::default();
        for bytes in [b"a".as_slice(), b"bcd", b"ef"] {
            data.extend(source.batch(bytes.to_vec(), Instant::now()));
        }
        for at in 0..=data.len() {
            let mut left = data.clone();
            let mut right = left.split_off(at);
            assert_eq!(left.len(), at);
            assert_eq!(right.len(), data.len() - at);
            left.append(&mut right);
            assert_eq!(left.bytes, data.bytes);
            assert_eq!(left.spans, data.spans);
        }
    }
    #[test]
    fn repeated_small_polls_retain_the_unread_allocation_and_offsets() {
        let mut source = OutputSource::default();
        let bytes: Vec<_> = (0..65536).map(|n| (n % 251) as u8).collect();
        let mut batch = source.batch(bytes.clone(), Instant::now());
        let original = batch.as_bytes().as_ptr();
        let origin = batch.fragments().next().unwrap().origin;
        batch.quarantine();
        let mut offset = 0;
        while !batch.is_empty() {
            let at = 257.min(batch.len());
            let tail = batch.split_off(at);
            let fragment = batch.fragments().next().unwrap();
            assert_eq!(fragment.bytes, &bytes[offset..offset + at]);
            assert_eq!(fragment.offset, offset);
            assert_eq!(fragment.origin, origin);
            assert!(fragment.quarantined);
            offset += at;
            if tail.len() >= at {
                assert_eq!(tail.as_bytes().as_ptr(), original.wrapping_add(offset));
            }
            batch = tail;
        }
        assert_eq!(offset, bytes.len());
    }

    #[test]
    fn parking_a_small_tail_releases_the_reader_allocation_once() {
        const BATCH: usize = 1024 * 1024;
        const FRAME: usize = 4096;
        let mut source = OutputSource::default();
        let mut batch = source.batch(vec![42; BATCH], Instant::now());
        let origin = batch.fragments().next().unwrap().origin;
        let original = batch.as_bytes().as_ptr();
        while batch.len() > FRAME {
            batch = batch.split_off(FRAME);
        }
        // Ordinary delivery has not moved or compacted the unread tail.
        assert_eq!(
            batch.as_bytes().as_ptr(),
            original.wrapping_add(BATCH - FRAME)
        );
        batch.quarantine();
        assert!(batch.bytes.capacity() <= FRAME * 2);
        let compact = batch.as_bytes().as_ptr();
        batch.quarantine();
        assert_eq!(batch.as_bytes().as_ptr(), compact);
        batch.extend(source.batch(b"new".to_vec(), Instant::now()));
        let fragments: Vec<_> = batch.fragments().collect();
        assert_eq!(fragments.len(), 2);
        assert_eq!(fragments[0].bytes, &[42; FRAME]);
        assert_eq!(fragments[0].offset, BATCH - FRAME);
        assert_eq!(fragments[0].origin, origin);
        assert!(fragments[0].quarantined);
        assert_eq!(fragments[1].bytes, b"new");
        assert!(!fragments[1].quarantined);
    }

    #[test]
    fn parking_trims_sparse_origin_storage_independently_of_bytes() {
        let mut source = OutputSource::default();
        let mut batch = OutputBuffer::default();
        for _ in 0..MAX_ORIGIN_SPANS - 1 {
            batch.extend(source.batch(vec![1], Instant::now()));
        }
        batch.extend(source.batch(vec![2; 65536], Instant::now()));
        let mut tail = batch.split_off(MAX_ORIGIN_SPANS - 1);
        let bytes = tail.as_bytes().as_ptr();
        let origin = tail.fragments().next().unwrap().origin;
        assert!(tail.spans.capacity() >= MAX_ORIGIN_SPANS);
        tail.quarantine();
        assert!(tail.spans.capacity() < MAX_ORIGIN_SPANS / 4);
        assert_eq!(tail.as_bytes().as_ptr(), bytes);
        let kept = tail.fragments().next().unwrap();
        assert_eq!(kept.origin, origin);
        assert_eq!(kept.bytes.len(), 65536);
        assert!(kept.quarantined);
    }

    #[test]
    fn appending_across_a_consumed_prefix_keeps_fragments_contiguous() {
        let mut source = OutputSource::default();
        let mut batch = source.batch(b"abcdefgh".to_vec(), Instant::now());
        let mut tail = batch.split_off(3);
        tail.quarantine();
        tail.extend(source.batch(b"ijk".to_vec(), Instant::now()));
        assert_eq!(tail.as_bytes(), b"defghijk");
        let fragments: Vec<_> = tail.fragments().collect();
        assert_eq!(fragments.len(), 2);
        assert_eq!(fragments[0].bytes, b"defgh");
        assert_eq!(fragments[0].offset, 3);
        assert!(fragments[0].quarantined);
        assert_eq!(fragments[1].bytes, b"ijk");
        assert_eq!(fragments[1].offset, 0);
        assert!(!fragments[1].quarantined);
        assert_eq!(tail.into_bytes(), b"defghijk");
    }

    #[test]
    fn missing_reader_time_never_becomes_a_fresh_delivery_timestamp() {
        let mut source = OutputSource::default();
        let data = source.coalesced(b"retained".to_vec(), None);
        assert_eq!(data.as_bytes(), b"retained");
        assert!(data.fragments().next().unwrap().origin.is_none());
    }
    #[test]
    fn source_epoch_exhaustion_never_reuses_an_identity() {
        let counter = AtomicU64::new(u64::MAX - 1);
        assert_eq!(allocate_epoch(&counter), Some(u64::MAX - 1));
        assert_eq!(allocate_epoch(&counter), None);
        assert_eq!(allocate_epoch(&counter), None);
    }
    #[test]
    fn exhaustion_keeps_bytes_without_reusing_sequence() {
        let mut source = OutputSource {
            source: Some(77),
            next: Some(u64::MAX),
        };
        let last = source.batch(vec![1], Instant::now());
        assert_eq!(last.spans[0].origin.unwrap().sequence, u64::MAX);
        let next = source.batch(vec![2], Instant::now());
        assert_eq!(next.as_bytes(), [2]);
        assert!(next.spans[0].origin.is_none());
    }
    #[test]
    fn owned_single_span_transfer_keeps_storage_and_capture_metadata() {
        for quarantined in [false, true] {
            let mut source = OutputSource::default();
            let at = Instant::now();
            let mut batch = source.batch(b"prefix-payload".to_vec(), at);
            let mut tail = batch.split_off(7);
            if quarantined {
                tail.quarantine();
            }
            let bytes = tail.as_bytes().as_ptr();
            let spans = tail.spans.as_slices().0.as_ptr();
            let expected = tail.spans.clone();
            let mut delivered = OutputBuffer::default();
            delivered.extend(tail);
            assert_eq!(delivered.as_bytes(), b"payload");
            assert_eq!(delivered.as_bytes().as_ptr(), bytes);
            assert_eq!(delivered.spans.as_slices().0.as_ptr(), spans);
            assert_eq!(delivered.spans, expected);
            assert_eq!(
                delivered
                    .fragments()
                    .next()
                    .unwrap()
                    .origin
                    .unwrap()
                    .read_at,
                at
            );
        }
    }

    #[test]
    fn owned_multi_span_transfer_recoalesces_after_quarantine() {
        let mut source = OutputSource::default();
        let mut left = source.batch(b"abcdef".to_vec(), Instant::now());
        let mut right = left.split_off(3);
        left.quarantine();
        left.append(&mut right);
        assert_eq!(left.spans.len(), 2);
        left.quarantine();
        let origin = left.spans[0].origin;
        let mut delivered = OutputBuffer::default();
        delivered.extend(left);
        assert_eq!(delivered.as_bytes(), b"abcdef");
        assert_eq!(
            delivered.spans,
            [OriginSpan {
                len: 6,
                origin,
                offset: 0,
                quarantined: true
            }]
        );
    }
}
