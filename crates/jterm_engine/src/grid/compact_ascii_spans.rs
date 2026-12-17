use super::foreground_runs::{
    short_record, Runs, ASCII as FOREGROUND_TAG, MAX_RUNS as MAX_SPANS,
    PRINTED_ASCII as FOREGROUND_PRINTED_TAG, SHORT_MASK,
};
use super::{
    Color, HyperlinkId, ScrollbackLine, StyleFlags, TerminalCell, ARCHIVE_CELL_CONCEALED,
    ARCHIVE_CELL_OVERLINE, PRINTED_SPACE_BIT, TAB_PADDING_BIT,
};
use smallvec::SmallVec;
use std::{ops::Range, sync::Arc};

const TAG: [u8; 3] = [0, b'S', 3];
const NAMED_TAG: [u8; 3] = [0, b'S', 5];
// Same records, but every space in the text is a literal printed space.
// Keep this distinct from the untracked format and its occupancy bitmap.
const NAMED_PRINTED_TAG: [u8; 3] = [0, b'S', 7];
const NAMED_RECORD_LEN: usize = 4;
const SHORT_RECORD_LEN: usize = 2;
pub(super) const HEADER_LEN: usize = 6;
const STAGED_CELLS: usize = u128::BITS as usize;
const SPACE_BITS: u16 = PRINTED_SPACE_BIT | TAB_PADDING_BIT;
const EXTRA_RENDITION: u8 = 4 | ARCHIVE_CELL_OVERLINE | ARCHIVE_CELL_CONCEALED;
const EXTRA_SPACE: u8 = 8 | 16;

// Header: tag, text length (u16 LE), span count (u8), followed by the text.
// Each span stores an exclusive column end, foreground, background, normal
// and space rendition, and hyperlink. Color widths match the older codecs.
// Scan one span with the first cell's pen. A different printed or tab
// rendition on a space ends the span even when the base pen matches.
#[inline]
fn scan_span<const STAGE_TEXT: bool>(
    cells: &[TerminalCell],
    first: &TerminalCell,
    base: StyleFlags,
    staged: &mut [u8],
    same_colors: impl Fn(&TerminalCell) -> bool,
) -> (usize, usize, Option<StyleFlags>) {
    let mut space = (first.character == ' ').then_some(first.flags);
    let mut legacy_records = 1;
    let mut previous = first.character;
    let mut length = 0;
    let mut accepts = |cell: &TerminalCell| {
        // Group the independent checks before updating the span's space flags.
        if (cell.hyperlink_id != first.hyperlink_id)
            | !same_colors(cell)
            | !matches!(cell.character, ' '..='~')
        {
            return false;
        }
        if cell.character == ' ' {
            if cell.flags.0 & !SPACE_BITS != base.0
                || space.is_some_and(|flags| flags != cell.flags)
            {
                return false;
            }
            space = Some(cell.flags);
            true
        } else {
            cell.flags == base
        }
    };
    if STAGE_TEXT {
        debug_assert_eq!(cells.len(), staged.len());
        for (cell, byte) in cells.iter().zip(staged) {
            if !accepts(cell) {
                break;
            }
            *byte = cell.character as u8;
            length += 1;
        }
    } else {
        for cell in cells {
            if !accepts(cell) {
                break;
            }
            legacy_records += usize::from(cell.character != previous);
            previous = cell.character;
            length += 1;
        }
    }
    (length, legacy_records, space)
}

#[inline]
pub(super) fn named_pen(cell: &TerminalCell) -> bool {
    !matches!(cell.foreground, Color::Rgb(..) | Color::Indexed(..))
        && !matches!(cell.background, Color::Rgb(..) | Color::Indexed(..))
        && cell.hyperlink_id.is_none()
}

#[inline]
fn encode_named_rendition(cell: &TerminalCell, flags: StyleFlags, preserve_blink: bool) -> u32 {
    let color_code = |color: &Color| {
        if matches!(color, Color::Default) {
            0
        } else {
            // The classic palette tags begin at black. Archive codes reserve zero for default.
            u32::from(color.tag()) + 1
        }
    };
    (color_code(&cell.foreground) << 7)
        | (color_code(&cell.background) << 12)
        | (u32::from(ScrollbackLine::encode_flags(&flags)) << 17)
        | (u32::from(ScrollbackLine::archive_extra(flags, preserve_blink)) << 25)
}

pub(super) fn foreground_record(
    first: &TerminalCell,
    flags: StyleFlags,
    preserve_blink: bool,
) -> Option<u16> {
    if !named_pen(first) {
        return None;
    }
    let full = encode_named_rendition(first, flags, preserve_blink);
    (full & !SHORT_MASK == 0).then(|| short_record(full))
}

