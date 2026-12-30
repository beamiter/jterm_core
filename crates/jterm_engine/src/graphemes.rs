use unicode_segmentation::GraphemeCursor;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(crate) const MAX_CLUSTER_BYTES: usize = 64;

// Only split an over-budget join at a printable base. Combining marks
// and variation selectors must never acquire their own cells.
pub(crate) fn can_restart_cluster(ch: char) -> bool {
    ch.width().is_some_and(|width| width > 0) && is_emoji_pictograph(ch)
}

const PRESENTATION_CACHE_BITS: u32 = 7;
const CACHE_SLOTS: usize = 1 << PRESENTATION_CACHE_BITS;
const BREAK_CACHE_SLOTS: usize = 128;
const LIGHT_SKIN_TONE: char = '\u{1f3fb}';

// The CJK Unified Ideographs blocks have fixed width two and GCB Other.
// Recheck these properties when the Unicode tables are upgraded.
pub(crate) const CORE_HAN_HAS_FIXED_LAYOUT: bool =
    matches!(unicode_width::UNICODE_VERSION, (18, 0, 0))
        && matches!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0));

#[inline]
pub(crate) fn is_fixed_wide_ideograph(ch: char) -> bool {
    CORE_HAN_HAS_FIXED_LAYOUT
        && matches!(ch, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
            | '\u{20000}'..='\u{2a6df}' | '\u{2a700}'..='\u{2b73f}'
            | '\u{2b740}'..='\u{2b81f}' | '\u{2b820}'..='\u{2ceaf}'
            | '\u{2ceb0}'..='\u{2ebef}' | '\u{30000}'..='\u{3134f}')
}

// Hosted can batch these scalars with Han after proving the initial
// boundary. Precomposed Hangul syllables break from one another, but
// adjacent Jamo may still join at either end of the run. Leave Jamo,
// combining kana marks and halfwidth forms to the grapheme writer.
#[inline]
pub(crate) fn is_fixed_wide_cjk(ch: char) -> bool {
    is_fixed_wide_ideograph(ch)
        || (CORE_HAN_HAS_FIXED_LAYOUT
            && matches!(ch,
                '\u{3000}'..='\u{301f}' | '\u{3041}'..='\u{3096}'
                | '\u{309d}'..='\u{30ff}' | '\u{ac00}'..='\u{d7a3}'
                | '\u{ff01}'..='\u{ff60}'))
}

// Keep ASCII between two-byte letters in the same single-column span.
// Three-byte glyphs have a different width policy, so start another span.
pub(crate) fn palette_run(input: &[u8], limit: usize) -> Option<(usize, usize, char)> {
    let mut bytes = 0;
    let mut columns = 0;
    let mut last = None;
    if !CORE_HAN_HAS_FIXED_LAYOUT {
        return None;
    }
    if *input.first()? < 0xe0 {
        while let Some(&lead) = input.get(bytes) {
            let ch = if matches!(lead, b' '..=b'~') {
                char::from(lead)
            } else if let Some(ch) = palette_pair(&input[bytes..]) {
                ch
            } else {
                break;
            };
            columns += 1;
            if columns > limit {
                return None;
            }
            last = Some(ch);
            bytes += ch.len_utf8();
        }
    } else {
        while let Some((ch, width)) = palette_graphic(&input[bytes..]) {
            columns += width;
            if columns > limit {
                return None;
            }
            last = Some(ch);
            bytes += 3;
        }
    }
    Some((bytes, columns, last?))
}

// The stream and palette scanners share the same two-byte alphabet.
// The pinned tables give each member width one and a break from both
// its neighbors in this set and printable ASCII.
#[inline]
fn narrow_pair(ch: char) -> bool {
    matches!(ch,
        '\u{c0}'..='\u{2af}' | '\u{370}'..='\u{482}' | '\u{48a}'..='\u{52f}'
            | '\u{531}'..='\u{556}' | '\u{560}'..='\u{588}'
            | '\u{5d0}'..='\u{5ea}' | '\u{620}'..='\u{64a}')
}

#[inline]
pub(crate) fn is_fixed_narrow(ch: char) -> bool {
    CORE_HAN_HAS_FIXED_LAYOUT && narrow_pair(ch)
}

// Archived cell widths are already known. Validate the same V10 alphabet
// independently of whether the live layout optimization is enabled.
#[inline]
pub(crate) fn palette_narrow(ch: char) -> bool {
    matches!(ch, '\u{2500}'..='\u{257f}') || narrow_pair(ch)
}

#[inline]
pub(crate) fn palette_pair(input: &[u8]) -> Option<char> {
    let &[first @ 0xc3..=0xd9, second @ 0x80..=0xbf, ..] = input else {
        return None;
    };
    let value = (u32::from(first & 31) << 6) | u32::from(second & 63);
    char::from_u32(value).filter(|&ch| narrow_pair(ch))
}

