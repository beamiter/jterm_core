use super::SessionEvent;
use crate::exit_status::ExitTail;
use crate::output_batch::OutputBuffer;
use crossbeam_channel::{Receiver, TryRecvError};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Instant;

#[derive(Debug, PartialEq, Eq)]
pub enum OutputNotice {
    /// A disconnect can leave the real child status unavailable.
    Exited {
        code: Option<i32>,
        observed_at: Instant,
        tail: ExitTail,
    },
    Error(String),
}

#[derive(Debug, Default)]
pub struct OutputProgress {
    pub bytes_applied: usize,
    pub has_more: bool,
    /// Output already collected from the reader was held for a later poll.
    pub parked: bool,
    pub notice: Option<OutputNotice>,
}

/// Output receiver and the bytes and notices that precede its next delivery.
/// A session with this receiver has no raw event subscription.
pub struct OrderedOutput {
    events: Receiver<SessionEvent>,
    pub(super) ended: Arc<AtomicBool>,
    // When one more reader batch crosses the budget, keep the earlier
    // bytes separate until admission. Reuse the prefix for later slices.
    prefix: OutputBuffer,
    buffered: OutputBuffer,
    notice: Option<OutputNotice>,
    finished: bool,
    exit_tail: ExitTail,
}

impl OrderedOutput {
    pub(super) fn new(events: Receiver<SessionEvent>) -> Self {
        Self {
            events,
            ended: Arc::new(AtomicBool::new(false)),
            prefix: OutputBuffer::default(),
            buffered: OutputBuffer::default(),
            notice: None,
            finished: false,
            exit_tail: ExitTail::default(),
        }
    }

    pub(super) fn buffered_bytes(&self) -> usize {
        self.prefix.len() + self.buffered.len()
    }

    pub(super) fn is_finished(&self) -> bool {
        self.finished
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.finished
            && (!self.buffered.is_empty()
                || self.notice.is_some()
                || !self.events.is_empty()
                || self.ended.load(Ordering::Acquire))
    }

    pub(super) fn discard_after_exit(&self) {
        while self.events.try_recv().is_ok() {}
    }