// Every space must be drawn with one uniform provenance. Rows containing
// tabs, erases or mixed space policies use the general span codec.
// A little-endian record packs the exclusive end minus one in seven bits,
// two five-bit archive color codes, eight rendition bits and seven extra bits.
#[inline(never)]
fn encode_named_drawn(
    cells: &[TerminalCell],
    preserve_blink: bool,
    collect_drawn_spaces: bool,
) -> Option<(Box<[u8]>, u16, u128)> {
    debug_assert!(cells.len() <= STAGED_CELLS);
    if !named_pen(cells.first()?)
        || !named_pen(cells.last()?)
        || !named_pen(&cells[cells.len() / 2])
    {
        return None;
    }
    let mut text = [0; STAGED_CELLS];
    let mut records = [0u32; MAX_SPANS];
    let mut span_count = 0;
    let mut previous_pen = u64::MAX;
    let mut flags = 0;
    let mut spaces = 0;
    for (column, cell) in cells.iter().enumerate() {
        let character = cell.character;
        if !matches!(character, ' '..='~') {
            // A styled UTF-8 row may begin with indentation or ASCII labels.
            if !crate::graphemes::palette_narrow(character) {
                return None;
            }
            return super::compact_wide::encode_narrow_drawn(
                cells,
                preserve_blink,
                collect_drawn_spaces,
            );
        }
        let mut bits = cell.flags.0;
        if character == ' ' {
            let marker = bits & SPACE_BITS;
            if !matches!(marker, PRINTED_SPACE_BIT | TAB_PADDING_BIT)
                || (spaces != 0 && spaces != marker)
            {
                return None;
            }
            spaces = marker;
            bits ^= marker;
        }
        let pen = u64::from(cell.foreground.tag())
            | (u64::from(cell.background.tag()) << 8)
            | (u64::from(bits) << 16)
            | (u64::from(cell.hyperlink_id.as_raw()) << 32);
        if pen != previous_pen {
            let base = StyleFlags(bits);
            if span_count == MAX_SPANS
                || bits & SPACE_BITS != 0
                || base.wide()
                || base.wide_continuation()
                || !named_pen(cell)
            {
                return None;
            }
            if span_count != 0 {
                records[span_count - 1] |= (column - 1) as u32;
            }
            records[span_count] = encode_named_rendition(cell, base, preserve_blink);
            flags |= bits;
            span_count += 1;
            previous_pen = pen;
        }
        text[column] = character as u8;
    }
    if span_count < 2 {
        return None;
    }
    let length = cells.len();
    records[span_count - 1] |= (length - 1) as u32;
    write_named_drawn(
        &text[..length],
        &records[..span_count],
        flags | (spaces & PRINTED_SPACE_BIT),
        collect_drawn_spaces,
    )
}

// The grid proves each span is printable ASCII with the same named pen and
// records the space policy used at paint time, independently of later edits.
pub(super) fn encode_certified_named(
    cells: &[TerminalCell],
    records: &[[u8; 2]],
    tracked: bool,
) -> Option<(super::CompressedLineData, u16, u128)> {
    debug_assert!((1..=MAX_SPANS).contains(&records.len()) && cells.len() <= STAGED_CELLS);
    if records.len() == 1 && u16::from_le_bytes(records[0]) < 128 {
        return None;
    }
    let mut data = [0; HEADER_LEN + STAGED_CELLS + MAX_SPANS * SHORT_RECORD_LEN];
    let end_text = HEADER_LEN + cells.len();
    let total = end_text + records.len() * SHORT_RECORD_LEN;
    let (header, payload) = data.split_at_mut(HEADER_LEN);
    let text = &mut payload[..cells.len()];
    for (target, cell) in text.iter_mut().zip(cells) {
        debug_assert!(matches!(cell.character, ' '..='~'));
        *target = cell.character as u8;
    }
    let edges = records[..records.len() - 1]
        .iter()
        .map(|v| usize::from((v[0] & 127) + 1));
    if total >= records.len() * 9 && !smaller_than_legacy(text, edges, total) {
        return None;
    }
    // The scratch suffix is still zero-filled. Process complete words
    // before appending records so the tail cannot introduce false spaces.
    let spaces = padded_space_mask(&payload[..STAGED_CELLS], cells.len());
    let printed = tracked && spaces != 0;
    let tag = if printed {
        FOREGROUND_PRINTED_TAG
    } else {
        FOREGROUND_TAG
    };
    header.copy_from_slice(&[
        tag[0],
        tag[1],
        tag[2],
        cells.len() as u8,
        0,
        records.len() as u8,
    ]);
    let mask = if tracked { 0 } else { spaces };
    data[end_text..total].copy_from_slice(records.as_flattened());
    let data = super::CompressedLineData::encoded_slice(&data[..total]);
    Some((data, u16::from(printed) * PRINTED_SPACE_BIT, mask))
}

