//! Bounded negative hints for previously searched history. A candidate
//! must have every sampled word at some alignment. Collisions only cause
//! a regular scan. No hint holds the search term or the archive text.
use super::SEARCH_ROWS;
use std::sync::Mutex;

#[cfg(target_arch = "x86_64")]
mod byte_set_avx2;

const SLOTS: usize = 512;
const PAGE: usize = 16;
type Page = Box<[Entry; PAGE]>;
const WORDS: usize = 16;
const BYTE_WORDS: usize = 256 / u64::BITS as usize;
const FILTER_BITS: usize = WORDS * u64::BITS as usize;
const SUFFIX_BYTES: usize = 16;
// Uniform rows need two tag bytes and a byte set. The remaining 30
// bytes can store fifteen independent 16-bit sets for key/value pairs.
const FIELD_START: usize = 2 + 8 * BYTE_WORDS;
const FIELD_BYTES: usize = SEARCH_ROWS - FIELD_START;
// For proven ASCII windows the upper half of the byte set is unused.
const RUN_BYTES: usize = 128 / 8;
const RUN_START: usize = FIELD_START - RUN_BYTES;
const RUN_LEN: usize = 5;
const _: () = assert!(FIELD_BYTES >= 2 && FIELD_BYTES & 1 == 0 && FIELD_BYTES <= u8::MAX as usize);
// Full coverage includes one Han scalar or a three-letter query. For
// sampled windows keep four-byte words to avoid saturating the filter.
pub(super) const MIN_QUERY: usize = 3;
const SAMPLE_BYTES: usize = 4;
pub(super) const INDEXED_ROWS: usize = SEARCH_ROWS * SLOTS;

// A shared log prefix can be much longer than eight bytes. Check the whole
// literal without walking it again for each window or retaining it in the index.
pub(super) struct QueryBytes {
    bits: [u64; BYTE_WORDS],
    field: Option<(u8, u8)>,
    letter_key: bool,
    letters: u128,
    field_mask: u128,
}

impl QueryBytes {
    pub(super) fn new(query: &[u8]) -> Self {
        let mut required = [0; BYTE_WORDS];
        for &byte in query {
            required[usize::from(byte / 64)] |= 1u64 << (byte % 64);
        }
        // Probe one field per window, even when the query contains many.
        let field = query.windows(7).find(|word| matches!(word[3], b'=' | b':'));
        Self {
            bits: required,
            // Share the mask between uppercase pairs and longer numeric
            // values. A three-digit field prefix alone often matches many
            // sequential IDs. As with other fields, require a full key
            // suffix, since a separator in the first three bytes of the
            // window has no field entry.
            field_mask: query
                .windows(2)
                .find(|w| w.iter().all(u8::is_ascii_uppercase))
                .map_or(0, |w| 1u128 << pair_position(w))
                | query
                    .windows(9)
                    .filter(|w| matches!(w[3], b'=' | b':'))
                    .map(|w| number_bit(&w[4..]))
                    .find(|&bit| bit != 0)
                    .unwrap_or(0),
            // A random window may collide on one run. Combine up to
            // three probes once, then check one mask per window.
            letters: query
                .windows(RUN_LEN)
                .filter(|w| letter_run(w))
                .take(3)
                .map(run_position)
                .fold(0, |acc, (i, bit)| acc | (u128::from(bit) << (8 * i))),
            letter_key: field.is_some_and(|w| same_case(&w[..3])),
            field: field.map(field_position),
        }
    }

    fn non_ascii(&self) -> bool {
        self.bits[2] | self.bits[3] != 0
    }
}

// Disjoint samples often saturate on high-entropy ASCII data. Five
// letters in the same case are common in search terms but much rarer
// in random printable text. Four letters followed by a separator
// also cover short field names without needing any value bytes.
fn letter_run(bytes: &[u8]) -> bool {
    same_case(bytes) || (matches!(bytes[4], b'=' | b':') && same_case(&bytes[..4]))
}

