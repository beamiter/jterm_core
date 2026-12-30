//! Full-screen ASCII scrolling. Keep physical rows and logical breaks distinct
//! until the old screen, any transient rows and the new screen are accounted for.

use super::{Color, Event, PrimaryResize, RowSources, Terminal};
use crate::grid::PlainArchive;
use smallvec::SmallVec;

// A typical 4 KiB feed can contain several screens of short records.
// One 32-bit end offset per physical row keeps this table at 1 KiB.
const MAX_LINES: usize = 256;
const _: () = assert!(MAX_LINES * (super::HOST_MAX_COLS + 2) <= u32::MAX as usize / 2);

#[derive(Default)]
struct Batch {
    // End offsets include the CRLF when present. The low bit identifies a
    // soft wrap so only that kind of row keeps its last two bytes.
    ends: SmallVec<[u32; MAX_LINES]>,
    any_wrap: bool,
}

impl Batch {
    // A zero-length first entry means a partial row has already been
    // painted. Its wrap still belongs to the batch and moves one identity.
    fn continuous(cols: usize, whole: usize, partial: bool) -> Self {
        let start = if partial { 0 } else { 1 };
        Self {
            ends: (start..=whole)
                .map(|n| ((n * cols) as u32) << 1 | 1)
                .collect(),
            any_wrap: true,
        }
    }

    #[inline]
    fn wraps(&self, index: usize) -> bool {
        self.ends[index] & 1 != 0
    }
    #[inline]
    fn offset(&self, index: usize) -> usize {
        if index == 0 {
            0
        } else {
            (self.ends[index - 1] >> 1) as usize
        }
    }
    #[inline]
    fn range(&self, index: usize) -> std::ops::Range<usize> {
        self.offset(index)..self.offset(index + 1) - 2 * usize::from(!self.wraps(index))
    }
    #[inline]
    fn add_line(&mut self, mut offset: usize, mut bytes: usize, cols: usize) {
        debug_assert_eq!(offset, self.offset(self.ends.len()));
        while bytes > cols {
            self.any_wrap = true;
            offset += cols;
            bytes -= cols;
            self.ends.push(((offset as u32) << 1) | 1);
        }
        self.ends.push(((offset + bytes + 2) as u32) << 1);
    }
}

impl Terminal {
    /// After CRLF, a fitting ASCII line closed by another CRLF cannot
    /// extend a grapheme or scroll until it reaches the bottom margin.
    /// Keep the ordinary row writer and its damage and space tracking.
    #[inline(never)]
    pub(super) fn repaint_ascii_lines(&mut self, input: &[u8]) -> usize {
        let screen = &mut self.vt.screen;
        if screen.cursor_col != 0
            || screen.pending_wrap
            || screen.has_partial_horizontal_margins()
            || screen.insert_mode
            || !screen.ascii_graphics()
            || screen.single_shift_pending()
            || self
                .command_blocks
                .as_ref()
                .is_some_and(|blocks| !blocks.can_skip_edit_observation(screen.use_alt_buffer))
        {
            return 0;
        }
        let limit = screen.grid.cols();
        let plain = screen.current_fg == Color::Default
            && screen.current_bg == Color::Default
            && screen.current_flags == Default::default()
            && screen.current_hyperlink.is_none()
            && self
                .underline_pen
                .as_ref()
                .is_none_or(|pen| pen.current == Color::Default);
        let mut tail = input;
        while screen.cursor_row < screen.scroll_region_bottom {
            let row = screen.cursor_row;
            let hit = plain
                .then(|| screen.grid.repaint_default_ascii(row, tail))
                .flatten();
            let len = if let Some(len) = hit {
                // CRLF returns to the same column and cancels any wrap latch.
                screen.hosted_cir_column = None;
                len
            } else {
                let len = crate::parser::printable_ascii_prefix(&tail[..tail.len().min(limit + 1)]);
                if len < 32 || len > limit || !tail[len..].starts_with(b"\r\n") {
                    break;
                }
                screen.write_hosted_ascii_in_row::<true>(&tail[..len], limit);
                if let Some(pen) = &self.underline_pen {
                    screen
                        .grid
                        .apply_painted_underline(row, 0..len, pen.current);
                }
                screen.carriage_return();
                len
            };
            screen.cursor_row += 1;
            tail = &tail[len + 2..];
        }
        let consumed = input.len() - tail.len();
        if consumed != 0 {
            screen.last_printed_char = Some(char::from(input[consumed - 3]));
            if let Some(input) = &mut self.graphemes {
                input.clear_last_cluster();
            }
            self.vt.parser.consume_hosted_ground_text(consumed);
        }
        consumed
    }