pub(super) fn encode_single(
    cells: &[TerminalCell],
    flags: StyleFlags,
    space: Option<StyleFlags>,
    preserve_blink: bool,
) -> Option<Box<[u8]>> {
    let first = &cells[0];
    if !named_pen(first)
        || space.is_some_and(|s| !matches!(s.0 & SPACE_BITS, PRINTED_SPACE_BIT | TAB_PADDING_BIT))
    {
        return None;
    }
    let full = encode_named_rendition(first, flags, preserve_blink);
    if full == 0 || full & !SHORT_MASK != 0 {
        return None;
    }
    let mut text = [0; STAGED_CELLS];
    for (byte, cell) in text.iter_mut().zip(cells) {
        *byte = cell.character as u8;
    }
    let flags = u16::from(space.is_some_and(|s| s.printed_space())) * PRINTED_SPACE_BIT;
    write_named_drawn(
        &text[..cells.len()],
        &[full | (cells.len() - 1) as u32],
        flags,
        false,
    )
    .map(|(bytes, _, _)| bytes)
}

fn write_named_drawn(
    text: &[u8],
    records: &[u32],
    flags: u16,
    collect_drawn_spaces: bool,
) -> Option<(Box<[u8]>, u16, u128)> {
    let length = text.len();
    let span_count = records.len();
    let short = records.iter().all(|&record| record & !SHORT_MASK == 0);
    let record_len = if short {
        SHORT_RECORD_LEN
    } else {
        NAMED_RECORD_LEN
    };
    let total = HEADER_LEN + length + record_len * span_count;
    let edges = records[..span_count - 1]
        .iter()
        .map(|record| ((record & 0x7f) + 1) as usize);
    if total >= records.len() * 9 && !smaller_than_legacy(text, edges, total) {
        return None;
    }
    let mut data = Vec::with_capacity(total);
    let [low, high] = (length as u16).to_le_bytes();
    let printed = flags & PRINTED_SPACE_BIT != 0;
    let tag = match (short, printed) {
        (true, false) => FOREGROUND_TAG,
        (true, true) => FOREGROUND_PRINTED_TAG,
        (false, false) => NAMED_TAG,
        (false, true) => NAMED_PRINTED_TAG,
    };
    data.extend_from_slice(&[tag[0], tag[1], tag[2], low, high, span_count as u8]);
    data.extend_from_slice(text);
    if short {
        for &record in records {
            data.extend_from_slice(&short_record(record).to_le_bytes());
        }
    } else {
        #[cfg(target_endian = "little")]
        {
            // SAFETY: Each u32 occupies four fully initialized bytes in the
            // wire order, and the byte slice is within the original slice.
            let bytes = unsafe {
                std::slice::from_raw_parts(records.as_ptr().cast::<u8>(), size_of_val(records))
            };
            data.extend_from_slice(bytes);
        }
        #[cfg(target_endian = "big")]
        for record in records {
            data.extend_from_slice(&record.to_le_bytes());
        }
    }
    let space_mask = if collect_drawn_spaces && !printed {
        ascii_space_mask(text)
    } else {
        0
    };
    Some((data.into_boxed_slice(), flags, space_mask))
}

pub(super) fn encode(cells: &[TerminalCell], preserve_blink: bool) -> Option<Box<[u8]>> {
    if cells.len() <= STAGED_CELLS {
        // Reuse the text certified during the span scan when the full prefix
        // fits in bounded scratch. This also permits counting nine-byte
        // legacy records from adjacent ASCII bytes.
        encode_named_drawn(cells, preserve_blink, false)
            .or_else(|| encode_row::<true>(cells, preserve_blink, false))
            .map(|(bytes, _, _)| bytes)
    } else {
        encode_row::<false>(cells, preserve_blink, false).map(|(bytes, _, _)| bytes)
    }
}

pub(super) fn encode_with_flags(
    cells: &[TerminalCell],
    preserve_blink: bool,
) -> Option<(Box<[u8]>, u16, u128)> {
    if cells.len() > STAGED_CELLS {
        return None;
    }
    encode_named_drawn(cells, preserve_blink, true)
        .or_else(|| encode_row::<true>(cells, preserve_blink, true))
}

