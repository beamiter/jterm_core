use super::*;
use jterm_engine::clipboard::{
    read_response, ReadQuery, MAX_CLIPBOARD_QUERIES, MAX_CLIPBOARD_READ_RESPONSE_BYTES,
};
use std::sync::atomic::{AtomicBool, Ordering};

struct Record {
    bytes: VecDeque<u8>,
    authorization: Option<Arc<AtomicBool>>,
    generation: u64,
    terminator: &'static [u8],
    started: bool,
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
        terminator: &'static [u8],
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
            terminator,
            started: false,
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
            let old_length = record.bytes.len();
            let refusal = if record.started {
                record.terminator.to_vec()
            } else {
                read_response("", record.terminator)
            };
            if refusal.len() > old_length {
                self.charge
                    .try_add(refusal.len() - old_length, true)
                    .map_err(|_| "clipboard refusal budget")?;
            } else {
                self.charge.release(old_length - refusal.len());
            }
            record.bytes = refusal.into();
            record.authorization = None;
        }
        let count = io
            .as_mut()
            .ok_or("writer closed")?
            .write(record.bytes.make_contiguous())?;
        if count > 0 {
            record.started = true;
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
        let denied =
            self.terminal
                .engine
                .set_remote_clipboard_access(read_allowed, write_allowed, filter);
        self.queue_clipboard_denials(denied);
    }
    pub(super) fn retire_clipboard_queries(&mut self) {
        if let Some(authorization) = self.clipboard_replies.authorization.take() {
            authorization.store(false, Ordering::Release);
        }
        let denied = self.terminal.engine.retire_remote_clipboard_reads();
        self.queue_clipboard_denials(denied);
    }
    fn queue_clipboard_denials(&mut self, denied: Vec<&'static [u8]>) {
        for terminator in denied {
            if let Err(error) = self.clipboard_replies.queue(
                read_response("", terminator),
                None,
                0,
                terminator,
                self.replies.len(),
            ) {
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
            let denied = self.terminal.engine.retire_remote_clipboard_reads();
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
        let reply = read_response(text, query.terminator());
        if let Err(error) = self.clipboard_replies.queue(
            reply,
            authorization,
            query.generation(),
            query.terminator(),
            self.replies.len(),
        ) {
            self.fail_writer(error.clone());
            return Err(error);
        }
        if !self.holding_replies && self.input_boundary.is_none() {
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
        session.drive().unwrap();
        let mut expected = b"USER".to_vec();
        expected.extend_from_slice(&read_response("secret", b"\x07"));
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
}
