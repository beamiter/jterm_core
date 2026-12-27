use super::*;
#[cfg(test)]
use jterm_engine::clipboard::read_response;
use jterm_engine::clipboard::{
    ReadQuery, ReadReplyFrame, MAX_CLIPBOARD_QUERIES, MAX_CLIPBOARD_READ_RESPONSE_BYTES,
};
use std::sync::atomic::{AtomicBool, Ordering};

struct Record {
    bytes: VecDeque<u8>,
    authorization: Option<Arc<AtomicBool>>,
    generation: u64,
    frame: ReadReplyFrame,
    written: u32,
    preceding_plain: usize,
}

pub(super) struct ClipboardReplies {
    records: VecDeque<Record>,
    authorization: Option<Arc<AtomicBool>>,
    charge: Charge,
}
impl Default for ClipboardReplies {
    fn default() -> Self {
        Self {
            records: VecDeque::new(),
            authorization: None,
            charge: shared_budget().empty_charge(),
        }
    }
}
impl ClipboardReplies {
    pub(super) fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
    pub(super) fn clear(&mut self) {
        let bytes = self.records.iter().map(|record| record.bytes.len()).sum();
        self.records.clear();
        self.charge.release(bytes);
    }
    fn queue(
        &mut self,
        bytes: Vec<u8>,
        authorization: Option<Arc<AtomicBool>>,
        generation: u64,
        frame: ReadReplyFrame,
        preceding_plain: usize,
    ) -> Result<(), String> {
        if self.records.len() > MAX_CLIPBOARD_QUERIES
            || bytes.len() > MAX_CLIPBOARD_READ_RESPONSE_BYTES
        {
            return Err("pending clipboard reply limit".into());
        }
        self.charge
            .try_add(bytes.len(), true)
            .map_err(|_| "process clipboard reply limit")?;
        self.records.push_back(Record {
            bytes: bytes.into(),
            authorization,
            generation,
            frame,
            written: 0,
            preceding_plain,
        });
        Ok(())
    }
    pub(super) fn preceding_plain(&self) -> Option<usize> {
        self.records.front().map(|record| record.preceding_plain)
    }
    pub(super) fn advance_plain(&mut self, count: usize) {
        for record in &mut self.records {
            record.preceding_plain = record.preceding_plain.saturating_sub(count);
        }
    }
    pub(super) fn flush_one(
        &mut self,
        io: &mut Option<SessionIo>,
        generation: u64,
    ) -> Result<usize, String> {
        let Some(record) = self.records.front_mut() else {
            return Ok(0);
        };
        debug_assert_eq!(record.preceding_plain, 0);
        if record.authorization.as_ref().is_some_and(|authorization| {
            !authorization.load(Ordering::Acquire) || record.generation != generation
        }) {
            let remaining = record.bytes.len();
            let terminator = record.frame.terminator();
            if remaining > terminator.len() {
                // Keep the unfinished nonpayload header and terminator. If
                // writing already reached the terminator, leave its suffix in
                // place so a split 7-bit ST cannot repeat its ESC.
                let mut refusal = record.frame.response("");
                let header_len = refusal.len() - terminator.len();
                refusal.drain(..(record.written as usize).min(header_len));
                self.charge.release(remaining - refusal.len());
                record.bytes = refusal.into();
            }
            record.authorization = None;
        }
        let count = io
            .as_mut()
            .ok_or("writer closed")?
            .write(record.bytes.make_contiguous())?;
        if count > 0 {
            // A record's admitted wire length cannot exceed 4 MiB.
            record.written += count as u32;
            record.bytes.drain(..count);
            self.charge.release(count);
            if record.bytes.is_empty() {
                self.records.pop_front();
            }
        }
        Ok(count)
    }
}