fn encode_row<const STAGE_TEXT: bool>(
    cells: &[TerminalCell],
    preserve_blink: bool,
    collect_drawn_spaces: bool,
) -> Option<(Box<[u8]>, u16, u128)> {
    let length = u16::try_from(cells.len()).ok()?;
    // Save only the fields discovered by the scan. Dense styles can exceed
    // the span limit, so defer writing the variable-width records.
    let mut spans = [(0, StyleFlags(0)); MAX_SPANS];
    let mut span_count = 0usize;
    let mut legacy_records = 0;
    let mut remaining = cells;
    let mut staged = [0; STAGED_CELLS];
    while let Some((first, tail)) = remaining.split_first() {
        let base = StyleFlags(first.flags.0 & !SPACE_BITS);
        if span_count == MAX_SPANS
            || !matches!(first.character, ' '..='~')
            || base.wide()
            || base.wide_continuation()
            || (first.character != ' ' && first.flags != base)
        {
            return None;
        }
        let tail_output = if STAGE_TEXT {
            let start = cells.len() - remaining.len();
            staged[start] = first.character as u8;
            &mut staged[start + 1..cells.len()]
        } else {
            &mut []
        };
        let (consumed, run_records, space) = match (first.foreground, first.background) {
            (Color::Default, Color::Default) => {
                scan_span::<STAGE_TEXT>(tail, first, base, tail_output, |cell| {
                    cell.foreground == Color::Default && cell.background == Color::Default
                })
            }
            (Color::Rgb(red, green, blue), Color::Default) => {
                scan_span::<STAGE_TEXT>(tail, first, base, tail_output, |cell| {
                    cell.background == Color::Default
                        && matches!(cell.foreground, Color::Rgb(r, g, b)
                            if ((r ^ red) | (g ^ green) | (b ^ blue)) == 0)
                })
            }
            (foreground, background) => {
                scan_span::<STAGE_TEXT>(tail, first, base, tail_output, |cell| {
                    cell.foreground == foreground && cell.background == background
                })
            }
        };
        remaining = &tail[consumed..];
        // Legacy runs cannot cross a span boundary and can split further at
        // 255 cells. The number of runs within each span is a lower bound.
        legacy_records += run_records;
        spans[span_count] = (length - remaining.len() as u16, space.unwrap_or(base));
        span_count += 1;
    }
    if span_count < 2 {
        return None;
    }

    // Two color fields of at most four bytes and eight fixed fields per span.
    let mut records = [0u8; MAX_SPANS * 16];
    let mut pos = 0;
    let mut start = 0;
    let mut flags = 0;
    for &(end, space) in &spans[..span_count] {
        let first = &cells[start];
        start = usize::from(end);
        let base = StyleFlags(first.flags.0 & !SPACE_BITS);
        records[pos..pos + 2].copy_from_slice(&end.to_le_bytes());
        pos += 2;
        pos += ScrollbackLine::encode_color(first.foreground, &mut records[pos..]);
        pos += ScrollbackLine::encode_color(first.background, &mut records[pos..]);
        flags |= base.0 | space.0;
        let [link_low, link_high] = first.hyperlink_id.as_raw().to_le_bytes();
        records[pos..pos + 6].copy_from_slice(&[
            ScrollbackLine::encode_flags(&base),
            ScrollbackLine::archive_extra(base, preserve_blink),
            ScrollbackLine::encode_flags(&space),
            ScrollbackLine::archive_extra(space, preserve_blink),
            link_low,
            link_high,
        ]);
        pos += 6;
    }
    let encoded_len = HEADER_LEN + cells.len() + pos;
    // Nine bytes is the minimum size of an ASCII run in legacy storage.
    if STAGE_TEXT {
        let edges = spans[..span_count - 1]
            .iter()
            .map(|&(end, _)| usize::from(end));
        if !smaller_than_legacy(&staged[..cells.len()], edges, encoded_len) {
            return None;
        }
    } else if encoded_len >= legacy_records * 9 {
        return None;
    }
    let mut encoded = Vec::with_capacity(encoded_len);
    let [low, high] = length.to_le_bytes();
    encoded.extend_from_slice(&[TAG[0], TAG[1], TAG[2], low, high, span_count as u8]);
    if STAGE_TEXT {
        encoded.extend_from_slice(&staged[..cells.len()]);
    } else {
        encoded.extend(cells.iter().map(|cell| cell.character as u8));
    }
    encoded.extend_from_slice(&records[..pos]);
    debug_assert_eq!(encoded.len(), encoded_len);
    let space_mask = if STAGE_TEXT && collect_drawn_spaces && flags & TAB_PADDING_BIT != 0 {
        archived_spaces(&staged[..cells.len()], &spans[..span_count])
    } else {
        0
    };
    Some((encoded.into_boxed_slice(), flags, space_mask))
}

fn smaller_than_legacy(
    text: &[u8],
    edges: impl Iterator<Item = usize>,
    encoded_len: usize,
) -> bool {
    let limit = encoded_len / 9;
    let mut runs = 1;
    let mut left = text[..text.len() - 1].chunks_exact(8);
    let mut right = text[1..].chunks_exact(8);
    for (left, right) in left.by_ref().zip(right.by_ref()) {
        let difference = u64::from_le_bytes(left.try_into().unwrap())
            ^ u64::from_le_bytes(right.try_into().unwrap());
        // All eight bytes are ASCII. Adding 127 sets the high bit
        // exactly for a nonzero XOR byte, without carrying to its neighbor.
        let high = difference.wrapping_add(0x7f7f_7f7f_7f7f_7f7f) & 0x8080_8080_8080_8080;
        runs += high.count_ones() as usize;
        if runs > limit {
            return true;
        }
    }
    runs += left
        .remainder()
        .iter()
        .zip(right.remainder())
        .filter(|(left, right)| left != right)
        .count();
    // At each pen boundary, two equal bytes still need separate legacy
    // records. Changes in the text already account for other boundaries.
    runs += edges.filter(|&end| text[end - 1] == text[end]).count();
    runs > limit
}

