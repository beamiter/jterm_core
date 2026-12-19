//! Batch adjacent UTF-8 or styled lines. Scrolling lines may differ at
//! ordinary ASCII graphics or certified fixed-width Han scalars. A numbered
//! in-place refresh may change only a decimal prefix before a literal space.
//! The first painted row supplies the template for the rest of the batch.

use super::*;
mod han;

const MAX_BYTES: usize = 512;
const MAX_LINES: usize = TerminalGrid::MAX_SIMILAR_SCROLL;
const MAX_CHANGES: usize = 16;
const FIXED: u8 = u8::MAX;

#[inline]
pub(super) fn candidate(input: &[u8]) -> bool {
    input.len() >= 128
        && (matches!(
            input,
            [0xc2..=0xf4, ..]
                | [0x1b, b'[', b'3' | b'4', b'8', b';', ..]
                | [0x1b, b'[', b'1', b';', b'3' | b'4', b'8', b';', ..]
        ) || (input[0].is_ascii_digit() && input[..16].contains(&0x1b)))
}

#[inline(always)]
fn visit_differences(
    template: &[u8],
    next: &[u8],
    mut changed: impl FnMut(usize) -> Option<()>,
) -> Option<()> {
    let mut at = 0;
    while at + 8 <= template.len() {
        let a = u64::from_le_bytes(template[at..at + 8].try_into().unwrap());
        let b = u64::from_le_bytes(next[at..at + 8].try_into().unwrap());
        let mut diff = a ^ b;
        while diff != 0 {
            let shift = diff.trailing_zeros() & !7;
            changed(at + shift as usize / 8)?;
            diff &= !(0xff << shift);
        }
        at += 8;
    }
    for index in at..template.len() {
        if template[index] != next[index] {
            changed(index)?;
        }
    }
    Some(())
}

#[derive(Default)]
struct Edits {
    pairs: [(u8, u8); MAX_CHANGES],
    len: usize,
}

impl Edits {
    #[inline]
    fn compare(template: &[u8], next: &[u8], columns: &[u8; MAX_BYTES], width: u8) -> Option<Self> {
        let mut changes = Self::default();
        // Counters and other short fields often precede a long, unchanged
        // styled body. A slice comparison skips that suffix in one pass.
        let (template, next) = if template.len() >= 32 && template[8..] == next[8..] {
            (&template[..8], &next[..8])
        } else {
            (template, next)
        };
        visit_differences(template, next, |index| {
            changes.push(columns[index], next[index], width)
        })?;
        Some(changes)
    }

    #[inline]
    fn push(&mut self, col: u8, byte: u8, width: u8) -> Option<()> {
        // FIXED also falls outside the permitted range.
        if col >= width || !byte.is_ascii_graphic() {
            return None;
        }
        *self.pairs.get_mut(self.len)? = (col, byte);
        self.len += 1;
        Some(())
    }
}

// A text dispatch consumes one printable ASCII run or UTF-8 with an
// optional ASCII suffix. Within that suffix each graphic has its own column.
// Leave characters adjacent to UTF-8 fixed. Offsets inside SGR and
// space markers are always immutable.
#[inline]
fn record_columns(
    columns: &mut [u8],
    text: &[u8],
    end_col: usize,
    start_boundary: bool,
    end_boundary: bool,
) {
    if text[0] == 0x1b || end_col > 128 || text.contains(&0x1b) {
        return;
    }
    let first = if text[0].is_ascii() {
        usize::from(!start_boundary)
    } else {
        text.iter()
            .rposition(|b| !b.is_ascii())
            .map_or(0, |i| i + 2)
    };
    let len = text.len();
    let end = len - usize::from(!end_boundary);
    if first >= end || end_col < len - first {
        return;
    }
    let start_col = end_col - (len - first);
    for (i, slot) in columns[first..end].iter_mut().enumerate() {
        if text[first + i].is_ascii_graphic() {
            *slot = (start_col + i) as u8;
        }
    }
}

impl Terminal {
    #[inline(always)]
    fn commit_similar_rows(
        &mut self,
        count: usize,
        stride: usize,
        first_len: usize,
        last_char: Option<char>,
    ) -> usize {
        if let Some(character) = last_char {
            self.vt.screen.last_printed_char = Some(character);
        }
        self.finish_grapheme();
        let consumed = count * stride;
        self.vt
            .parser
            .consume_hosted_ground_text(consumed - first_len);
        self.vt.parser.clear_repeat_source_at_ground();
        self.vt.screen.carriage_return();
        if self.vt.screen.cursor_row != self.vt.screen.scroll_region_bottom {
            // Every line ends in CRLF and the last LF can reach the bottom
            // margin but cannot cross it. No rows or history identities move.
            debug_assert!(self.vt.screen.cursor_row + count <= self.vt.screen.scroll_region_bottom);
            self.vt.screen.cursor_row += count;
        } else if self.history_row_limit != 0 {
            self.archive_top_rows(count);
        }
        consumed
    }

