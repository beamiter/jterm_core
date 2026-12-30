//! Incremental byte framing extracted from Ember. Semantic dispatch stays in the host.
//! Events are delivered one at a time, before any following input is interpreted.
use std::{borrow::Cow, ops::Range};

pub(crate) const HOSTED_UTF8_LOOKAHEAD: usize = 128;
const HOSTED_UTF8_SIMD_THRESHOLD: usize = 64;

#[cold]
fn nul_prefix(input: &[u8]) -> usize {
    let mut words = input.chunks_exact(8);
    for (index, bytes) in words.by_ref().enumerate() {
        let word = u64::from_le_bytes(bytes.try_into().unwrap());
        if word != 0 {
            return index * 8 + word.trailing_zeros() as usize / 8;
        }
    }
    let tail = words.remainder();
    input.len() - tail.len() + tail.iter().take_while(|&&byte| byte == 0).count()
}

#[inline]
fn rejected_ascii_bits(word: u64) -> u64 {
    const HIGH_BITS: u64 = 0x8080_8080_8080_8080;
    const PRINTABLE_START: u64 = 0x2020_2020_2020_2020;
    const FIRST_REJECTED: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    // Set each byte's high bit before subtraction so neighboring bytes
    // never borrow from one another. Retain the original high bits too.
    let lanes = word | HIGH_BITS;
    let below = !lanes.wrapping_sub(PRINTABLE_START);
    let above = lanes.wrapping_sub(FIRST_REJECTED);
    (word | below | above) & HIGH_BITS
}

#[inline]
pub(crate) fn printable_ascii_prefix(input: &[u8]) -> usize {
    let mut remainder = input;
    let mut base = 0;
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    {
        use std::arch::x86_64::{
            _mm_add_epi8, _mm_cmpgt_epi8, _mm_loadu_si128, _mm_movemask_epi8, _mm_set1_epi8,
        };
        #[inline]
        fn rejected_ascii_bytes(bytes: &[u8; 16]) -> u32 {
            // Adding 96 modulo 256 maps 0x20..=0x7e to the contiguous
            // signed range -128..=-34. Every other byte is greater.
            // SAFETY: The array covers the entire unaligned SSE2 load.
            unsafe {
                let input = _mm_loadu_si128(bytes.as_ptr().cast());
                let shifted = _mm_add_epi8(input, _mm_set1_epi8(96));
                _mm_movemask_epi8(_mm_cmpgt_epi8(shifted, _mm_set1_epi8(-34))) as u32
            }
        }

        while let Some((bytes, tail)) = remainder.split_first_chunk::<32>() {
            let (head, back) = bytes.split_first_chunk::<16>().unwrap();
            let rejected =
                rejected_ascii_bytes(head) | (rejected_ascii_bytes(back.try_into().unwrap()) << 16);
            if rejected != 0 {
                return base + rejected.trailing_zeros() as usize;
            }
            remainder = tail;
            base += 32;
        }
        if let Some((bytes, tail)) = remainder.split_first_chunk::<16>() {
            let rejected = rejected_ascii_bytes(bytes);
            if rejected != 0 {
                return base + rejected.trailing_zeros() as usize;
            }
            remainder = tail;
            base += 16;
        }
    }
    #[cfg(not(all(target_arch = "x86_64", target_feature = "sse2")))]
    {
        // Check common short spans before loading the rest of a long block.
        for _ in 0..2 {
            let Some((bytes, tail)) = remainder.split_first_chunk::<8>() else {
                break;
            };
            let rejected = rejected_ascii_bits(u64::from_le_bytes(*bytes));
            if rejected != 0 {
                return base + rejected.trailing_zeros() as usize / 8;
            }
            remainder = tail;
            base += 8;
        }
        while let Some((bytes, tail)) = remainder.split_first_chunk::<32>() {
            let rejected = [
                rejected_ascii_bits(u64::from_le_bytes(bytes[..8].try_into().unwrap())),
                rejected_ascii_bits(u64::from_le_bytes(bytes[8..16].try_into().unwrap())),
                rejected_ascii_bits(u64::from_le_bytes(bytes[16..24].try_into().unwrap())),
                rejected_ascii_bits(u64::from_le_bytes(bytes[24..32].try_into().unwrap())),
            ];
            if rejected[0] | rejected[1] | rejected[2] | rejected[3] != 0 {
                for (word, bits) in rejected.into_iter().enumerate() {
                    if bits != 0 {
                        return base + word * 8 + bits.trailing_zeros() as usize / 8;
                    }
                }
            }
            remainder = tail;
            base += 32;
        }
    }
    let mut words = remainder.chunks_exact(8);
    for (index, bytes) in words.by_ref().enumerate() {
        let rejected = rejected_ascii_bits(u64::from_le_bytes(bytes.try_into().unwrap()));
        if rejected != 0 {
            return base + index * 8 + rejected.trailing_zeros() as usize / 8;
        }
    }
    let tail = words.remainder();
    let accepted = tail
        .iter()
        .take_while(|&&byte| (0x20..=0x7e).contains(&byte))
        .count();
    input.len() - tail.len() + accepted
}

#[inline]
fn zero_byte_high_bits(word: u64) -> u64 {
    const LOW_BITS: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    // The add cannot carry across bytes. A zero lane is the only one
    // whose high bit is unset in both the sum and the original word.
    !((word & LOW_BITS).wrapping_add(LOW_BITS) | word | LOW_BITS)
}

/// Find the first hard-line candidate in a bounded lookahead window.
pub(crate) fn first_carriage_return(input: &[u8]) -> Option<usize> {
    let mut words = input.chunks_exact(8);
    for (index, word) in words.by_ref().enumerate() {
        let bytes = u64::from_le_bytes(word.try_into().unwrap());
        let mask = zero_byte_high_bits(bytes ^ u64::from_le_bytes([b'\r'; 8]));
        if mask != 0 {
            return Some(index * 8 + mask.trailing_zeros() as usize / 8);
        }
    }
    let tail = words.remainder();
    tail.iter()
        .position(|&b| b == b'\r')
        .map(|i| input.len() - tail.len() + i)
}

fn string_boundary_position(input: &[u8], osc: bool) -> Option<usize> {
    let is_boundary = |byte: u8| matches!(byte, 0x1b | 0x18 | 0x1a) || (osc && byte == 7);
    if input.len() < 32 {
        return input.iter().copied().position(is_boundary);
    }
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    {
        use std::arch::x86_64::{
            _mm_and_si128, _mm_cmpeq_epi8, _mm_loadu_si128, _mm_movemask_epi8, _mm_or_si128,
            _mm_set1_epi8,
        };
        let mut chunks = input.chunks_exact(16);
        for (index, bytes) in chunks.by_ref().enumerate() {
            // Each chunk covers the complete unaligned SSE2 load. Masking
            // bit zero lets one comparison recognize both ESC and SUB.
            let boundary = unsafe {
                let word = _mm_loadu_si128(bytes.as_ptr().cast());
                let esc_or_sub =
                    _mm_cmpeq_epi8(_mm_and_si128(word, _mm_set1_epi8(-2)), _mm_set1_epi8(0x1a));
                let cancel = _mm_cmpeq_epi8(word, _mm_set1_epi8(0x18));
                let mut boundary = _mm_or_si128(esc_or_sub, cancel);
                if osc {
                    boundary = _mm_or_si128(boundary, _mm_cmpeq_epi8(word, _mm_set1_epi8(7)));
                }
                _mm_movemask_epi8(boundary) as u32
            };
            if boundary != 0 {
                return Some(index * 16 + boundary.trailing_zeros() as usize);
            }
        }
        let tail = chunks.remainder();
        tail.iter()
            .copied()
            .position(is_boundary)
            .map(|index| input.len() - tail.len() + index)
    }
    #[cfg(not(all(target_arch = "x86_64", target_feature = "sse2")))]
    {
        let mut words = input.chunks_exact(8);
        for (index, bytes) in words.by_ref().enumerate() {
            let word = u64::from_le_bytes(bytes.try_into().unwrap());
            let esc_or_sub = (word & 0xfefe_fefe_fefe_fefe) ^ 0x1a1a_1a1a_1a1a_1a1a;
            let cancel = word ^ 0x1818_1818_1818_1818;
            let mut boundary = zero_byte_high_bits(esc_or_sub) | zero_byte_high_bits(cancel);
            if osc {
                boundary |= zero_byte_high_bits(word ^ 0x0707_0707_0707_0707);
            }
            if boundary != 0 {
                return Some(index * 8 + boundary.trailing_zeros() as usize / 8);
            }
        }
        let tail = words.remainder();
        tail.iter()
            .copied()
            .position(is_boundary)
            .map(|index| input.len() - tail.len() + index)
    }
}

/// Versioned scanner compatibility, not terminal semantic dispatch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ParserProfile {
    #[default]
    EmberV1,
    FrostLegacyV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingKind {
    None,
    Escape,
    Csi,
    Charset,
    String(StringKind),
    DiscardApc,
}

/// One capturable token: a reconstructed prior-feed ESC/CSI prefix followed by
/// a range in the current feed. Control-string bytes are never returned here.
#[derive(Debug, PartialEq, Eq)]
pub struct CaptureToken {
    pub prefix: Vec<u8>,
    pub input_range: Range<usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CaptureEnd {
    Abandoned,
    Complete {
        token: Option<CaptureToken>,
        escape: bool,
    },
}

/// Apply `started` before semantic dispatch and `end` afterwards. An open CSI
/// token can span several control events, but never spans `begin_feed` calls.
#[derive(Debug, PartialEq, Eq)]
pub struct CaptureStep {
    pub started: bool,
    pub end: Option<CaptureEnd>,
}

#[derive(Debug)]
struct OpenCapture {
    prefix: Vec<u8>,
    start: usize,
    private: bool,
    escape: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct ParserLimits {
    /// Carry policy bound for unfinished strings/ESC. CSI has an independent
    /// 256-byte parameter cap in EmberV1, 128 in FrostLegacyV1, and eight-byte
    /// intermediate caps. Completed OSC/DCS are intentionally not limited here.
    /// Frost preserves abandonment at the next feed, not a strict memory cap.
    pub pending_bytes: usize,
    /// Includes the Kitty `G` discriminator, unlike its control-field limit.
    pub kitty_recovery_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StringKind {
    Osc,
    Dcs,
    Sos,
    Pm,
    Apc,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectReason {
    Cancelled,
    TooLarge,
}
#[derive(PartialEq, Eq)]
pub enum Event<'a> {
    /// Parser token boundary with no terminal semantic action.
    Boundary,
    Print(char),
    Ascii(&'a [u8]),
    Control(u8),
    Escape {
        intermediates: Vec<u8>,
        final_byte: u8,
    },
    /// ESC ( / ESC ) historically consume exactly one following designator.
    Charset {
        bank: u8,
        designator: u8,
    },
    Csi {
        raw_params: Vec<u8>,
        /// Numeric fields decoded according to the selected parser profile.
        params: Vec<u16>,
        /// Whether the immediately preceding separator was a colon.
        colon_flags: Vec<bool>,
        private_prefix: Option<u8>,
        intermediates: Vec<u8>,
        final_byte: u8,
    },
    String {
        kind: StringKind,
        payload: Cow<'a, [u8]>,
        bel_terminated: bool,
    },
    RejectApc {
        recovery: Vec<u8>,
        reason: RejectReason,
    },
}
// Keep the original event diagnostic format stable; raw syntax has its own
// accessor/field tests and does not alter existing recorded Ember traces.
impl std::fmt::Debug for Event<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Boundary => f.write_str("Boundary"),
            Self::Print(ch) => f.debug_tuple("Print").field(ch).finish(),
            Self::Ascii(bytes) => f.debug_tuple("Ascii").field(bytes).finish(),
            Self::Control(byte) => f.debug_tuple("Control").field(byte).finish(),
            Self::Escape {
                intermediates,
                final_byte,
            } => f
                .debug_struct("Escape")
                .field("intermediates", intermediates)
                .field("final_byte", final_byte)
                .finish(),
            Self::Charset { bank, designator } => f
                .debug_struct("Charset")
                .field("bank", bank)
                .field("designator", designator)
                .finish(),
            Self::Csi {
                params,
                colon_flags,
                private_prefix,
                intermediates,
                final_byte,
                ..
            } => f
                .debug_struct("Csi")
                .field("params", params)
                .field("colon_flags", colon_flags)
                .field("private_prefix", private_prefix)
                .field("intermediates", intermediates)
                .field("final_byte", final_byte)
                .finish(),
            Self::String {
                kind,
                payload,
                bel_terminated,
            } => f
                .debug_struct("String")
                .field("kind", kind)
                .field("payload", payload)
                .field("bel_terminated", bel_terminated)
                .finish(),
            Self::RejectApc { recovery, reason } => f
                .debug_struct("RejectApc")
                .field("recovery", recovery)
                .field("reason", reason)
                .finish(),
        }
    }
}
#[derive(Debug)]
pub struct Step<'a> {
    pub consumed: usize,
    pub event: Option<Event<'a>>,
    pub capture: Option<CaptureStep>,
    /// The bounded scanner abandoned an APC. Hosts must silently discard
    /// in-flight graphics assembly, without reflecting rejected input or
    /// removing already-completed images. False for ordinary boundaries.
    pub abandoned_apc: bool,
}

#[derive(Debug)]
enum State {
    Ground,
    RawC1(u8),
    DiscardString {
        kind: StringKind,
        previous_escape: bool,
    },
    DiscardEscape,
    DiscardCsi,
    Escape(Vec<u8>),
    Charset(u8),
    Csi {
        params: Vec<u8>,
        intermediates: Vec<u8>,
    },
    String {
        kind: StringKind,
        data: Vec<u8>,
        // Bounded mode keeps the possible first byte of ST outside
        // the payload, avoiding growth just to append and pop ESC.
        pending_st: bool,
    },
    DiscardApc {
        previous_escape: bool,
    },
}

/// A whole printable token at a native feed boundary.
pub(crate) enum NativePrint<'a> {
    Ascii(&'a [u8]),
    Scalar(char),
}

/// A complete plain CSI edit, including the length of its ESC [ introducer.
pub(crate) struct HostedEdit {
    pub consumed: usize,
    pub command: u8,
    pub params: [u16; 2],
}

#[derive(Debug)]
struct CsiBuffers {
    raw: Vec<u8>,
    intermediates: Vec<u8>,
    numbers: Vec<u16>,
    colon_flags: Vec<bool>,
}

impl CsiBuffers {
    fn decode(&mut self, bytes: &[u8], profile: ParserProfile) -> (Vec<u16>, Vec<bool>) {
        let mut numbers = std::mem::take(&mut self.numbers);
        let mut colon_flags = std::mem::take(&mut self.colon_flags);
        if bytes.len() > 5 || !decode_short_csi_fields(bytes, &mut numbers, &mut colon_flags) {
            decode_csi_fields(bytes, profile, &mut numbers, &mut colon_flags);
        }
        (numbers, colon_flags)
    }
}

/// At most one scalar can straddle a feed boundary. Keep its incomplete
/// prefix inline and validate the scalar just once, when it is complete.
#[derive(Debug, Default)]
struct Utf8Carry {
    bytes: [u8; 4],
    len: u8,
    expected: u8,
}