fn archived_spaces(text: &[u8], spans: &[(u16, StyleFlags)]) -> u128 {
    let mut allowed = 0;
    let mut start = 0;
    for &(end, space) in spans {
        let end = u32::from(end);
        if space.untracked_drawn_space() {
            let span = u128::MAX >> (u128::BITS - (end - start));
            allowed |= span << start;
        }
        start = end;
    }
    if allowed == 0 {
        return 0;
    }
    ascii_space_mask(text) & allowed
}

#[inline]
pub(super) fn padded_space_mask(payload: &[u8], len: usize) -> u128 {
    debug_assert!(len <= STAGED_CELLS && payload.len() == STAGED_CELLS);
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    {
        use std::arch::x86_64::{
            _mm_cmpeq_epi8, _mm_loadu_si128, _mm_movemask_epi8, _mm_set1_epi8,
        };
        #[inline]
        fn mask(bytes: &[u8; 16]) -> u128 {
            // SAFETY: The fixed-size slice covers the entire unaligned SSE2 load.
            unsafe {
                let word = _mm_loadu_si128(bytes.as_ptr().cast());
                _mm_movemask_epi8(_mm_cmpeq_epi8(word, _mm_set1_epi8(b' ' as i8))) as u128
            }
        }
        let block = |i: usize| {
            let bytes = &payload[i..i + 32];
            mask(bytes[..16].try_into().unwrap()) | mask(bytes[16..].try_into().unwrap()) << 16
        };
        let mut bits = block(0);
        if len > 32 {
            bits |= block(32) << 32;
        }
        if len > 64 {
            bits |= block(64) << 64;
        }
        if len > 96 {
            bits |= block(96) << 96;
        }
        bits
    }
    #[cfg(not(all(target_arch = "x86_64", target_feature = "sse2")))]
    ascii_space_mask(&payload[..len.next_multiple_of(8)])
}

#[inline(never)]
pub(super) fn ascii_space_mask(text: &[u8]) -> u128 {
    debug_assert!(text.len() <= STAGED_CELLS);
    let mut occupied = [0; size_of::<u128>()];
    let mut chunks = text.chunks_exact(8);
    for (output, chunk) in occupied.iter_mut().zip(chunks.by_ref()) {
        let bytes = u64::from_le_bytes(chunk.try_into().unwrap()) ^ 0x2020_2020_2020_2020;
        const LOW_BITS: u64 = 0x7f7f_7f7f_7f7f_7f7f;
        const HIGH_BITS: u64 = 0x8080_8080_8080_8080;
        let equal = !((bytes & LOW_BITS).wrapping_add(LOW_BITS) | bytes) & HIGH_BITS;
        // Store one mask byte at a time and assemble the bitmap once.
        *output = (equal.wrapping_mul(0x0002_0408_1020_4081) >> 56) as u8;
    }
    let tail = chunks.remainder();
    if !tail.is_empty() {
        let mut bits = 0;
        for (column, &byte) in tail.iter().enumerate() {
            bits |= u8::from(byte == b' ') << column;
        }
        occupied[text.len() / 8] = bits;
    }
    u128::from_le_bytes(occupied)
}

struct Span {
    end: usize,
    pen: TerminalCell,
    space: StyleFlags,
}

impl Span {
    #[inline]
    fn cell(&self, byte: u8) -> TerminalCell {
        TerminalCell {
            character: char::from(byte),
            flags: if byte == b' ' {
                self.space
            } else {
                self.pen.flags
            },
            ..self.pen
        }
    }
}

pub(super) struct CompactAsciiSpans<'a> {
    pub(super) text: &'a [u8],
    spans: SmallVec<[Span; MAX_SPANS]>,
}