    // Repeating a line is independent of the preceding line only if its
    // entry and exit rendition agree.
    #[inline]
    fn default_line_rendition(&self) -> bool {
        let screen = &self.vt.screen;
        screen.current_fg == Color::Default
            && screen.current_bg == Color::Default
            && screen.current_flags == Default::default()
            && self
                .underline_pen
                .as_ref()
                .is_none_or(|pen| pen.current == Color::Default)
    }

    #[inline(never)]
    pub(super) fn try_similar_rows(
        &mut self,
        input: &[u8],
        offset: usize,
        source_base: Option<u64>,
    ) -> usize {
        let screen = &self.vt.screen;
        let row = screen.cursor_row;
        let scroll = row == screen.scroll_region_bottom;
        let bottom = screen.scroll_region_bottom;
        if bottom < 2
            || bottom + 1 != screen.grid.rows()
            || (!scroll && row + 1 >= bottom)
            || screen.scroll_region_top != 0
            || screen.has_partial_horizontal_margins()
            || screen.cursor_col != 0
            || screen.pending_wrap
            || screen.insert_mode
            || screen.use_alt_buffer
            || !screen.ascii_graphics()
            || screen.single_shift_pending()
            || !screen.current_hyperlink.is_none()
            || screen.hosted_cir_column.is_some()
            || !self.default_line_rendition()
            || self
                .command_blocks
                .as_ref()
                .is_some_and(|blocks| !blocks.can_skip_text_line())
            || !self.vt.parser.admits_hosted_utf8_replay()
            || !self.vt.protocol.modes().contains(&7)
            || self
                .graphemes
                .as_ref()
                .is_none_or(|g| g.active.is_some() || g.provisional.is_some())
        {
            return 0;
        }
        let window = &input[..input.len().min(MAX_BYTES)];
        let Some(end) = crate::parser::first_carriage_return(window) else {
            return 0;
        };
        let stride = end + 2;
        if end < 48
            || stride > MAX_BYTES
            || input.len() < stride * 2
            || !input[end..].starts_with(b"\r\n")
            || !input[stride + end..].starts_with(b"\r\n")
        {
            return 0;
        }
        let digits = if !scroll {
            // A separating space makes each changed digit an independent,
            // one-column literal, even before grapheme extenders or SGR.
            let Some(n) = input[..16].iter().position(|b| !b.is_ascii_digit()) else {
                return 0;
            };
            if n == 0
                || input[n] != b' '
                || input[n..stride] != input[stride + n..stride * 2]
                || !input[stride..stride + n].iter().all(u8::is_ascii_digit)
            {
                return 0;
            }
            n
        } else {
            if (!input[0].is_ascii_digit() && input[..8] != input[stride..stride + 8])
                || !screen.grid.can_replay_utf8(row, 0)
            {
                return 0;
            }
            0
        };
        if crate::parser::hosted_text_line(&input[..stride]) != Some(end) {
            return 0;
        }
        // Run the ordinary text dispatcher on the first line. If the result
        // cannot be reused, leave the first CRLF for ordinary processing.
        let identity = screen.grid.identity_revision();
        let unsupported = self.unsupported;
        let mut han_columns = false;
        let mut columns = [FIXED; MAX_BYTES];
        let mut at = 0;
        while at < end {
            let consumed =
                self.dispatch_text_span::<false>(&input[at..end], offset + at, source_base);
            if consumed == 0 {
                return at;
            }
            if !scroll {
                at += consumed;
                continue;
            }
            let text = &input[at..at + consumed];
            let map = &mut columns[at..at + consumed];
            let cursor = self.vt.screen.cursor_col;
            let start_boundary = at == 0 || input[at - 1].is_ascii();
            let end_boundary = matches!(input[at + consumed], 0x1b | b'\r');
            record_columns(map, text, cursor, start_boundary, end_boundary);
            if matches!(text[0], 0xe4..=0xe9) {
                han_columns |= han::record_columns(map, text, cursor, start_boundary, end_boundary);
            }
            at += consumed;
        }
        let screen = &self.vt.screen;
        let width = screen.cursor_col;
        if width == 0
            || width > 128
            || screen.cursor_row != row
            || screen.pending_wrap
            || screen.grid.identity_revision() != identity
            || self.unsupported != unsupported
            || !self.default_line_rendition()
            || !screen.grid.underline_colors(row).is_empty()
            || self
                .graphemes
                .as_ref()
                .is_some_and(|g| g.last_cluster.is_some())
        {
            return end;
        }
        if !scroll {
            if width <= digits || !screen.grid.can_refresh_prefix(row, row, width) {
                return end;
            }
            // Unlike a scroll, an in-place refresh stores no per-line
            // edits. The remaining rows bound the whole batch.
            let additional = input[stride..]
                .chunks_exact(stride)
                .take(bottom - row - 1)
                .enumerate()
                .take_while(|(i, next)| {
                    next[digits..] == input[digits..stride]
                        && next[..digits].iter().all(u8::is_ascii_digit)
                        && screen.grid.can_refresh_prefix(row, row + 1 + i, width)
                })
                .count();
            if additional == 0 {
                return end;
            }
            let count = additional + 1;
            // A screen refresh often ends at the bottom without CRLF.
            // An identical final body leaves the first body's parser,
            // pen, column and repeat source intact. Only an active
            // grapheme position moves; never relocate a rollback record.
            let tail = &input[count * stride..];
            let final_body = row + count == bottom
                && matches!(tail.get(end), None | Some(0x1b))
                && tail.get(digits..end) == Some(&input[digits..end])
                && tail[..digits].iter().all(u8::is_ascii_digit)
                && self
                    .graphemes
                    .as_ref()
                    .is_some_and(|g| g.provisional.is_none())
                && screen.grid.can_refresh_prefix(row, bottom, width);
            let consumed = if final_body {
                self.vt.parser.consume_hosted_ground_text(count * stride);
                self.vt.screen.cursor_row = bottom;
                if let Some(active) = self.graphemes.as_mut().and_then(|g| g.active.as_mut()) {
                    active.row = bottom;
                }
                count * stride + end
            } else {
                self.commit_similar_rows(count, stride, end, None)
            };
            self.vt.screen.grid.refresh_prefixes(
                row,
                width,
                input[stride..consumed]
                    .chunks(stride)
                    .map(|line| &line[..digits]),
            );
            return consumed;
        }
        let mut lines = smallvec::SmallVec::<[Edits; MAX_LINES - 1]>::new();
        for next in input[stride..]
            .chunks_exact(stride)
            .take(row.min(MAX_LINES) - 1)
        {
            let Some(edits) = Edits::compare(&input[..stride], next, &columns, width as u8) else {
                break;
            };
            lines.push(edits);
        }
        // Keep ordinary rows on the compact byte patch path. Only retry
        // the first unmatched row if it could change a complete wide glyph.
        let Some(last) = lines.last() else {
            if han_columns {
                return self.try_scroll_han_rows(input, end, stride, width, &columns);
            }
            return end;
        };
        let last_char = last.pairs[..last.len].last().and_then(|&(column, byte)| {
            (usize::from(column) + 1 == width).then_some(char::from(byte))
        });
        let consumed = self.commit_similar_rows(lines.len() + 1, stride, end, last_char);
        self.vt.screen.grid.scroll_similar_rows(
            width,
            self.history_row_limit != 0,
            lines.iter().map(|line| &line.pairs[..line.len]),
            || RowSources::allocate(&mut self.row_sources),
        );
        consumed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_differences_match_scalar_positions_across_word_and_tail_boundaries() {
        let mut columns = [FIXED; MAX_BYTES];
        for (pos, slot) in columns.iter_mut().enumerate() {
            *slot = (pos % 128) as u8;
        }
        let template = [b'X'; MAX_BYTES];
        for len in (1..=24).chain(505..=MAX_BYTES) {
            for start in 0..len {
                let mut input = template;
                let end = (start + MAX_CHANGES).min(len);
                input[start..end].fill(b'3');
                let edits = Edits::compare(&template[..len], &input[..len], &columns, 128).unwrap();
                assert_eq!(edits.len, end - start);
                for (pair, &column) in edits.pairs.iter().zip(&columns[start..end]) {
                    assert_eq!(*pair, (column, b'3'));
                }
                if end < len {
                    input[end] = b'4';
                    assert!(
                        Edits::compare(&template[..len], &input[..len], &columns, 128).is_none()
                    );
                }
                for marker in [b'\r', b' ', 0x1b, 0x7f, 0xc3, 0xff] {
                    input[start] = marker;
                    assert!(
                        Edits::compare(&template[..len], &input[..len], &columns, 128).is_none()
                    );
                }
            }
        }
    }
}
