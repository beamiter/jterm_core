use super::*;

#[test]
fn short_writes_use_the_existing_message_storage_and_retain_opaque_bytes() {
    assert_eq!(
        std::mem::size_of::<WriteBytes>(),
        std::mem::size_of::<Vec<u8>>()
    );
    let queue = WriteQueue::new(WriteQueueLimits::PRODUCTION);
    for len in 1..=INLINE_WRITE_BYTES + 1 {
        let input: Vec<_> = (0..len).map(|i| (i * 73) as u8).collect();
        let mut owned = Vec::with_capacity(4096);
        owned.extend_from_slice(&input);
        let storage = owned.as_ptr();
        queue
            .try_enqueue_input(WriteOrigin::User, input.as_slice().into())
            .unwrap();
        queue.try_enqueue(owned).unwrap();
        for was_owned in [false, true] {
            let message = queue.take().unwrap();
            assert_eq!(message.bytes.as_slice(), input);
            assert_eq!(
                matches!(message.bytes, WriteBytes::Inline { .. }),
                len <= INLINE_WRITE_BYTES
            );
            if was_owned && len > INLINE_WRITE_BYTES {
                assert_eq!(message.bytes.as_slice().as_ptr(), storage);
            }
            queue.finish(&message);
        }
    }
    assert_eq!(queue.drained(), Ok(true));
}

#[test]
fn sparse_owned_write_keeps_only_the_small_payload_while_stalled() {
    let payload = vec![0x80; INLINE_WRITE_BYTES + 1];
    let budget = Arc::new(ProcessInputBudget::new(payload.len(), 0));
    let queue = WriteQueue::with_process_budget(WriteQueueLimits::PRODUCTION, Arc::clone(&budget));
    let mut buffer = Vec::with_capacity(1024 * 1024);
    buffer.extend_from_slice(&payload);
    queue.try_enqueue(buffer).unwrap();
    let message = queue.take().unwrap();
    let WriteBytes::Heap(bytes) = &message.bytes else {
        panic!("payload must exceed inline storage");
    };
    assert_eq!(bytes, &payload);
    assert!(bytes.capacity() < 4096);
    assert_eq!(budget.usage().reserved_bytes, payload.len());
    queue.finish(&message);
    drop(message);
    assert_eq!(budget.usage().reserved_bytes, 0);
}

#[test]
fn coalesced_writes_promote_only_after_admission_and_keep_one_charge() {
    let budget = Arc::new(ProcessInputBudget::new(INLINE_WRITE_BYTES + 3, 1));
    let mut queue =
        WriteQueue::with_process_budget(WriteQueueLimits::PRODUCTION, Arc::clone(&budget));
    queue.split = Some(SplitWriteLimits {
        user_bytes: 128,
        response_bytes: 128,
        entries: 1,
        coalesce_bytes: 128,
    });
    let prefix = [0xf1; INLINE_WRITE_BYTES - 1];
    queue
        .try_enqueue_input(WriteOrigin::User, prefix.as_slice().into())
        .unwrap();
    queue.try_enqueue(vec![0]).unwrap();
    assert!(matches!(
        queue.try_enqueue(vec![1, 2, 3]),
        Err(WriteError::Full { .. })
    ));
    assert!(matches!(
        queue.state.lock().pending[0].bytes,
        WriteBytes::Inline { .. }
    ));
    assert_eq!(budget.usage().reserved_bytes, INLINE_WRITE_BYTES);
    queue.try_enqueue(vec![1]).unwrap();
    queue
        .try_enqueue_input(WriteOrigin::User, [2].as_slice().into())
        .unwrap();
    let message = queue.take().unwrap();
    assert!(matches!(message.bytes, WriteBytes::Heap(_)));
    assert_eq!(
        message.bytes.as_slice(),
        [prefix.as_slice(), &[0, 1, 2]].concat()
    );
    assert_eq!(queue.state.lock().accounted_messages, 1);
    queue.finish(&message);
    assert_eq!(budget.usage().reserved_bytes, INLINE_WRITE_BYTES + 2);
    drop(message);
    assert_eq!(budget.usage().reserved_bytes, 0);
    assert_eq!(queue.drained(), Ok(true));
}

#[test]
fn shared_budget_counts_coalesced_and_in_flight_messages_and_reserves_replies() {
    let budget = Arc::new(ProcessInputBudget::new(20, 5));
    let first = WriteQueue::with_process_budget(WriteQueueLimits::PRODUCTION, Arc::clone(&budget));
    let mut second =
        WriteQueue::with_process_budget(WriteQueueLimits::PRODUCTION, Arc::clone(&budget));
    second.split = Some(SplitWriteLimits {
        user_bytes: 40,
        response_bytes: 40,
        entries: 10,
        coalesce_bytes: 10,
    });

    first.try_enqueue(vec![1; 10]).unwrap();
    let in_flight = first.take().unwrap();
    second.try_enqueue(vec![2; 3]).unwrap();
    second.try_enqueue(vec![3; 2]).unwrap();
    assert!(matches!(
        second.try_enqueue(vec![4]),
        Err(WriteError::Full {
            queued_bytes: 15,
            byte_capacity: 15,
            ..
        })
    ));
    assert_eq!(
        second.state.lock().pending[0].bytes.as_slice(),
        [2, 2, 2, 3, 3]
    );
    assert_eq!(second.state.lock().accounted_messages, 1);
    second
        .try_enqueue_input(WriteOrigin::Reply, vec![5; 5].into())
        .unwrap();
    assert!(matches!(
        second.try_enqueue_input(WriteOrigin::Reply, vec![6].into()),
        Err(WriteError::Full {
            queued_bytes: 20,
            byte_capacity: 20,
            ..
        })
    ));

    first.finish(&in_flight);
    assert_eq!(budget.usage().reserved_bytes, 20);
    drop(in_flight);
    assert_eq!(budget.usage().reserved_bytes, 10);
    second.close();
    assert_eq!(budget.usage().reserved_bytes, 0);
    assert_eq!(budget.usage().peak_reserved_bytes, 20);
}
use std::os::fd::BorrowedFd;

#[test]
fn a_blocking_descriptor_is_refused_before_workers_and_still_cleaned_up() {
    use std::os::unix::net::UnixStream;

    struct Transport {
        descriptor: UnixStream,
        cleanup: Sender<&'static str>,
    }
    impl AsFd for Transport {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.descriptor.as_fd()
        }
    }
    impl SessionTransport for Transport {
        fn read(&mut self, _: &mut [u8]) -> Result<ReadOutcome, String> {
            panic!("reader must not start")
        }
        fn write(&mut self, _: &[u8]) -> Result<WriteOutcome, String> {
            panic!("writer must not start")
        }
        fn resize(&mut self, _: usize, _: usize) -> Result<(), String> {
            panic!("resize is not part of startup")
        }
        fn is_alive(&mut self) -> bool {
            panic!("reader must not start")
        }
        fn try_reap(&mut self) -> Option<i32> {
            panic!("reader must not start")
        }
        fn wait_timeout(&mut self, _: u64) -> Result<i32, String> {
            panic!("reader must not start")
        }
        fn signal_terminate(&mut self) {
            self.cleanup.send("terminate").unwrap();
        }
        fn force_kill_and_reap(&mut self) {
            self.cleanup.send("reap").unwrap();
        }
    }
    let (descriptor, _peer) = UnixStream::pair().unwrap();
    descriptor.set_nonblocking(false).unwrap();
    let (cleanup, witness) = bounded(2);
    let result = SessionActor::start(
        Transport {
            descriptor,
            cleanup,
        },
        WakeSink::new(|| {}),
    );
    assert!(matches!(result, Err(message) if message == "PTY transport must be nonblocking"));
    assert_eq!(
        witness.recv_timeout(Duration::from_secs(2)).unwrap(),
        "terminate"
    );
    assert_eq!(
        witness.recv_timeout(Duration::from_secs(2)).unwrap(),
        "reap"
    );
}

#[test]
fn wake_only_follows_publication_and_stop_releases_a_full_event_queue() {
    use std::sync::atomic::AtomicUsize;

    let wake_count = Arc::new(AtomicUsize::new(0));
    let observed = wake_count.clone();
    let wake = WakeSink::new(move || {
        observed.fetch_add(1, Ordering::SeqCst);
    });
    let (event_tx, event_rx) = bounded(1);
    let (stop_tx, stop) = bounded::<()>(0);
    let events = WorkerEvents {
        tx: event_tx,
        stop,
        wake,
        output_progress: Arc::new(OutputExtentProgress::default()),
        input: Weak::new(),
        disconnect: None,
    };
    assert!(events.send(SessionEvent::Exit(7)));
    assert_eq!(wake_count.load(Ordering::SeqCst), 1);
    let (started_tx, started_rx) = bounded(0);
    let (finished_tx, finished_rx) = bounded(1);
    let worker = thread::spawn(move || {
        started_tx.send(()).unwrap();
        finished_tx
            .send(events.send(SessionEvent::Exit(8)))
            .unwrap();
    });
    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    drop(stop_tx);
    assert!(!finished_rx.recv_timeout(Duration::from_secs(2)).unwrap());
    worker.join().unwrap();
    assert_eq!(wake_count.load(Ordering::SeqCst), 1);
    assert!(matches!(event_rx.recv().unwrap(), SessionEvent::Exit(7)));
    assert!(event_rx.is_empty());
}