impl CompactAsciiSpans<'_> {
    pub(super) fn cells(&self) -> impl Iterator<Item = TerminalCell> + '_ {
        self.text_cells_in(0..self.text.len())
    }

    fn text_cells_in(&self, columns: Range<usize>) -> impl Iterator<Item = TerminalCell> + '_ {
        let start = columns.start;
        let mut spans = self.spans.iter().skip_while(move |span| span.end <= start);
        let mut span = spans.next().unwrap_or_else(|| self.spans.last().unwrap());
        self.text[columns]
            .iter()
            .enumerate()
            .map(move |(offset, &byte)| {
                if start + offset == span.end {
                    span = spans.next().expect("validated spans cover the stored text");
                }
                span.cell(byte)
            })
    }

    pub(super) fn cells_in(&self, columns: Range<usize>) -> Arc<[TerminalCell]> {
        let start = columns.start.min(self.text.len());
        let end = columns.end.min(self.text.len());
        self.text_cells_in(start..end)
            .chain(std::iter::repeat_n(
                TerminalCell::default(),
                columns.len() - (end - start),
            ))
            .collect()
    }

    // Search trims ASCII spaces only on default paper. Unlike copy,
    // a printed trailing space does not extend the searchable range.
    pub(super) fn search_end(&self) -> usize {
        let painted = self
            .spans
            .iter()
            .rev()
            .find(|span| span.pen.background != Color::Default)
            .map_or(0, |span| span.end);
        self.text[painted..]
            .iter()
            .rposition(|&byte| byte != b' ')
            .map_or(painted, |last| painted + last + 1)
    }

    /// Prefix ending at the last stored graphic or explicitly printed space.
    /// Untracked drawn spaces are accounted for by the separate row bitmap.
    pub(super) fn copy_end(&self) -> usize {
        let mut end = self.text.len();
        for (index, span) in self.spans.iter().enumerate().rev() {
            let start = index.checked_sub(1).map_or(0, |prev| self.spans[prev].end);
            if span.space.printed_space() {
                return end;
            }
            if let Some(last) = self.text[start..end].iter().rposition(|&byte| byte != b' ') {
                return start + last + 1;
            }
            end = start;
        }
        0
    }

    pub(super) fn decode_into(&self, cells: &mut Vec<TerminalCell>, cols: usize) {
        let mut start = 0;
        for span in &self.spans {
            cells.extend(
                self.text[start..span.end]
                    .iter()
                    .map(|&byte| span.cell(byte)),
            );
            start = span.end;
        }
        cells.resize(cols, TerminalCell::default());
    }
}

pub(super) fn has_tag(data: &[u8]) -> bool {
    data.starts_with(&TAG) || named_record_len(data).is_some()
}

fn named_record_len(data: &[u8]) -> Option<usize> {
    match data.first_chunk::<3>()? {
        &NAMED_TAG | &NAMED_PRINTED_TAG => Some(NAMED_RECORD_LEN),
        &FOREGROUND_TAG | &FOREGROUND_PRINTED_TAG => Some(SHORT_RECORD_LEN),
        _ => None,
    }
}

fn decode_named(data: &[u8], cols: usize, archive_flags: u8) -> Option<CompactAsciiSpans<'_>> {
    let record_len = named_record_len(data)?;
    if record_len == SHORT_RECORD_LEN {
        let checked = Runs::parse(data, cols, archive_flags)?;
        let spans = checked
            .pens()
            .map(|(end, foreground, style)| {
                let flags = ScrollbackLine::decode_flags(style);
                let mut space = flags;
                space.set_printed_space(checked.printed);
                Span {
                    end,
                    pen: TerminalCell {
                        foreground,
                        flags,
                        ..TerminalCell::DEFAULT
                    },
                    space,
                }
            })
            .collect();
        return Some(CompactAsciiSpans {
            text: checked.text.as_bytes(),
            spans,
        });
    }
    let printed = data.starts_with(&NAMED_PRINTED_TAG);
    if printed && archive_flags & super::ARCHIVE_PRINTED_SPACES == 0 {
        return None;
    }
    let length = usize::from(u16::from_le_bytes(data.get(3..5)?.try_into().ok()?));
    let count = usize::from(*data.get(5)?);
    if length > STAGED_CELLS || length > cols || !(2..=MAX_SPANS).contains(&count) {
        return None;
    }
    let text_end = HEADER_LEN + length;
    let text = data.get(HEADER_LEN..text_end)?;
    let records = data.get(text_end..)?;
    if records.len() != count * record_len || crate::parser::printable_ascii_prefix(text) != length
    {
        return None;
    }
    let mut spans = SmallVec::new();
    let mut previous_end = 0;
    for record in records.chunks_exact(record_len) {
        let record = u32::from_le_bytes(record.try_into().ok()?);
        let end = ((record & 0x7f) + 1) as usize;
        let foreground = ((record >> 7) & 31) as u8;
        let background = ((record >> 12) & 31) as u8;
        let rendition = (record >> 17) as u8;
        let extra = (record >> 25) as u8;
        if end <= previous_end
            || end > length
            || foreground > 16
            || background > 16
            || extra & !EXTRA_RENDITION != 0
        {
            return None;
        }
        previous_end = end;
        let foreground = ScrollbackLine::decode_color(&[foreground], &mut 0);
        let background = ScrollbackLine::decode_color(&[background], &mut 0);
        let flags = ScrollbackLine::decode_cell_flags(rendition, extra, archive_flags);
        spans.push(Span {
            end,
            pen: TerminalCell {
                character: ' ',
                foreground,
                background,
                flags,
                hyperlink_id: HyperlinkId::NONE,
            },
            space: StyleFlags(flags.0 | (u16::from(printed) * PRINTED_SPACE_BIT)),
        });
    }
    (previous_end == length).then_some(CompactAsciiSpans { text, spans })
}

