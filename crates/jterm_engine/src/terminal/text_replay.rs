//! Replay of complete hard-line tails containing UTF-8 and short SGR.
//! Learning requires a second match, independent validation of any controls,
//! and an ordinary paint confined to the same physical row. One fixed-width
//! decimal field can vary after its byte and cell ranges have been verified.
use super::{
    semantics, Color, RetainedGrapheme, RowAnnotations, ScreenState, Terminal, TerminalCell,
    TerminalGrid,
};
use crate::grid::{ReplayedLine, ReplayedRow};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Cache {
    entries: [Option<Box<Utf8Replay>>; UTF8_REPLAY_SLOTS],
    replay_filter: u64,
    sgr_sample_at: Option<(u64, u8)>,
}

const UTF8_REPLAY_MAX: usize = 256;
pub(super) const UTF8_REPLAY_SLOTS: usize = 8;
pub(super) const UTF8_REPLAY_BUDGET: usize = 16 * 1024;
const STYLED_UTF8_REPLAY_SKIP_ROWS: u8 = 31;

#[derive(Clone, Copy)]
enum Utf8ReplayEnding {
    CrLf,
    ResetCrLf(usize),
}

impl Utf8ReplayEnding {
    fn read(bytes: &[u8]) -> Option<Self> {
        match bytes {
            [b'\r', b'\n', ..] => Some(Self::CrLf),
            [0x1b, b'[', b'm', b'\r', b'\n', ..] => Some(Self::ResetCrLf(5)),
            [0x1b, b'[', b'0', b'm', b'\r', b'\n', ..] => Some(Self::ResetCrLf(6)),
            _ => None,
        }
    }
}

/// A decimal field at the start of a row, in the first ASCII segment
/// following SGR, or immediately before the end of the logical line.
#[derive(Clone, Copy)]
struct NumberField {
    start: u8,
    count: u8,
    column: Option<u8>,
}

impl NumberField {
    fn between(old: &[u8], new: &[u8]) -> Option<Self> {
        if old.len() != new.len() {
            return None;
        }
        let at = old.iter().zip(new).position(|(x, y)| x != y)?;
        if !old[at].is_ascii_digit() || !new[at].is_ascii_digit() {
            return None;
        }
        let mut start = at;
        while start > 0 && old[start - 1].is_ascii_digit() {
            start -= 1;
        }
        let count = old[start..]
            .iter()
            .take(17)
            .take_while(|b| b.is_ascii_digit())
            .count();
        let end = start + count;
        if (start != 0 && start < 6)
            || count > 16
            || !new[start..end].iter().all(u8::is_ascii_digit)
            || old[end..] != new[end..]
        {
            return None;
        }
        let separator =
            start > 0 && matches!(old[start - 1], b' ' | b'=' | b':' | b'/' | b'-' | b'#');
        let suffix = &old[end..];
        let column = if start == 0 && matches!(suffix.first(), Some(b' '..=b'~')) {
            Some(0)
        } else if separator && matches!(suffix, b"" | b"\x1b[m" | b"\x1b[0m") {
            None
        } else {
            if !old.starts_with(b"\x1b[") || !matches!(suffix.first(), Some(b' '..=b'~')) {
                return None;
            }
            let begin = old[..start].iter().position(|&byte| byte == b'm')? + 1;
            if (begin < start && !separator)
                || !old[begin..start].iter().all(|b| matches!(b, b' '..=b'~'))
            {
                return None;
            }
            Some((start - begin) as u8)
        };
        Some(Self {
            start: start as u8,
            count: count as u8,
            column,
        })
    }

    fn position(self, width: usize) -> Option<usize> {
        let count = usize::from(self.count);
        let limit = width.checked_sub(count)?;
        let start = self.column.map_or(limit, usize::from);
        (start <= limit).then_some(start)
    }

    fn range(self) -> std::ops::Range<usize> {
        let start = usize::from(self.start);
        start..start + usize::from(self.count)
    }
}