// Check complete UTF-8 triples from two fixed-width, non-extending
// blocks. A following selector or combining mark still rejects the line.
#[inline]
pub(crate) fn palette_graphic(input: &[u8]) -> Option<(char, usize)> {
    if !CORE_HAN_HAS_FIXED_LAYOUT {
        return None;
    }
    let &[first, second @ 0x80..=0xbf, third @ 0x80..=0xbf, ..] = input else {
        return None;
    };
    let width = match (first, second) {
        (0xe2, 0x94..=0x95) => 1,
        (0xe4, 0xb8..=0xbf) | (0xe5..=0xe9, _) => 2,
        _ => return None,
    };
    let scalar =
        (u32::from(first & 15) << 12) | (u32::from(second & 63) << 6) | u32::from(third & 63);
    Some((char::from_u32(scalar)?, width))
}

// These pinned emoticons have GCB Other and stable natural width two,
// including VS15, except U+1F610 which can shrink. They cannot extend a
// preceding single ASCII grapheme.
#[inline]
pub(crate) fn is_fixed_wide_emoticon(ch: char) -> bool {
    CORE_HAN_HAS_FIXED_LAYOUT && matches!(ch, '\u{1f600}'..='\u{1f64f}') && ch != '\u{1f610}'
}

#[derive(Clone, Copy)]
struct PresentationEntry {
    glyph: char,
    narrow: bool,
    can_change: bool,
    natural: bool,
}

/// Cache pure scalar decisions across input spans. The full grapheme string
/// and its layout state stay with the terminal.
pub(crate) struct ScalarCache {
    presentations: [Option<PresentationEntry>; CACHE_SLOTS],
    breaks: [Option<[char; 2]>; BREAK_CACHE_SLOTS],
    previous_breaks: [Option<[char; 2]>; BREAK_CACHE_SLOTS],
}

impl Default for ScalarCache {
    fn default() -> Self {
        Self {
            presentations: [None; CACHE_SLOTS],
            breaks: [None; BREAK_CACHE_SLOTS],
            previous_breaks: [None; BREAK_CACHE_SLOTS],
        }
    }
}

impl ScalarCache {
    fn presentation_slot(glyph: char) -> usize {
        let mixed = (glyph as u32).wrapping_mul(0x9e37_79b9);
        (mixed >> (u32::BITS - PRESENTATION_CACHE_BITS)) as usize
    }

    /// Width and presentation for a decoded non-ASCII scalar. An entry
    /// prepared for a clipped or repeated width needs the natural lookup.
    pub(crate) fn natural_layout(&mut self, glyph: char) -> (usize, bool) {
        debug_assert!(!glyph.is_ascii());
        let slot = Self::presentation_slot(glyph);
        let cached = &mut self.presentations[slot];
        let previous = cached.filter(|entry| entry.glyph == glyph);
        if let Some(entry) = previous.filter(|entry| entry.natural) {
            return (if entry.narrow { 1 } else { 2 }, entry.can_change);
        }
        let width = glyph.width().unwrap_or(0);
        if !matches!(width, 1 | 2) {
            return (width, false);
        }
        let narrow = width == 1;
        let can_change = if let Some(entry) = previous.filter(|entry| entry.narrow == narrow) {
            entry.can_change
        } else if narrow {
            !fixed_narrow_presentation(glyph) && may_grow(glyph)
        } else {
            width_with(glyph, '\u{fe0e}') == 1
        };
        *cached = Some(PresentationEntry {
            glyph,
            narrow,
            can_change,
            natural: true,
        });
        (width, can_change)
    }

    pub(crate) fn presentation_can_change(&mut self, glyph: char, width: usize) -> bool {
        let narrow = width == 1;
        if glyph.is_ascii() {
            return narrow && may_grow(glyph);
        }
        let slot = Self::presentation_slot(glyph);
        let entry = &mut self.presentations[slot];
        if let Some(entry) = entry.filter(|entry| entry.glyph == glyph && entry.narrow == narrow) {
            return entry.can_change;
        }
        let can_change = if narrow {
            may_grow(glyph)
        } else {
            may_contract(glyph)
        };
        *entry = Some(PresentationEntry {
            glyph,
            narrow,
            can_change,
            natural: false,
        });
        can_change
    }

    /// Only single-scalar left contexts use this cache. Retained clusters
    /// still need their full left context for emoji and Indic sequences.
    pub(crate) fn scalar_extension<'a>(
        &mut self,
        base: char,
        next: char,
        buf: &'a mut [u8; MAX_CLUSTER_BYTES + 4],
    ) -> Option<&'a str> {
        let pair = [base, next];
        let left = base as usize;
        let right = next as usize;
        let slot = (left.wrapping_mul(17) ^ (left >> 6) ^ right ^ (right >> 6)) % BREAK_CACHE_SLOTS;
        let cached = &mut self.breaks[slot];
        if *cached == Some(pair) {
            return None;
        }
        let previous = &mut self.previous_breaks[slot];
        if *previous == Some(pair) {
            std::mem::swap(cached, previous);
            return None;
        }
        let mut scalar = [0; 4];
        let result = extension(base.encode_utf8(&mut scalar), next, buf);
        if result.is_none() {
            *previous = cached.replace(pair);
        }
        result
    }
}