enum ExitDrainStep {
    Bytes(Vec<u8>),
    Stop(ReadOutcome),
    Error(&'static str),
}

fn exercise_exit_drain(
    steps: Vec<ExitDrainStep>,
    buffer_size: usize,
) -> (bool, Vec<SessionEvent>, usize) {
    let mut steps: std::collections::VecDeque<_> = steps.into();
    let mut events = Vec::new();
    let mut read_calls = 0;
    let result = drain_exited_pty_output(
        &mut OutputSource::default(),
        &mut vec![0; buffer_size],
        |buffer| {
            read_calls += 1;
            match steps.pop_front().expect("unexpected extra tail read") {
                ExitDrainStep::Bytes(mut bytes) => {
                    let count = buffer.len().min(bytes.len());
                    buffer[..count].copy_from_slice(&bytes[..count]);
                    if count < bytes.len() {
                        bytes.drain(..count);
                        steps.push_front(ExitDrainStep::Bytes(bytes));
                    }
                    Ok(ReadOutcome::Data(count))
                }
                ExitDrainStep::Stop(outcome) => Ok(outcome),
                ExitDrainStep::Error(error) => Err(error.to_string()),
            }
        },
        |event| {
            events.push(event);
            true
        },
        || false,
    );
    (result, events, read_calls)
}

#[test]
fn exited_tail_keeps_the_same_reader_epoch_and_sequence_allocator() {
    let mut source = OutputSource::default();
    let read_at = std::time::Instant::now();
    let ordinary = source.coalesced(b"before".to_vec(), Some(read_at));
    let first = ordinary.fragments().next().unwrap().origin.unwrap();
    let mut read_once = false;
    let mut events = Vec::new();
    let finish = drain_exited_pty_output(
        &mut source,
        &mut [0; 8],
        |buffer| {
            if read_once {
                return Ok(ReadOutcome::WouldBlock);
            }
            read_once = true;
            buffer[..4].copy_from_slice(b"tail");
            Ok(ReadOutcome::Data(4))
        },
        |event| {
            events.push(event);
            true
        },
        || false,
    );
    assert!(finish);
    let SessionEvent::Output(tail) = &events[0] else {
        panic!("missing tail");
    };
    let last = tail.fragments().next().unwrap().origin.unwrap();
    assert_eq!(last.source, first.source);
    assert_eq!(last.sequence, first.sequence + 1);
    assert!(last.read_at >= first.read_at);
}

#[test]
fn exited_tail_stops_immediately_at_would_block_eof_or_hangup() {
    for stop in [
        ReadOutcome::WouldBlock,
        ReadOutcome::Eof,
        ReadOutcome::Hangup,
    ] {
        let (finish, events, reads) = exercise_exit_drain(
            vec![
                ExitDrainStep::Bytes(b"tail".to_vec()),
                ExitDrainStep::Stop(stop),
                ExitDrainStep::Error("must never poll or wait after this stop"),
            ],
            8,
        );
        assert!(finish);
        assert_eq!(reads, 2);
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], SessionEvent::Output(bytes) if bytes.as_bytes() == b"tail"));
    }
}

#[test]
fn exited_tail_error_follows_retained_output_before_exit_permission() {
    let (finish, events, reads) = exercise_exit_drain(
        vec![
            ExitDrainStep::Bytes(b"tail".to_vec()),
            ExitDrainStep::Error("read fixture failure"),
        ],
        8,
    );
    assert!(finish);
    assert_eq!(reads, 2);
    assert_eq!(events.len(), 2);
    assert!(matches!(&events[0], SessionEvent::Output(bytes) if bytes.as_bytes() == b"tail"));
    assert!(matches!(
        &events[1],
        SessionEvent::ExitTail(ExitTail::ReadFailed)
    ));
}

#[test]
fn exited_tail_byte_cap_is_explicit_and_never_overread() {
    use crate::pty_reader::EXIT_TAIL_BYTES;

    let (finish, events, reads) = exercise_exit_drain(
        vec![ExitDrainStep::Bytes(vec![b'x'; EXIT_TAIL_BYTES + 1])],
        65_536,
    );
    assert!(finish);
    assert_eq!(reads, EXIT_TAIL_BYTES / 65_536);
    let bytes = events
        .iter()
        .map(|event| match event {
            SessionEvent::Output(bytes) => bytes.len(),
            _ => 0,
        })
        .sum::<usize>();
    assert_eq!(bytes, EXIT_TAIL_BYTES);
    assert!(matches!(
        events.last(),
        Some(SessionEvent::ExitTail(ExitTail::LimitReached))
    ));
}

#[test]
fn exited_tail_cancellation_and_receiver_loss_stop_without_exit_permission() {
    let finish = drain_exited_pty_output(
        &mut OutputSource::default(),
        &mut [0; 8],
        |_| panic!("cancelled tail must not read"),
        |_| panic!("cancelled tail must not publish"),
        || true,
    );
    assert!(!finish);

    let mut reads = 0;
    let finish = drain_exited_pty_output(
        &mut OutputSource::default(),
        &mut [0; 8],
        |buffer| {
            reads += 1;
            buffer[0] = b'x';
            Ok(ReadOutcome::Data(1))
        },
        |_| false,
        || false,
    );
    assert!(!finish);
    assert_eq!(reads, 1);
}

#[test]
fn exited_tail_zero_data_reports_error_instead_of_spinning() {
    let (finish, events, reads) =
        exercise_exit_drain(vec![ExitDrainStep::Stop(ReadOutcome::Data(0))], 8);
    assert!(finish);
    assert_eq!(reads, 1);
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        SessionEvent::ExitTail(ExitTail::ReadFailed)
    ));
}

fn tiny_limits() -> WriteQueueLimits {
    WriteQueueLimits {
        byte_capacity: 10,
        message_capacity: 4,
        max_message_bytes: 8,
        interactive_reserve_bytes: 2,
        interactive_reserve_messages: 1,
        interactive_max_bytes: 2,
    }
}

fn test_sender(limits: WriteQueueLimits) -> (Arc<WriteQueue>, WriteSender) {
    let queue = Arc::new(WriteQueue::new(limits));
    let sender = WriteSender {
        queue: Arc::clone(&queue),
    };
    (queue, sender)
}

#[test]
fn native_action_barrier_waits_for_inflight_write_and_rejects_closed_writer() {
    let (queue, sender) = test_sender(tiny_limits());
    assert_eq!(queue.drained(), Ok(true));
    sender.try_send(b"edit".to_vec()).unwrap();
    assert_eq!(queue.drained(), Ok(false));
    let bytes = queue.take().unwrap();
    // No pending message remains, but the OS write has not completed.
    assert!(queue.state.lock().pending.is_empty());
    assert_eq!(queue.drained(), Ok(false));
    queue.finish(&bytes);
    assert_eq!(queue.drained(), Ok(true));
    queue.close();
    assert_eq!(queue.drained(), Err(WriteError::Closed));
}

#[test]
fn write_queue_is_fifo_byte_bounded_and_keeps_inflight_accounted() {
    let (queue, sender) = test_sender(tiny_limits());

    sender.try_send(vec![1; 8]).unwrap();
    let first = queue.take().unwrap();
    assert_eq!(first.bytes.as_slice(), [1; 8]);

    // pop 后仍计入 8 bytes；bulk 保留的 2-byte 交互区仍可接收短输入。
    sender.try_send(vec![2; 2]).unwrap();
    let error = sender.try_send(vec![3]).unwrap_err();
    assert!(matches!(
        error,
        WriteError::Full {
            requested_bytes: 1,
            queued_bytes: 10,
            ..
        }
    ));

    queue.finish(&first);
    let second = queue.take().unwrap();
    assert_eq!(second.bytes.as_slice(), [2; 2]);
    queue.finish(&second);

    let state = queue.state.lock();
    assert_eq!(state.accounted_bytes, 0);
    assert_eq!(state.accounted_messages, 0);
}

#[test]
fn write_queue_distinguishes_too_large_full_and_closed() {
    let mut queue = WriteQueue::new(tiny_limits());
    queue.timing = Some(Box::new(timing::InputTiming::new()));
    let queue = Arc::new(queue);
    let sender = WriteSender {
        queue: queue.clone(),
    };

    assert!(matches!(
        sender.try_send(vec![0; 9]),
        Err(WriteError::TooLarge {
            requested_bytes: 9,
            max_message_bytes: 8
        })
    ));

    sender.try_send(vec![0; 8]).unwrap();
    assert!(matches!(
        sender.try_send(vec![0; 3]),
        Err(WriteError::Full { .. })
    ));
    queue.close();
    assert!(matches!(sender.try_send(vec![1]), Err(WriteError::Closed)));
    // Empty writes never allocate or enqueue and are harmless even after close.
    sender.try_send(Vec::new()).unwrap();
    assert_eq!(
        queue.timing.as_ref().unwrap().snapshot().rejected_calls,
        [1, 1, 1]
    );
}

#[test]
fn closing_queue_drops_pending_but_keeps_inflight_accounted_until_finish() {
    let limits = WriteQueueLimits {
        byte_capacity: 5,
        message_capacity: 2,
        max_message_bytes: 4,
        interactive_reserve_bytes: 0,
        interactive_reserve_messages: 0,
        interactive_max_bytes: 4,
    };
    let (queue, sender) = test_sender(limits);
    sender.try_send(vec![1; 4]).unwrap();
    let in_flight = queue.take().unwrap();

    sender.try_send(vec![2]).unwrap();
    queue.close();
    assert!(matches!(sender.try_send(vec![3]), Err(WriteError::Closed)));

    {
        let state = queue.state.lock();
        assert_eq!(state.accounted_bytes, in_flight.bytes.len());
        assert_eq!(state.accounted_messages, 1);
        assert!(state.pending.is_empty());
        assert_eq!(state.pending.capacity(), 0);
    }
    queue.finish(&in_flight);
    let state = queue.state.lock();
    assert_eq!(state.accounted_bytes, 0);
    assert_eq!(state.accounted_messages, 0);
}

