use super::foreground_runs::{Runs, MAX_RUNS, NARROW as NARROW_RUNS};
use super::{Color, CompressedLineData, HyperlinkId, ScrollbackLine, TerminalCell};
use smallvec::SmallVec;
use std::{mem::MaybeUninit, sync::Arc};

const TAG: [u8; 3] = [0, b'S', 4];
const PACKED_SELECTORS_TAG: [u8; 3] = [0, b'S', 6];
const HEADER_LEN: usize = 6;

// Keep a fixed-size lookup for the common first eight entries.
const COMMON_PENS: usize = 8;
const MAX_PENS: usize = 12;
const INLINE_COLUMNS: usize = 128;
const SIMD_TEXT_MIN_BYTES: usize = 96;

fn color_key(color: Color) -> u32 {
    match color {
        Color::Default => u32::from(super::ARCHIVE_COLOR_DEFAULT),
        Color::Rgb(r, g, b) => u32::from_le_bytes([super::ARCHIVE_COLOR_RGB, r, g, b]),
        _ => other_color_key(color),
    }
}

// Keep the full color-tag dispatch out of the palette lookup loop.
#[inline(never)]
fn other_color_key(color: Color) -> u32 {
    let mut bytes = [0; 4];
    ScrollbackLine::encode_color(color, &mut bytes);
    u32::from_le_bytes(bytes)
}

// A zero-filled color record is a unique key even for length-one colors.
// Keep raw flags in the key, including bits the archive intentionally omits.
fn pen_key(cell: &TerminalCell) -> u128 {
    u128::from(color_key(cell.foreground))
        | (u128::from(color_key(cell.background)) << 32)
        | (u128::from(cell.flags.0) << 64)
        | (u128::from(cell.hyperlink_id.as_raw()) << 80)
}

// The header names physical columns and the palette size. The palette uses
// legacy colors and rendition bytes, followed by one index per stored column
// and then the UTF-8 scalars. Wide continuations retain their independent pen.
#[inline(never)]
pub(super) fn encode(cells: &[TerminalCell], preserve_blink: bool) -> Option<Box<[u8]>> {
    let columns = u16::try_from(cells.len()).ok()?;
    // Real keys have 96 bits, so the all-ones value cannot name a pen.
    let mut palette = [u128::MAX; MAX_PENS];
    let mut pen_count = 0;
    let mut indices = SmallVec::<[u8; INLINE_COLUMNS]>::new();
    // Co-locate the selectors and UTF-8 for common widths. Longer rows keep
    // the original index scratch and write the scalars into the final buffer.
    let mut payload = [0; 5 * INLINE_COLUMNS];
    let stage_payload = cells.len() <= INLINE_COLUMNS;
    let inline_columns = if stage_payload { cells.len() } else { 0 };
    let (staged_indices, staged_text) = payload.split_at_mut(inline_columns);
    let mut previous_key = u128::MAX;
    let mut previous_index = 0;
    let mut previous_character = '\0';
    let mut legacy_runs = 0;
    let mut text_len = 0;
    for (column, cell) in cells.iter().enumerate() {
        let key = pen_key(cell);
        let same_pen = key == previous_key;
        let index = if same_pen {
            previous_index
        } else if let Some(index) = palette[..COMMON_PENS]
            .iter()
            .position(|&cached| cached == key)
            .or_else(|| {
                palette[COMMON_PENS..pen_count.max(COMMON_PENS)]
                    .iter()
                    .position(|&cached| cached == key)
                    .map(|index| index + COMMON_PENS)
            })
        {
            index
        } else {
            if pen_count == MAX_PENS {
                return None;
            }
            let index = pen_count;
            palette[index] = key;
            pen_count += 1;
            index
        };
        legacy_runs += usize::from(!same_pen || cell.character != previous_character);
        previous_key = key;
        previous_index = index;
        previous_character = cell.character;
        if stage_payload {
            staged_indices[column] = index as u8;
            text_len += cell
                .character
                .encode_utf8(&mut staged_text[text_len..])
                .len();
        } else {
            indices.push(index as u8);
            text_len += cell.character.len_utf8();
        }
    }

    let palette = &palette[..pen_count];
    let palette_len: usize = palette
        .iter()
        .map(|&key| {
            6 + ScrollbackLine::color_payload_len(key as u8)
                + ScrollbackLine::color_payload_len((key >> 32) as u8)
        })
        .sum();
    let payload_len = cells.len() + text_len;
    let size = HEADER_LEN + palette_len + payload_len;
    // An ASCII record uses at least nine bytes. Long repeated runs can add
    // legacy records, so counting adjacent transitions is a lower bound.
    if size >= legacy_runs * 9 {
        return None;
    }
    let mut data = Vec::with_capacity(size);
    data.extend_from_slice(&TAG);
    data.extend_from_slice(&columns.to_le_bytes());
    data.push(pen_count as u8);
    for &key in palette {
        let foreground = (key as u32).to_le_bytes();
        let background = ((key >> 32) as u32).to_le_bytes();
        let flags = super::StyleFlags((key >> 64) as u16);
        let hyperlink = (key >> 80) as u16;
        data.extend_from_slice(&foreground[..1 + ScrollbackLine::color_payload_len(foreground[0])]);
        data.extend_from_slice(&background[..1 + ScrollbackLine::color_payload_len(background[0])]);
        data.extend_from_slice(&[
            ScrollbackLine::encode_flags(&flags),
            ScrollbackLine::archive_extra(flags, preserve_blink),
        ]);
        data.extend_from_slice(&hyperlink.to_le_bytes());
    }
    if stage_payload {
        data.extend_from_slice(&payload[..payload_len]);
    } else {
        data.extend_from_slice(&indices);
        let mut text_start = data.len();
        data.resize(size, 0);
        for cell in cells {
            text_start += cell.character.encode_utf8(&mut data[text_start..]).len();
        }
        debug_assert_eq!(text_start, size);
    }
    debug_assert_eq!(data.len(), size);
    Some(data.into_boxed_slice())
}

/// A verified single RGB foreground has four possible pens. Preserve
/// the ordinary encoder's first-occurrence order and RLE admission bound.
#[inline(never)]
pub(super) fn encode_rgb_row(
    cells: &[TerminalCell],
    proof: super::RgbLine,
) -> Option<ScrollbackLine> {
    let width = usize::from(proof.width);
    let heads = &proof.heads[..usize::from(proof.count)];
    let mut staged = [0u8; INLINE_COLUMNS];
    let text = &mut staged[..width];
    for (out, cell) in text.iter_mut().zip(cells) {
        *out = cell.character as u8;
    }
    let mut wide = 0u128;
    for &head in heads {
        let i = usize::from(head);
        wide |= 3u128 << i;
        // Both markers differ from each other and from every printable ASCII
        // byte. The run count is therefore exact even for adjacent pairs.
        text[i] = 0;
        text[i + 1] = 1;
    }
    let spaces = super::compact_ascii_spans::padded_space_mask(&staged, width);
    let text = &staged[..width];
    let ordinary = (!0u128 >> (128 - width)) & !(wide | spaces);
    let first = [
        ordinary.trailing_zeros() as usize,
        spaces.trailing_zeros() as usize,
        usize::from(heads[0]),
        usize::from(heads[0]) + 1,
    ];
    let Color::Rgb(r, g, b) = cells[0].foreground else {
        return None;
    };
    // The foreground and its RGB payload take four bytes. A default
    // background, flags and the empty link occupy the remaining five.
    const PEN: usize = 9;
    let count = 2 + usize::from(spaces != 0) + usize::from(ordinary != 0);
    let base = HEADER_LEN + PEN * count;
    let size = 2 * (width + heads.len());
    let runs = 1 + usize::from(
        text.iter()
            .zip(&text[1..])
            .map(|(a, b)| u8::from(a != b))
            .sum::<u8>(),
    );
    if base + size >= runs * 9 {
        return None;
    }
    let mut out = [0u8; HEADER_LEN + 4 * PEN + INLINE_COLUMNS * 3];
    out[..3].copy_from_slice(&TAG);
    out[3..5].copy_from_slice(&(width as u16).to_le_bytes());
    out[5] = count as u8;
    let mut selectors = [0u8; 4];
    for (kind, &column) in first.iter().enumerate() {
        if column < width {
            let index = first.iter().filter(|&&i| i < column).count();
            selectors[kind] = index as u8;
            let pos = HEADER_LEN + index * PEN;
            let flags = cells[column].flags;
            out[pos..pos + PEN].copy_from_slice(&[
                super::ARCHIVE_COLOR_RGB,
                r,
                g,
                b,
                super::ARCHIVE_COLOR_DEFAULT,
                ScrollbackLine::encode_flags(&flags),
                ScrollbackLine::archive_extra(flags, false),
                0,
                0,
            ]);
        }
    }
    let data = &mut out[..base + size];
    for (index, &ch) in data[base..].iter_mut().zip(text.iter()) {
        *index = if ch == b' ' {
            selectors[1]
        } else {
            selectors[0]
        };
    }
    let mut at = 0;
    let mut cursor = base + width;
    for &head in heads {
        let i = usize::from(head);
        data[base + i] = selectors[2];
        data[base + i + 1] = selectors[3];
        data[cursor..cursor + i - at].copy_from_slice(&text[at..i]);
        cursor += i - at;
        let scalar = cells[i]
            .character
            .encode_utf8(&mut data[cursor..cursor + 3]);
        debug_assert_eq!(scalar.len(), 3);
        data[cursor + 3] = b' ';
        cursor += 4;
        at = i + 2;
    }
    data[cursor..].copy_from_slice(&text[at..]);
    let drawn = if proof.tracked { 0 } else { spaces };
    let words = (u128::BITS - drawn.leading_zeros()).div_ceil(16) as usize;
    let count = usize::from(proof.count);
    let mut geometry = super::ArchiveGeometry::with_capacity(count + words);
    geometry.extend(proof.heads[..count].iter().map(|&i| u16::from(i) + 1));
    geometry.extend((0..words).map(|i| (drawn >> (i * 16)) as u16));
    Some(ScrollbackLine {
        data: CompressedLineData::encoded(Box::from(&*data)),
        is_wrapped: false,
        archive_flags: u8::from(proof.tracked && spaces != 0) * super::ARCHIVE_PRINTED_SPACES,
        cols: cells.len() as u16,
        reflow_content_len: width as u16,
        reflow_wide_count: count as u16,
        reflow_wide_continuations: geometry,
        raw_row_id: super::RawRowId::UNTRACKED,
    })
}

// Short foreground runs keep the text in UTF-8 for search and copying.
// This scan is needed only on rows without a still-valid write certificate.
pub(super) fn encode_narrow_drawn(
    cells: &[TerminalCell],
    preserve_blink: bool,
    collect_drawn_spaces: bool,
) -> Option<(Box<[u8]>, u16, u128)> {
    use super::{PRINTED_SPACE_BIT, TAB_PADDING_BIT};
    if !(1..=INLINE_COLUMNS).contains(&cells.len()) {
        return None;
    }
    let mut records = [[0u8; 2]; MAX_RUNS];
    let mut count = 0;
    let mut last = u32::MAX;
    let mut space = 0;
    for (column, cell) in cells.iter().enumerate() {
        if !(matches!(cell.character, ' '..='~')
            || crate::graphemes::palette_narrow(cell.character))
            || cell.background != Color::Default
            || !cell.hyperlink_id.is_none()
        {
            return None;
        }
        let mut flags = cell.flags;
        if cell.character == ' ' {
            let bits = flags.0 & (PRINTED_SPACE_BIT | TAB_PADDING_BIT);
            if !matches!(bits, PRINTED_SPACE_BIT | TAB_PADDING_BIT) || (space != 0 && space != bits)
            {
                return None;
            }
            flags.0 ^= bits;
            space = bits;
        }
        if flags.0 & (PRINTED_SPACE_BIT | TAB_PADDING_BIT) != 0 {
            return None;
        }
        let key = (u32::from(flags.0) << 8) | u32::from(cell.foreground.tag());
        if key != last {
            if count == MAX_RUNS {
                return None;
            }
            if count > 0 {
                records[count - 1][0] |= (column - 1) as u8;
            }
            records[count] =
                super::compact_ascii_spans::foreground_record(cell, flags, preserve_blink)?
                    .to_le_bytes();
            count += 1;
            last = key;
        }
    }
    records[count - 1][0] |= (cells.len() - 1) as u8;
    let (data, mask) = encode_narrow_runs(cells, &records[..count])?;
    let printed = space & super::PRINTED_SPACE_BIT;
    Some((
        data,
        printed,
        if collect_drawn_spaces && printed == 0 {
            mask
        } else {
            0
        },
    ))
}

#[inline(never)]
fn encode_narrow_runs(cells: &[TerminalCell], records: &[[u8; 2]]) -> Option<(Box<[u8]>, u128)> {
    debug_assert!(!records.is_empty() && records.len() <= MAX_RUNS);
    let mut data = [0; HEADER_LEN + 2 * MAX_RUNS + 3 * INLINE_COLUMNS];
    data[..3].copy_from_slice(&NARROW_RUNS);
    data[3] = cells.len() as u8;
    data[5] = records.len() as u8;
    let mut pos = HEADER_LEN + records.len() * 2;
    data[HEADER_LEN..pos].copy_from_slice(records.as_flattened());
    let mut previous = '\0';
    let mut runs = 0;
    let mut spaces = [0u8; 16];
    for (index, cell) in cells.iter().enumerate() {
        let ch = cell.character;
        runs += usize::from(ch != previous);
        previous = ch;
        if ch.is_ascii() {
            data[pos] = ch as u8;
            pos += 1;
            if ch == ' ' {
                spaces[index / 8] |= 1 << (index % 8);
            }
        } else {
            debug_assert!(crate::graphemes::palette_narrow(ch));
            pos += ch.encode_utf8(&mut data[pos..]).len();
        }
    }
    if pos >= runs * 9 {
        return None;
    }
    Some((Box::from(&data[..pos]), u128::from_le_bytes(spaces)))
}

#[cfg(target_arch = "aarch64")]
// Process a bounded default-pen run out of line so the palette
// writer and the run encoder can be optimized independently.
#[inline(never)]
fn append_default_ascii_run(
    cells: &[TerminalCell],
    selectors: &mut [u8],
    text: &mut [u8],
    index: u8,
    mut last: char,
) -> (usize, usize, char) {
    let default = super::DEFAULT_COLOR_TAG;
    let mut count = 0;
    let mut runs = 0;
    for ((cell, selector), byte) in cells.iter().zip(selectors).zip(text) {
        let ch = cell.character;
        if !ch.is_ascii()
            || cell.flags.0 != 0
            || cell.foreground.tag() != default
            || cell.background.tag() != default
            || !cell.hyperlink_id.is_none()
        {
            break;
        }
        *selector = index;
        *byte = ch as u8;
        count += 1;
        runs += usize::from(last != ch);
        last = ch;
    }
    (count, runs, last)
}