// In the pinned tables, these naturally narrow scalars need no reversible
// print for VS16, emoji modifiers, regional pairs, or Indic conjuncts.
#[inline]
fn fixed_narrow_presentation(ch: char) -> bool {
    matches!(unicode_width::UNICODE_VERSION, (18, 0, 0))
        && matches!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0))
        && matches!(ch, '\u{b0}'..='\u{8ff}')
}

// These pinned GCB categories contain neither Prepend nor ZWJ.
pub(crate) fn emoji_cache_simple_tail(cluster: &str) -> bool {
    matches!(
        cluster.chars().next_back(),
        Some('\u{2300}'..='\u{27bf}' | '\u{1f000}'..='\u{1faff}' | '\u{fe0e}'..='\u{fe0f}')
    )
}

// In Unicode 17 these scalars are GCB Other or Extended_Pictographic and
// are never InCB Consonant. A simple emoji tail therefore breaks before them.
pub(crate) fn emoji_cache_simple_following(ch: char) -> bool {
    matches!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0))
        && matches!(
            ch,
            ' '..='~'
                | '\u{2300}'..='\u{27bf}'
                | '\u{4e00}'..='\u{9fff}'
                | '\u{1f000}'..='\u{1f1e5}'
                | '\u{1f200}'..='\u{1f3fa}'
                | '\u{1f400}'..='\u{1faff}'
        )
}

// These ranges are Extended_Pictographic in the pinned Unicode tables.
#[inline]
fn joined_emoji_pictograph(ch: char) -> bool {
    // Keep the sparse supplementary-plane ranges in a compact bit set.
    // Both sides of a ZWJ sequence query the same immutable table.
    const START: u32 = 0x1f200;
    const WORDS: usize = (0x1fb00 - START as usize) / 64;
    const BITS: [u64; WORDS] = {
        let mut bits = [0u64; WORDS];
        let mut offset = 0;
        while offset < WORDS * 64 {
            if let Some(ch) = char::from_u32(START + offset as u32) {
                if joined_emoji_range(ch) {
                    bits[offset / 64] |= 1 << (offset % 64);
                }
            }
            offset += 1;
        }
        bits
    };
    if ch <= '\u{ffff}' {
        return joined_emoji_range(ch);
    }
    let i = (ch as u32).wrapping_sub(START) as usize;
    BITS.get(i / 64)
        .is_some_and(|word| word & (1 << (i % 64)) != 0)
}

const fn joined_emoji_range(ch: char) -> bool {
    matches!(
        ch,
        '\u{2640}' | '\u{2642}' | '\u{2695}' | '\u{26a7}' | '\u{2764}'
            | '\u{1f266}'..='\u{1f321}'
            | '\u{1f324}'..='\u{1f393}'
            | '\u{1f39e}'..='\u{1f3f0}'
            | '\u{1f3f3}'..='\u{1f3f5}'
            | '\u{1f400}'..='\u{1f4fd}'
            | '\u{1f4ff}'..='\u{1f53d}'
            | '\u{1f5fa}'..='\u{1f64f}'
            | '\u{1f680}'..='\u{1f6c5}'
            | '\u{1f6d5}'..='\u{1f6e5}'
            | '\u{1f90c}'..='\u{1f93a}'
            | '\u{1f947}'..='\u{1f9ff}'
            | '\u{1fa6e}'..='\u{1faff}'
    )
}

#[inline(never)]
fn completed_joined_emoji(
    text: &str,
    base: char,
    closed_tail: bool,
) -> Option<(&str, Option<char>, char)> {
    if !matches!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0)) {
        return None;
    }
    let mut suffix = text[base.len_utf8()..].chars();
    let second = suffix.next()?;
    let joiner = if matches!(second, '\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}') {
        suffix.next()?
    } else {
        second
    };
    if joiner != '\u{200d}'
        || !joined_emoji_pictograph(base)
        || !joined_emoji_pictograph(suffix.next()?)
    {
        return None;
    }
    // GB9 includes the optional modifier and joiner. GB11 includes the
    // second pictograph. Prove its final boundary before committing.
    let mut end = text.len() - suffix.as_str().len();
    let mut following = suffix.next();
    if following == Some('\u{fe0f}') {
        end = text.len() - suffix.as_str().len();
        following = suffix.next();
    }
    // Latin letters and modifiers in this block are GCB Other and have no
    // Indic-conjunct rule. They break after the proved pictograph or VS16.
    let boundary = following.map_or(closed_tail, |ch| {
        emoji_cache_simple_following(ch) || matches!(ch, '\u{c0}'..='\u{2af}')
    });
    boundary.then(|| (&text[..end], following, second))
}