#[test]
fn writer_reuses_small_queues_and_releases_a_drained_burst() {
    let budget = Arc::new(ProcessInputBudget::new(WRITE_QUEUE_MESSAGE_CAP, 0));
    let queue = WriteQueue::with_process_budget(WriteQueueLimits::PRODUCTION, budget.clone());
    for count in [1, WRITE_QUEUE_MESSAGE_CAP, 1] {
        for _ in 0..count {
            queue
                .try_enqueue_input(WriteOrigin::User, b"K".as_slice().into())
                .unwrap();
        }
        let capacity = queue.state.lock().pending.capacity();
        assert!(capacity >= count);
        for _ in 0..count {
            let message = queue.take().unwrap();
            queue.finish(&message);
        }
        assert_eq!(budget.usage().reserved_bytes, 0);
        assert_eq!(queue.drained(), Ok(true));
        let retained = queue.state.lock().pending.capacity();
        if count == 1 {
            assert_eq!(retained, capacity);
        } else {
            assert!(retained <= WRITE_INTERACTIVE_RESERVE_MESSAGES);
        }
    }
}

#[test]
fn write_queue_caps_message_count_as_well_as_bytes() {
    let limits = WriteQueueLimits {
        byte_capacity: 100,
        message_capacity: 2,
        max_message_bytes: 50,
        interactive_reserve_bytes: 0,
        interactive_reserve_messages: 0,
        interactive_max_bytes: 50,
    };
    let (_queue, sender) = test_sender(limits);
    sender.try_send(vec![1]).unwrap();
    sender.try_send(vec![2]).unwrap();
    assert!(matches!(
        sender.try_send(vec![3]),
        Err(WriteError::Full {
            queued_messages: 2,
            message_capacity: 2,
            ..
        })
    ));
}

#[test]
fn split_write_queue_keeps_a_shared_fifo_with_independent_byte_caps() {
    let mut queue = WriteQueue::new(WriteQueueLimits::PRODUCTION);
    queue.split = Some(SplitWriteLimits {
        user_bytes: 5,
        response_bytes: 7,
        entries: 3,
        coalesce_bytes: 4,
    });
    queue.try_enqueue(b"ab".to_vec()).unwrap();
    queue.try_enqueue(b"c".to_vec()).unwrap();
    let user = queue.take().unwrap();
    assert_eq!(user.bytes.as_slice(), b"abc");
    queue
        .try_enqueue_input(WriteOrigin::Reply, b"1234567".as_slice().into())
        .unwrap();
    queue.try_enqueue(b"de".to_vec()).unwrap();
    assert!(matches!(
        queue.try_enqueue(vec![0]),
        Err(WriteError::Full { .. })
    ));
    queue.finish(&user);
    let response = queue.take().unwrap();
    assert_eq!(response.bytes.as_slice(), b"1234567");
    assert!(matches!(
        queue.try_enqueue_input(WriteOrigin::Reply, b"x".as_slice().into()),
        Err(WriteError::Full { .. })
    ));
    queue.finish(&response);
    let last = queue.take().unwrap();
    assert_eq!(last.bytes.as_slice(), b"de");
    queue.finish(&last);
    assert_eq!(queue.drained(), Ok(true));
}

#[test]
fn reserved_reply_entries_survive_user_saturation_and_keep_fifo_order() {
    let mut queue = WriteQueue::new(WriteQueueLimits::PRODUCTION);
    queue.split = Some(SplitWriteLimits {
        user_bytes: 6,
        response_bytes: 3,
        entries: 3,
        coalesce_bytes: 0,
    });
    queue.reply_entries = 1;
    queue.try_enqueue(b"paste-".to_vec()).unwrap();
    let in_flight = queue.take().unwrap();
    assert!(matches!(
        queue.try_enqueue(vec![b'x']),
        Err(WriteError::Full { .. })
    ));
    queue.finish(&in_flight);

    queue.try_enqueue(b"A".to_vec()).unwrap();
    let in_flight = queue.take().unwrap();
    queue.try_enqueue(b"B".to_vec()).unwrap();
    assert!(matches!(
        queue.try_enqueue(vec![b'C']),
        Err(WriteError::Full { .. })
    ));
    queue
        .try_enqueue_input(WriteOrigin::Reply, b"rep".as_slice().into())
        .unwrap();
    assert!(matches!(
        queue.try_enqueue_input(WriteOrigin::Reply, b"x".as_slice().into()),
        Err(WriteError::Full { .. })
    ));
    assert_eq!(in_flight.bytes.as_slice(), b"A");
    queue.finish(&in_flight);
    let user = queue.take().unwrap();
    assert_eq!(user.bytes.as_slice(), b"B");
    queue.finish(&user);
    let reply = queue.take().unwrap();
    assert_eq!(reply.bytes.as_slice(), b"rep");
    queue.finish(&reply);
    assert_eq!(queue.drained(), Ok(true));
}

#[test]
fn interrupted_bracketed_paste_only_repairs_its_markers() {
    let paste = b"\x1b[200~sample\x1b[201~";
    assert_eq!(paste_closure(paste, 0), None);
    assert_eq!(paste_closure(paste, paste.len()), None);
    assert_eq!(paste_closure(b"unbracketed", 3), None);
    assert_eq!(
        paste_closure(paste, 3),
        Some((b"00~".as_slice(), b"\x1b[201~".as_slice()))
    );
    assert_eq!(
        paste_closure(paste, 9),
        Some((b"".as_slice(), b"\x1b[201~".as_slice()))
    );
    assert_eq!(
        paste_closure(paste, paste.len() - 2),
        Some((b"".as_slice(), b"1~".as_slice()))
    );
    let paste = b"\x15\x9b200~sample\x9b201~\r";
    assert_eq!(paste_closure(paste, 1), None);
    assert_eq!(
        paste_closure(paste, 3),
        Some((b"00~".as_slice(), b"\x9b201~".as_slice()))
    );
    assert_eq!(
        paste_closure(paste, paste.len() - 6),
        Some((b"".as_slice(), b"\x9b201~".as_slice()))
    );
    assert_eq!(
        paste_closure(paste, paste.len() - 2),
        Some((b"".as_slice(), b"~".as_slice()))
    );
    assert_eq!(paste_closure(paste, paste.len() - 1), None);
    assert_eq!(paste_closure(b"\x9b200~sample\x1b[201~", 3), None);
}

#[test]
fn interrupted_prompt_insert_uses_the_framed_offset_after_clear_line() {
    let framed = b"\x1b[200~a\rb\x1b[201~";
    let mut clear_then_paste = vec![0x15];
    clear_then_paste.extend_from_slice(framed);
    clear_then_paste.push(b'\r');
    assert_eq!(paste_closure(&clear_then_paste, 0), None);
    assert_eq!(paste_closure(&clear_then_paste, 1), None);
    for written in 1..=framed.len() {
        assert_eq!(
            paste_closure(&clear_then_paste, written + 1),
            paste_closure(framed, written)
        );
    }
    assert_eq!(
        paste_closure(&clear_then_paste, clear_then_paste.len()),
        None
    );
    assert_eq!(paste_closure(b"\x15unbracketed", 5), None);
}

#[test]
fn interrupted_submit_paste_repairs_frame_without_submitting_partial_text() {
    let framed = b"\x1b[200~sample\x1b[201~";
    let submitted = [framed.as_slice(), b"\r"].concat();
    for written in 0..framed.len() {
        assert_eq!(
            paste_closure(&submitted, written),
            paste_closure(framed, written)
        );
    }
    assert_eq!(paste_closure(&submitted, framed.len()), None);
    assert_eq!(paste_closure(&submitted, submitted.len()), None);
}