// For at most 128 physical columns with named colors, a 26-bit key holds both
// color tags and the original flags. Stage the selectors and text together.
#[inline(never)]
pub(super) fn encode_packed_named(
    cells: &[TerminalCell],
    preserve_blink: bool,
) -> Option<Box<[u8]>> {
    let columns = cells.len();
    if !(1..=INLINE_COLUMNS).contains(&columns) {
        return None;
    }
    if crate::graphemes::palette_narrow(cells[0].character) {
        if let Some((bytes, _, _)) = encode_narrow_drawn(cells, preserve_blink, false) {
            return Some(bytes);
        }
    }
    const PALETTE_END: usize = HEADER_LEN + MAX_PENS * 6;
    let mut data = [0; PALETTE_END + INLINE_COLUMNS * 5];
    let payload = &mut data[PALETTE_END..];
    let (indices, text) = payload.split_at_mut(columns);
    let mut palette = [0; MAX_PENS];
    let mut count = 0;
    let mut previous_key = u32::MAX;
    let mut previous_character = '\0';
    let mut index = 0;
    let mut text_length = 0;
    let mut legacy_runs = 0;
    let default_tag = super::DEFAULT_COLOR_TAG;
    let default_key = u32::from(default_tag) | (u32::from(default_tag) << 5);
    let mut column = 0;
    while column < columns {
        let cell = &cells[column];
        if !cell.hyperlink_id.is_none() {
            return None;
        }
        let foreground = cell.foreground.tag();
        let background = cell.background.tag();
        let key =
            u32::from(foreground) | (u32::from(background) << 5) | (u32::from(cell.flags.0) << 10);
        let same_pen = previous_key == key;
        if !same_pen {
            if !super::compact_ascii_spans::named_pen(cell) {
                return None;
            }
            index = match palette[..count].iter().position(|&pen| pen == key) {
                Some(existing) => existing,
                None => {
                    *palette.get_mut(count)? = key;
                    count += 1;
                    count - 1
                }
            };
            previous_key = key;
        }
        indices[column] = index as u8;
        let ch = cell.character;
        legacy_runs += usize::from(!same_pen || previous_character != ch);
        previous_character = ch;
        if ch.is_ascii() {
            text[text_length] = ch as u8;
            text_length += 1;
        } else {
            text_length += ch.encode_utf8(&mut text[text_length..]).len();
        }
        column += 1;
        // Once the default pen is known, encode its narrow ASCII
        // suffix directly. Recheck the complete attributes before
        // any writes; the generic loop handles the first exception.
        #[cfg(target_arch = "aarch64")]
        if key == default_key && columns - column >= 16 {
            let (advanced, runs, last) = append_default_ascii_run(
                &cells[column..],
                &mut indices[column..],
                &mut text[text_length..],
                index as u8,
                previous_character,
            );
            column += advanced;
            text_length += advanced;
            legacy_runs += runs;
            previous_character = last;
        }
        #[cfg(not(target_arch = "aarch64"))]
        if key == default_key && columns - column >= 16 {
            while column < columns {
                let cell = &cells[column];
                let ch = cell.character;
                if !ch.is_ascii()
                    || cell.flags.0 != 0
                    || cell.foreground.tag() != default_tag
                    || cell.background.tag() != default_tag
                    || !cell.hyperlink_id.is_none()
                {
                    break;
                }
                indices[column] = index as u8;
                text[text_length] = ch as u8;
                text_length += 1;
                legacy_runs += usize::from(previous_character != ch);
                previous_character = ch;
                column += 1;
            }
        }
    }
    let header_size = HEADER_LEN + 6 * count;
    let bits = selector_bits(count);
    let selector_bytes = (columns * usize::from(bits)).div_ceil(8);
    if header_size + selector_bytes + text_length >= legacy_runs * 9 {
        return None;
    }
    // Store packed selectors against the text end. Each reverse step
    // writes at or after its input group, leaving earlier indices intact.
    let indices = &mut payload[..columns];
    // Multiplication places adjacent low selectors in the most significant byte.
    match bits {
        0 => {}
        1 => pack_selectors(indices, |group| {
            (u64::from_le_bytes(group).wrapping_mul(0x0102_0408_1020_4080) >> 56) as u8
        }),
        2 => pack_selectors(indices, |group| {
            (u32::from_le_bytes(group).wrapping_mul(0x0104_1040) >> 24) as u8
        }),
        4 => pack_selectors::<2>(indices, |group| group[0] | (group[1] << 4)),
        _ => unreachable!(),
    }
    let selectors_start = PALETTE_END + columns - selector_bytes;
    let start = selectors_start - header_size;
    let [low, high] = (columns as u16).to_le_bytes();
    let tag = PACKED_SELECTORS_TAG;
    data[start..start + HEADER_LEN].copy_from_slice(&[
        tag[0],
        tag[1],
        tag[2],
        low,
        high,
        count as u8,
    ]);
    let color_code = |tag| {
        if tag == super::DEFAULT_COLOR_TAG {
            0
        } else {
            tag + 1
        }
    };
    let records = &mut data[start + HEADER_LEN..selectors_start];
    for (&key, record) in palette[..count].iter().zip(records.chunks_exact_mut(6)) {
        let flags = super::StyleFlags((key >> 10) as u16);
        record.copy_from_slice(&[
            color_code((key & 31) as u8),
            color_code(((key >> 5) & 31) as u8),
            ScrollbackLine::encode_flags(&flags),
            ScrollbackLine::archive_extra(flags, preserve_blink),
            0,
            0,
        ]);
    }
    Some(Box::from(&data[start..PALETTE_END + columns + text_length]))
}

// The palette writer has already validated an all-narrow row with a styled
// non-ASCII head and a default suffix. Use its runs and reconstruct only
// the space information needed for copy and reflow.
pub(super) fn encode_certified_narrow(
    cells: &[TerminalCell],
    tracked: bool,
    records: &[[u8; 2]],
) -> Option<(Box<[u8]>, u16, u128)> {
    if !records.is_empty() {
        if let Some((data, mask)) = encode_narrow_runs(cells, records) {
            let flags = u16::from(tracked && mask != 0) * super::PRINTED_SPACE_BIT;
            return Some((data, flags, if tracked { 0 } else { mask }));
        }
    }
    // Match the general encoding policy for an ASCII head. If the
    // short form is too large, only non-ASCII heads try packed selectors.
    if cells[0].character.is_ascii() {
        return None;
    }
    let bytes = encode_packed_named(cells, false)?;
    if tracked {
        let printed = cells.iter().any(|cell| cell.character == ' ');
        return Some((bytes, u16::from(printed) * super::PRINTED_SPACE_BIT, 0));
    }
    let mut words = [0u16; INLINE_COLUMNS / 16];
    ScrollbackLine::write_archive_space_words(cells, &mut words);
    let mask = words
        .iter()
        .rev()
        .fold(0u128, |mask, &word| (mask << 16) | u128::from(word));
    Some((bytes, 0, mask))
}

fn pack_selectors<const GROUP: usize>(indices: &mut [u8], pack: impl Fn([u8; GROUP]) -> u8) {
    let columns = indices.len();
    let groups = columns.div_ceil(GROUP);
    let last_start = (groups - 1) * GROUP;
    let remainder = &indices[last_start..];
    let mut tail = [0; GROUP];
    tail[..remainder.len()].copy_from_slice(remainder);
    indices[columns - 1] = pack(tail);
    for group in (0..groups - 1).rev() {
        let start = group * GROUP;
        let selectors = indices[start..start + GROUP].try_into().unwrap();
        indices[columns - groups + group] = pack(selectors);
    }
}

const MAX_SCALAR_PATCHES: usize = 12;
const MISSES_BEFORE_REPLACEMENT: u8 = 8;
const MISSES_BEFORE_COOLDOWN: u8 = 2;
// The archive layout fingerprint reserves bits 25 through 31.
const LAYOUT_SEEN_TWICE: u64 = 1 << 25;
const LAYOUT_VARIED_TEXT: u64 = 1 << 28;
const LAYOUT_LENGTH: u64 = 0xfff << 8;

#[inline(never)]
fn default_suffix(cells: &[TerminalCell]) -> bool {
    let remaining = ScrollbackLine::archive_without_default_tail_blocks(cells);
    // A complete remaining block contains at least one non-default cell.
    remaining.len() < super::ARCHIVE_ERASE_BLOCK_CELLS
        && remaining.iter().all(|cell| *cell == TerminalCell::DEFAULT)
}

fn dense_wide_row(columns: usize, continuations: usize) -> bool {
    continuations >= 16 && columns <= continuations * 2 + 12
}

fn interleaved_wide_row(columns: usize, continuations: usize) -> bool {
    // Leave dense wide pairs to the fixed-width template. An interleaved
    // row has about one or more narrow cells alongside each wide pair.
    continuations >= 8 && columns + 1 >= continuations * 3
}

/// Exact complete-row replays share the same scratch allowance as
/// variable-geometry templates. Allocate the index only on the first hit.
#[derive(Default)]
struct ReplayArchives {
    entries: [Option<Box<ReplayArchive>>; 8],
    bytes: usize,
}

struct ReplayArchive {
    token: u64,
    number: Option<NumberPatch>,
    line: ScrollbackLine,
}

struct NumberPatch {
    column: u16,
    offset: u16,
    count: u8,
}

impl NumberPatch {
    fn new(
        line: &ScrollbackLine,
        cells: &[TerminalCell],
        col: usize,
        count: usize,
    ) -> Option<Self> {
        let super::ScrollbackContent::Encoded(data) = line.content() else {
            return None;
        };
        let ascii = super::compact_ascii_spans::has_tag(data);
        if !ascii
            && !has_tag(data)
            && !matches!(data.get(..3), Some([0, b'S', 1 | 2]))
            && !data.starts_with(&NARROW_RUNS)
        {
            return None;
        }
        let columns = usize::from(u16::from_le_bytes(*data.get(3..)?.first_chunk()?));
        let active = cells.get(..columns)?;
        let end = col + count;
        let digits = active.get(col..end)?;
        // Ignore transitions adjacent to a mutable digit. The fixed spans
        // must prove the legacy RLE bound for every value of the number.
        let mut fixed = 1;
        for span in [&active[..col], &active[end..]] {
            fixed += span
                .windows(2)
                .filter(|p| p[0].character != p[1].character)
                .count();
        }
        if data.len() >= fixed * 9 {
            return None;
        }
        let at = if ascii {
            // The text precedes the variable-length pen records.
            super::compact_ascii_spans::HEADER_LEN + col
        } else {
            // The remaining formats end in one UTF-8 scalar per column.
            let after = active[end..]
                .iter()
                .map(|cell| cell.character.len_utf8())
                .sum::<usize>();
            data.len().checked_sub(after + count)?
        };
        if !data
            .get(at..at + count)?
            .iter()
            .zip(digits)
            .all(|(&b, cell)| b.is_ascii_digit() && cell.character == char::from(b))
        {
            return None;
        }
        Some(Self {
            column: col.try_into().ok()?,
            offset: at.try_into().ok()?,
            count: count.try_into().ok()?,
        })
    }
}

impl ReplayArchive {
    fn cost(line: &ScrollbackLine) -> usize {
        size_of::<Self>() + line.retained_bytes() - size_of::<ScrollbackLine>()
    }
}

/// Bounded examples of repeated Hosted wide and styled ASCII rows.
#[derive(Default)]
pub(crate) struct WideArchiveCache {
    replays: Option<Box<ReplayArchives>>,
    template: Option<Box<WideTemplate>>,
    alternate_templates: [Option<Box<WideTemplate>>; 3],
    last_layout: u64,
    ascii_template: Option<Box<WideTemplate>>,
    last_ascii_layout: u64,
    preserve_blink: bool,
}

#[repr(C)]
struct TemplateCell {
    character: char,
    foreground: u32,
    background: u32,
    attributes: u32,
}

const _: () = assert!(size_of::<TemplateCell>() == size_of::<TerminalCell>());

impl TemplateCell {
    #[inline]
    fn attributes(cell: &TerminalCell) -> u32 {
        u32::from(cell.flags.0) | (u32::from(cell.hyperlink_id.as_raw()) << 16)
    }

    #[inline]
    fn color(color: &Color) -> u32 {
        let tag = color.tag();
        match *color {
            Color::Rgb(r, g, b) => u32::from_ne_bytes([tag, r, g, b]),
            Color::Indexed(index) => u32::from_ne_bytes([tag, index, 0, 0]),
            _ => u32::from_ne_bytes([tag, 0, 0, 0]),
        }
    }

    fn from_cell(cell: &TerminalCell) -> Self {
        Self {
            character: cell.character,
            foreground: Self::color(&cell.foreground),
            background: Self::color(&cell.background),
            attributes: Self::attributes(cell),
        }
    }

    #[inline]
    fn matches_pen(&self, cell: &TerminalCell) -> bool {
        self.attributes == Self::attributes(cell)
            && self.foreground == Self::color(&cell.foreground)
            && self.background == Self::color(&cell.background)
    }

    // The template uses only payload-free color variants. Matching tags
    // therefore proves equality without reading either color's padding.
    #[inline]
    fn compare_color_tags(&self, cell: &TerminalCell) -> Option<bool> {
        let same_pen = self.attributes == Self::attributes(cell)
            && self.foreground == u32::from_ne_bytes([cell.foreground.tag(), 0, 0, 0])
            && self.background == u32::from_ne_bytes([cell.background.tag(), 0, 0, 0]);
        same_pen.then_some(self.character == cell.character)
    }

    fn uses_color_tags(cell: &TerminalCell) -> bool {
        !matches!(cell.foreground, Color::Rgb(..) | Color::Indexed(..))
            && !matches!(cell.background, Color::Rgb(..) | Color::Indexed(..))
    }

    #[inline]
    fn flags(&self) -> super::StyleFlags {
        super::StyleFlags(self.attributes as u16)
    }

    const SAME_LAYOUT: bool = cfg!(target_endian = "little")
        && size_of::<TerminalCell>() == 16
        && size_of::<TemplateCell>() == 16
        && size_of::<char>() == 4
        && size_of::<Color>() == 4
        && size_of::<super::StyleFlags>() == 2
        && size_of::<HyperlinkId>() == 2
        && core::mem::offset_of!(TerminalCell, character) == 0
        && core::mem::offset_of!(TerminalCell, foreground) == 4
        && core::mem::offset_of!(TerminalCell, background) == 8
        && core::mem::offset_of!(TerminalCell, flags) == 12
        && core::mem::offset_of!(TerminalCell, hyperlink_id) == 14;
    #[inline]
    fn compare(&self, cell: &TerminalCell) -> Option<bool> {
        if Self::SAME_LAYOUT
            && (matches!(cell.foreground, Color::Rgb(..))
                & matches!(cell.background, Color::Rgb(..)))
        {
            // SAFETY: Template fields have initialized padding-free storage.
            // On this layout the RGB variants and remaining cell fields also
            // initialize every byte. Both pointers cover sixteen bytes.
            let changed = unsafe {
                core::ptr::from_ref(cell).cast::<u128>().read_unaligned()
                    ^ core::ptr::from_ref(self).cast::<u128>().read_unaligned()
            };
            (changed >> 32 == 0).then_some(changed == 0)
        } else {
            self.matches_pen(cell)
                .then_some(cell.character == self.character)
        }
    }
}