impl Session {
    /// The host retains the fence and may revoke it without waiting for the
    /// session mutex. Each uncommitted PTY prefix checks it again.
    pub fn set_remote_clipboard_access(
        &mut self,
        read_authorization: Option<Arc<AtomicBool>>,
        write_allowed: bool,
        filter: fn(char) -> bool,
    ) {
        if let Some(previous) = self.clipboard_replies.authorization.take() {
            if read_authorization
                .as_ref()
                .is_none_or(|next| !Arc::ptr_eq(&previous, next))
            {
                previous.store(false, Ordering::Release);
            }
        }
        let read_allowed = read_authorization
            .as_ref()
            .is_some_and(|authorization| authorization.load(Ordering::Acquire));
        self.clipboard_replies.authorization = read_authorization;
        let denied = self.terminal.engine.set_remote_clipboard_access_framed(
            read_allowed,
            write_allowed,
            filter,
        );
        self.queue_clipboard_denials(denied);
    }
    pub(super) fn retire_clipboard_queries(&mut self) {
        if let Some(authorization) = self.clipboard_replies.authorization.take() {
            authorization.store(false, Ordering::Release);
        }
        let denied = self.terminal.engine.retire_remote_clipboard_read_frames();
        self.queue_clipboard_denials(denied);
    }
    fn queue_clipboard_denials(&mut self, denied: Vec<ReadReplyFrame>) {
        for frame in denied {
            if let Err(error) =
                self.clipboard_replies
                    .queue(frame.response(""), None, 0, frame, self.replies.len())
            {
                self.fail_writer(error);
                break;
            }
        }
    }
    pub fn take_remote_clipboard_query(&mut self) -> Option<ReadQuery> {
        if self.closed || self.is_exited() || self.write_error.is_some() {
            return None;
        }
        if self.has_pending_replies() {
            return None;
        }
        if self
            .clipboard_replies
            .authorization
            .as_ref()
            .is_none_or(|authorization| !authorization.load(Ordering::Acquire))
        {
            let denied = self.terminal.engine.retire_remote_clipboard_read_frames();
            self.queue_clipboard_denials(denied);
            return None;
        }
        self.terminal.engine.take_remote_clipboard_query()
    }
    /// Complete one exact FIFO query. Oversized text becomes an empty reply.
    /// No clipboard payload is admitted after the host revokes its fence.
    pub fn reply_remote_clipboard_query(
        &mut self,
        query: &ReadQuery,
        text: Option<&str>,
    ) -> Result<bool, String> {
        if self.closed || self.is_exited() || self.write_error.is_some() {
            return Ok(false);
        }
        if !self.terminal.engine.complete_remote_clipboard_query(query) {
            return Ok(false);
        }
        let authorization = self
            .clipboard_replies
            .authorization
            .as_ref()
            .filter(|authorization| authorization.load(Ordering::Acquire))
            .cloned();
        let text = if authorization.is_some() {
            text.unwrap_or("")
        } else {
            ""
        };
        let reply = query.frame().response(text);
        if let Err(error) = self.clipboard_replies.queue(
            reply,
            authorization,
            query.generation(),
            query.frame(),
            self.replies.len(),
        ) {
            self.fail_writer(error.clone());
            return Err(error);
        }
        if self.input_boundary.is_none() {
            self.flush_replies();
        }
        Ok(true)
    }
    pub(super) fn has_pending_replies(&self) -> bool {
        !self.replies.is_empty() || !self.clipboard_replies.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jterm_engine::clipboard::MAX_CLIPBOARD_READ_BYTES;
    use std::{io::Write, sync::Mutex};
    struct Writer {
        output: Arc<Mutex<Vec<u8>>>,
        budget: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let limit = self.budget.load(Ordering::Acquire);
            if limit == 0 {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let count = bytes.len().min(limit);
            self.output
                .lock()
                .unwrap()
                .extend_from_slice(&bytes[..count]);
            self.budget.fetch_sub(count, Ordering::AcqRel);
            Ok(count)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    type Fixture = (
        Session,
        Arc<AtomicBool>,
        Arc<Mutex<Vec<u8>>>,
        Arc<std::sync::atomic::AtomicUsize>,
    );
    fn fixture() -> Fixture {
        let mut session = Session::spawn(2, 20).unwrap();
        let guard = Arc::new(AtomicBool::new(true));
        session.set_remote_clipboard_access(Some(guard.clone()), false, |_| false);
        let output = Arc::new(Mutex::new(Vec::new()));
        let budget = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        session.io.as_mut().unwrap().writer = Some(Box::new(Writer {
            output: output.clone(),
            budget: budget.clone(),
        }));
        (session, guard, output, budget)
    }
    fn query(session: &mut Session) -> ReadQuery {
        assert!(session
            .terminal
            .engine
            .feed(b"\x1b]52;c;?\x07")
            .unwrap()
            .is_empty());
        session.take_remote_clipboard_query().unwrap()
    }
    #[test]
    fn maximum_response_is_bounded_and_streamed_without_the_ordinary_reply_limit() {
        let (mut session, _, output, budget) = fixture();
        let query = query(&mut session);
        let text = "x".repeat(MAX_CLIPBOARD_READ_BYTES);
        session
            .reply_remote_clipboard_query(&query, Some(&text))
            .unwrap();
        assert!(output.lock().unwrap().is_empty());
        budget.store(usize::MAX / 2, Ordering::Release);
        session.flush_replies();
        assert_eq!(*output.lock().unwrap(), read_response(&text, b"\x07"));
        assert!(!session.has_pending_replies());
        session.close().unwrap();
    }
    #[test]
    fn theme_notices_preserve_the_position_of_a_partially_written_clipboard_reply() {
        let (mut session, _, output, budget) = fixture();
        let dark = jterm_engine::colors::TerminalDefaultColors::default();
        session.set_color_defaults(dark);
        session.terminal.engine.feed(b"\x1b[?2031h").unwrap();
        let query = query(&mut session);

        let light_notice = b"\x1b[?997;2n";
        let clipboard = b"\x1b]52;c;eA==\x07";
        let dark_notice = b"\x1b[?997;1n";
        session.set_color_defaults(jterm_engine::colors::TerminalDefaultColors {
            background: (255, 255, 255),
            ..dark
        });
        budget.store(light_notice.len() + 3, Ordering::Release);
        assert!(session
            .reply_remote_clipboard_query(&query, Some("x"))
            .unwrap());
        assert_eq!(
            *output.lock().unwrap(),
            [&light_notice[..], &clipboard[..3]].concat()
        );
        session.set_color_defaults(dark);
        budget.store(1024, Ordering::Release);
        session.flush_replies();
        assert_eq!(
            *output.lock().unwrap(),
            [&light_notice[..], &clipboard[..], &dark_notice[..]].concat()
        );
        assert!(!session.has_pending_replies());
        assert_eq!(session.dropped_reply_bytes(), 0);
        session.close().unwrap();
    }

    #[test]
    fn revocation_discards_unsent_secrets_and_closes_an_already_started_record() {
        for prefix in [0, 11] {
            let (mut session, guard, output, budget) = fixture();
            let query = query(&mut session);
            budget.store(prefix, Ordering::Release);
            session
                .reply_remote_clipboard_query(&query, Some("secret clipboard payload"))
                .unwrap();
            let before = output.lock().unwrap().clone();
            guard.store(false, Ordering::Release);
            budget.store(1024, Ordering::Release);
            session.flush_replies();
            let mut expected = before;
            expected.extend_from_slice(if prefix == 0 {
                b"\x1b]52;c;\x07"
            } else {
                b"\x07"
            });
            assert_eq!(*output.lock().unwrap(), expected);
            assert!(!session.has_pending_replies());
            session.close().unwrap();
        }
    }
    #[test]
    fn policy_generation_retires_async_tokens_and_pending_queries_in_fifo_order() {
        let (mut session, _, output, budget) = fixture();
        let first = query(&mut session);
        session.terminal.engine.feed(b"\x1b]52;c;?\x1b\\").unwrap();
        session.set_remote_clipboard_access(None, false, |_| false);
        assert!(!session
            .reply_remote_clipboard_query(&first, Some("secret"))
            .unwrap());
        budget.store(1024, Ordering::Release);
        session.flush_replies();
        assert_eq!(*output.lock().unwrap(), b"\x1b]52;c;\x07\x1b]52;c;\x1b\\");
        session.close().unwrap();
    }
    #[test]
    fn terminal_reset_invalidates_a_queued_response_even_with_a_live_host_fence() {
        let (mut session, guard, output, budget) = fixture();
        let query = query(&mut session);
        session
            .reply_remote_clipboard_query(&query, Some("secret"))
            .unwrap();
        session.terminal.engine.feed(b"\x1bc").unwrap();
        assert!(guard.load(Ordering::Acquire));
        budget.store(1024, Ordering::Release);
        session.flush_replies();
        assert_eq!(*output.lock().unwrap(), b"\x1b]52;c;\x07");
        session.close().unwrap();
    }
    #[test]
    fn clipboard_refusals_finish_an_already_started_ordinary_control_frame_first() {
        let (mut session, _, output, budget) = fixture();
        let _query = query(&mut session);
        let mut reservation = session.reserve_read_replies().unwrap();
        let ordinary = b"\x1b[?2004;2$y";
        session.queue_replies(ordinary.to_vec(), &mut reservation);
        budget.store(4, Ordering::Release);
        session.flush_replies();
        assert_eq!(*output.lock().unwrap(), &ordinary[..4]);
        session.set_remote_clipboard_access(None, false, |_| false);
        budget.store(1024, Ordering::Release);
        session.flush_replies();
        let mut expected = ordinary.to_vec();
        expected.extend_from_slice(b"\x1b]52;c;\x07");
        assert_eq!(*output.lock().unwrap(), expected);
        session.close().unwrap();
    }
    #[test]
    fn sensitive_and_ordinary_replies_keep_their_enqueue_boundaries() {
        let (mut session, _, output, budget) = fixture();
        let query = query(&mut session);
        let mut reservation = session.reserve_read_replies().unwrap();
        session.queue_replies(b"FIRST".to_vec(), &mut reservation);
        budget.store(2, Ordering::Release);
        session.flush_replies();
        session
            .reply_remote_clipboard_query(&query, Some("secret"))
            .unwrap();
        let mut reservation = session.reserve_read_replies().unwrap();
        session.queue_replies(b"SECOND".to_vec(), &mut reservation);
        budget.store(1024, Ordering::Release);
        session.flush_replies();
        let mut expected = b"FIRST".to_vec();
        expected.extend_from_slice(&read_response("secret", b"\x07"));
        expected.extend_from_slice(b"SECOND");
        assert_eq!(*output.lock().unwrap(), expected);
        session.close().unwrap();
    }
    #[test]
    fn a_late_clipboard_callback_cannot_split_a_partial_user_input_record() {
        let (mut session, _, output, budget) = fixture();
        let query = query(&mut session);
        session.enable_ordered_input();
        session.submit_input(b"USER".to_vec()).unwrap();
        budget.store(2, Ordering::Release);
        session.drive().unwrap();
        assert_eq!(*output.lock().unwrap(), b"US");
        assert!(session.input_boundary.is_some());
        session
            .reply_remote_clipboard_query(&query, Some("secret"))
            .unwrap();
        assert_eq!(*output.lock().unwrap(), b"US");
        budget.store(1024, Ordering::Release);
        session.poll().unwrap();
        assert_eq!(*output.lock().unwrap(), b"US");
        budget.store(2, Ordering::Release);
        session.drive().unwrap();
        assert_eq!(*output.lock().unwrap(), b"USER");
        assert!(!session.input_idle());
        budget.store(1024, Ordering::Release);
        session.poll().unwrap();
        assert!(session.input_idle());
        let mut expected = b"USER".to_vec();
        expected.extend_from_slice(&read_response("secret", b"\x07"));
        assert_eq!(*output.lock().unwrap(), expected);
        session.close().unwrap();
    }
    #[test]
    fn output_poll_retries_a_reply_blocked_just_after_the_raw_suffix() {
        let (mut session, _, output, budget) = fixture();
        let query = query(&mut session);
        budget.store(2, Ordering::Release);
        assert_eq!(session.write_transaction_chunk(b"USER").unwrap(), 2);
        session
            .reply_remote_clipboard_query(&query, Some("sample"))
            .unwrap();
        // The suffix is accepted, but no capacity remains for its reply.
        budget.store(2, Ordering::Release);
        assert_eq!(session.write_transaction_chunk(b"ER").unwrap(), 2);
        assert_eq!(*output.lock().unwrap(), b"USER");
        assert!(session.needs_write_retry());

        budget.store(4, Ordering::Release);
        session.poll().unwrap();
        assert_eq!(*output.lock().unwrap(), b"USER\x1b]52");
        assert_eq!(session.write(b"LATER").unwrap(), 0);
        budget.store(1024, Ordering::Release);
        session.poll_with_sync_capture(true).unwrap();
        assert!(!session.needs_write_retry());
        assert_eq!(session.write(b"LATER").unwrap(), 5);
        let mut expected = b"USER".to_vec();
        expected.extend_from_slice(&read_response("sample", b"\x07"));
        expected.extend_from_slice(b"LATER");
        assert_eq!(*output.lock().unwrap(), expected);
        session.close().unwrap();
    }
    #[test]
    fn an_older_empty_response_cannot_be_overtaken_by_a_later_authorized_read() {
        let (mut session, _, _, _) = fixture();
        let mut reservation = session.reserve_read_replies().unwrap();
        session.queue_replies(b"\x1b]52;c;\x1b\\".to_vec(), &mut reservation);
        session.terminal.engine.feed(b"\x1b]52;c;?\x07").unwrap();
        assert!(session.take_remote_clipboard_query().is_none());
        session.close().unwrap();
    }

    // Give these fixtures an independent accounting pool so parallel session
    // tests cannot change the bytes charged for this terminal's replies.
    fn isolated_reply_budget(session: &mut Session) -> Arc<crate::process_input_budget::Budget> {
        let budget = Arc::new(crate::process_input_budget::Budget::new(
            READ_BUDGET * 4,
            READ_BUDGET,
        ));
        session.reply_charge = budget.empty_charge();
        session.clipboard_replies.charge = budget.empty_charge();
        budget
    }

    #[test]
    fn c1_revocation_keeps_the_original_frame_and_releases_unsent_wire_bytes() {
        for (select, reverse, start) in [
            (&b"\x1b F"[..], &b"\x1b G"[..], &b"\x1b]52;c;"[..]),
            (&b"\x1b G"[..], &b"\x1b F"[..], &b"\x9d52;c;"[..]),
        ] {
            for (request_end, frame_end) in [
                (&b"\x07"[..], &b"\x07"[..]),
                (
                    &b"\x1b\\"[..],
                    if start[0] == 0x9d {
                        &b"\x9c"[..]
                    } else {
                        &b"\x1b\\"[..]
                    },
                ),
            ] {
                let (mut session, _, output, writer_budget) = fixture();
                let charges = isolated_reply_budget(&mut session);
                let packet = [select, b"\x1b]52;c;?", request_end, reverse].concat();
                for (text, payload) in [("scoped-text", &b"c2NvcGVkLXRleHQ="[..]), ("", &b""[..])] {
                    let full = [start, payload, frame_end].concat();
                    let payload_end = start.len() + payload.len();
                    for prefix in 0..=full.len() {
                        let guard = Arc::new(AtomicBool::new(true));
                        session.set_remote_clipboard_access(Some(guard.clone()), false, |_| false);
                        output.lock().unwrap().clear();
                        assert!(session.terminal.engine.feed(&packet).unwrap().is_empty());
                        let token = session.take_remote_clipboard_query().unwrap();
                        writer_budget.store(prefix, Ordering::Release);
                        assert!(session
                            .reply_remote_clipboard_query(&token, Some(text))
                            .unwrap());
                        assert_eq!(*output.lock().unwrap(), full[..prefix]);
                        assert_eq!(charges.usage().reserved_bytes, full.len() - prefix);

                        guard.store(false, Ordering::Release);
                        session.flush_replies();
                        let remaining_header = &start[prefix.min(start.len())..];
                        let remaining_end = &frame_end[prefix.saturating_sub(payload_end)..];
                        let refusal = [remaining_header, remaining_end].concat();
                        assert_eq!(
                            charges.usage().reserved_bytes,
                            refusal.len(),
                            "frame {start:?} {frame_end:?}, prefix {prefix}"
                        );
                        assert_eq!(*output.lock().unwrap(), full[..prefix]);

                        writer_budget.store(1024, Ordering::Release);
                        session.flush_replies();
                        assert_eq!(
                            *output.lock().unwrap(),
                            [&full[..prefix], &refusal].concat(),
                            "frame {start:?} {frame_end:?}, prefix {prefix}"
                        );
                        assert_eq!(charges.usage().reserved_bytes, 0);
                        assert!(!session.has_pending_replies());
                        assert_eq!(session.dropped_reply_bytes(), 0);
                    }
                }
                session.close().unwrap();
            }
        }
    }

    #[test]
    fn c1_mixed_pending_denials_follow_the_partially_written_ordinary_reply() {
        let (mut session, _, output, writer_budget) = fixture();
        let charges = isolated_reply_budget(&mut session);
        session
            .terminal
            .engine
            .feed(b"\x1b G\x1b]52;c;?\x07")
            .unwrap();
        let first = session.take_remote_clipboard_query().unwrap();
        session
            .terminal
            .engine
            .feed(b"\x1b F\x1b]52;c;?\x1b\\")
            .unwrap();
        let ordinary = session.terminal.engine.feed(b"\x1b G\x1b[6n").unwrap();
        assert_eq!(ordinary, b"\x9b1;1R");
        let mut reservation = session.reserve_read_replies().unwrap();
        session.queue_replies(ordinary.clone(), &mut reservation);
        drop(reservation);
        writer_budget.store(2, Ordering::Release);
        session.flush_replies();

        session.set_remote_clipboard_access(None, false, |_| false);
        assert!(!session
            .reply_remote_clipboard_query(&first, Some("stale"))
            .unwrap());
        let old = b"\x9d52;c;\x07";
        let next = b"\x1b]52;c;\x1b\\";
        assert_eq!(*output.lock().unwrap(), ordinary[..2]);
        assert_eq!(
            charges.usage().reserved_bytes,
            ordinary.len() - 2 + old.len() + next.len()
        );
        writer_budget.store(1024, Ordering::Release);
        session.flush_replies();
        assert_eq!(
            *output.lock().unwrap(),
            [&ordinary, &old[..], &next[..]].concat()
        );
        assert_eq!(charges.usage().reserved_bytes, 0);
        assert!(!session.has_pending_replies());
        session.close().unwrap();
    }

    #[test]
    fn c1_host_resize_and_theme_notices_keep_queue_width_and_order() {
        use jterm_engine::{colors::TerminalDefaultColors, native_window_ops::NativeWindowPixels};
        let (mut session, _, output, writer_budget) = fixture();
        let charges = isolated_reply_budget(&mut session);
        let dark = TerminalDefaultColors::default();
        let light = TerminalDefaultColors {
            background: (255, 255, 255),
            ..dark
        };
        session.set_color_defaults(dark);
        let subscribe = session
            .terminal
            .engine
            .feed(b"\x1b G\x1b[?2031h\x1b[?2048h")
            .unwrap();
        assert_eq!(subscribe, b"\x9b48;2;20;0;0t");
        let token = query(&mut session);

        session
            .set_window_pixels(
                2,
                20,
                NativeWindowPixels::Viewport {
                    width: 200,
                    height: 80,
                },
            )
            .unwrap();
        let pixels = &b"\x9b48;2;20;80;200t"[..];
        session.set_color_defaults(light);
        let theme_light = &b"\x9b?997;2n"[..];
        let clipboard = &b"\x9d52;c;eA==\x07"[..];
        writer_budget.store(pixels.len() + theme_light.len() + 2, Ordering::Release);
        assert!(session
            .reply_remote_clipboard_query(&token, Some("x"))
            .unwrap());
        assert_eq!(
            *output.lock().unwrap(),
            [pixels, theme_light, &clipboard[..2]].concat()
        );

        session.terminal.engine.feed(b"\x1b F").unwrap();
        session.resize(3, 22).unwrap();
        session.set_color_defaults(dark);
        let resized = &b"\x1b[48;3;22;0;0t"[..];
        let theme_dark = &b"\x1b[?997;1n"[..];
        assert_eq!(
            charges.usage().reserved_bytes,
            clipboard.len() - 2 + resized.len() + theme_dark.len()
        );
        writer_budget.store(1024, Ordering::Release);
        session.flush_replies();
        assert_eq!(
            *output.lock().unwrap(),
            [pixels, theme_light, clipboard, resized, theme_dark].concat()
        );
        assert_eq!(charges.usage().reserved_bytes, 0);
        assert!(!session.has_pending_replies());
        assert_eq!(session.dropped_reply_bytes(), 0);
        session.close().unwrap();
    }
}