#[inline(never)]
pub(crate) fn complete_emoji_boundary(
    text: &str,
    base: char,
    closed_tail: bool,
) -> Option<(&str, Option<char>, char)> {
    if let Some(joined) = completed_joined_emoji(text, base, closed_tail) {
        return Some(joined);
    }
    let cluster = unicode_segmentation::UnicodeSegmentation::graphemes(text, true).next()?;
    if cluster.len() > MAX_CLUSTER_BYTES {
        return None;
    }
    let following = text[cluster.len()..].chars().next();
    if following.is_none() && !closed_tail {
        return None;
    }
    let second = cluster[base.len_utf8()..].chars().next()?;
    Some((cluster, following, second))
}

// GB11 is the only rule that can join the final pictograph here. This
// uses the segmenter's pinned Extended_Pictographic table.
pub(crate) fn is_emoji_pictograph(ch: char) -> bool {
    const SUFFIX: &str = "\u{200d}💻";
    let mut bytes = [0; 4 + SUFFIX.len()];
    let start = ch.encode_utf8(&mut bytes).len();
    let end = start + SUFFIX.len();
    bytes[start..end].copy_from_slice(SUFFIX.as_bytes());
    let sample = std::str::from_utf8(&bytes[..end]).expect("scalar, joiner and pictograph");
    !GraphemeCursor::new(start + '\u{200d}'.len_utf8(), end, true)
        .is_boundary(sample, 0)
        .expect("complete GB11 probe")
}

fn regional_indicator(ch: char) -> bool {
    ('\u{1f1e6}'..='\u{1f1ff}').contains(&ch)
}

fn indic_consonant(ch: char) -> bool {
    if ch.is_ascii() {
        return false;
    }
    // The pinned InCB consonants occupy only these Unicode pages.
    if matches!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0))
        && !matches!(
            (ch as u32) >> 8,
            0x09..=0x0d | 0x10 | 0x17 | 0x1a..=0x1b | 0xa9..=0xab
                | 0x10a | 0x111 | 0x113 | 0x119..=0x11a | 0x11f
        )
    {
        return false;
    }
    indic_consonant_probe(ch)
}

#[inline(never)]
fn indic_consonant_probe(ch: char) -> bool {
    // Before KA, the only applicable no-break rule here is GB9c. Reuse the
    // segmenter's Unicode version to recognize InCB=Consonant on the left.
    const SUFFIX: &str = "\u{094d}\u{0915}";
    let mut bytes = [0; 4 + SUFFIX.len()];
    let start = ch.encode_utf8(&mut bytes).len();
    let end = start + SUFFIX.len();
    bytes[start..end].copy_from_slice(SUFFIX.as_bytes());
    let sample = std::str::from_utf8(&bytes[..end]).expect("scalar, virama, and KA");
    !GraphemeCursor::new(end - '\u{0915}'.len_utf8(), end, true)
        .is_boundary(sample, 0)
        .expect("complete GB9c probe")
}

#[inline]
pub(crate) fn ascii_may_grow(first: u8) -> bool {
    matches!(first, b'#' | b'*' | b'0'..=b'9')
}

/// Only keep a reversible narrow write for bases that can widen in this profile.
pub(crate) fn may_grow(first: char) -> bool {
    if first.is_ascii() {
        return ascii_may_grow(first as u8);
    }
    if regional_indicator(first) {
        return true;
    }
    width_with(first, '\u{fe0f}') == 2
        || width_with(first, LIGHT_SKIN_TONE) == 2
        || indic_consonant(first)
}

pub(crate) fn may_contract(first: char) -> bool {
    first.width() == Some(2) && width_with(first, '\u{fe0e}') == 1
}

fn width_with(first: char, second: char) -> usize {
    let mut bytes = [0; 8];
    let len = first.encode_utf8(&mut bytes).len();
    let end = len + second.encode_utf8(&mut bytes[len..]).len();
    std::str::from_utf8(&bytes[..end])
        .expect("two UTF-8 scalars")
        .width()
}

pub(crate) fn has_narrow_text_presentation(cluster: &str) -> bool {
    cluster.chars().nth(1) == Some('\u{fe0e}') && cluster.width() == 1
}

/// Whether an already segmented cluster can widen its narrow base.
pub(crate) fn widens_cluster(cluster: &str) -> bool {
    let mut chars = cluster.chars();
    let (Some(first), Some(next)) = (chars.next(), chars.next()) else {
        return false;
    };
    let emoji_wide = if (LIGHT_SKIN_TONE..='\u{1f3ff}').contains(&next) {
        // The pair has emoji width only for a modifier base. Later marks
        // or ZWJ components do not undo that presentation.
        width_with(first, next) == 2
    } else if next == '\u{200d}' {
        // Unicode Emoji 18.0, emoji-test.txt: unqualified ZWJ sequences
        // with a text-default base and no initial VS16. Wait for the second
        // pictograph before widening. A dangling joiner, VS15, or an
        // unrelated GB11 pair must not force emoji presentation.
        matches!(
            (first, chars.clone().next()),
            ('❤', Some('🔥' | '🩹'))
                | ('👁', Some('🗨'))
                | ('🕵' | '🏌' | '⛹' | '🏋', Some('♂' | '♀'))
                | ('⛓', Some('💥'))
                | ('🏳', Some('🌈' | '⚧'))
        )
    } else {
        (next == '\u{fe0f}' || (regional_indicator(first) && regional_indicator(next)))
            && cluster.width() == 2
    };
    // GB9c is what allows a second consonant to remain in this cluster.
    // A virama or joiner by itself contributes no additional column.
    emoji_wide
        || (!chars.as_str().is_empty() && indic_consonant(first) && chars.any(indic_consonant))
}