pub(super) fn decode(data: &[u8], cols: usize, archive_flags: u8) -> Option<CompactAsciiSpans<'_>> {
    if named_record_len(data).is_some() {
        return decode_named(data, cols, archive_flags);
    }
    if !data.starts_with(&TAG) {
        return None;
    }
    let length = usize::from(u16::from_le_bytes(data.get(3..5)?.try_into().ok()?));
    let count = usize::from(*data.get(5)?);
    if length > cols || !(2..=MAX_SPANS).contains(&count) {
        return None;
    }
    let mut pos = HEADER_LEN + length;
    let text = data.get(HEADER_LEN..pos)?;
    if crate::parser::printable_ascii_prefix(text) != length {
        return None;
    }
    let mut spans = SmallVec::new();
    let mut previous_end = 0;
    for _ in 0..count {
        let end = usize::from(u16::from_le_bytes(data.get(pos..pos + 2)?.try_into().ok()?));
        if end <= previous_end || end > length {
            return None;
        }
        previous_end = end;
        pos += 2;
        let foreground = checked_color(data, &mut pos)?;
        let background = checked_color(data, &mut pos)?;
        let fields = data.get(pos..pos + 6)?;
        let [normal, extra, space, space_extra, low, high] = fields.try_into().ok()?;
        if normal != space
            || extra & !EXTRA_RENDITION != 0
            || space_extra & !EXTRA_SPACE != extra
            || (space_extra & 16 != 0 && space_extra & 8 == 0)
        {
            return None;
        }
        pos += 6;
        spans.push(Span {
            end,
            pen: TerminalCell {
                character: ' ',
                foreground,
                background,
                flags: ScrollbackLine::decode_cell_flags(normal, extra, archive_flags),
                hyperlink_id: HyperlinkId::from_raw(u16::from_le_bytes([low, high])),
            },
            space: ScrollbackLine::decode_cell_flags(space, space_extra, archive_flags),
        });
    }
    (previous_end == length && pos == data.len()).then_some(CompactAsciiSpans { text, spans })
}

