//! Control framing chosen by a Hosted session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum C1Width {
    #[default]
    SevenBit,
    EightBit,
}

impl C1Width {
    pub(crate) fn csi(self) -> &'static [u8] {
        match self {
            Self::SevenBit => b"\x1b[",
            Self::EightBit => b"\x9b",
        }
    }

    pub(crate) fn ss3(self) -> &'static [u8] {
        match self {
            Self::SevenBit => b"\x1bO",
            Self::EightBit => b"\x8f",
        }
    }

    /// Split a known legacy key packet into wire framing and payload.
    pub(crate) fn key_parts(self, bytes: &[u8]) -> (&'static [u8], &[u8]) {
        match bytes {
            [0x1b, b'[', body @ ..] => (self.csi(), body),
            [0x1b, b'O', body @ ..] => (self.ss3(), body),
            _ => (b"", bytes),
        }
    }

    pub(crate) fn key_bytes(self, bytes: &[u8]) -> Vec<u8> {
        if self == Self::SevenBit {
            return bytes.to_vec();
        }
        let (prefix, body) = self.key_parts(bytes);
        let mut framed = Vec::with_capacity(prefix.len() + body.len());
        framed.extend_from_slice(prefix);
        framed.extend_from_slice(body);
        framed
    }

    pub(crate) fn reply_bytes(self, mut bytes: Vec<u8>) -> Vec<u8> {
        if self == Self::EightBit {
            if let Some(frame) = ReplyFrame::from_escaped(&bytes) {
                bytes[1] = frame.introducer;
                bytes.remove(0);
                if frame.compact_st {
                    let end = bytes.len() - 2;
                    bytes[end] = 0x9c;
                    bytes.pop();
                }
            }
        }
        bytes
    }
}

/// Boundaries of an admitted legacy reply. The terminal's payload bytes are
/// already serialized and can contain arbitrary OSC content, including ESC.
pub(crate) struct ReplyFrame {
    introducer: u8,
    compact_st: bool,
}

impl ReplyFrame {
    pub(crate) fn from_escaped(bytes: &[u8]) -> Option<Self> {
        let (introducer, compact_st) = match bytes {
            [0x1b, b'[', ..] => (0x9b, false),
            [0x1b, b'P', .., 0x1b, b'\\'] => (0x90, true),
            // The dtterm window and icon label replies use fixed framing.
            [0x1b, b']', b'L' | b'l', ..] => return None,
            [0x1b, b']', .., 0x1b, b'\\'] => (0x9d, true),
            [0x1b, b']', .., 0x07] => (0x9d, false),
            _ => return None,
        };
        Some(Self {
            introducer,
            compact_st,
        })
    }

    pub(crate) fn len(&self, legacy_len: usize) -> usize {
        legacy_len - 1 - usize::from(self.compact_st)
    }

    pub(crate) fn append(&self, target: &mut Vec<u8>, bytes: &[u8]) {
        let (body, terminator) = if self.compact_st {
            (&bytes[2..bytes.len() - 2], &[0x9c][..])
        } else {
            (&bytes[2..], &[][..])
        };
        target.push(self.introducer);
        target.extend_from_slice(body);
        target.extend_from_slice(terminator);
    }
}