fn concatenate<'a>(base: &str, next: char, buf: &'a mut [u8; MAX_CLUSTER_BYTES + 4]) -> &'a str {
    buf[..base.len()].copy_from_slice(base.as_bytes());
    let len = base.len() + next.encode_utf8(&mut buf[base.len()..]).len();
    // SAFETY: the slice contains exactly a UTF-8 string and an encoded scalar.
    unsafe { std::str::from_utf8_unchecked(&buf[..len]) }
}

// Common GCB Extend and ZWJ groups from the segmenter's Unicode tables.
#[inline]
fn common_extension_mark(ch: char) -> bool {
    matches!(
        ch,
        '\u{300}'..='\u{36f}'
            | '\u{200c}'..='\u{200d}'
            | '\u{20e3}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{1f3fb}'..='\u{1f3ff}'
            | '\u{e0020}'..='\u{e007f}'
            | '\u{e0100}'..='\u{e01ef}'
    )
}

// GB9 suppresses a break before an Extend or ZWJ, unless the preceding
// scalar is CR, LF, or Control. These groups contain none of those categories.
#[inline]
fn common_extension_base(ch: char) -> bool {
    matches!(
        ch,
        ' '..='~'
            | '\u{2300}'..='\u{27bf}'
            | '\u{4e00}'..='\u{9fff}'
            | '\u{1f000}'..='\u{1faff}'
    ) || common_extension_mark(ch)
}