#[test]
fn failed_bracketed_paste_attempts_only_the_closer_and_discards_later_writes() {
    use std::os::unix::net::UnixStream;

    const PASTE: &[u8] = b"\x1b[200~example\x1b[201~";
    const REPLY: &[u8] = b"later reply";
    struct ShortWriter {
        budget: Arc<ProcessInputBudget>,
        descriptor: UnixStream,
        calls: usize,
        written: Vec<u8>,
        block_closer: bool,
    }

    impl AsFd for ShortWriter {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.descriptor.as_fd()
        }
    }

    impl SessionTransport for ShortWriter {
        fn read(&mut self, _: &mut [u8]) -> Result<ReadOutcome, String> {
            unreachable!()
        }

        fn write(&mut self, bytes: &[u8]) -> Result<WriteOutcome, String> {
            self.calls += 1;
            if self.calls > 2 {
                // The queued reply is gone, but the paste must remain
                // charged through the final attempt to repair its frame.
                assert_eq!(self.budget.usage().reserved_bytes, PASTE.len());
            }
            let count = match self.calls {
                1 => 8,
                2 => return Err("fixture partial write".into()),
                _ if self.block_closer => return Ok(WriteOutcome::WouldBlock),
                _ => bytes.len().min(2),
            };
            self.written.extend_from_slice(&bytes[..count]);
            Ok(WriteOutcome::Written(count))
        }

        fn resize(&mut self, _: usize, _: usize) -> Result<(), String> {
            unreachable!()
        }

        fn is_alive(&mut self) -> bool {
            true
        }

        fn try_reap(&mut self) -> Option<i32> {
            unreachable!()
        }

        fn wait_timeout(&mut self, _: u64) -> Result<i32, String> {
            unreachable!()
        }

        fn signal_terminate(&mut self) {}

        fn force_kill_and_reap(&mut self) {}
    }

    for block_closer in [false, true] {
        let (descriptor, _peer) = UnixStream::pair().unwrap();
        let polling = Arc::new(descriptor.as_fd().try_clone_to_owned().unwrap());
        let budget = Arc::new(ProcessInputBudget::new(
            PASTE.len() + REPLY.len(),
            REPLY.len(),
        ));
        let transport = Arc::new(Mutex::new(ShortWriter {
            budget: Arc::clone(&budget),
            descriptor,
            calls: 0,
            written: Vec::new(),
            block_closer,
        }));
        let mut queue =
            WriteQueue::with_process_budget(WriteQueueLimits::PRODUCTION, Arc::clone(&budget));
        queue.timing = Some(Box::new(timing::InputTiming::new()));
        let queue = Arc::new(queue);
        queue
            .try_enqueue_input(WriteOrigin::Paste, PASTE.into())
            .unwrap();
        queue
            .try_enqueue_input(WriteOrigin::Reply, REPLY.into())
            .unwrap();
        let other = WriteQueue::with_process_budget(WriteQueueLimits::PRODUCTION, budget);
        let (admission, observed) = bounded(1);
        assert!(matches!(
            other.try_enqueue(vec![1]),
            Err(WriteError::Full { .. })
        ));
        let (tx, rx) = bounded(1);
        let (_stop, stop) = bounded(0);
        SessionActor::<ShortWriter>::writer_loop(
            transport.clone(),
            WorkerEvents {
                tx,
                stop,
                wake: WakeSink::new(move || {
                    // A synchronous error callback can submit input to
                    // another session before this writer returns.
                    let _ = admission.try_send(other.try_enqueue(PASTE.to_vec()));
                }),
                output_progress: Arc::clone(&queue.output_progress),
                input: Arc::downgrade(&queue),
                disconnect: None,
            },
            polling,
            queue.clone(),
        );
        assert_eq!(observed.try_recv().unwrap(), Ok(()));
        let (expected_bytes, expected_message) = if block_closer {
            (
                b"\x1b[200~ex".as_slice(),
                "closing marker may be incomplete",
            )
        } else {
            (
                b"\x1b[200~ex\x1b[201~".as_slice(),
                "closing marker was sent",
            )
        };
        assert_eq!(transport.lock().written, expected_bytes);
        assert!(matches!(rx.try_recv(), Ok(SessionEvent::Error(error))
            if error.contains(expected_message)));
        assert_eq!(queue.drained(), Err(WriteError::Closed));
        assert!(queue.state.lock().pending.is_empty());
        let timing = queue.timing.as_ref().unwrap().snapshot();
        assert_eq!(timing.written_bytes, 8);
        assert_eq!(timing.partial_writes, 1);
        assert_eq!(timing.write_errors, 1);
        assert_eq!(timing.discarded_queued_bytes, REPLY.len() as u64);
        assert_eq!(timing.transport_lock_wait.count, 2);
        assert_eq!(timing.transport_write_critical_section.count, 2);
        assert_eq!(timing.queue_wait.count, 1);
        assert_eq!(timing.record_residence.count, 1);
    }
}

#[test]
#[cfg(target_os = "linux")]
fn hosted_pty_reply_waits_for_the_whole_partially_written_paste() {
    use crate::native_pty_launch::launch_hosted_pty;
    use std::{fs::File, io::Write, process::Command, time::Instant};

    fn read_until(actor: &SessionActor<HostedPty>, output: &mut Vec<u8>, suffix: &[u8]) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !output.ends_with(suffix) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match actor
                .events()
                .recv_timeout(remaining)
                .expect("fixture output")
            {
                SessionEvent::Output(batch) => output.extend(batch.into_bytes()),
                other => panic!("unexpected PTY event: {other:?}"),
            }
        }
    }

    const PASTE_BYTES: usize = 48 * 1024;
    const READ_PREFIX: usize = 8192;
    const REPLY: &[u8] = b"\x1b[1;1R";
    let (gate, release) = shutdown_pipe().unwrap();
    let mut paste = b"\x1b[200~".to_vec();
    paste.resize(PASTE_BYTES - 6, b'p');
    paste.extend_from_slice(b"\x1b[201~");
    let mut command = Command::new("/bin/sh");
    command.args([
        "-ec",
        r#"stty raw -echo
printf READY
dd bs=1 count="$2" status=none
printf HOLD
dd if="/proc/self/fd/$1" of=/dev/null bs=1 count=1 status=none
dd bs=1 count="$3" status=none
printf FINAL
exit 23"#,
        "jterm-pty-fifo",
        &gate.as_raw_fd().to_string(),
        &READ_PREFIX.to_string(),
        &(PASTE_BYTES + REPLY.len() - READ_PREFIX).to_string(),
    ]);
    let (master, child) = launch_hosted_pty(&command, None, 24, 80, &[gate.as_fd()]).unwrap();
    let has_exit_notification = child.root_exit_notification().is_some();
    let actor = SessionActor::start_hosted(
        master,
        child,
        SplitWriteLimits {
            user_bytes: PASTE_BYTES,
            response_bytes: REPLY.len(),
            entries: 2,
            coalesce_bytes: 0,
        },
        1,
        4096,
        WakeSink::new(|| {}),
    )
    .unwrap();
    assert_eq!(
        actor.inspect_transport(|transport| transport.observe_before_reap_fd().is_some()),
        has_exit_notification
    );

    let mut output = Vec::new();
    read_until(&actor, &mut output, b"READY");
    actor.write_paste(paste.clone()).unwrap();
    read_until(&actor, &mut output, b"HOLD");
    assert_eq!(
        &output[b"READY".len()..output.len() - b"HOLD".len()],
        &paste[..READ_PREFIX]
    );
    assert!(matches!(
        actor.can_queue_user_input(1),
        Err(WriteError::Full { .. })
    ));
    actor.write_response(REPLY.to_vec()).unwrap();
    assert_eq!(actor.input_backlog().unwrap().response_bytes, REPLY.len());
    File::from(release).write_all(b"go").unwrap();

    let mut tail = Vec::new();
    read_until(&actor, &mut tail, b"FINAL");
    let mut expected = paste[READ_PREFIX..].to_vec();
    expected.extend_from_slice(REPLY);
    assert!(
        tail.strip_suffix(b"FINAL") == Some(expected.as_slice()),
        "the reserved reply must follow every byte of the paste"
    );
    assert!(matches!(
        actor.events().recv_timeout(Duration::from_secs(5)).unwrap(),
        SessionEvent::Exit(23)
    ));
    assert!(actor.hosted_cleanup_verified());
}

#[test]
fn retiring_admission_allows_an_inflight_message_to_finish() {
    let queue = WriteQueue::new(tiny_limits());
    queue.try_enqueue(b"release".to_vec()).unwrap();
    let message = queue.take().unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let start = std::time::Instant::now();
            while !queue.state.lock().retiring {
                assert!(start.elapsed() < Duration::from_secs(1));
                std::thread::yield_now();
            }
            assert_eq!(queue.try_enqueue(vec![0]), Err(WriteError::Closed));
            queue.finish(&message);
        });
        queue.retire_and_drain(Duration::from_secs(1));
        assert_eq!(queue.drained(), Ok(true));
    });
    assert_eq!(queue.try_enqueue(vec![0]), Err(WriteError::Closed));
}

#[test]
fn osc5522_maximum_legal_response_fits_single_message_limit() {
    const RAW_BYTES: usize = 32 * 1024 * 1024;
    const CHUNK_BYTES: usize = 4096;
    // Base64 plus a deliberately generous 256 bytes of OSC framing per chunk.
    let base64_bytes = RAW_BYTES.div_ceil(3) * 4;
    let chunks = RAW_BYTES.div_ceil(CHUNK_BYTES);
    let conservative_response_bytes = base64_bytes + chunks * 256 + 1024;
    assert!(conservative_response_bytes <= WRITE_MESSAGE_BYTE_CAP);
}

