use super::{Color, CompressedLineData, HyperlinkId, ScrollbackLine, TerminalCell};
use smallvec::SmallVec;

const TAG: [u8; 3] = [0, b'S', 4];
const HEADER_LEN: usize = 6;
const MAX_PENS: usize = 8;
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
        } else if let Some(index) = palette.iter().position(|&cached| cached == key) {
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

const MAX_SCALAR_PATCHES: usize = 8;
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

/// One undecorated example of a repeated Hosted wide row.
#[derive(Default)]
pub(crate) struct WideArchiveCache {
    template: Option<Box<WideTemplate>>,
    last_layout: u64,
}

struct WideTemplate {
    explicit_cells: Box<[TerminalCell]>,
    line: ScrollbackLine,
    text_start: usize,
    active_columns: usize,
    pen_runs: usize,
    wide_witness: usize,
    consecutive_misses: u8,
    matched: bool,
    varied_text: bool,
}

impl WideTemplate {
    fn bytes_for(cells: &[TerminalCell], line: &ScrollbackLine) -> usize {
        size_of::<Self>() + size_of_val(cells) + line.retained_bytes() - size_of::<ScrollbackLine>()
    }

    fn copy_archive(source: &ScrollbackLine) -> ScrollbackLine {
        Self::copy_with_data(source, || source.data.clone())
    }

    fn copy_with_data(
        source: &ScrollbackLine,
        data: impl FnOnce() -> CompressedLineData,
    ) -> ScrollbackLine {
        // A normal SmallVec clone may grow to a different capacity. Archive
        // accounting includes that capacity, so keep the exact allocation.
        let geometry = &source.reflow_wide_continuations;
        let mut reflow_wide_continuations = SmallVec::with_capacity(geometry.capacity());
        reflow_wide_continuations.extend_from_slice(geometry);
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
    fn reuse(&self, cells: &[TerminalCell], is_wrapped: bool) -> Option<ScrollbackLine> {
        if cells.len() != self.line.columns() || is_wrapped != self.line.is_wrapped {
            return None;
        }
        let last = self.active_columns - 1;
        if cells[self.wide_witness].flags != self.explicit_cells[self.wide_witness].flags
            || cells[last].flags != self.explicit_cells[last].flags
            || (cells[last].character == ' ') != (self.explicit_cells[last].character == ' ')
            || cells
                .get(self.active_columns)
                .is_some_and(|cell| cell.character != ' ')
        {
            return None;
        }
        let (prefix, suffix) = cells.split_at(self.explicit_cells.len());
        let mut changes = SmallVec::<[usize; MAX_SCALAR_PATCHES]>::new();
        for (column, (current, old)) in prefix.iter().zip(&self.explicit_cells).enumerate() {
            if current.flags != old.flags
                || current.hyperlink_id != old.hyperlink_id
                || current.foreground != old.foreground
                || current.background != old.background
            {
                return None;
            }
            if current.character == old.character {
                continue;
            }
            if changes.len() == MAX_SCALAR_PATCHES {
                return self.rewrite_dense_text(cells, column);
            }
            if current.character == ' '
                || old.character == ' '
                || current.character.len_utf8() != old.character.len_utf8()
            {
                return None;
            }
            changes.push(column);
        }
        if !default_suffix(suffix) {
            return None;
        }
        // The text span and reflow metadata are unchanged. Recheck the
        // admission bound only when character runs may affect the decision.
        let super::CompressedLineData::Encoded(bytes) = &self.line.data else {
            return None;
        };
        if !changes.is_empty() && self.reaches_legacy_bound(cells, bytes, bytes.len()) {
            return None;
        }
        let mut row = Self::copy_archive(&self.line);
        let super::CompressedLineData::Encoded(bytes) = &mut row.data else {
            return None;
        };
        let mut column = 0;
        let mut at = self.text_start;
        for changed in changes {
            at += cells[column..changed]
                .iter()
                .map(|cell| cell.character.len_utf8())
                .sum::<usize>();
            at += cells[changed].character.encode_utf8(&mut bytes[at..]).len();
            column = changed + 1;
        }
        debug_assert_eq!(row.retained_bytes(), self.line.retained_bytes());
        Some(row)
    }

    #[inline]
    fn reaches_legacy_bound(&self, cells: &[TerminalCell], bytes: &[u8], size: usize) -> bool {
        if size < self.pen_runs * 9 {
            return false;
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
    ) -> Option<ScrollbackLine> {
        if cells.len() != self.line.columns() || is_wrapped != self.line.is_wrapped {
            return None;
        }
        let (text, remainder) = cells.split_at(self.active_columns);
        let (trailing, suffix) =
            remainder.split_at(self.explicit_cells.len() - self.active_columns);
        if trailing != &self.explicit_cells[self.active_columns..] || !default_suffix(suffix) {
            return None;
        }
        let mut staged = [0; INLINE_COLUMNS * 4];
        let mut text_len = 0;
        // The raw pen and blank geometry determine the palette, selectors,
        // reflow metadata and archived space markers.
        for (cell, example) in text.iter().zip(&self.explicit_cells) {
            if cell.flags != example.flags
                || cell.hyperlink_id != example.hyperlink_id
                || cell.foreground != example.foreground
                || cell.background != example.background
                || (cell.character == ' ') != (example.character == ' ')
            {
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

    #[cold]
    #[inline(never)]
    fn rewrite_dense_text(
        &self,
        cells: &[TerminalCell],
        unchecked: usize,
    ) -> Option<ScrollbackLine> {
        if !dense_wide_row(
            self.active_columns,
            usize::from(self.line.reflow_wide_count),
        ) {
            return None;
        }
        let (prefix, suffix) = cells.split_at(self.explicit_cells.len());
        for (current, old) in prefix[unchecked..]
            .iter()
            .zip(&self.explicit_cells[unchecked..])
        {
            if current.flags != old.flags
                || current.hyperlink_id != old.hyperlink_id
                || current.foreground != old.foreground
                || current.background != old.background
                || (current.character != old.character
                    && (current.character == ' '
                        || old.character == ' '
                        || current.character.len_utf8() != old.character.len_utf8()))
            {
                return None;
            }
        }
        if !default_suffix(suffix) {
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
        let mut at = self.text_start;
        for cell in &prefix[..self.active_columns] {
            at += cell.character.encode_utf8(&mut bytes[at..]).len();
        }
        debug_assert_eq!(at, bytes.len());
        debug_assert_eq!(row.retained_bytes(), self.line.retained_bytes());
        Some(row)
    }
}

impl WideArchiveCache {
    #[inline]
    pub(super) fn retain_within(&mut self, budget: usize) {
        if self.template.as_ref().is_some_and(|template| {
            WideTemplate::bytes_for(&template.explicit_cells, &template.line) > budget
        }) {
            self.template = None;
        }
    }

    #[inline]
    pub(super) fn reuse(
        &mut self,
        cells: &[TerminalCell],
        is_wrapped: bool,
    ) -> Option<ScrollbackLine> {
        let template = self.template.as_mut()?;
        // A template that has never matched is unlikely to help a varying
        // stream. Observe still installs a new example after bounded misses.
        if !template.matched && template.consecutive_misses >= MISSES_BEFORE_COOLDOWN {
            return None;
        }
        let row = if template.varied_text {
            template.rewrite_varied_text(cells, is_wrapped)
        } else {
            template.reuse(cells, is_wrapped)
        };
        if row.is_some() {
            template.consecutive_misses = 0;
            template.matched = true;
        }
        row
    }

    #[inline(never)]
    pub(super) fn observe(&mut self, cells: &[TerminalCell], line: &ScrollbackLine, budget: usize) {
        self.retain_within(budget);
        if !(32..=INLINE_COLUMNS).contains(&cells.len()) {
            return;
        }
        let super::CompressedLineData::Encoded(bytes) = &line.data else {
            return;
        };
        if !has_tag(bytes) {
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
        let sample = u32::from_le_bytes(bytes[anchor..anchor + 4].try_into().unwrap());
        let layout = columns
            | ((bytes.len() as u64) << 8)
            | (u64::from(bytes[5]) << 20)
            | (u64::from(line.is_wrapped) << 24)
            | (u64::from(dense) << 26)
            | (u64::from(interleaved) << 27)
            | (u64::from(sample) << 32);
        let differences = self.last_layout ^ layout;
        let ignored_bits =
            LAYOUT_SEEN_TWICE | LAYOUT_VARIED_TEXT | if interleaved { LAYOUT_LENGTH } else { 0 };
        let repeated = differences & !ignored_bits == 0;
        let familiar_layout = repeated && self.last_layout & LAYOUT_SEEN_TWICE != 0;
        // Re-emitting the text is useful only after this shape has shown
        // different UTF-8 lengths. Stable text uses the existing patch path.
        let varied_text = interleaved
            && repeated
            && (differences & LAYOUT_LENGTH != 0 || self.last_layout & LAYOUT_VARIED_TEXT != 0);
        self.last_layout = layout
            | (u64::from(repeated) * LAYOUT_SEEN_TWICE)
            | (u64::from(varied_text) * LAYOUT_VARIED_TEXT);
        if let Some(template) = &mut self.template {
            template.consecutive_misses = template.consecutive_misses.saturating_add(1);
            if template.consecutive_misses < MISSES_BEFORE_REPLACEMENT {
                return;
            }
            self.template = None;
        }
        if familiar_layout && WideTemplate::bytes_for(cells, line) <= budget {
            self.record_encoded(cells, line, bytes, varied_text);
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
    ) {
        let Some(encoded) = decode(bytes, cells.len(), line.archive_flags) else {
            return;
        };
        let Some(wide_witness) = cells
            .iter()
            .position(|cell| cell.flags.wide() || cell.flags.wide_continuation())
        else {
            return;
        };
        let text_start = bytes.len() - encoded.text.len();
        let active_columns = encoded.indices.len();
        let pen_runs = 1 + encoded
            .indices
            .windows(2)
            .filter(|pair| pair[0] != pair[1])
            .count();
        // Store every non-default source cell, including raw decorations and
        // occupancy in the physical tail beyond the encoded text.
        let explicit_columns = cells
            .iter()
            .rposition(|cell| *cell != TerminalCell::DEFAULT)
            .map_or(0, |last| last + 1);
        self.template = None;
        self.template = Some(Box::new(WideTemplate {
            explicit_cells: cells[..explicit_columns].into(),
            line: WideTemplate::copy_archive(line),
            text_start,
            active_columns,
            pen_runs,
            wide_witness,
            consecutive_misses: 0,
            matched: false,
            varied_text,
        }));
    }
}

pub(crate) struct CompactWide<'a> {
    palette: SmallVec<[TerminalCell; MAX_PENS]>,
    indices: &'a [u8],
    text: &'a str,
}

impl CompactWide<'_> {
    pub(super) fn cells(&self) -> impl Iterator<Item = TerminalCell> + '_ {
        self.text
            .chars()
            .zip(self.indices)
            .map(|(character, &index)| TerminalCell {
                character,
                ..self.palette[usize::from(index)]
            })
    }

    pub(super) fn decode_into(&self, target: &mut Vec<TerminalCell>, cols: usize) {
        target.extend(self.cells());
        target.resize(cols, TerminalCell::default());
    }
}

/// The checked payload and the two copy-related flags available for each pen.
pub(crate) struct WideSearchText<'a> {
    flags: [super::StyleFlags; MAX_PENS],
    indices: &'a [u8],
    text: &'a str,
}

impl<'a> WideSearchText<'a> {
    pub(crate) fn columns(&self) -> usize {
        self.indices.len()
    }

    pub(crate) fn text(&self) -> &'a str {
        self.text
    }

    /// Walk backward only when a formatted row has trailing blank text.
    pub(crate) fn trailing_text_cells(
        &self,
    ) -> impl Iterator<Item = (usize, char, bool, bool)> + '_ {
        self.indices
            .iter()
            .enumerate()
            .rev()
            .zip(self.text.chars().rev())
            .map(|((column, &index), character)| {
                let flags = self.flags[usize::from(index)];
                (
                    column,
                    character,
                    flags.wide_continuation(),
                    flags.printed_space(),
                )
            })
    }
}

pub(super) fn has_tag(data: &[u8]) -> bool {
    data.starts_with(&TAG)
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
    let (indices, text) = decode_payload(data, cols, |index, _, _, [style, extra, _, _]| {
        flags[index] = ScrollbackLine::decode_cell_flags(style, extra, archive_flags);
    })?;
    Some(WideSearchText {
        flags,
        indices,
        text,
    })
}

fn decode_payload(
    data: &[u8],
    cols: usize,
    mut pen: impl FnMut(usize, Color, Color, [u8; 4]),
) -> Option<(&[u8], &str)> {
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
    let indices_end = pos + columns;
    let indices = data.get(pos..indices_end)?;
    let text = data.get(indices_end..)?;
    if !(columns..=columns * 4).contains(&text.len())
        || usize::from(indices.iter().copied().max()?) >= count
    {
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
                    character: if pen >= 6 { ' ' } else { character },
                    foreground: Color::Indexed(pen as u8),
                    ..TerminalCell::default()
                };
                cell.flags.set_wide(pen == 5);
                cell.flags.set_wide_continuation(pen == 6);
                cell.flags.set_printed_space(pen == 7);
                cell
            })
            .collect();
        let archive = ScrollbackLine::compress_hosted_preserving_blink(&cells, false);
        assert_eq!(usize::from(archive_data(&archive)[5]), MAX_PENS);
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
            (5, 9),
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
            cache.observe(&cells, &reference, ARCHIVE_SCRATCH_LIMIT);
            assert!(cache.template.is_none());
        }
        cache.observe(&cells, &reference, ARCHIVE_SCRATCH_LIMIT);
        assert!(cache.template.is_some());
        let mut next = cells.clone();
        next[0].character = '3';
        next[1].character = '7';
        next[3].character = '前';
        next[9].character = '🌱';
        assert_same(&cache.reuse(&next, true).unwrap(), &fresh(&next, true));
        assert!(cache.reuse(&next, false).is_none());
        for (column, character) in [(0, 'é'), (0, ' '), (1, '\u{10000}'), (117, '7')] {
            let mut changed = cells.clone();
            changed[column].character = character;
            assert!(cache.reuse(&changed, true).is_none());
        }
        let mut changed = cells.clone();
        changed[3].hyperlink_id = HyperlinkId::from_raw(8);
        assert!(cache.reuse(&changed, true).is_none());
        changed = cells;
        changed[118].flags = StyleFlags::default();
        assert!(cache.reuse(&changed, true).is_none());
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
            cache.observe(&cells, &reference, ARCHIVE_SCRATCH_LIMIT);
            assert!(cache.template.is_none());
        }
        cache.observe(&cells, &reference, ARCHIVE_SCRATCH_LIMIT);
        assert!(cache.reuse(&cells, false).is_some());
        cells[2].character = 'a';
        assert!(encode(&cells, false).is_none());
        assert!(cache.reuse(&cells, false).is_none());
    }

    #[test]
    fn template_falls_back_can_reseed_and_fits_remaining_archive_scratch() {
        let cells = wide_row();
        let reference = fresh(&cells, false);
        let budget = WideTemplate::bytes_for(&cells, &reference);
        let mut cache = WideArchiveCache::default();
        for _ in 0..3 {
            cache.observe(&cells, &reference, budget - 1);
        }
        assert!(cache.template.is_none());
        cache.observe(&cells, &reference, budget);
        assert!(cache.reuse(&cells, false).is_some());
        let mut changed = cells.clone();
        for cell in &mut changed[3..34] {
            cell.foreground = Color::Indexed(23);
        }
        let expected = fresh(&changed, false);
        for _ in 1..MISSES_BEFORE_REPLACEMENT {
            assert!(cache.reuse(&changed, false).is_none());
            cache.observe(&changed, &expected, ARCHIVE_SCRATCH_LIMIT);
        }
        assert!(cache.reuse(&changed, false).is_none());
        cache.observe(&changed, &expected, ARCHIVE_SCRATCH_LIMIT);
        assert_same(&cache.reuse(&changed, false).unwrap(), &expected);
        cache.observe(&changed, &expected, 0);
        assert!(cache.template.is_none());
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
        cache.observe(&first, &first_archive, ARCHIVE_SCRATCH_LIMIT);
        cache.observe(&second, &second_archive, ARCHIVE_SCRATCH_LIMIT);
        assert!(cache.template.is_none());
        cache.observe(&first, &first_archive, ARCHIVE_SCRATCH_LIMIT);
        assert_same(&cache.reuse(&second, false).unwrap(), &second_archive);
        second[8].character = '🙂';
        assert!(cache.reuse(&second, false).is_none());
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
            cache.observe(&stable, &stable_archive, ARCHIVE_SCRATCH_LIMIT);
        }
        assert!(!cache.template.as_ref().unwrap().varied_text);
        assert_same(&cache.reuse(&stable, false).unwrap(), &stable_archive);

        let mut cache = WideArchiveCache::default();
        for (number, glyph) in ['界', '🙂', '♥'].into_iter().enumerate() {
            let cells = row(number, |_| glyph);
            cache.observe(&cells, &fresh(&cells, false), ARCHIVE_SCRATCH_LIMIT);
        }
        assert!(cache.template.as_ref().unwrap().varied_text);
        let mut cells = row(40, |index| ['🇨', '🚀', '❣', '界', '👍'][index % 5]);
        assert_same(&cache.reuse(&cells, false).unwrap(), &fresh(&cells, false));
        cells[5].character = ' ';
        assert!(cache.reuse(&cells, false).is_none());
        cells[5].character = '🌱';
        cells[6].background = Color::Red;
        assert!(cache.reuse(&cells, false).is_none());
        cells[6].background = Color::Default;
        cells[118].flags = StyleFlags::default();
        assert!(cache.reuse(&cells, false).is_none());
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
            cache.observe(&cells, &fresh(&cells, false), ARCHIVE_SCRATCH_LIMIT);
        }
        assert!(cache.template.as_ref().unwrap().varied_text);
        assert_same(&cache.reuse(&cells, false).unwrap(), &fresh(&cells, false));
        for cell in &mut cells[24..] {
            cell.character = 'a';
        }
        assert!(encode(&cells, false).is_none());
        assert!(cache.reuse(&cells, false).is_none());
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
            cache.observe(&first, &first_archive, ARCHIVE_SCRATCH_LIMIT);
            cache.observe(&second, &second_archive, ARCHIVE_SCRATCH_LIMIT);
            assert!(cache.template.is_none());
        }
        cache.observe(&second, &second_archive, ARCHIVE_SCRATCH_LIMIT);
        assert!(cache.template.is_none());
        cache.observe(&second, &second_archive, ARCHIVE_SCRATCH_LIMIT);
        assert_same(&cache.reuse(&second, false).unwrap(), &second_archive);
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
            cache.observe(&cells, &reference, budget);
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
        assert_same(&cache.reuse(&cells, true).unwrap(), &reference);
        cells.push(TerminalCell::default());
        let longer = fresh(&cells, true);
        assert!(cache.reuse(&cells, true).is_none());
        let mut wider_cache = WideArchiveCache::default();
        for _ in 0..3 {
            wider_cache.observe(&cells, &longer, budget);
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
            cache.observe(&first, &first_archive, ARCHIVE_SCRATCH_LIMIT);
            cache.observe(&second, &second_archive, ARCHIVE_SCRATCH_LIMIT);
            assert!(cache.template.is_none());
        }
        cache.observe(&second, &second_archive, ARCHIVE_SCRATCH_LIMIT);
        assert!(cache.template.is_none());
        cache.observe(&second, &second_archive, ARCHIVE_SCRATCH_LIMIT);
        assert_same(&cache.reuse(&second, false).unwrap(), &second_archive);
        assert!(cache.reuse(&first, false).is_none());
    }

    #[test]
    fn template_cooldown_rechecks_a_repeating_stream_after_bounded_misses() {
        let cells = wide_row();
        let reference = fresh(&cells, false);
        let mut cache = WideArchiveCache::default();
        for _ in 0..2 {
            cache.observe(&cells, &reference, ARCHIVE_SCRATCH_LIMIT);
            assert!(cache.template.is_none());
        }
        cache.observe(&cells, &reference, ARCHIVE_SCRATCH_LIMIT);
        let mut changed = cells.clone();
        changed[3].foreground = Color::Blue;
        let expected = fresh(&changed, false);
        for index in 0..MISSES_BEFORE_REPLACEMENT {
            assert!(cache.reuse(&changed, false).is_none());
            cache.observe(&changed, &expected, ARCHIVE_SCRATCH_LIMIT);
            if index + 1 == MISSES_BEFORE_COOLDOWN {
                assert!(cache.reuse(&cells, false).is_none());
            }
        }
        assert_same(&cache.reuse(&changed, false).unwrap(), &expected);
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
            cache.observe(&cells, &reference, ARCHIVE_SCRATCH_LIMIT);
        }
        let suffix_column = 80;
        assert!(cache.template.as_ref().unwrap().explicit_cells.len() <= suffix_column);
        assert_same(&cache.reuse(&cells, false).unwrap(), &reference);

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
            assert!(cache.reuse(&cells, false).is_none());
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
        assert!(cache.reuse(&grid[0], false).is_some());
        let cached = grid.archive_row_compact_cached(0, true, &mut scratch, &mut cache);
        let expected = grid.archive_row_compact(0, true, &mut Vec::new());
        assert_same(&cached, &expected);
        assert_ne!(first.row_annotations(), cached.row_annotations());
        assert_ne!(first.underline_color_runs(), cached.underline_color_runs());
        assert_ne!(first.raw_row_id(), cached.raw_row_id());
    }
}