/// The base is one retained grapheme (or one scalar). Test its boundary
/// with the incoming scalar using the full left context for emoji and Indic
/// rules. A genuine continuation may exceed the caller's retained size cap.
pub(crate) fn extension<'a>(
    base: &str,
    next: char,
    buf: &'a mut [u8; MAX_CLUSTER_BYTES + 4],
) -> Option<&'a str> {
    if matches!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0))
        && common_extension_mark(next)
        && base.chars().next_back().is_some_and(common_extension_base)
    {
        return Some(concatenate(base, next, buf));
    }
    let candidate = concatenate(base, next, buf);
    let boundary = GraphemeCursor::new(base.len(), candidate.len(), true)
        .is_boundary(candidate, 0)
        .expect("complete UTF-8 candidate");
    (!boundary).then_some(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_emoticons_match_the_pinned_unicode_tables() {
        if !is_fixed_wide_emoticon('🙂') {
            return;
        }
        let mut buf = [0; MAX_CLUSTER_BYTES + 4];
        for scalar in 0x1f600..=0x1f64f {
            let ch = char::from_u32(scalar).unwrap();
            if ch == '\u{1f610}' {
                assert!(!is_fixed_wide_emoticon(ch));
                assert_eq!(width_with(ch, '\u{fe0e}'), 1);
                continue;
            }
            assert!(is_fixed_wide_emoticon(ch));
            assert_eq!(ch.width(), Some(2), "{ch:?}");
            assert_eq!(width_with(ch, '\u{fe0e}'), 2, "VS15 {ch:?}");
            assert_eq!(width_with(ch, '\u{fe0f}'), 2, "VS16 {ch:?}");
            for byte in b' '..=b'~' {
                let mut ascii = [0; 4];
                let base = char::from(byte);
                assert!(
                    extension(base.encode_utf8(&mut ascii), ch, &mut buf).is_none(),
                    "{base:?}/{ch:?}"
                );
                let mut glyph = [0; 4];
                assert!(
                    extension(ch.encode_utf8(&mut glyph), base, &mut buf).is_none(),
                    "{ch:?}/{base:?}"
                );
            }
        }
    }

    #[test]
    fn scalar_boundary_bucket_retains_colliding_breaks() {
        let mut cache = ScalarCache::default();
        let mut buf = [0; MAX_CLUSTER_BYTES + 4];
        let first = ['ά', 'A'];
        let second = ['γ', 'N'];
        let third = ['Ж', 'E'];
        for [left, right] in [first, second, first, second, third] {
            assert!(cache.scalar_extension(left, right, &mut buf).is_none());
        }
        assert!(cache.breaks.contains(&Some(third)));
        assert!(cache.previous_breaks.contains(&Some(second)));
        assert!(!cache.previous_breaks.contains(&Some(first)));
    }

    #[test]
    fn indic_page_rejection_matches_the_pinned_consonant_probe() {
        if !matches!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0)) {
            return;
        }
        for glyph in (0..=0x10ffff).filter_map(char::from_u32) {
            assert_eq!(
                indic_consonant(glyph),
                indic_consonant_probe(glyph),
                "{glyph:?}"
            );
        }
    }

    #[test]
    fn pinned_narrow_presentations_match_the_general_width_rules() {
        let mut cache = ScalarCache::default();
        for glyph in ('\u{b0}'..='\u{8ff}').filter(|ch| fixed_narrow_presentation(*ch)) {
            if glyph.width() == Some(1) {
                assert!(!may_grow(glyph), "{glyph:?} can change presentation");
                // An override must not stand in for the natural width.
                assert!(!cache.presentation_can_change(glyph, 2));
                assert_eq!(cache.natural_layout(glyph), (1, false));
            }
        }
    }

    #[test]
    fn completed_joined_emoji_matches_pinned_boundaries() {
        if !matches!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0)) {
            return;
        }
        use unicode_segmentation::UnicodeSegmentation;

        for glyph in (0..=0x10ffff).filter_map(char::from_u32) {
            assert_eq!(joined_emoji_pictograph(glyph), joined_emoji_range(glyph));
            if !joined_emoji_pictograph(glyph) {
                continue;
            }
            for (base, right) in [(glyph, '💻'), ('👩', glyph)] {
                for extend in ["", "\u{fe0f}", "🏽"] {
                    for selector in ["", "\u{fe0f}"] {
                        let cluster = format!("{base}{extend}\u{200d}{right}{selector}");
                        let text = format!("{cluster}界");
                        assert_eq!(text.graphemes(true).next(), Some(cluster.as_str()));
                        let (actual, following, second) =
                            completed_joined_emoji(&text, base, false)
                                .expect("pinned joined emoji");
                        assert_eq!((actual, following), (cluster.as_str(), Some('界')));
                        assert_eq!(
                            completed_joined_emoji(&cluster, base, true),
                            Some((cluster.as_str(), None, second))
                        );
                        assert_eq!(Some(second), cluster.chars().nth(1));
                    }
                }
            }
        }
        for following in '\u{c0}'..='\u{2af}' {
            let cluster = "👩\u{200d}🛠";
            let text = format!("{cluster}{following}");
            assert_eq!(Some(cluster), text.graphemes(true).next());
            assert_eq!(
                completed_joined_emoji(&text, '👩', false),
                Some((cluster, Some(following), '\u{200d}'))
            );
        }
        for text in [
            "👩\u{200d}💻",
            "👩\u{200d}💻\u{fe0f}",
            "👩\u{200d}💻\u{301}x",
            "👩\u{200d}💻\u{200d}🔬x",
            "👩\u{200d}💻\u{fe0f}\u{200d}🔬x",
            "👩\u{200d}💻🏽x",
            "👩\u{200d}界x",
            "👩\u{fe0e}\u{200d}💻x",
            "👩\u{200d}\u{200d}💻x",
        ] {
            assert_eq!(completed_joined_emoji(text, '👩', false), None, "{text:?}");
        }
    }

    #[test]
    fn emoji_cache_break_ranges_match_pinned_rules() {
        if !matches!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0)) {
            return;
        }
        let breaks = |left: &str, right| {
            let mut candidate = [0; MAX_CLUSTER_BYTES + 4];
            let text = concatenate(left, right, &mut candidate);
            GraphemeCursor::new(left.len(), text.len(), true)
                .is_boundary(text, 0)
                .unwrap()
        };
        for ch in (0..=0x10ffff).filter_map(char::from_u32) {
            if emoji_cache_simple_following(ch) {
                for left in ["a", "\r", "ᄀ", "ᅡ", "🇦", "क्"] {
                    assert!(breaks(left, ch), "{left:?} + {ch:?}");
                }
            }
            let mut scalar = [0; 4];
            if emoji_cache_simple_tail(ch.encode_utf8(&mut scalar)) {
                assert!(breaks(ch.encode_utf8(&mut scalar), 'a'), "{ch:?} + 'a'");
                let mut wide = [0; 8];
                wide[..4].copy_from_slice("👩".as_bytes());
                let end = 4 + ch.encode_utf8(&mut wide[4..]).len();
                let left = std::str::from_utf8(&wide[..end]).unwrap();
                assert!(breaks(left, '💻'), "{left:?} + '💻'");
            }
        }
        assert!(!emoji_cache_simple_tail("👩\u{200d}"));
        assert!(!emoji_cache_simple_following('🏻'));
        assert!(!emoji_cache_simple_following('🇨'));
    }

    #[test]
    fn common_extension_ranges_match_pinned_grapheme_rules() {
        if !matches!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0)) {
            return;
        }
        let joins = |left: char, right: char| {
            let mut base = [0; 4];
            let base = left.encode_utf8(&mut base);
            let mut bytes = [0; MAX_CLUSTER_BYTES + 4];
            let candidate = concatenate(base, right, &mut bytes);
            !GraphemeCursor::new(base.len(), candidate.len(), true)
                .is_boundary(candidate, 0)
                .unwrap()
        };
        for ch in (0..=0x10ffff).filter_map(char::from_u32) {
            if common_extension_mark(ch) {
                assert!(joins('a', ch), "{ch:?} does not extend an ordinary base");
            }
            if common_extension_base(ch) {
                assert!(joins(ch, '\u{301}'), "{ch:?} has a control boundary");
            }
        }
        let mut buf = [0; MAX_CLUSTER_BYTES + 4];
        for start in ["\r", "\n", "\u{2028}", "\u{fff9}", "\u{1343f}"] {
            assert!(extension(start, '\u{301}', &mut buf).is_none());
        }
    }

    #[test]
    fn palette_run_counts_mixed_narrow_letters_and_stops_at_width_or_control_boundaries() {
        if !CORE_HAN_HAS_FIXED_LAYOUT {
            return;
        }
        for text in [
            "Étape 42 ",
            "Ελληνικά label",
            "Библиотека 42",
            "Café | Bibliothèque",
        ] {
            let columns = text.chars().count();
            let expected = Some((text.len(), columns, text.chars().last().unwrap()));
            for tail in [
                "", "·", "\r\n", "\x1b[m", "界", "│", "\u{301}", "\u{fe0f}", "🙂",
            ] {
                let input = format!("{text}{tail}");
                assert_eq!(palette_run(input.as_bytes(), columns), expected);
                assert_eq!(palette_run(input.as_bytes(), columns - 1), None);
            }
        }
    }

    #[test]
    fn palette_pairs_match_pinned_tables() {
        if !CORE_HAN_HAS_FIXED_LAYOUT {
            return;
        }
        let mut cache = ScalarCache::default();
        let mut scratch = [0; MAX_CLUSTER_BYTES + 4];
        let mut accepted = 0;
        for value in 0x80..=0x7ff {
            let ch = char::from_u32(value).unwrap();
            let mut utf8 = [0; 4];
            let text = ch.encode_utf8(&mut utf8);
            let expected = is_fixed_narrow(ch);
            assert_eq!(palette_pair(text.as_bytes()), expected.then_some(ch));
            if expected {
                accepted += 1;
                assert_eq!(cache.natural_layout(ch), (1, false), "U+{value:X}");
                for adjacent in ['a', ' ', '│', '─', '倉', 'é', 'Δ', 'б', '🙂'] {
                    assert!(
                        extension(text, adjacent, &mut scratch).is_none(),
                        "U+{value:X}"
                    );
                    assert!(
                        extension(adjacent.encode_utf8(&mut [0; 4]), ch, &mut scratch).is_none(),
                        "U+{value:X}"
                    );
                }
            }
        }
        assert!(accepted > 900);
        for lead in 0xc3..=0xd9 {
            assert!(palette_pair(&[lead]).is_none());
            for byte in 0..=255 {
                if !(0x80..=0xbf).contains(&byte) {
                    assert!(palette_pair(&[lead, byte]).is_none());
                }
            }
        }
    }

    #[test]
    fn palette_triples_match_pinned_width_and_segmentation() {
        if !CORE_HAN_HAS_FIXED_LAYOUT {
            return;
        }
        let mut cache = ScalarCache::default();
        let mut scratch = [0; MAX_CLUSTER_BYTES + 4];
        for value in 0x800..=0xffff {
            let Some(ch) = char::from_u32(value) else {
                continue;
            };
            let mut bytes = [0; 4];
            let text = ch.encode_utf8(&mut bytes);
            let actual = palette_graphic(text.as_bytes());
            let width = match value {
                0x2500..=0x257f => 1,
                0x4e00..=0x9fff => 2,
                _ => {
                    assert_eq!(actual, None);
                    continue;
                }
            };
            assert_eq!(actual, Some((ch, width)));
            assert_eq!(cache.natural_layout(ch), (width, false));
            for adjacent in ['a', ' ', '│', '─', '倉'] {
                assert!(extension(text, adjacent, &mut scratch).is_none());
                assert!(extension(adjacent.encode_utf8(&mut [0; 4]), ch, &mut scratch).is_none());
            }
        }
        for valid in ["倉", "│"] {
            for length in 0..3 {
                assert_eq!(palette_graphic(&valid.as_bytes()[..length]), None);
            }
            for index in 0..3 {
                for byte in 0..=255 {
                    let mut bytes = <[u8; 3]>::try_from(valid.as_bytes()).unwrap();
                    bytes[index] = byte;
                    if std::str::from_utf8(&bytes).is_err() {
                        assert_eq!(palette_graphic(&bytes), None);
                    }
                }
            }
        }
    }

    #[test]
    fn hosted_cjk_runs_match_pinned_width_and_break_rules() {
        if !CORE_HAN_HAS_FIXED_LAYOUT {
            return;
        }
        let mut scratch = [0; MAX_CLUSTER_BYTES + 4];
        let mut cache = ScalarCache::default();
        for ch in '\u{3000}'..='\u{ff60}' {
            if !is_fixed_wide_cjk(ch) || is_fixed_wide_ideograph(ch) {
                continue;
            }
            assert_eq!(cache.natural_layout(ch), (2, false), "{ch:?}");
            let mut bytes = [0; 4];
            let text = ch.encode_utf8(&mut bytes);
            // Both Hangul LV and LVT must break in either position.
            for neighbor in ['A', '界', 'カ', '가', '각', '🙂'] {
                assert!(extension(text, neighbor, &mut scratch).is_none(), "{ch:?}");
                assert!(
                    extension(neighbor.encode_utf8(&mut [0; 4]), ch, &mut scratch).is_none(),
                    "{ch:?}"
                );
            }
        }
        for ch in [
            '\u{3099}', '\u{309a}', 'ｶ', '\u{1100}', '\u{1161}', '\u{11a8}',
        ] {
            assert!(!is_fixed_wide_cjk(ch));
        }
    }

    #[test]
    fn fixed_ideographs_match_the_pinned_unicode_tables() {
        if !is_fixed_wide_ideograph('界') {
            return;
        }
        let mut buf = [0; MAX_CLUSTER_BYTES + 4];
        for codepoint in 0x4e00..=0x9fff {
            let ch = char::from_u32(codepoint).unwrap();
            assert!(is_fixed_wide_ideograph(ch));
            assert_eq!(ch.width(), Some(2), "U+{codepoint:04X}");
            assert!(!may_contract(ch), "U+{codepoint:04X}");
            let mut left = [0; 4];
            assert!(extension("界", ch, &mut buf).is_none(), "U+{codepoint:04X}");
            assert!(
                extension(ch.encode_utf8(&mut left), '界', &mut buf).is_none(),
                "U+{codepoint:04X}"
            );
        }
        assert!(extension("\u{600}", '界', &mut buf).is_some());
    }

    #[test]
    fn natural_scalar_layout_survives_width_overrides() {
        let glyphs = ['界', 'é', '✈', '⌚', '🙂', 'ד', 'क', '\u{0600}', '\u{301}'];
        let mut cache = ScalarCache::default();
        for _ in 0..3 {
            for glyph in glyphs {
                let width = glyph.width().unwrap_or(0);
                let can_change = match width {
                    1 => may_grow(glyph),
                    2 => may_contract(glyph),
                    _ => false,
                };
                let override_width = if width == 1 { 2 } else { 1 };
                cache.presentation_can_change(glyph, override_width);
                assert_eq!(
                    cache.natural_layout(glyph),
                    (width, can_change),
                    "{glyph:?}"
                );
                assert_eq!(
                    cache.natural_layout(glyph),
                    (width, can_change),
                    "{glyph:?}"
                );
            }
        }
    }

    #[test]
    fn scalar_cache_matches_unicode_rules_across_hits_and_evictions() {
        let glyphs = [
            'A', '4', 'é', '中', '文', '✈', '⌚', '👩', '🇨', '🇳', 'क', 'ष', '\u{200d}', '\u{301}',
            '\u{94d}', '\u{fe0e}', '\u{fe0f}', '\u{600}',
        ];
        let mut cache = ScalarCache::default();
        for width in [1, 2, 1] {
            for glyph in glyphs {
                let expected = if width == 1 {
                    may_grow(glyph)
                } else {
                    may_contract(glyph)
                };
                for _ in 0..2 {
                    assert_eq!(cache.presentation_can_change(glyph, width), expected);
                }
            }
        }
        let mut reference = [0; MAX_CLUSTER_BYTES + 4];
        let mut cached = [0; MAX_CLUSTER_BYTES + 4];
        for base in glyphs {
            let mut scalar = [0; 4];
            let left = base.encode_utf8(&mut scalar);
            for next in glyphs {
                let expected = extension(left, next, &mut reference);
                for _ in 0..2 {
                    assert_eq!(cache.scalar_extension(base, next, &mut cached), expected);
                }
            }
        }
    }

    #[test]
    fn extended_han_fast_path_matches_unicode_tables() {
        let mut buffer = [0; MAX_CLUSTER_BYTES + 4];
        for scalar in 0x3400..=0x3134f {
            let Some(ch) = char::from_u32(scalar) else {
                continue;
            };
            if !is_fixed_wide_ideograph(ch) {
                continue;
            }
            assert_eq!(ch.width(), Some(2), "{ch:?}");
            assert!(!may_contract(ch), "{ch:?}");
            let mut encoded = [0; 4];
            let text = ch.encode_utf8(&mut encoded);
            assert!(extension(text, 'A', &mut buffer).is_none(), "{ch:?}");
            assert!(extension(text, '界', &mut buffer).is_none(), "{ch:?}");
            assert!(extension(text, '\u{301}', &mut buffer).is_some(), "{ch:?}");
        }
    }
}