#[test]
#[cfg(target_os = "linux")]
fn host_stop_repairs_only_framing_on_a_real_pty_at_each_cut() {
    use crate::pty_io::write_master;
    use std::{
        fs::File,
        io::{self, Read},
        mem::MaybeUninit,
        os::fd::FromRawFd,
        ptr,
    };

    struct CutPty {
        master: OwnedFd,
        queue: Arc<WriteQueue>,
        remaining: usize,
        reached: Sender<()>,
        repair_blocked: bool,
    }

    impl AsFd for CutPty {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.master.as_fd()
        }
    }

    impl SessionTransport for CutPty {
        fn read(&mut self, _: &mut [u8]) -> Result<ReadOutcome, String> {
            unreachable!("the test reads the other end of the real PTY")
        }

        fn write(&mut self, bytes: &[u8]) -> Result<WriteOutcome, String> {
            if self.queue.is_closed() {
                return if self.repair_blocked {
                    Ok(WriteOutcome::WouldBlock)
                } else {
                    write_master(self.as_fd(), bytes).map_err(|error| error.to_string())
                };
            }
            if self.remaining == 0 {
                let _ = self.reached.try_send(());
                thread::sleep(Duration::from_micros(200));
                return Ok(WriteOutcome::WouldBlock);
            }
            let slice = &bytes[..bytes.len().min(self.remaining)];
            let result = write_master(self.as_fd(), slice).map_err(|error| error.to_string())?;
            if let WriteOutcome::Written(count) = result {
                self.remaining -= count;
            }
            Ok(result)
        }

        fn resize(&mut self, _: usize, _: usize) -> Result<(), String> {
            unreachable!()
        }
        fn is_alive(&mut self) -> bool {
            true
        }
        fn try_reap(&mut self) -> Option<i32> {
            unreachable!()
        }
        fn wait_timeout(&mut self, _: u64) -> Result<i32, String> {
            unreachable!()
        }
        fn signal_terminate(&mut self) {}
        fn force_kill_and_reap(&mut self) {}
    }

    fn raw_pty_pair() -> (OwnedFd, OwnedFd) {
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: openpty writes the two descriptor outputs; optional inputs are absent.
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null(),
                )
            },
            0
        );
        // SAFETY: openpty returned two new descriptors that now have unique owners.
        let owner = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        let mut attributes = MaybeUninit::<libc::termios>::uninit();
        // SAFETY: both live descriptors are owned above; tcgetattr initializes the buffer.
        unsafe {
            assert_eq!(libc::tcgetattr(slave, attributes.as_mut_ptr()), 0);
            let mut attributes = attributes.assume_init();
            libc::cfmakeraw(&mut attributes);
            assert_eq!(libc::tcsetattr(slave, libc::TCSANOW, &attributes), 0);
            for fd in [master, slave] {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                assert!(flags >= 0);
                assert_eq!(libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK), 0);
            }
        }
        owner
    }

    // The Ctrl+U prefix is outside the opener. The final CR is an optional
    // submit, so even a completed repair must never send it.
    let paste = "\x15\x1b[200~x中y\x1b[201~\r".as_bytes();
    let sealed = "\x15\x1b[200~x中y\x1b[201~".as_bytes();
    let cases: &[(usize, bool, &[u8])] = &[
        (0, false, b""),
        (1, false, b"\x15"),
        (4, false, b"\x15\x1b[200~\x1b[201~"),
        (9, false, b"\x15\x1b[200~x\xe4\x1b[201~"),
        (15, false, sealed),
        (18, false, sealed),
        (9, true, b"\x15\x1b[200~x\xe4"),
    ];
    const DSR: &[u8] = b"\x1b[0n";

    for &(offset, repair_blocked, expected) in cases {
        let (master, slave) = raw_pty_pair();
        let polling = Arc::new(master.as_fd().try_clone_to_owned().unwrap());
        let mut queue = WriteQueue::new(WriteQueueLimits::PRODUCTION);
        queue.split = Some(SplitWriteLimits {
            user_bytes: paste.len(),
            response_bytes: DSR.len(),
            entries: 2,
            coalesce_bytes: 0,
        });
        let queue = Arc::new(queue);
        let (at_cut, reached) = bounded(1);
        let tty = Arc::new(Mutex::new(CutPty {
            master,
            queue: queue.clone(),
            remaining: offset,
            reached: at_cut,
            repair_blocked,
        }));
        let (tx, rx) = bounded(2);
        let (_stop, stop) = bounded(0);
        queue
            .try_enqueue_input(WriteOrigin::Paste, paste.into())
            .unwrap();

        let writer = {
            let queue = queue.clone();
            let tty = tty.clone();
            thread::spawn(move || {
                SessionActor::<CutPty>::writer_loop(
                    tty,
                    WorkerEvents {
                        tx,
                        stop,
                        wake: WakeSink::new(|| {}),
                        output_progress: Arc::clone(&queue.output_progress),
                        input: Arc::downgrade(&queue),
                        disconnect: None,
                    },
                    polling,
                    queue,
                );
            })
        };
        reached.recv_timeout(Duration::from_secs(3)).unwrap();
        queue
            .try_enqueue_input(WriteOrigin::Reply, DSR.into())
            .unwrap();
        assert_eq!(queue.state.lock().reply_bytes, DSR.len());
        queue.close_for_host_stop(Duration::from_millis(75));
        assert!(matches!(
            queue.try_enqueue(b"q".to_vec()),
            Err(WriteError::Closed)
        ));
        writer.join().unwrap();
        assert!(queue.state.lock().pending.is_empty());

        // Preserve the master owner and wait for the kernel's raw line
        // discipline to publish the writer's last short transfer.
        let mut slave = File::from(slave);
        let mut readable = libc::pollfd {
            fd: slave.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: the pollfd points at one live slave descriptor.
        let available =
            unsafe { libc::poll(&mut readable, 1, if expected.is_empty() { 25 } else { 250 }) };
        assert_eq!(available, i32::from(!expected.is_empty()));
        let mut wire = Vec::new();
        match slave.read_to_end(&mut wire) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => panic!("raw PTY read: {error}"),
        }
        assert_eq!(wire, expected, "cut={offset} blocked={repair_blocked}");
        drop(tty);
        if repair_blocked {
            assert!(matches!(rx.try_recv(), Ok(SessionEvent::Error(error))
                if error.contains("closing marker may be incomplete")));
        }
        println!(
            "real-pty cut={offset} repair_blocked={repair_blocked} reserved_reply_bytes={} captured_hex={}",
            DSR.len(),
            wire.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
        );
    }
}

#[test]
fn owned_replies_keep_user_fifo_and_never_coalesce_different_destinations() {
    let mut queue = WriteQueue::new(WriteQueueLimits::PRODUCTION);
    queue.split = Some(SplitWriteLimits {
        user_bytes: 64,
        response_bytes: 64,
        entries: 8,
        coalesce_bytes: 64,
    });
    let first = ReplyOwner {
        source: 1,
        epoch: 1,
    };
    let next = ReplyOwner {
        source: 1,
        epoch: 2,
    };
    queue.try_enqueue(b"U1".to_vec()).unwrap();
    queue
        .try_enqueue_owned_input(WriteOrigin::Reply, b"R1"[..].into(), Some(first))
        .unwrap();
    queue
        .try_enqueue_owned_input(WriteOrigin::Reply, b"R2"[..].into(), Some(first))
        .unwrap();
    queue
        .try_enqueue_owned_input(WriteOrigin::Reply, b"R3"[..].into(), Some(next))
        .unwrap();
    queue.try_enqueue(b"\x03U2".to_vec()).unwrap();
    let mut seen = Vec::new();
    for _ in 0..4 {
        let message = queue.take().unwrap();
        seen.push((message.reply_owner, message.bytes.as_slice().to_vec()));
        queue.finish(&message);
    }
    assert_eq!(
        seen,
        vec![
            (None, b"U1".to_vec()),
            (Some(first), b"R1R2".to_vec()),
            (Some(next), b"R3".to_vec()),
            (None, b"\x03U2".to_vec())
        ]
    );
    assert_eq!(queue.state.lock().accounted_bytes, 0);
    assert!(!queue.is_closed());
}
#[test]
fn a_changed_reply_destination_cannot_bypass_entry_capacity() {
    let mut queue = WriteQueue::new(WriteQueueLimits::PRODUCTION);
    queue.split = Some(SplitWriteLimits {
        user_bytes: 64,
        response_bytes: 64,
        entries: 1,
        coalesce_bytes: 64,
    });
    let owner = ReplyOwner {
        source: 3,
        epoch: 4,
    };
    queue
        .try_enqueue_owned_input(WriteOrigin::Reply, b"R"[..].into(), Some(owner))
        .unwrap();
    assert!(matches!(
        queue.try_enqueue_owned_input(
            WriteOrigin::Reply,
            b"X"[..].into(),
            Some(ReplyOwner {
                source: 3,
                epoch: 5
            })
        ),
        Err(WriteError::Full { .. })
    ));
    assert_eq!(
        queue.state.lock().pending.front().unwrap().bytes.as_slice(),
        b"R"
    );
    queue.close();
}