impl Utf8Carry {
    fn start(lead: u8, expected: u8) -> Self {
        Self {
            bytes: [lead, 0, 0, 0],
            len: 1,
            expected,
        }
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    // After an admitted lead, only the first continuation can make a
    // prefix invalid (overlong, surrogate or > U+10FFFF).
    fn invalid_pair(&self, byte: u8) -> bool {
        self.len == 1
            && matches!(
                (self.bytes[0], byte),
                (0xe0, 0x80..=0x9f)
                    | (0xed, 0xa0..=0xbf)
                    | (0xf0, 0x80..=0x8f)
                    | (0xf4, 0x90..=0xbf)
            )
    }

    fn push_continuation(&mut self, byte: u8) -> Option<char> {
        debug_assert!(self.len < self.expected && (0x80..=0xbf).contains(&byte));
        self.bytes[self.len as usize] = byte;
        self.len += 1;
        if self.len != self.expected {
            return None;
        }
        let scalar = complete_utf8_scalar(&self.bytes[..self.len as usize]).unwrap_or('\u{fffd}');
        *self = Self::default();
        Some(scalar)
    }
}

// Apply the same extensions to complete, carried and byte-at-a-time
// strings. A protocol prefix must fit the ordinary limit before it can
// increase the cap. Native media owners may also enable the File cap.
#[derive(Debug, Default)]
struct StringExtensions {
    kitty: bool,
    clipboard: bool,
    sixel: bool,
    inline_media: bool,
}

impl StringExtensions {
    // A packet-specific cap can be smaller than the ordinary cap. Before
    // copying a long continuation, join a split header on the stack so we
    // know which cap applies. Short reads can defer this until enough bytes
    // arrive to reach the end of a header or the ordinary limit.
    fn carried_limit(&self, ordinary: usize, kind: StringKind, data: &[u8], tail: &[u8]) -> usize {
        const OSC_HEADER: usize = crate::terminal::inline_media::PREFIX.len();
        const _: () =
            assert!(b"52;".len() <= OSC_HEADER && OSC_HEADER <= crate::sixel::MAX_HEADER_BYTES);
        let header_len = match kind {
            StringKind::Osc if self.clipboard || self.inline_media => OSC_HEADER,
            StringKind::Dcs if self.sixel => crate::sixel::MAX_HEADER_BYTES,
            _ => 0,
        }
        .min(ordinary);
        if data.len() < header_len && tail.len() >= header_len - data.len() {
            let mut header = [0; crate::sixel::MAX_HEADER_BYTES];
            header[..data.len()].copy_from_slice(data);
            header[data.len()..header_len].copy_from_slice(&tail[..header_len - data.len()]);
            self.limit(ordinary, kind, &header[..header_len])
        } else {
            self.limit(ordinary, kind, data)
        }
    }

    #[inline]
    fn limit(&self, ordinary: usize, kind: StringKind, prefix: &[u8]) -> usize {
        let prefix = &prefix[..prefix.len().min(ordinary)];
        match kind {
            StringKind::Apc if self.kitty => 64 * 1024,
            StringKind::Osc if self.clipboard && prefix.starts_with(b"52;") => {
                crate::clipboard::MAX_CLIPBOARD_BYTES * 4 / 3 + 32
            }
            StringKind::Osc
                if self.inline_media
                    && prefix.starts_with(crate::terminal::inline_media::PREFIX) =>
            {
                crate::terminal::inline_media::PACKET_LIMIT
            }
            StringKind::Dcs if self.sixel && crate::sixel::is_sixel(prefix) => {
                crate::sixel::MAX_PAYLOAD_BYTES
            }
            _ => ordinary,
        }
    }
}

#[derive(Debug)]
pub struct Parser {
    limits: ParserLimits,
    state: State,
    utf8: Utf8Carry,
    replacement_pending: bool,
    profile: ParserProfile,
    feed_start: bool,
    feed_offset: usize,
    string_carried: bool,
    capture: Option<OpenCapture>,
    ascii_batching: bool,
    // The hosted terminal admits a REP source after displaying a graphic.
    // The scanner can retire it when a control does not emit an event.
    repeat_source: bool,
    hosted_c1: bool,
    bounded: bool,
    reject_csi_overflow: bool,
    extensions: StringExtensions,
    rejected: u64,
    csi_buffers: Option<CsiBuffers>,
}

/// Allocating diagnostic view for compatibility tests, never a second parser owner.
#[derive(Debug, Default)]
pub struct ParserSnapshot {
    pub pending_escape: Vec<u8>,
    pub pending_apc: Vec<u8>,
    pub pending_osc: Vec<u8>,
    pub pending_string: Vec<u8>,
    pub pending_apc_scan_from: usize,
    pub pending_osc_scan_from: usize,
    pub pending_string_scan_from: usize,
    pub discarding_oversized_apc: bool,
    pub discarding_apc_prev_escape: bool,
    pub utf8_buf: [u8; 4],
    pub utf8_len: u8,
    pub utf8_expected: u8,
}

impl Parser {
    pub fn new(limits: ParserLimits) -> Self {
        Self::with_profile(limits, ParserProfile::EmberV1)
    }
    pub fn with_profile(limits: ParserLimits, profile: ParserProfile) -> Self {
        Self {
            limits,
            state: State::Ground,
            utf8: Utf8Carry::default(),
            replacement_pending: false,
            profile,
            feed_start: false,
            feed_offset: 0,
            string_carried: false,
            capture: None,
            ascii_batching: true,
            repeat_source: false,
            hosted_c1: false,
            bounded: false,
            reject_csi_overflow: false,
            extensions: StringExtensions::default(),
            rejected: 0,
            csi_buffers: None,
        }
    }
    pub(crate) fn set_repeat_source(&mut self, available: bool) {
        self.repeat_source = available;
    }

    pub(crate) fn has_repeat_source(&self) -> bool {
        self.repeat_source
    }

    pub(crate) fn clear_repeat_source_at_ground(&mut self) {
        // Embedded C0 controls can execute before the CSI itself completes.
        self.repeat_source &= !matches!(self.state, State::Ground);
    }

    /// A native or hosted terminal can return parser-owned buffers after
    /// dispatch. Public scanner consumers may keep their events normally.
    #[inline]
    pub(crate) fn recycle_csi(&mut self, event: Event<'_>) {
        if let Event::Csi {
            mut raw_params,
            mut params,
            mut colon_flags,
            mut intermediates,
            ..
        } = event
        {
            raw_params.clear();
            params.clear();
            colon_flags.clear();
            intermediates.clear();
            self.csi_buffers = Some(CsiBuffers {
                raw: raw_params,
                intermediates,
                numbers: params,
                colon_flags,
            });
        }
    }

    pub(crate) fn set_hosted_c1(&mut self, enabled: bool) {
        self.hosted_c1 = enabled;
    }

    // Frost keeps decoded C1 scalars as text, even with raw C1 enabled.
    fn decodes_hosted_c1(&self, ch: char) -> bool {
        self.hosted_c1 && !self.frost() && ch <= '\u{9e}' && admitted_hosted_c1(ch as u8)
    }

    #[inline(never)]
    fn hosted_c1(&mut self, byte: u8) -> Option<Event<'static>> {
        let kind = match byte {
            0x90 => StringKind::Dcs,
            0x98 => StringKind::Sos,
            0x9d => StringKind::Osc,
            0x9e => StringKind::Pm,
            0x84 | 0x85 | 0x88 | 0x8d | 0x8e | 0x8f => {
                return Some(Event::Escape {
                    intermediates: Vec::new(),
                    final_byte: byte - 0x40,
                });
            }
            0x9b => {
                self.state = self.start_csi();
                return None;
            }
            0x9c => return Some(Event::Boundary),
            _ => unreachable!("supported C1"),
        };
        self.state = State::String {
            kind,
            data: Vec::new(),
            pending_st: false,
        };
        self.string_carried = false;
        None
    }

    fn start_csi(&mut self) -> State {
        State::Csi {
            params: self
                .csi_buffers
                .as_mut()
                .map_or_else(Vec::new, |buffers| std::mem::take(&mut buffers.raw)),
            intermediates: self.csi_buffers.as_mut().map_or_else(Vec::new, |buffers| {
                std::mem::take(&mut buffers.intermediates)
            }),
        }
    }