struct Utf8Replay {
    bytes: [u8; UTF8_REPLAY_MAX],
    number: Option<NumberField>,
    len: usize,
    col: usize,
    cols: usize,
    pen: TerminalCell,
    track_spaces: bool,
    underline_enabled: bool,
    styled_line: Option<(u64, usize)>,
    skip_styled_rows: u8,
    paint: Option<Utf8ReplayPaint>,
}

struct Utf8ReplayPaint {
    // A printable prefix occupies one cell per byte. It may already have
    // arrived in an earlier feed when the following SGR becomes available.
    ascii_prefix: u8,
    archive_id: Option<[u8; 8]>,
    // A fresh row erased with the entry's starting pen can have a different
    // archive from an equal prefix over the default blank.
    erased_archive_id: Option<[u8; 8]>,
    final_pen: Option<TerminalCell>,
    cells: Box<[TerminalCell]>,
    annotations: Option<Arc<RowAnnotations>>,
    last_char: Option<char>,
    last_cluster: Option<RetainedGrapheme>,
}

impl Utf8ReplayPaint {
    fn heap_bytes(&self) -> usize {
        std::mem::size_of_val(self.cells.as_ref())
            + self
                .annotations
                .as_ref()
                .map_or(0, |line| line.retained_bytes())
            + self
                .last_cluster
                .as_ref()
                .and_then(|last| last.text.as_shared())
                .map_or(0, |text| text.len() + 2 * size_of::<usize>())
    }
}

/// The captured glyphs covered by a hit. The SGR tail can also match
/// after a prefix was printed by an earlier feed.
struct MatchedRow<'a> {
    paint: &'a Utf8ReplayPaint,
    cells: &'a [TerminalCell],
    number: Option<NumberField>,
    digits: &'a [u8],
}

impl<'a> MatchedRow<'a> {
    fn row(&self, colored_erase: bool) -> ReplayedRow<'a> {
        let patch = self.number.map(|field| {
            let at = field
                .position(self.cells.len())
                .expect("verified number columns");
            (at, self.digits)
        });
        let id = if colored_erase {
            self.paint.erased_archive_id
        } else {
            self.paint.archive_id
        };
        ReplayedRow::new(self.cells, self.paint.annotations.as_ref(), id, patch)
    }

    fn last_char(&self) -> Option<char> {
        if self.number.is_some_and(|field| field.column.is_none()) {
            self.digits.last().copied().map(char::from)
        } else {
            self.paint.last_char
        }
    }
}

/// Record input slices and stable slot indices so archiving the top rows
/// does not need to borrow the paint cache or copy a row of cells.
#[derive(Clone, Copy)]
enum QueuedLine<'a> {
    Plain(&'a [u8]),
    Cached(usize, &'a [u8]),
}

pub(super) struct Utf8ReplayStart {
    row: usize,
    col: usize,
    identity: u64,
    unsupported: u64,
}

impl Utf8Replay {
    #[inline]
    fn changed_digits<'a>(&self, input: &'a [u8]) -> Option<&'a [u8]> {
        let value = input.get(..self.len)?;
        let old = &self.bytes[..self.len];
        let Some(number) = self.number else {
            return (value == old).then_some(&[]);
        };
        let range = number.range();
        if old[..range.start] != value[..range.start] || old[range.end..] != value[range.end..] {
            return None;
        }
        let digits = &value[range];
        digits.iter().all(u8::is_ascii_digit).then_some(digits)
    }

    fn match_at<'a>(
        &'a self,
        input: &'a [u8],
        col: usize,
        parsed: usize,
    ) -> Option<(usize, Utf8ReplayEnding, MatchedRow<'a>)> {
        let paint = self.paint.as_ref()?;
        let (len, cells, number, digits) = if self.col == col {
            (
                self.len,
                paint.cells.as_ref(),
                self.number,
                self.changed_digits(input)?,
            )
        } else if col != 0 && col == usize::from(paint.ascii_prefix) && parsed != 0 {
            // The first SGR closes the preceding grapheme. A split
            // tail must match byte-for-byte, including all numbers.
            let suffix = &self.bytes[col..self.len];
            input.strip_prefix(suffix)?;
            (suffix.len(), &paint.cells[col..], None, &[][..])
        } else {
            return None;
        };
        let ending = Utf8ReplayEnding::read(&input[len..])?;
        Some((
            len,
            ending,
            MatchedRow {
                paint,
                cells,
                number,
                digits,
            },
        ))
    }

    // The minimum six-byte key plus CRLF covers one eight-byte read.
    // False positives only visit the full comparison below.
    #[inline]
    fn filter_bit(first: &[u8; 8], column: usize) -> u64 {
        let head = if first[0].is_ascii_digit() {
            u64::from(b'0')
        } else {
            u64::from_le_bytes(*first)
        };
        let key = (head << 16) | column as u64;
        1u64 << (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58)
    }

    fn same_context(
        &self,
        screen: &ScreenState,
        pen: TerminalCell,
        underline_enabled: bool,
    ) -> bool {
        self.col == screen.cursor_col && self.same_style(screen, pen, underline_enabled)
    }

    fn same_style(&self, screen: &ScreenState, pen: TerminalCell, underline_enabled: bool) -> bool {
        self.cols == screen.grid.cols()
            && self.pen == pen
            && self.underline_enabled == underline_enabled
            && self.track_spaces == screen.grid.track_printed_spaces
    }
}