/// No I/O workers run here. The real bounded publication and ordered owner
/// paths are driven deterministically around a private nonblocking descriptor.
struct ExtentTransport(std::os::unix::net::UnixStream);
impl AsFd for ExtentTransport {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
impl SessionTransport for ExtentTransport {
    fn read(&mut self, _: &mut [u8]) -> Result<ReadOutcome, String> {
        Ok(ReadOutcome::WouldBlock)
    }
    fn write(&mut self, bytes: &[u8]) -> Result<WriteOutcome, String> {
        Ok(WriteOutcome::Written(bytes.len()))
    }
    fn resize(&mut self, _: usize, _: usize) -> Result<(), String> {
        Ok(())
    }
    fn is_alive(&mut self) -> bool {
        false
    }
    fn try_reap(&mut self) -> Option<i32> {
        Some(0)
    }
    fn wait_timeout(&mut self, _: u64) -> Result<i32, String> {
        Ok(0)
    }
    fn signal_terminate(&mut self) {}
    fn force_kill_and_reap(&mut self) {}
    fn termination_grace(&self) -> Duration {
        Duration::ZERO
    }
}

fn extent_fixture(capacity: usize) -> (SessionHandle<ExtentTransport>, WorkerEvents, Sender<()>) {
    let (descriptor, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
    descriptor.set_nonblocking(true).unwrap();
    let (tx, receiver) = bounded(capacity);
    let (stop, stopped) = bounded(0);
    let queue = Arc::new(WriteQueue::new(WriteQueueLimits::PRODUCTION));
    let events = WorkerEvents {
        tx,
        stop: stopped,
        wake: WakeSink::new(|| {}),
        output_progress: Arc::clone(&queue.output_progress),
        input: Arc::downgrade(&queue),
        disconnect: None,
    };
    let actor = SessionActor {
        source: None,
        pty: Arc::new(Mutex::new(ExtentTransport(descriptor))),
        output: OrderedOutput::new(receiver),
        shutdown: Arc::new(AtomicBool::new(false)),
        leader_exited: Arc::new(AtomicBool::new(false)),
        teardown_started: AtomicBool::new(false),
        stop: Mutex::new(WorkerShutdown {
            events: None,
            reader: None,
        }),
        write_tx: WriteSender { queue },
    };
    (actor, events, stop)
}

fn extent_output(bytes: &[u8]) -> SessionEvent {
    SessionEvent::Output(OutputBuffer::from_parts(bytes.to_vec(), None))
}

fn wait_for_extent_bytes(events: &WorkerEvents, bytes: u64) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while events.output_progress.observed.load(Ordering::Acquire) != bytes {
        assert!(
            Instant::now() < deadline,
            "publication never reserved its extent"
        );
        thread::yield_now();
    }
}

#[test]
fn captured_output_extent_includes_blocked_send_and_excludes_future_output() {
    let (mut actor, events, _stop) = extent_fixture(1);
    assert!(events.send(extent_output(b"QUERY")));
    let producer = events.clone();
    let pending = thread::spawn(move || producer.send(extent_output(b"OLD")));
    wait_for_extent_bytes(&events, 8);
    let extent = actor.capture_output_extent().unwrap();
    assert_eq!(extent.remaining(), Some(8));
    let mut parsed = Vec::new();
    actor.poll_output(
        3,
        || true,
        |data, _| parsed.extend_from_slice(data.as_bytes()),
    );
    assert!(pending.join().unwrap());
    assert_eq!(extent.remaining(), Some(5));
    actor.poll_output(
        2,
        || true,
        |data, _| parsed.extend_from_slice(data.as_bytes()),
    );
    assert_eq!(extent.remaining(), Some(3));
    // Collect the blocked event and leave its suffix parked. This frees the
    // one channel slot for output published after the captured extent.
    actor.poll_output(
        1,
        || true,
        |data, _| parsed.extend_from_slice(data.as_bytes()),
    );
    assert_eq!(extent.remaining(), Some(2));
    assert!(events.send(extent_output(b"FUTURE")));
    actor.poll_output(
        extent.remaining().unwrap(),
        || true,
        |data, _| parsed.extend_from_slice(data.as_bytes()),
    );
    assert_eq!(parsed, b"QUERYOLD");
    assert_eq!(extent.remaining(), Some(0));
    assert!(actor.has_pending_output());
    assert_eq!(actor.capture_output_extent().unwrap().remaining(), Some(6));
}

#[test]
fn captured_output_extent_preserves_the_reply_receiver_through_slicing() {
    let (mut actor, events, _stop) = extent_fixture(2);
    let mut source = OutputSource::default();
    let owner = ReplyOwner {
        source: source.epoch().unwrap(),
        epoch: 7,
    };
    assert!(events.send(SessionEvent::Output(source.coalesced_owned(
        b"QUERY".to_vec(),
        Some(Instant::now()),
        Some(owner),
    ))));
    let extent = actor.capture_output_extent().unwrap();
    assert_eq!(extent.remaining(), Some(5));
    assert!(events.send(extent_output(b"FUTURE")));

    let mut observed = Vec::new();
    for budget in [2, 3] {
        actor.poll_output(
            budget,
            || true,
            |data, _| {
                for fragment in data.fragments() {
                    let origin = fragment.origin.expect("owned query retains its origin");
                    observed.push((fragment.bytes.to_vec(), fragment.offset, origin.reply_owner));
                }
            },
        );
    }
    assert_eq!(
        observed,
        [
            (b"QU".to_vec(), 0, Some(owner)),
            (b"ERY".to_vec(), 2, Some(owner))
        ]
    );
    assert_eq!(extent.remaining(), Some(0));
    assert!(actor.has_pending_output());

    actor
        .write_response_owned(owner, b"REPLY".to_vec())
        .unwrap();
    actor.write(b"QUIT").unwrap();
    let queue = &actor.write_tx.queue;
    let reply = queue.take().unwrap();
    assert_eq!(reply.reply_owner, Some(owner));
    assert_eq!(reply.bytes.as_slice(), b"REPLY");
    queue.finish(&reply);
    let key = queue.take().unwrap();
    assert_eq!(key.reply_owner, None);
    assert_eq!(key.bytes.as_slice(), b"QUIT");
    queue.finish(&key);
}

#[test]
fn cancelled_output_publication_retires_extent_and_input_durably() {
    let (mut actor, events, stop) = extent_fixture(1);
    assert!(events.send(extent_output(b"Q")));
    let producer = events.clone();
    let pending = thread::spawn(move || producer.send(extent_output(b"OLD")));
    wait_for_extent_bytes(&events, 4);
    let extent = actor.capture_output_extent().unwrap();
    drop(stop);
    assert!(!pending.join().unwrap());
    assert_eq!(extent.remaining(), None);
    assert!(actor.capture_output_extent().is_none());
    assert!(matches!(actor.write(b"USER"), Err(WriteError::Closed)));
    actor.poll_output(1, || true, |data, _| assert_eq!(data.as_bytes(), b"Q"));
    assert_eq!(extent.remaining(), None);
}

#[test]
fn failed_output_send_and_overflow_never_leave_phantom_fences() {
    let (mut actor, events, _stop) = extent_fixture(1);
    let (_, replacement) = bounded(1);
    actor.output = OrderedOutput::new(replacement);
    let before = actor.capture_output_extent().unwrap();
    assert!(!events.send(extent_output(b"LOST")));
    assert_eq!(before.remaining(), None);
    assert!(actor.capture_output_extent().is_none());
    assert!(matches!(actor.write(b"USER"), Err(WriteError::Closed)));

    let (actor, events, _stop) = extent_fixture(1);
    events
        .output_progress
        .observed
        .store(u64::MAX - 1, Ordering::Release);
    let before = actor.capture_output_extent().unwrap();
    assert!(!events.send(extent_output(b"OVERFLOW")));
    assert_eq!(before.remaining(), None);
    assert!(actor.capture_output_extent().is_none());
    assert!(matches!(actor.write(b"USER"), Err(WriteError::Closed)));
}

#[test]
fn extent_is_bound_to_its_actor_and_explicit_close_retires_it() {
    let (first, events, _stop) = extent_fixture(1);
    assert!(events.send(extent_output(b"OLD")));
    let extent = first.capture_output_extent().unwrap();
    let (mut other, other_events, _other_stop) = extent_fixture(1);
    assert!(other_events.send(extent_output(b"OTHER")));
    other.poll_output(32, || true, |_, _| {});
    assert_eq!(extent.remaining(), Some(3));
    first.write_tx.queue.close();
    assert_eq!(extent.remaining(), None);
}

#[test]
fn captured_extent_orders_derived_reply_before_the_user_intent() {
    const QUERY: &[u8] = b"\x1bP+q436f\x1b\\";
    const REPLY: &[u8] = b"\x1bP1+r436f=323536\x1b\\";
    const QUIT: &[u8] = b":wq\r";

    // The existing raw FIFO accepts user bytes before a consumer parses
    // already-observed output. This reproduces the ordinary overtaking fault.
    let (mut legacy, events, _stop) = extent_fixture(1);
    assert!(events.send(extent_output(QUERY)));
    assert!(legacy.capture_output_extent().unwrap().remaining().unwrap() > 0);
    legacy.write(QUIT).unwrap();
    legacy.poll_output(
        QUERY.len(),
        || true,
        |data, _| assert_eq!(data.as_bytes(), QUERY),
    );
    legacy.write(REPLY).unwrap();
    let first = legacy.write_tx.queue.take().unwrap();
    assert_eq!(first.bytes.as_slice(), QUIT);
    legacy.write_tx.queue.finish(&first);
    let second = legacy.write_tx.queue.take().unwrap();
    assert_eq!(second.bytes.as_slice(), REPLY);
    legacy.write_tx.queue.finish(&second);

    // The input intent owns a finite extent while the consumer applies its
    // older output and publishes the derived reply. Parser application alone
    // does not certify that publication has completed.
    let (mut fenced, events, _stop) = extent_fixture(1);
    assert!(events.send(extent_output(QUERY)));
    let extent = fenced.capture_output_extent().unwrap();
    assert_eq!(extent.remaining(), Some(QUERY.len()));
    fenced.poll_output(
        extent.remaining().unwrap(),
        || true,
        |data, _| assert_eq!(data.as_bytes(), QUERY),
    );
    assert_eq!(extent.remaining(), Some(0));
    assert!(fenced.write_tx.queue.state.lock().pending.is_empty());
    fenced.write_response(REPLY.to_vec()).unwrap();
    fenced.write(QUIT).unwrap();
    let first = fenced.write_tx.queue.take().unwrap();
    assert_eq!(first.bytes.as_slice(), REPLY);
    assert!(first.origin == WriteOrigin::Reply);
    fenced.write_tx.queue.finish(&first);
    let second = fenced.write_tx.queue.take().unwrap();
    assert_eq!(second.bytes.as_slice(), QUIT);
    fenced.write_tx.queue.finish(&second);
}

struct OutputCapacityTransport {
    scripted_reads: VecDeque<ReadOutcome>,
    read_failures: usize,
    reap_probes: usize,
    batch_bytes: Option<usize>,
    hangup_limit: Option<Duration>,
    descriptor: std::os::unix::net::UnixStream,
    capacity: Option<std::num::NonZeroUsize>,
    alive: Arc<AtomicBool>,
}

impl AsFd for OutputCapacityTransport {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.descriptor.as_fd()
    }
}