#[cfg(test)]
#[test]
fn template_cell_comparison_matches_typed_colors_and_attributes() {
    use Color::*;
    let colors = [
        Default,
        Black,
        Red,
        Green,
        Yellow,
        Blue,
        Magenta,
        Cyan,
        White,
        BrightBlack,
        BrightRed,
        BrightGreen,
        BrightYellow,
        BrightBlue,
        BrightMagenta,
        BrightCyan,
        BrightWhite,
        Indexed(0),
        Indexed(255),
        Rgb(0, 0, 0),
        Rgb(13, 27, 251),
        Rgb(251, 27, 13),
    ];
    for foreground in colors {
        for background in colors {
            let original = TerminalCell {
                character: '界',
                foreground,
                background,
                flags: super::StyleFlags(0xa51a),
                hyperlink_id: HyperlinkId::from_raw(513),
            };
            let template = TemplateCell::from_cell(&original);
            let check = |cell: TerminalCell| {
                let same_pen = cell.foreground == original.foreground
                    && cell.background == original.background
                    && cell.flags == original.flags
                    && cell.hyperlink_id == original.hyperlink_id;
                assert_eq!(
                    template.compare(&cell),
                    same_pen.then_some(cell.character == original.character),
                    "{original:?} / {cell:?}"
                );
                if TemplateCell::uses_color_tags(&original) {
                    assert_eq!(
                        template.compare_color_tags(&cell),
                        same_pen.then_some(cell.character == original.character)
                    );
                }
            };
            check(original);
            check(TerminalCell {
                character: '🙂',
                ..original
            });
            check(TerminalCell {
                flags: super::StyleFlags(0xa51b),
                ..original
            });
            check(TerminalCell {
                hyperlink_id: HyperlinkId::from_raw(1),
                ..original
            });
            for color in colors {
                check(TerminalCell {
                    foreground: color,
                    ..original
                });
                check(TerminalCell {
                    background: color,
                    ..original
                });
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[inline]
fn dual_rgb(cell: &TerminalCell) -> bool {
    matches!(cell.foreground, Color::Rgb(..)) & matches!(cell.background, Color::Rgb(..))
}

#[cfg(target_arch = "x86_64")]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum RgbPatchScan {
    Complete(usize),
    DifferentPen,
    TooManyChanges,
}

/// # Safety
/// The CPU must support AVX2 and `TemplateCell::SAME_LAYOUT` must hold.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn rgb_patches(
    live: &[TerminalCell],
    expected: &[TemplateCell],
    patches: &mut [u8; MAX_SCALAR_PATCHES],
) -> RgbPatchScan {
    use core::arch::x86_64::*;
    const FIRST_SCALAR_BYTES: u32 = 0x0000_000f;
    const SECOND_SCALAR_BYTES: u32 = 0x000f_0000;
    const SCALAR_BYTES: u32 = FIRST_SCALAR_BYTES | SECOND_SCALAR_BYTES;
    const _: () = assert!(INLINE_COLUMNS <= u8::MAX as usize + 1);
    debug_assert_eq!(live.len(), expected.len());
    debug_assert!(live.len() <= INLINE_COLUMNS);
    let mut count = 0;
    let mut pairs = live.chunks_exact(2);
    let mut templates = expected.chunks_exact(2);
    for (index, (live, expected)) in pairs.by_ref().zip(templates.by_ref()).enumerate() {
        if !(dual_rgb(&live[0]) & dual_rgb(&live[1])) {
            return RgbPatchScan::DifferentPen;
        }
        // The layout and CPU are checked by the caller. Both RGB colors
        // initialize all bytes of both cells in this pair.
        let same = unsafe {
            _mm256_movemask_epi8(_mm256_cmpeq_epi8(
                _mm256_loadu_si256(live.as_ptr().cast()),
                _mm256_loadu_si256(expected.as_ptr().cast()),
            )) as u32
        };
        if same == u32::MAX {
            continue;
        }
        let different = !same;
        if different & !SCALAR_BYTES != 0 {
            return RgbPatchScan::DifferentPen;
        }
        if different & FIRST_SCALAR_BYTES != 0 {
            let Some(slot) = patches.get_mut(count) else {
                return RgbPatchScan::TooManyChanges;
            };
            *slot = (index * 2) as u8;
            count += 1;
        }
        if different & SECOND_SCALAR_BYTES != 0 {
            let Some(slot) = patches.get_mut(count) else {
                return RgbPatchScan::TooManyChanges;
            };
            *slot = (index * 2 + 1) as u8;
            count += 1;
        }
    }
    if let ([cell], [template]) = (pairs.remainder(), templates.remainder()) {
        let Some(same) = template.compare(cell) else {
            return RgbPatchScan::DifferentPen;
        };
        if !same {
            let Some(slot) = patches.get_mut(count) else {
                return RgbPatchScan::TooManyChanges;
            };
            *slot = (live.len() - 1) as u8;
            count += 1;
        }
    }
    RgbPatchScan::Complete(count)
}

#[cfg(all(test, target_arch = "x86_64"))]
#[test]
fn rgb_patch_scan_matches_scalar_positions_and_rejects_pen_changes() {
    if !TemplateCell::SAME_LAYOUT || !is_x86_feature_detected!("avx2") {
        return;
    }
    let cell = TerminalCell {
        character: '界',
        foreground: Color::Rgb(23, 140, 1),
        background: Color::Rgb(60, 29, 108),
        flags: super::StyleFlags(0x2010),
        hyperlink_id: HyperlinkId::from_raw(513),
    };
    let source = [cell; INLINE_COLUMNS];
    let expected = source.map(|cell| TemplateCell::from_cell(&cell));
    let check = |live: &[TerminalCell], patches: &mut [u8; MAX_SCALAR_PATCHES]| {
        // SAFETY: The test checks the layout and feature before calling this closure.
        unsafe { rgb_patches(live, &expected[..live.len()], patches) }
    };
    for len in 1..=INLINE_COLUMNS {
        let mut patches = [u8::MAX; MAX_SCALAR_PATCHES];
        assert_eq!(
            check(&source[..len], &mut patches),
            RgbPatchScan::Complete(0)
        );
        for column in 0..len {
            let mut live = source;
            live[column].character = '語';
            assert_eq!(check(&live[..len], &mut patches), RgbPatchScan::Complete(1));
            assert_eq!(usize::from(patches[0]), column);
        }
    }
    for column in 0..INLINE_COLUMNS {
        for changed in [
            TerminalCell {
                foreground: Color::Default,
                ..cell
            },
            TerminalCell {
                background: Color::Rgb(60, 29, 109),
                ..cell
            },
            TerminalCell {
                flags: super::StyleFlags(0x2011),
                ..cell
            },
            TerminalCell {
                hyperlink_id: HyperlinkId::from_raw(1),
                ..cell
            },
        ] {
            let mut live = source;
            live[column] = changed;
            assert_eq!(
                check(&live, &mut [0; MAX_SCALAR_PATCHES]),
                RgbPatchScan::DifferentPen
            );
        }
    }
    let mut live = source;
    for cell in &mut live[..MAX_SCALAR_PATCHES + 1] {
        cell.character = '語';
    }
    assert_eq!(
        check(&live, &mut [0; MAX_SCALAR_PATCHES]),
        RgbPatchScan::TooManyChanges
    );
}

#[cfg(test)]
thread_local! {
    pub(super) static CERTIFIED_PATCH_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// A set bit marks two columns that may differ from the first row of a
// certified group. A bound template includes its own differences as well.
#[derive(Clone, Copy, Default)]
pub(super) struct SimilarBinding {
    pub(super) token: u64,
    pub(super) pairs: u64,
}

struct WideTemplate {
    shape: SimilarBinding,
    explicit_cells: Box<[TemplateCell]>,
    line: ScrollbackLine,
    text_start: usize,
    text_offsets: [u16; INLINE_COLUMNS],
    active_columns: usize,
    pen_runs: usize,
    pen_witness: usize,
    consecutive_misses: u8,
    safe_patches: u8,
    matched: bool,
    varied_text: bool,
    dense_rewrites_left: u8,
    dense_triples: bool,
    ascii: bool,
    tag_only_colors: bool,
    #[cfg(target_arch = "x86_64")]
    rgb: bool,
}

impl WideTemplate {
    fn bytes_for<T>(cells: &[T], line: &ScrollbackLine) -> usize {
        size_of::<Self>() + size_of_val(cells) + line.retained_bytes() - size_of::<ScrollbackLine>()
    }

    fn copy_archive(source: &ScrollbackLine) -> ScrollbackLine {
        Self::copy_with_data(source, || source.data.clone())
    }

    fn copy_with_data(
        source: &ScrollbackLine,
        data: impl FnOnce() -> CompressedLineData,
    ) -> ScrollbackLine {
        let geometry = &source.reflow_wide_continuations;
        // Archive accounting includes spare heap capacity.
        let reflow_wide_continuations =
            if !geometry.spilled() || geometry.len() == geometry.capacity() {
                SmallVec::from_slice(geometry)
            } else {
                let mut coordinates = SmallVec::with_capacity(geometry.capacity());
                coordinates.extend_from_slice(geometry);
                coordinates
            };
        ScrollbackLine {
            data: data(),
            is_wrapped: source.is_wrapped,
            archive_flags: source.archive_flags,
            cols: source.cols,
            reflow_content_len: source.reflow_content_len,
            reflow_wide_continuations,
            reflow_wide_count: source.reflow_wide_count,
            raw_row_id: source.raw_row_id,
        }
    }

    #[inline(never)]
    fn reuse(
        &mut self,
        cells: &[TerminalCell],
        is_wrapped: bool,
        archive_end: usize,
        shape: SimilarBinding,
        updated: &mut SimilarBinding,
    ) -> Option<ScrollbackLine> {
        let certified_shape = shape.token != 0 && shape.token == self.shape.token;
        if cells.len() != self.line.columns() || is_wrapped != self.line.is_wrapped {
            return None;
        }
        let last = self.active_columns - 1;
        if cells[self.pen_witness].flags != self.explicit_cells[self.pen_witness].flags()
            || cells[last].flags != self.explicit_cells[last].flags()
            || (cells[last].character == ' ') != (self.explicit_cells[last].character == ' ')
            || cells
                .get(self.active_columns)
                .is_some_and(|cell| cell.character != ' ')
        {
            return None;
        }
        // Skip the sparse scan for a short run after the patch list
        // overflows. Probe again periodically so a single large edit
        // cannot keep a sparse stream on the full rewrite path.
        if self.dense_rewrites_left != 0 && shape.token == 0 {
            self.dense_rewrites_left -= 1;
            return self.rewrite_dense_text(cells, 0, archive_end);
        }
        let prefix = &cells[..self.explicit_cells.len()];
        // Fixed storage keeps the bounded patch list free of dynamic growth.
        let mut changes = [0u8; MAX_SCALAR_PATCHES];
        #[cfg(target_arch = "x86_64")]
        let vector_count = if !certified_shape
            && self.rgb
            && TemplateCell::SAME_LAYOUT
            && is_x86_feature_detected!("avx2")
        {
            // SAFETY: The layout and CPU checks above admit this comparison.
            match unsafe { rgb_patches(prefix, &self.explicit_cells, &mut changes) } {
                RgbPatchScan::Complete(count) => Some(count),
                RgbPatchScan::DifferentPen => return None,
                RgbPatchScan::TooManyChanges => None,
            }
        } else {
            None
        };
        #[cfg(not(target_arch = "x86_64"))]
        let vector_count: Option<usize> = None;
        let change_count = if certified_shape {
            #[cfg(test)]
            CERTIFIED_PATCH_SCANS.with(|hits| hits.set(hits.get() + 1));
            let mut count = 0;
            let mut pairs = shape.pairs | self.shape.pairs;
            debug_assert!(
                prefix
                    .iter()
                    .zip(&self.explicit_cells)
                    .enumerate()
                    .all(|(col, (current, old))| {
                        old.matches_pen(current)
                            && (current.character == old.character
                                || pairs & (1u64 << (col / 2)) != 0)
                    }),
                "stale similar-row certificate"
            );
            while pairs != 0 {
                let first = pairs.trailing_zeros() as usize * 2;
                if first >= prefix.len() {
                    break;
                }
                for (offset, cell) in prefix[first..].iter().take(2).enumerate() {
                    let column = first + offset;
                    let current = cell.character;
                    let old = self.explicit_cells[column].character;
                    if current == old {
                        continue;
                    }
                    if count == MAX_SCALAR_PATCHES {
                        return self.rewrite_dense_text(cells, column, archive_end);
                    }
                    if !self.patchable(current, old) {
                        return None;
                    }
                    changes[count] = column as u8;
                    count += 1;
                }
                pairs &= pairs - 1;
            }
            count
        } else if let Some(count) = vector_count {
            for &column in &changes[..count] {
                let column = usize::from(column);
                if !self.patchable(
                    prefix[column].character,
                    self.explicit_cells[column].character,
                ) {
                    return None;
                }
            }
            count
        } else {
            let mut count = 0;
            for (column, (current, old)) in prefix.iter().zip(&self.explicit_cells).enumerate() {
                let equal = if self.tag_only_colors {
                    old.compare_color_tags(current)?
                } else {
                    old.compare(current)?
                };
                if equal {
                    continue;
                }
                if count == MAX_SCALAR_PATCHES {
                    let line = self.rewrite_dense_text(cells, column, archive_end)?;
                    if shape.token == 0 {
                        self.dense_rewrites_left = 15;
                    }
                    return Some(line);
                }
                if !self.patchable(current.character, old.character) {
                    return None;
                }
                debug_assert!(column < INLINE_COLUMNS);
                changes[count] = column as u8;
                count += 1;
            }
            count
        };
        if !self.has_default_suffix(cells, archive_end) {
            return None;
        }
        // The text span and reflow metadata are unchanged. Recheck the
        // admission bound only when character runs may affect the decision.
        let super::CompressedLineData::Encoded(bytes) = &self.line.data else {
            return None;
        };
        if change_count > usize::from(self.safe_patches)
            && self.reaches_legacy_bound(cells, bytes, bytes.len())
        {
            return None;
        }
        if certified_shape {
            *updated = self.shape;
        } else if shape.token != 0 {
            // The first archived member need not be the group's source.
            // Its edits and its differences from this template together
            // cover every column at which the source could differ.
            *updated = shape;
            for &at in &changes[..change_count] {
                updated.pairs |= 1u64 << (at / 2);
            }
        }
        let mut patched = bytes.clone();
        for &changed in &changes[..change_count] {
            let changed = usize::from(changed);
            debug_assert!(changed < self.active_columns);
            let at = usize::from(self.text_offsets[changed]);
            let scalar = cells[changed].character;
            if scalar.is_ascii() {
                patched[at] = scalar as u8;
            } else {
                scalar.encode_utf8(&mut patched[at..]);
            }
        }
        let row = Self::copy_with_data(&self.line, || CompressedLineData::Encoded(patched));
        debug_assert_eq!(row.retained_bytes(), self.line.retained_bytes());
        Some(row)
    }

    #[inline]
    fn patchable(&self, current: char, old: char) -> bool {
        current != ' '
            && old != ' '
            && current.len_utf8() == old.len_utf8()
            && (!self.ascii || matches!(current, '!'..='~'))
    }

    #[inline]
    fn has_default_suffix(&self, cells: &[TerminalCell], archive_end: usize) -> bool {
        archive_end <= self.explicit_cells.len()
            || default_suffix(&cells[self.explicit_cells.len()..archive_end])
    }

    #[inline]
    fn reaches_legacy_bound(&self, cells: &[TerminalCell], bytes: &[u8], size: usize) -> bool {
        if size < self.pen_runs * 9 {
            return false;
        }
        if self.ascii {
            let records = 1 + cells[..self.active_columns]
                .windows(2)
                .filter(|pair| {
                    pair[0].character != pair[1].character
                        || pair[0].flags != pair[1].flags
                        || pair[0].foreground != pair[1].foreground
                        || pair[0].background != pair[1].background
                        || pair[0].hyperlink_id != pair[1].hyperlink_id
                })
                .count();
            return size >= records * 9;
        }
        let indices = &bytes[self.text_start - self.active_columns..self.text_start];
        let records = 1 + cells
            .windows(2)
            .zip(indices.windows(2))
            .filter(|(cells, pens)| pens[0] != pens[1] || cells[0].character != cells[1].character)
            .count();
        size >= records * 9
    }

    #[inline(never)]
    fn rewrite_varied_text(
        &self,
        cells: &[TerminalCell],
        is_wrapped: bool,
        archive_end: usize,
    ) -> Option<ScrollbackLine> {
        if cells.len() != self.line.columns() || is_wrapped != self.line.is_wrapped {
            return None;
        }
        let text = &cells[..self.active_columns];
        let trailing = &cells[self.active_columns..self.explicit_cells.len()];
        if trailing
            .iter()
            .zip(&self.explicit_cells[self.active_columns..])
            .any(|(cell, example)| {
                cell.character != example.character || !example.matches_pen(cell)
            })
            || !self.has_default_suffix(cells, archive_end)
        {
            return None;
        }
        let mut staged = [0; INLINE_COLUMNS * 4];
        let mut text_len = 0;
        // The raw pen and blank geometry determine the palette, selectors,
        // reflow metadata and archived space markers.
        for (cell, example) in text.iter().zip(&self.explicit_cells) {
            if !example.matches_pen(cell) || (cell.character == ' ') != (example.character == ' ') {
                return None;
            }
            text_len += cell.character.encode_utf8(&mut staged[text_len..]).len();
        }
        let CompressedLineData::Encoded(bytes) = &self.line.data else {
            return None;
        };
        let size = self.text_start + text_len;
        if self.reaches_legacy_bound(cells, bytes, size) {
            return None;
        }
        let mut data = Vec::with_capacity(size);
        data.extend_from_slice(&bytes[..self.text_start]);
        data.extend_from_slice(&staged[..text_len]);
        Some(Self::copy_with_data(&self.line, || {
            CompressedLineData::Encoded(data.into_boxed_slice())
        }))
    }

    #[inline(never)]
    fn rewrite_dense_text(
        &self,
        cells: &[TerminalCell],
        unchecked: usize,
        archive_end: usize,
    ) -> Option<ScrollbackLine> {
        if !dense_wide_row(
            self.active_columns,
            usize::from(self.line.reflow_wide_count),
        ) {
            return None;
        }
        let prefix = &cells[..self.explicit_cells.len()];
        // When every remaining cell is either a three-byte scalar or
        // its blank partner, check the width once per pair. A physical
        // tail beyond the encoded span still takes the generic path.
        let end = if self.dense_triples && prefix.len() == self.active_columns && unchecked == 0 {
            for (pair, example) in prefix[self.pen_witness..]
                .chunks_exact(2)
                .zip(self.explicit_cells[self.pen_witness..].chunks_exact(2))
            {
                if !(('\u{800}'..='\u{ffff}').contains(&pair[0].character)
                    && pair[1].character == ' '
                    && example[0].matches_pen(&pair[0])
                    && example[1].matches_pen(&pair[1]))
                {
                    return None;
                }
            }
            self.pen_witness
        } else {
            prefix.len()
        };
        for (current, old) in prefix[unchecked..end]
            .iter()
            .zip(&self.explicit_cells[unchecked..end])
        {
            if !old.matches_pen(current)
                || (current.character != old.character
                    && (current.character == ' '
                        || old.character == ' '
                        || current.character.len_utf8() != old.character.len_utf8()))
            {
                return None;
            }
        }
        if !self.has_default_suffix(cells, archive_end) {
            return None;
        }
        let super::CompressedLineData::Encoded(bytes) = &self.line.data else {
            return None;
        };
        if self.reaches_legacy_bound(cells, bytes, bytes.len()) {
            return None;
        }
        let mut row = Self::copy_archive(&self.line);
        let super::CompressedLineData::Encoded(bytes) = &mut row.data else {
            return None;
        };
        // The checked template preserves scalar byte lengths and spaces.
        // A dense tail of three-byte scalars plus blank continuations can
        // therefore be encoded at a fixed stride without a serial offset.
        let split = if self.dense_triples {
            self.pen_witness
        } else {
            self.active_columns
        };
        let mut at = self.text_start;
        for cell in &prefix[..split] {
            at += cell.character.encode_utf8(&mut bytes[at..]).len();
        }
        debug_assert_eq!(bytes.len() - at, 2 * (self.active_columns - split));
        for (pair, out) in prefix[split..self.active_columns]
            .chunks_exact(2)
            .zip(bytes[at..].chunks_exact_mut(4))
        {
            debug_assert_eq!(pair[0].character.len_utf8(), 3);
            debug_assert_eq!(pair[1].character, ' ');
            pair[0].character.encode_utf8(out);
        }
        debug_assert_eq!(row.retained_bytes(), self.line.retained_bytes());
        Some(row)
    }
}

impl WideArchiveCache {
    pub(super) fn replay_row(&self, token: u64, cells: &[TerminalCell]) -> Option<ScrollbackLine> {
        let entry = self
            .replays
            .as_ref()?
            .entries
            .iter()
            .flatten()
            .find(|entry| entry.token == token)?;
        let mut line = WideTemplate::copy_archive(&entry.line);
        if let Some(number) = &entry.number {
            let data = match &mut line.data {
                CompressedLineData::Encoded(data) => data.as_mut(),
                CompressedLineData::InlineEncoded { len, bytes } => &mut bytes[..usize::from(*len)],
                _ => return None,
            };
            let start = usize::from(number.offset);
            let col = usize::from(number.column);
            let count = usize::from(number.count);
            for (out, cell) in data[start..start + count]
                .iter_mut()
                .zip(&cells[col..col + count])
            {
                debug_assert!(cell.character.is_ascii_digit());
                *out = cell.character as u8;
            }
        }
        Some(line)
    }

    #[inline(never)]
    pub(super) fn bind_replay(
        &mut self,
        token: u64,
        line: &ScrollbackLine,
        change: Option<(&[TerminalCell], usize, usize)>,
        budget: usize,
    ) {
        let number = if let Some((cells, col, count)) = change {
            let Some(patch) = NumberPatch::new(line, cells, col, count) else {
                return;
            };
            Some(patch)
        } else {
            None
        };
        let cost = ReplayArchive::cost(line);
        if size_of::<ReplayArchives>() + cost > budget
            || !matches!(
                &line.data,
                CompressedLineData::Encoded(_)
                    | CompressedLineData::InlineEncoded { .. }
                    | CompressedLineData::InlinePlain(..)
            )
        {
            return;
        }
        let cache = self.replays.get_or_insert_with(Box::default);
        cache.entries.rotate_right(1);
        if let Some(old) = cache.entries[0].take() {
            cache.bytes -= ReplayArchive::cost(&old.line);
        }
        cache.entries[0] = Some(Box::new(ReplayArchive {
            token,
            number,
            line: WideTemplate::copy_archive(line),
        }));
        cache.bytes += cost;
        self.retain_within(budget);
    }

    #[inline(never)]
    fn retain_replays(&mut self, budget: usize) -> usize {
        let Some(cache) = self.replays.as_mut() else {
            return budget;
        };
        if cache.bytes + size_of::<ReplayArchives>() > budget {
            for entry in cache.entries.iter_mut().rev() {
                if cache.bytes + size_of::<ReplayArchives>() <= budget {
                    break;
                }
                if let Some(old) = entry.take() {
                    cache.bytes -= ReplayArchive::cost(&old.line);
                }
            }
            if cache.bytes == 0 {
                self.replays = None;
                return budget;
            }
        }
        budget - cache.bytes - size_of::<ReplayArchives>()
    }

    pub(super) fn set_preserve_blink(&mut self, preserve_blink: bool) {
        // Encoded examples carry the rendition chosen by the archive policy.
        if self.preserve_blink != preserve_blink {
            *self = Self {
                preserve_blink,
                ..Self::default()
            };
        }
    }

    #[inline]
    pub(super) fn retain_within(&mut self, budget: usize) -> usize {
        let budget = if self.replays.is_some() {
            self.retain_replays(budget)
        } else {
            budget
        };
        if self.template.as_ref().is_some_and(|template| {
            WideTemplate::bytes_for(&template.explicit_cells, &template.line) > budget
        }) {
            self.template = None;
        }
        let remaining = budget.saturating_sub(
            self.template
                .as_ref()
                .map_or(0, |t| WideTemplate::bytes_for(&t.explicit_cells, &t.line)),
        );
        let mut remaining = remaining;
        for slot in &mut self.alternate_templates {
            if slot
                .as_ref()
                .is_some_and(|t| WideTemplate::bytes_for(&t.explicit_cells, &t.line) > remaining)
            {
                *slot = None;
            }
            remaining = remaining.saturating_sub(
                slot.as_ref()
                    .map_or(0, |t| WideTemplate::bytes_for(&t.explicit_cells, &t.line)),
            );
        }
        if self
            .ascii_template
            .as_ref()
            .is_some_and(|t| WideTemplate::bytes_for(&t.explicit_cells, &t.line) > remaining)
        {
            self.ascii_template = None;
        }
        budget
    }

    #[cfg(test)]
    pub(super) fn reuse(
        &mut self,
        cells: &[TerminalCell],
        is_wrapped: bool,
        archive_end: usize,
    ) -> Option<ScrollbackLine> {
        self.reuse_in_shape(cells, is_wrapped, archive_end, SimilarBinding::default())
    }

    #[inline]
    pub(super) fn reuse_in_shape(
        &mut self,
        cells: &[TerminalCell],
        is_wrapped: bool,
        archive_end: usize,
        shape: SimilarBinding,
    ) -> Option<ScrollbackLine> {
        if let Some(row) =
            Self::reuse_template(&mut self.template, cells, is_wrapped, archive_end, shape)
        {
            return Some(row);
        }
        for slot in &mut self.alternate_templates {
            if let Some(row) = Self::reuse_template(slot, cells, is_wrapped, archive_end, shape) {
                std::mem::swap(&mut self.template, slot);
                return Some(row);
            }
        }
        Self::reuse_template(
            &mut self.ascii_template,
            cells,
            is_wrapped,
            archive_end,
            shape,
        )
    }

    #[inline]
    fn reuse_template(
        slot: &mut Option<Box<WideTemplate>>,
        cells: &[TerminalCell],
        is_wrapped: bool,
        archive_end: usize,
        shape: SimilarBinding,
    ) -> Option<ScrollbackLine> {
        let template = slot.as_mut()?;
        // A template ends at its last non-default cell. The current row is
        // entirely default beyond its tracked content bound.
        if archive_end < template.explicit_cells.len() {
            return None;
        }
        // A template that has never matched is unlikely to help a varying
        // stream. Observe still installs a new example after bounded misses.
        if !template.matched && template.consecutive_misses >= MISSES_BEFORE_COOLDOWN {
            return None;
        }
        let mut updated = SimilarBinding {
            token: shape.token,
            pairs: u64::MAX,
        };
        let row = if template.varied_text {
            template.rewrite_varied_text(cells, is_wrapped, archive_end)
        } else {
            template.reuse(cells, is_wrapped, archive_end, shape, &mut updated)
        };
        if row.is_some() {
            template.shape = updated;
            template.consecutive_misses = 0;
            template.matched = true;
        }
        row
    }

    #[cfg(test)]
    pub(super) fn observe(
        &mut self,
        cells: &[TerminalCell],
        line: &ScrollbackLine,
        budget: usize,
        archive_end: usize,
    ) {
        self.observe_in_shape(cells, line, budget, archive_end, SimilarBinding::default());
    }

    #[inline(never)]
    pub(super) fn observe_in_shape(
        &mut self,
        cells: &[TerminalCell],
        line: &ScrollbackLine,
        budget: usize,
        archive_end: usize,
        shape: SimilarBinding,
    ) {
        let budget = self.retain_within(budget);
        if !(32..=INLINE_COLUMNS).contains(&cells.len()) {
            return;
        }
        let super::CompressedLineData::Encoded(bytes) = &line.data else {
            return;
        };
        let ascii = matches!(bytes.get(..3), Some([0, b'S', 1 | 2]))
            || super::compact_ascii_spans::has_tag(bytes);
        // Palette templates patch the fixed one-selector-per-cell layout.
        if bytes.len() < 6 || (!ascii && !bytes.starts_with(&TAG)) {
            return;
        }
        // Match consecutive layouts before allocating an exemplar. Reuse
        // still validates the raw cells and the legacy admission bound.
        let columns = u64::from(u16::from_le_bytes([bytes[3], bytes[4]]));
        // Dense pairs and interleaved wide text can reuse their pen and
        // geometry when glyphs change. Sample their palette. For other
        // rows, sample text away from common counter prefixes and suffixes.
        let continuations = usize::from(line.reflow_wide_count);
        let dense = dense_wide_row(columns as usize, continuations);
        let interleaved = !dense && interleaved_wide_row(columns as usize, continuations);
        let anchor = if dense || interleaved {
            HEADER_LEN + 6
        } else {
            bytes.len().saturating_sub(32)
        };
        // Four bits for the codec id leave 31 for the admission sample.
        let sample =
            u32::from_le_bytes(bytes[anchor..anchor + 4].try_into().unwrap()) & 0x7fff_ffff;
        let format_count = if bytes[2] < 3 { 1 } else { bytes[5] };
        let layout = columns
            | ((bytes.len() as u64) << 8)
            | (u64::from(format_count) << 20)
            | (u64::from(line.is_wrapped) << 24)
            | (u64::from(dense) << 26)
            | (u64::from(interleaved) << 27)
            | (u64::from(bytes[2]) << 29)
            | (u64::from(sample) << 33);
        let (slot, last_layout) = if ascii {
            (&mut self.ascii_template, &mut self.last_ascii_layout)
        } else {
            (&mut self.template, &mut self.last_layout)
        };
        let differences = *last_layout ^ layout;
        let ignored_bits =
            LAYOUT_SEEN_TWICE | LAYOUT_VARIED_TEXT | if interleaved { LAYOUT_LENGTH } else { 0 };
        let repeated = differences & !ignored_bits == 0;
        let familiar_layout = repeated && *last_layout & LAYOUT_SEEN_TWICE != 0;
        // Re-emitting the text is useful only after this shape has shown
        // different UTF-8 lengths. Stable text uses the existing patch path.
        let varied_text = interleaved
            && repeated
            && (differences & LAYOUT_LENGTH != 0 || *last_layout & LAYOUT_VARIED_TEXT != 0);
        *last_layout = layout
            | (u64::from(repeated) * LAYOUT_SEEN_TWICE)
            | (u64::from(varied_text) * LAYOUT_VARIED_TEXT);
        if let Some(template) = slot {
            template.consecutive_misses = template.consecutive_misses.saturating_add(1);
            if template.consecutive_misses < MISSES_BEFORE_REPLACEMENT
                && !(familiar_layout
                    && !ascii
                    && self.alternate_templates.iter().any(Option::is_none))
            {
                return;
            }
            if ascii {
                *slot = None;
            }
        }
        let wide_bytes = self
            .template
            .iter()
            .chain(self.alternate_templates.iter().flatten())
            .map(|t| WideTemplate::bytes_for(&t.explicit_cells, &t.line))
            .sum();
        let allowance = if ascii {
            budget.saturating_sub(wide_bytes)
        } else {
            budget
        };
        if familiar_layout && WideTemplate::bytes_for(cells, line) <= allowance {
            if !ascii {
                self.alternate_templates.rotate_right(1);
                self.alternate_templates[0] = self.template.take();
                let mut available = budget.saturating_sub(WideTemplate::bytes_for(cells, line));
                for slot in &mut self.alternate_templates {
                    if slot.as_ref().is_some_and(|t| {
                        WideTemplate::bytes_for(&t.explicit_cells, &t.line) > available
                    }) {
                        *slot = None;
                    }
                    available =
                        available
                            .saturating_sub(slot.as_ref().map_or(0, |t| {
                                WideTemplate::bytes_for(&t.explicit_cells, &t.line)
                            }));
                }
                if self.ascii_template.as_ref().is_some_and(|t| {
                    WideTemplate::bytes_for(&t.explicit_cells, &t.line) > available
                }) {
                    self.ascii_template = None;
                }
            }
            self.record_encoded(cells, line, bytes, varied_text, archive_end, shape);
        }
    }

    #[cold]
    #[inline(never)]
    fn record_encoded(
        &mut self,
        cells: &[TerminalCell],
        line: &ScrollbackLine,
        bytes: &[u8],
        varied_text: bool,
        archive_end: usize,
        shape: SimilarBinding,
    ) {
        let ascii = matches!(bytes.get(..3), Some([0, b'S', 1 | 2]))
            || super::compact_ascii_spans::has_tag(bytes);
        let (text_start, active_columns, pen_runs, pen_witness) = if ascii {
            let (text_start, columns) = if super::compact_ascii_spans::has_tag(bytes) {
                let Some(encoded) =
                    super::compact_ascii_spans::decode(bytes, cells.len(), line.archive_flags)
                else {
                    return;
                };
                (super::compact_ascii_spans::HEADER_LEN, encoded.text.len())
            } else {
                let Some(encoded) =
                    ScrollbackLine::compact_ascii(bytes, cells.len(), line.archive_flags)
                else {
                    return;
                };
                (bytes.len() - encoded.text.len(), encoded.text.len())
            };
            if columns == 0 {
                return;
            }
            let runs = 1 + cells[..columns]
                .windows(2)
                .filter(|pair| {
                    pair[0].flags != pair[1].flags
                        || pair[0].foreground != pair[1].foreground
                        || pair[0].background != pair[1].background
                        || pair[0].hyperlink_id != pair[1].hyperlink_id
                })
                .count();
            let witness = cells
                .iter()
                .position(|cell| {
                    cell.foreground != Color::Default
                        || cell.background != Color::Default
                        || !cell.hyperlink_id.is_none()
                        || cell.flags.0 & !(super::PRINTED_SPACE_BIT | super::TAB_PADDING_BIT) != 0
                })
                .unwrap_or(0);
            (text_start, columns, runs, witness)
        } else {
            let Some(encoded) = decode(bytes, cells.len(), line.archive_flags) else {
                return;
            };
            let Some(witness) = cells
                .iter()
                .position(|cell| cell.flags.wide() || cell.flags.wide_continuation())
            else {
                return;
            };
            let runs = 1 + encoded
                .indices
                .bytes
                .windows(2)
                .filter(|pair| pair[0] != pair[1])
                .count();
            (
                bytes.len() - encoded.text.len(),
                encoded.indices.columns,
                runs,
                witness,
            )
        };
        // Store every non-default source cell, including raw decorations and
        // occupancy in the physical tail beyond the encoded text.
        let explicit_columns = cells[..archive_end]
            .iter()
            .rposition(|cell| *cell != TerminalCell::DEFAULT)
            .map_or(0, |last| last + 1);
        let slot = if ascii {
            &mut self.ascii_template
        } else {
            &mut self.template
        };
        let mut text_offsets = [0; INLINE_COLUMNS];
        let mut at = text_start;
        debug_assert!(active_columns <= INLINE_COLUMNS);
        for (offset, cell) in text_offsets.iter_mut().zip(&cells[..active_columns]) {
            debug_assert!(at <= usize::from(u16::MAX));
            *offset = at as u16;
            at += cell.character.len_utf8();
        }
        // A changed scalar can remove at most two adjacent cell transitions.
        // Store how many changes can keep the compact record strictly cheaper.
        let safe_patches = if bytes.len() < pen_runs * 9 {
            MAX_SCALAR_PATCHES
        } else {
            let runs = 1 + cells[..active_columns]
                .windows(2)
                .filter(|pair| pair[0] != pair[1])
                .count();
            ((runs * 9 - 1).saturating_sub(bytes.len()) / 18).min(MAX_SCALAR_PATCHES)
        };
        *slot = None;
        *slot = Some(Box::new(WideTemplate {
            shape,
            explicit_cells: cells[..explicit_columns]
                .iter()
                .map(TemplateCell::from_cell)
                .collect(),
            line: WideTemplate::copy_archive(line),
            text_start,
            text_offsets,
            active_columns,
            pen_runs,
            pen_witness,
            consecutive_misses: 0,
            safe_patches: safe_patches as u8,
            matched: false,
            varied_text,
            dense_rewrites_left: 0,
            dense_triples: dense_wide_row(active_columns, usize::from(line.reflow_wide_count))
                && pen_witness < active_columns
                && (active_columns - pen_witness) % 2 == 0
                && cells[pen_witness..active_columns]
                    .chunks_exact(2)
                    .all(|pair| pair[0].character.len_utf8() == 3 && pair[1].character == ' '),
            ascii,
            tag_only_colors: cells[..explicit_columns]
                .iter()
                .all(TemplateCell::uses_color_tags),
            #[cfg(target_arch = "x86_64")]
            rgb: cells[..explicit_columns].iter().all(dual_rgb),
        }));
    }
}

fn selector_bits(count: usize) -> u8 {
    match count {
        1 => 0,
        2 => 1,
        3..=4 => 2,
        _ => 4,
    }
}

struct ColumnSelectors<'a> {
    bytes: &'a [u8],
    columns: usize,
    bits: u8,
}

impl ColumnSelectors<'_> {
    #[inline]
    fn index(&self, column: usize) -> usize {
        match self.bits {
            8 => usize::from(self.bytes[column]),
            0 => 0,
            bits => {
                let position = column * usize::from(bits);
                let packed = self.bytes[position / 8] >> (position % 8);
                usize::from(packed & ((1 << bits) - 1))
            }
        }
    }

    fn unpack(&self, scratch: &mut [u8; INLINE_COLUMNS]) {
        match self.bits {
            0 => {}
            1 => expand_selectors(self.bytes, scratch, &SELECTORS_1),
            2 => expand_selectors(self.bytes, scratch, &SELECTORS_2),
            4 => expand_selectors(self.bytes, scratch, &SELECTORS_4),
            _ => unreachable!(),
        }
    }
}

const fn expanded_selectors<const BITS: usize, const GROUP: usize>() -> [[u8; GROUP]; 256] {
    let mut table = [[0; GROUP]; 256];
    let mut byte = 0;
    while byte < table.len() {
        let mut lane = 0;
        while lane < GROUP {
            table[byte][lane] = ((byte >> (lane * BITS)) & ((1 << BITS) - 1)) as u8;
            lane += 1;
        }
        byte += 1;
    }
    table
}

static SELECTORS_1: [[u8; 8]; 256] = expanded_selectors::<1, 8>();
static SELECTORS_2: [[u8; 4]; 256] = expanded_selectors::<2, 4>();
static SELECTORS_4: [[u8; 2]; 256] = expanded_selectors::<4, 2>();

fn expand_selectors<const GROUP: usize>(
    bytes: &[u8],
    scratch: &mut [u8],
    table: &[[u8; GROUP]; 256],
) {
    for (&packed, indices) in bytes.iter().zip(scratch.chunks_exact_mut(GROUP)) {
        indices.copy_from_slice(&table[usize::from(packed)]);
    }
}

pub(crate) struct CompactWide<'a> {
    palette: SmallVec<[TerminalCell; MAX_PENS]>,
    indices: ColumnSelectors<'a>,
    text: &'a str,
}

