use crate::process_input_budget::{shared_budget, Charge};
use jterm_engine::terminal::BracketedPasteFraming;
use std::{collections::VecDeque, num::NonZeroU16};

pub(super) const INPUT_LIMIT: usize = 16 * 1024;
pub(super) const WRITE_BATCH: usize = 4096;

/// Append an already admitted input or reply. Take over large payloads,
/// but keep a larger warm queue for bursts and never retain an oversized
/// caller allocation. Small batches often share the queue with later events.
#[inline]
pub(super) fn append_batch(queue: &mut VecDeque<u8>, batch: Vec<u8>, limit: usize) {
    debug_assert!(batch.len() <= limit - queue.len());
    if batch.len() >= INPUT_LIMIT / 2
        && queue.is_empty()
        && queue.capacity() <= batch.capacity()
        && batch.capacity() <= limit
    {
        *queue = batch.into();
        return;
    }
    // The usual doubling strategy can overshoot the entire queue limit
    // on the first append to a large, exactly sized batch.
    if queue.capacity() - queue.len() < batch.len() && queue.capacity() > limit / 2 {
        queue.reserve_exact(limit - queue.len());
    }
    queue.extend(batch);
}

// Keep the original contiguous payload batch and track opaque logical
// boundaries separately. At most one metadata entry per pending byte; empty
// events do not allocate anything. Only the oldest event can be partial.
pub(super) struct InputQueue {
    bytes: VecDeque<u8>,
    lengths: VecDeque<InputRecord>,
    head_written: u16,
    charge: Charge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InputRecord {
    length: NonZeroU16,
    paste_framing: Option<BracketedPasteFraming>,
}

impl Default for InputQueue {
    fn default() -> Self {
        Self::with_charge(shared_budget().empty_charge())
    }
}

impl InputQueue {
    fn with_charge(charge: Charge) -> Self {
        Self {
            bytes: VecDeque::new(),
            lengths: VecDeque::new(),
            head_written: 0,
            charge,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.bytes.len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub(super) fn clear(&mut self) {
        self.consume_all();
        // A cancelled burst of one-byte events can leave a large metadata
        // table. Successful writes keep that storage for the next burst.
        if self.lengths.capacity() > INPUT_LIMIT / std::mem::size_of::<InputRecord>() {
            self.lengths = VecDeque::new();
        }
    }

    fn consume_all(&mut self) {
        let pending = self.bytes.len();
        self.bytes.clear();
        self.lengths.clear();
        self.head_written = 0;
        self.charge.release(pending);
        // A streamed paste can otherwise leave several ordinary queues'
        // worth of storage in an idle session.
        if self.bytes.capacity() > INPUT_LIMIT {
            self.bytes = VecDeque::new();
        }
    }

    pub(super) fn enqueue(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        self.enqueue_record(bytes, INPUT_LIMIT, None)
    }

    pub(super) fn enqueue_paste(
        &mut self,
        bytes: Vec<u8>,
        limit: usize,
        framing: Option<BracketedPasteFraming>,
    ) -> Result<(), String> {
        self.enqueue_record(bytes, limit, framing)
    }

    fn enqueue_record(
        &mut self,
        bytes: Vec<u8>,
        limit: usize,
        paste_framing: Option<BracketedPasteFraming>,
    ) -> Result<(), String> {
        let limit = limit.min(u16::MAX as usize);
        if bytes.len() > limit.saturating_sub(self.len()) {
            return Err("input queue full; event not accepted".into());
        }
        if let Some(length) = NonZeroU16::new(bytes.len() as u16) {
            self.charge
                .try_add(bytes.len(), false)
                .map_err(|_| "process input queue full; event not accepted")?;
            append_batch(&mut self.bytes, bytes, limit);
            self.lengths.push_back(InputRecord {
                length,
                paste_framing,
            });
        }
        Ok(())
    }

    pub(super) fn partial_remaining(&self) -> Option<usize> {
        if self.head_written == 0 {
            return None;
        }
        Some(usize::from(
            self.lengths.front().unwrap().length.get() - self.head_written,
        ))
    }

    /// Repair only the current accepted paste prefix. The payload and later
    /// logical events are discarded when the input owner retires.
    pub(super) fn paste_repair(&self) -> Option<Vec<u8>> {
        let record = self.lengths.front()?;
        if self.head_written == 0 {
            return None;
        }
        let framing = record.paste_framing?;
        let open = framing.opening();
        let close = framing.closing();
        let written = usize::from(self.head_written);
        let length = usize::from(record.length.get());
        let mut repair = open[written.min(open.len())..].to_vec();
        repair.extend_from_slice(&close[written.saturating_sub(length - close.len())..]);
        Some(repair)
    }

    pub(super) fn flush_partial(
        &mut self,
        write: impl FnOnce(&[u8], NonZeroU16, usize) -> Result<usize, String>,
    ) -> Result<(), String> {
        let remaining = self
            .partial_remaining()
            .ok_or("missing partial input head")?;
        let prefix = NonZeroU16::new(self.head_written).unwrap();
        self.flush_prefix(remaining, |offer| write(offer, prefix, remaining))
    }

    pub(super) fn flush(
        &mut self,
        write: impl FnOnce(&[u8]) -> Result<usize, String>,
    ) -> Result<(), String> {
        self.flush_prefix(self.len(), write)
    }

    fn flush_prefix(
        &mut self,
        available: usize,
        write: impl FnOnce(&[u8]) -> Result<usize, String>,
    ) -> Result<(), String> {
        let limit = WRITE_BATCH.min(available);
        if limit == 0 {
            return Ok(());
        }
        // A wrapped tail does not require moving the queue when the entire
        // offered prefix (possibly only one partial event) is contiguous.
        let (front, _) = self.bytes.as_slices();
        let offer = if front.len() >= limit {
            &front[..limit]
        } else {
            &self.bytes.make_contiguous()[..limit]
        };
        let written = write(offer)?;
        assert!(written <= limit, "writer exceeded offered input prefix");
        if written == self.len() {
            // All logical boundaries were consumed, including any partial
            // head. No per-record walk is necessary for the common drain.
            self.consume_all();
            return Ok(());
        }
        if written == 0 {
            return Ok(());
        }
        self.bytes.drain(..written);
        self.charge.release(written);
        let mut remaining = written;
        while remaining > 0 {
            let available = self.lengths.front().unwrap().length.get() - self.head_written;
            if remaining < usize::from(available) {
                self.head_written += remaining as u16;
                break;
            }
            self.lengths.pop_front();
            self.head_written = 0;
            remaining -= usize::from(available);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process_input_budget::Budget;
    use std::sync::Arc;

    #[test]
    fn streamed_paste_uses_its_own_storage_and_drops_it_when_idle() {
        let limit = u16::MAX as usize;
        let budget = Arc::new(Budget::new(limit, 0));
        for cancel in [false, true] {
            let mut queue = InputQueue::with_charge(budget.empty_charge());
            let mut paste = vec![b'x'; limit];
            let framing = BracketedPasteFraming::SevenBit;
            paste[..6].copy_from_slice(framing.opening());
            paste[limit - 6..].copy_from_slice(framing.closing());
            let first = paste.as_ptr();
            queue.enqueue_paste(paste, limit, Some(framing)).unwrap();
            assert_eq!(queue.bytes.as_slices().0.as_ptr(), first);
            assert_eq!(budget.usage().reserved_bytes, limit);
            queue
                .flush(|chunk| {
                    assert_eq!(chunk.as_ptr(), first);
                    assert_eq!(chunk.len(), WRITE_BATCH);
                    Ok(3)
                })
                .unwrap();
            assert_eq!(queue.paste_repair().unwrap(), b"00~\x1b[201~");
            if cancel {
                queue.clear();
            } else {
                while !queue.is_empty() {
                    let offset = limit - queue.len();
                    queue
                        .flush_partial(|bytes, prefix, remaining| {
                            assert_eq!(bytes.as_ptr(), first.wrapping_add(offset));
                            assert_eq!(usize::from(prefix.get()), offset);
                            assert_eq!(remaining, limit - offset);
                            Ok(bytes.len())
                        })
                        .unwrap();
                }
            }
            assert_eq!(budget.usage().reserved_bytes, 0);
            assert!(queue.bytes.capacity() <= INPUT_LIMIT);
            assert!(queue.lengths.is_empty());
            assert_eq!(queue.partial_remaining(), None);
        }
    }

    #[test]
    fn owned_batches_keep_a_warm_queue_and_refuse_excess_capacity() {
        let mut queue = InputQueue::default();
        let mut excess = Vec::with_capacity(INPUT_LIMIT * 8);
        excess.resize(INPUT_LIMIT / 2, 1);
        queue.enqueue(excess).unwrap();
        assert!(queue.bytes.capacity() <= INPUT_LIMIT);
        queue.enqueue(vec![2; INPUT_LIMIT / 2]).unwrap();
        let storage = queue.bytes.as_slices().0.as_ptr();
        while !queue.is_empty() {
            queue.flush(|chunk| Ok(chunk.len())).unwrap();
        }
        queue.enqueue(vec![3; WRITE_BATCH]).unwrap();
        assert_eq!(queue.bytes.as_slices().0.as_ptr(), storage);
        queue.enqueue(vec![4; WRITE_BATCH]).unwrap();
        assert_eq!(queue.bytes.as_slices().0.as_ptr(), storage);
        queue
            .flush(|chunk| {
                assert_eq!(chunk, &[3; WRITE_BATCH]);
                Ok(chunk.len())
            })
            .unwrap();
        assert_eq!(queue.bytes, VecDeque::from([4; WRITE_BATCH]));
        assert_eq!(queue.partial_remaining(), None);
    }

    #[test]
    fn paste_repair_covers_every_partial_marker_and_excludes_opaque_records() {
        for framing in [
            BracketedPasteFraming::SevenBit,
            BracketedPasteFraming::EightBit,
        ] {
            let open = framing.opening();
            let close = framing.closing();
            let paste = [open, b"payload", close].concat();
            for written in 0..=paste.len() {
                let mut queue = InputQueue::default();
                queue
                    .enqueue_paste(paste.clone(), INPUT_LIMIT, Some(framing))
                    .unwrap();
                queue.flush(|_| Ok(written)).unwrap();
                let expected = match written {
                    0 => None,
                    n if n == paste.len() => None,
                    n if n < open.len() => Some([&open[n..], close].concat()),
                    n if n <= paste.len() - close.len() => Some(close.to_vec()),
                    n => Some(close[n - (paste.len() - close.len())..].to_vec()),
                };
                assert_eq!(
                    queue.paste_repair(),
                    expected,
                    "{framing:?} written={written}"
                );
            }
        }
        let paste = b"\x9b200~payload\x9b201~";
        let mut queue = InputQueue::default();
        queue.enqueue(paste.to_vec()).unwrap();
        queue.flush(|_| Ok(3)).unwrap();
        assert!(queue.paste_repair().is_none());
        queue.clear();
        queue
            .enqueue_paste(b"unbracketed".to_vec(), INPUT_LIMIT, None)
            .unwrap();
        queue.flush(|_| Ok(3)).unwrap();
        assert!(queue.paste_repair().is_none());
    }

    #[test]
    fn accepted_owner_bytes_across_sessions_share_the_cap_and_release_only_on_write() {
        let budget = Arc::new(Budget::new(12, 4));
        let mut first = InputQueue::with_charge(budget.empty_charge());
        let mut second = InputQueue::with_charge(budget.empty_charge());
        first.enqueue(b"abcde".to_vec()).unwrap();
        second.enqueue(b"fgh".to_vec()).unwrap();
        let message = b"ij".to_vec();
        assert!(second.enqueue(message.clone()).is_err());
        assert_eq!(second.bytes, VecDeque::from(*b"fgh"));
        assert!(first.flush(|_| Err("closed".into())).is_err());
        first.flush(|_| Ok(0)).unwrap();
        assert_eq!(budget.usage().reserved_bytes, 8);

        first
            .flush(|offered| {
                assert_eq!(offered, b"abcde");
                Ok(2)
            })
            .unwrap();
        assert_eq!(first.partial_remaining(), Some(3));
        assert_eq!(budget.usage().reserved_bytes, 6);
        second.enqueue(message).unwrap();
        assert_eq!(second.bytes, VecDeque::from(*b"fghij"));
        first.clear();
        assert_eq!(budget.usage().reserved_bytes, 5);
        drop(second);
        assert_eq!(budget.usage().reserved_bytes, 0);
    }

    #[test]
    fn empty_events_have_no_metadata_and_single_byte_events_bound_it() {
        let mut queue = InputQueue::default();
        for _ in 0..20000 {
            queue.enqueue(Vec::new()).unwrap();
        }
        assert!(queue.is_empty());
        assert_eq!(queue.lengths.capacity(), 0);
        for _ in 0..INPUT_LIMIT {
            queue.enqueue(vec![7]).unwrap();
        }
        assert_eq!(queue.len(), INPUT_LIMIT);
        assert_eq!(queue.lengths.len(), INPUT_LIMIT);
        let full = (queue.bytes.clone(), queue.lengths.clone());
        queue.enqueue(Vec::new()).unwrap();
        assert!(queue.enqueue(vec![8]).is_err());
        assert_eq!(queue.bytes, full.0);
        assert_eq!(queue.lengths, full.1);
        queue.flush(|batch| Ok(batch.len())).unwrap();
        assert_eq!(queue.len(), INPUT_LIMIT - WRITE_BATCH);
        assert_eq!(queue.lengths.len(), INPUT_LIMIT - WRITE_BATCH);
        assert_eq!(queue.head_written, 0);
        queue.clear();
        assert!(queue.is_empty());
        assert!(queue.lengths.is_empty());
        assert_eq!(queue.lengths.capacity(), 0);
        assert!(queue.bytes.capacity() <= INPUT_LIMIT);
        assert_eq!(full.0.len(), INPUT_LIMIT);
    }

    #[test]
    fn positive_counts_cross_frame_boundaries_zero_and_error_leave_offsets() {
        let mut queue = InputQueue::default();
        for event in [b"a".as_slice(), b"bcde", b"fgh", b"i"] {
            queue.enqueue(event.to_vec()).unwrap();
        }
        queue
            .flush(|batch| {
                assert_eq!(batch, b"abcdefghi");
                Ok(3)
            })
            .unwrap();
        assert_eq!(queue.head_written, 2);
        let partly_written = (
            queue.bytes.clone(),
            queue.lengths.clone(),
            queue.head_written,
        );
        queue
            .flush(|batch| {
                assert_eq!(batch, b"defghi");
                Ok(0)
            })
            .unwrap();
        assert!(queue.flush(|_| Err("write failed".into())).is_err());
        assert_eq!(queue.bytes, partly_written.0);
        assert_eq!(queue.lengths, partly_written.1);
        assert_eq!(queue.head_written, partly_written.2);
        queue
            .flush(|batch| {
                assert_eq!(batch, b"defghi");
                Ok(3)
            })
            .unwrap();
        assert_eq!(queue.head_written, 1);
        assert_eq!(queue.lengths.front().unwrap().length.get(), 3);
        queue
            .flush(|batch| {
                assert_eq!(batch, b"ghi");
                Ok(batch.len())
            })
            .unwrap();
        assert!(queue.is_empty());
        assert!(queue.lengths.is_empty());
        assert_eq!(queue.head_written, 0);
        queue.flush(|_| panic!("no write without bytes")).unwrap();
        assert_eq!(partly_written.2, 2);
        assert_eq!(partly_written.0.len(), 6);
    }

    #[test]
    #[should_panic]
    fn invalid_writer_count_over_pending_bytes_still_panics() {
        let mut queue = InputQueue::default();
        queue.enqueue(vec![1]).unwrap();
        let _ = queue.flush(|_| Ok(2));
    }

    #[test]
    #[should_panic(expected = "writer exceeded offered input prefix")]
    fn invalid_partial_count_cannot_consume_the_next_event() {
        let mut queue = InputQueue::default();
        queue.enqueue(b"ab".to_vec()).unwrap();
        queue.enqueue(b"c".to_vec()).unwrap();
        queue.flush(|_| Ok(1)).unwrap();
        let _ = queue.flush_partial(|offer, _, _| Ok(offer.len() + 1));
    }

    #[test]
    fn short_writes_keep_a_contiguous_front_batch_in_place() {
        let budget = Arc::new(Budget::new(INPUT_LIMIT, 0));
        let mut queue = InputQueue::with_charge(budget.empty_charge());
        let data: Vec<_> = (0..INPUT_LIMIT).map(|i| (i % 251) as u8).collect();
        queue.enqueue(data.clone()).unwrap();
        for offset in 0..128 {
            let start = queue.bytes.as_slices().0.as_ptr();
            queue
                .flush(|offer| {
                    assert_eq!(offer, &data[offset..offset + WRITE_BATCH]);
                    assert_eq!(offer.as_ptr(), start);
                    Ok(1)
                })
                .unwrap();
            assert_eq!(budget.usage().reserved_bytes, INPUT_LIMIT - 1);
            queue.enqueue(vec![42]).unwrap();
        }
        assert_eq!(queue.bytes.as_slices().1.len(), 128);
        assert_eq!(queue.partial_remaining(), Some(INPUT_LIMIT - 128));
        assert_eq!(budget.usage().reserved_bytes, INPUT_LIMIT);
    }

    #[test]
    fn partial_offer_stays_in_place_until_a_write_crosses_the_wrap() {
        let mut queue = InputQueue::default();
        queue.enqueue(vec![1; INPUT_LIMIT]).unwrap();
        for _ in 0..3 {
            queue.flush(|batch| Ok(batch.len())).unwrap();
        }
        queue.flush(|_| Ok(11)).unwrap();
        queue.enqueue(vec![2; WRITE_BATCH]).unwrap();
        let start = queue.bytes.as_slices().0.as_ptr();
        queue
            .flush_partial(|offer, prefix, remaining| {
                assert_eq!(usize::from(prefix.get()), INPUT_LIMIT - WRITE_BATCH + 11);
                assert_eq!(remaining, WRITE_BATCH - 11);
                assert_eq!(offer, &[1; WRITE_BATCH - 11]);
                assert_eq!(offer.as_ptr(), start);
                Ok(0)
            })
            .unwrap();

        queue
            .flush(|offer| {
                assert_eq!(offer.len(), WRITE_BATCH);
                assert_eq!(&offer[..WRITE_BATCH - 11], &[1; WRITE_BATCH - 11]);
                assert_eq!(&offer[WRITE_BATCH - 11..], &[2; 11]);
                Ok(offer.len())
            })
            .unwrap();
        assert_eq!(queue.head_written, 11);
        assert_eq!(queue.bytes, VecDeque::from([2; WRITE_BATCH - 11]));
    }

    #[test]
    fn exact_offers_and_wire_progress_match_old_contiguous_queue() {
        let mut queue = InputQueue::default();
        let mut old = VecDeque::new();
        for n in [3001, 1, 2000, 8192] {
            let data = (0..n).map(|i| (i % 251) as u8).collect::<Vec<_>>();
            old.extend(data.iter().copied());
            queue.enqueue(data).unwrap();
        }
        let mut written = 0;
        for count in [
            Ok(4096),
            Ok(0),
            Err("interrupted"),
            Ok(17),
            Ok(4096),
            Ok(4096),
            Ok(4096),
        ] {
            let limit = WRITE_BATCH.min(old.len());
            let old_offer = old.make_contiguous()[..limit].to_vec();
            let result = queue.flush(|offer| {
                assert_eq!(offer, old_offer);
                count
                    .map(|count| count.min(offer.len()))
                    .map_err(str::to_owned)
            });
            if let Ok(count) = count {
                let n = count.min(limit);
                old.drain(..n);
                written += n;
                assert!(result.is_ok());
            } else {
                assert!(result.is_err());
            }
            assert_eq!(queue.bytes, old);
            let measured = queue
                .lengths
                .iter()
                .map(|record| usize::from(record.length.get()))
                .sum::<usize>()
                - usize::from(queue.head_written);
            assert_eq!(measured, old.len());
        }
        assert!(queue.is_empty());
        assert_eq!(written, 13194);
        assert_eq!(queue.head_written, 0);
    }
}