fn same_case(bytes: &[u8]) -> bool {
    bytes.iter().all(u8::is_ascii_lowercase) || bytes.iter().all(u8::is_ascii_uppercase)
}

fn pair_position(bytes: &[u8]) -> u8 {
    let key = u32::from(u16::from_le_bytes(bytes.try_into().unwrap()));
    (Entry::word_index(key) % (8 * RUN_BYTES)) as u8
}

fn number_bit(digits: &[u8]) -> u128 {
    let word = u32::from_le_bytes(digits[1..].try_into().unwrap());
    // Check four trailing digits together. After XOR with '0', each
    // digit is 0..=9, so adding six cannot reach its high nibble or
    // carry. The first invalid byte must set a high bit before or
    // after the addition, regardless of any later carries.
    let n = word ^ 0x3030_3030;
    let valid = digits[0].is_ascii_digit() & ((n | n.wrapping_add(0x0606_0606)) & 0xf0f0_f0f0 == 0);
    let key = word ^ u32::from(digits[0]);
    u128::from(valid) << (Entry::word_index(key) % (8 * RUN_BYTES))
}

fn run_position(word: &[u8]) -> (u8, u8) {
    let key = u32::from_le_bytes(word[..4].try_into().unwrap()) ^ u32::from(word[4]);
    let index = Entry::word_index(key) % (8 * RUN_BYTES);
    ((index / 8) as u8, 1 << (index % 8))
}

// Disjoint four-byte samples can miss a differing last byte. Also index
// three bytes on either side of ':' and '=' at every alignment. Hash the
// key suffix first so diverse values fill only their own bucket. Aliases
// can only trigger a regular scan, including inside UTF-8 sequences.
fn field_bucket(key: u32) -> usize {
    Entry::word_index(key) * (FIELD_BYTES / 2) / FILTER_BITS
}

fn field_index(value: u32) -> usize {
    Entry::word_index(value) * 16 / FILTER_BITS
}

fn field_position(word: &[u8]) -> (u8, u8) {
    let key = u32::from_le_bytes(word[..4].try_into().unwrap());
    let value = u32::from_le_bytes(word[3..].try_into().unwrap());
    let bucket = field_bucket(key);
    let bit = field_index(value);
    ((2 * bucket + bit / 8) as u8, 1 << (bit % 8))
}

// A shifted range may straddle adjacent visits. Count the exact bytes
// contributed by each physical row, including its hard line break. A
// pending soft-wrap space can be discarded by a later hard break. Disable
// shifted reuse for those windows and for row lengths outside 1..=255.
#[derive(Clone, Copy)]
pub(crate) struct RowWidths([u8; SEARCH_ROWS]);
impl Default for RowWidths {
    fn default() -> Self {
        Self([0; SEARCH_ROWS])
    }
}

impl RowWidths {
    pub(crate) fn record(&mut self, row: usize, bytes: usize, pending: usize) {
        self.0[row] = if pending == 0 {
            u8::try_from(bytes).unwrap_or(0)
        } else {
            0
        };
    }

    fn shiftable(&self) -> bool {
        self.0[0] != 0
    }

    // A shiftable table has no zero widths. For uniform rows use a
    // zero second width as a tag, retaining the common width in byte 0.
    // The following 32 bytes can then hold a byte set without folding
    // the word index or keeping a copy of the source text.
    fn packed(&self) -> bool {
        self.shiftable() && self.0[1] == 0
    }

    fn store_if_uniform(&mut self, collect: impl FnOnce() -> [u64; BYTE_WORDS]) -> bool {
        if !self.shiftable() || !self.0.iter().all(|&n| n == self.0[0]) {
            return false;
        }
        self.0[1] = 0;
        // Without a field index every possible field must stay eligible.
        self.0[FIELD_START..].fill(u8::MAX);
        for (dst, word) in self.0[2..FIELD_START].chunks_exact_mut(8).zip(collect()) {
            dst.copy_from_slice(&word.to_le_bytes());
        }
        true
    }

