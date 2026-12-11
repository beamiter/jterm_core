//! OSC 52 admission and pending effects. Clipboard access and authorization stay
//! with the host; parsing PTY output never reads or writes the host clipboard.
use std::collections::VecDeque;

pub const MAX_CLIPBOARD_BYTES: usize = 100 * 1024;
pub const MAX_CLIPBOARD_QUERIES: usize = 8;
/// Match the native family's largest OSC52 wire-response allowance. Writes
/// retain their existing independent 100KiB admission bound.
pub const MAX_CLIPBOARD_READ_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_CLIPBOARD_READ_BYTES: usize = (MAX_CLIPBOARD_READ_RESPONSE_BYTES - 8) / 4 * 3;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Osc52Clipboard {
    /// Latest accepted write; retained if a later request is invalid.
    pub pending_set: Option<String>,
    /// FIFO read requests, including each request's reply terminator.
    pub pending_queries: VecDeque<&'static [u8]>,
}

impl Osc52Clipboard {
    /// Native hosts historically alias every selection parameter to clipboard.
    /// Codec and invisible-character policy are supplied by the host so this
    /// extraction preserves its exact acceptance boundary.
    pub fn admit(
        &mut self,
        value: &str,
        terminator: &'static [u8],
        decode: impl FnOnce(&str) -> Option<String>,
        is_visual_spoofing: impl Fn(char) -> bool,
    ) {
        let Some((_, data)) = value.split_once(';') else {
            return;
        };
        if data == "?" {
            if self.pending_queries.len() < MAX_CLIPBOARD_QUERIES {
                self.pending_queries.push_back(terminator);
            }
        } else if !data.is_empty() && data.len() <= MAX_CLIPBOARD_BYTES * 4 / 3 + 8 {
            if let Some(text) = decode(data) {
                if text.len() <= MAX_CLIPBOARD_BYTES
                    && !text.chars().any(|ch| {
                        !matches!(ch, '\n' | '\t' | '\r')
                            && (ch.is_control() || ch == '\u{fffd}' || is_visual_spoofing(ch))
                    })
                {
                    self.pending_set = Some(text);
                }
            }
        }
    }

    pub fn take_set(&mut self) -> Option<String> {
        self.pending_set.take()
    }
    pub fn take_query(&mut self) -> Option<&'static [u8]> {
        self.pending_queries.pop_front()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fifo_limit_terminator_and_write_coalescing_are_independent() {
        let mut state = Osc52Clipboard::default();
        for i in 0..10 {
            state.admit(
                "arbitrary;?",
                if i % 2 == 0 { b"\x07" } else { b"\x1b\\" },
                |_| panic!("query decoded"),
                |_| false,
            );
        }
        for i in 0..8 {
            assert_eq!(
                state.take_query(),
                Some(if i % 2 == 0 {
                    &b"\x07"[..]
                } else {
                    &b"\x1b\\"[..]
                })
            );
        }
        assert_eq!(state.take_query(), None);
        state.admit("c;first", b"\x07", |s| Some(s.into()), |_| false);
        state.admit("p;second", b"\x07", |s| Some(s.into()), |_| false);
        state.admit("s;bad", b"\x07", |_| None, |_| false);
        state.admit("c;", b"\x07", |_| panic!("empty decoded"), |_| false);
        assert_eq!(state.take_set().as_deref(), Some("second"));
        assert_eq!(state.take_set(), None);
    }
    #[test]
    fn admission_bounds_and_unsafe_text_preserve_last_valid_effect() {
        let mut state = Osc52Clipboard::default();
        state.admit(
            "c;x",
            b"\x07",
            |_| Some("x".repeat(MAX_CLIPBOARD_BYTES)),
            |_| false,
        );
        assert_eq!(
            state.pending_set.as_ref().unwrap().len(),
            MAX_CLIPBOARD_BYTES
        );
        for text in [
            "x".repeat(MAX_CLIPBOARD_BYTES + 1),
            "bad\x1b".into(),
            "bad\u{fffd}".into(),
            "bad\u{202e}".into(),
        ] {
            state.admit("c;x", b"\x07", |_| Some(text), |c| c == '\u{202e}');
            assert_eq!(
                state.pending_set.as_ref().unwrap().len(),
                MAX_CLIPBOARD_BYTES
            );
        }
        let oversized = format!("c;{}", "x".repeat(MAX_CLIPBOARD_BYTES * 4 / 3 + 9));
        state.admit(
            &oversized,
            b"\x07",
            |_| panic!("oversize decoded"),
            |_| false,
        );
        state.admit("c;x", b"\x07", |_| Some("\r\n\t好".into()), |_| false);
        assert_eq!(state.take_set().as_deref(), Some("\r\n\t好"));
    }
}