    fn full_ascii_scroll(&self) -> bool {
        let screen = &self.vt.screen;
        screen.cursor_col == 0 && !screen.pending_wrap && self.full_ascii_region()
    }

    fn full_ascii_region(&self) -> bool {
        let screen = &self.vt.screen;
        let rows = screen.grid.rows();
        screen.cursor_row + 1 == rows
            && screen.scroll_region_top == 0
            && screen.scroll_region_bottom + 1 == rows
            && !screen.has_partial_horizontal_margins()
            && !screen.insert_mode
            && screen.ascii_graphics()
            && !screen.single_shift_pending()
    }

    // A packet can start partway through a line. Finish that row in place,
    // then fold its wrap into the same scroll as all following full rows.
    // At least one printable byte stays outside the batch, so a deferred
    // right-margin wrap and any grapheme suffix still use the normal writer.
    #[inline(never)]
    pub(super) fn try_scroll_ascii_run(&mut self, bytes: &[u8]) -> bool {
        let screen = &self.vt.screen;
        if !self.full_ascii_region()
            || !self.plain_ascii_scroll()
            || screen.use_alt_buffer
            || !self.vt.protocol.modes().contains(&7)
            || screen.hosted_cir_column.is_some()
            || (self.graphemes.as_ref().is_some_and(|g| g.active.is_some())
                && !screen.last_printed_char.is_some_and(|ch| ch.is_ascii()))
        {
            return false;
        }
        let cols = screen.grid.cols();
        let partial = screen.pending_wrap || screen.cursor_col != 0;
        let prefix = if partial && !screen.pending_wrap {
            cols - screen.cursor_col
        } else {
            0
        };
        let Some(remaining) = bytes.len().checked_sub(prefix + 1) else {
            return false;
        };
        let whole = remaining / cols;
        let count = whole + usize::from(partial);
        if !(2..=MAX_LINES).contains(&count) {
            return false;
        }
        if prefix != 0 && !self.try_print_ascii_row::<false>(&bytes[..prefix]) {
            return false;
        }
        let middle = &bytes[prefix..prefix + whole * cols];
        let batch = Batch::continuous(cols, whole, partial);
        self.commit_ascii_scroll(&batch, middle, self.history_admitted(), true);
        self.print_ascii(&bytes[prefix + middle.len()..]);
        true
    }

    fn plain_ascii_scroll(&self) -> bool {
        let screen = &self.vt.screen;
        self.primary_resize != PrimaryResize::PhysicalWithHistoryBackfill
            && screen.current_fg == Color::Default
            && screen.current_bg == Color::Default
            && screen.current_flags == Default::default()
            && screen.current_hyperlink.is_none()
            && self
                .underline_pen
                .as_ref()
                .is_none_or(|pen| pen.current == Color::Default)
    }

    /// Called only after an ordinary auto-wrap, with the last printable
    /// byte held back. Each included full row therefore really wraps.
    #[inline(never)]
    pub(super) fn scroll_continuous_ascii(&mut self, mut middle: &[u8]) -> usize {
        let cols = self.vt.screen.grid.cols();
        if !self.full_ascii_scroll() || !self.plain_ascii_scroll() || self.vt.screen.use_alt_buffer
        {
            return 0;
        }
        let capture = self.history_admitted();
        let length = middle.len();
        while middle.len() >= 2 * cols {
            let count = (middle.len() / cols).min(MAX_LINES);
            let (bytes, tail) = middle.split_at(count * cols);
            let batch = Batch::continuous(cols, count, false);
            self.commit_ascii_scroll(&batch, bytes, capture, true);
            middle = tail;
        }
        length - middle.len()
    }