    // Both separators are in the first word of the packed byte set.
    // Skip the second pass entirely on plain text without either byte.
    #[cfg(target_arch = "x86_64")]
    fn has_separator(&self) -> bool {
        let seen = u64::from_le_bytes(self.0[2..10].try_into().unwrap());
        seen & ((1 << b'=') | (1 << b':')) != 0
    }

    // An already narrow alphabet (such as hex-encoded IDs) is cheap
    // to filter by missing bytes. Only consider the extra pass when
    // over half the ASCII alphabet has been seen.
    #[cfg(target_arch = "x86_64")]
    fn diverse_ascii(&self) -> bool {
        u128::from_le_bytes(self.0[2..RUN_START].try_into().unwrap()).count_ones() > 64
    }

    fn missing_byte_or_field(&self, required: &QueryBytes, letter_keys_only: bool) -> bool {
        if !self.packed() {
            return false;
        }
        // The combined pass ignores punctuation without a three-letter
        // key suffix. Such a query cannot use its field bits.
        if let Some((index, bit)) = required
            .field
            .filter(|_| !letter_keys_only || required.letter_key)
        {
            if self.0[FIELD_START + usize::from(index)] & bit == 0 {
                return true;
            }
        }
        self.0[2..FIELD_START]
            .chunks_exact(8)
            .zip(required.bits)
            .any(|(bytes, mask)| {
                let seen = u64::from_le_bytes(bytes.try_into().unwrap());
                mask & !seen != 0
            })
    }

    fn prefix(&self, count: usize) -> usize {
        if self.packed() {
            return count * usize::from(self.0[0]);
        }
        self.0[..count].iter().map(|&n| usize::from(n)).sum()
    }
}

// A three-byte query can be a single UTF-8 scalar or three ASCII
// characters. Keep byte evidence beside the trigrams on repeated rows.
// Other windows can start with the cheaper byte filter and upgrade when
// the same bytes turn up in a different order.
#[derive(Clone, Copy, PartialEq, Eq)]
enum IndexFor {
    Short,
    ThreeBytes,
    Longer,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Coverage {
    #[default]
    ShortBytes,
    Sampled,
    SampledAscii,
    SampledAsciiRuns,
    SampledAsciiFields,
    SampledWithShortBytes,
    Full,
    FullWithShortBytes,
}

impl Coverage {
    fn sampled(self) -> bool {
        matches!(
            self,
            Self::Sampled
                | Self::SampledAscii
                | Self::SampledAsciiRuns
                | Self::SampledAsciiFields
                | Self::SampledWithShortBytes
        )
    }

    fn has_bytes(self) -> bool {
        matches!(
            self,
            Self::ShortBytes | Self::SampledWithShortBytes | Self::FullWithShortBytes
        )
    }
}

#[derive(Clone, Copy, Default)]
struct Entry {
    end: u64,
    bytes: u32,
    following: bool,
    hard_end: bool,
    edges: u8,
    coverage: Coverage,
    bits: [u64; WORDS],
    widths: RowWidths,
}
const _: () = assert!(SLOTS * size_of::<Entry>() <= 104 * 1024);

impl Entry {
    #[inline]
    fn position(bytes: &[u8]) -> (usize, u64) {
        let word = match bytes {
            [a, b, c] => u32::from_le_bytes([*a, *b, *c, 0]),
            _ => u32::from_le_bytes(bytes.try_into().unwrap()),
        };
        let index = Self::word_index(word);
        (index / 64, 1u64 << (index % 64))
    }

    #[inline]
    fn word_index(word: u32) -> usize {
        (word.wrapping_mul(0x9e37_79b1) >> 22) as usize
    }

    #[inline]
    fn nibble(byte: u8) -> u8 {
        byte.wrapping_mul(0x9d) >> 4
    }