impl SessionTransport for OutputCapacityTransport {
    fn read(&mut self, buffer: &mut [u8]) -> Result<ReadOutcome, String> {
        use std::io::Read;
        if let Some(outcome) = self.scripted_reads.pop_front() {
            buffer[0] = b'x';
            return Ok(outcome);
        }
        if self.read_failures != 0 {
            self.read_failures -= 1;
            return Err("temporary read failure".into());
        }
        match self.descriptor.read(buffer) {
            Ok(0) => Ok(ReadOutcome::Eof),
            Ok(count) => Ok(ReadOutcome::Data(count)),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(ReadOutcome::WouldBlock),
            Err(error) => Err(error.to_string()),
        }
    }

    fn write(&mut self, bytes: &[u8]) -> Result<WriteOutcome, String> {
        use std::io::Write;
        match self.descriptor.write(bytes) {
            Ok(count) => Ok(WriteOutcome::Written(count)),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(WriteOutcome::WouldBlock),
            Err(error) => Err(error.to_string()),
        }
    }

    fn resize(&mut self, _: usize, _: usize) -> Result<(), String> {
        Ok(())
    }

    fn output_event_capacity(&self) -> Option<std::num::NonZeroUsize> {
        self.capacity
    }

    fn read_batch_bytes(&self) -> Option<usize> {
        self.batch_bytes
    }

    fn hangup_timeout(&self) -> Option<Duration> {
        self.hangup_limit
    }

    fn terminate_on_read_error(&mut self) -> bool {
        if self.hangup_limit.is_none() {
            return false;
        }
        self.signal_terminate();
        true
    }

    fn is_alive(&mut self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn try_reap(&mut self) -> Option<i32> {
        self.reap_probes += 1;
        (!self.is_alive()).then_some(23)
    }

    fn wait_timeout(&mut self, _: u64) -> Result<i32, String> {
        self.try_reap().ok_or_else(|| "still alive".into())
    }

    fn signal_terminate(&mut self) {
        self.alive.store(false, Ordering::Release);
    }

    fn force_kill_and_reap(&mut self) {
        self.alive.store(false, Ordering::Release);
    }
}

fn output_capacity_transport(
    capacity: Option<usize>,
) -> (OutputCapacityTransport, std::os::unix::net::UnixStream) {
    let (descriptor, peer) = std::os::unix::net::UnixStream::pair().unwrap();
    descriptor.set_nonblocking(true).unwrap();
    (
        OutputCapacityTransport {
            scripted_reads: VecDeque::new(),
            read_failures: 0,
            reap_probes: 0,
            batch_bytes: None,
            hangup_limit: None,
            descriptor,
            capacity: capacity.map(|value| std::num::NonZeroUsize::new(value).unwrap()),
            alive: Arc::new(AtomicBool::new(true)),
        },
        peer,
    )
}

#[test]
fn custom_transport_read_failure_retires_input_and_waits_for_cleanup_status() {
    use std::io::Write;
    for (outcome, reason) in [
        (ReadOutcome::Hangup, "hung up"),
        (ReadOutcome::Eof, "hung up"),
        (ReadOutcome::Data(0), "invalid read count"),
    ] {
        let (mut transport, mut peer) = output_capacity_transport(Some(1));
        transport.hangup_limit = Some(Duration::ZERO);
        transport.scripted_reads = [ReadOutcome::Data(1), outcome, outcome].into();
        let actor = SessionActor::start(transport, WakeSink::new(|| {})).unwrap();
        peer.write_all(b"ready").unwrap();
        let next = || actor.events().recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(next(), SessionEvent::Output(batch) if batch.as_bytes() == b"x"));
        assert!(matches!(next(), SessionEvent::Error(message) if message.contains(reason)));
        assert_eq!(actor.write(b"late"), Err(WriteError::Closed));
        assert!(matches!(
            next(),
            SessionEvent::ExitTail(ExitTail::ReadFailed)
        ));
        assert!(matches!(next(), SessionEvent::Exit(23)));
        assert!(!actor.inspect_transport(|transport| transport.alive.load(Ordering::Acquire)));
    }
}

#[test]
fn exit_already_available_at_hangup_beats_custom_recovery_timeout() {
    use std::io::Write;
    let (mut transport, mut peer) = output_capacity_transport(Some(1));
    transport.hangup_limit = Some(Duration::ZERO);
    transport.alive.store(false, Ordering::Release);
    transport.scripted_reads = [ReadOutcome::Hangup, ReadOutcome::Hangup].into();
    peer.write_all(b"tail").unwrap();
    let actor = SessionActor::start(transport, WakeSink::new(|| {})).unwrap();
    let next = || actor.events().recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(matches!(next(), SessionEvent::Output(batch) if batch.as_bytes() == b"tail"));
    assert!(matches!(next(), SessionEvent::Exit(23)));
}

#[test]
fn repeated_read_failures_use_recovery_probes_before_resuming_output() {
    use std::io::Write;
    let (mut transport, mut peer) = output_capacity_transport(Some(1));
    transport.scripted_reads.push_back(ReadOutcome::Data(1));
    transport.read_failures = 3;
    let actor = SessionActor::start(transport, WakeSink::new(|| {})).unwrap();
    peer.write_all(b"ready").unwrap();
    let next = || actor.events().recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(matches!(next(), SessionEvent::Output(batch) if batch.as_bytes() == b"x"));
    assert!(
        matches!(next(), SessionEvent::Error(error) if error.contains("temporary read failure"))
    );
    assert!(matches!(next(), SessionEvent::Output(batch) if batch.as_bytes() == b"ready"));
    // The failed transport left the descriptor readable throughout. A
    // normal readiness loop would retry immediately and skip these probes.
    assert!(actor.inspect_transport(|transport| transport.reap_probes) >= 1);
    actor.write(b"still writable").unwrap();
}

#[test]
fn explicit_read_limit_applies_before_and_after_a_hangup_without_a_child_pid() {
    use std::io::Write;
    for (limit, recover) in [(7, false), (7, true), (0, false)] {
        let (mut transport, mut peer) = output_capacity_transport(Some(1));
        transport.batch_bytes = Some(limit);
        if recover {
            transport.scripted_reads.push_back(ReadOutcome::Hangup);
        }
        let actor = SessionActor::start(transport, WakeSink::new(|| {})).unwrap();
        let expected = b"one continuous read from the same PTY";
        peer.write_all(expected).unwrap();
        let mut received = Vec::new();
        let mut sequence = 0;
        while received.len() < expected.len() {
            let SessionEvent::Output(batch) =
                actor.events().recv_timeout(Duration::from_secs(2)).unwrap()
            else {
                panic!("unexpected terminal notice")
            };
            assert!((1..=limit.max(1)).contains(&batch.len()));
            sequence += 1;
            let origin = batch.fragments().next().unwrap().origin.unwrap();
            assert_eq!(origin.total, batch.len());
            assert_eq!(origin.sequence, sequence);
            received.extend_from_slice(batch.as_bytes());
        }
        assert_eq!(received, expected);
    }
}

#[test]
fn short_reads_do_not_double_storage_beyond_an_explicit_batch_limit() {
    use std::io::Write;
    let (mut transport, mut peer) = output_capacity_transport(Some(1));
    let limit = 10_000;
    transport.batch_bytes = Some(limit);
    transport.scripted_reads = [7_000, 2_000, 1_000].map(ReadOutcome::Data).into();
    let actor = SessionActor::start(transport, WakeSink::new(|| {})).unwrap();
    peer.write_all(b"!").unwrap();
    let next = || actor.events().recv_timeout(Duration::from_secs(2)).unwrap();
    let SessionEvent::Output(batch) = next() else {
        panic!("expected output");
    };
    let bytes = batch.into_bytes();
    assert_eq!(bytes.len(), limit);
    assert!(bytes.capacity() <= limit);
    assert!(matches!(next(), SessionEvent::Output(batch) if batch.as_bytes() == b"!"));
}

#[test]
fn first_small_output_uses_the_same_storage_as_subsequent_batches() {
    use std::io::Write;

    let (transport, mut peer) = output_capacity_transport(Some(1));
    let actor = SessionActor::start(transport, WakeSink::new(|| {})).unwrap();
    let mut capacities = Vec::new();
    for (sequence, byte) in [(1, b'a'), (2, b'b')] {
        let sent = Instant::now();
        peer.write_all(&[byte]).unwrap();
        let SessionEvent::Output(batch) =
            actor.events().recv_timeout(Duration::from_secs(2)).unwrap()
        else {
            panic!("expected reader output");
        };
        assert_eq!(batch.as_bytes(), &[byte]);
        let origin = batch.fragments().next().unwrap().origin.unwrap();
        assert_eq!(origin.sequence, sequence);
        assert_eq!(Some(origin.source), actor.output_source());
        assert!(origin.read_at >= sent);
        capacities.push(batch.into_bytes().capacity());
    }
    assert_eq!(capacities[0], capacities[1]);
    assert!(capacities[0] < 1024);
}

