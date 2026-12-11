use super::{
    Color, HyperlinkId, ScrollbackLine, StyleFlags, TerminalCell, ARCHIVE_CELL_CONCEALED,
    ARCHIVE_CELL_OVERLINE, PRINTED_SPACE_BIT, TAB_PADDING_BIT,
};
use smallvec::SmallVec;
use std::{ops::Range, sync::Arc};

const TAG: [u8; 3] = [0, b'S', 3];
const HEADER_LEN: usize = 6;
const MAX_SPANS: usize = 8;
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

pub(super) fn encode(cells: &[TerminalCell], preserve_blink: bool) -> Option<Box<[u8]>> {
    if cells.len() <= STAGED_CELLS {
        // Reuse the text certified during the span scan when the full prefix
        // fits in bounded scratch. This also permits counting nine-byte
        // legacy records from adjacent ASCII bytes.
        encode_row::<true>(cells, preserve_blink, false).map(|(bytes, _, _)| bytes)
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
    encode_row::<true>(cells, preserve_blink, true)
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
        if !smaller_than_legacy(&staged[..cells.len()], &spans[..span_count], encoded_len) {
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

fn smaller_than_legacy(text: &[u8], spans: &[(u16, StyleFlags)], encoded_len: usize) -> bool {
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
    runs += spans[..spans.len() - 1]
        .iter()
        .filter(|(end, _)| {
            let end = usize::from(*end);
            text[end - 1] == text[end]
        })
        .count();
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

    let mut occupied = 0;
    let mut chunks = text.chunks_exact(8);
    for (index, chunk) in chunks.by_ref().enumerate() {
        let bytes = u64::from_le_bytes(chunk.try_into().unwrap()) ^ 0x2020_2020_2020_2020;
        const LOW_BITS: u64 = 0x7f7f_7f7f_7f7f_7f7f;
        const HIGH_BITS: u64 = 0x8080_8080_8080_8080;
        let equal = !((bytes & LOW_BITS).wrapping_add(LOW_BITS) | bytes) & HIGH_BITS;
        // Compact each byte's equality bit into the corresponding bit of one byte.
        let packed = equal.wrapping_mul(0x0002_0408_1020_4081) >> 56;
        occupied |= u128::from(packed) << (index * 8);
    }
    let tail = chunks.remainder();
    for (column, &byte) in (text.len() - tail.len()..).zip(tail) {
        occupied |= u128::from(byte == b' ') << column;
    }
    occupied & allowed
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
    data.starts_with(&TAG)
}

pub(super) fn decode(data: &[u8], cols: usize, archive_flags: u8) -> Option<CompactAsciiSpans<'_>> {
    if !has_tag(data) {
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