    #[inline(never)]
    pub(super) fn scroll_ascii_lines(
        &mut self,
        input: &[u8],
        text: usize,
        offset: usize,
        source_base: Option<u64>,
    ) -> Option<usize> {
        if !self.full_ascii_region() {
            return None;
        }
        let first = &input[..text];
        let remaining = &input[text + 2..];
        let screen = &self.vt.screen;
        let rows = screen.grid.rows();
        let cols = screen.grid.cols();
        let capture = self.history_admitted();
        let observe = self.needs_text_observation();
        let direct = !screen.use_alt_buffer && self.plain_ascii_scroll();
        let occupied = if screen.pending_wrap {
            cols
        } else {
            screen.cursor_col
        };
        if (occupied != 0 && (!direct || screen.hosted_cir_column.is_some()))
            || (self
                .graphemes
                .as_ref()
                .is_some_and(|input| input.active.is_some())
                && (occupied == 0 || !screen.last_printed_char.is_some_and(|ch| ch.is_ascii())))
        {
            return None;
        }
        let max_lines = match (capture, observe) {
            _ if direct => MAX_LINES,
            (false, false) => 64,
            (false, true) => (rows - 1).min(16),
            (true, false) => (rows - 1).min(32),
            (true, true) => (rows - 1).min(8),
        };
        let mut batch = Batch::default();
        // A PTY read can split a logical line anywhere, even at a pending
        // wrap. Paint the remainder of that row in place and scroll it in
        // the same batch as the complete rows that follow.
        let room = cols - occupied;
        if first.len() > room {
            if !direct
                || !self.vt.protocol.modes().contains(&7)
                || first.len() > max_lines * cols - occupied
            {
                return None;
            }
            batch.any_wrap = true;
            batch.ends.push(((room as u32) << 1) | 1);
            batch.add_line(room, text - room, cols);
        } else {
            batch.add_line(0, text, cols);
        }
        let mut tail = remaining;
        while batch.ends.len() < max_lines {
            let room = (max_lines - batch.ends.len()) * cols;
            let len = crate::parser::printable_ascii_prefix(&tail[..tail.len().min(room + 2)]);
            if len == 0
                || len > room
                || !tail[len..].starts_with(b"\r\n")
                || (len > cols && (!direct || !self.vt.protocol.modes().contains(&7)))
            {
                break;
            }
            batch.add_line(input.len() - tail.len(), len, cols);
            tail = &tail[len + 2..];
        }
        if batch.ends.len() < 2 {
            return None;
        }
        let consumed = remaining.len() - tail.len();
        let appended = observe
            && direct
            && self
                .command_blocks
                .as_mut()
                .is_some_and(|blocks| blocks.observe_plain_lines(first, &remaining[..consumed]));
        if observe && !appended {
            // Replay logical lines from the original stream. Soft wraps
            // have no CR or LF and do not delimit command output.
            let mut end = offset;
            let following = remaining[..consumed]
                .split_inclusive(|&byte| byte == b'\n')
                .map(|packet| &packet[..packet.len() - 2]);
            for bytes in std::iter::once(first).chain(following) {
                end += bytes.len();
                self.observe_command_event(&Event::Ascii(bytes), end, source_base);
                self.observe_command_event(&Event::Control(b'\r'), end + 1, source_base);
                end += 2;
                self.observe_command_event(&Event::Control(b'\n'), end, source_base);
            }
        }

        self.commit_ascii_scroll(&batch, &input[..input.len() - tail.len()], capture, direct);
        self.vt.parser.consume_hosted_ground_text(consumed);
        self.vt.parser.clear_repeat_source_at_ground();
        Some(consumed)
    }