    fn build(
        end: u64,
        following: bool,
        text: &str,
        mut widths: RowWidths,
        plan: IndexFor,
    ) -> Option<Self> {
        // Mark the whole table as unusable on the first missing width.
        if widths.0.contains(&0) {
            widths.0[0] = 0;
        }
        let slice = text.as_bytes();
        let edges = if let [first, ..] = slice {
            Self::nibble(*first) | (Self::nibble(slice[slice.len() - 1]) << 4)
        } else {
            0
        };
        let mut entry = Self {
            end,
            bytes: text.len().try_into().ok()?,
            following,
            hard_end: text.ends_with('\n'),
            edges,
            widths,
            ..Self::default()
        };
        if plan == IndexFor::Short {
            // A one- or two-byte miss does not need a trigram index.
            entry.index_short_bytes(slice);
            return Some(entry);
        }
        // Repeated log lines benefit from full coverage without hashing
        // their identical suffixes again. Small windows and mixed UTF-8
        // are cheap to index relative to a second trip through the codec.
        if widths.shiftable() && Self::repeated_rows(slice, &widths) {
            if plan == IndexFor::ThreeBytes {
                entry.index_rows::<true>(slice);
            } else {
                entry.index_rows::<false>(slice);
            }
            return Some(entry);
        }
        if plan == IndexFor::ThreeBytes {
            entry.index_short_bytes(slice);
            return Some(entry);
        }
        if slice.len() >= FILTER_BITS && slice.is_ascii() {
            // We already check the alphabet to pick the index strategy.
            // Keep that proof even if the sampled bits become saturated.
            entry.coverage = Coverage::SampledAscii;
        } else if slice.len() < FILTER_BITS * 8 {
            entry.refine(text);
            return Some(entry);
        } else {
            entry.coverage = Coverage::Sampled;
        }
        // For long or high-entropy rows sample one disjoint word at a
        // time. Overlapping words could fill the signature on the first scan.
        entry.bits = Self::sample_words(slice);
        Some(entry)
    }

    fn sample_words(text: &[u8]) -> [u64; WORDS] {
        // Mark one byte per hash slot while sampling. Independent stores
        // avoid serial read/modify/write operations on the same bitmap word.
        // Only the packed bitmap survives this call.
        let mut flags = [0u8; FILTER_BITS];
        for bytes in text.chunks_exact(SAMPLE_BYTES) {
            let word = u32::from_le_bytes(bytes.try_into().unwrap());
            flags[Self::word_index(word)] = 1;
        }
        Self::pack_bytes(&flags)
    }

    // Sampling only chooses a construction strategy. Every suffix used
    // below is compared byte for byte with an already indexed region.
    fn repeated_rows(text: &[u8], widths: &RowWidths) -> bool {
        let mut tails = [0usize; 16];
        let mut end = 0;
        for &n in &widths.0[..12] {
            end += usize::from(n);
            if usize::from(n) >= SUFFIX_BYTES {
                let key = Self::suffix_key(text, end);
                let earlier = std::mem::replace(&mut tails[key], end);
                if earlier != 0
                    && text[end - SUFFIX_BYTES..end] == text[earlier - SUFFIX_BYTES..earlier]
                {
                    return true;
                }
            }
        }
        false
    }

    #[inline]
    fn suffix_key(text: &[u8], end: usize) -> usize {
        usize::from((text[end - 4] ^ text[end - 8]) & 15)
    }