    /// Opt-in hard bounds, independent of legacy feed-partition behavior.
    /// `pending_bytes` bounds string payload (1..=16 MiB). ESC intermediates
    /// have a separate cap of min(pending_bytes, 8). Rejections emit Boundary,
    /// not Kitty recovery replies. Discard ignores embedded ESC controls until
    /// ST, OSC BEL, CAN or SUB.
    /// A pending ST prefix may retain one additional ESC byte. CSI retains its
    /// existing fixed caps. No event queue is allocated by this parser.
    pub fn with_bounded_profile(
        limits: ParserLimits,
        profile: ParserProfile,
    ) -> Result<Self, &'static str> {
        const MAX: usize = 16 * 1024 * 1024;
        if limits.pending_bytes == 0
            || limits.pending_bytes > MAX
            || limits.kitty_recovery_bytes > MAX
        {
            return Err("bounded parser limits must be within 1..=16 MiB (recovery may be zero)");
        }
        let mut parser = Self::with_profile(limits, profile);
        parser.bounded = true;
        Ok(parser)
    }

    /// Compatibility scanner users can inspect a truncated CSI. A live VT
    /// must never execute its retained prefix as a different command.
    pub(crate) fn for_terminal(mut self) -> Self {
        self.reject_csi_overflow = self.bounded;
        self
    }

    pub(crate) fn enable_inline_graphics_packets(&mut self) {
        self.extensions.kitty = true;
    }

    /// Raise the bounded OSC payload limit only for inline File packets.
    /// Native frontends should install an [InlineMediaStore](crate::terminal::InlineMediaStore)
    /// to validate and account decoded bytes before displaying these packets.
    pub fn enable_inline_media_packets(&mut self) {
        self.extensions.inline_media = true;
    }

    pub(crate) fn enable_sixel_packets(&mut self) {
        self.extensions.sixel = true;
    }

    pub(crate) fn sixel_enabled(&self) -> bool {
        self.extensions.sixel
    }

    pub(crate) fn enable_clipboard_packets(&mut self) {
        self.extensions.clipboard = true;
    }

    /// Retire an unfinished possible OSC52 across an authorization boundary without exposing its tail.
    pub(crate) fn retire_pending_clipboard_osc(&mut self) {
        if let State::String {
            kind: StringKind::Osc,
            data,
            pending_st,
        } = &self.state
        {
            if !data.starts_with(b"52;") && (*pending_st || !b"52;".starts_with(data)) {
                return;
            }
            let previous_escape = *pending_st || data.last() == Some(&0x1b);
            self.state = State::DiscardString {
                kind: StringKind::Osc,
                previous_escape,
            };
            self.capture = None;
            self.string_carried = false;
        }
    }

    /// Lifetime count of resource rejections. Reset clears parser state, not this counter.
    pub fn rejected_count(&self) -> u64 {
        self.rejected
    }
    fn frost(&self) -> bool {
        self.profile == ParserProfile::FrostLegacyV1
    }
    /// Call once for each host feed, including empty feeds, then drain `next`
    /// through its first `event == None`. Never call between events in one feed.
    pub fn begin_feed(&mut self) {
        self.feed_start = true;
        self.feed_offset = 0;
        self.string_carried = matches!(self.state, State::String { .. });
        self.capture = None;
    }
    /// Host-controlled fast path. Frost disables batching for insert mode and
    /// non-ASCII charset dispatch, preserving its per-glyph capture boundaries.
    pub fn set_ascii_batching(&mut self, enabled: bool) {
        self.ascii_batching = enabled;
    }

    #[inline]
    fn native_print_ready(&self, offset: usize, profile: ParserProfile) -> bool {
        self.bounded
            && self.profile == profile
            && matches!(self.state, State::Ground)
            && self.utf8.is_empty()
            && !self.replacement_pending
            && self.capture.is_none()
            && (!self.frost() || self.feed_offset == offset)
    }

    /// Consume only complete three-byte Han ideographs at Ground. The
    /// caller checks the available columns, host width and incoming anchor.
    /// A printable ASCII byte in the same feed also proves a break after
    /// a plain Han scalar. Otherwise keep the last head for a possible
    /// extension, including when a UTF-8 sequence crosses a feed cut.
    pub(crate) fn take_native_han_prefix(
        &mut self,
        input: &[u8],
        offset: usize,
        profile: ParserProfile,
        chars: &mut [char],
        accept: impl FnOnce(&[char]) -> bool,
    ) -> usize {
        if !self.native_print_ready(offset, profile) {
            return 0;
        }
        let mut count = 0usize;
        for (next, triple) in chars.iter_mut().zip(input.chunks_exact(3)) {
            let Some((ch, 2)) = crate::graphemes::palette_graphic(triple) else {
                break;
            };
            *next = ch;
            count += 1;
        }
        // The caller reserves one slot for lookahead. At capacity the
        // last ideograph may reach the right margin and must stay scalar.
        // The ASCII byte itself stays with the normal scanner and capture.
        let heads = if count < chars.len() && matches!(input.get(3 * count), Some(b' '..=b'~')) {
            count
        } else {
            count.saturating_sub(1)
        };
        if heads < 2 || !accept(&chars[..heads]) {
            return 0;
        }
        let bytes = 3 * heads;
        self.feed_start = false;
        self.feed_offset += bytes;
        bytes
    }

    /// Consume exactly the token the ordinary scanner would emit. The host
    /// can replace the parser between any two native graphic effects.
    #[inline]
    pub(crate) fn take_native_print<'a>(
        &mut self,
        input: &'a [u8],
        offset: usize,
        profile: ParserProfile,
    ) -> Option<NativePrint<'a>> {
        if !self.native_print_ready(offset, profile) {
            return None;
        }
        let (len, token) = match *input.first()? {
            32..=126 if self.ascii_batching => {
                let len = 1 + printable_ascii_prefix(&input[1..]);
                (len, NativePrint::Ascii(&input[..len]))
            }
            lead @ 0xc2..=0xf4 => {
                let len = 2 + usize::from(lead >= 0xe0) + usize::from(lead >= 0xf0);
                let ch = complete_utf8_scalar(input.get(..len)?)?;
                if self.decodes_hosted_c1(ch) {
                    return None;
                }
                (len, NativePrint::Scalar(ch))
            }
            _ => return None,
        };
        self.feed_start = false;
        self.feed_offset += len;
        Some(token)
    }

    /// Frost's native CSI dispatcher can borrow a complete short SGR.
    /// No carry, private marker, subparameters or interrupted control can
    /// take this path. Advancing here must also advance capture coordinates.
    #[inline]
    pub(crate) fn take_frost_sgr<'a>(
        &mut self,
        input: &'a [u8],
        offset: usize,
        params: &mut [u16; 12],
    ) -> Option<(&'a [u8], usize)> {
        let body = input.strip_prefix(b"\x1b[")?;
        if !matches!(body.first(), Some(b'm' | b'0'..=b'9'))
            || !self.bounded
            || !self.frost()
            || !matches!(self.state, State::Ground)
            || !self.utf8.is_empty()
            || self.replacement_pending
            || self.capture.is_some()
            || self.feed_offset != offset
        {
            return None;
        }
        let (end, count) = parse_short_sgr(body, params)?;
        self.feed_start = false;
        self.feed_offset += end + 3;
        Some((&body[..end], count))
    }

    /// Take ordinary Hosted output without materializing parser events.
    /// Return the printable length and the length of an adjacent LF or CRLF.
    #[inline]
    pub(crate) fn take_hosted_text(&mut self, input: &[u8]) -> (usize, usize) {
        if !matches!(input.first(), Some(32..=126 | b'\r' | b'\n'))
            || self.frost()
            || !self.ascii_batching
            || !matches!(self.state, State::Ground)
            || !self.utf8.is_empty()
            || self.replacement_pending
        {
            return (0, 0);
        }
        let text = printable_ascii_prefix(input);
        let line_end = match &input[text..] {
            [b'\r', b'\n', ..] => 2,
            [b'\n', ..] => 1,
            _ => 0,
        };
        if text + line_end != 0 {
            self.consume_hosted_ground_text(text + line_end);
        }
        (text, line_end)
    }

    /// Include a standalone ASCII graphic after an admitted short SGR.
    /// An upcoming escape proves that no additional text or LF can join it.
    #[inline]
    pub(crate) fn take_hosted_sgr_cell(&mut self, tail: &[u8]) -> bool {
        if !matches!(tail, [b' '..=b'~', 0x1b, ..]) || !self.ascii_batching {
            return false;
        }
        self.consume_hosted_ground_text(1);
        true
    }

    /// Inspect a complete reset after admitted ground text without
    /// committing the byte offset before the grid accepts the write.
    #[inline]
    pub(crate) fn hosted_sgr_reset_len(&self, tail: &[u8]) -> Option<usize> {
        if !self.bounded || !self.admits_hosted_utf8() {
            return None;
        }
        match tail {
            [0x1b, b'[', b'm', ..] => Some(3),
            [0x1b, b'[', b'0', b'm', ..] => Some(4),
            _ => None,
        }
    }

    /// Take a fitting printable ASCII span and its complete visual reset.
    /// The terminal has already admitted the preceding short SGR.
    #[inline]
    pub(crate) fn take_hosted_ascii_reset_span(
        &mut self,
        tail: &[u8],
        max: usize,
    ) -> Option<(usize, usize)> {
        if max < 2 || !self.bounded || !self.admits_hosted_utf8() {
            return None;
        }
        let len = printable_ascii_prefix(&tail[..tail.len().min(max)]);
        if len < 2 {
            return None;
        }
        let total = len + self.hosted_sgr_reset_len(&tail[len..])?;
        self.consume_hosted_ground_text(total);
        Some((len, total))
    }

    #[inline]
    pub(crate) fn consume_hosted_ground_text(&mut self, len: usize) {
        self.feed_start = false;
        self.feed_offset += len;
    }

    fn utf8_ground_end<const C1: bool>(bytes: &[u8]) -> usize {
        const LOW_BITS: u64 = u64::from_ne_bytes([1; 8]);
        const HIGH_BITS: u64 = u64::from_ne_bytes([0x80; 8]);
        const C0_MASK: u64 = u64::from_ne_bytes([0xe0; 8]);
        const DEL: u64 = u64::from_ne_bytes([0x7f; 8]);

        let mut words = bytes.chunks_exact(8);
        for (index, word) in words.by_ref().enumerate() {
            let word = u64::from_le_bytes(word.try_into().unwrap());
            let c0 = word & C0_MASK;
            let del = word ^ DEL;
            let controls = ((c0.wrapping_sub(LOW_BITS) & !c0)
                | (del.wrapping_sub(LOW_BITS) & !del))
                & HIGH_BITS;
            if C1 {
                let mut c2 = zero_byte_high_bits(word ^ 0xc2c2_c2c2_c2c2_c2c2);
                while c2 != 0 {
                    let offset = usize::try_from(c2.trailing_zeros() / 8).unwrap();
                    let position = index * 8 + offset;
                    if bytes
                        .get(position + 1)
                        .is_some_and(|&byte| admitted_hosted_c1(byte))
                    {
                        if controls == 0 || c2.trailing_zeros() < controls.trailing_zeros() {
                            return position;
                        }
                        break;
                    }
                    c2 &= c2 - 1;
                }
            }
            if controls != 0 {
                // Byte subtraction can carry toward a later byte, so the
                // first marked byte always identifies an actual control.
                return index * 8 + controls.trailing_zeros() as usize / 8;
            }
        }
        let tail = words.remainder();
        let offset = bytes.len() - tail.len();
        offset
            + tail
                .iter()
                .enumerate()
                .position(|(index, &byte)| {
                    byte < b' '
                        || byte == 0x7f
                        || (C1
                            && byte == 0xc2
                            && tail
                                .get(index + 1)
                                .is_some_and(|&next| admitted_hosted_c1(next)))
                })
                .unwrap_or(tail.len())
    }

    #[inline]
    pub(crate) fn admits_hosted_utf8(&self) -> bool {
        !self.frost()
            && self.ascii_batching
            && matches!(self.state, State::Ground)
            && self.utf8.is_empty()
            && !self.replacement_pending
    }

    pub(crate) fn admits_hosted_utf8_replay(&self) -> bool {
        !self.hosted_c1 && self.admits_hosted_utf8()
    }

    /// Valid printable UTF-8 at Ground, with incomplete and malformed bytes
    /// left to the ordinary scanner. The caller has seen a UTF-8 lead byte.
    pub(crate) fn hosted_utf8_text<'a>(&self, input: &'a [u8]) -> Option<&'a str> {
        if !self.admits_hosted_utf8() {
            return None;
        }
        // Bound the lookahead even when malformed input repeatedly leaves
        // short valid prefixes before the next control byte.
        let lookahead = if input.starts_with(&[0xf0, 0x9f]) {
            HOSTED_UTF8_LOOKAHEAD * 2
        } else {
            HOSTED_UTF8_LOOKAHEAD
        };
        let probe = &input[..input.len().min(lookahead)];
        let end = if self.hosted_c1 {
            Self::utf8_ground_end::<true>(probe)
        } else {
            Self::utf8_ground_end::<false>(probe)
        };
        let printable = &probe[..end];
        // Longer spans amortize SIMD setup. Retain the standard decoder for
        // the short fragments common around controls and PTY read boundaries.
        let text = if printable.len() >= HOSTED_UTF8_SIMD_THRESHOLD {
            validated_long_utf8_prefix(printable)
        } else {
            match std::str::from_utf8(printable) {
                Ok(text) => text,
                Err(error) => {
                    // SAFETY: Utf8Error certifies the prefix before valid_up_to().
                    unsafe { std::str::from_utf8_unchecked(&printable[..error.valid_up_to()]) }
                }
            }
        };
        if text.len() == lookahead
            && text.as_bytes().last().is_some_and(u8::is_ascii)
            && matches!(input.get(lookahead), Some(b' '..=b'~'))
        {
            // Leave a truncated ASCII run whole for the existing dispatcher.
            let last_utf8_byte = text.as_bytes().iter().rposition(|&byte| !byte.is_ascii())?;
            return Some(&text[..=last_utf8_byte]);
        }
        (!text.is_empty()).then_some(text)
    }

    /// Consume a complete visual reset, leaving all other SGRs to the short parser.
    #[inline]
    pub(crate) fn take_hosted_sgr_reset(&mut self, body: &[u8]) -> Option<usize> {
        let consumed = match body {
            [b'm', ..] => 3,
            [b'0', b'm', ..] => 4,
            _ => return None,
        };
        if !self.bounded
            || self.frost()
            || !matches!(self.state, State::Ground)
            || !self.utf8.is_empty()
            || self.replacement_pending
        {
            return None;
        }
        self.consume_hosted_ground_text(consumed);
        Some(consumed)
    }

    /// Take a contiguous Hosted SGR containing only explicit decimal fields.
    /// The caller identifies the CSI introducer before passing its body.
    #[inline]
    pub(crate) fn take_hosted_sgr<'a>(
        &mut self,
        body: &'a [u8],
        params: &mut [u16],
    ) -> Option<(&'a [u8], usize)> {
        if !matches!(body.first(), Some(b'm' | b'0'..=b'9'))
            || !self.bounded
            || self.frost()
            || !matches!(self.state, State::Ground)
            || !self.utf8.is_empty()
            || self.replacement_pending
        {
            return None;
        }
        if let Some(bytes) = body.first_chunk::<8>() {
            // Reject an early non-SGR terminator without decoding the fields.
            // Set the high bit in each lane to prevent cross-byte borrows.
            const HIGH_BITS: u64 = 0x8080_8080_8080_8080;
            const LOWER: u64 = 0x3030_3030_3030_3030;
            const UPPER: u64 = 0x3c3c_3c3c_3c3c_3c3c;
            let word = u64::from_le_bytes(*bytes);
            let lanes = word | HIGH_BITS;
            let below = !lanes.wrapping_sub(LOWER);
            let above = lanes.wrapping_sub(UPPER);
            let rejected = (word | below | above) & HIGH_BITS;
            if rejected != 0 {
                let end = rejected.trailing_zeros() as usize / 8;
                if bytes[end] != b'm' {
                    return None;
                }
                // The first terminator gives the complete field width. Only
                // decimal digits qualify, since the scan also admits ':' and ';'.
                if let [a @ b'0'..=b'9', b @ b'0'..=b'9'] = &bytes[..end] {
                    *params.first_mut()? = 10 * u16::from(a - b'0') + u16::from(b - b'0');
                    self.consume_hosted_ground_text(end + 3);
                    return Some((&body[..end], 1));
                }
            }
        }
        let (end, count) = parse_short_sgr(body, params)?;
        self.feed_start = false;
        self.feed_offset += end + 3;
        Some((&body[..end], count))
    }

    /// Recognize plain cursor motions, EL and a single SGR field. Both coordinates fit
    /// the supported viewport in three digits. Leave longer fields, private
    /// syntax, C0 interruptions and incomplete input to the normal scanner.
    #[inline]
    pub(crate) fn hosted_edit(&self, body: &[u8]) -> Option<HostedEdit> {
        if !self.bounded || !self.admits_hosted_utf8() {
            return None;
        }
        let mut params = [1; 2];
        let mut rest = body;
        for (index, param) in params.iter_mut().enumerate() {
            let mut value = 0;
            for _ in 0..3 {
                let [digit @ b'0'..=b'9', tail @ ..] = rest else {
                    break;
                };
                value = value * 10 + u16::from(digit - b'0');
                rest = tail;
            }
            *param = value;
            match *rest.first()? {
                b';' if index == 0 => rest = &rest[1..],
                final_byte @ (b'A'..=b'H' | b'd' | b'f' | b'K' | b'm')
                    if index == 0 || matches!(final_byte, b'H' | b'f') =>
                {
                    let consumed = body.len() - rest.len() + 3;
                    return Some(HostedEdit {
                        consumed,
                        command: final_byte,
                        params,
                    });
                }
                _ => return None,
            }
        }
        None
    }

    /// The host has identified `ESC ] 8 ;`. Take its bounded fields only
    /// when the entire string can complete without scanner carry or recovery.
    #[inline(never)]
    pub(crate) fn take_hosted_osc8<'a>(&mut self, fields: &'a [u8]) -> Option<(&'a [u8], usize)> {
        if !self.bounded || !self.admits_hosted_utf8() {
            return None;
        }
        // The ordinary scanner counts the two bytes `8;` in the OSC payload.
        let scan_len = fields
            .len()
            .min(self.limits.pending_bytes.saturating_sub(1));
        let end = string_boundary_position(&fields[..scan_len], true)?;
        let terminator = match &fields[end..] {
            [7, ..] => 1,
            [0x1b, b'\\', ..] => 2,
            _ => return None,
        };
        let consumed = 4 + end + terminator;
        self.consume_hosted_ground_text(consumed);
        Some((&fields[..end], consumed))
    }

    pub fn pending_kind(&self) -> PendingKind {
        match self.state {
            State::Ground | State::RawC1(_) => PendingKind::None,
            State::Escape(_) => PendingKind::Escape,
            State::Charset(_) => PendingKind::Charset,
            State::Csi { .. } | State::DiscardCsi => PendingKind::Csi,
            State::String { kind, .. } => PendingKind::String(kind),
            State::DiscardApc { .. } => PendingKind::DiscardApc,
            State::DiscardString { kind, .. } => PendingKind::String(kind),
            State::DiscardEscape => PendingKind::Escape,
        }
    }
    fn open_capture(
        profile: ParserProfile,
        capture: &mut Option<OpenCapture>,
        feed_offset: usize,
        state: &State,
        input: &[u8],
        at: usize,
    ) -> bool {
        if profile != ParserProfile::FrostLegacyV1 || capture.is_some() {
            return false;
        }
        let mut prefix = Vec::new();
        let mut private = false;
        // Carried strings complete through Frost's resume path, which has no
        // direct-ESC per-token takeover hook. The outer feed hook remains in
        // the host; APC semantic dispatch independently retains its own hook.
        let escape = matches!(
            state,
            State::Escape(_) | State::Charset(_) | State::Csi { .. }
        );
        match state {
            State::Escape(bytes) => {
                let rest = &input[at..];
                if !(rest.is_empty() || bytes.is_empty() && rest == b"[") {
                    prefix.push(0x1b);
                    prefix.extend(bytes);
                }
            }
            State::Csi {
                params,
                intermediates,
            } => {
                // A lone parameter or intermediate byte cannot complete
                // this capture before the current feed ends.
                if !matches!(&input[at..], [] | [0x20..=0x3f]) {
                    prefix = Vec::with_capacity(2 + params.len() + intermediates.len());
                    prefix.extend(b"\x1b[");
                    prefix.extend(params);
                    prefix.extend(intermediates);
                }
            }
            State::Charset(bank) => prefix.extend([0x1b, *bank]),
            State::String { .. }
            | State::DiscardApc { .. }
            | State::DiscardString { .. }
            | State::DiscardEscape
            | State::DiscardCsi => private = true,
            State::Ground | State::RawC1(_) => {}
        }
        *capture = Some(OpenCapture {
            prefix,
            start: feed_offset + at,
            private,
            escape,
        });
        true
    }
    fn capture_step(&mut self, at: usize, started: bool, end: Option<bool>) -> Option<CaptureStep> {
        if !self.frost() {
            return None;
        }
        let end = end.and_then(|complete| {
            self.capture.take().map(|capture| {
                if !complete {
                    return CaptureEnd::Abandoned;
                }
                CaptureEnd::Complete {
                    token: (!capture.private).then_some(CaptureToken {
                        prefix: capture.prefix,
                        input_range: capture.start..self.feed_offset + at,
                    }),
                    escape: capture.escape,
                }
            })
        });
        (started || end.is_some()).then_some(CaptureStep { started, end })
    }
    pub fn snapshot(&self) -> ParserSnapshot {
        let mut result = ParserSnapshot {
            utf8_buf: self.utf8.bytes,
            utf8_len: self.utf8.len,
            utf8_expected: self.utf8.expected,
            ..ParserSnapshot::default()
        };
        match &self.state {
            State::Ground | State::RawC1(_) => {}
            State::Escape(intermediates) => {
                result.pending_escape.push(0x1b);
                result.pending_escape.extend(intermediates);
            }
            State::Charset(bank) => result.pending_escape.extend([0x1b, *bank]),
            State::Csi {
                params,
                intermediates,
            } => {
                result.pending_escape.extend(b"\x1b[");
                result.pending_escape.extend(params);
                result.pending_escape.extend(intermediates);
            }
            State::String {
                kind,
                data,
                pending_st,
            } => {
                let (target, intro) = match kind {
                    StringKind::Osc => (&mut result.pending_osc, b']'),
                    StringKind::Apc => (&mut result.pending_apc, b'_'),
                    StringKind::Dcs => (&mut result.pending_string, b'P'),
                    StringKind::Sos => (&mut result.pending_string, b'X'),
                    StringKind::Pm => (&mut result.pending_string, b'^'),
                };
                target.extend([0x1b, intro]);
                target.extend(data);
                if *pending_st {
                    target.push(0x1b);
                }
            }
            State::DiscardString { .. } | State::DiscardEscape | State::DiscardCsi => {}
            State::DiscardApc { previous_escape } => {
                result.discarding_oversized_apc = true;
                result.discarding_apc_prev_escape = *previous_escape;
            }
        }
        result.pending_apc_scan_from = result.pending_apc.len().saturating_sub(1);
        result.pending_osc_scan_from = result.pending_osc.len().saturating_sub(1);
        result.pending_string_scan_from = result.pending_string.len().saturating_sub(1);
        result
    }

    pub fn reset(&mut self) {
        self.state = State::Ground;
        self.repeat_source = false;
        self.utf8 = Utf8Carry::default();
        self.replacement_pending = false;
        self.capture = None;
        self.string_carried = false;
    }
    /// Matches Ember's watcher predicate, deliberately excluding UTF-8 and discard.
    pub fn legacy_pending_control(&self) -> bool {
        !matches!(
            self.state,
            State::Ground
                | State::RawC1(_)
                | State::DiscardApc { .. }
                | State::DiscardString { .. }
                | State::DiscardEscape
                | State::DiscardCsi
        )
    }
    /// Bytes retained as scanner carry, excluding returned events/capture spans.
    /// Frost's legacy OSC/DCS policy can retain an over-limit crossing feed.
    pub fn retained_bytes(&self) -> usize {
        usize::from(self.utf8.len)
            + match &self.state {
                State::Escape(v) => v.len() + 1,
                State::Charset(_) => 2,
                State::RawC1(_) => 1,
                State::Csi {
                    params,
                    intermediates,
                } => params.len() + intermediates.len() + 2,
                State::String {
                    data, pending_st, ..
                } => data.len() + 2 + usize::from(*pending_st),
                _ => 0,
            }
    }
    fn recovery(&self, old: &[u8], new: &[u8]) -> Vec<u8> {
        let first = old.first().or_else(|| new.first());
        // Fresh Frost rejections historically passed the full payload to its
        // responder, which scans MAX_CONTROL_BYTES after an optional G. Carried
        // recovery historically counts G inside that bound instead.
        let limit = self.limits.kitty_recovery_bytes
            + usize::from(self.frost() && !self.string_carried && first == Some(&b'G'));
        let mut result = old[..old.len().min(limit)].to_vec();
        if result.len() < limit && !result.contains(&b';') {
            result.extend_from_slice(&new[..new.len().min(limit - result.len())]);
        }
        result
    }
    /// `consumed == 0` is allowed only for a finite pending event. Call again
    /// with the same input after dispatching it. Never retain events across reset.
    /// `event == None` always consumes all supplied input and ends this feed.
    /// An empty feed does not flush incomplete UTF-8 or control sequences.
    pub fn next<'a>(&mut self, input: &'a [u8]) -> Step<'a> {
        let mut at = 0;
        let mut started = false;
        let mut abandoned_apc = false;
        let feed_start = std::mem::take(&mut self.feed_start);
        // Frost only drops an over-limit nF prefix at the following feed.
        if !self.bounded
            && self.frost()
            && feed_start
            && matches!(&self.state, State::Escape(v) if v.len() + 1 > self.limits.pending_bytes)
        {
            self.state = State::Ground;
        }
        macro_rules! step {
            ($event:expr, $end:expr) => {{
                let capture = self.capture_step(at, started, $end);
                self.feed_offset += at;
                return Step {
                    consumed: at,
                    event: $event,
                    capture,
                    abandoned_apc,
                };
            }};
        }
        macro_rules! emit {
            ($e:expr) => {
                step!(Some($e), Some(true))
            };
        }
        macro_rules! emit_open {
            ($e:expr) => {
                step!(Some($e), None)
            };
        }
        macro_rules! abandon {
            ($e:expr) => {
                step!($e, Some(false))
            };
        }
        if self.replacement_pending {
            self.replacement_pending = false;
            emit!(Event::Print('\u{fffd}'));
        }
        loop {
            if at < input.len() || !matches!(self.state, State::Ground) {
                started |= Self::open_capture(
                    self.profile,
                    &mut self.capture,
                    self.feed_offset,
                    &self.state,
                    input,
                    at,
                );
            }
            if at == input.len()
                && (matches!(self.state, State::Ground | State::Csi { .. })
                    || (self.bounded && matches!(self.state, State::String { .. })))
            {
                abandon!(None);
            }
            // Ordinary carry bytes do not change the active state. Append them
            // in place, avoiding a move of the Vec-bearing state for each byte
            // (including fragmented single-byte PTY reads). Special bytes and
            // exact overflow boundaries still enter the original reducer below.
            match &mut self.state {
                State::Ground => {
                    let Some(&byte) = input.get(at) else {
                        abandon!(None);
                    };
                    if !self.utf8.is_empty() {
                        if byte & 0xc0 != 0x80 {
                            self.utf8 = Utf8Carry::default();
                            emit_open!(Event::Print('\u{fffd}'));
                        }
                        at += 1;
                        // Ember replaces each byte of an invalid pair immediately.
                        // Frost groups the entire sequence into one replacement.
                        if !self.frost() && self.utf8.invalid_pair(byte) {
                            self.utf8 = Utf8Carry::default();
                            self.replacement_pending = true;
                            emit!(Event::Print('\u{fffd}'));
                        }
                        let Some(ch) = self.utf8.push_continuation(byte) else {
                            if self.frost() {
                                emit!(Event::Boundary);
                            }
                            continue;
                        };
                        if self.decodes_hosted_c1(ch) {
                            if let Some(event) = self.hosted_c1(ch as u8) {
                                emit!(event);
                            }
                            continue;
                        }
                        emit!(Event::Print(ch));
                    }
                    at += 1;
                    match byte {
                        0x1b => {
                            if let Some(capture) = self.capture.as_mut() {
                                capture.escape = true;
                            }
                            // Contiguous ESC finals need no intermediate state.
                            // Only bounded feeds also fold the CSI and string
                            // introducers. A split ESC still enters Escape.
                            let kind = match input.get(at) {
                                Some(b'[') if self.bounded => {
                                    at += 1;
                                    if at < input.len() {
                                        if let Some((consumed, event)) = complete_short_csi(
                                            &input[at..],
                                            self.profile,
                                            self.csi_buffers.as_mut(),
                                        ) {
                                            at += consumed;
                                            emit!(event);
                                        }
                                    }
                                    self.state = self.start_csi();
                                    continue;
                                }
                                Some(b']') => Some(StringKind::Osc),
                                Some(b'P') => Some(StringKind::Dcs),
                                Some(b'X') => Some(StringKind::Sos),
                                Some(b'^') => Some(StringKind::Pm),
                                Some(b'_') => Some(StringKind::Apc),
                                Some(b'[') => None,
                                Some(&final_byte @ 0x30..=0x7e) => {
                                    at += 1;
                                    // Ground has already resolved any pending
                                    // UTF-8 or replacement before ESC, including RIS.
                                    debug_assert!(
                                        self.utf8.is_empty() && !self.replacement_pending
                                    );
                                    emit!(Event::Escape {
                                        intermediates: Vec::new(),
                                        final_byte,
                                    });
                                }
                                _ => None,
                            };
                            if let Some(kind) = kind.filter(|_| self.bounded) {
                                at += 1;
                                self.state = State::String {
                                    kind,
                                    data: Vec::new(),
                                    pending_st: false,
                                };
                                self.string_carried = false;
                                if let Some(capture) = self.capture.as_mut() {
                                    capture.private = true;
                                }
                            } else {
                                self.state = State::Escape(Vec::new());
                            }
                        }
                        32..=126 => {
                            let start = at - 1;
                            if self.ascii_batching {
                                at += printable_ascii_prefix(&input[at..]);
                            }
                            emit!(Event::Ascii(&input[start..at]));
                        }
                        0xc2..=0xf4 => {
                            let expected = if byte <= 0xdf {
                                2
                            } else if byte <= 0xef {
                                3
                            } else {
                                4
                            };
                            if let Some(bytes) = input[at - 1..].get(..usize::from(expected)) {
                                if let Some(ch) = complete_utf8_scalar(bytes) {
                                    at += expected as usize - 1;
                                    if self.decodes_hosted_c1(ch) {
                                        if let Some(event) = self.hosted_c1(ch as u8) {
                                            emit!(event);
                                        }
                                        continue;
                                    }
                                    emit!(Event::Print(ch));
                                }
                                if self.frost() {
                                    let continuation =
                                        bytes[1..].iter().take_while(|&b| b & 0xc0 == 0x80).count();
                                    // Frost groups a complete invalid scalar. Only
                                    // bounded mode also groups interrupted prefixes.
                                    if self.bounded || continuation == bytes.len() - 1 {
                                        at += continuation;
                                    }
                                    emit!(Event::Print('\u{fffd}'));
                                }
                            }
                            self.utf8 = Utf8Carry::start(byte, expected);
                            if self.frost() {
                                emit!(Event::Boundary);
                            }
                        }
                        0x80..=0x9e if self.hosted_c1 && admitted_hosted_c1(byte) => {
                            self.state = State::RawC1(byte);
                        }
                        0x80..=0xff => emit!(Event::Print('\u{fffd}')),
                        7..=15 => emit!(Event::Control(byte)),
                        _ => {
                            if self.frost() {
                                emit!(Event::Boundary);
                            }
                            self.repeat_source = false;
                            if byte == 0 {
                                // The ground-state Ember scanner ignores NUL.
                                at += nul_prefix(&input[at..]);
                            }
                        }
                    }
                    continue;
                }
                State::Csi {
                    params,
                    intermediates,
                } => {
                    if let Some(&byte) = input.get(at) {
                        let param_end = if self.bounded { 0x3b } else { 0x3f };
                        if (0x30..=param_end).contains(&byte)
                            && (!self.bounded || intermediates.is_empty())
                        {
                            let limit = if self.profile == ParserProfile::FrostLegacyV1 {
                                128
                            } else {
                                256
                            };
                            let length = input[at..]
                                .iter()
                                .take_while(|&&byte| (0x30..=param_end).contains(&byte))
                                .count();
                            if self.reject_csi_overflow && length > limit - params.len() {
                                at += length;
                                self.state = State::DiscardCsi;
                                self.rejected = self.rejected.saturating_add(1);
                                abandon!(Some(Event::Boundary));
                            }
                            let retained = length.min(limit - params.len());
                            params.extend_from_slice(&input[at..at + retained]);
                            at += length;
                            continue;
                        }
                        if (0x20..=0x2f).contains(&byte) {
                            if intermediates.len() < 8 {
                                intermediates.push(byte);
                            } else if self.reject_csi_overflow {
                                at += 1;
                                self.state = State::DiscardCsi;
                                self.rejected = self.rejected.saturating_add(1);
                                abandon!(Some(Event::Boundary));
                            }
                            at += 1;
                            continue;
                        }
                    }
                }
                State::String { kind, data, .. }
                    if !self.bounded
                        && input.len() - at == 1
                        && data.last() != Some(&0x1b)
                        && data
                            .len()
                            .saturating_add(input.len() - at)
                            .saturating_add(2)
                            <= self.limits.pending_bytes
                        && input[at..].iter().all(|byte| {
                            !matches!(byte, 0x1b | 0x18 | 0x1a)
                                && (*kind != StringKind::Osc || *byte != 7)
                        }) =>
                {
                    // No framing byte and no admission boundary can occur in
                    // this span. Preserve legacy end-of-feed capture/retention
                    // while keeping the payload buffer in its active state.
                    data.extend_from_slice(&input[at..]);
                    at = input.len();
                    abandon!(None);
                }
                State::String {
                    kind,
                    data,
                    pending_st: false,
                } if self.bounded && !data.is_empty() => {
                    let remaining = &input[at..];
                    let limit = self.extensions.carried_limit(
                        self.limits.pending_bytes,
                        *kind,
                        data,
                        remaining,
                    );
                    let available = limit.saturating_sub(data.len());
                    let scan_len = remaining.len().min(available + 1);
                    let ordinary =
                        string_boundary_position(&remaining[..scan_len], *kind == StringKind::Osc)
                            .unwrap_or(scan_len);
                    if ordinary > available {
                        // Leave the first excess byte to the rejection path.
                        at += available;
                    } else if ordinary > 0 {
                        // Geometric growth near the cap could reserve
                        // twice the largest admissible payload.
                        if ordinary > data.capacity() - data.len() && data.capacity() > limit / 2 {
                            data.reserve_exact(available);
                        }
                        data.extend_from_slice(&remaining[..ordinary]);
                        at += ordinary;
                        continue;
                    }
                }
                _ => {}
            }
            let state = std::mem::replace(&mut self.state, State::Ground);
            match state {
                State::RawC1(byte) => match input.get(at) {
                    Some(0x21..=0x7f) => {
                        if let Some(event) = self.hosted_c1(byte) {
                            emit!(event);
                        }
                    }
                    Some(_) => emit!(Event::Print('\u{fffd}')),
                    None => {
                        self.state = State::RawC1(byte);
                        abandon!(None);
                    }
                },
                State::DiscardString {
                    kind,
                    mut previous_escape,
                } => {
                    // The discarded body is opaque. Only ST, CAN, SUB and
                    // OSC BEL may end it. An embedded ESC cannot restart CSI.
                    while at < input.len() {
                        if previous_escape && input[at] == b'\\' {
                            at += 1;
                            abandon!(Some(Event::Boundary));
                        }
                        let Some(skip) =
                            string_boundary_position(&input[at..], kind == StringKind::Osc)
                        else {
                            at = input.len();
                            previous_escape = false;
                            break;
                        };
                        at += skip + 1;
                        if input[at - 1] != 0x1b {
                            abandon!(Some(Event::Boundary));
                        }
                        previous_escape = true;
                    }
                    self.state = State::DiscardString {
                        kind,
                        previous_escape,
                    };
                    abandon!(None);
                }
                discarded @ (State::DiscardCsi | State::DiscardEscape) => {
                    let first_final = if matches!(discarded, State::DiscardCsi) {
                        0x40
                    } else {
                        0x30
                    };
                    while let Some(&byte) = input.get(at) {
                        at += 1;
                        match byte {
                            0x1b => {
                                self.state = State::Escape(Vec::new());
                                abandon!(Some(Event::Boundary));
                            }
                            0x18 | 0x1a => {
                                abandon!(Some(Event::Boundary));
                            }
                            0x00..=0x1f => {
                                self.state = discarded;
                                emit_open!(Event::Control(byte));
                            }
                            final_byte if (first_final..=0x7e).contains(&final_byte) => {
                                abandon!(Some(Event::Boundary));
                            }
                            _ => {}
                        }
                    }
                    self.state = discarded;
                    abandon!(None);
                }
                State::String {
                    kind,
                    mut data,
                    pending_st,
                } if self.bounded => {
                    let remaining = &input[at..];
                    // The carried path above has already consumed ordinary
                    // bytes. Scan a fresh packet once through the first
                    // framing byte or the first byte beyond its payload cap.
                    let fresh = data.is_empty() && !pending_st;
                    let end = if fresh {
                        let limit =
                            self.extensions
                                .limit(self.limits.pending_bytes, kind, remaining);
                        let scan_len = remaining.len().min(limit + 1);
                        match string_boundary_position(
                            &remaining[..scan_len],
                            kind == StringKind::Osc,
                        ) {
                            Some(end) => end,
                            None if remaining.len() <= limit => {
                                data.extend_from_slice(remaining);
                                at = input.len();
                                self.state = State::String {
                                    kind,
                                    data,
                                    pending_st: false,
                                };
                                abandon!(None);
                            }
                            // No need to copy any prefix of a rejected packet.
                            None => limit,
                        }
                    } else {
                        0
                    };
                    at += end;
                    let byte = input[at];
                    let bel = !pending_st && kind == StringKind::Osc && byte == 7;
                    if bel {
                        at += 1;
                    } else if pending_st || byte == 0x1b {
                        at += usize::from(!pending_st);
                        match input.get(at) {
                            Some(b'\\') => at += 1,
                            None => {
                                data.extend_from_slice(&remaining[..end]);
                                self.state = State::String {
                                    kind,
                                    data,
                                    pending_st: true,
                                };
                                abandon!(None);
                            }
                            next => {
                                // CAN/SUB cancel the whole string. Any other
                                // byte begins a replacement ESC sequence.
                                if matches!(next, Some(0x18 | 0x1a)) {
                                    at += 1;
                                } else {
                                    self.state = State::Escape(Vec::new());
                                }
                                abandoned_apc = kind == StringKind::Apc;
                                abandon!(Some(Event::Boundary));
                            }
                        }
                    } else {
                        at += 1;
                        abandoned_apc = kind == StringKind::Apc;
                        if !matches!(byte, 0x18 | 0x1a) {
                            self.rejected = self.rejected.saturating_add(1);
                            self.state = State::DiscardString {
                                kind,
                                previous_escape: false,
                            };
                        }
                        abandon!(Some(Event::Boundary));
                    }
                    if matches!(kind, StringKind::Sos | StringKind::Pm) {
                        abandon!(Some(Event::Boundary));
                    }
                    emit!(Event::String {
                        kind,
                        payload: if fresh {
                            Cow::Borrowed(&remaining[..end])
                        } else {
                            Cow::Owned(data)
                        },
                        bel_terminated: bel
                    });
                }
                State::String { kind, mut data, .. } => {
                    let remaining = &input[at..];
                    let previous_escape = data.last() == Some(&0x1b);
                    let boundary =
                        legacy_string_boundary(remaining, previous_escape, kind == StringKind::Osc);
                    if let LegacyStringBoundary::Abort(used, restore) = boundary {
                        let recovery = self.recovery(&data, &remaining[..used]);
                        at += used;
                        if restore {
                            self.state = State::Escape(Vec::new());
                        }
                        let graphics = if self.frost() {
                            !self.string_carried || data.first() == Some(&b'G')
                        } else {
                            recovery.first() == Some(&b'G')
                        };
                        if kind == StringKind::Apc && graphics {
                            abandon!(Some(Event::RejectApc {
                                recovery,
                                reason: RejectReason::Cancelled
                            }));
                        }
                        if self.frost() {
                            abandon!(Some(Event::Boundary));
                        }
                        continue;
                    }
                    // Frost cancellation has priority over next-feed overflow.
                    if self.frost()
                        && feed_start
                        && kind != StringKind::Apc
                        && data.len() + 2 > self.limits.pending_bytes
                    {
                        abandon!(Some(Event::Boundary));
                    }
                    let terminator = match boundary {
                        LegacyStringBoundary::End(body_end, consumed, bel, split) => {
                            Some((body_end, consumed, bel, split))
                        }
                        _ => None,
                    };
                    if let Some((body_end, consumed, bel, split)) = terminator {
                        let too_large = data.len().saturating_add(consumed).saturating_add(2)
                            > self.limits.pending_bytes;
                        if kind == StringKind::Apc
                            && too_large
                            && (!self.frost() || self.string_carried)
                        {
                            let recovery = self.recovery(&data, &remaining[..consumed]);
                            at += consumed;
                            if recovery.first() == Some(&b'G')
                                && (!self.frost()
                                    || !self.string_carried
                                    || data.first() == Some(&b'G'))
                            {
                                abandon!(Some(Event::RejectApc {
                                    recovery,
                                    reason: RejectReason::TooLarge
                                }));
                            }
                            if self.frost() {
                                abandon!(Some(Event::Boundary));
                            }
                            continue;
                        }
                        let payload = if data.is_empty() && !split {
                            Cow::Borrowed(&remaining[..body_end])
                        } else {
                            if split {
                                data.pop();
                            }
                            data.extend_from_slice(&remaining[..body_end]);
                            Cow::Owned(data)
                        };
                        at += consumed;
                        if matches!(kind, StringKind::Sos | StringKind::Pm) {
                            if self.frost() {
                                emit!(Event::Boundary);
                            }
                            continue;
                        }
                        emit!(Event::String {
                            kind,
                            payload,
                            bel_terminated: bel
                        });
                    }
                    if data.len().saturating_add(remaining.len()).saturating_add(2)
                        > self.limits.pending_bytes
                        && (!self.frost() || kind == StringKind::Apc)
                    {
                        at = input.len();
                        if kind == StringKind::Apc {
                            let recovery = self.recovery(&data, remaining);
                            self.state = State::DiscardApc {
                                previous_escape: remaining
                                    .last()
                                    .copied()
                                    .or_else(|| data.last().copied())
                                    == Some(0x1b),
                            };
                            if recovery.first() == Some(&b'G')
                                && (!self.frost()
                                    || !self.string_carried
                                    || data.first() == Some(&b'G'))
                            {
                                abandon!(Some(Event::RejectApc {
                                    recovery,
                                    reason: RejectReason::TooLarge
                                }));
                            }
                        }
                        abandon!(None);
                    }
                    data.extend_from_slice(remaining);
                    self.state = State::String {
                        kind,
                        data,
                        pending_st: false,
                    };
                    at = input.len();
                    abandon!(None);
                }
                State::DiscardApc {
                    mut previous_escape,
                } => {
                    let remaining = &input[at..];
                    if let Some((used, restore)) =
                        crate::framing::control_string_abort(remaining, previous_escape, false)
                    {
                        at += used;
                        if restore {
                            self.state = State::Escape(Vec::new());
                        }
                        if self.frost() {
                            abandon!(Some(Event::Boundary));
                        }
                        continue;
                    }
                    let mut ended = false;
                    for &byte in remaining {
                        at += 1;
                        if previous_escape && byte == b'\\' {
                            ended = true;
                            break;
                        }
                        previous_escape = byte == 0x1b;
                    }
                    if ended {
                        if self.frost() {
                            abandon!(Some(Event::Boundary));
                        }
                        continue;
                    }
                    self.state = State::DiscardApc { previous_escape };
                    abandon!(None);
                }
                State::Ground => unreachable!("ground is advanced in place"),
                State::Charset(bank) => {
                    let Some(&designator) = input.get(at) else {
                        self.state = State::Charset(bank);
                        abandon!(None);
                    };
                    at += 1;
                    if self.bounded {
                        match designator {
                            0x1b => {
                                self.state = State::Escape(Vec::new());
                                abandon!(Some(Event::Boundary));
                            }
                            0x18 | 0x1a => abandon!(Some(Event::Boundary)),
                            0x00..=0x1f => {
                                self.state = State::Charset(bank);
                                emit_open!(Event::Control(designator));
                            }
                            0x7f => {
                                self.state = State::Charset(bank);
                                continue;
                            }
                            0x20..=0x2f => {
                                if self.limits.pending_bytes.min(8) < 2 {
                                    self.rejected = self.rejected.saturating_add(1);
                                    self.state = State::DiscardEscape;
                                    abandon!(Some(Event::Boundary));
                                }
                                self.state = State::Escape(vec![bank, designator]);
                                continue;
                            }
                            _ => {}
                        }
                    }
                    emit!(Event::Charset { bank, designator });
                }
                State::Escape(mut intermediates) => {
                    let Some(&byte) = input.get(at) else {
                        self.state = State::Escape(intermediates);
                        abandon!(None);
                    };
                    if self.bounded {
                        match byte {
                            0x00..=0x17 | 0x19 | 0x1c..=0x1f => {
                                at += 1;
                                self.state = State::Escape(intermediates);
                                emit_open!(Event::Control(byte));
                            }
                            0x7f => {
                                at += 1;
                                self.state = State::Escape(intermediates);
                                continue;
                            }
                            _ => {}
                        }
                    }
                    if intermediates.is_empty() {
                        match byte {
                            b'[' => {
                                at += 1;
                                if at < input.len() {
                                    if let Some((consumed, event)) = complete_short_csi(
                                        &input[at..],
                                        self.profile,
                                        self.csi_buffers.as_mut(),
                                    ) {
                                        at += consumed;
                                        emit!(event);
                                    }
                                }
                                self.state = self.start_csi();
                                continue;
                            }
                            b']' | b'P' | b'X' | b'^' | b'_' => {
                                at += 1;
                                let kind = match byte {
                                    b']' => StringKind::Osc,
                                    b'P' => StringKind::Dcs,
                                    b'X' => StringKind::Sos,
                                    b'^' => StringKind::Pm,
                                    _ => StringKind::Apc,
                                };
                                self.state = State::String {
                                    kind,
                                    data: Vec::new(),
                                    pending_st: false,
                                };
                                self.string_carried = false;
                                if let Some(capture) = self.capture.as_mut() {
                                    capture.private = true;
                                }
                                continue;
                            }
                            b'(' | b')' if !self.frost() => {
                                at += 1;
                                self.state = State::Charset(byte);
                                continue;
                            }
                            _ => {}
                        }
                        if self.frost() && byte == 0x1b {
                            emit!(Event::Boundary);
                        }
                        if self.frost() && !(0x20..=0x7e).contains(&byte) {
                            at += 1;
                            emit!(Event::Boundary);
                        }
                    }
                    match byte {
                        0x20..=0x2f => {
                            if self.bounded
                                && intermediates.len() >= self.limits.pending_bytes.min(8)
                            {
                                at += 1;
                                self.rejected = self.rejected.saturating_add(1);
                                self.state = State::DiscardEscape;
                                abandon!(Some(Event::Boundary));
                            }
                            intermediates.push(byte);
                            at += 1;
                            if !self.bounded
                                && !self.frost()
                                && intermediates.len() + 1 > self.limits.pending_bytes
                                && at == input.len()
                            {
                                // Historical pending ESC overflow drops the unfinished read.
                                at = input.len();
                                abandon!(None);
                            }
                            self.state = State::Escape(intermediates);
                        }
                        0x30..=0x7e => {
                            at += 1;
                            if intermediates.is_empty() && byte == b'c' {
                                self.utf8 = Utf8Carry::default();
                                self.replacement_pending = false;
                            }
                            emit!(Event::Escape {
                                intermediates,
                                final_byte: byte
                            });
                        }
                        0x18 | 0x1a => {
                            if self.frost() {
                                emit!(Event::Boundary);
                            }
                            self.repeat_source = false;
                            at += 1;
                        }
                        _ => {
                            if self.frost() {
                                emit!(Event::Boundary);
                            }
                        } // Reprocess replacement ESC/C0/DEL/UTF-8 in ground.
                    }
                }
                State::Csi {
                    mut params,
                    mut intermediates,
                } => {
                    let Some(&byte) = input.get(at) else {
                        self.state = State::Csi {
                            params,
                            intermediates,
                        };
                        abandon!(None);
                    };
                    at += 1;
                    match byte {
                        0x30..=0x3f => {
                            if self.bounded
                                && (!intermediates.is_empty()
                                    || (byte >= 0x3c && !params.is_empty()))
                            {
                                self.state = State::DiscardCsi;
                                abandon!(Some(Event::Boundary));
                            }
                            if params.len() < if self.frost() { 128 } else { 256 } {
                                params.push(byte);
                            }
                        }
                        0x20..=0x2f => {
                            if intermediates.len() < 8 {
                                intermediates.push(byte);
                            }
                        }
                        0x40..=0x7e => {
                            let private_prefix = params
                                .first()
                                .copied()
                                .filter(|b| matches!(b, b'<' | b'=' | b'>' | b'?'));
                            if private_prefix.is_some() {
                                params.remove(0);
                            }
                            let raw_params = params;
                            let (params, colon_flags) = match &mut self.csi_buffers {
                                Some(buffers) => buffers.decode(&raw_params, self.profile),
                                None => parse_profiled_csi_params(&raw_params, self.profile),
                            };
                            emit!(Event::Csi {
                                raw_params,
                                params,
                                colon_flags,
                                private_prefix,
                                intermediates,
                                final_byte: byte
                            });
                        }
                        0x7f if self.bounded => {}
                        8..=15 => {
                            self.state = State::Csi {
                                params,
                                intermediates,
                            };
                            emit_open!(Event::Control(byte));
                        }
                        0x18 | 0x1a => {
                            if self.frost() {
                                abandon!(Some(Event::Boundary));
                            }
                            self.repeat_source = false;
                            continue;
                        }
                        0x1b => {
                            at -= 1;
                            if self.frost() {
                                abandon!(Some(Event::Boundary));
                            }
                            continue;
                        }
                        0..=31 => {
                            if byte == 7 && self.bounded {
                                self.state = State::Csi {
                                    params,
                                    intermediates,
                                };
                                emit_open!(Event::Control(byte));
                            }
                        }
                        _ => {
                            if self.bounded {
                                // End the incomplete CSI and let ground handle UTF-8.
                                at -= 1;
                                abandon!(Some(Event::Boundary));
                            }
                            self.state = State::Csi {
                                params,
                                intermediates,
                            };
                            at = input.len();
                            abandon!(None);
                        }
                    }
                    self.state = State::Csi {
                        params,
                        intermediates,
                    };
                }
            }
        }
    }
}