/// Framing captured when an OSC 52 query is admitted, before host authorization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadReplyFrame {
    bell: bool,
    width: crate::c1::C1Width,
}

impl ReadReplyFrame {
    pub(crate) fn new(requested: &[u8], width: crate::c1::C1Width) -> Self {
        Self {
            bell: requested == b"\x07",
            width,
        }
    }

    pub(crate) fn requested_terminator(self) -> &'static [u8] {
        if self.bell {
            b"\x07"
        } else {
            b"\x1b\\"
        }
    }

    pub fn terminator(self) -> &'static [u8] {
        if self.bell {
            b"\x07"
        } else if self.width == crate::c1::C1Width::EightBit {
            b"\x9c"
        } else {
            b"\x1b\\"
        }
    }

    fn prefix(self) -> &'static [u8] {
        if self.width == crate::c1::C1Width::EightBit {
            b"\x9d52;c;"
        } else {
            b"\x1b]52;c;"
        }
    }

    pub fn response(self, text: &str) -> Vec<u8> {
        encode_read_response(text, self)
    }
}

/// A host may complete only the oldest query in its current authorization.
/// Fields stay private so a stale or foreign token cannot be reconstructed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadQuery {
    generation: u64,
    sequence: u64,
    frame: ReadReplyFrame,
}
impl ReadQuery {
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn terminator(&self) -> &'static [u8] {
        self.frame.requested_terminator()
    }
    pub fn frame(&self) -> ReadReplyFrame {
        self.frame
    }
}

#[derive(Default)]
pub(crate) struct ReadQueries {
    generation: u64,
    sequence: u64,
    pending: VecDeque<ReadQuery>,
    in_flight: Option<ReadQuery>,
}
impl ReadQueries {
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
    pub(crate) fn retire(&mut self) -> Vec<ReadReplyFrame> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static GENERATION: AtomicU64 = AtomicU64::new(1);
        let mut denied = Vec::new();
        if let Some(query) = self.in_flight.take() {
            denied.push(query.frame);
        }
        denied.extend(self.pending.drain(..).map(|query| query.frame));
        // try_update is newer than this crate's MSRV.
        #[allow(deprecated)]
        let generation = GENERATION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .unwrap_or(0);
        self.generation = generation;
        self.sequence = 0;
        denied
    }
    pub(crate) fn admit(&mut self, frame: ReadReplyFrame) {
        if self.generation == 0
            || self.pending.len() + usize::from(self.in_flight.is_some()) >= MAX_CLIPBOARD_QUERIES
        {
            return;
        }
        let Some(sequence) = self.sequence.checked_add(1) else {
            return;
        };
        self.sequence = sequence;
        self.pending.push_back(ReadQuery {
            generation: self.generation,
            sequence,
            frame,
        });
    }
    pub(crate) fn take(&mut self) -> Option<ReadQuery> {
        if self.in_flight.is_some() {
            return None;
        }
        let query = self.pending.pop_front()?;
        self.in_flight = Some(query.clone());
        Some(query)
    }
    pub(crate) fn complete(&mut self, query: &ReadQuery) -> bool {
        if self.in_flight.as_ref() != Some(query) || query.generation != self.generation {
            return false;
        }
        self.in_flight = None;
        true
    }
}

/// Maximum UTF-8 payload for one supported terminator within the wire budget.
pub fn max_read_text_bytes(terminator: &[u8]) -> usize {
    let length = if terminator == b"\x07" { 1 } else { 2 };
    (MAX_CLIPBOARD_READ_RESPONSE_BYTES - 7 - length) / 4 * 3
}

/// One UTF-8 text response, or an empty refusal when the host exceeds the cap.
/// Base64 keeps clipboard control characters inside data, never terminal syntax.
pub fn read_response(text: &str, terminator: &[u8]) -> Vec<u8> {
    ReadReplyFrame::new(terminator, crate::c1::C1Width::SevenBit).response(text)
}

fn encode_read_response(text: &str, frame: ReadReplyFrame) -> Vec<u8> {
    let terminator = frame.terminator();
    let prefix = frame.prefix();
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let max_text = max_read_text_bytes(frame.requested_terminator());
    let bytes = if text.len() <= max_text {
        text.as_bytes()
    } else {
        &[]
    };
    let mut reply =
        Vec::with_capacity(prefix.len() + bytes.len().div_ceil(3) * 4 + terminator.len());
    reply.extend_from_slice(prefix);
    for chunk in bytes.chunks(3) {
        let bits = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        reply.push(ALPHABET[((bits >> 18) & 63) as usize]);
        reply.push(ALPHABET[((bits >> 12) & 63) as usize]);
        reply.push(if chunk.len() > 1 {
            ALPHABET[((bits >> 6) & 63) as usize]
        } else {
            b'='
        });
        reply.push(if chunk.len() > 2 {
            ALPHABET[(bits & 63) as usize]
        } else {
            b'='
        });
    }
    reply.extend_from_slice(terminator);
    reply
}