    fn index_rows<const INCLUDE_BYTES: bool>(&mut self, text: &[u8]) {
        let mut flags = [0u8; 256];
        let mut trigrams = [0u8; FILTER_BITS];
        self.coverage = Coverage::Full;
        // If the first row repeats byte-for-byte, its bytes and two
        // bytes of overlap cover every trigram, including the joins.
        let width = usize::from(self.widths.0[0]);
        if text[width..] == text[..text.len() - width] {
            let prefix = &text[..width + MIN_QUERY - 1];
            Self::mark_trigrams(&mut trigrams, prefix);
            self.bits = Self::pack_bytes(&trigrams);
            if INCLUDE_BYTES {
                self.index_short_bytes(prefix);
            }
            return;
        }
        // Widths are exact u8 counts here. Compact offsets let distinct
        // row lengths reuse separate slots when their suffix hashes collide.
        const _: () = assert!(SEARCH_ROWS * u8::MAX as usize <= u16::MAX as usize);
        let mut tails = [0u16; 64];
        let mut start: usize = 0;
        for width in self.widths.0 {
            let end = start + usize::from(width);
            let mut until = end;
            if usize::from(width) >= SUFFIX_BYTES {
                let key = 4 * Self::suffix_key(text, end) + usize::from(width & 3);
                let mut old = usize::from(std::mem::replace(&mut tails[key], end as u16));
                while until >= start + SUFFIX_BYTES
                    && old >= SUFFIX_BYTES
                    && text[until - SUFFIX_BYTES..until] == text[old - SUFFIX_BYTES..old]
                {
                    until -= SUFFIX_BYTES;
                    old -= SUFFIX_BYTES;
                }
            }
            // Assign every three-byte word to the row containing its final
            // byte. Only words wholly inside an earlier identical suffix
            // are redundant. Retain two bytes on each side of the change.
            let first = start.saturating_sub(MIN_QUERY - 1);
            let chunk = &text[first..(until + MIN_QUERY - 1).min(end)];
            Self::mark_trigrams(&mut trigrams, chunk);
            if INCLUDE_BYTES {
                // Every skipped suffix byte occurred in a prior row too.
                Self::mark_bytes(&mut flags, chunk);
            }
            start = end;
        }
        debug_assert_eq!(start, text.len());
        self.bits = Self::pack_bytes(&trigrams);
        if INCLUDE_BYTES {
            self.install_bytes(Self::pack_bytes(&flags));
        }
    }

    fn refine(&mut self, text: &str) {
        // The old samples use a different word size. The exact byte set
        // remains valid when switching from samples to trigrams.
        if matches!(
            self.coverage,
            Coverage::SampledAsciiFields | Coverage::SampledAsciiRuns
        ) {
            // Restore the upper half of the ASCII byte set. Only the
            // letter-run scan restricted which fields were collected.
            self.widths.0[RUN_START..FIELD_START].fill(0);
            if self.coverage == Coverage::SampledAsciiRuns {
                self.widths.0[FIELD_START..].fill(u8::MAX);
            }
        }
        let seen = (self.coverage == Coverage::SampledWithShortBytes)
            .then(|| self.bits[..BYTE_WORDS].try_into().unwrap());
        self.coverage = Coverage::Full;
        let mut trigrams = [0u8; FILTER_BITS];
        Self::mark_trigrams(&mut trigrams, text.as_bytes());
        self.bits = Self::pack_bytes(&trigrams);
        if let Some(seen) = seen {
            self.install_bytes(seen);
        }
    }

    // One four-byte load contains two adjacent three-byte words. Advance
    // by two, keeping the overlap even when it falls inside a UTF-8 scalar.
    #[inline]
    fn mark_trigrams(flags: &mut [u8; FILTER_BITS], mut text: &[u8]) {
        while let Some(block) = text.first_chunk::<4>() {
            let pair = u32::from_le_bytes(*block);
            for word in [pair & 0x00ff_ffff, pair >> 8] {
                flags[Self::word_index(word)] = 1;
            }
            text = &text[2..];
        }
        if let [a, b, c] = text {
            flags[Self::word_index(u32::from_le_bytes([*a, *b, *c, 0]))] = 1;
        }
    }

    // Marking one byte at a time avoids a read/modify/write chain when
    // many adjacent characters land in the same word of the bitmap.
    fn mark_bytes(flags: &mut [u8; 256], text: &[u8]) {
        for &byte in text {
            flags[usize::from(byte)] = 1;
        }
    }

    fn collect_bytes(text: &[u8]) -> [u64; BYTE_WORDS] {
        // A small window can spend more time building the lookup tables
        // than it saves on duplicate bytes.
        #[cfg(target_arch = "x86_64")]
        if text.len() >= 4096 && is_x86_feature_detected!("avx2") {
            // SAFETY: The CPU check above covers all vector instructions.
            return unsafe { byte_set_avx2::collect(text) };
        }
        let mut flags = [0u8; 256];
        Self::mark_bytes(&mut flags, text);
        Self::pack_bytes(&flags)
    }