#[test]
fn short_reads_crossing_the_dispatch_threshold_keep_the_whole_last_read() {
    use std::io::Write;

    // 32 short reads leave 32 bytes until dispatch. The next read belongs
    // entirely to this batch, without doubling storage just before sending.
    let (mut transport, mut peer) = output_capacity_transport(Some(1));
    transport.scripted_reads = [ReadOutcome::Data(4095); 66].into();
    let actor = SessionActor::start(transport, WakeSink::new(|| {})).unwrap();
    peer.write_all(b"!").unwrap();
    for sequence in 1..=2 {
        let SessionEvent::Output(batch) =
            actor.events().recv_timeout(Duration::from_secs(2)).unwrap()
        else {
            panic!("expected reader output");
        };
        assert_eq!(
            batch.fragments().next().unwrap().origin.unwrap().sequence,
            sequence
        );
        let bytes = batch.into_bytes();
        assert_eq!(bytes.len(), 33 * 4095);
        assert!(bytes.iter().step_by(4095).all(|&byte| byte == b'x'));
        assert_eq!(bytes.capacity(), bytes.len());
    }
    let SessionEvent::Output(tail) = actor.events().recv_timeout(Duration::from_secs(2)).unwrap()
    else {
        panic!("expected trailing byte");
    };
    assert_eq!(tail.as_bytes(), b"!");
    assert!(tail.into_bytes().capacity() < 1024);
}

#[test]
fn invalid_transport_read_preserves_prior_bytes_and_retires_input() {
    use std::io::Write;
    for count in [0, usize::MAX] {
        for recovering in [false, true] {
            let (mut transport, mut peer) = output_capacity_transport(Some(1));
            transport.scripted_reads.push_back(ReadOutcome::Data(1));
            if recovering {
                transport.scripted_reads.push_back(ReadOutcome::Hangup);
            }
            transport.scripted_reads.push_back(ReadOutcome::Data(count));
            let actor = SessionActor::start(transport, WakeSink::new(|| {})).unwrap();
            peer.write_all(b"ready").unwrap();
            let next = || actor.events().recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(matches!(next(), SessionEvent::Output(batch) if batch.as_bytes() == b"x"));
            assert!(matches!(next(), SessionEvent::Error(error)
                if error.contains(&format!("invalid read count {count} "))));
            assert_eq!(actor.write(b"after failure"), Err(WriteError::Closed));
            assert!(matches!(
                actor.events().recv_timeout(Duration::from_secs(2)),
                Err(crossbeam_channel::RecvTimeoutError::Disconnected)
            ));
        }
    }
}

#[test]
fn unexpected_reader_shutdown_retires_idle_writer_before_disconnect() {
    let (transport, _peer) = output_capacity_transport(Some(1));
    let (notify, wakes) = bounded(1);
    let wake = WakeSink::new(move || {
        let _ = notify.try_send(());
    });
    let mut actor = SessionHandle::start_ordered(transport, wake).unwrap();
    let sender = actor.write_sender();
    // Simulate a reader poll ending without the actor initiating shutdown.
    // An idle writer holding a second event sender must not hide the loss.
    actor.stop.lock().reader.take();
    wakes.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(sender.try_send(vec![42]), Err(WriteError::Closed));
    assert!(actor.has_pending_output());
    let done = actor.poll_output(8, || unreachable!(), |_, _| unreachable!());
    assert!(matches!(
        done.notice,
        Some(OutputNotice::Exited { code: None, .. })
    ));
    assert!(actor.output_finished());
}

#[test]
fn ordered_disconnect_wakes_after_a_terminal_read_error() {
    use std::io::Write;

    let (mut transport, mut peer) = output_capacity_transport(Some(1));
    transport.scripted_reads.push_back(ReadOutcome::Data(0));
    let (notify, wakes) = bounded(3);
    let wake = WakeSink::new(move || {
        let _ = notify.try_send(());
    });
    let mut actor = SessionHandle::start_ordered(transport, wake).unwrap();
    peer.write_all(b"ready").unwrap();

    // Error publication and final sender loss can coalesce before a frame.
    wakes.recv_timeout(Duration::from_secs(2)).unwrap();
    wakes.recv_timeout(Duration::from_secs(2)).unwrap();
    let error = actor.poll_output(8, || unreachable!(), |_, _| unreachable!());
    assert!(matches!(error.notice, Some(OutputNotice::Error(_))));
    assert!(error.has_more && actor.has_pending_output());

    let idle = actor.poll_output(0, || unreachable!(), |_, _| unreachable!());
    assert!(idle.notice.is_none() && idle.has_more);
    let done = actor.poll_output(8, || unreachable!(), |_, _| unreachable!());
    assert!(matches!(
        done.notice,
        Some(OutputNotice::Exited { code: None, .. })
    ));
    assert!(!done.has_more && actor.output_finished() && !actor.has_pending_output());
    assert!(wakes.is_empty());
}

#[test]
fn disconnect_during_unwind_records_pending_exit_without_reentering_wake() {
    let ended = Arc::new(AtomicBool::new(false));
    let woke = Arc::new(AtomicBool::new(false));
    let observed = Arc::clone(&woke);
    let (queue, sender) = test_sender(tiny_limits());
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = WakeOnDisconnect {
            ended: Arc::clone(&ended),
            shutdown: Arc::new(AtomicBool::new(false)),
            wake: WakeSink::new(move || observed.store(true, Ordering::Release)),
        };
        let _close_writer = CloseWriterOnReaderExit(&queue);
        panic!("worker failed while publishing");
    }));
    assert!(result.is_err());
    assert_eq!(sender.try_send(vec![42]), Err(WriteError::Closed));
    assert!(ended.load(Ordering::Acquire));
    assert!(!woke.load(Ordering::Acquire));
}

#[test]
fn normal_exit_and_explicit_stop_do_not_add_a_disconnect_wake() {
    for explicit_stop in [false, true] {
        let (transport, peer) = output_capacity_transport(Some(1));
        let alive = Arc::clone(&transport.alive);
        let (notify, wakes) = bounded(2);
        let wake = WakeSink::new(move || {
            let _ = notify.try_send(());
        });
        let mut actor = SessionHandle::start_ordered(transport, wake).unwrap();
        if explicit_stop {
            actor.stop_workers();
        } else {
            alive.store(false, Ordering::Release);
            drop(peer);
            wakes.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        // The wake sender lives until every producer releases its callback.
        assert_eq!(
            wakes.recv_timeout(Duration::from_secs(2)),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        );
        if !explicit_stop {
            let done = actor.poll_output(8, || unreachable!(), |_, _| unreachable!());
            assert!(matches!(
                done.notice,
                Some(OutputNotice::Exited { code: Some(23), .. })
            ));
            assert!(actor.output_finished() && !actor.has_pending_output());
        }
    }
}

#[test]
fn output_capacity_tightens_legacy_channel_and_preserves_default_ceiling() {
    for (requested, expected) in [
        (None, EVENT_CHANNEL_CAP),
        (Some(1), 1),
        (Some(4), 4),
        (Some(EVENT_CHANNEL_CAP + 1), EVENT_CHANNEL_CAP),
    ] {
        let (transport, _peer) = output_capacity_transport(requested);
        let actor = SessionActor::start(transport, WakeSink::new(|| {})).unwrap();
        assert_eq!(actor.events().capacity(), Some(expected));
        actor.stop_workers();
    }
}

#[test]
fn tightened_output_channel_backpressures_without_losing_ordered_tail() {
    use std::{io::Write, net::Shutdown};

    let (transport, mut peer) = output_capacity_transport(Some(1));
    // Keep the kernel socket buffer smaller than the test stream too, so the
    // producer cannot finish merely by buffering the whole body in the kernel.
    let send_buffer: libc::c_int = 4096;
    // SAFETY: peer owns a live socket and send_buffer supplies the declared integer option.
    assert_eq!(
        unsafe {
            libc::setsockopt(
                peer.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_SNDBUF,
                (&send_buffer as *const libc::c_int).cast(),
                std::mem::size_of_val(&send_buffer) as libc::socklen_t,
            )
        },
        0
    );
    let alive = Arc::clone(&transport.alive);
    let completed = Arc::new(AtomicBool::new(false));
    let producer_completed = Arc::clone(&completed);
    let expected: Vec<_> = (0..2 * 1024 * 1024)
        .map(|index| (index % 251) as u8)
        .collect();
    let source = expected.clone();
    let mut actor = SessionHandle::start_ordered(transport, WakeSink::new(|| {})).unwrap();
    let producer = thread::spawn(move || {
        peer.write_all(&source).unwrap();
        peer.shutdown(Shutdown::Write).unwrap();
        alive.store(false, Ordering::Release);
        producer_completed.store(true, Ordering::Release);
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while actor
        .write_tx
        .queue
        .output_progress
        .observed
        .load(Ordering::Acquire)
        == 0
    {
        assert!(
            Instant::now() < deadline,
            "reader did not reach the full output channel"
        );
        thread::yield_now();
    }
    assert!(
        !completed.load(Ordering::Acquire),
        "paused consumer did not backpressure its producer"
    );

    let mut received = Vec::new();
    loop {
        let progress = actor.poll_output(
            8191,
            || true,
            |batch, _| received.extend_from_slice(batch.as_bytes()),
        );
        if let Some(notice) = progress.notice {
            assert!(matches!(
                notice,
                OutputNotice::Exited { code: Some(23), .. }
            ));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "bounded consumer did not finish the ordered tail"
        );
        if !progress.has_more {
            thread::yield_now();
        }
    }
    producer.join().unwrap();
    assert!(completed.load(Ordering::Acquire));
    assert_eq!(received, expected);
    assert!(actor.output_finished());
}
