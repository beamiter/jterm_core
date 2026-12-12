//! Default-background RGB lines containing fixed-width Han and ASCII.
use super::{ArchiveCertificate, Color, TerminalCell, TerminalGrid};
const MAX_WIDE: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct RgbLine {
    pub(super) width: u8,
    pub(super) count: u8,
    pub(super) heads: [u8; MAX_WIDE],
    pub(super) tracked: bool,
}

pub(crate) struct RgbPaint<'a> {
    bytes: &'a [u8],
    foreground: Color,
    proof: RgbLine,
    chars: [char; MAX_WIDE],
    pub(crate) consumed: usize,
    pub(crate) last: char,
}

impl<'a> RgbPaint<'a> {
    pub(crate) fn parse(
        input: &'a [u8],
        foreground: Color,
        cols: usize,
        tracked: bool,
    ) -> Option<Self> {
        let room = cols.saturating_sub(1).min(128);
        let mut rest = input;
        let mut chars = ['\0'; MAX_WIDE];
        let mut proof = RgbLine {
            width: 0,
            count: 0,
            heads: [0; MAX_WIDE],
            tracked,
        };
        let mut count = 0;
        let mut col = 0;
        loop {
            let n = crate::parser::printable_ascii_prefix(&rest[..rest.len().min(room - col + 1)]);
            col += n;
            if col > room {
                return None;
            }
            rest = &rest[n..];
            if rest.first() == Some(&0x1b) {
                break;
            }
            let (ch, width) = crate::graphemes::palette_graphic(rest)?;
            if width != 2 || count == MAX_WIDE || col + 2 > room {
                return None;
            }
            proof.heads[count] = col as u8;
            chars[count] = ch;
            rest = &rest[3..];
            count += 1;
            col += 2;
        }
        let reset = match rest {
            [0x1b, b'[', b'm', b'\r', b'\n', ..] => 5,
            [0x1b, b'[', b'0', b'm', b'\r', b'\n', ..] => 6,
            _ => return None,
        };
        let bytes = &input[..input.len() - rest.len()];
        if count == 0 || bytes.last() == Some(&b' ') {
            return None;
        }
        proof.count = count as u8;
        proof.width = col as u8;
        let last = if bytes[bytes.len() - 1].is_ascii() {
            char::from(bytes[bytes.len() - 1])
        } else {
            chars[count - 1]
        };
        Some(Self {
            bytes,
            foreground,
            proof,
            chars,
            consumed: bytes.len() + reset,
            last,
        })
    }
}

impl TerminalGrid {
    pub(crate) fn paint_rgb_line(&mut self, row: usize, line: &RgbPaint<'_>) -> usize {
        let RgbPaint {
            bytes,
            chars,
            proof,
            foreground,
            ..
        } = *line;
        let count = usize::from(proof.count);
        let col = usize::from(proof.width);
        let pen = TerminalCell {
            foreground,
            ..TerminalCell::DEFAULT
        };
        let target = self.row_cells_mut(row, 0..col);
        let mut at = 0;
        for (i, &ch) in chars[..count].iter().enumerate() {
            let pos = usize::from(proof.heads[i]);
            Self::write_ascii_cells::<false>(
                &mut target[at..pos],
                &bytes[at + i..pos + i],
                pen,
                proof.tracked,
                char::from,
            );
            let mut head = TerminalCell {
                character: ch,
                ..pen
            };
            head.flags.set_wide(true);
            let mut next = pen;
            next.flags.set_wide_continuation(true);
            target[pos] = head;
            target[pos + 1] = next;
            at = pos + 2;
        }
        Self::write_ascii_cells::<false>(
            &mut target[at..],
            &bytes[at + count..],
            pen,
            proof.tracked,
            char::from,
        );
        self.archive_certificates.resize(self.rows, None);
        self.archive_certificates[row] = Some(ArchiveCertificate::Rgb(proof));
        col
    }

    pub(crate) fn scroll_rgb_lines<'a>(
        &mut self,
        lines: &[RgbPaint<'a>],
        allocate_id: impl FnMut() -> super::RawRowId,
    ) {
        self.scroll_printed_rows::<_, { Self::MAX_PALETTE_SCROLL }>(
            lines.iter(),
            TerminalCell::DEFAULT,
            allocate_id,
            |grid, row, line| grid.paint_rgb_line(row, line),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{ScrollbackContent, ScrollbackLine};

    #[test]
    fn rgb_line_certificate_matches_cold_palette_bytes_and_geometry() {
        if !crate::graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
            return;
        }
        for tracked in [false, true] {
            for wide in 1..=MAX_WIDE {
                for width in [17usize, 24, 31, 32, 39, 64, 65, 72, 121, 127, 128] {
                    for offset in [0, 1, (width - wide * 2) / 2, width - wide * 2] {
                        let mut grid = TerminalGrid::new(2, 138);
                        grid.track_archive_content_ends(true, true);
                        grid.track_printed_spaces = tracked;
                        let mut bytes = Vec::new();
                        for index in 0..width - wide * 2 {
                            if index == offset {
                                bytes.extend("漢".repeat(wide).as_bytes());
                            }
                            bytes.push(if index % 5 == 0 && index + 1 < width - wide * 2 {
                                b' '
                            } else {
                                b'a' + (index % 26) as u8
                            });
                        }
                        if width - wide * 2 == offset {
                            bytes.extend("字".repeat(wide).as_bytes());
                        }
                        bytes.extend_from_slice(b"\x1b[m\r\n");
                        let prepared =
                            RgbPaint::parse(&bytes, Color::Rgb(19, 83, 207), 138, tracked).unwrap();
                        assert_eq!(prepared.consumed, bytes.len());
                        grid.paint_rgb_line(0, &prepared);
                        grid.track_printed_spaces = !tracked;
                        let fast = grid.archive_row_compact(0, true, &mut Vec::new());
                        let ordinary = ScrollbackLine::compress_with_policy(
                            &grid[0], false, false, None, true,
                        );
                        assert_eq!(fast.archive_flags, ordinary.archive_flags);
                        assert_eq!(fast.retained_bytes(), ordinary.retained_bytes());
                        assert_eq!(fast.reflow_content_len(), ordinary.reflow_content_len());
                        assert_eq!(fast.reflow_wide_count, ordinary.reflow_wide_count);
                        assert_eq!(
                            fast.reflow_wide_continuations,
                            ordinary.reflow_wide_continuations
                        );
                        assert_eq!(fast.decompress(), ordinary.decompress());
                        assert_eq!(fast.search_text(), ordinary.search_text());
                        let (ScrollbackContent::Encoded(a), ScrollbackContent::Encoded(b)) =
                            (fast.content(), ordinary.content())
                        else {
                            panic!("expected an encoded line");
                        };
                        assert_eq!(a, b);
                    }
                }
            }
        }
    }
}