impl CompactWide<'_> {
    pub(super) fn cells(&self) -> impl Iterator<Item = TerminalCell> + '_ {
        self.text
            .chars()
            .enumerate()
            .map(|(column, character)| TerminalCell {
                character,
                ..self.palette[self.indices.index(column)]
            })
    }

    pub(super) fn packed_cell_prefix(&self, width: usize) -> Arc<[TerminalCell]> {
        let count = width.min(self.indices.columns);
        let mut indices = [0; INLINE_COLUMNS];
        self.indices.unpack(&mut indices);
        let mut cells = Arc::new_uninit_slice(width);
        let slots = Arc::get_mut(&mut cells).expect("new row is unique");
        let mut text = self.text.chars();
        for (target, &index) in slots[..count].iter_mut().zip(&indices[..count]) {
            target.write(TerminalCell {
                character: text
                    .next()
                    .expect("validated palette text covers its selectors"),
                ..self.palette[usize::from(index)]
            });
        }
        slots[count..].fill(MaybeUninit::new(TerminalCell::DEFAULT));
        // SAFETY: Both input slices of the first loop have count elements.
        // The loop initializes that prefix and the fill initializes the rest.
        unsafe { cells.assume_init() }
    }

    pub(super) fn decode_into(&self, target: &mut Vec<TerminalCell>, cols: usize) {
        let mut scratch;
        let indices = if self.indices.bits == 8 {
            self.indices.bytes
        } else {
            scratch = [0; INLINE_COLUMNS];
            self.indices.unpack(&mut scratch);
            &scratch[..self.indices.columns]
        };
        target.extend(
            self.text
                .chars()
                .zip(indices)
                .map(|(character, &index)| TerminalCell {
                    character,
                    ..self.palette[usize::from(index)]
                }),
        );
        target.resize(cols, TerminalCell::default());
    }
}