/// Read one explicit decimal SGR field and consume its delimiter.
#[inline(always)]
fn parse_short_sgr_number<const DELIMITER: u8, const ALTERNATE: u8>(
    body: &[u8],
) -> Option<(u16, u8, &[u8])> {
    let [first @ b'0'..=b'9', next, body @ ..] = body else {
        return None;
    };
    let value = u16::from(first - b'0');
    if *next == DELIMITER || *next == ALTERNATE {
        return Some((value, *next, body));
    }
    let second = next.wrapping_sub(b'0');
    if second > 9 {
        return None;
    }
    let value = value * 10 + u16::from(second);
    let [next, body @ ..] = body else {
        return None;
    };
    if *next == DELIMITER || *next == ALTERNATE {
        return Some((value, *next, body));
    }
    let [delimiter, body @ ..] = body else {
        return None;
    };
    let third = next.wrapping_sub(b'0');
    ((*delimiter == DELIMITER || *delimiter == ALTERNATE) && third <= 9).then_some((
        value * 10 + u16::from(third),
        *delimiter,
        body,
    ))
}

#[inline(always)]
pub(crate) fn parse_hosted_rgb_channels(body: &[u8], params: &mut [u16; 5]) -> Option<usize> {
    let (red, _, rest) = parse_short_sgr_number::<b';', b';'>(body)?;
    let (green, _, rest) = parse_short_sgr_number::<b';', b';'>(rest)?;
    let (blue, _, rest) = parse_short_sgr_number::<b'm', b'm'>(rest)?;
    params[2..].copy_from_slice(&[red, green, blue]);
    Some(body.len() - rest.len() - 1)
}

