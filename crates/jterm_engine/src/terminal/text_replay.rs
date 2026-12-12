//! Replay of exact, complete hard-line tails containing UTF-8 and short SGR.
//! Learning requires a second match, independent validation of any controls,
//! and an ordinary paint confined to the same physical row.
use super::{
    semantics, Color, RetainedGrapheme, RowAnnotations, ScreenState, Terminal, TerminalCell,
    TerminalGrid,
};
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

struct Utf8Replay {
    bytes: [u8; UTF8_REPLAY_MAX],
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
    archive_id: Option<[u8; 8]>,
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

pub(super) struct Utf8ReplayStart {
    row: usize,
    col: usize,
    identity: u64,
    unsupported: u64,
}

impl Utf8Replay {
    // The minimum six-byte key plus CRLF covers one eight-byte read.
    // False positives only visit the full comparison below.
    #[inline]
    fn filter_bit(first: &[u8; 8], column: usize) -> u64 {
        let key = (u64::from_le_bytes(*first) << 16) | column as u64;
        1u64 << (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58)
    }

    fn same_context(
        &self,
        screen: &ScreenState,
        pen: TerminalCell,
        underline_enabled: bool,
    ) -> bool {
        self.col == screen.cursor_col
            && self.cols == screen.grid.cols()
            && self.pen == pen
            && self.underline_enabled == underline_enabled
            && self.track_spaces == screen.grid.track_printed_spaces
    }
}

impl Cache {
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
        let (len, ending, paint) = cache.entries.iter().flatten().find_map(|entry| {
            let paint = entry.paint.as_ref()?;
            if entry.col != col
                || !input.starts_with(&entry.bytes[..entry.len])
                || !entry.same_context(screen, pen, self.underline_pen.is_some())
            {
                return None;
            }
            let ending = Utf8ReplayEnding::read(&input[entry.len..])?;
            Some((entry.len, ending, paint))
        })?;
        let (ending_len, reset) = match ending {
            Utf8ReplayEnding::CrLf => (2, false),
            Utf8ReplayEnding::ResetCrLf(n) => (n, true),
        };
        let consumed = len + ending_len;
        let unparsed = consumed.checked_sub(parsed)?;
        if !screen
            .grid
            .can_replay_over_blanks(row, col..col + paint.cells.len())
        {
            return None;
        }
        let last_cluster = paint.last_cluster.clone();
        let (cells, annotations, last_char) =
            (&paint.cells, paint.annotations.as_deref(), paint.last_char);
        let screen = &mut self.vt.screen;
        screen
            .grid
            .replay_utf8(row, col, cells, annotations, paint.archive_id);
        screen.cursor_col += cells.len();
        screen.hosted_cir_column = None;
        screen.last_printed_char = last_char;
        if let Some(pen) = paint.final_pen {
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
        self.line_feed();
        Some(consumed)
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
        if len > UTF8_REPLAY_MAX || (!starts_with_sgr && len < 6) {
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
            if !starts_with_sgr && Utf8ReplayEnding::read(&input[len..]).is_some() {
                (len, None)
            } else {
                // Only cache a short UTF-8 fragment when it ends a line.
                if !starts_with_sgr && len < 16 {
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
        let selected = cache
            .entries
            .iter()
            .position(|slot| {
                slot.as_deref().is_none_or(|entry| {
                    entry.len == len
                        && entry.bytes[..len] == input[..len]
                        && entry.same_context(screen, pen, underline_enabled)
                })
            })
            .unwrap_or(UTF8_REPLAY_SLOTS - 1);
        if selected != 0 {
            cache.entries[..=selected].rotate_right(1);
        }
        let replay = cache.entries[0].get_or_insert_with(|| {
            Box::new(Utf8Replay {
                bytes: [0; UTF8_REPLAY_MAX],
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
        // A second equal input confirms a new candidate before we
        // copy any cells or annotations into the cache.
        if replay.len != len || !same_context || replay.bytes[..len] != input[..len] {
            // Check adjacent rows on startup, then sample changing styled
            // output sparsely. Any subsequent match resumes normal replay.
            if styled_line.is_some() && was_styled && same_context && replay.len != 0 {
                replay.skip_styled_rows = STYLED_UTF8_REPLAY_SKIP_ROWS;
            }
            replay.bytes[..len].copy_from_slice(&input[..len]);
            replay.len = len;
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
        replay.paint = Some(Utf8ReplayPaint {
            archive_id: if start.col == 0 {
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