/// The checked payload and the two copy-related flags available for each pen.
pub(crate) struct WideSearchText<'a> {
    all_spaces_printed: bool,
    flags: [super::StyleFlags; MAX_PENS],
    indices: ColumnSelectors<'a>,
    text: &'a str,
}

impl<'a> WideSearchText<'a> {
    pub(crate) fn columns(&self) -> usize {
        self.indices.columns
    }

    pub(crate) fn text(&self) -> &'a str {
        self.text
    }

    /// Walk backward only when a formatted row has trailing blank text.
    pub(crate) fn trailing_text_cells(
        &self,
    ) -> impl Iterator<Item = (usize, char, bool, bool)> + '_ {
        (0..self.indices.columns)
            .rev()
            .zip(self.text.chars().rev())
            .map(|(column, character)| {
                let flags = self.flags[self.indices.index(column)];
                (
                    column,
                    character,
                    flags.wide_continuation(),
                    flags.printed_space() || (self.all_spaces_printed && character == ' '),
                )
            })
    }
}

pub(super) fn has_packed_tag(data: &[u8]) -> bool {
    data.starts_with(&PACKED_SELECTORS_TAG)
}

pub(super) fn has_tag(data: &[u8]) -> bool {
    data.starts_with(&TAG) || data.starts_with(&PACKED_SELECTORS_TAG)
}

pub(super) fn decode(data: &[u8], cols: usize, archive_flags: u8) -> Option<CompactWide<'_>> {
    let mut palette = SmallVec::new();
    let (indices, text) = decode_payload(
        data,
        cols,
        |_, foreground, background, [style, extra, low, high]| {
            palette.push(TerminalCell {
                character: ' ',
                foreground,
                background,
                flags: ScrollbackLine::decode_cell_flags(style, extra, archive_flags),
                hyperlink_id: HyperlinkId::from_raw(u16::from_le_bytes([low, high])),
            });
        },
    )?;
    Some(CompactWide {
        palette,
        indices,
        text,
    })
}

pub(super) fn decode_search(
    data: &[u8],
    cols: usize,
    archive_flags: u8,
) -> Option<WideSearchText<'_>> {
    let mut flags = [super::StyleFlags::default(); MAX_PENS];
    if data.starts_with(&NARROW_RUNS) {
        // All V10 glyphs occupy one column. No selector needs to be
        // unpacked to identify a printed space or a continuation.
        let runs = Runs::parse(data, cols, archive_flags)?;
        return Some(WideSearchText {
            all_spaces_printed: runs.printed,
            flags,
            indices: ColumnSelectors {
                bytes: &[],
                columns: runs.columns,
                bits: 0,
            },
            text: runs.text,
        });
    }
    let (indices, text) = decode_payload(data, cols, |index, _, _, [style, extra, _, _]| {
        flags[index] = ScrollbackLine::decode_cell_flags(style, extra, archive_flags);
    })?;
    Some(WideSearchText {
        all_spaces_printed: false,
        flags,
        indices,
        text,
    })
}