#[inline(never)]
fn parse_short_sgr(body: &[u8], params: &mut [u16]) -> Option<(usize, usize)> {
    if body.first() == Some(&b'm') {
        return Some((0, 0));
    }
    // Two explicit fields such as a style and a palette index fit
    // this common shape. Preserve the general parser for other widths.
    if let [a @ b'0'..=b'9', b';', b @ b'0'..=b'9', c @ b'0'..=b'9', b'm', ..] = body {
        let [first, second, ..] = params else {
            return None;
        };
        *first = u16::from(a - b'0');
        *second = 10 * u16::from(b - b'0') + u16::from(c - b'0');
        return Some((4, 2));
    }
    let mut rest = body;
    for (index, param) in params.iter_mut().enumerate() {
        let (value, delimiter, next) = parse_short_sgr_number::<b'm', b';'>(rest)?;
        *param = value;
        rest = next;
        if delimiter == b'm' {
            return Some((body.len() - rest.len() - 1, index + 1));
        }
    }
    None
}

// Starting at an SGR, certify a bounded sequence of printable text and short
// SGRs with a hard line ending. C1 interpretation is already disabled.
pub(crate) fn hosted_styled_utf8_tail(input: &[u8]) -> Option<usize> {
    input.strip_prefix(b"\x1b[")?;
    hosted_text_line(input)
}

// Only printable UTF-8 and short rendition changes may precede CRLF.
// The caller has checked the ground state and disabled C1 interpretation.
pub(crate) fn hosted_text_line(input: &[u8]) -> Option<usize> {
    let mut rest = input;
    let mut params = [0; 12];
    loop {
        match rest {
            [b'\r', b'\n', ..] => return Some(input.len() - rest.len()),
            [0x1b, b'[', body @ ..] => {
                let (end, _) = parse_short_sgr(body, &mut params)?;
                rest = &body[end + 1..];
            }
            _ => {
                let end = Parser::utf8_ground_end::<false>(rest);
                if end == 0 || std::str::from_utf8(&rest[..end]).is_err() {
                    return None;
                }
                rest = &rest[end..];
            }
        }
    }
}