    fn index_short_bytes(&mut self, text: &[u8]) {
        self.install_bytes(Self::collect_bytes(text));
    }

    fn pack_bytes<const N: usize>(flags: &[u8]) -> [u64; N] {
        debug_assert_eq!(flags.len(), N * u64::BITS as usize);
        #[cfg(target_arch = "x86_64")]
        if is_x86_feature_detected!("avx2") {
            // SAFETY: CPU support is checked above and the input contains one byte per bit.
            return unsafe { byte_set_avx2::pack_bytes(flags) };
        }
        let mut seen = [0u64; N];
        for (out, bytes) in seen.iter_mut().zip(flags.chunks_exact(64)) {
            for (i, chunk) in bytes.chunks_exact(8).enumerate() {
                // The input bytes are 0 or 1. In the high byte of this
                // product, bit i is exactly the low bit of input byte i.
                let input = u64::from_le_bytes(chunk.try_into().unwrap());
                *out |= (input.wrapping_mul(0x0102_0408_1020_4080) >> 56) << (i * 8);
            }
        }
        seen
    }

    // Reserve four of the existing words, folding their samples or trigrams
    // into the last four. Extra collisions can only cause a regular scan.
    fn install_bytes(&mut self, seen: [u64; BYTE_WORDS]) {
        if !self.coverage.has_bytes() {
            for i in 0..BYTE_WORDS {
                self.bits[WORDS - BYTE_WORDS + i] |= self.bits[i];
            }
            self.coverage = if self.coverage == Coverage::Full {
                Coverage::FullWithShortBytes
            } else {
                Coverage::SampledWithShortBytes
            };
        }
        self.bits[..BYTE_WORDS].copy_from_slice(&seen);
    }

    fn dense(&self) -> bool {
        self.bits.iter().map(|n| n.count_ones()).sum::<u32>() >= (FILTER_BITS / 2) as u32
    }

    fn missing_literal(&self, query: &[u8], required: &QueryBytes) -> bool {
        if matches!(
            self.coverage,
            Coverage::SampledAsciiRuns | Coverage::SampledAsciiFields
        ) {
            let seen =
                u128::from_le_bytes(self.widths.0[RUN_START..FIELD_START].try_into().unwrap());
            let wanted = if self.coverage == Coverage::SampledAsciiRuns {
                required.letters
            } else {
                required.field_mask
            };
            if wanted & !seen != 0 {
                return true;
            }
        }
        if matches!(
            self.coverage,
            Coverage::SampledAscii | Coverage::SampledAsciiRuns | Coverage::SampledAsciiFields
        ) && required.non_ascii()
        {
            return true;
        }
        if self
            .widths
            .missing_byte_or_field(required, self.coverage == Coverage::SampledAsciiRuns)
        {
            return true;
        }
        if self.coverage.has_bytes()
            && self
                .bits
                .iter()
                .zip(required.bits)
                .any(|(&seen, mask)| mask & !seen != 0)
        {
            return true;
        }
        if query.len() < MIN_QUERY || self.coverage == Coverage::ShortBytes {
            return false;
        }
        let absent = |bytes: &[u8]| {
            let (word, bit) = Self::position(bytes);
            let word = if self.coverage.has_bytes() && word < BYTE_WORDS {
                word + WORDS - BYTE_WORDS
            } else {
                word
            };
            self.bits[word] & bit == 0
        };
        if matches!(self.coverage, Coverage::Full | Coverage::FullWithShortBytes) {
            query.windows(MIN_QUERY).any(absent)
        } else {
            // A match must supply all complete words in at least one
            // phase. An empty phase never proves absence for a short query.
            (0..SAMPLE_BYTES).all(|phase| query[phase..].chunks_exact(SAMPLE_BYTES).any(absent))
        }
    }