fn decode_payload(
    data: &[u8],
    cols: usize,
    mut pen: impl FnMut(usize, Color, Color, [u8; 4]),
) -> Option<(ColumnSelectors<'_>, &str)> {
    if !has_tag(data) {
        return None;
    }
    let columns = usize::from(u16::from_le_bytes(data.get(3..5)?.try_into().ok()?));
    let count = usize::from(*data.get(5)?);
    if columns == 0 || columns > cols || !(1..=MAX_PENS).contains(&count) {
        return None;
    }
    let mut pos = HEADER_LEN;
    for index in 0..count {
        let foreground = super::compact_ascii_spans::checked_color(data, &mut pos)?;
        let background = super::compact_ascii_spans::checked_color(data, &mut pos)?;
        let [style, extra, low, high]: [u8; 4] = data.get(pos..pos + 4)?.try_into().ok()?;
        if extra & 128 != 0 || (extra & 16 != 0 && extra & 8 == 0) {
            return None;
        }
        pos += 4;
        pen(index, foreground, background, [style, extra, low, high]);
    }
    let packed = data.starts_with(&PACKED_SELECTORS_TAG);
    if packed && columns > INLINE_COLUMNS {
        return None;
    }
    let bits = if packed { selector_bits(count) } else { 8 };
    let selector_size = (columns * usize::from(bits)).div_ceil(8);
    let indices_end = pos + selector_size;
    let indices = ColumnSelectors {
        bytes: data.get(pos..indices_end)?,
        columns,
        bits,
    };
    let text = data.get(indices_end..)?;
    if !(columns..=columns * 4).contains(&text.len()) {
        return None;
    }
    if packed {
        let invalid_selector = match count {
            3 => indices
                .bytes
                .iter()
                .any(|&byte| byte & (byte >> 1) & 0x55 != 0),
            5..=MAX_PENS => indices
                .bytes
                .iter()
                .any(|&byte| usize::from(byte & 15) >= count || usize::from(byte >> 4) >= count),
            _ => false,
        };
        if invalid_selector {
            return None;
        }
        let tail = (columns * usize::from(bits)) % 8;
        if tail != 0 && *indices.bytes.last()? >> tail != 0 {
            return None;
        }
    } else if usize::from(indices.bytes.iter().copied().max()?) >= count {
        return None;
    }
    let text = if text.len() >= SIMD_TEXT_MIN_BYTES {
        simdutf8::basic::from_utf8(text).ok()?
    } else {
        std::str::from_utf8(text).ok()?
    };
    (text.chars().count() == columns).then_some((indices, text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{
        ScrollbackContent, UnderlineStyle, ARCHIVE_EXTENDED_RENDITION, ARCHIVE_PRINTED_SPACES,
    };

    fn archive_data(line: &ScrollbackLine) -> &[u8] {
        let ScrollbackContent::Encoded(data) = line.content() else {
            panic!("wide row requires encoded storage");
        };
        data
    }

    #[test]
    fn packed_wide_columns_retain_distinct_partner_pens_and_search_positions() {
        for count in 1..=8 {
            let mut cells: Vec<_> = (0..96)
                .map(|n| TerminalCell {
                    character: char::from(b'a' + (n % 26) as u8),
                    foreground: Color::Green,
                    ..TerminalCell::DEFAULT
                })
                .collect();
            for i in 0..count {
                let col = 7 + i * 9;
                cells[col].character = '界';
                cells[col].flags.set_wide(true);
                cells[col].flags.set_blink(true);
                cells[col + 1].character = ' ';
                cells[col + 1].foreground = Color::Blue;
                cells[col + 1].background = Color::Red;
                cells[col + 1].flags.set_wide_continuation(true);
                cells[col + 2].character = ' ';
                cells[col + 2].flags.set_printed_space(true);
                cells[col + 3].character = ' ';
                cells[col + 3].flags.mark_untracked_drawn_space();
            }
            cells.resize(120, TerminalCell::DEFAULT);
            for preserve_blink in [false, true] {
                let make = |compact| {
                    ScrollbackLine::compress_with_policy(
                        &cells,
                        true,
                        preserve_blink,
                        None,
                        compact,
                    )
                };
                let (packed, legacy) = (make(true), make(false));
                assert_eq!(has_packed_tag(archive_data(&packed)), count < 8);
                assert_eq!(packed.decompress(), legacy.decompress());
                assert_eq!(
                    packed.reflow_wide_continuations(),
                    legacy.reflow_wide_continuations()
                );
                assert_eq!(
                    packed.decode_search_row(120, 4096),
                    legacy.decode_search_row(120, 4096)
                );
                assert_eq!(packed.drawn_space_end(), legacy.drawn_space_end());
                if count < 8 {
                    for end in [0, 8, 9, 10, 80, 96, 120] {
                        assert_eq!(
                            packed.paint_cells_in(0..end).unwrap().as_ref(),
                            &legacy.decompress()[..end]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn wide_palette_matches_legacy_cells_text_and_search() {
        let mut cells = Vec::new();
        for character in "client 倉庫 café e\u{301} 界🙂 server".chars() {
            let mut pen = TerminalCell {
                character,
                foreground: Color::Rgb(173, 122, 51),
                background: Color::Indexed(4),
                hyperlink_id: HyperlinkId::from_raw(300),
                ..TerminalCell::default()
            };
            pen.flags.set_protected(true);
            pen.flags.set_blink(true);
            pen.flags.set_overline(true);
            pen.flags.set_underline(UnderlineStyle::Curly);
            if matches!(character, '倉' | '庫' | '界' | '🙂') {
                pen.flags.set_wide(true);
                let mut continuation = TerminalCell {
                    foreground: Color::Red,
                    background: Color::Blue,
                    hyperlink_id: pen.hyperlink_id,
                    ..TerminalCell::default()
                };
                continuation.flags.set_wide_continuation(true);
                cells.extend([pen, continuation]);
            } else {
                pen.flags.set_printed_space(character == ' ');
                cells.push(pen);
            }
        }
        cells.resize(96, TerminalCell::default());
        cells[88].flags.mark_untracked_drawn_space();
        for blink in [false, true] {
            let legacy = ScrollbackLine::compress_with_policy(&cells, true, blink, None, false);
            let compact = ScrollbackLine::compress_with_policy(&cells, true, blink, None, true);
            assert!(has_tag(archive_data(&compact)));
            assert!(compact.search_encoded_bytes() * 2 < legacy.search_encoded_bytes());
            assert_eq!(legacy.decompress(), compact.decompress());
            let mut scratch = Vec::new();
            compact.decompress_into(&mut scratch);
            assert_eq!(legacy.decompress(), scratch);
            assert_eq!(legacy.reflow_content_len(), compact.reflow_content_len());
            assert_eq!(legacy.drawn_space_end(), compact.drawn_space_end());
            assert_eq!(legacy.search_text(), compact.search_text());
            assert_eq!(
                legacy.decode_search_row(96, 4096),
                compact.decode_search_row(96, 4096)
            );
            assert!(compact.decode_search_row(95, 4096).is_none());
            assert!(compact
                .decode_search_row(96, compact.search_encoded_bytes() - 1)
                .is_none());
            let visit = |line: &ScrollbackLine| {
                let mut seen = Vec::new();
                line.visit_search_cells(|column, cell| seen.push((column, cell)));
                seen
            };
            let text = |line: &ScrollbackLine| {
                let mut seen = Vec::new();
                line.visit_text_runs(|run| {
                    for col in run.column..run.column + run.count {
                        seen.push((col, run.character, run.printed_space, run.wide_continuation));
                    }
                });
                seen
            };
            assert_eq!(visit(&legacy), visit(&compact));
            assert_eq!(text(&legacy), text(&compact));
            let search = compact.wide_search_text().unwrap();
            let visited: Vec<_> = search
                .trailing_text_cells()
                .map(|(column, character, continuation, printed)| {
                    (column, character, printed, continuation)
                })
                .collect();
            assert!(text(&legacy).into_iter().rev().eq(visited));
            assert!(compact.ascii_cells_in(0..2).is_none());
        }
    }

    #[test]
    fn packed_selectors_preserve_columns_and_pens_at_each_byte_boundary() {
        let colors = [
            Color::Default,
            Color::Red,
            Color::Green,
            Color::Yellow,
            Color::Blue,
            Color::Magenta,
            Color::Cyan,
            Color::White,
            Color::BrightBlack,
            Color::BrightGreen,
            Color::BrightBlue,
            Color::BrightMagenta,
        ];
        let characters = ['├', '─', 'x', 'é', '£', ' ', 'r', 'Ω', 'ñ'];
        for pen_count in 1..=MAX_PENS {
            for columns in [15, 16, 17, 23, 31, 32, 33, 127, 128] {
                let cells = (0..columns)
                    .map(|column| {
                        let pen = column % pen_count;
                        let mut cell = TerminalCell {
                            character: characters[column % characters.len()],
                            foreground: colors[pen],
                            background: colors[colors.len() - 1 - pen],
                            ..TerminalCell::default()
                        };
                        cell.flags.set_dim(pen % 2 != 0);
                        cell.flags.set_blink(pen % 3 == 0);
                        cell.flags.set_overline(pen % 3 == 1);
                        cell.flags.set_concealed(pen % 3 == 2);
                        cell
                    })
                    .collect::<Vec<_>>();
                for preserve_blink in [false, true] {
                    let plain = encode(&cells, preserve_blink).unwrap();
                    let packed = encode_packed_named(&cells, preserve_blink).unwrap();
                    assert!(packed.starts_with(&PACKED_SELECTORS_TAG));
                    let selector_bytes =
                        (columns * usize::from(selector_bits(pen_count))).div_ceil(8);
                    assert_eq!(plain.len() - packed.len(), columns - selector_bytes);
                    let flags = ARCHIVE_EXTENDED_RENDITION;
                    let plain = decode(&plain, columns, flags).unwrap();
                    let decoded = decode(&packed, columns, flags).unwrap();
                    assert!(decoded.cells().eq(plain.cells()));
                    let mut decoded_page = Vec::new();
                    decoded.decode_into(&mut decoded_page, columns + 3);
                    assert!(decoded_page[..columns].iter().copied().eq(plain.cells()));
                    assert_eq!(decoded_page[columns..], [TerminalCell::default(); 3]);
                    let search = decode_search(&packed, columns, flags).unwrap();
                    assert_eq!(search.columns(), columns);
                    assert!(search.trailing_text_cells().eq(plain
                        .cells()
                        .collect::<Vec<_>>()
                        .into_iter()
                        .enumerate()
                        .rev()
                        .map(|(column, cell)| {
                            (
                                column,
                                cell.character,
                                cell.flags.wide_continuation(),
                                cell.flags.printed_space(),
                            )
                        })));
                }
            }
        }
    }

    #[test]
    fn packed_selectors_reject_out_of_range_indices_and_padding() {
        let cells = (0..17)
            .map(|column| TerminalCell {
                character: if column % 2 == 0 { '├' } else { 'x' },
                foreground: [Color::Default, Color::Yellow, Color::Cyan][column % 3],
                ..TerminalCell::default()
            })
            .collect::<Vec<_>>();
        let bytes = encode_packed_named(&cells, false).unwrap();
        for truncated in 0..bytes.len() {
            assert!(decode(&bytes[..truncated], cells.len(), 0).is_none());
        }
        let selector_start = HEADER_LEN + 3 * 6;
        let mut invalid = bytes.clone();
        invalid[selector_start] |= 3;
        assert!(decode_search(&invalid, cells.len(), 0).is_none());
        let mut invalid = bytes;
        invalid[selector_start + 4] |= 128;
        assert!(decode(&invalid, cells.len(), 0).is_none());
    }

    #[test]
    fn narrow_utf8_palette_rows_preserve_retained_cells_and_copy_geometry() {
        let mut cells = vec![TerminalCell::DEFAULT; 120];
        for (column, character) in "├── café v1.2.3 — Ελληνικά    build finished"
            .chars()
            .enumerate()
        {
            let pen = &mut cells[column];
            pen.character = character;
            if column < 3 {
                pen.flags.set_dim(true);
                pen.flags.set_protected(true);
            } else if column < 12 {
                pen.foreground = Color::Indexed(17);
                pen.background = Color::Rgb(11, 23, 47);
                pen.hyperlink_id = HyperlinkId::from_raw(41);
                pen.flags.set_blink(true);
                pen.flags.set_overline(true);
            }
            if character == ' ' {
                if column % 2 == 0 {
                    pen.flags.set_printed_space(true);
                } else {
                    pen.flags.mark_untracked_drawn_space();
                }
            }
        }
        cells[92].flags.mark_untracked_drawn_space();
        for wrapped in [false, true] {
            for preserve_blink in [false, true] {
                let legacy = ScrollbackLine::compress_with_policy(
                    &cells,
                    wrapped,
                    preserve_blink,
                    None,
                    false,
                );
                let packed = ScrollbackLine::compress_with_policy(
                    &cells,
                    wrapped,
                    preserve_blink,
                    None,
                    true,
                );
                assert!(has_tag(archive_data(&packed)));
                assert_eq!(packed.decompress(), legacy.decompress());
                assert_eq!(packed.search_text(), legacy.search_text());
                assert_eq!(
                    packed.decode_search_row(120, 4096),
                    legacy.decode_search_row(120, 4096)
                );
                assert_eq!(packed.reflow_content_len(), legacy.reflow_content_len());
                assert_eq!(packed.drawn_space_end(), legacy.drawn_space_end());
                assert_eq!(packed.reflow_wide_count, 0);
                assert!(packed.retained_bytes() < legacy.retained_bytes());
            }
        }

        // A row with too many distinct pens uses the existing run codec.
        for (column, cell) in cells[..MAX_PENS + 1].iter_mut().enumerate() {
            cell.foreground = Color::Indexed(column as u8);
        }
        let legacy = ScrollbackLine::compress_with_policy(&cells, false, false, None, false);
        let fallback = ScrollbackLine::compress_with_policy(&cells, false, false, None, true);
        assert_eq!(archive_data(&fallback), archive_data(&legacy));
    }

    #[test]
    fn search_preserves_copy_flags_across_utf8_widths() {
        let mut characters = vec![
            '\0',
            '\u{7f}',
            '\u{80}',
            '\u{7ff}',
            '\u{800}',
            '\u{10000}',
            ' ',
            ' ',
            '\u{10ffff}',
        ];
        let mut state = 0x7ad93bc1_u32;
        for _ in 0..192 {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            characters.extend(char::from_u32(state % 0x110000));
        }
        let cells: Vec<_> = characters
            .into_iter()
            .enumerate()
            .map(|(index, character)| {
                let pen = index % MAX_PENS;
                let mut cell = TerminalCell {
                    character: if pen >= MAX_PENS - 2 { ' ' } else { character },
                    foreground: Color::Indexed(pen as u8),
                    ..TerminalCell::default()
                };
                cell.flags.set_wide(pen == MAX_PENS - 3);
                cell.flags.set_wide_continuation(pen == MAX_PENS - 2);
                cell.flags.set_printed_space(pen == MAX_PENS - 1);
                cell
            })
            .collect();
        let legacy = ScrollbackLine::compress_with_policy(&cells, false, true, None, false);
        let archive = ScrollbackLine::compress_hosted_preserving_blink(&cells, false);
        assert_eq!(usize::from(archive_data(&archive)[5]), MAX_PENS);
        assert_eq!(archive.decompress(), legacy.decompress());
        assert_eq!(archive.reflow_content_len(), legacy.reflow_content_len());
        assert_eq!(archive.drawn_space_end(), legacy.drawn_space_end());
        assert_eq!(archive.search_text(), legacy.search_text());
        assert!(archive.retained_bytes() < legacy.retained_bytes());
        let wide = archive.wide_search_text().unwrap();
        let original: String = cells.iter().map(|cell| cell.character).collect();
        assert_eq!(wide.text(), original);
        assert!(wide
            .trailing_text_cells()
            .eq(cells.iter().enumerate().rev().map(|(column, cell)| (
                column,
                cell.character,
                cell.flags.wide_continuation(),
                cell.flags.printed_space(),
            ))));
    }

    #[test]
    fn malformed_palette_never_exposes_partial_cells() {
        let bytes = [
            0, b'S', 4, 2, 0, 2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 2, 0, 0, 0, 1, 0xe7, 0x95, 0x8c, b' ',
        ];
        let flags = ARCHIVE_EXTENDED_RENDITION | ARCHIVE_PRINTED_SPACES;
        let mut archived = ScrollbackLine::compress(&[TerminalCell::default(); 4], false);
        archived.archive_flags = flags;
        archived.data = super::super::CompressedLineData::Encoded(Box::from(bytes));
        assert!(archived.wide_search_text().is_some());
        assert!(decode(&bytes, 4, flags).is_some());
        assert!(decode(&bytes, 1, flags).is_none());
        for len in 0..bytes.len() {
            assert!(decode(&bytes[..len], 4, flags).is_none());
            archived.data = super::super::CompressedLineData::Encoded(Box::from(&bytes[..len]));
            assert!(archived.wide_search_text().is_none());
        }
        for (index, replacement) in [
            (3, 1),
            (5, 0),
            (5, MAX_PENS as u8 + 1),
            (6, 19),
            (9, 128),
            (18, 2),
            (20, 0xc0),
            (23, 0xff),
        ] {
            let mut invalid = bytes;
            invalid[index] = replacement;
            assert!(decode(&invalid, 4, flags).is_none());
            archived.data = super::super::CompressedLineData::Encoded(Box::from(invalid));
            assert!(archived.wide_search_text().is_none());
            assert_eq!(
                ScrollbackLine::decode_cells(&invalid, 4, flags),
                vec![TerminalCell::default(); 4]
            );
            ScrollbackLine::visit_encoded_cells(&invalid, 4, flags, |_, _| {
                panic!("invalid palette exposed a cell")
            });
        }
    }

    #[test]
    fn wide_palette_rejects_out_of_range_selectors_across_long_rows() {
        let columns = 137u16;
        let [low, high] = columns.to_le_bytes();
        let mut bytes = vec![0, b'S', 4, low, high, 1, 0, 0, 0, 0, 0, 0];
        let selectors = bytes.len();
        bytes.resize(selectors + usize::from(columns), 0);
        bytes.resize(selectors + 2 * usize::from(columns), b'x');
        assert!(decode(&bytes, usize::from(columns), 0).is_some());
        for column in 0..usize::from(columns) {
            bytes[selectors + column] = 1;
            assert!(decode(&bytes, usize::from(columns), 0).is_none());
            bytes[selectors + column] = 0;
        }
    }

    #[test]
    fn wide_palette_checks_long_utf8_payload_and_scalar_count() {
        let columns = 128;
        let mut bytes = vec![0, b'S', 4, columns as u8, 0, 1, 0, 0, 0, 0, 0, 0];
        bytes.resize(bytes.len() + columns, 0);
        let text_start = bytes.len();
        bytes.resize(text_start + columns, b'x');
        assert!(decode(&bytes, columns, 0).is_some());

        let end = bytes.len();
        // The payload length and selector count are valid in both cases.
        bytes[end - 2..].copy_from_slice(b"\xC2x");
        assert!(decode(&bytes, columns, 0).is_none());
        bytes[end - 2..].copy_from_slice(b"\xC2\xA2");
        assert!(decode(&bytes, columns, 0).is_none());
    }

    #[test]
    fn wide_palette_keeps_legacy_when_color_dense_or_runs_are_smaller() {
        let mut cells: Vec<_> = (0..24)
            .map(|index| {
                let mut cell = TerminalCell {
                    character: '界',
                    foreground: Color::Indexed(index),
                    ..TerminalCell::default()
                };
                cell.flags.set_wide(true);
                cell
            })
            .collect();
        let legacy = ScrollbackLine::compress_with_policy(&cells, false, false, None, false);
        let candidate = ScrollbackLine::compress_with_policy(&cells, false, false, None, true);
        assert_eq!(archive_data(&legacy), archive_data(&candidate));
        let repeated = cells[0];
        cells.fill(repeated);
        let legacy = ScrollbackLine::compress_with_policy(&cells, false, false, None, false);
        let candidate = ScrollbackLine::compress_with_policy(&cells, false, false, None, true);
        assert_eq!(archive_data(&legacy), archive_data(&candidate));
    }
}

#[cfg(test)]
mod template_tests {
    use super::*;
    use crate::grid::{
        RawRowId, ScrollbackContent, StyleFlags, TerminalGrid, ARCHIVE_SCRATCH_LIMIT,
    };

    fn wide_row() -> Vec<TerminalCell> {
        let mut cells = vec![TerminalCell::default(); 120];
        cells[0].character = '1';
        cells[1].character = '2';
        for (index, character) in "倉庫界🙂年仓储试验中文組件工事完成".chars().enumerate()
        {
            let column = 3 + 2 * index;
            cells[column].character = character;
            cells[column].foreground = Color::Rgb(22, 54, 178);
            cells[column].flags.set_wide(true);
            cells[column + 1].foreground = cells[column].foreground;
            cells[column + 1].flags.set_wide_continuation(true);
        }
        cells[118].flags.mark_untracked_drawn_space();
        cells
    }

    fn fresh(cells: &[TerminalCell], wrapped: bool) -> ScrollbackLine {
        ScrollbackLine::compress_with_policy(cells, wrapped, false, None, true)
    }

    fn assert_same(actual: &ScrollbackLine, expected: &ScrollbackLine) {
        let (ScrollbackContent::Encoded(actual_bytes), ScrollbackContent::Encoded(expected_bytes)) =
            (actual.content(), expected.content())
        else {
            panic!("expected V4 archive");
        };
        assert!(has_tag(actual_bytes));
        assert_eq!(actual_bytes, expected_bytes);
        assert_eq!(actual.archive_flags, expected.archive_flags);
        assert_eq!(actual.is_wrapped, expected.is_wrapped);
        assert_eq!(actual.raw_row_id(), expected.raw_row_id());
        assert_eq!(actual.reflow_content_len(), expected.reflow_content_len());
        assert_eq!(
            actual.reflow_wide_continuations,
            expected.reflow_wide_continuations
        );
        assert_eq!(actual.drawn_space_end(), expected.drawn_space_end());
        assert_eq!(actual.retained_bytes(), expected.retained_bytes());
        assert_eq!(actual.decompress(), expected.decompress());
        assert_eq!(actual.row_annotations(), expected.row_annotations());
        assert_eq!(
            actual.underline_color_runs(),
            expected.underline_color_runs()
        );
    }

    #[test]
    fn template_reuses_scalars_without_changing_bytes_or_reflow_geometry() {
        let cells = wide_row();
        let reference = fresh(&cells, true);
        let mut cache = WideArchiveCache::default();
        for _ in 0..2 {
            cache.observe(&cells, &reference, ARCHIVE_SCRATCH_LIMIT, cells.len());
            assert!(cache.template.is_none());
        }
        cache.observe(&cells, &reference, ARCHIVE_SCRATCH_LIMIT, cells.len());
        assert!(cache.template.is_some());
        let mut next = cells.clone();
        next[0].character = '3';
        next[1].character = '7';
        next[3].character = '前';
        next[9].character = '🌱';
        assert_same(
            &cache.reuse(&next, true, next.len()).unwrap(),
            &fresh(&next, true),
        );
        assert!(cache.reuse(&next, false, next.len()).is_none());
        for (column, character) in [(0, 'é'), (0, ' '), (1, '\u{10000}'), (117, '7')] {
            let mut changed = cells.clone();
            changed[column].character = character;
            assert!(cache.reuse(&changed, true, changed.len()).is_none());
        }
        let mut changed = cells.clone();
        changed[3].hyperlink_id = HyperlinkId::from_raw(8);
        assert!(cache.reuse(&changed, true, changed.len()).is_none());
        changed = cells;
        changed[118].flags = StyleFlags::default();
        assert!(cache.reuse(&changed, true, changed.len()).is_none());
    }

    #[test]
    fn template_keeps_exact_state_at_the_scalar_patch_limit() {
        let cells = wide_row();
        let reference = fresh(&cells, true);
        let mut cache = WideArchiveCache::default();
        let mut certified = WideArchiveCache::default();
        for _ in 0..3 {
            cache.observe(&cells, &reference, ARCHIVE_SCRATCH_LIMIT, cells.len());
            certified.observe_in_shape(
                &cells,
                &reference,
                ARCHIVE_SCRATCH_LIMIT,
                cells.len(),
                SimilarBinding {
                    token: 7,
                    pairs: u64::MAX,
                },
            );
        }
        let columns: Vec<_> = cells
            .iter()
            .enumerate()
            .filter_map(|(column, cell)| (cell.character.len_utf8() == 3).then_some(column))
            .collect();
        for count in [
            0,
            1,
            MAX_SCALAR_PATCHES - 1,
            MAX_SCALAR_PATCHES,
            MAX_SCALAR_PATCHES + 1,
        ] {
            let mut next = cells.clone();
            for &column in &columns[..count] {
                next[column].character = '甲';
            }
            assert_same(
                &cache.reuse(&next, true, next.len()).unwrap(),
                &fresh(&next, true),
            );
            CERTIFIED_PATCH_SCANS.with(|hits| hits.set(0));
            let reused = certified.reuse_in_shape(
                &next,
                true,
                next.len(),
                SimilarBinding {
                    token: 7,
                    pairs: u64::MAX,
                },
            );
            assert_eq!(CERTIFIED_PATCH_SCANS.with(|hits| hits.get()), 1);
            assert_same(
                &reused.expect("certified rows can also rewrite dense text"),
                &fresh(&next, true),
            );
        }
    }

    #[test]
    fn template_shape_transfer_includes_edits_back_to_the_previous_template() {
        let original = wide_row();
        let stored = fresh(&original, false);
        let mut cache = WideArchiveCache::default();
        for _ in 0..3 {
            cache.observe(&original, &stored, ARCHIVE_SCRATCH_LIMIT, original.len());
        }
        let mut source = original.clone();
        source[0].character = '7';
        source[3].character = '城';
        source[11].character = '龍';
        let mut first = source.clone();
        first[0].character = original[0].character;
        first[11].character = original[11].character;
        let binding = SimilarBinding {
            token: 42,
            pairs: 1 | (1 << 5),
        };
        let actual = cache
            .reuse_in_shape(&first, false, first.len(), binding)
            .unwrap();
        assert_same(&actual, &fresh(&first, false));
        // These positions agree with the older template in the first
        // observed member. The unedited source must still patch both.
        for col in [1, 5, 9, 23, 7, 1, 3] {
            let mut current = source.clone();
            current[col].character = match source[col].character.len_utf8() {
                1 => '4',
                3 => '界',
                4 => '🌱',
                _ => unreachable!(),
            };
            let proof = SimilarBinding {
                token: 42,
                pairs: 1 << (col / 2),
            };
            let actual = cache
                .reuse_in_shape(&current, false, current.len(), proof)
                .unwrap();
            assert_same(&actual, &fresh(&current, false));
            let actual = cache
                .reuse_in_shape(
                    &source,
                    false,
                    source.len(),
                    SimilarBinding {
                        token: 42,
                        pairs: 0,
                    },
                )
                .unwrap();
            assert_same(&actual, &fresh(&source, false));
        }
        // A differing UTF-8 length cannot use the old byte offsets.
        let mut shorter = source.clone();
        shorter[9].character = '界';
        assert!(cache
            .reuse_in_shape(
                &shorter,
                false,
                shorter.len(),
                SimilarBinding {
                    token: 42,
                    pairs: 1 << 4
                }
            )
            .is_none());
    }

    #[test]
    fn template_shape_pair_masks_cover_every_column_and_odd_tail() {
        for len in [79, 127, 128] {
            let source: Vec<_> = (0..len)
                .map(|i| TerminalCell {
                    character: char::from(b'A' + (i % 26) as u8),
                    foreground: Color::Rgb(3, 11, 171),
                    background: Color::Rgb(5, 92, 109),
                    ..TerminalCell::default()
                })
                .collect();
            let mut stored = source.clone();
            stored[0].character = '0';
            stored[len - 1].character = '1';
            let mut cache = WideArchiveCache::default();
            let binding = SimilarBinding {
                token: 5,
                pairs: 1 | (1 << ((len - 1) / 2)),
            };
            for _ in 0..3 {
                cache.observe_in_shape(
                    &stored,
                    &fresh(&stored, false),
                    ARCHIVE_SCRATCH_LIMIT,
                    len,
                    binding,
                );
            }
            CERTIFIED_PATCH_SCANS.with(|v| v.set(0));
            for col in (0..len).rev() {
                let mut changed = source.clone();
                changed[col].character = '!';
                let proof = SimilarBinding {
                    token: 5,
                    pairs: 1 << (col / 2),
                };
                let actual = cache.reuse_in_shape(&changed, false, len, proof).unwrap();
                let reference = fresh(&changed, false);
                let (ScrollbackContent::Encoded(a), ScrollbackContent::Encoded(b)) =
                    (actual.content(), reference.content())
                else {
                    panic!("expected encoded ASCII")
                };
                assert_eq!(a, b);
                assert_eq!(actual.decompress(), reference.decompress());
                assert_eq!(actual.retained_bytes(), reference.retained_bytes());
                assert!(owned_cache_bytes(&cache) <= ARCHIVE_SCRATCH_LIMIT);
            }
            assert_eq!(CERTIFIED_PATCH_SCANS.with(|v| v.get()), len);
        }
    }

    #[test]
    fn template_rechecks_rle_admission_when_scalar_changes_merge_runs() {
        let mut cells = vec![
            TerminalCell {
                character: 'a',
                ..TerminalCell::default()
            };
            40
        ];
        for (index, cell) in cells.iter_mut().enumerate() {
            cell.flags.set_wide(true);
            if index <= 10 && index % 2 == 0 {
                cell.character = 'b';
            }
        }
        let reference = fresh(&cells, false);
        let mut cache = WideArchiveCache::default();
        for _ in 0..2 {
            cache.observe(&cells, &reference, ARCHIVE_SCRATCH_LIMIT, cells.len());
            assert!(cache.template.is_none());
        }
        cache.observe(&cells, &reference, ARCHIVE_SCRATCH_LIMIT, cells.len());
        assert_eq!(cache.template.as_ref().unwrap().safe_patches, 0);
        assert!(cache.reuse(&cells, false, cells.len()).is_some());
        cells[2].character = 'a';
        assert!(encode(&cells, false).is_none());
        assert!(cache.reuse(&cells, false, cells.len()).is_none());
    }

    #[test]
    fn template_falls_back_can_reseed_and_fits_remaining_archive_scratch() {
        let cells = wide_row();
        let reference = fresh(&cells, false);
        let budget = WideTemplate::bytes_for(&cells, &reference);
        let mut cache = WideArchiveCache::default();
        for _ in 0..3 {
            cache.observe(&cells, &reference, budget - 1, cells.len());
        }
        assert!(cache.template.is_none());
        cache.observe(&cells, &reference, budget, cells.len());
        assert!(cache.reuse(&cells, false, cells.len()).is_some());
        let mut changed = cells.clone();
        for cell in &mut changed[3..34] {
            cell.foreground = Color::Indexed(23);
        }
        let expected = fresh(&changed, false);
        let mut first_hit = None;
        for index in 0..MISSES_BEFORE_REPLACEMENT {
            if let Some(actual) = cache.reuse(&changed, false, changed.len()) {
                assert_same(&actual, &expected);
                first_hit.get_or_insert(index);
            } else {
                cache.observe(&changed, &expected, ARCHIVE_SCRATCH_LIMIT, changed.len());
            }
            assert!(owned_cache_bytes(&cache) <= ARCHIVE_SCRATCH_LIMIT);
        }
        // A spare slot admits a familiar shape after three observations.
        assert_eq!(first_hit, Some(3));
        cache.observe(&changed, &expected, 0, changed.len());
        assert_eq!(owned_cache_bytes(&cache), 0);
    }

    #[test]
    fn dense_archive_rechecks_layout_and_resumes_sparse_updates() {
        let mut original = vec![TerminalCell::default(); 100];
        for (cell, glyph) in original.iter_mut().zip("éab: ".chars()) {
            cell.character = glyph;
        }
        for pair in original[5..85].chunks_exact_mut(2) {
            pair[0].flags.set_wide(true);
            pair[0].character = '界';
            pair[1].flags.set_wide_continuation(true);
        }
        let reference = fresh(&original, false);
        let mut cache = WideArchiveCache::default();
        for _ in 0..3 {
            cache.observe(&original, &reference, ARCHIVE_SCRATCH_LIMIT, original.len());
        }
        let mut changed = original.clone();
        changed[0].character = 'ö';
        for (index, pair) in changed[5..85].chunks_exact_mut(2).enumerate() {
            pair[0].character = char::from_u32(0x4e00 + index as u32).unwrap();
        }
        assert!(cache.template.as_ref().unwrap().dense_triples);
        for row in [&changed, &original, &changed] {
            assert_same(
                &cache.reuse(row, false, row.len()).unwrap(),
                &fresh(row, false),
            );
        }
        let remaining = cache.template.as_ref().unwrap().dense_rewrites_left;
        assert!(remaining > 0);
        let mut sparse = original.clone();
        sparse[5].character = '語';
        let expected = fresh(&sparse, false);
        for _ in 0..=remaining {
            assert_same(
                &cache.reuse(&sparse, false, sparse.len()).unwrap(),
                &expected,
            );
        }
        assert_eq!(cache.template.as_ref().unwrap().dense_rewrites_left, 0);
        assert_same(
            &cache.reuse(&changed, false, changed.len()).unwrap(),
            &fresh(&changed, false),
        );
        let mut restyled = changed.clone();
        restyled[5].foreground = Color::Rgb(55, 86, 121);
        assert!(cache.reuse(&restyled, false, restyled.len()).is_none());
        let mut partner = changed.clone();
        partner[62].background = Color::Indexed(7);
        assert!(cache.reuse(&partner, false, partner.len()).is_none());
        for (column, glyph) in [
            (90, 'Z'),
            (6, 'X'),
            (83, '🙂'),
            (82, 'a'),
            (1, 'é'),
            (47, 'é'),
            (73, ' '),
            (63, 'x'),
        ] {
            let mut invalid = changed.clone();
            invalid[column].character = glyph;
            assert!(cache.reuse(&invalid, false, invalid.len()).is_none());
        }
    }

    #[test]
    fn dense_template_can_rewrite_every_glyph_in_the_text_span() {
        let mut first = vec![TerminalCell::default(); 120];
        for pair in first[..48].chunks_exact_mut(2) {
            pair[0].character = '界';
            pair[0].flags.set_wide(true);
            pair[1].flags.set_wide_continuation(true);
        }
        let mut second = first.clone();
        for pair in second[..48].chunks_exact_mut(2) {
            pair[0].character = '语';
        }
        let first_archive = fresh(&first, false);
        let second_archive = fresh(&second, false);
        let mut cache = WideArchiveCache::default();
        cache.observe(&first, &first_archive, ARCHIVE_SCRATCH_LIMIT, first.len());
        cache.observe(
            &second,
            &second_archive,
            ARCHIVE_SCRATCH_LIMIT,
            second.len(),
        );
        assert!(cache.template.is_none());
        cache.observe(&first, &first_archive, ARCHIVE_SCRATCH_LIMIT, first.len());
        assert_same(
            &cache.reuse(&second, false, second.len()).unwrap(),
            &second_archive,
        );
        second[8].character = '🙂';
        assert!(cache.reuse(&second, false, second.len()).is_none());
    }

    #[test]
    fn interleaved_template_reemits_variable_utf8_with_identical_archive_metadata() {
        fn row(number: usize, glyph: impl Fn(usize) -> char) -> Vec<TerminalCell> {
            let mut cells = vec![TerminalCell::DEFAULT; 120];
            for (cell, digit) in cells[..4].iter_mut().zip(format!("{number:04}").chars()) {
                cell.character = digit;
            }
            for (index, group) in cells[5..41].chunks_exact_mut(3).enumerate() {
                group[0].character = glyph(index);
                group[0].foreground = Color::Rgb(51, 122, 173);
                group[0].flags.set_wide(true);
                group[1].foreground = group[0].foreground;
                group[1].flags.set_wide_continuation(true);
                group[2].flags.mark_untracked_drawn_space();
            }
            cells[118].flags.mark_untracked_drawn_space();
            cells
        }
        let stable = row(0, |_| '界');
        let stable_archive = fresh(&stable, false);
        let mut cache = WideArchiveCache::default();
        for _ in 0..3 {
            cache.observe(
                &stable,
                &stable_archive,
                ARCHIVE_SCRATCH_LIMIT,
                stable.len(),
            );
        }
        assert!(!cache.template.as_ref().unwrap().varied_text);
        assert_same(
            &cache.reuse(&stable, false, stable.len()).unwrap(),
            &stable_archive,
        );

        let mut cache = WideArchiveCache::default();
        for (number, glyph) in ['界', '🙂', '♥'].into_iter().enumerate() {
            let cells = row(number, |_| glyph);
            cache.observe(
                &cells,
                &fresh(&cells, false),
                ARCHIVE_SCRATCH_LIMIT,
                cells.len(),
            );
        }
        assert!(cache.template.as_ref().unwrap().varied_text);
        let mut cells = row(40, |index| ['🇨', '🚀', '❣', '界', '👍'][index % 5]);
        assert_same(
            &cache.reuse(&cells, false, cells.len()).unwrap(),
            &fresh(&cells, false),
        );
        cells[5].character = ' ';
        assert!(cache.reuse(&cells, false, cells.len()).is_none());
        cells[5].character = '🌱';
        cells[6].background = Color::Red;
        assert!(cache.reuse(&cells, false, cells.len()).is_none());
        cells[6].background = Color::Default;
        cells[118].flags = StyleFlags::default();
        assert!(cache.reuse(&cells, false, cells.len()).is_none());
    }

    #[test]
    fn varied_template_rechecks_legacy_admission_at_the_new_encoded_length() {
        let mut cells = vec![TerminalCell::DEFAULT; 120];
        for group in cells[..24].chunks_exact_mut(3) {
            group[0].character = '界';
            group[0].flags.set_wide(true);
            group[1].flags.set_wide_continuation(true);
        }
        for (index, cell) in cells[24..].iter_mut().enumerate() {
            cell.character = if index % 2 == 0 { 'a' } else { 'b' };
        }
        let mut cache = WideArchiveCache::default();
        for character in ['界', '🙂', '語'] {
            cells[0].character = character;
            cache.observe(
                &cells,
                &fresh(&cells, false),
                ARCHIVE_SCRATCH_LIMIT,
                cells.len(),
            );
        }
        assert!(cache.template.as_ref().unwrap().varied_text);
        assert_same(
            &cache.reuse(&cells, false, cells.len()).unwrap(),
            &fresh(&cells, false),
        );
        for cell in &mut cells[24..] {
            cell.character = 'a';
        }
        assert!(encode(&cells, false).is_none());
        assert!(cache.reuse(&cells, false, cells.len()).is_none());
    }

    #[test]
    fn cache_waits_for_consecutive_matching_interior_samples() {
        let mut first = vec![TerminalCell::default(); 32];
        for pair in first[..30].chunks_exact_mut(2) {
            pair[0].character = '界';
            pair[0].flags.set_wide(true);
            pair[1].flags.set_wide_continuation(true);
        }
        let mut second = first.clone();
        // The eight final wide cells each contribute three UTF-8 bytes and
        // one continuation space to the encoded row.
        second[14].character = '语';
        let first_archive = fresh(&first, false);
        let second_archive = fresh(&second, false);
        let (ScrollbackContent::Encoded(before), ScrollbackContent::Encoded(after)) =
            (first_archive.content(), second_archive.content())
        else {
            panic!("expected V4 archives");
        };
        assert!(has_tag(before) && has_tag(after));
        assert_eq!(before.len(), after.len());
        let anchor = before.len() - 32;
        assert_eq!(&before[..anchor], &after[..anchor]);
        assert_ne!(&before[anchor..anchor + 4], &after[anchor..anchor + 4]);
        let mut cache = WideArchiveCache::default();
        for _ in 0..3 {
            cache.observe(&first, &first_archive, ARCHIVE_SCRATCH_LIMIT, first.len());
            cache.observe(
                &second,
                &second_archive,
                ARCHIVE_SCRATCH_LIMIT,
                second.len(),
            );
            assert!(cache.template.is_none());
        }
        cache.observe(
            &second,
            &second_archive,
            ARCHIVE_SCRATCH_LIMIT,
            second.len(),
        );
        assert!(cache.template.is_none());
        cache.observe(
            &second,
            &second_archive,
            ARCHIVE_SCRATCH_LIMIT,
            second.len(),
        );
        assert_same(
            &cache.reuse(&second, false, second.len()).unwrap(),
            &second_archive,
        );
    }

    #[test]
    fn cache_admits_the_maximum_width_within_remaining_scratch() {
        let scratch = Vec::<u8>::with_capacity(4096);
        let budget = ARCHIVE_SCRATCH_LIMIT - scratch.capacity();
        let mut cells = vec![TerminalCell::default(); INLINE_COLUMNS];
        for pair in cells.chunks_exact_mut(2) {
            pair[0].character = '界';
            pair[0].flags.set_wide(true);
            pair[1].flags.set_wide_continuation(true);
        }
        let reference = fresh(&cells, true);
        let mut cache = WideArchiveCache::default();
        for _ in 0..3 {
            cache.observe(&cells, &reference, budget, cells.len());
        }
        let template = cache.template.as_deref().unwrap();
        let ScrollbackContent::Encoded(bytes) = template.line.content() else {
            panic!("expected V4 archive");
        };
        let geometry = &template.line.reflow_wide_continuations;
        assert!(geometry.spilled());
        let owned = size_of::<WideTemplate>()
            + size_of_val(template.explicit_cells.as_ref())
            + bytes.len()
            + geometry.capacity() * size_of::<u16>();
        assert!(scratch.capacity() + owned <= ARCHIVE_SCRATCH_LIMIT);
        assert_same(&cache.reuse(&cells, true, cells.len()).unwrap(), &reference);
        cells.push(TerminalCell::default());
        let longer = fresh(&cells, true);
        assert!(cache.reuse(&cells, true, cells.len()).is_none());
        let mut wider_cache = WideArchiveCache::default();
        for _ in 0..3 {
            wider_cache.observe(&cells, &longer, budget, cells.len());
        }
        assert!(wider_cache.template.is_none());
    }

    #[test]
    fn cache_waits_for_consecutive_matching_layouts() {
        let first = wide_row();
        let mut second = first.clone();
        second[100].character = '界';
        let first_archive = fresh(&first, false);
        let second_archive = fresh(&second, false);
        let mut cache = WideArchiveCache::default();
        for _ in 0..16 {
            cache.observe(&first, &first_archive, ARCHIVE_SCRATCH_LIMIT, first.len());
            cache.observe(
                &second,
                &second_archive,
                ARCHIVE_SCRATCH_LIMIT,
                second.len(),
            );
            assert!(cache.template.is_none());
        }
        cache.observe(
            &second,
            &second_archive,
            ARCHIVE_SCRATCH_LIMIT,
            second.len(),
        );
        assert!(cache.template.is_none());
        cache.observe(
            &second,
            &second_archive,
            ARCHIVE_SCRATCH_LIMIT,
            second.len(),
        );
        assert_same(
            &cache.reuse(&second, false, second.len()).unwrap(),
            &second_archive,
        );
        assert!(cache.reuse(&first, false, first.len()).is_none());
    }

    #[test]
    fn template_cooldown_rechecks_a_repeating_stream_after_bounded_misses() {
        let cells = multi_slot_rows().pop().unwrap();
        let mut cache = WideArchiveCache::default();
        warm_multiple_shapes(&mut cache);
        assert!(cache.alternate_templates.iter().all(Option::is_some));
        // Exercise a never-matched primary with no spare admission slot.
        cache.template.as_mut().unwrap().matched = false;
        let mut changed = cells.clone();
        changed[3].foreground = Color::Blue;
        let expected = fresh(&changed, false);
        for index in 0..MISSES_BEFORE_REPLACEMENT {
            assert!(cache.reuse(&changed, false, changed.len()).is_none());
            cache.observe(&changed, &expected, ARCHIVE_SCRATCH_LIMIT, changed.len());
            if index + 1 == MISSES_BEFORE_COOLDOWN {
                assert!(cache.reuse(&cells, false, cells.len()).is_none());
            }
        }
        assert_same(
            &cache.reuse(&changed, false, changed.len()).unwrap(),
            &expected,
        );
    }

    #[test]
    fn narrow_archive_trims_an_existing_template_when_scratch_is_full() {
        let cells = wide_row();
        let mut cache = WideArchiveCache::default();
        let mut scratch = Vec::new();
        let mut grid = TerminalGrid::new(1, cells.len());
        grid[0].copy_from_slice(&cells);
        for _ in 0..3 {
            grid.archive_row_compact_cached(0, false, &mut scratch, &mut cache);
        }
        assert!(cache.template.is_some());

        grid[0].fill(TerminalCell::default());
        let expected = grid.archive_row_compact(0, false, &mut scratch);
        scratch.reserve_exact(ARCHIVE_SCRATCH_LIMIT);
        let actual = grid.archive_row_compact_cached(0, false, &mut scratch, &mut cache);
        assert!(cache.template.is_none());
        assert_eq!(actual.retained_bytes(), expected.retained_bytes());
        assert_eq!(actual.decompress(), expected.decompress());
    }

    #[test]
    fn default_suffix_checks_every_cell_across_block_boundaries() {
        let mut marked = TerminalCell::DEFAULT;
        marked.flags.mark_untracked_drawn_space();
        for len in 0..=super::super::ARCHIVE_ERASE_BLOCK_CELLS * 3 {
            let mut cells = vec![TerminalCell::DEFAULT; len];
            assert!(default_suffix(&cells));
            for column in 0..len {
                cells[column] = marked;
                assert!(!default_suffix(&cells), "length {len}, column {column}");
                cells[column] = TerminalCell::DEFAULT;
            }
        }
    }

    #[test]
    fn template_rechecks_raw_cells_in_the_implicit_default_suffix() {
        let mut cells = wide_row();
        cells[118] = TerminalCell::DEFAULT;
        let reference = fresh(&cells, false);
        let mut cache = WideArchiveCache::default();
        for _ in 0..3 {
            cache.observe(&cells, &reference, ARCHIVE_SCRATCH_LIMIT, cells.len());
        }
        let suffix_column = 80;
        assert!(cache.template.as_ref().unwrap().explicit_cells.len() <= suffix_column);
        assert_same(
            &cache.reuse(&cells, false, cells.len()).unwrap(),
            &reference,
        );

        let mut protected = TerminalCell::DEFAULT;
        protected.flags.set_protected(true);
        let mut marked = TerminalCell::DEFAULT;
        marked.flags.mark_untracked_drawn_space();
        for changed in [
            protected,
            marked,
            TerminalCell {
                character: '界',
                ..TerminalCell::DEFAULT
            },
            TerminalCell {
                foreground: Color::Indexed(0),
                ..TerminalCell::DEFAULT
            },
            TerminalCell {
                background: Color::Rgb(0, 0, 0),
                ..TerminalCell::DEFAULT
            },
            TerminalCell {
                hyperlink_id: HyperlinkId::from_raw(3),
                ..TerminalCell::DEFAULT
            },
        ] {
            cells[suffix_column] = changed;
            assert!(cache.reuse(&cells, false, cells.len()).is_none());
        }
    }

    #[test]
    fn template_capture_uses_current_row_identity_and_decorations() {
        let cells = wide_row();
        let mut cache = WideArchiveCache::default();
        let mut scratch = Vec::new();
        let mut grid = TerminalGrid::new(2, cells.len());
        grid[0].copy_from_slice(&cells);
        grid.row_ids_mut()[0] = RawRowId::new(100);
        grid.set_cluster_text(0, 0, "1\u{301}");
        grid.set_underline_color(0, 0..3, Color::Red);
        for _ in 0..2 {
            grid.archive_row_compact_cached(0, true, &mut scratch, &mut cache);
        }
        let first = grid.archive_row_compact_cached(0, true, &mut scratch, &mut cache);
        assert!(cache.template.is_some());
        grid.get_mut(0, 0).character = '5';
        grid.row_ids_mut()[0] = RawRowId::new(101);
        grid.set_cluster_text(0, 0, "5\u{308}");
        grid.set_underline_color(0, 0..3, Color::Default);
        grid.set_underline_color(0, 4..10, Color::Blue);
        assert!(cache.reuse(&grid[0], false, grid[0].len()).is_some());
        let cached = grid.archive_row_compact_cached(0, true, &mut scratch, &mut cache);
        let expected = grid.archive_row_compact(0, true, &mut Vec::new());
        assert_same(&cached, &expected);
        assert_ne!(first.row_annotations(), cached.row_annotations());
        assert_ne!(first.underline_color_runs(), cached.underline_color_runs());
        assert_ne!(first.raw_row_id(), cached.raw_row_id());
    }
    fn multi_slot_rows() -> Vec<Vec<TerminalCell>> {
        [43, 47, 51, 55]
            .into_iter()
            .map(|end| {
                let mut cells = wide_row();
                cells[118] = TerminalCell::DEFAULT;
                cells[end - 1].character = 'X';
                cells
            })
            .collect()
    }

    fn owned_cache_bytes(cache: &WideArchiveCache) -> usize {
        let replay_bytes = cache.replays.as_ref().map_or(0, |items| {
            let actual = items
                .entries
                .iter()
                .flatten()
                .map(|slot| {
                    size_of_val(slot.as_ref()) + slot.line.retained_bytes()
                        - size_of::<ScrollbackLine>()
                })
                .sum::<usize>();
            assert_eq!(items.bytes, actual);
            size_of_val(items.as_ref()) + actual
        });
        cache
            .template
            .iter()
            .chain(cache.alternate_templates.iter().flatten())
            .chain(cache.ascii_template.iter())
            .map(|t| WideTemplate::bytes_for(&t.explicit_cells, &t.line))
            .sum::<usize>()
            + replay_bytes
    }

    fn warm_multiple_shapes(cache: &mut WideArchiveCache) {
        for cells in multi_slot_rows() {
            let row = fresh(&cells, false);
            for _ in 0..MISSES_BEFORE_REPLACEMENT + 3 {
                if let Some(reused) = cache.reuse(&cells, false, cells.len()) {
                    assert_same(&reused, &row);
                } else {
                    cache.observe(&cells, &row, ARCHIVE_SCRATCH_LIMIT, cells.len());
                }
                assert!(owned_cache_bytes(cache) <= ARCHIVE_SCRATCH_LIMIT);
            }
        }
    }

    #[test]
    fn replay_patches_short_and_erased_ascii_without_reencoding_the_suffix() {
        let mut cache = WideArchiveCache::default();
        let mut id = 0;
        for &(erased, suffix) in &[
            (false, "/a"),
            (false, "/ready"),
            (true, "/ready-to-archive-0123456789"),
        ] {
            for count in 1..=16 {
                let blank = TerminalCell {
                    foreground: if erased { Color::Cyan } else { Color::Default },
                    ..TerminalCell::default()
                };
                let mut cells = vec![blank; 120];
                let first = format!("key={:0count$}{suffix}", 1);
                for (target, character) in cells.iter_mut().zip(first.chars()) {
                    target.character = character;
                    target.foreground = Color::Cyan;
                }
                let row = fresh(&cells, false);
                let ScrollbackContent::Encoded(bytes) = row.content() else {
                    panic!("expected styled text")
                };
                if erased {
                    assert!(bytes.starts_with(&[0, b'S', 2]));
                }
                if bytes.len() <= super::super::INLINE_ENCODED_BYTES {
                    assert!(matches!(row.data, CompressedLineData::InlineEncoded { .. }));
                }
                id += 1;
                cache.bind_replay(id, &row, Some((&cells, 4, count)), ARCHIVE_SCRATCH_LIMIT);
                for digits in [
                    b"0000000000000000",
                    b"9999999999999999",
                    b"0123456789012345",
                ] {
                    for (cell, &byte) in cells[4..4 + count].iter_mut().zip(digits) {
                        cell.character = char::from(byte);
                    }
                    let patched = cache.replay_row(id, &cells).unwrap();
                    let cold = fresh(&cells, false);
                    let (ScrollbackContent::Encoded(actual), ScrollbackContent::Encoded(expected)) =
                        (patched.content(), cold.content())
                    else {
                        panic!("expected styled text")
                    };
                    assert_eq!(actual, expected);
                    assert_eq!(patched.decompress(), cold.decompress());
                    assert_eq!(patched.retained_bytes(), cold.retained_bytes());
                    assert_eq!(patched.reflow_content_len(), cold.reflow_content_len());
                    assert!(owned_cache_bytes(&cache) <= ARCHIVE_SCRATCH_LIMIT);
                }
            }
        }
    }

    #[test]
    fn exact_replays_share_the_existing_archive_scratch_budget() {
        let mut cache = WideArchiveCache::default();
        warm_multiple_shapes(&mut cache);
        let rows = multi_slot_rows();
        for (n, cells) in rows.iter().cycle().take(41).enumerate() {
            let row = fresh(cells, false);
            let id = n as u64 + 1;
            cache.bind_replay(id, &row, None, ARCHIVE_SCRATCH_LIMIT);
            assert_same(&cache.replay_row(id, cells).unwrap(), &row);
            assert!(owned_cache_bytes(&cache) <= ARCHIVE_SCRATCH_LIMIT);
            if n % 3 == 0 {
                cache.observe(cells, &row, ARCHIVE_SCRATCH_LIMIT, cells.len());
                assert!(owned_cache_bytes(&cache) <= ARCHIVE_SCRATCH_LIMIT);
            }
        }
        assert!(cache.replay_row(1, &[]).is_none());
        for budget in (0..=ARCHIVE_SCRATCH_LIMIT).rev().step_by(113) {
            cache.retain_within(budget);
            assert!(owned_cache_bytes(&cache) <= budget);
        }
        cache.retain_within(0);
        assert_eq!(owned_cache_bytes(&cache), 0);
    }

    #[test]
    fn wide_slots_preserve_exact_archive_bytes_and_charge_across_alternating_shapes() {
        let mut cache = WideArchiveCache::default();
        warm_multiple_shapes(&mut cache);
        assert!(cache.template.is_some());
        assert!(cache.alternate_templates.iter().all(Option::is_some));
        let rows = multi_slot_rows();
        for round in 0..128 {
            for index in [0, 2, 1, 3] {
                let mut cells = rows[index].clone();
                cells[0].character = char::from(b'0' + (round % 10) as u8);
                cells[1].character = char::from(b'0' + ((round / 10) % 10) as u8);
                let expected = fresh(&cells, false);
                let actual = cache.reuse(&cells, false, cells.len()).unwrap();
                assert_same(&actual, &expected);
                assert_eq!(
                    actual.reflow_wide_continuations.capacity(),
                    expected.reflow_wide_continuations.capacity()
                );
                assert!(owned_cache_bytes(&cache) <= ARCHIVE_SCRATCH_LIMIT);
            }
        }
        for original in rows {
            assert!(cache.reuse(&original, true, original.len()).is_none());
            let mut cells = original.clone();
            cells[4].background = Color::Rgb(1, 2, 3);
            assert!(cache.reuse(&cells, false, cells.len()).is_none());
            let mut cells = original.clone();
            cells[119].flags.set_protected(true);
            assert!(cache.reuse(&cells, false, cells.len()).is_none());
            let mut cells = original;
            cells[3].character = ' ';
            assert!(cache.reuse(&cells, false, cells.len()).is_none());
        }
    }

    #[test]
    fn wide_slots_and_ascii_share_the_scratch_allowance_and_trim_in_priority_order() {
        let mut cache = WideArchiveCache::default();
        warm_multiple_shapes(&mut cache);
        let mut ascii = vec![TerminalCell::DEFAULT; 80];
        for (index, cell) in ascii[..64].iter_mut().enumerate() {
            cell.character = char::from(b'a' + (index % 26) as u8);
            cell.foreground = Color::Rgb(44, 88, 122);
        }
        let row = fresh(&ascii, false);
        for _ in 0..MISSES_BEFORE_REPLACEMENT + 3 {
            if let Some(reused) = cache.reuse(&ascii, false, ascii.len()) {
                assert_eq!(reused.retained_bytes(), row.retained_bytes());
                assert_eq!(reused.decompress(), row.decompress());
            } else {
                cache.observe(&ascii, &row, ARCHIVE_SCRATCH_LIMIT, ascii.len());
            }
            assert!(owned_cache_bytes(&cache) <= ARCHIVE_SCRATCH_LIMIT);
        }
        assert!(cache.ascii_template.is_some());
        let rows = multi_slot_rows();
        for _ in 0..16 {
            for cells in &rows {
                assert_same(
                    &cache.reuse(cells, false, cells.len()).unwrap(),
                    &fresh(cells, false),
                );
                let actual = cache.reuse(&ascii, false, ascii.len()).unwrap();
                let (ScrollbackContent::Encoded(actual_bytes), ScrollbackContent::Encoded(bytes)) =
                    (actual.content(), row.content())
                else {
                    panic!("expected encoded ASCII");
                };
                assert_eq!(actual_bytes, bytes);
                assert_eq!(actual.retained_bytes(), row.retained_bytes());
                assert!(owned_cache_bytes(&cache) <= ARCHIVE_SCRATCH_LIMIT);
            }
        }
        for budget in (0..=ARCHIVE_SCRATCH_LIMIT).rev().step_by(257) {
            cache.retain_within(budget);
            assert!(owned_cache_bytes(&cache) <= budget);
        }
        cache.retain_within(0);
        assert!(cache.template.is_none());
        assert!(cache.alternate_templates.iter().all(Option::is_none));
        assert!(cache.ascii_template.is_none());
    }
    #[test]
    fn template_scalar_offsets_patch_every_wide_column_past_one_byte_offsets() {
        let mut cells = vec![TerminalCell::DEFAULT; INLINE_COLUMNS];
        for (index, pair) in cells.chunks_exact_mut(2).enumerate() {
            pair[0].character = if index % 2 == 0 { '界' } else { '🙂' };
            pair[0].flags.set_wide(true);
            pair[0].foreground = Color::Rgb(33, 77, 121);
            pair[1].flags.set_wide_continuation(true);
            pair[1].foreground = pair[0].foreground;
        }
        for wrapped in [false, true] {
            let expected = fresh(&cells, wrapped);
            let mut cache = WideArchiveCache::default();
            for _ in 0..3 {
                cache.observe(&cells, &expected, ARCHIVE_SCRATCH_LIMIT, cells.len());
            }
            let template = cache.template.as_ref().unwrap();
            assert!(template.text_offsets[INLINE_COLUMNS - 1] > u16::from(u8::MAX));
            for column in (0..INLINE_COLUMNS).step_by(2) {
                let mut next = cells.clone();
                next[column].character = if next[column].character.len_utf8() == 3 {
                    '前'
                } else {
                    '🚀'
                };
                assert_same(
                    &cache.reuse(&next, wrapped, next.len()).unwrap(),
                    &fresh(&next, wrapped),
                );
            }
        }
    }
    #[test]
    fn narrow_run_space_bitmap_preserves_every_column_and_partial_byte() {
        if !crate::graphemes::palette_narrow('│') {
            return;
        }
        for width in 16..=INLINE_COLUMNS {
            let mut cells: Vec<_> = (0..width)
                .map(|column| TerminalCell {
                    character: if column == 0 {
                        '│'
                    } else {
                        char::from(b'a' + (column % 26) as u8)
                    },
                    foreground: Color::Green,
                    ..TerminalCell::DEFAULT
                })
                .collect();
            let record = ((3u16 << 7) | (width - 1) as u16).to_le_bytes();
            for column in 0..width {
                let saved = cells[column].character;
                cells[column].character = ' ';
                let (bytes, bitmap) = encode_narrow_runs(&cells, &[record]).unwrap();
                assert_eq!(bitmap, 1u128 << column, "width {width}, column {column}");
                let expected: String = cells.iter().map(|cell| cell.character).collect();
                assert_eq!(
                    super::super::foreground_runs::Runs::parse(&bytes, width, 0)
                        .unwrap()
                        .text,
                    expected
                );
                cells[column].character = saved;
            }
        }
    }
}

#[cfg(test)]
#[path = "encoded_template_tests.rs"]
mod encoded_template_tests;

#[cfg(test)]
#[test]
fn packed_ascii_tail_keeps_wide_columns_and_pen_transitions() {
    for columns in [16, 17, 32, 79, 80, 128] {
        let mut cells = (0..columns)
            .map(|i| TerminalCell {
                character: char::from(b'A' + (i % 26) as u8),
                ..TerminalCell::default()
            })
            .collect::<Vec<_>>();
        cells[0].foreground = super::Color::Red;
        cells[2].character = '界';
        cells[2].flags.set_wide(true);
        cells[3].character = ' ';
        cells[3].flags.set_wide_continuation(true);
        cells[columns - 2].character = 'é';
        cells[columns - 2].flags.set_blink(true);
        cells[columns - 1].character = ' ';
        cells[columns - 1].flags.set_printed_space(true);
        for preserve_blink in [false, true] {
            let reference = encode(&cells, preserve_blink).unwrap();
            let candidate = encode_packed_named(&cells, preserve_blink).unwrap();
            assert!(candidate.starts_with(&PACKED_SELECTORS_TAG));
            let decoded = decode(&candidate, columns, 0).unwrap();
            let expected = decode(&reference, columns, 0).unwrap();
            assert!(decoded.cells().eq(expected.cells()));
        }
    }
}