// Find the first byte outside the CSI digit, colon and semicolon range.
// The caller bounds the lookahead, which can include subsequent commands.
#[inline]
fn csi_parameter_boundary(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 16 {
        return bytes
            .iter()
            .position(|&byte| !(0x30..=0x3b).contains(&byte));
    }
    let mut chunks = bytes.chunks_exact(8);
    let mut offset = 0;
    for chunk in &mut chunks {
        let word = u64::from_le_bytes(chunk.try_into().unwrap());
        // Valid bytes have high nibble 3 and low nibble 0..=11.
        // Bits 3 and 2 are both set only for low nibbles 12..=15.
        // The mask selects bit 2 in each byte so adjacent bytes cannot
        // interfere. Little-endian order puts the first byte at the LSB.
        let invalid = ((word ^ 0x3030_3030_3030_3030) & 0xf0f0_f0f0_f0f0_f0f0)
            | (word & (word >> 1) & 0x0404_0404_0404_0404);
        if invalid != 0 {
            return Some(offset + invalid.trailing_zeros() as usize / 8);
        }
        offset += 8;
    }
    chunks
        .remainder()
        .iter()
        .position(|&byte| !(0x30..=0x3b).contains(&byte))
        .map(|i| offset + i)
}

// Complete contiguous CSI commands without building parser carry. Include a
// paired RGB foreground/background and other ordinary rendition fields. Split
// input and longer lists still enter the state machine. A single intermediate
// covers cursor style, mode queries and rectangular operations.
#[inline(never)]
fn complete_short_csi<'a>(
    input: &'a [u8],
    profile: ParserProfile,
    buffers: Option<&mut CsiBuffers>,
) -> Option<(usize, Event<'a>)> {
    const MAX_SHORT_PARAMS: usize = 64;
    let (private_prefix, body) = match input {
        [first @ (b'<' | b'=' | b'>' | b'?'), rest @ ..] => (Some(*first), rest),
        _ => (None, input),
    };
    let end = csi_parameter_boundary(&body[..body.len().min(MAX_SHORT_PARAMS + 1)])?;
    let (intermediate, final_byte) = match body[end..] {
        [final_byte @ 0x40..=0x7e, ..] => (None, final_byte),
        [byte @ 0x20..=0x2f, final_byte @ 0x40..=0x7e, ..] => (Some(byte), final_byte),
        _ => return None,
    };
    let consumed =
        end + 1 + usize::from(private_prefix.is_some()) + usize::from(intermediate.is_some());
    let raw = &body[..end];
    let (raw_params, params, colon_flags, mut intermediates) = match buffers {
        Some(buffers) => {
            let mut raw_params = std::mem::take(&mut buffers.raw);
            raw_params.extend_from_slice(raw);
            let (params, colon_flags) = buffers.decode(raw, profile);
            (
                raw_params,
                params,
                colon_flags,
                std::mem::take(&mut buffers.intermediates),
            )
        }
        None => {
            let (params, colon_flags) = parse_profiled_csi_params(raw, profile);
            (raw.to_vec(), params, colon_flags, Vec::new())
        }
    };
    if let Some(byte) = intermediate {
        intermediates.push(byte);
    }
    Some((
        consumed,
        Event::Csi {
            raw_params,
            params,
            colon_flags,
            private_prefix,
            intermediates,
            final_byte,
        },
    ))
}

// Keep SIMD dispatch out of the short-span UTF-8 path.
#[inline(never)]
fn validated_long_utf8_prefix(bytes: &[u8]) -> &str {
    match simdutf8::compat::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            // SAFETY: Utf8Error certifies the prefix before valid_up_to().
            unsafe { std::str::from_utf8_unchecked(&bytes[..error.valid_up_to()]) }
        }
    }
}

fn admitted_hosted_c1(byte: u8) -> bool {
    matches!(byte, 0x84 | 0x85 | 0x88 | 0x8d..=0x90 | 0x98 | 0x9b..=0x9e)
}

// Keep whole-scalar validation out of the scanner's ASCII hot loop.
#[inline(never)]
fn complete_utf8_scalar(bytes: &[u8]) -> Option<char> {
    let payload = |byte| u32::from(byte & 0x3f);
    let (value, minimum) = match *bytes {
        [lead @ 0xc2..=0xdf, b @ 0x80..=0xbf] => ((u32::from(lead & 0x1f) << 6) | payload(b), 0x80),
        [lead @ 0xe0..=0xef, b @ 0x80..=0xbf, c @ 0x80..=0xbf] => (
            (u32::from(lead & 0x0f) << 12) | (payload(b) << 6) | payload(c),
            0x800,
        ),
        [lead @ 0xf0..=0xf4, b @ 0x80..=0xbf, c @ 0x80..=0xbf, d @ 0x80..=0xbf] => (
            (u32::from(lead & 0x07) << 18) | (payload(b) << 12) | (payload(c) << 6) | payload(d),
            0x10000,
        ),
        _ => return None,
    };
    if value < minimum {
        return None;
    }
    // Surrogates and values beyond the Unicode range are handled by the
    // caller's incremental decoder, just like other malformed scalars.
    char::from_u32(value)
}

/// A single ordered scan replaces the legacy abort scan followed by a
/// separate terminator scan. In particular, a fresh ESC aborts before any
/// later BEL, while a real terminator ends scanning before later cancellation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LegacyStringBoundary {
    Abort(usize, bool),
    End(usize, usize, bool, bool),
    Incomplete,
}

fn legacy_string_boundary(input: &[u8], previous_escape: bool, osc: bool) -> LegacyStringBoundary {
    if previous_escape {
        return match input.first() {
            Some(b'\\') => LegacyStringBoundary::End(0, 1, false, true),
            Some(0x18 | 0x1a) => LegacyStringBoundary::Abort(1, false),
            Some(_) => LegacyStringBoundary::Abort(0, true),
            None => LegacyStringBoundary::Incomplete,
        };
    }
    for (index, byte) in input.iter().copied().enumerate() {
        match byte {
            0x18 | 0x1a => return LegacyStringBoundary::Abort(index + 1, false),
            7 if osc => return LegacyStringBoundary::End(index, index + 1, true, false),
            0x1b => {
                return match input.get(index + 1) {
                    Some(b'\\') => LegacyStringBoundary::End(index, index + 2, false, false),
                    Some(_) => LegacyStringBoundary::Abort(index, false),
                    None => LegacyStringBoundary::Incomplete,
                }
            }
            _ => {}
        }
    }
    LegacyStringBoundary::Incomplete
}

pub fn parse_csi_params(bytes: &[u8]) -> (Vec<u16>, Vec<bool>) {
    parse_profiled_csi_params(bytes, ParserProfile::EmberV1)
}

#[inline]
fn short_csi_number(bytes: &[u8]) -> Option<u16> {
    match bytes {
        [digit @ b'0'..=b'9'] => Some(u16::from(*digit - b'0')),
        [tens @ b'0'..=b'9', ones @ b'0'..=b'9'] => {
            Some(u16::from(*tens - b'0') * 10 + u16::from(*ones - b'0'))
        }
        _ => None,
    }
}

#[inline]
fn decode_short_csi_fields(bytes: &[u8], params: &mut Vec<u16>, flags: &mut Vec<bool>) -> bool {
    if bytes.is_empty() {
        return true;
    }
    if let Some(number) = short_csi_number(bytes) {
        params.push(number);
        flags.push(false);
        return true;
    }
    if let Some(pair) = short_csi_pair(bytes) {
        params.extend_from_slice(&pair);
        flags.extend_from_slice(&[false, false]);
        return true;
    }
    false
}

#[inline]
fn short_csi_pair(bytes: &[u8]) -> Option<[u16; 2]> {
    let separator = match bytes {
        [_, b';', _, ..] if bytes.len() <= 4 => 1,
        [_, _, b';', _, ..] if bytes.len() <= 5 => 2,
        _ => return None,
    };
    Some([
        short_csi_number(&bytes[..separator])?,
        short_csi_number(&bytes[separator + 1..])?,
    ])
}

fn parse_profiled_csi_params(bytes: &[u8], profile: ParserProfile) -> (Vec<u16>, Vec<bool>) {
    if bytes.is_empty() {
        return (Vec::new(), Vec::new());
    }
    if let Some(number) = short_csi_number(bytes) {
        return (vec![number], vec![false]);
    }
    if let Some([left, right]) = short_csi_pair(bytes) {
        return (vec![left, right], vec![false, false]);
    }
    // Long lists can otherwise grow both output buffers several times.
    let mut params = Vec::new();
    let mut flags = Vec::new();
    if bytes.len() > 8 {
        let capacity = 1 + bytes
            .iter()
            .filter(|&&byte| matches!(byte, b';' | b':'))
            .count();
        params.reserve_exact(capacity);
        flags.reserve_exact(capacity);
    }
    decode_csi_fields(bytes, profile, &mut params, &mut flags);
    (params, flags)
}