    fn excludes_literal(
        &self,
        query: &[u8],
        required: &QueryBytes,
        newer: &[u8],
        adjacent: Option<&Self>,
        wraps: impl FnOnce() -> bool,
    ) -> bool {
        let missing = self.missing_literal(query, required)
            && adjacent.is_none_or(|b| {
                // A match touching both old windows necessarily contains
                // the pair at their join. Keep only a nibble of each hash.
                let pair = (self.edges & 0xf0) | (b.edges & 15);
                (self.hard_end
                    || !query
                        .windows(2)
                        .any(|q| (Self::nibble(q[0]) << 4) | Self::nibble(q[1]) == pair))
                    && b.missing_literal(query, required)
            });
        if !missing {
            return false;
        }
        // Queries cannot contain a line break. At a soft boundary a match
        // can still use any nonempty prefix of the following window.
        // A shifted end falls inside the second entry. Check its actual
        // wrap flag only when a suffix could continue into the newer rows.
        // Reject a different first byte before comparing a whole suffix.
        (self.hard_end && adjacent.is_none())
            || !(1..=newer.len().min(query.len() - 1))
                .any(|len| query[query.len() - len] == newer[0] && query.ends_with(&newer[..len]))
            || (adjacent.is_some() && !wraps())
    }
}

/// Absolute coordinates survive appends and retire on eviction or backfill.
/// The row count is always SEARCH_ROWS. Appending a following hard break
/// changes the searchable length, so it is part of the key as well.
#[derive(Default)]
pub(crate) struct WindowHints(Mutex<Vec<Option<Page>>>);

impl WindowHints {
    #[inline]
    fn slot(end: u64) -> (usize, usize) {
        let index = (end / SEARCH_ROWS as u64) as usize % SLOTS;
        (index / PAGE, index % PAGE)
    }

    pub(super) fn excluded_window_bytes(
        &self,
        end: u64,
        following: bool,
        cap: usize,
        (query, required): (&str, &QueryBytes),
        newer: &str,
        wraps: impl FnOnce() -> bool,
    ) -> Option<usize> {
        let entries = self.0.try_lock().ok()?;
        let lookup = |end: u64| {
            let (page, slot) = Self::slot(end);
            Some(&entries.get(page)?.as_ref()?[slot])
        };
        let slot = lookup(end);
        let (entry, second, bytes) = match slot {
            Some(entry) if entry.end == end && entry.following == following => {
                (entry, None, entry.bytes as usize)
            }
            _ if following => {
                // After an append the same scan intersects two adjacent source
                // windows. Check any match straddling the join separately.
                // Row charges come from
                // the requested suffix of the first and prefix of the second.
                let (a, b) = match slot {
                    Some(a) if a.end < end => (a, lookup(end.checked_add(SEARCH_ROWS as u64)?)?),
                    Some(b) => (lookup(end.checked_sub(SEARCH_ROWS as u64)?)?, b),
                    None => return None,
                };
                if !a.widths.shiftable()
                    || !b.widths.shiftable()
                    || !a.following
                    || b.end.checked_sub(a.end) != Some(SEARCH_ROWS as u64)
                    || !(a.end..b.end).contains(&end)
                {
                    return None;
                }
                let split = (end - a.end) as usize;
                let bytes = a.bytes as usize - a.widths.prefix(split) + b.widths.prefix(split);
                (a, Some(b), bytes)
            }
            _ => return None,
        };
        if bytes > cap || bytes < query.len() - 1 {
            return None;
        }
        entry
            .excludes_literal(query.as_bytes(), required, newer.as_bytes(), second, wraps)
            .then_some(bytes)
    }