#[cfg(test)]
mod read_tests {
    use super::*;
    #[test]
    fn read_tokens_are_fifo_bounded_and_foreign_or_retired_tokens_cannot_complete() {
        let mut queries = ReadQueries::default();
        queries.retire();
        for _ in 0..(MAX_CLIPBOARD_QUERIES + 3) {
            queries.admit(ReadReplyFrame::new(b"\x07", crate::c1::C1Width::SevenBit));
        }
        let first = queries.take().unwrap();
        assert!(queries.take().is_none());
        let mut foreign = ReadQueries::default();
        foreign.retire();
        foreign.admit(ReadReplyFrame::new(b"\x07", crate::c1::C1Width::SevenBit));
        assert!(!queries.complete(&foreign.take().unwrap()));
        assert!(queries.complete(&first));
        assert!(!queries.complete(&first));
        let stale = queries.take().unwrap();
        assert_eq!(queries.retire().len(), MAX_CLIPBOARD_QUERIES - 1);
        assert!(!queries.complete(&stale));
        assert!(queries.take().is_none());
        queries.admit(ReadReplyFrame::new(b"\x1b\\", crate::c1::C1Width::SevenBit));
        assert_eq!(queries.take().unwrap().terminator(), b"\x1b\\");
    }
    #[test]
    fn utf8_response_round_trips_at_the_limit_and_oversize_refuses() {
        for text in [
            "".to_owned(),
            "a".to_owned(),
            "ab".to_owned(),
            "abc".to_owned(),
            "中文\0\x1b\n".to_owned(),
            "x".repeat(MAX_CLIPBOARD_READ_BYTES),
        ] {
            let reply = read_response(&text, b"\x07");
            assert!(reply.starts_with(b"\x1b]52;c;"));
            assert_eq!(reply.last(), Some(&7));
            let decoded = crate::kitty_graphics::decode_base64(
                &reply[7..reply.len() - 1],
                MAX_CLIPBOARD_READ_BYTES,
            )
            .unwrap();
            assert_eq!(decoded, text.as_bytes());
        }
        assert_eq!(
            read_response(&"x".repeat(MAX_CLIPBOARD_READ_BYTES + 1), b"\x1b\\"),
            b"\x1b]52;c;\x1b\\"
        );
    }
    #[test]
    fn native_read_and_write_consents_are_independent_and_defaults_do_not_expose_queries() {
        let mut terminal = crate::terminal::Terminal::new(2, 20).unwrap();
        terminal.set_remote_clipboard_write(true, |_| false);
        assert_eq!(
            terminal.feed(b"\x1b]52;c;?\x07").unwrap(),
            b"\x1b]52;c;\x1b\\"
        );
        assert!(terminal.take_remote_clipboard_query().is_none());
        terminal.set_remote_clipboard_access(true, false, |_| false);
        assert!(terminal
            .feed(b"\x1b]52;c;?\x07\x1b]52;c;c2VjcmV0\x07")
            .unwrap()
            .is_empty());
        assert!(terminal.take_remote_clipboard_write().is_none());
        let query = terminal.take_remote_clipboard_query().unwrap();
        assert!(terminal.complete_remote_clipboard_query(&query));
        terminal.feed(b"\x1b]52;c;?\x07").unwrap();
        let retired = terminal.take_remote_clipboard_query().unwrap();
        assert_eq!(
            terminal.set_remote_clipboard_access(false, false, |_| false),
            [b"\x07".as_slice()]
        );
        assert!(!terminal.complete_remote_clipboard_query(&retired));
    }
}

#[cfg(test)]
mod response_limit_tests {
    use super::*;
    #[test]
    fn the_exact_wire_limit_accounts_for_both_native_terminators() {
        for terminator in [b"\x07".as_slice(), b"\x1b\\".as_slice()] {
            let limit = (MAX_CLIPBOARD_READ_RESPONSE_BYTES - 7 - terminator.len()) / 4 * 3;
            assert!(
                read_response(&"x".repeat(limit), terminator).len()
                    <= MAX_CLIPBOARD_READ_RESPONSE_BYTES
            );
            assert_eq!(
                read_response(&"x".repeat(limit + 1), terminator),
                read_response("", terminator)
            );
        }
        assert_eq!(
            read_response("text", &vec![b'x'; MAX_CLIPBOARD_READ_RESPONSE_BYTES + 1]),
            read_response("text", b"\x1b\\")
        );
    }
}