fn decode_csi_fields(
    bytes: &[u8],
    profile: ParserProfile,
    params: &mut Vec<u16>,
    flags: &mut Vec<bool>,
) {
    if bytes.is_empty() {
        return;
    }
    let mut current: u16 = 0;
    let mut colon = false;
    let mut has_digits = false;
    let fill_empty = profile == ParserProfile::EmberV1;
    for &byte in bytes {
        match byte {
            b'0'..=b'9' => {
                current = current
                    .saturating_mul(10)
                    .saturating_add((byte - b'0') as u16);
                has_digits = true;
            }
            b';' | b':' => {
                if has_digits || fill_empty {
                    params.push(current);
                    flags.push(colon);
                }
                current = 0;
                has_digits = false;
                colon = byte == b':';
            }
            _ => {}
        }
    }
    if has_digits || fill_empty {
        params.push(current);
        flags.push(colon);
    }
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../tests/support/parser_f243_frozen.rs"]
mod frozen_f243;

#[cfg(test)]
#[path = "../tests/support/framing_f243_frozen.rs"]
mod frozen_f243_framing;

#[cfg(test)]
mod string_tests;

#[cfg(test)]
mod hot_path_parity {
    use super::*;

    #[test]
    fn hosted_sgr_two_byte_fields_match_short_parser_and_offsets() {
        let mut parser = Parser::with_bounded_profile(
            ParserLimits {
                pending_bytes: 32,
                kitty_recovery_bytes: 8,
            },
            ParserProfile::EmberV1,
        )
        .unwrap();
        let mut check = |body: &[u8]| {
            let mut fields = [0; 2];
            let mut reference = [0; 2];
            let before = parser.feed_offset;
            let expected =
                parse_short_sgr(body, &mut reference).map(|(end, count)| (&body[..end], count));
            let actual = parser.take_hosted_sgr(body, &mut fields);
            assert_eq!(actual, expected, "{body:?}");
            if let Some((raw, count)) = actual {
                assert_eq!(fields[..count], reference[..count]);
                assert_eq!(parser.feed_offset, before + raw.len() + 3);
            } else {
                assert_eq!(parser.feed_offset, before);
            }
        };
        // Include omitted fields, colon groups, controls and high bytes.
        for first in 0..=255 {
            for second in 0..=255 {
                check(&[first, second, b'm', 0xff, 0x1b, b'[', b'0', b'm']);
            }
            check(&[b'3', b'1', first, b'2', b'm', b't', b'x', b't']);
        }
        let before = parser.feed_offset;
        assert_eq!(parser.take_hosted_sgr(b"31mlabel", &mut []), None);
        assert_eq!(parser.feed_offset, before);
    }

    #[test]
    fn frost_sgr_borrow_matches_the_complete_token_and_capture_offset() {
        let limits = ParserLimits {
            pending_bytes: 8,
            kitty_recovery_bytes: 4,
        };
        let fresh = || Parser::with_bounded_profile(limits, ParserProfile::FrostLegacyV1).unwrap();
        let mut direct = fresh();
        let mut ordinary = fresh();
        let mut fields = [0; 12];
        let mut offset = 0;
        for code in [
            "m",
            "0m",
            "001m",
            "1;31m",
            "48;5;002m",
            "1;38;2;7;09;999m",
            "38;2;245;10;20;48;2;1;22;255m",
            "1;2;3;4;5;6;7;8;9;10;11;12m",
        ] {
            let input = format!("\x1b[{code}tail");
            let input = input.as_bytes();
            let (raw, count) = direct.take_frost_sgr(input, offset, &mut fields).unwrap();
            let step = ordinary.next(input);
            assert_eq!(step.consumed, raw.len() + 3);
            assert_eq!(
                step.event,
                Some(Event::Csi {
                    raw_params: raw.to_vec(),
                    params: fields[..count].to_vec(),
                    colon_flags: vec![false; count],
                    private_prefix: None,
                    intermediates: vec![],
                    final_byte: b'm',
                })
            );
            assert_eq!(
                step.capture,
                Some(CaptureStep {
                    started: true,
                    end: Some(CaptureEnd::Complete {
                        token: Some(CaptureToken {
                            prefix: vec![],
                            input_range: offset..offset + step.consumed,
                        }),
                        escape: true,
                    }),
                })
            );
            offset += step.consumed;
        }
        let tail = b"\x1b[6n";
        assert_eq!(direct.next(tail).capture, ordinary.next(tail).capture);
    }

    #[test]
    fn frost_sgr_borrow_does_not_consume_carried_or_ambiguous_commands() {
        let mut parser = Parser::with_bounded_profile(
            ParserLimits {
                pending_bytes: 32,
                kitty_recovery_bytes: 8,
            },
            ParserProfile::FrostLegacyV1,
        )
        .unwrap();
        let mut fields = [0; 12];
        for code in [
            "31",
            "1:31m",
            "?4m",
            ">4;2m",
            "1;;2m",
            "1;m",
            "1234m",
            "1\x07m",
            "1\x1b[0m",
            "1 m",
            "1;2;3;4;5;6;7;8;9;10;11;12;13m",
        ] {
            let input = format!("\x1b[{code}");
            assert!(parser
                .take_frost_sgr(input.as_bytes(), 0, &mut fields)
                .is_none());
        }
        let complete = b"\x1b[31m";
        assert!(parser.take_frost_sgr(complete, 1, &mut fields).is_none());
        assert_eq!(parser.feed_offset, 0);
        assert!(parser.next(b"\x1b[38;").event.is_none());
        parser.begin_feed();
        assert!(parser.take_frost_sgr(complete, 0, &mut fields).is_none());
        assert_eq!(parser.pending_kind(), PendingKind::Csi);
    }

    #[test]
    fn line_lookahead_matches_the_first_carriage_return() {
        let mut bytes = [0u8; 512];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = if i as u8 == b'\r' { b'\n' } else { i as u8 };
        }
        for len in 0..=bytes.len() {
            assert_eq!(first_carriage_return(&bytes[..len]), None);
            for pos in 0..len {
                let old = bytes[pos];
                bytes[pos] = b'\r';
                assert_eq!(first_carriage_return(&bytes[..len]), Some(pos));
                bytes[pos] = old;
            }
        }
        assert_eq!(first_carriage_return(b"\r\r\r\r\r\r\r\r"), Some(0));
    }

    #[test]
    fn native_han_prefix_preserves_the_last_whole_scalar_and_capture_offset() {
        if !crate::graphemes::is_fixed_wide_ideograph('界') {
            return;
        }
        let limits = ParserLimits {
            pending_bytes: 32,
            kitty_recovery_bytes: 8,
        };
        let bytes = "春夏秋冬\u{fe0f}".as_bytes();
        for profile in [ParserProfile::EmberV1, ParserProfile::FrostLegacyV1] {
            let mut parser = Parser::with_bounded_profile(limits, profile).unwrap();
            parser.begin_feed();
            let mut heads = [' '; 4];
            for input in [
                &bytes[..8],
                b"\xe4\xb8\xff\xe4\xb8\xad\xe4\xb8\xad",
                b"plain text",
            ] {
                assert_eq!(
                    parser.take_native_han_prefix(input, 0, profile, &mut heads, |_| true),
                    0
                );
            }
            assert_eq!(
                parser.take_native_han_prefix(bytes, 0, profile, &mut heads, |_| false),
                0
            );
            let accepted = parser.take_native_han_prefix(bytes, 0, profile, &mut heads, |prefix| {
                assert_eq!(prefix, ['春', '夏', '秋']);
                true
            });
            assert_eq!(accepted, 9);
            let step = parser.next(&bytes[accepted..]);
            assert_eq!(step.event, Some(Event::Print('冬')));
            assert_eq!(step.consumed, 3);
            if profile == ParserProfile::FrostLegacyV1 {
                let Some(CaptureStep {
                    end:
                        Some(CaptureEnd::Complete {
                            token: Some(token),
                            escape: false,
                        }),
                    ..
                }) = step.capture
                else {
                    panic!("missing Frost scalar capture")
                };
                assert_eq!(token.input_range, 9..12);
            }

            // A partial UTF-8 scalar or escape owns its continuation first.
            for carry in [b"\xe4\xb8", b"\x1b["] {
                let mut parser = Parser::with_bounded_profile(limits, profile).unwrap();
                parser.begin_feed();
                let _ = parser.next(carry);
                parser.begin_feed();
                assert_eq!(
                    parser.take_native_han_prefix(bytes, 0, profile, &mut heads, |_| true),
                    0
                );
            }
        }
    }

    #[test]
    fn native_han_prefix_uses_ascii_lookahead_without_consuming_it() {
        if !crate::graphemes::is_fixed_wide_ideograph('界') {
            return;
        }
        let limits = ParserLimits {
            pending_bytes: 32,
            kitty_recovery_bytes: 8,
        };
        for profile in [ParserProfile::EmberV1, ParserProfile::FrostLegacyV1] {
            for byte in 0..=255u8 {
                let mut parser = Parser::with_bounded_profile(limits, profile).unwrap();
                parser.begin_feed();
                let mut input = "路径".as_bytes().to_vec();
                input.push(byte);
                let mut heads = [' '; 3];
                let len = parser.take_native_han_prefix(&input, 0, profile, &mut heads, |run| {
                    assert_eq!(run, ['路', '径']);
                    true
                });
                if !(b' '..=b'~').contains(&byte) {
                    assert_eq!(len, 0, "{profile:?} {byte:?}");
                    assert_eq!(parser.next(&input).event, Some(Event::Print('路')));
                    continue;
                }
                assert_eq!(len, 6);
                let step = parser.next(&input[len..]);
                assert_eq!(step.consumed, 1);
                assert!(
                    matches!(step.event, Some(Event::Ascii(bytes)) if bytes == [byte])
                        || matches!(step.event, Some(Event::Print(ch)) if ch == char::from(byte))
                );
                if profile == ParserProfile::FrostLegacyV1 {
                    let Some(CaptureEnd::Complete {
                        token: Some(token), ..
                    }) = step.capture.and_then(|c| c.end)
                    else {
                        panic!("missing ASCII capture");
                    };
                    assert_eq!(token.input_range, 6..7);
                }
            }

            let mut parser = Parser::with_bounded_profile(limits, profile).unwrap();
            parser.begin_feed();
            let bytes = "春夏秋/".as_bytes();
            let mut heads = [' '; 3];
            // Neither a refused span nor a lookahead at capacity may
            // consume the final head.
            assert_eq!(
                parser.take_native_han_prefix(bytes, 0, profile, &mut heads, |_| false),
                0
            );
            assert_eq!(
                parser.take_native_han_prefix(bytes, 0, profile, &mut heads, |_| true),
                6
            );
            assert_eq!(parser.next(&bytes[6..]).event, Some(Event::Print('秋')));
        }
    }

    #[test]
    fn native_print_consumes_only_whole_ground_tokens() {
        let limits = ParserLimits {
            pending_bytes: 32,
            kitty_recovery_bytes: 8,
        };
        let stream = [
            "aé界𠀀\x1b[31mxy\x1b]0;title\x07".as_bytes(),
            b"\xe0\x80\x80z\xe2\x82B\xf4\x90\x80\x80!",
            b"\x1b[1\n;2Hxy\xc2\x9b2J\x1bPq\x1b\\end",
        ]
        .concat();
        for profile in [ParserProfile::EmberV1, ParserProfile::FrostLegacyV1] {
            for split in 0..=stream.len() {
                let make = || {
                    let mut parser = Parser::with_bounded_profile(limits, profile).unwrap();
                    parser.set_hosted_c1(true);
                    parser
                };
                let (mut fast, mut reference) = (make(), make());
                let mut direct = 0;
                for input in [&stream[..split], b"", &stream[split..]] {
                    fast.begin_feed();
                    reference.begin_feed();
                    let mut at = 0;
                    loop {
                        let bytes = &input[at..];
                        let expected = reference.next(bytes);
                        if let Some(token) = fast.take_native_print(bytes, at, profile) {
                            let (len, event) = match token {
                                NativePrint::Ascii(run) => (run.len(), Event::Ascii(run)),
                                NativePrint::Scalar(ch) => (ch.len_utf8(), Event::Print(ch)),
                            };
                            direct += 1;
                            assert_eq!(len, expected.consumed);
                            assert_eq!(Some(event), expected.event);
                            assert!(!expected.abandoned_apc);
                            if profile == ParserProfile::FrostLegacyV1 {
                                assert_eq!(
                                    expected.capture,
                                    Some(CaptureStep {
                                        started: true,
                                        end: Some(CaptureEnd::Complete {
                                            token: Some(CaptureToken {
                                                prefix: Vec::new(),
                                                input_range: at..at + len
                                            }),
                                            escape: false
                                        })
                                    })
                                );
                            }
                        } else {
                            let step = fast.next(bytes);
                            assert_eq!(step.consumed, expected.consumed);
                            assert_eq!(step.event, expected.event);
                            assert_eq!(step.capture, expected.capture);
                        }
                        at += expected.consumed;
                        assert_eq!(fast.feed_offset, reference.feed_offset);
                        if expected.event.is_none() {
                            break;
                        }
                    }
                }
                assert!(direct > 0);
            }
        }
    }

    #[test]
    fn intermediate_buffer_survives_plain_and_fragmented_csi() {
        let limits = ParserLimits {
            pending_bytes: 128,
            kitty_recovery_bytes: 32,
        };
        for profile in [ParserProfile::EmberV1, ParserProfile::FrostLegacyV1] {
            let mut parser = Parser::with_bounded_profile(limits, profile).unwrap();
            let mut allocation = None;
            for (input, expected) in [
                (b"\x1b[?2026$p".as_slice(), b"$".as_slice()),
                (b"\x1b[6n", b""),
                (b"\x1b[2 ", b""),
                (b"q", b" "),
                (b"\x1b[1;2;3;4;1$r", b"$"),
            ] {
                parser.begin_feed();
                let step = parser.next(input);
                assert_eq!(step.consumed, input.len());
                if input.ends_with(b" ") {
                    assert!(step.event.is_none());
                    continue;
                }
                let event = step.event.unwrap();
                let Event::Csi { intermediates, .. } = &event else {
                    panic!("{event:?}")
                };
                assert_eq!(intermediates, expected);
                assert_eq!(
                    *allocation.get_or_insert(intermediates.as_ptr()),
                    intermediates.as_ptr()
                );
                parser.recycle_csi(event);
                assert!(parser.next(b"").event.is_none());
            }
        }
    }

    #[test]
    fn csi_storage_reuse_preserves_fields_and_capture_across_feed_partitions() {
        let bytes = b"\x1b[38;2;215;38;122;48;2;9;16;23mA\x1b[4:3m\x1b[?2026$p\
            \x1b[31\n;48:5:10mB\x1b[1;>3m\x1b[0m\x1b[m\x1b[6n";
        let limits = ParserLimits {
            pending_bytes: 4096,
            kitty_recovery_bytes: 4096,
        };
        for profile in [ParserProfile::EmberV1, ParserProfile::FrostLegacyV1] {
            for split in 0..=bytes.len() {
                let mut ordinary = Parser::with_bounded_profile(limits, profile).unwrap();
                let mut reused = Parser::with_bounded_profile(limits, profile).unwrap();
                for input in [&bytes[..split], &bytes[split..]] {
                    ordinary.begin_feed();
                    reused.begin_feed();
                    let mut at = 0;
                    loop {
                        let expected = ordinary.next(&input[at..]);
                        let actual = reused.next(&input[at..]);
                        assert_eq!(actual.consumed, expected.consumed, "{profile:?}, {split}");
                        assert_eq!(actual.capture, expected.capture, "{profile:?}, {split}");
                        assert_eq!(actual.event, expected.event, "{profile:?}, {split}");
                        assert_eq!(actual.abandoned_apc, expected.abandoned_apc);
                        at += actual.consumed;
                        let Some(event) = actual.event else { break };
                        reused.recycle_csi(event);
                    }
                    assert_eq!(at, input.len());
                }
                assert_eq!(reused.pending_kind(), ordinary.pending_kind());
                assert_eq!(reused.rejected_count(), ordinary.rejected_count());
            }
        }
    }

    #[test]
    fn frost_keeps_encoded_csi_as_text_even_with_raw_c1_enabled() {
        let limits = ParserLimits {
            pending_bytes: 128,
            kitty_recovery_bytes: 32,
        };
        for chunk in [1, 2] {
            let mut parser =
                Parser::with_bounded_profile(limits, ParserProfile::FrostLegacyV1).unwrap();
            parser.set_hosted_c1(true);
            for bytes in b"\xc2\x9b".chunks(chunk) {
                parser.begin_feed();
                let step = parser.next(bytes);
                assert_eq!(step.consumed, bytes.len());
                if bytes == b"\xc2" {
                    assert_eq!(step.event, Some(Event::Boundary));
                } else {
                    assert_eq!(step.event, Some(Event::Print('\u{9b}')));
                }
                assert!(parser.next(&[]).event.is_none());
            }
            assert_eq!(parser.pending_kind(), PendingKind::None);
        }
    }

    #[test]
    fn complete_utf8_scalar_matches_standard_validation() {
        for (leads, width) in [(0xc2..=0xdf, 2), (0xe0..=0xef, 3), (0xf0..=0xf4, 4)] {
            for lead in leads {
                let mut bytes = [lead, 0x80, 0x80, 0x80];
                for mut payload in 0..(1 << (6 * (width - 1))) {
                    for byte in bytes[1..width].iter_mut().rev() {
                        *byte = 0x80 | (payload & 0x3f) as u8;
                        payload >>= 6;
                    }
                    let bytes = &bytes[..width];
                    let expected = std::str::from_utf8(bytes)
                        .ok()
                        .and_then(|text| text.chars().next());
                    assert_eq!(complete_utf8_scalar(bytes), expected, "{bytes:x?}");
                }
                for index in 1..width {
                    // Malformed continuations may be ASCII controls or starts
                    // of later scalars that the incremental decoder must retain.
                    let mut invalid = [lead, 0xa0, 0xa0, 0xa0];
                    for byte in [0x1b, b'X', 0xc2, 0xff] {
                        invalid[index] = byte;
                        assert!(complete_utf8_scalar(&invalid[..width]).is_none());
                    }
                }
            }
        }
    }

    #[test]
    fn string_boundary_scan_matches_scalar_across_words_and_tails() {
        for osc in [false, true] {
            for len in [0, 1, 7, 8, 31, 32, 33, 47, 64] {
                let mut data = vec![0xe1; len];
                assert_eq!(string_boundary_position(&data, osc), None);
                for index in 0..len {
                    for byte in u8::MIN..=u8::MAX {
                        data[index] = byte;
                        let expected = data
                            .iter()
                            .position(|&b| matches!(b, 0x1b | 0x18 | 0x1a) || (osc && b == 7));
                        assert_eq!(string_boundary_position(&data, osc), expected);
                    }
                    data[index] = 0xe1;
                }
            }
            let mut data = [b'a'; 40];
            data[8] = 7;
            data[14] = 0x1b;
            data[30] = 0x18;
            assert_eq!(
                string_boundary_position(&data, osc),
                Some(if osc { 8 } else { 14 })
            );
        }
    }

    #[test]
    fn styled_utf8_tail_certifies_short_sgr_and_crlf() {
        let tail = "\x1b[0m café\x1b[1;38;2;58;59;81m倉庫\r\n";
        assert_eq!(
            hosted_styled_utf8_tail(tail.as_bytes()),
            Some(tail.len() - 2)
        );
        for rejected in [
            b"\x1b[0m\xff\r\n".as_slice(),
            b"\x1b[0m\xc3\r\n",
            b"\x1b[0m\x7f\r\n",
            b"\x1b[4:3mword\r\n",
            b"\x1b[0m\x1b]0;title\x07\r\n",
            b"\x1b[2J\r\n",
            b"\x1b[0mword\r",
        ] {
            assert_eq!(hosted_styled_utf8_tail(rejected), None, "{rejected:?}");
        }
    }

    #[test]
    fn hosted_utf8_leaves_malformed_and_split_scalars_in_the_input() {
        let parser = Parser::with_bounded_profile(
            ParserLimits {
                pending_bytes: 4096,
                kitty_recovery_bytes: 4096,
            },
            ParserProfile::EmberV1,
        )
        .unwrap();
        let prefix = "界👩\u{200d}💻";
        let malformed: &[&[u8]] = &[
            b"\x80",
            b"\xc0\xaf",
            b"\xc2A",
            b"\xe0\x80\x80",
            b"\xed\xa0\x80",
            b"\xf0\x8f\x80\x80",
            b"\xf4\x90\x80\x80",
            b"\xff",
        ];
        for invalid in malformed {
            for end in 1..=invalid.len() {
                let mut input = prefix.as_bytes().to_vec();
                input.extend_from_slice(&invalid[..end]);
                assert_eq!(parser.hosted_utf8_text(&input), Some(prefix));
            }
            let mut input = prefix.as_bytes().to_vec();
            input.extend_from_slice(invalid);
            input.extend_from_slice("界".as_bytes());
            assert_eq!(parser.hosted_utf8_text(&input), Some(prefix));
        }
        for scalar in ["¢", "界", "🥹"] {
            for seen in 1..scalar.len() {
                let mut short = prefix.as_bytes().to_vec();
                short.extend_from_slice(&scalar.as_bytes()[..seen]);
                assert_eq!(parser.hosted_utf8_text(&short), Some(prefix));
                let padding = HOSTED_UTF8_LOOKAHEAD - prefix.len() - "界".len() - seen;
                let capped = format!("{prefix}{}界", "x".repeat(padding));
                let input = format!("{capped}{scalar}end");
                assert_eq!(
                    parser.hosted_utf8_text(input.as_bytes()),
                    Some(capped.as_str())
                );
            }
        }
        assert_eq!(parser.hosted_utf8_text(b"\xf0\x9f\x91"), None);
        assert_eq!(parser.hosted_utf8_text(b"\xed\xa0\x80"), None);
    }

    #[test]
    fn hosted_utf8_validation_matches_scalar_at_both_cutovers() {
        let parser = Parser::with_bounded_profile(
            ParserLimits {
                pending_bytes: 4096,
                kitty_recovery_bytes: 4096,
            },
            ParserProfile::EmberV1,
        )
        .unwrap();
        for width in [61, 62, 63, 64, 65, 66, 94, 95, 96, 97, 98] {
            let mut prefix = "界e\u{301}".as_bytes().to_vec();
            prefix.resize(width, b'x');
            let prefix_text = std::str::from_utf8(&prefix).unwrap();
            assert_eq!(parser.hosted_utf8_text(&prefix), Some(prefix_text));
            for suffix in [
                &b"\xc2"[..],
                &b"\xe7\x95"[..],
                &b"\xed\xa0\x80x"[..],
                &b"\xf4\x90\x80\x80abc"[..],
                &b"\xff\x1b[0m"[..],
                &b"\r\nASCII"[..],
            ] {
                let mut input = prefix.clone();
                input.extend_from_slice(suffix);
                assert_eq!(parser.hosted_utf8_text(&input), Some(prefix_text));
            }
        }
    }

    #[test]
    fn hosted_utf8_cuts_emoji_and_normal_spans_at_their_checked_bounds() {
        let parser = Parser::with_bounded_profile(
            ParserLimits {
                pending_bytes: 4096,
                kitty_recovery_bytes: 4096,
            },
            ParserProfile::EmberV1,
        )
        .unwrap();
        for (first, lookahead) in [("界", 128), ("👩", 256)] {
            let ascii = format!("{first}{}", "x".repeat(lookahead));
            assert_eq!(parser.hosted_utf8_text(ascii.as_bytes()), Some(first));
            for at in [63, 64, 65, 94, 95, 96, 97, 127, 128, 129, 255, 256, 257] {
                let rest = at - first.len();
                let prefix = format!("{first}{}{}", "x".repeat(rest % 3), "界".repeat(rest / 3));
                let mut end = at.min(lookahead);
                while !prefix.is_char_boundary(end) {
                    end -= 1;
                }
                for delimiter in [
                    &b"\x1b[6n"[..],
                    &b"\x00x"[..],
                    &b"\x7fx"[..],
                    &b"\xf0\x8f\x80\x80x"[..],
                    &b"\xf0\x9f\x91"[..],
                    &b"\xed\xa0\x80x"[..],
                ] {
                    let mut input = prefix.as_bytes().to_vec();
                    input.extend_from_slice(delimiter);
                    assert_eq!(
                        parser.hosted_utf8_text(&input),
                        Some(&prefix[..end]),
                        "{first:?} at {at}, {delimiter:?}",
                    );
                }
                for seen in 1..4 {
                    let mut input = prefix.as_bytes().to_vec();
                    input.extend_from_slice(&"🥹".as_bytes()[..seen]);
                    assert_eq!(parser.hosted_utf8_text(&input), Some(&prefix[..end]));
                }
            }
        }
        assert_eq!(parser.hosted_utf8_text(b"\xf0\x9f"), None);
    }

    #[test]
    fn utf8_ground_word_scan_matches_scalar_control_boundary() {
        let mut data = [0xff; 137];
        for alignment in 0..8 {
            for index in alignment..data.len() {
                for byte in u8::MIN..=u8::MAX {
                    data[index] = byte;
                    let bytes = &data[alignment..];
                    let expected = if byte < b' ' || byte == 0x7f {
                        index - alignment
                    } else {
                        bytes.len()
                    };
                    assert_eq!(Parser::utf8_ground_end::<false>(bytes), expected);
                }
                data[index] = 0xff;
            }
        }
        let mut seed = 0xbc290bc5_u32;
        for case in 0..512 {
            for byte in &mut data {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                *byte = (seed >> 18) as u8;
            }
            let bytes = &data[..case % (data.len() + 1)];
            let expected = bytes
                .iter()
                .position(|&byte| byte < b' ' || byte == 0x7f)
                .unwrap_or(bytes.len());
            assert_eq!(Parser::utf8_ground_end::<false>(bytes), expected);
        }
    }

    #[test]
    fn nul_prefix_matches_byte_scan_across_alignment_and_nonzero_values() {
        for offset in 0..8 {
            for len in [0, 1, 7, 8, 9, 15, 16, 17, 63, 64, 65] {
                let mut data = vec![0; offset + len];
                assert_eq!(nul_prefix(&data[offset..]), len);
                for index in 0..len {
                    for byte in 1..=255 {
                        data[offset + index] = byte;
                        assert_eq!(nul_prefix(&data[offset..]), index);
                    }
                    data[offset + index] = 0;
                }
            }
        }
    }

    #[test]
    fn printable_prefix_matches_a_byte_scan_at_every_word_and_tail_offset() {
        for offset in 0..8 {
            for length in (0..=35).chain([47, 48, 49, 63, 64, 65, 79, 80, 81, 95, 96, 97]) {
                let mut storage = [b'x'; 112];
                let bytes = &mut storage[offset..offset + length];
                assert_eq!(printable_ascii_prefix(bytes), length);
                for index in 0..length {
                    for byte in 0..=u8::MAX {
                        bytes[index] = byte;
                        let expected = bytes
                            .iter()
                            .take_while(|&&b| (0x20..=0x7e).contains(&b))
                            .count();
                        assert_eq!(printable_ascii_prefix(bytes), expected);
                    }
                    bytes[index] = b'x';
                }
            }
        }
    }

    #[test]
    fn single_scan_matches_independent_legacy_abort_then_terminator_scans() {
        fn reference(input: &[u8], previous_escape: bool, osc: bool) -> LegacyStringBoundary {
            if let Some((used, restore)) =
                frozen_f243_framing::control_string_abort(input, previous_escape, osc)
            {
                return LegacyStringBoundary::Abort(used, restore);
            }
            if previous_escape && input.first() == Some(&b'\\') {
                return LegacyStringBoundary::End(0, 1, false, true);
            }
            for (i, byte) in input.iter().enumerate() {
                if osc && *byte == 7 {
                    return LegacyStringBoundary::End(i, i + 1, true, false);
                }
                if *byte == 0x1b && input.get(i + 1) == Some(&b'\\') {
                    return LegacyStringBoundary::End(i, i + 2, false, false);
                }
            }
            LegacyStringBoundary::Incomplete
        }
        let alphabet = [0, 7, 0x1b, 0x18, 0x1a, b'\\', b'x', 255];
        for len in 0..=5 {
            for mut code in 0..alphabet.len().pow(len) {
                let mut input = vec![0; len as usize];
                for byte in &mut input {
                    *byte = alphabet[code % alphabet.len()];
                    code /= alphabet.len();
                }
                for previous_escape in [false, true] {
                    for osc in [false, true] {
                        assert_eq!(
                            legacy_string_boundary(&input, previous_escape, osc),
                            reference(&input, previous_escape, osc),
                            "{input:?} previous_escape={previous_escape} osc={osc}"
                        );
                    }
                }
            }
        }
    }

    fn trace(new: &mut Parser, old: &mut frozen_f243::Parser, input: &[u8]) {
        new.begin_feed();
        old.begin_feed();
        let mut at = 0;
        let mut steps = 0;
        loop {
            let a = new.next(&input[at..]);
            let e = old.next(&input[at..]);
            assert_eq!(
                (
                    a.consumed,
                    a.abandoned_apc,
                    format!("{:?}", a.event),
                    format!("{:?}", a.capture)
                ),
                (
                    e.consumed,
                    e.abandoned_apc,
                    format!("{:?}", e.event),
                    format!("{:?}", e.capture)
                ),
                "offset={at} input={input:?}"
            );
            if let (
                Some(Event::Csi {
                    raw_params: actual, ..
                }),
                Some(frozen_f243::Event::Csi {
                    raw_params: expected,
                    ..
                }),
            ) = (&a.event, &e.event)
            {
                assert_eq!(actual, expected, "CSI wire params at offset={at}");
            }
            // Preserve zero-copy complete packet admission as well as the
            // visible event bytes; ordinary carried spans must stay owned.
            assert_eq!(
                matches!(
                    &a.event,
                    Some(Event::String {
                        payload: Cow::Borrowed(_),
                        ..
                    })
                ),
                matches!(
                    &e.event,
                    Some(frozen_f243::Event::String {
                        payload: Cow::Borrowed(_),
                        ..
                    })
                ),
                "packet ownership offset={at} input={input:?}"
            );
            at += a.consumed;
            let done = a.event.is_none();
            assert_eq!(
                format!("{:?}", new.snapshot()),
                format!("{:?}", old.snapshot())
            );
            assert_eq!(new.rejected_count(), old.rejected_count());
            steps += 1;
            assert!(steps <= input.len() * 5 + 32);
            if done {
                break;
            }
        }
        assert_eq!(at, input.len());
    }
    #[test]
    fn optimized_steps_match_independent_f243_parser_at_every_split() {
        let mut inputs = vec![
            [b"e".as_slice(), &[0; 17], "\u{301}Z".as_bytes()].concat(),
            b"\xf0\x9f\0\0X\xc2\0\0Y\xe0\x80\0\0Z".to_vec(),
            b"\x1b[1\0\0;2H\0\0\x1bc\0\0X".to_vec(),
            b"printable ABC xyz\r\n\t\x07\x0e\x0f".to_vec(),
            b"\x1b[;:12:;65536mX\x1b[2\n;4H".to_vec(),
            b"\x1b[?25h\x1b[>4;1f\x1b[?u".to_vec(),
            b"\x1b[m\x1b[K\x1b[A\x1b[3D\x1b[?1048$py".to_vec(),
            b"\x1b[38;2;12;93;255m\x1b[48:2::90:5:111m".to_vec(),
            b"\x1b]0;title\x07x\x1bP$qm\x1b\\Z".to_vec(),
            b"\x1b_Gi=4,m=1;x\x1b\\\x1b_Gi=4;\x18A".to_vec(),
            b"\x1b(0q\x1b(Bz\x1b( % 5\x1bcX".to_vec(),
            b"\xe0\x80A\xf0\x9f\x99\x82\xff\xc2Z".to_vec(),
            b"\x1b]8;;secret\x1b[6n\x07A".to_vec(),
        ];
        for len in [16, 17] {
            inputs.push([b"\x1b[?".as_slice(), &b"0".repeat(len), b"mX"].concat());
        }
        // Exercise both scalar and vector string scans. Every split also
        // checks payload ownership, cancellation and the following token.
        for (len, end) in [
            (15, b"\x07X".as_slice()),
            (31, b"\x1b\\X"),
            (32, b"\x18X"),
            (33, b"\x1b[6n"),
        ] {
            inputs.push([b"\x1b]".as_slice(), &[b'x'; 33][..len], end].concat());
        }
        // Every folded introducer, including prefix-only EOF, terminal and
        // cancelled payloads. The existing matrix also splits after ESC and
        // after the introducer, tests empty feeds, and compares capture/ownership.
        for &introducer in b"]PX^_" {
            for suffix in [b"".as_slice(), b"x\x1b\\Z", b"x\x18Z", b"x\0\0y\x1b\\\0Z"] {
                inputs.push([&[0x1b, introducer], suffix].concat());
            }
        }
        // Cover the entire ESC final range, including the CSI and
        // string introducers that must stay on their separate paths.
        // Embedded C0 has distinct bounded semantics (see below).
        for final_byte in 0x30..=0x7e {
            inputs.push(vec![0x1b, final_byte, b'Z']);
        }
        let all_control_bytes: Vec<_> = (0..=255).collect();
        let mut bounded_control_bytes = all_control_bytes.clone();
        // Complete ESC before the next C0 in the legacy parity vector.
        // Embedded C0 framing has its own bounded conformance tests.
        bounded_control_bytes.insert(usize::from(b'\x1b') + 1, b'7');
        inputs.push(all_control_bytes.clone());
        inputs.push([b"\x1b]0;".as_slice(), &[b'x'; 64], b"\x1b\\ok"].concat());
        for frost in [false, true] {
            for bounded in [false, true] {
                for batching in [false, true] {
                    for inline in [false, true] {
                        for limit in [1, 8, 32] {
                            for input in &inputs {
                                let input = if bounded && input == &all_control_bytes {
                                    &bounded_control_bytes
                                } else {
                                    input
                                };
                                // Bounded G0/G1 SCS now consumes intermediate
                                // designators atomically; its grammar and bounds
                                // are checked independently in parser_conformance.
                                if bounded && !frost && input == b"\x1b(0q\x1b(Bz\x1b( % 5\x1bcX" {
                                    continue;
                                }
                                // Keep the unchanged inputs and legacy
                                // modes against the frozen witness. The
                                // bounded Frost interruption corrections
                                // have independent parser_conformance vectors.
                                if bounded
                                    && frost
                                    && (input == b"\xf0\x9f\0\0X\xc2\0\0Y\xe0\x80\0\0Z"
                                        || input == b"\xe0\x80A\xf0\x9f\x99\x82\xff\xc2Z")
                                {
                                    continue;
                                }
                                for split in 0..=input.len() {
                                    let np = if frost {
                                        ParserProfile::FrostLegacyV1
                                    } else {
                                        ParserProfile::EmberV1
                                    };
                                    let op = if frost {
                                        frozen_f243::ParserProfile::FrostLegacyV1
                                    } else {
                                        frozen_f243::ParserProfile::EmberV1
                                    };
                                    let nl = ParserLimits {
                                        pending_bytes: limit,
                                        kitty_recovery_bytes: 12,
                                    };
                                    let ol = frozen_f243::ParserLimits {
                                        pending_bytes: limit,
                                        kitty_recovery_bytes: 12,
                                    };
                                    let mut n = if bounded {
                                        Parser::with_bounded_profile(nl, np).unwrap()
                                    } else {
                                        Parser::with_profile(nl, np)
                                    };
                                    let mut o = if bounded {
                                        frozen_f243::Parser::with_bounded_profile(ol, op).unwrap()
                                    } else {
                                        frozen_f243::Parser::with_profile(ol, op)
                                    };
                                    n.set_ascii_batching(batching);
                                    o.set_ascii_batching(batching);
                                    if inline {
                                        n.enable_inline_graphics_packets();
                                        o.enable_inline_graphics_packets();
                                    }
                                    let tail: &[u8] = if bounded && frost {
                                        b" A\xe0\x80\x80Z"
                                    } else {
                                        b" A\xe0\x80Z"
                                    };
                                    for chunk in [&input[..split], &input[split..], b"", tail, b""]
                                    {
                                        trace(&mut n, &mut o, chunk);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn reused_short_csi_fields_match_profile_decoder() {
    for profile in [ParserProfile::EmberV1, ParserProfile::FrostLegacyV1] {
        let mut buffers = CsiBuffers {
            raw: Vec::new(),
            intermediates: Vec::new(),
            numbers: Vec::with_capacity(16),
            colon_flags: Vec::with_capacity(16),
        };
        let addresses = (buffers.numbers.as_ptr(), buffers.colon_flags.as_ptr());
        let mut check = |bytes: &str| {
            let mut expected = (Vec::new(), Vec::new());
            decode_csi_fields(bytes.as_bytes(), profile, &mut expected.0, &mut expected.1);
            let (mut numbers, mut flags) = buffers.decode(bytes.as_bytes(), profile);
            assert_eq!(
                (&numbers, &flags),
                (&expected.0, &expected.1),
                "{bytes:?}, {profile:?}"
            );
            assert_eq!((numbers.as_ptr(), flags.as_ptr()), addresses);
            assert_eq!(
                parse_profiled_csi_params(bytes.as_bytes(), profile),
                expected
            );
            numbers.clear();
            flags.clear();
            buffers.numbers = numbers;
            buffers.colon_flags = flags;
        };
        for number in 0..100 {
            check(&number.to_string());
        }
        for left in 0..100 {
            for right in 0..100 {
                check(&format!("{left};{right}"));
            }
        }
        for bytes in [
            "", ";", "1;", ";2", "1:2", "001", "65536", "1;;2", "12;345", "?3", "01;02",
        ] {
            check(bytes);
        }
    }
}

#[cfg(test)]
#[test]
fn csi_parameter_boundary_matches_byte_scan_in_every_lane() {
    let mut bytes = [b'0'; 65];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = b'0' + (i % 12) as u8;
    }
    for len in 0..=bytes.len() {
        let data = &mut bytes[..len];
        assert_eq!(csi_parameter_boundary(data), None);
        for at in 0..len {
            let saved = data[at];
            for value in 0..=u8::MAX {
                data[at] = value;
                let expected = data.iter().position(|b| !(b'0'..=b';').contains(b));
                assert_eq!(csi_parameter_boundary(data), expected, "{len} {at} {value}");
            }
            data[at] = saved;
        }
    }
    for profile in [ParserProfile::EmberV1, ParserProfile::FrostLegacyV1] {
        for n in [15, 16, 17, 63, 64, 65] {
            let input = format!("?{}$pAFTER", "1".repeat(n));
            let result = complete_short_csi(input.as_bytes(), profile, None);
            if n > 64 {
                assert!(result.is_none());
            } else {
                let (consumed, event) = result.unwrap();
                assert_eq!(&input[consumed..], "AFTER");
                assert!(matches!(event, Event::Csi {
                    private_prefix: Some(b'?'), final_byte: b'p', raw_params, intermediates, ..
                } if raw_params.len() == n && intermediates == b"$"));
            }
        }
    }
}
