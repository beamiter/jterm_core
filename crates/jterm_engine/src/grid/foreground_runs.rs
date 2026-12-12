//! Checked access to the short foreground-only archive formats.
//! ASCII rows have their text first. Narrow UTF-8 rows put the fixed-size
//! record list first so the final UTF-8 payload can vary in byte length.
use super::{Color, ScrollbackLine, TerminalCell, TerminalGrid, ARCHIVE_PRINTED_SPACES};
use std::{ops::Range, sync::Arc};

pub(super) const ASCII: [u8; 3] = [0, b'S', 8];
pub(super) const PRINTED_ASCII: [u8; 3] = [0, b'S', 9];
pub(super) const NARROW: [u8; 3] = [0, b'S', 10];
pub(super) const MAX_RUNS: usize = 8;

// A short record holds a seven-bit end minus one, a five-bit foreground
// and bold, italic, inverse and dim. Its background is always default.
pub(super) const SHORT_MASK: u32 = 0xfff | (0x63 << 17);

#[inline]
pub(super) fn short_record(full: u32) -> u16 {
    ((full & 0xfff) | ((full >> 5) & 0x3000) | ((full >> 8) & 0xc000)) as u16
}

#[inline]
fn expand_record(packed: u16) -> u32 {
    let bits = u32::from(packed);
    (bits & 0xfff) | ((bits & 0x3000) << 5) | ((bits & 0xc000) << 8)
}

#[derive(Clone, Copy)]
pub(super) struct Runs<'a> {
    pub(super) text: &'a str,
    records: &'a [u8],
    pub(super) columns: usize,
    pub(super) printed: bool,
    ascii_suffix: usize,
}

#[inline]
pub(super) fn is_short(data: &[u8]) -> bool {
    matches!(data, [0, b'S', 8..=10, ..])
}

impl<'a> Runs<'a> {
    pub(super) fn parse(data: &'a [u8], cols: usize, flags: u8) -> Option<Self> {
        let [0, b'S', kind @ 8..=10, length, 0, count, payload @ ..] = data else {
            return None;
        };
        let columns = usize::from(*length);
        let count = usize::from(*count);
        if !(1..=128).contains(&columns) || columns > cols || !(1..=MAX_RUNS).contains(&count) {
            return None;
        }
        let mut ascii_suffix = 0;
        let (text, records, printed) = if *kind == NARROW[2] {
            let (records, raw) = payload.split_at_checked(count * 2)?;
            if !(columns..=columns * 3).contains(&raw.len()) {
                return None;
            }
            let text = std::str::from_utf8(raw).ok()?;
            let mut remaining = raw;
            let mut glyphs = 0;
            while !remaining.is_empty() {
                let n = crate::parser::printable_ascii_prefix(remaining);
                glyphs += n;
                match &remaining[n..] {
                    [] => break,
                    [0xe2, 0x94 | 0x95, 0x80..=0xbf, tail @ ..] => {
                        glyphs += 1;
                        ascii_suffix = glyphs;
                        remaining = tail;
                    }
                    pairs if crate::graphemes::palette_pair(pairs).is_some() => {
                        glyphs += 1;
                        ascii_suffix = glyphs;
                        remaining = &pairs[2..];
                    }
                    _ => return None,
                }
            }
            if glyphs != columns {
                return None;
            }
            (text, records, flags & ARCHIVE_PRINTED_SPACES != 0)
        } else {
            if payload.len() != columns + count * 2 {
                return None;
            }
            let (raw, records) = payload.split_at(columns);
            let printed = *kind == PRINTED_ASCII[2];
            if (printed && flags & ARCHIVE_PRINTED_SPACES == 0)
                || crate::parser::printable_ascii_prefix(raw) != columns
            {
                return None;
            }
            (std::str::from_utf8(raw).ok()?, records, printed)
        };
        let mut previous = 0;
        for pair in records.chunks_exact(2) {
            let record = u16::from_le_bytes([pair[0], pair[1]]);
            let end = usize::from(record & 127) + 1;
            if end <= previous || end > columns || (record >> 7) & 31 > 16 {
                return None;
            }
            previous = end;
        }
        (previous == columns).then_some(Self {
            text,
            records,
            columns,
            printed,
            ascii_suffix,
        })
    }

    pub(super) fn pens(self) -> impl Iterator<Item = (usize, Color, u8)> + 'a {
        self.records.chunks_exact(2).map(|pair| {
            let full = expand_record(u16::from_le_bytes([pair[0], pair[1]]));
            let color = ((full >> 7) & 31) as u8;
            (
                ((full & 127) + 1) as usize,
                ScrollbackLine::decode_color(&[color], &mut 0),
                (full >> 17) as u8,
            )
        })
    }

    // Search visits the stored cells before restoring the separate
    // occupancy bitmap. Only explicitly tracked spaces have a flag here.
    pub(super) fn search_cells(self) -> impl Iterator<Item = TerminalCell> + 'a {
        let mut pens = self.pens();
        let mut end = 0;
        let mut pen = TerminalCell::DEFAULT;
        self.text
            .chars()
            .enumerate()
            .map(move |(column, character)| {
                if column == end {
                    let (next, foreground, style) = pens.next().expect("validated run coverage");
                    end = next;
                    pen.foreground = foreground;
                    pen.flags = ScrollbackLine::decode_flags(style);
                }
                let mut cell = TerminalCell { character, ..pen };
                cell.flags
                    .set_printed_space(self.printed && character == ' ');
                cell
            })
    }

    // The validated prefix has one scalar per column. Once past the
    // last multibyte scalar, byte and column offsets differ by a constant.
    fn paint(self, target: &mut [TerminalCell], first: usize) {
        let limit = self.columns.min(first + target.len());
        let mut column = first;
        let mut scalars = self.text.chars().skip(first);
        for (end, foreground, style) in self.pens() {
            let end = end.min(limit);
            if column >= end {
                continue;
            }
            let pen = TerminalCell {
                foreground,
                flags: ScrollbackLine::decode_flags(style),
                ..TerminalCell::DEFAULT
            };
            let slice = &mut target[column - first..end - first];
            if column >= self.ascii_suffix {
                let delta = self.text.len() - self.columns;
                let bytes = &self.text.as_bytes()[column + delta..end + delta];
                TerminalGrid::write_ascii_cells::<false>(
                    slice,
                    bytes,
                    pen,
                    self.printed,
                    char::from,
                );
            } else {
                for cell in slice {
                    let character = scalars.next().expect("validated scalar count");
                    *cell = TerminalCell { character, ..pen };
                    if character == ' ' {
                        if self.printed {
                            cell.flags.set_printed_space(true);
                        } else {
                            cell.flags.mark_untracked_drawn_space();
                        }
                    }
                }
            }
            column = end;
            if column == limit {
                break;
            }
        }
    }
    pub(super) fn cells_in(self, range: Range<usize>) -> Arc<[TerminalCell]> {
        static BLANKS: super::CellTemplate<128> = super::CellTemplate([TerminalCell::DEFAULT; 128]);
        let mut out: Arc<[TerminalCell]> = if range.len() <= BLANKS.0.len() {
            Arc::from(&BLANKS.0[..range.len()])
        } else {
            std::iter::repeat_n(TerminalCell::DEFAULT, range.len()).collect()
        };
        self.paint(
            Arc::get_mut(&mut out).expect("new span is unique"),
            range.start,
        );
        out
    }
    pub(super) fn decode_into(self, target: &mut Vec<TerminalCell>, width: usize) {
        target.resize(width, TerminalCell::DEFAULT);
        self.paint(target, 0);
    }
}