pub(super) fn checked_color(data: &[u8], pos: &mut usize) -> Option<Color> {
    let tag = *data.get(*pos)?;
    if tag > 18 {
        return None;
    }
    data.get(*pos..*pos + 1 + ScrollbackLine::color_payload_len(tag))?;
    Some(ScrollbackLine::decode_color(data, pos))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_mask_covers_every_archived_column_and_tail_length() {
        let mut text = [b'!'; STAGED_CELLS];
        for length in 0..=text.len() {
            assert_eq!(ascii_space_mask(&text[..length]), 0);
            assert_eq!(padded_space_mask(&text, length), 0);
            for column in 0..length {
                text[column] = b' ';
                assert_eq!(ascii_space_mask(&text[..length]), 1u128 << column);
                assert_eq!(padded_space_mask(&text, length), 1u128 << column);
                text[column] = b'!';
            }
        }
        assert_eq!(ascii_space_mask(&[b' '; STAGED_CELLS]), u128::MAX);
        assert_eq!(
            padded_space_mask(&[b' '; STAGED_CELLS], STAGED_CELLS),
            u128::MAX
        );
    }

    #[test]
    fn packed_named_spans_match_legacy_colors_styles_and_geometry() {
        let colors = [
            Color::Default,
            Color::Black,
            Color::Red,
            Color::Green,
            Color::Yellow,
            Color::Blue,
            Color::Magenta,
            Color::Cyan,
            Color::White,
            Color::BrightBlack,
            Color::BrightRed,
            Color::BrightGreen,
            Color::BrightYellow,
            Color::BrightBlue,
            Color::BrightMagenta,
            Color::BrightCyan,
            Color::BrightWhite,
        ];
        for foreground in colors {
            for background in colors {
                let mut cells = vec![TerminalCell::DEFAULT; 160];
                for (column, cell) in cells[..128].iter_mut().enumerate() {
                    cell.character = char::from(b'a' + (column % 26) as u8);
                    if column % 7 == 2 {
                        cell.character = ' ';
                        cell.flags.mark_untracked_drawn_space();
                    }
                    if column >= 64 {
                        cell.foreground = foreground;
                        cell.background = background;
                        cell.flags.set_bold(true);
                        cell.flags.set_blink(true);
                        cell.flags.set_overline(true);
                    }
                }
                for preserve_blink in [false, true] {
                    let legacy = ScrollbackLine::compress_with_policy(
                        &cells,
                        true,
                        preserve_blink,
                        None,
                        false,
                    );
                    let compact = ScrollbackLine::compress_with_policy(
                        &cells,
                        true,
                        preserve_blink,
                        None,
                        true,
                    );
                    let super::super::ScrollbackContent::Encoded(data) = compact.content() else {
                        panic!("expected packed named-color spans");
                    };
                    assert!(data.starts_with(&NAMED_TAG));
                    assert_eq!(data.len(), HEADER_LEN + 128 + 2 * NAMED_RECORD_LEN);
                    let expected = legacy.decompress();
                    assert_eq!(compact.decompress(), expected);
                    assert_eq!(
                        compact.reflow_wide_continuations,
                        legacy.reflow_wide_continuations
                    );
                    assert_eq!(compact.search_text(), legacy.search_text());
                    assert_eq!(
                        compact.ascii_cells_in(62..131).unwrap().as_ref(),
                        &expected[62..131]
                    );
                }
            }
        }
    }

    #[test]
    fn named_literal_spaces_have_checked_provenance_without_an_occupancy_bitmap() {
        let mut cells: Vec<_> = b"  head word  and a colored tail! "
            .iter()
            .enumerate()
            .map(|(col, &byte)| {
                let mut cell = TerminalCell {
                    character: char::from(byte),
                    foreground: if col < 13 { Color::Red } else { Color::Green },
                    ..TerminalCell::DEFAULT
                };
                cell.flags.set_printed_space(byte == b' ');
                cell
            })
            .collect();
        let (data, flags, mask) = encode_with_flags(&cells, false).unwrap();
        assert!(data.starts_with(&FOREGROUND_PRINTED_TAG));
        assert_eq!(flags, PRINTED_SPACE_BIT);
        assert_eq!(mask, 0);
        let certified = encode_certified_named(
            &cells,
            &[
                ((2u16 << 7) | 12).to_le_bytes(),
                ((3 << 7) | (cells.len() - 1) as u16).to_le_bytes(),
            ],
            true,
        )
        .unwrap()
        .0;
        assert!(
            matches!(certified.content(), super::super::ScrollbackContent::Encoded(bytes) if bytes == &*data)
        );
        let printed = super::super::ARCHIVE_PRINTED_SPACES;
        assert!(decode(&data, cells.len(), 0).is_none());
        let decoded = decode(&data, cells.len(), printed).unwrap();
        assert_eq!(decoded.copy_end(), cells.len());
        assert_eq!(decoded.cells().collect::<Vec<_>>(), cells);
        for end in 0..data.len() {
            assert!(decode(&data[..end], cells.len(), printed).is_none());
        }
        // Mixed markers, tabs and unwritten blanks cannot share one policy.
        for marker in [TAB_PADDING_BIT, SPACE_BITS, 0] {
            cells[0].flags = StyleFlags(marker);
            assert!(encode_named_drawn(&cells, false, true).is_none());
        }
    }

    #[test]
    fn packed_named_spans_validate_the_complete_record() {
        let header = [0, b'S', 5, 4, 0, 2, b'a', b' ', b'b', b'c'];
        let first = 1u32 | (2 << 7);
        let last = 3u32 | (3 << 7);
        let mut data = header.to_vec();
        data.extend_from_slice(&first.to_le_bytes());
        data.extend_from_slice(&last.to_le_bytes());
        assert!(decode(&data, 4, 0).is_some());
        assert!(decode(&data, 3, 0).is_none());
        for length in 0..data.len() {
            assert!(decode(&data[..length], 4, 0).is_none());
        }
        for bad in [4, first | (31 << 7), first | (31 << 12), first | (8 << 25)] {
            let mut corrupt = data.clone();
            corrupt[header.len()..header.len() + 4].copy_from_slice(&bad.to_le_bytes());
            assert!(decode(&corrupt, 4, 0).is_none());
        }
        data.push(0);
        assert!(decode(&data, 4, 0).is_none());
    }

    #[test]
    fn projected_spans_keep_space_occupancy_at_pen_and_padding_boundaries() {
        let mut cells: Vec<_> = (0..64)
            .map(|column| {
                let mut cell = TerminalCell {
                    character: char::from(b'a' + (column % 26) as u8),
                    foreground: match column {
                        0..=18 => Color::Default,
                        19..=39 => Color::Rgb(12, 34, 56),
                        _ => Color::Indexed(73),
                    },
                    ..TerminalCell::default()
                };
                if [4, 18, 19, 20, 39, 40, 41, 60].contains(&column) {
                    cell.character = ' ';
                    if column < 19 {
                        cell.flags.mark_untracked_drawn_space();
                    } else {
                        cell.flags.set_printed_space(true);
                        cell.flags.set_tab_padding(column >= 40);
                    }
                }
                cell
            })
            .collect();
        cells.resize(80, TerminalCell::default());
        let line = ScrollbackLine::compress_with_policy(&cells, false, false, None, true);
        let super::super::ScrollbackContent::Encoded(data) = line.content() else {
            panic!("the fixture must use V3");
        };
        assert!(has_tag(data));
        assert_eq!(line.decompress(), cells);

        for columns in [18..20, 19..20, 39..41, 40..41, 63..65, 64..80, 80..80] {
            assert_eq!(
                line.ascii_cells_in(columns.clone()).unwrap().as_ref(),
                &cells[columns]
            );
        }

        let mut malformed = line.clone();
        malformed.data = super::super::CompressedLineData::Encoded(data[..data.len() - 1].into());
        assert!(malformed.ascii_cells_in(18..20).is_none());
    }
}
