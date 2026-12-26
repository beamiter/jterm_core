//! Bounded negative hints for previously searched history. A candidate
//! must have every sampled word at some alignment. Collisions only cause
//! a regular scan. No hint holds the search term or the archive text.
use super::SEARCH_ROWS;
use std::sync::Mutex;

const SLOTS: usize = 512;
const PAGE: usize = 16;
type Page = Box<[Entry; PAGE]>;
const WORDS: usize = 16;
const FILTER_BITS: usize = WORDS * u64::BITS as usize;
const SUFFIX_BYTES: usize = 16;
// Full coverage includes one Han scalar or a three-letter query. For
// sampled windows keep four-byte words to avoid saturating the filter.
pub(super) const MIN_QUERY: usize = 3;
const SAMPLE_BYTES: usize = 4;
pub(super) const INDEXED_ROWS: usize = SEARCH_ROWS * SLOTS;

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

    fn prefix(&self, count: usize) -> usize {
        self.0[..count].iter().map(|&n| usize::from(n)).sum()
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Coverage {
    #[default]
    Sampled,
    SampledAscii,
    Full,
    ShortBytes,
    FullWithShortBytes,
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
        Self::word_position(word)
    }

    #[inline]
    fn word_position(word: u32) -> (usize, u64) {
        let index = (word.wrapping_mul(0x9e37_79b1) >> 22) as usize;
        (index / 64, 1u64 << (index % 64))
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
        short: bool,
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
        if short {
            // A one- or two-byte miss does not need a trigram index.
            entry.index_short_bytes(slice);
            return Some(entry);
        }
        // Repeated log lines benefit from full coverage without hashing
        // their identical suffixes again. Small windows and mixed UTF-8
        // are cheap to index relative to a second trip through the codec.
        if widths.shiftable() && Self::repeated_rows(slice, &widths) {
            entry.index_rows(slice);
            return Some(entry);
        }
        if slice.len() >= FILTER_BITS && slice.is_ascii() {
            // We already check the alphabet to pick the index strategy.
            // Keep that proof even if the sampled bits become saturated.
            entry.coverage = Coverage::SampledAscii;
        } else if slice.len() < FILTER_BITS * 8 {
            entry.refine(text);
            return Some(entry);
        }
        // For long or high-entropy rows sample one disjoint word at a
        // time. Overlapping words could fill the signature on the first scan.
        for bytes in slice.chunks_exact(SAMPLE_BYTES) {
            let (word, bit) = Self::position(bytes);
            entry.bits[word] |= bit;
        }
        Some(entry)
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

    fn index_rows(&mut self, text: &[u8]) {
        self.coverage = Coverage::Full;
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
            self.index_trigrams(&text[first..(until + MIN_QUERY - 1).min(end)]);
            start = end;
        }
        debug_assert_eq!(start, text.len());
    }

    fn refine(&mut self, text: &str) {
        // The old samples use a different word size.
        self.bits.fill(0);
        self.coverage = Coverage::Full;
        self.index_trigrams(text.as_bytes());
    }

    // One four-byte load contains two adjacent three-byte words. Advance
    // by two, keeping the overlap even when it falls inside a UTF-8 scalar.
    #[inline]
    fn index_trigrams(&mut self, mut text: &[u8]) {
        while let Some(block) = text.first_chunk::<4>() {
            let pair = u32::from_le_bytes(*block);
            for word in [pair & 0x00ff_ffff, pair >> 8] {
                let (slot, bit) = Self::word_position(word);
                self.bits[slot] |= bit;
            }
            text = &text[2..];
        }
        if text.len() == MIN_QUERY {
            let (slot, bit) = Self::position(text);
            self.bits[slot] |= bit;
        }
    }

    // Reserve two words for short queries only on demand. Queries exclude
    // controls, so bits 0..32 can store the two-byte UTF-8 leads 0xc2..=0xdf
    // alongside printable ASCII. The second byte still needs a normal scan.
    // Fold any existing trigram bits into the last two words. Collisions
    // can require a scan but cannot discard a possible match.
    fn index_short_bytes(&mut self, text: &[u8]) {
        let mut seen = [0u64; 4];
        for &byte in text {
            seen[usize::from(byte / 64)] |= 1u64 << (byte % 64);
        }
        if self.coverage == Coverage::Full {
            self.bits[WORDS - 2] |= self.bits[0];
            self.bits[WORDS - 1] |= self.bits[1];
            self.coverage = Coverage::FullWithShortBytes;
        } else {
            self.coverage = Coverage::ShortBytes;
        }
        self.bits[0] = (seen[0] & !0xffff_ffff) | (seen[3] & 0xffff_ffff);
        self.bits[1] = seen[1];
    }

    fn missing(&self, query: &[u8]) -> bool {
        if self.coverage == Coverage::SampledAscii && !query[..query.len().min(8)].is_ascii() {
            // An interior match is impossible. The caller still checks the
            // neighboring window and the prefix at a soft wrap.
            return true;
        }
        if query.len() < MIN_QUERY || self.coverage == Coverage::ShortBytes {
            return matches!(
                self.coverage,
                Coverage::ShortBytes | Coverage::FullWithShortBytes
            ) && query.iter().take(8).any(|&byte| {
                let slot = match byte {
                    b' '..=b'~' => usize::from(byte / 64),
                    0xc2..=0xdf => 0,
                    _ => return false,
                };
                self.bits[slot] & (1u64 << (byte % 64)) == 0
            });
        }
        let absent = |bytes: &[u8]| {
            let (word, bit) = Self::position(bytes);
            let word = if self.coverage == Coverage::FullWithShortBytes && word < 2 {
                word + WORDS - 2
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

    fn excludes(&self, query: &[u8], newer: &[u8], adjacent: Option<&Self>) -> bool {
        let missing = self.missing(query)
            && adjacent.is_none_or(|b| {
                // A match touching both old windows necessarily contains
                // the pair at their join. Keep only a nibble of each hash.
                let pair = (self.edges & 0xf0) | (b.edges & 15);
                (self.hard_end
                    || !query
                        .windows(2)
                        .any(|q| (Self::nibble(q[0]) << 4) | Self::nibble(q[1]) == pair))
                    && b.missing(query)
            });
        if !missing {
            return false;
        }
        // Queries cannot contain a line break. At a soft boundary a match
        // can still use any nonempty prefix of the following window.
        (self.hard_end && adjacent.is_none())
            || !(1..=newer.len().min(query.len() - 1)).any(|len| query.ends_with(&newer[..len]))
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

    pub(super) fn excluded_bytes(
        &self,
        end: u64,
        following: bool,
        cap: usize,
        query: &str,
        newer: &str,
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
            .excludes(query.as_bytes(), newer.as_bytes(), second)
            .then_some(bytes)
    }

    pub(super) fn remember(
        &self,
        end: u64,
        following: bool,
        text: &str,
        widths: RowWidths,
        short: bool,
    ) {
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
        if slot.end == end
            && slot.following == following
            && (short || slot.coverage != Coverage::ShortBytes)
        {
            // A sampled window that needed a second complete scan can
            // cover every query alignment while its filter is still sparse.
            if matches!(slot.coverage, Coverage::Sampled | Coverage::SampledAscii)
                && slot.bits.iter().map(|n| n.count_ones()).sum::<u32>() < (FILTER_BITS / 2) as u32
            {
                slot.refine(text);
            }
            if short && slot.coverage == Coverage::Full {
                slot.index_short_bytes(text.as_bytes());
            }
            return;
        }
        // Preserve neighbors across a small append. Replacing a slot at
        // every offset would lose the next pair of adjacent proofs.
        if slot.end == end || slot.end.abs_diff(end) >= SEARCH_ROWS as u64 {
            if let Some(entry) = Entry::build(end, following, text, widths, short) {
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