    fn commit_ascii_scroll(&mut self, batch: &Batch, bytes: &[u8], capture: bool, direct: bool) {
        let rows = self.vt.screen.grid.rows();
        let cols = self.vt.screen.grid.cols();
        let count = batch.ends.len();
        debug_assert_eq!(bytes.len(), batch.offset(count));
        let first = &bytes[batch.range(0)];
        let last = bytes[batch.range(count - 1).end - 1];
        // Complete, undecorated rows do not need scalar endpoint work.
        // A zero-length soft prefix denotes the already painted bottom row.
        let clean = direct
            && !first.is_empty()
            && self.vt.screen.cursor_col == 0
            && (capture || count < rows)
            && self.vt.screen.grid.known_default_row(rows - 1);
        if !clean && (count < rows || capture) {
            if !first.is_empty() {
                self.print_ascii(first);
            }
            if batch.wraps(0) {
                self.vt
                    .screen
                    .grid
                    .record_wrap_margin(rows - 1, cols - 1, false);
                self.vt.screen.grid.record_hosted_wrap(rows - 1, true);
            }
        }
        self.finish_grapheme();
        self.vt.screen.carriage_return();
        // First visible new line. The bottom row is blank after each shift.
        let visible = if clean && count < rows {
            0
        } else {
            1 + count.saturating_sub(rows)
        };
        let mut identities = RowSources::reserve_scroll(&mut self.row_sources, count);
        if capture {
            let start = usize::from(!clean);
            self.archive_top_rows(count - (visible - start));
            if start < visible {
                debug_assert!(direct);
                let grid = &self.vt.screen.grid;
                let tracked = grid.track_printed_spaces;
                let begin = self.history_end;
                self.history_end = begin
                    .checked_add((visible - start) as u64)
                    .expect("terminal history row identity exhausted");
                let raw = simdutf8::basic::from_utf8(&bytes[..batch.offset(visible)])
                    .expect("printable ASCII and CRLF");
                let mut archived_ids = identities.clone();
                for index in start..visible {
                    let id = if index == 0 {
                        grid.row_id(rows - 1)
                    } else {
                        archived_ids.next().unwrap()
                    };
                    let retained = self.history.retain_plain(
                        self.history_row_limit,
                        PlainArchive::from_text(
                            &raw[batch.range(index)],
                            cols,
                            tracked,
                            batch.wraps(index),
                        )
                        .with_id(id),
                    );
                    if let Some(sources) = &mut self.row_sources {
                        if retained {
                            sources.appended(id, begin + (index - start) as u64);
                        }
                        sources.trim_to(self.history.len());
                    }
                }
            }
        }
        let mut start = batch.offset(visible);
        let lines = batch.ends[visible..].iter().map(move |&code| {
            let end = (code >> 1) as usize;
            let previous = std::mem::replace(&mut start, end);
            &bytes[previous..end - 2 * usize::from(code & 1 == 0)]
        });
        let screen = &mut self.vt.screen;
        let blank = screen.create_blank_cell();
        let rendition = crate::TerminalCell {
            character: ' ',
            foreground: screen.current_fg,
            background: screen.current_bg,
            flags: screen.current_flags,
            hyperlink_id: screen.current_hyperlink,
        };
        screen
            .grid
            .scroll_ascii_run(lines.clone(), count, blank, rendition, capture, || {
                identities.next().unwrap()
            });
        if batch.any_wrap {
            for (row, index) in (rows - lines.len() - 1..rows - 1).zip(visible..count) {
                if batch.wraps(index) {
                    screen.grid.record_hosted_wrap(row, true);
                }
            }
        }
        if let Some(color) = self
            .underline_pen
            .as_ref()
            .map(|pen| pen.current)
            .filter(|&color| color != Color::Default)
        {
            for (row, bytes) in (rows - lines.len() - 1..).zip(lines) {
                screen.grid.set_underline_color(row, 0..bytes.len(), color);
            }
        }
        screen.last_printed_char = Some(char::from(last));
        screen.hosted_cir_column = None;
        if let Some(graphemes) = &mut self.graphemes {
            graphemes.last_cluster = None;
        }
    }
}