    pub(super) fn advance(
        &mut self,
        budget: usize,
        admit: impl FnOnce() -> bool,
        apply: impl FnOnce(&OutputBuffer, bool),
    ) -> OutputProgress {
        if self.finished {
            return OutputProgress::default();
        }

        // Collect at most one reader chunk beyond the budget, retaining its
        // origin and offset if the parser has to consume it across polls.
        while self.buffered_bytes() < budget && self.notice.is_none() {
            let notice = match self.events.try_recv() {
                Ok(SessionEvent::Output(batch)) => {
                    if !self.buffered.is_empty()
                        && batch.len() > budget - self.buffered.len()
                        && self.prefix.is_empty()
                    {
                        self.prefix = std::mem::replace(&mut self.buffered, batch);
                        break;
                    }
                    self.buffered.extend(batch);
                    continue;
                }
                Ok(SessionEvent::ExitTail(tail)) => {
                    self.exit_tail = tail;
                    continue;
                }
                Ok(SessionEvent::Error(error)) => OutputNotice::Error(error),
                Ok(SessionEvent::Exit(code)) => OutputNotice::Exited {
                    code: Some(code),
                    observed_at: Instant::now(),
                    tail: self.exit_tail,
                },
                Err(TryRecvError::Disconnected) => OutputNotice::Exited {
                    code: None,
                    observed_at: Instant::now(),
                    tail: self.exit_tail,
                },
                Err(TryRecvError::Empty) => break,
            };
            self.notice = Some(notice);
        }

        let admitted = budget != 0 && (self.buffered.is_empty() || admit());
        let mut prefix = std::mem::take(&mut self.prefix);
        if admitted && prefix.try_fill_from(&mut self.buffered, budget) {
            // A nonempty suffix remains. Any exit notice must wait for it.
            apply(&prefix, true);
            // Keep scratch only when another full frame remains.
            if self.buffered.len() >= budget {
                self.prefix = prefix.recycle_prefix();
            }
            return OutputProgress {
                bytes_applied: budget,
                has_more: true,
                ..OutputProgress::default()
            };
        }
        if !prefix.is_empty() {
            prefix.extend(std::mem::take(&mut self.buffered));
            self.buffered = prefix;
        }
        if !admitted {
            self.buffered.quarantine();
            return OutputProgress {
                has_more: self.has_pending(),
                parked: !self.buffered.is_empty(),
                ..OutputProgress::default()
            };
        }

        let mut batch = std::mem::take(&mut self.buffered);
        if batch.len() > budget {
            self.buffered = batch.split_off(budget);
        }
        let notice = if self.buffered.is_empty() {
            self.notice.take()
        } else {
            None
        };
        let has_more = !matches!(notice, Some(OutputNotice::Exited { .. }))
            && (batch.len() == budget || self.has_pending());
        if !batch.is_empty() {
            apply(&batch, has_more);
        }
        self.finished = matches!(notice, Some(OutputNotice::Exited { .. }));
        OutputProgress {
            bytes_applied: batch.len(),
            has_more,
            parked: false,
            notice,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exit_status::ExitTail;
    use crate::output_batch::OutputSource;
    use crossbeam_channel::bounded;

    #[test]
    fn parked_tail_retains_exit_and_origin_across_budgeted_polls() {
        let (sender, receiver) = bounded(4);
        let mut output = OrderedOutput::new(receiver);
        let mut source = OutputSource::default();
        let tail = source.batch(b"final".to_vec(), Instant::now());
        let origin = tail.fragments().next().unwrap().origin;
        sender.send(SessionEvent::Output(tail)).unwrap();
        sender
            .send(SessionEvent::ExitTail(ExitTail::LimitReached))
            .unwrap();
        sender.send(SessionEvent::Exit(37)).unwrap();

        let blocked = output.advance(16, || false, |_, _| panic!("gate is closed"));
        assert!(blocked.parked && blocked.has_more);
        assert!(blocked.notice.is_none());
        assert!(!output.is_finished());
        assert_eq!(output.buffered_bytes(), 5);
        let observed_by = Instant::now();

        sender
            .send(SessionEvent::Error("late writer error".into()))
            .unwrap();
        let first = output.advance(
            2,
            || true,
            |batch, backlogged| {
                let part = batch.fragments().next().unwrap();
                assert_eq!(part.bytes, b"fi");
                assert_eq!(part.origin, origin);
                assert_eq!(part.offset, 0);
                assert!(part.quarantined && backlogged);
            },
        );
        assert_eq!(first.bytes_applied, 2);
        assert!(first.has_more && first.notice.is_none());

        let last = output.advance(
            16,
            || true,
            |batch, backlogged| {
                let part = batch.fragments().next().unwrap();
                assert_eq!(part.bytes, b"nal");
                assert_eq!(part.origin, origin);
                assert_eq!(part.offset, 2);
                assert!(part.quarantined && !backlogged);
            },
        );
        assert_eq!(last.bytes_applied, 3);
        assert!(!last.has_more);
        assert!(
            matches!(last.notice, Some(OutputNotice::Exited { code: Some(37), observed_at, tail: ExitTail::LimitReached }) if observed_at <= observed_by)
        );
        assert!(output.is_finished());
        assert!(!output.has_pending());
        let done = output.advance(16, || unreachable!(), |_, _| unreachable!());
        assert!(done.notice.is_none());
    }

    #[test]
    fn mixed_budget_keeps_the_large_suffix_in_place_and_preserves_its_origin() {
        let (sender, receiver) = bounded(3);
        let mut output = OrderedOutput::new(receiver);
        let mut source = OutputSource::default();
        let at = Instant::now();
        let owner = crate::reply_owner::ReplyOwner {
            source: source.epoch().unwrap(),
            epoch: 7,
        };
        let large = source.coalesced_owned(vec![42; 65536], Some(at), Some(owner));
        let original = large.as_bytes().as_ptr();
        let origin = large.fragments().next().unwrap().origin;
        sender
            .send(SessionEvent::Output(source.batch(b"first".to_vec(), at)))
            .unwrap();
        sender.send(SessionEvent::Output(large)).unwrap();
        sender.send(SessionEvent::Exit(17)).unwrap();
        let applied = output.advance(
            4096,
            || sender.len() == 1,
            |data, more| {
                assert!(more);
                let fragments: Vec<_> = data.fragments().collect();
                assert_eq!(fragments.len(), 2);
                assert_eq!(fragments[0].bytes, b"first");
                assert_eq!(fragments[1].bytes, &[42; 4091]);
                assert_eq!(fragments[1].offset, 0);
                assert_eq!(fragments[1].origin, origin);
            },
        );
        assert_eq!(applied.bytes_applied, 4096);
        assert!(applied.has_more && applied.notice.is_none());
        assert_eq!(output.buffered_bytes(), 65536 - 4091);
        let last = output.advance(
            65536,
            || true,
            |data, more| {
                assert!(!more);
                let part = data.fragments().next().unwrap();
                assert_eq!(part.bytes.as_ptr(), original.wrapping_add(4091));
                assert_eq!(part.offset, 4091);
                assert_eq!(part.origin, origin);
                assert!(!part.quarantined);
            },
        );
        assert!(matches!(
            last.notice,
            Some(OutputNotice::Exited { code: Some(17), .. })
        ));
    }

    #[test]
    fn mixed_frame_can_take_most_of_a_read_without_copying_its_suffix() {
        let (sender, receiver) = bounded(3);
        let mut output = OrderedOutput::new(receiver);
        let mut source = OutputSource::default();
        let first = source.batch(vec![1; 4096], Instant::now());
        let next = source.batch(vec![2; 65536], Instant::now());
        let original = next.as_bytes().as_ptr();
        let origin = next.fragments().next().unwrap().origin;
        sender.send(SessionEvent::Output(first)).unwrap();
        sender.send(SessionEvent::Output(next)).unwrap();
        sender.send(SessionEvent::Exit(17)).unwrap();
        let first = output.advance(
            45056,
            || true,
            |batch, more| {
                assert!(more);
                let parts: Vec<_> = batch.fragments().collect();
                assert_eq!(parts.len(), 2);
                assert_eq!(parts[0].bytes, &[1; 4096]);
                assert_eq!(parts[1].bytes, &[2; 40960]);
                assert_eq!(parts[1].origin, origin);
                assert_eq!(parts[1].offset, 0);
            },
        );
        assert!(first.notice.is_none());
        assert_eq!(output.buffered_bytes(), 24576);
        let last = output.advance(
            45056,
            || true,
            |batch, more| {
                assert!(!more);
                let part = batch.fragments().next().unwrap();
                assert_eq!(part.bytes.as_ptr(), original.wrapping_add(40960));
                assert_eq!(part.bytes, &[2; 24576]);
                assert_eq!(part.offset, 40960);
                assert_eq!(part.origin, origin);
            },
        );
        assert!(matches!(
            last.notice,
            Some(OutputNotice::Exited { code: Some(17), .. })
        ));
    }

    #[test]
    fn parked_mixed_output_reuses_frame_storage_without_losing_read_offsets() {
        let (sender, receiver) = bounded(17);
        let mut output = OrderedOutput::new(receiver);
        let mut source = OutputSource::default();
        let mut origins = Vec::new();
        for byte in 0..16 {
            let batch = source.batch(vec![byte; 4096], Instant::now());
            origins.push(batch.fragments().next().unwrap().origin);
            sender.send(SessionEvent::Output(batch)).unwrap();
        }
        sender.send(SessionEvent::Exit(23)).unwrap();
        assert!(
            output
                .advance(65536, || false, |_, _| unreachable!())
                .parked
        );
        let mut scratch = None;
        for frame in 0..64 {
            let step = output.advance(
                1024,
                || true,
                |batch, more| {
                    assert!(more);
                    let part = batch.fragments().next().unwrap();
                    assert_eq!(part.origin, origins[frame / 4]);
                    assert_eq!(part.bytes, &[u8::try_from(frame / 4).unwrap(); 1024]);
                    assert_eq!(part.offset, frame % 4 * 1024);
                    assert!(part.quarantined);
                    if frame < 63 {
                        assert_eq!(
                            *scratch.get_or_insert(part.bytes.as_ptr()),
                            part.bytes.as_ptr()
                        );
                    }
                },
            );
            assert_eq!(step.bytes_applied, 1024);
            assert!(step.notice.is_none());
            if frame < 63 {
                assert_eq!(Some(output.prefix.as_bytes().as_ptr()), scratch);
            }
        }
        let exit = output.advance(1024, || unreachable!(), |_, _| unreachable!());
        assert!(matches!(
            exit.notice,
            Some(OutputNotice::Exited { code: Some(23), .. })
        ));
    }

    #[test]
    fn closed_gate_parks_both_sides_of_a_mixed_budget_boundary() {
        let (sender, receiver) = bounded(3);
        let mut output = OrderedOutput::new(receiver);
        let mut source = OutputSource::default();
        for data in [b"a".as_slice(), b"bcdefghi", b"later"] {
            sender
                .send(SessionEvent::Output(
                    source.batch(data.to_vec(), Instant::now()),
                ))
                .unwrap();
        }
        let held = output.advance(3, || false, |_, _| unreachable!());
        assert!(held.parked && held.has_more);
        assert_eq!(output.buffered_bytes(), 9);
        assert_eq!(sender.len(), 1);
        let released = output.advance(
            32,
            || true,
            |data, _| {
                assert_eq!(data.as_bytes(), b"abcdefghilater");
                let parts = data.fragments().collect::<Vec<_>>();
                assert_eq!(parts.len(), 3);
                assert!(parts[0].quarantined && parts[1].quarantined);
                assert_eq!(parts[1].bytes, b"bcdefghi");
                assert!(!parts[2].quarantined);
            },
        );
        assert!(!released.has_more);
    }

    #[test]
    fn zero_budget_preserves_channel_and_disconnect_follows_the_final_bytes() {
        let (sender, receiver) = bounded(1);
        let mut output = OrderedOutput::new(receiver);
        sender
            .send(SessionEvent::Output(OutputBuffer::from_parts(
                b"a".to_vec(),
                None,
            )))
            .unwrap();
        let idle = output.advance(0, || unreachable!(), |_, _| unreachable!());
        assert!(idle.has_more && !idle.parked && idle.notice.is_none());
        assert_eq!(sender.len(), 1);
        drop(sender);

        let drained = output.advance(16, || true, |batch, _| assert_eq!(batch.as_bytes(), b"a"));
        assert_eq!(drained.bytes_applied, 1);
        assert!(matches!(
            drained.notice,
            Some(OutputNotice::Exited { code: None, .. })
        ));
        assert!(output.is_finished());
    }
}