impl Cache {
    fn queued<'a>(&'a self, index: usize, digits: &'a [u8]) -> MatchedRow<'a> {
        let entry = self.entries[index].as_ref().expect("queued entry");
        let paint = entry.paint.as_ref().expect("queued paint");
        MatchedRow {
            paint,
            cells: &paint.cells,
            number: entry.number,
            digits,
        }
    }

    /// A batch can only continue if the line restores its initial pen.
    /// An unrecognized control or incomplete line stays with the parser.
    #[inline]
    fn next_line<'a>(
        &self,
        tail: &'a [u8],
        screen: &ScreenState,
        initial: TerminalCell,
        underline: bool,
    ) -> Option<(QueuedLine<'a>, usize)> {
        let reset = initial == TerminalCell::default();
        if !tail.starts_with(b"\x1b[") {
            let cols = screen.grid.cols();
            let len = crate::parser::printable_ascii_prefix(&tail[..tail.len().min(cols + 1)]);
            if len == 0 || len > cols {
                return None;
            }
            if tail[len..].starts_with(b"\r\n") {
                return reset.then_some((QueuedLine::Plain(&tail[..len]), len + 2));
            }
            if !tail[0].is_ascii_digit() || !tail[len..].starts_with(b"\x1b[") {
                return None;
            }
        }
        let mut body = tail;
        let mut pen = initial;
        // A leading RGB foreground and its UTF-8 body may have been learned
        // separately. Only split them on a fresh default row. Colored rows
        // require the saved pen to certify the entire erased suffix too.
        if let Some(rgb) = tail.strip_prefix(b"\x1b[38;2;").filter(|_| reset) {
            let mut params = [0; 5];
            if let Some(end) = crate::parser::parse_hosted_rgb_channels(rgb, &mut params) {
                if matches!(rgb.get(end + 1), Some(0xc2..=0xf4)) {
                    let [_, _, r @ 0..=255, g @ 0..=255, b @ 0..=255] = params else {
                        return None;
                    };
                    pen.foreground = Color::Rgb(r as u8, g as u8, b as u8);
                    body = &rgb[end + 1..];
                }
            }
        }
        self.entries.iter().enumerate().find_map(|(index, slot)| {
            let entry = slot.as_ref()?;
            let paint = entry.paint.as_ref()?;
            let ending = Utf8ReplayEnding::read(body.get(entry.len..)?)?;
            let end = match ending {
                Utf8ReplayEnding::CrLf if paint.final_pen.unwrap_or(pen) == initial => 2,
                Utf8ReplayEnding::ResetCrLf(n) if reset => n,
                _ => return None,
            };
            if !entry.same_context(screen, pen, underline) {
                return None;
            }
            let digits = entry.changed_digits(body)?;
            Some((
                QueuedLine::Cached(index, digits),
                tail.len() - body.len() + entry.len + end,
            ))
        })
    }

    fn limit_replay_bytes(&mut self) {
        // Reserve the fixed records up front so later samples can fill a
        // vacant slot without pushing the cache over its heap allowance.
        self.replay_filter = 0;
        let mut remaining = UTF8_REPLAY_BUDGET - UTF8_REPLAY_SLOTS * size_of::<Utf8Replay>();
        for entry in self.entries.iter_mut().flatten() {
            if let Some(paint) = &entry.paint {
                if let Some(next) = remaining.checked_sub(paint.heap_bytes()) {
                    self.replay_filter |=
                        Utf8Replay::filter_bit(entry.bytes.first_chunk::<8>().unwrap(), entry.col);
                    if paint.ascii_prefix != 0 {
                        let col = usize::from(paint.ascii_prefix);
                        self.replay_filter |=
                            Utf8Replay::filter_bit(entry.bytes[col..].first_chunk().unwrap(), col);
                    }
                    remaining = next;
                } else {
                    entry.paint = None;
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn has_current_paint(&self) -> bool {
        self.entries[0]
            .as_ref()
            .is_some_and(|entry| entry.paint.is_some())
    }

    #[cfg(test)]
    pub(super) fn usage(&self) -> (usize, usize, usize) {
        let entries = self.entries.iter().flatten();
        let count = entries.clone().count();
        let paints = entries.filter_map(|entry| entry.paint.as_ref());
        (
            count,
            paints.clone().count(),
            count * size_of::<Utf8Replay>()
                + paints.map(Utf8ReplayPaint::heap_bytes).sum::<usize>(),
        )
    }
}

impl Terminal {
    #[cold]
    #[inline(never)]
    pub(super) fn capture_styled_utf8_replay(
        &mut self,
        start: Utf8ReplayStart,
        input: &[u8],
        mut at: usize,
        end: usize,
        offset: usize,
    ) -> usize {
        // Use the normal text and SGR paths for the rest of the certified
        // tail. Its trailing CRLF stays with the outer dispatcher.
        while at < end {
            let consumed = self.dispatch_text_span::<false>(&input[at..end], offset + at, None);
            if consumed == 0 {
                return at;
            }
            at += consumed;
        }
        self.capture_utf8_replay(start, true);
        at
    }

    fn utf8_replay_pen(&self, starts_with_sgr: bool) -> Option<TerminalCell> {
        let screen = &self.vt.screen;
        if self.needs_text_observation()
            || !self.vt.parser.admits_hosted_utf8_replay()
            || !self.history_admitted()
            || !self.vt.protocol.modes().contains(&7)
            || self
                .underline_pen
                .as_ref()
                .is_some_and(|pen| pen.current != Color::Default)
            || screen.pending_wrap
            || screen.insert_mode
            || !screen.ascii_graphics()
            || screen.single_shift_pending()
            || !screen.current_hyperlink.is_none()
            || self
                .graphemes
                .as_ref()
                .is_none_or(|input| !starts_with_sgr && input.active.is_some())
        {
            return None;
        }
        Some(TerminalCell {
            character: ' ',
            foreground: screen.current_fg,
            background: screen.current_bg,
            flags: screen.current_flags,
            hyperlink_id: screen.current_hyperlink,
        })
    }

    #[inline]
    pub(super) fn try_replay_utf8(&mut self, input: &[u8], parsed: usize) -> Option<usize> {
        let filter = self.graphemes.as_ref()?.cache.replay.replay_filter;
        if filter == 0
            || filter & Utf8Replay::filter_bit(input.first_chunk::<8>()?, self.vt.screen.cursor_col)
                == 0
        {
            return None;
        }
        self.replay_matching_utf8(input, parsed)
    }

    #[inline(never)]
    fn replay_matching_utf8(&mut self, input: &[u8], parsed: usize) -> Option<usize> {
        let cache = &self.graphemes.as_ref()?.cache.replay;
        let screen = &self.vt.screen;
        let (row, col) = (screen.cursor_row, screen.cursor_col);
        let pen = self.utf8_replay_pen(parsed != 0)?;
        let (len, ending, hit) = cache.entries.iter().flatten().find_map(|entry| {
            let hit = entry.match_at(input, col, parsed)?;
            entry
                .same_style(screen, pen, self.underline_pen.is_some())
                .then_some(hit)
        })?;
        let (ending_len, reset) = match ending {
            Utf8ReplayEnding::CrLf => (2, false),
            Utf8ReplayEnding::ResetCrLf(n) => (n, true),
        };
        let consumed = len + ending_len;
        let unparsed = consumed.checked_sub(parsed)?;
        if !screen
            .grid
            .can_replay_over_blanks(row, col..col + hit.cells.len())
        {
            return None;
        }
        let last_cluster = hit.paint.last_cluster.clone();
        let screen = &mut self.vt.screen;
        screen.grid.replay_utf8(row, col, hit.row(false));
        screen.cursor_col += hit.cells.len();
        screen.hosted_cir_column = None;
        screen.last_printed_char = hit.last_char();
        if let Some(pen) = hit.paint.final_pen {
            screen.current_fg = pen.foreground;
            screen.current_bg = pen.background;
            screen.current_flags = pen.flags;
        }
        let graphemes = self
            .graphemes
            .as_mut()
            .expect("replay checked grapheme mode");
        // Replaying a tail that starts with SGR bypasses normal dispatch
        // of both the initial SGR and final CRLF. Neither can leave the
        // preceding prefix's grapheme open on the newly exposed row.
        graphemes.active = None;
        graphemes.clear_provisional();
        graphemes.last_cluster = last_cluster;
        if reset {
            semantics::reset_hosted_sgr(screen, self.underline_pen.as_mut());
        }
        self.vt.parser.consume_hosted_ground_text(unparsed);
        self.vt.parser.set_repeat_source(false);
        screen.carriage_return();
        let tail = &input[consumed..];
        let extra = if matches!(tail.first(), Some(0x1b | b' '..=b'~')) {
            self.scroll_matching_lines(tail)
        } else {
            0
        };
        if extra == 0 {
            self.line_feed();
        }
        Some(consumed + extra)
    }

    /// The first hit is waiting for LF. Group complete ASCII and
    /// SGR lines that restore that exact initial state.
    #[inline(never)]
    fn scroll_matching_lines(&mut self, input: &[u8]) -> usize {
        const LIMIT: usize = TerminalGrid::MAX_PALETTE_SCROLL;
        let screen = &self.vt.screen;
        let rows = screen.grid.rows();
        if rows < 3
            || screen.cursor_row + 1 != rows
            || screen.scroll_region_bottom + 1 != rows
            || screen.cursor_col != 0
        {
            return 0;
        }
        let Some(initial) = self.utf8_replay_pen(true) else {
            return 0;
        };
        let blank = screen.create_blank_cell();
        let cache = &self.graphemes.as_ref().unwrap().cache.replay;
        let mut lines = smallvec::SmallVec::<[QueuedLine; LIMIT]>::new();
        let mut tail = input;
        let mut has_styled = false;
        for _ in 1..(rows - 1).min(LIMIT) {
            let Some((line, n)) =
                cache.next_line(tail, screen, initial, self.underline_pen.is_some())
            else {
                break;
            };
            has_styled |= matches!(line, QueuedLine::Cached(..));
            lines.push(line);
            tail = &tail[n..];
        }
        // For a pure ASCII run leave the input with the wrapping and
        // hidden-row handling in scroll_ascii_lines.
        if !has_styled {
            return 0;
        }
        self.archive_top_rows(lines.len() + 1);
        let graphemes = self.graphemes.as_mut().unwrap();
        let cache = &graphemes.cache.replay;
        let erased = blank != TerminalCell::default();
        let prepared = lines.iter().map(|&line| match line {
            QueuedLine::Plain(bytes) => ReplayedLine::Ascii(bytes),
            QueuedLine::Cached(index, digits) => {
                ReplayedLine::Cached(cache.queued(index, digits).row(erased))
            }
        });
        self.vt
            .screen
            .grid
            .scroll_replayed_rows(prepared, blank, || {
                super::RowSources::allocate(&mut self.row_sources)
            });
        let (last, cluster) = match *lines.last().unwrap() {
            QueuedLine::Plain(bytes) => (bytes.last().copied().map(char::from), None),
            QueuedLine::Cached(index, digits) => {
                let hit = cache.queued(index, digits);
                (hit.last_char(), hit.paint.last_cluster.clone())
            }
        };
        self.vt.screen.last_printed_char = last;
        graphemes.last_cluster = cluster;
        let consumed = input.len() - tail.len();
        self.vt.parser.consume_hosted_ground_text(consumed);
        consumed
    }

    /// A leading printable number is part of the same row as its styled
    /// tail. Sample it before committing to a separate prefix paint.
    #[inline(never)]
    pub(super) fn replay_prefixed_line(
        &mut self,
        input: &[u8],
        prefix: usize,
        offset: usize,
    ) -> Option<usize> {
        if self.graphemes.as_ref()?.active.is_some() || self.needs_text_observation() {
            return None;
        }
        if let Some(total) = self.try_replay_utf8(input, prefix) {
            return Some(total);
        }
        let (start, end) = self.prepare_utf8_replay(input, prefix)?;
        self.print_ascii(&input[..prefix]);
        Some(self.capture_styled_utf8_replay(start, input, prefix, end, offset))
    }

    #[inline(never)]
    pub(super) fn prepare_sgr_tail_replay(
        &mut self,
        input: &[u8],
    ) -> Option<(Utf8ReplayStart, usize)> {
        let screen = &self.vt.screen;
        let identity = screen.grid.identity_revision();
        let line = (identity, screen.cursor_row);
        let cache = &self.graphemes.as_ref()?.cache.replay;
        if cache
            .sgr_sample_at
            .is_some_and(|(last, delay)| identity.wrapping_sub(last) < u64::from(delay))
            || cache.entries[0]
                .as_ref()
                .is_some_and(|replay| replay.styled_line == Some(line))
        {
            return None;
        }
        let replay = self.prepare_utf8_replay(input, 0);
        let cache = &mut self.graphemes.as_mut()?.cache.replay;
        let admitted = cache.entries[0]
            .as_ref()
            .is_some_and(|entry| entry.styled_line == Some(line));
        cache.sgr_sample_at = Some((identity, if admitted { 1 } else { 32 }));
        replay
    }

    #[inline(never)]
    pub(super) fn prepare_utf8_replay(
        &mut self,
        input: &[u8],
        len: usize,
    ) -> Option<(Utf8ReplayStart, usize)> {
        let starts_with_sgr = len == 0;
        let prefixed = input[0].is_ascii_digit();
        if len > UTF8_REPLAY_MAX || (!starts_with_sgr && !prefixed && len < 6) {
            return None;
        }
        let screen = &self.vt.screen;
        let (row, col) = (screen.cursor_row, screen.cursor_col);
        let line = (screen.grid.identity_revision(), row);
        if self.graphemes.as_ref()?.cache.replay.entries[0]
            .as_ref()
            .is_some_and(|replay| replay.styled_line == Some(line))
        {
            // The later fragments belong to the style-bearing tail already
            // seen from this row. They cannot replace its longer candidate.
            return None;
        }
        let first_text_end = len;
        let (len, styled_line) =
            if !starts_with_sgr && !prefixed && Utf8ReplayEnding::read(&input[len..]).is_some() {
                (len, None)
            } else {
                // Only cache a short UTF-8 fragment when it ends a line.
                if !starts_with_sgr && !prefixed && len < 16 {
                    return None;
                }
                let tail = &input[len..input.len().min(UTF8_REPLAY_MAX + 2)];
                if !tail.starts_with(b"\x1b[") {
                    return None;
                }
                if let Some(replay) = self.graphemes.as_mut()?.cache.replay.entries[0].as_mut() {
                    if replay.skip_styled_rows != 0 {
                        replay.skip_styled_rows -= 1;
                        replay.styled_line = Some(line);
                        return None;
                    }
                }
                let end = tail
                    .iter()
                    .position(|&byte| matches!(byte, b'\r' | b'\n'))?;
                if len + end < 16 || !tail[end..].starts_with(b"\r\n") {
                    return None;
                }
                (len + end, Some(line))
            };
        let pen = self.utf8_replay_pen(starts_with_sgr)?;
        let underline_enabled = self.underline_pen.is_some();
        let cache = &mut self.graphemes.as_mut()?.cache.replay;
        // Promote a matching sample or use the oldest slot. A cached
        // paint never moves while a caller is borrowing it.
        let mut number = None;
        let selected = cache
            .entries
            .iter()
            .position(|slot| {
                let Some(entry) = slot else {
                    return true;
                };
                if entry.len != len || !entry.same_context(screen, pen, underline_enabled) {
                    return false;
                }
                if entry.bytes[..len] == input[..len] {
                    return true;
                }
                if entry.paint.is_some() {
                    return false;
                }
                number = NumberField::between(&entry.bytes[..len], &input[..len]);
                number.is_some()
            })
            .unwrap_or(UTF8_REPLAY_SLOTS - 1);
        if selected != 0 {
            cache.entries[..=selected].rotate_right(1);
        }
        let replay = cache.entries[0].get_or_insert_with(|| {
            Box::new(Utf8Replay {
                bytes: [0; UTF8_REPLAY_MAX],
                number: None,
                len: 0,
                col,
                cols: screen.grid.cols(),
                pen,
                track_spaces: screen.grid.track_printed_spaces,
                underline_enabled,
                styled_line,
                skip_styled_rows: 0,
                paint: None,
            })
        });
        let was_styled = replay.styled_line.is_some();
        replay.styled_line = styled_line;
        let same_context = replay.same_context(screen, pen, underline_enabled);
        // A second observation confirms either the complete byte string or
        // the single numeric field that changed between both samples.
        if replay.len != len
            || !same_context
            || (number.is_none() && replay.bytes[..len] != input[..len])
        {
            // Check adjacent rows on startup, then sample changing styled
            // output sparsely. Any subsequent match resumes normal replay.
            if styled_line.is_some() && was_styled && same_context && replay.len != 0 {
                replay.skip_styled_rows = STYLED_UTF8_REPLAY_SKIP_ROWS;
            }
            replay.bytes[..len].copy_from_slice(&input[..len]);
            replay.len = len;
            replay.number = None;
            replay.col = col;
            replay.cols = screen.grid.cols();
            replay.pen = pen;
            replay.track_spaces = screen.grid.track_printed_spaces;
            replay.underline_enabled = underline_enabled;
            if replay.paint.take().is_some() {
                cache.limit_replay_bytes();
            }
            return None;
        }
        if number.is_some() {
            debug_assert!(replay.paint.is_none());
            replay.number = number;
            replay.bytes[..len].copy_from_slice(&input[..len]);
        }
        // Variable lines only need the bounded byte comparison. Certify
        // the internal controls and UTF-8 once a candidate repeats.
        if styled_line.is_some()
            && crate::parser::hosted_styled_utf8_tail(&input[first_text_end..len + 2])
                != Some(len - first_text_end)
        {
            return None;
        }
        screen
            .grid
            .can_replay_over_blanks(row, col..screen.grid.cols())
            .then(|| {
                (
                    Utf8ReplayStart {
                        row,
                        col,
                        identity: screen.grid.identity_revision(),
                        unsupported: self.unsupported,
                    },
                    len,
                )
            })
    }

    #[inline(never)]
    pub(super) fn capture_utf8_replay(&mut self, start: Utf8ReplayStart, styled: bool) {
        let screen = &self.vt.screen;
        if screen.cursor_row != start.row
            || screen.pending_wrap
            || screen.cursor_col <= start.col
            || screen.grid.identity_revision() != start.identity
            || screen.grid.row_wrapped[start.row]
            || self.unsupported != start.unsupported
            // The replay carries ordinary cell rendition. Active underline
            // color or a painted underline sidecar still uses regular writes.
            || (styled && (!screen.grid.underline_colors(start.row).is_empty()
                || self.underline_pen.as_ref().is_some_and(|pen| pen.current != Color::Default)))
        {
            return;
        }
        let input = self
            .graphemes
            .as_mut()
            .expect("replay admitted with grapheme mode");
        let replay = input.cache.replay.entries[0]
            .as_mut()
            .expect("admitted replay candidate");
        if let Some(number) = replay.number {
            let cells = &screen.grid[start.row][start.col..screen.cursor_col];
            let digits = &replay.bytes[number.range()];
            let valid = number.position(cells.len()).is_some_and(|at| {
                let first = start.col + at;
                (number.column.is_some() || input.last_cluster.is_none())
                    && screen
                        .grid
                        .row_annotations(start.row)
                        .is_none_or(|line| line.text_bytes_in(first..first + digits.len()) == 0)
                    && cells[at..at + digits.len()]
                        .iter()
                        .zip(digits)
                        .all(|(cell, &digit)| {
                            cell.character == char::from(digit)
                                && !cell.flags.wide()
                                && !cell.flags.wide_continuation()
                        })
            });
            if !valid {
                replay.number = None;
            }
        }
        let ascii_prefix = if start.col == 0 && replay.bytes[0].is_ascii_digit() {
            let at = crate::parser::printable_ascii_prefix(&replay.bytes[..replay.len]);
            if at < screen.cursor_col
                && at + 8 <= replay.len
                && replay.bytes[at..].starts_with(b"\x1b[")
            {
                at as u8
            } else {
                0
            }
        } else {
            0
        };
        replay.paint = Some(Utf8ReplayPaint {
            ascii_prefix,
            archive_id: if start.col == 0 {
                TerminalGrid::archive_token()
            } else {
                None
            },
            erased_archive_id: if start.col == 0
                && (replay.pen.foreground != Color::Default
                    || replay.pen.background != Color::Default)
            {
                TerminalGrid::archive_token()
            } else {
                None
            },
            final_pen: styled.then_some(TerminalCell {
                character: ' ',
                foreground: screen.current_fg,
                background: screen.current_bg,
                flags: screen.current_flags,
                hyperlink_id: screen.current_hyperlink,
            }),
            cells: Box::from(&screen.grid[start.row][start.col..screen.cursor_col]),
            annotations: screen
                .grid
                .row_annotations(start.row)
                .map(|row| row.clone_for_replay()),
            last_char: screen.last_printed_char,
            last_cluster: input.last_cluster.clone(),
        });
        input.cache.replay.limit_replay_bytes();
    }
}

#[cfg(test)]
mod number_tests {
    use super::*;

    #[test]
    fn only_an_isolated_printable_decimal_field_can_vary() {
        for (left, right) in [
            ("\x1b[38;2;111;23;5mline 03", "\x1b[38;2;222;23;5mline 03"),
            ("\x1b[38;5;31mline 03", "\x1b[38;5;32mline 03"),
            ("\x1b[1;35mA 001 B 003", "\x1b[1;35mA 002 B 004"),
            ("prefix 1234", "prefix 12Z4"),
            ("prefix 0000", "prefix 00000"),
            ("prefix 0123\u{fe0f}\u{20e3}", "prefix 0124\u{fe0f}\u{20e3}"),
            ("\x1b[32mid=000\u{301}x", "\x1b[32mid=123\u{301}x"),
            ("prefix 12345678901234567", "prefix 12345678901234568"),
            ("\x1b[31mname 003\x1b[0m", "\x1b[31mname 004\x1b[1m"),
        ] {
            assert!(
                NumberField::between(left.as_bytes(), right.as_bytes()).is_none(),
                "{left:?} to {right:?}"
            );
        }
        for (left, right, expected) in [
            (
                "\x1b[1;36mBuild 03, file 001",
                "\x1b[1;36mBuild 42, file 001",
                Some(6),
            ),
            (
                "\x1b[1;36mBuild 03, file 001",
                "\x1b[1;36mBuild 03, file 002",
                None,
            ),
            (
                "日志: 1234567890123456\x1b[m",
                "日志: 0234567890123456\x1b[m",
                None,
            ),
        ] {
            let field = NumberField::between(left.as_bytes(), right.as_bytes()).unwrap();
            assert_eq!(field.column, expected);
            assert!(right.as_bytes()[field.range()]
                .iter()
                .all(u8::is_ascii_digit));
        }
    }
}