    pub(super) fn remember(
        &self,
        end: u64,
        following: bool,
        text: &str,
        widths: RowWidths,
        query_len: usize,
    ) {
        let short = query_len < MIN_QUERY;
        let Ok(mut entries) = self.0.try_lock() else {
            return;
        };
        // Keep a short or cancelled search cheap even when a terminal
        // has a deep history. Only visited pages need any signatures.
        if entries.is_empty() {
            entries.resize_with(SLOTS / PAGE, || None);
        }
        let (page, index) = Self::slot(end);
        let slot =
            &mut entries[page].get_or_insert_with(|| Box::new([Entry::default(); PAGE]))[index];
        // A later longer query can replace a byte-only entry.
        let same_window = slot.end == end && slot.following == following;
        if same_window && (short || slot.coverage != Coverage::ShortBytes) {
            // A sampled window that needed a second complete scan can
            // cover every query alignment while its filter is still sparse.
            if slot.coverage.sampled() && !slot.dense() {
                slot.refine(text);
            }
            // Even a dense sample can reject a missing byte on the next
            // short query. Reuse the just-scanned text to capture that set.
            if query_len <= MIN_QUERY && !slot.coverage.has_bytes() && !slot.widths.packed() {
                slot.index_short_bytes(text.as_bytes());
            }
            return;
        }
        // Preserve neighbors across a small append. Replacing a slot at
        // every offset would lose the next pair of adjacent proofs.
        if slot.end == end || slot.end.abs_diff(end) >= SEARCH_ROWS as u64 {
            let plan = if short {
                IndexFor::Short
            } else if query_len == MIN_QUERY && !same_window {
                IndexFor::ThreeBytes
            } else {
                IndexFor::Longer
            };
            if let Some(mut entry) = Entry::build(end, following, text, widths, plan) {
                // A second visit here upgrades a byte-only entry. Retain
                // the exact byte information without reading the text again.
                if same_window {
                    debug_assert!(slot.coverage == Coverage::ShortBytes);
                    let seen = slot.bits[..BYTE_WORDS].try_into().unwrap();
                    if !entry.widths.store_if_uniform(|| seen) {
                        entry.install_bytes(seen);
                    }
                } else if entry.coverage.sampled() && text.len() >= FILTER_BITS * SAMPLE_BYTES {
                    // Keep all sample bits on dense windows. Collect bytes
                    // early only when the widths leave room for a second index.
                    entry
                        .widths
                        .store_if_uniform(|| Entry::collect_bytes(text.as_bytes()));
                }
                #[cfg(target_arch = "x86_64")]
                if entry.coverage == Coverage::SampledAscii
                    && entry.widths.packed()
                    && entry.widths.diverse_ascii()
                    && entry.dense()
                    && is_x86_feature_detected!("avx2")
                {
                    // SAFETY: the CPU check covers all vector instructions.
                    let (runs, fields) =
                        unsafe { byte_set_avx2::letter_runs_and_fields(text.as_bytes()) };
                    entry.widths.0[RUN_START..FIELD_START].copy_from_slice(&runs);
                    entry.widths.0[FIELD_START..].copy_from_slice(&fields);
                    entry.coverage = Coverage::SampledAsciiRuns;
                } else if entry.widths.packed()
                    && text.len() >= FILTER_BITS * SAMPLE_BYTES
                    && entry.widths.has_separator()
                    && is_x86_feature_detected!("avx2")
                {
                    // SAFETY: the host supports AVX2, and the window has
                    // enough bytes for complete seven-byte fields.
                    let (fields, mask) = unsafe { byte_set_avx2::field_words(text.as_bytes()) };
                    // Only sampled ASCII has a spare half of its byte set.
                    // Skip empty and saturated masks on ordinary windows.
                    if entry.coverage == Coverage::SampledAscii && mask != u128::MAX && mask != 0 {
                        entry.widths.0[RUN_START..FIELD_START].copy_from_slice(&mask.to_le_bytes());
                        entry.coverage = Coverage::SampledAsciiFields;
                    }
                    entry.widths.0[FIELD_START..].copy_from_slice(&fields);
                }
                *slot = entry;
            }
        }
    }

    pub(crate) fn clear(&mut self) {
        *self.0.get_mut().unwrap_or_else(|error| error.into_inner()) = Vec::new();
    }
}

#[cfg(test)]
mod tests;
