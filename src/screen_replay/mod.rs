//! Rebuild what a terminal showed from the raw PTY bytes of one command.
//!
//! A finished Block card is rebuilt from the bytes its command wrote, long
//! after the live VTE that displayed them has been reset. Inline TUIs such as
//! codex address that live screen absolutely (`CUP`), confine scrolling to a
//! region (`DECSTBM`), scroll it backwards (`RI`) and insert their transcript
//! above the viewport by line-feeding at the bottom of a top-anchored region
//! — which a real terminal turns into scrollback. A replay without a screen
//! height, margins or reverse index rewrites every batch of that history at
//! the same absolute rows and loses everything after the first screenful.
//! This module is a small terminal emulator that models exactly the parts of
//! VTE 0.76 that decide the text and attributes of the result, so the card
//! matches what the user saw scroll by.
//!
//! # Model
//!
//! * A screen of `rows` × `cols` cells over a bounded history (scrollback),
//!   plus an alternate screen (DECSET 47/1047/1049) that has no history and is
//!   never part of the result.
//! * A cursor with DECAWM's pending-wrap state (printing into the last column
//!   parks the cursor; the next printable character wraps and marks the row
//!   soft-wrapped). `CUP`/`HVP`/`CUU`/`CUD`/`CUF`/`CUB`/`CNL`/`CPL`/`CHA`/
//!   `HPA`/`VPA` are clamped to the screen (DECOM honoured). `HPR`/`VPR`
//!   (`CSI a`/`CSI e`) are accepted and ignored because VTE 0.76 ignores
//!   them too (the differential test checks this).
//! * `LF`/`VT`/`FF`/`IND`/`NEL` at the bottom margin scroll the region: with
//!   the region's top at row 0 the top row moves into history (VTE's
//!   `scroll_text_up`), otherwise it is dropped. `RI` at the top margin
//!   scrolls the region down. `DECSTBM` is clamped like VTE's `collect1`,
//!   ignored unless bottom > top, and homes the cursor.
//! * `IL`/`DL`/`ICH`/`DCH`/`ECH`/`SU`/`SD`/`REP`/`HT`/`CBT`/`BS`/`CR`, tab
//!   stops (`HTS`/`TBC`), `IRM`, `DECSC`/`DECRC` and `CSI s`/`CSI u`,
//!   `DECSTR`, `RIS`, `EL 0/1/2`, `ED 0/1/2/3`.
//! * SGR per cell, including 256-colour and truecolour in both the `;` and the
//!   `:` forms, underline styles and the underline colour; OSC 8 hyperlinks
//!   per cell. Wide characters occupy two cells and combining marks join the
//!   previous cell (`unicode-width`, narrow ambiguous width, as VTE's
//!   default). DEC special graphics (`ESC ( 0`, `SO`/`SI`) are mapped.
//! * Everything else — other OSC strings, DCS/APC/PM/SOS, unknown CSI/ESC
//!   sequences, mode changes that do not affect the text — is consumed
//!   without printing anything. Invalid UTF-8 becomes U+FFFD, and a sequence
//!   or character split across two [`ScreenReplay::feed`] calls is resumed.
//!
//! # Deliberate divergence from VTE: ED 2
//!
//! VTE's `CSI 2J` scrolls the whole screen into the history before blanking
//! it. Here ED 2 blanks the screen in place and leaves the history alone, so a
//! `top`/`watch`-style loop (`CSI H CSI 2J` + a frame, forever) collapses to
//! its final frame instead of stacking every frame into the card. ED 3 clears
//! the history, as in VTE, so codex's resize answer (`CSI 2J CSI 3J` plus a
//! full replay of its transcript) also yields exactly one transcript.
//!
//! # Output
//!
//! [`ScreenReplay::finish`] returns the history followed by the screen of the
//! normal (primary) screen, with the never-touched blank rows above the first
//! used row and the blank rows at the bottom trimmed. [`Replay::to_plain`]
//! joins soft-wrapped rows the way VTE's text export does (`Copy output`,
//! Find, persistence); [`Replay::to_ansi`] serialises one line per row joined
//! by `\r\n`, with minimal SGR transitions, OSC 8 around linked cells and a
//! final reset, ready to be fed to a finished card's VTE of any width ≥ cols.
//!
//! # Budget
//!
//! Memory is bounded by a cell budget ([`DEFAULT_CELL_BUDGET`], or
//! [`ScreenReplay::with_budget`]): history rows (trimmed of invisible trailing
//! cells, each charged a fixed per-row overhead so blank rows are not free)
//! plus one full screen. When the history would exceed it, the OLDEST
//! history rows are evicted and [`Replay::head_dropped`] is set — exactly like
//! a terminal whose scrollback limit was reached. Input is never discarded,
//! so a long session keeps its final answer and exit hint. Attribute,
//! hyperlink and cluster tables are compacted as they grow, so they are
//! bounded by the budget too. Throughput is tens of MiB/s (8 MiB of TUI
//! output replays in a few tens of milliseconds in release builds).
//!
//! # How an app uses it
//!
//! 1. At finish, take the command's captured normal-screen PTY bytes (the
//!    ring between prompt end and command end; alternate-screen bytes are not
//!    captured and are not needed).
//! 2. If the ring dropped its front (it is bounded), pass the bytes through
//!    [`resync_ring_head`] first so a CSI or UTF-8 fragment at the cut is not
//!    printed as text, and show an "earlier output not retained" notice.
//! 3. If [`stream_needs_screen_replay`] is false (plain line output with SGR,
//!    CR, EL and the like), the app's cheaper horizontal-only strip is
//!    equivalent and may be kept. Otherwise:
//! 4. `ScreenReplay::new(cols, rows)` with the winsize the CHILD LAST SAW
//!    (the last `TIOCSWINSZ` the app sent to the PTY), not the card's size:
//!    absolute cursor addressing and scroll regions only mean what they meant
//!    to the program at that size. Mid-command resizes need no special
//!    handling for programs that repaint on `SIGWINCH` (codex clears the
//!    screen and scrollback and replays its transcript).
//! 5. [`ScreenReplay::feed`] the bytes (any chunking), [`ScreenReplay::finish`],
//!    then use [`Replay::to_plain`] for the block's text, [`Replay::to_ansi`]
//!    for the card's VTE, and OR [`Replay::head_dropped`] into the
//!    "earlier output not retained" notice.
//!
//! The cursor starts at row 0, column 0. That is enough even though the live
//! command started lower on the screen: absolute addressing lands where it
//! did, and relative output only differs once scrolling begins, where the
//! history keeps it anyway.

mod archived_text;
mod finished_document;
pub use archived_text::{
    filter_archived_output, project_bounded_archive, project_bounded_command_archive,
    project_finished_output,
};
pub use finished_document::{
    CapturedExecutionSource, FinishedDocument, FinishedExecutionSource, FinishedHistoryFrame,
    FinishedOutputProjection, RunningExecutionSource,
};
mod emulator;
mod grid;
mod parser;
mod pen;
mod tables;
#[cfg(test)]
mod tests;

use emulator::Emulator;
use grid::{Row, FRAGMENT};
use parser::Parser;
use pen::{write_sgr_transition, Pen, SgrScratch};
use tables::Tables;

/// Default cell budget: history plus one screen. Cells are 8 bytes, so this
/// is about 16 MiB, which holds roughly 16 thousand full 120-column rows —
/// and far more of the short rows real transcripts consist of, because
/// history rows are stored without their blank tails. Each history row also
/// costs a fixed 8-cell overhead, so even blank rows are capped (at about a
/// quarter of a million).
pub const DEFAULT_CELL_BUDGET: usize = 2 * 1024 * 1024;

/// Maximum raw capture retained for one completed command by the GTK hosts.
pub const MAX_COMPLETED_CAPTURE_BYTES: usize = 8 * 1024 * 1024;

/// Geometry bounds. Anything outside is clamped; a zero-sized winsize (a PTY
/// that was never sized) becomes 1 so the emulator stays well-defined.
const MAX_COLS: usize = 4096;
const MAX_ROWS: usize = 1024;

/// An incremental replay of one command's output. See the module docs.
pub struct ScreenReplay {
    parser: Parser,
    emulator: Emulator,
}

impl ScreenReplay {
    /// A replay of a `cols` × `rows` screen with [`DEFAULT_CELL_BUDGET`].
    pub fn new(cols: usize, rows: usize) -> Self {
        Self::with_budget(cols, rows, DEFAULT_CELL_BUDGET)
    }

    /// A replay whose history plus one screen stays within `budget_cells`
    /// cells. A budget smaller than one screen keeps no history at all.
    pub fn with_budget(cols: usize, rows: usize, budget_cells: usize) -> Self {
        let cols = cols.clamp(1, MAX_COLS);
        let rows = rows.clamp(1, MAX_ROWS);
        ScreenReplay {
            parser: Parser::new(),
            emulator: Emulator::new(cols, rows, budget_cells),
        }
    }

    /// Feeds the next chunk of the stream. Chunks may split escape sequences
    /// and UTF-8 characters anywhere.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.emulator, bytes);
    }

    /// A reset followed by both visible terminal screens, cursor state and
    /// input modes. Used when attaching to an already running session; raw
    /// output tails cannot reconstruct absolute cursor operations reliably.
    /// Scrollback, images and terminal-specific extensions are not included.
    pub fn snapshot_ansi(&self) -> Vec<u8> {
        let mut bytes = self.emulator.snapshot_ansi().into_bytes();
        bytes.extend_from_slice(&self.parser.continuation());
        bytes
    }

    /// Serialize a viewport only while it fits the explicit wire budget.
    /// A dense screen of OSC hyperlinks can be much larger than its cell
    /// count; reject it before allocating an unbounded escape-string frame.
    pub fn snapshot_ansi_bounded(&self, max_bytes: usize) -> Result<Vec<u8>, String> {
        let mut bytes = self
            .emulator
            .snapshot_ansi_with_limit(max_bytes)
            .ok_or("Terminal snapshot exceeds the attachment budget")?
            .into_bytes();
        let continuation = self.parser.continuation();
        if bytes.len().saturating_add(continuation.len()) > max_bytes {
            return Err("Terminal continuation exceeds the attachment budget".into());
        }
        bytes.extend_from_slice(&continuation);
        Ok(bytes)
    }

    /// Resize the captured viewport. The host also sends TIOCSWINSZ so a
    /// full-screen provider redraws at this size. Existing rows are clipped,
    /// never reinterpreted as if their old cursor addresses used a new width.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.emulator
            .resize(cols.clamp(1, MAX_COLS), rows.clamp(1, MAX_ROWS));
    }

    /// Ends the stream (an unfinished trailing sequence is dropped) and
    /// returns the normal screen's history and screen.
    pub fn finish(self) -> Replay {
        let Emulator {
            cols,
            mut screens,
            tables,
            head_dropped,
            ..
        } = self.emulator;
        let normal = std::mem::replace(&mut screens[0], grid::Screen::new(0, false));
        let lines: Vec<Row> = normal.lines.into();
        let visible = |row: &Row| row_is_visible(&tables, row);
        let first = lines
            .iter()
            .position(|row| row.touched || visible(row))
            .unwrap_or(lines.len());
        let end = lines
            .iter()
            .rposition(visible)
            .map_or(first, |last| (last + 1).max(first));
        let mut rows: Vec<Row> = lines.into_iter().skip(first).take(end - first).collect();
        if let Some(last) = rows.last_mut() {
            // Nothing follows, so a soft wrap there would join with nothing.
            last.wrapped = false;
        }
        Replay {
            rows,
            cols,
            tables,
            head_dropped,
        }
    }
}

/// The result of a replay: trimmed rows plus the attribute tables they use.
pub struct Replay {
    rows: Vec<Row>,
    /// The replayed screen's width.
    cols: usize,
    tables: Tables,
    /// The cell budget evicted the oldest history rows.
    pub head_dropped: bool,
}

impl Replay {
    /// Number of rows in the result (history and screen, after trimming).
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Plain text like VTE's text export: one line per logical line
    /// (soft-wrapped rows joined), trailing blanks trimmed per line, lines
    /// joined by `\n`, no trailing newline. Tabs VTE stored as tabs come back
    /// as `\t`.
    pub fn to_plain(&self) -> String {
        let mut out = String::new();
        let mut line_start = 0;
        for (index, row) in self.rows.iter().enumerate() {
            let prefix = ascii_prefix(&row.cells, None);
            if prefix > 0 {
                push_ascii(&mut out, &row.cells[..prefix]);
            }
            for &cell in &row.cells[prefix..] {
                if !cell.is_fragment() {
                    // A tab head's scalar is already HT.
                    push_cell_text(&mut out, &self.tables, cell);
                }
            }
            if row.wrapped && index + 1 < self.rows.len() {
                // A soft-wrapped row is full width: pad cells it never wrote
                // (a wide character that did not fit leaves one) are part of
                // the logical line, exactly as VTE exports them.
                continue;
            }
            trim_trailing_blanks(&mut out, line_start);
            if index + 1 < self.rows.len() {
                out.push('\n');
            }
            line_start = out.len();
        }
        out
    }

    /// The rows as terminal input: each row's visible cells, rows joined by
    /// `\r\n`, SGR emitted only where the style changes, OSC 8 opened and
    /// closed around linked cells, and a final `CSI 0 m` when a style is
    /// still active at the end. Rows never exceed the replay's width, so feeding this to a
    /// terminal at least that wide reproduces the rows one-to-one.
    ///
    /// A soft-wrapped row that fills the whole width (or all but the column a
    /// wide character did not fit) is not followed by `\r\n`: the next row's text continues the logical line, so the target
    /// terminal autowraps it (or, when wider, joins it) and keeps it one line
    /// it can rewrap on resize. A tab that ends on a default tab stop (every
    /// 8 columns) is written as `\t`, so copying from the target yields the
    /// tab the program wrote; other tabs stay spaces.
    pub fn to_ansi(&self) -> String {
        self.to_ansi_with_budget(usize::MAX)
            .expect("an allocated string cannot exceed usize::MAX bytes")
    }

    fn painted_rows(&self) -> impl Iterator<Item = (&Row, usize, bool)> + '_ {
        let mut prev_wrapped_len = None;
        self.rows.iter().map(move |row| {
            // A full previous row keeps its wrap. An early wrap immediately
            // preceding a wide character does too.
            let starts_wide = row
                .cells
                .first()
                .is_some_and(|c| c.code & grid::WIDE != 0 && !c.is_fragment());
            let continued = prev_wrapped_len
                .is_some_and(|len| len == self.cols || (starts_wide && len + 1 == self.cols));
            let end = if row.wrapped {
                row.cells.len()
            } else {
                visible_len(&self.tables, row)
            };
            prev_wrapped_len = row.wrapped.then_some(end);
            (row, end, continued)
        })
    }

    fn uncertain_file_reference_lines(&self) -> impl Iterator<Item = usize> + '_ {
        let mut logical_line = 0;
        self.painted_rows()
            .enumerate()
            .filter_map(move |(index, (row, _, continued))| {
                if index == 0 {
                    return None;
                }
                if !continued {
                    logical_line += 1;
                    return None;
                }
                let left = &self.rows[index - 1];
                let starts_wide = row
                    .cells
                    .first()
                    .is_some_and(|cell| cell.code & grid::WIDE != 0 && !cell.is_fragment());
                (starts_wide
                    && left.cells.len() == self.cols
                    && left.cells.last().is_some_and(|cell| {
                        cell.code == 0 || (left.uncertain_reference_margin && cell.is_blank())
                    }))
                .then_some(logical_line)
            })
    }

    fn painted_cells(
        row: &Row,
        columns: std::ops::Range<usize>,
        continued: bool,
    ) -> impl Iterator<Item = (grid::Cell, bool)> + '_ {
        let mut skip_until = 0;
        row.cells[..columns.end]
            .iter()
            .copied()
            .enumerate()
            .skip(columns.start)
            .filter_map(move |(col, cell)| {
                if col < skip_until || (cell.is_fragment() && !cell.is_tab_head_fragment()) {
                    return None;
                }
                let tab_width = if cell.is_tab_head() {
                    row.tab_width(col)
                } else {
                    0
                };
                // A continued row begins in pending wrap. HT in its first
                // column would be lost, so preserve the tab's physical space.
                let tab = tab_width > 0
                    && !(continued && col == 0)
                    && tab_ends_on_default_stop(col, tab_width);
                if tab {
                    skip_until = col + tab_width;
                }
                Some((cell, tab))
            })
    }

    fn to_ansi_with_budget(&self, max_bytes: usize) -> Option<String> {
        let mut out = String::new();
        let mut scratch = AnsiScratch::default();
        let mut style = RowPen::plain();
        for (index, (row, end, continued)) in self.painted_rows().enumerate() {
            if index > 0 && !continued {
                out.push_str("\r\n");
            }
            style.write_cells(
                &mut out,
                &mut scratch,
                &self.tables,
                &row.cells[..end],
                |start| Self::painted_cells(row, start..end, continued),
                max_bytes,
            )?;
            if style.current.link != 0 {
                out.push_str("\x1b]8;;\x1b\\");
                style.current.link = 0;
                style.id = None;
            }
            if style.current.bg != pen::Color::Default || style.current.flags & pen::REVERSE != 0 {
                // A line feed that scrolls the target terminal paints the new
                // row with the current background (bce); do not let a
                // coloured tail bleed into the next row.
                write_sgr_transition(&mut out, &mut scratch.sgr, &style.current, &Pen::default());
                style = RowPen::plain();
            }
            if out.len() > max_bytes {
                return None;
            }
        }
        if !style.current.is_plain() {
            out.push_str("\x1b[0m");
        }
        (out.len() <= max_bytes).then_some(out)
    }
}

/// Consecutive cells with the same interned pen need no table lookup or
/// colour comparison. Keep the id until a link closes or a background
/// resets between rows. The default pen is always interned at index zero.
struct RowPen {
    current: Pen,
    id: Option<u32>,
}

/// One instance per append-only export. Interned pens (including links)
/// cannot change during export, so a given pair always produces the same
/// escape bytes. Store offsets in the output rather than copying strings.
#[derive(Default)]
struct AnsiScratch {
    sgr: SgrScratch,
    transitions: [Transition; 16],
}

#[derive(Default, Copy, Clone)]
struct Transition {
    from: u32,
    to: u32,
    start: usize,
    end: usize,
}

impl RowPen {
    fn plain() -> Self {
        Self {
            current: Pen::default(),
            id: Some(0),
        }
    }

    /// Write contiguous ASCII runs with one style and budget check per
    /// run. Resume the caller's tab and fragment handling on the first
    /// non-ASCII cell or after a single-cell run (dense style changes).
    fn write_cells<I: Iterator<Item = (grid::Cell, bool)>>(
        &mut self,
        out: &mut String,
        scratch: &mut AnsiScratch,
        tables: &Tables,
        cells: &[grid::Cell],
        painted: impl FnOnce(usize) -> I,
        limit: usize,
    ) -> Option<()> {
        let mut prefix = 0;
        while let Some(first) = cells.get(prefix) {
            let rest = &cells[prefix..];
            let count = ascii_prefix(rest, Some(first.pen));
            if count == 0 {
                break;
            }
            self.select(out, scratch, tables, first.pen);
            if count > limit.saturating_sub(out.len()) {
                return None;
            }
            push_ascii(out, &rest[..count]);
            prefix += count;
            if count == 1 {
                break;
            }
        }
        if prefix == cells.len() {
            return Some(());
        }
        for (cell, tab) in painted(prefix) {
            self.select(out, scratch, tables, cell.pen);
            if tab {
                out.push('\t');
            } else if cell.is_tab_head() || cell.is_tab_head_fragment() {
                out.push(' ');
            } else {
                push_cell_text(out, tables, cell);
            }
            if out.len() > limit {
                return None;
            }
        }
        Some(())
    }

    #[inline]
    fn select(&mut self, out: &mut String, scratch: &mut AnsiScratch, tables: &Tables, id: u32) {
        if self.id == Some(id) {
            return;
        }
        let next = tables.pen(id);
        if let Some(from) = self.id {
            // A collision just replaces the old entry. Equal ids returned
            // above, so the initial (0, 0) entries never match.
            let slot = id.wrapping_mul(2).wrapping_add(from) as usize % scratch.transitions.len();
            let cached = &mut scratch.transitions[slot];
            if (cached.from, cached.to) == (from, id) {
                out.extend_from_within(cached.start..cached.end);
            } else {
                let start = out.len();
                self.transition(out, &mut scratch.sgr, tables, next);
                *cached = Transition {
                    from,
                    to: id,
                    start,
                    end: out.len(),
                };
            }
        } else {
            self.transition(out, &mut scratch.sgr, tables, next);
        }
        self.current = *next;
        self.id = Some(id);
    }

    fn transition(&self, out: &mut String, scratch: &mut SgrScratch, tables: &Tables, next: &Pen) {
        if self.current.link != next.link {
            out.push_str("\x1b]8;");
            out.push_str(if next.link == 0 {
                ";"
            } else {
                tables.link(next.link)
            });
            out.push_str("\x1b\\");
        }
        write_sgr_transition(out, scratch, &self.current, next);
    }
}

/// Test the full code to exclude tabs, fragments, clusters and wide heads.
fn ascii_prefix(cells: &[grid::Cell], pen: Option<u32>) -> usize {
    let mut start = 0;
    // Test styled runs in groups so the range and pen checks can
    // be vectorized. A failing group is retried one cell at a time.
    if let Some(pen) = pen {
        while let Some(block) = cells[start..].first_chunk::<8>() {
            let all_ascii = block.iter().fold(true, |acc, cell| {
                acc & (0x20..=0x7e).contains(&cell.code) & (cell.pen == pen)
            });
            if !all_ascii {
                break;
            }
            start += block.len();
        }
    }
    start
        + cells[start..]
            .iter()
            .take_while(|cell| {
                (0x20..=0x7e).contains(&cell.code) && pen.is_none_or(|id| cell.pen == id)
            })
            .count()
}

fn push_ascii(out: &mut String, cells: &[grid::Cell]) {
    // Small runs cost less to append directly than to pack and validate.
    if cells.len() < 32 {
        out.extend(
            cells
                .iter()
                .map(|cell| char::from((cell.code & 0x7f) as u8)),
        );
        return;
    }
    out.reserve(cells.len());
    // Gather ASCII into a small byte buffer so the compiler can vectorize
    // the low-byte extraction and append a full block at once.
    let mut block = [0; 128];
    for chunk in cells.chunks(block.len()) {
        let bytes = &mut block[..chunk.len()];
        for (dst, cell) in bytes.iter_mut().zip(chunk) {
            *dst = cell.code as u8;
        }
        out.push_str(std::str::from_utf8(bytes).expect("validated ASCII"));
    }
}

/// Appends what a (non-fragment) cell displays; never-written cells read as
/// spaces.
#[inline(always)]
fn push_cell_text(out: &mut String, tables: &Tables, cell: grid::Cell) {
    let code = cell.code & grid::VALUE_MASK;
    if cell.code & grid::CLUSTER != 0 {
        out.push_str(tables.cluster(code));
    } else if code == 0 {
        out.push(' ');
    } else {
        out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
    }
}

/// Removes trailing spaces and tabs of the line that starts at `from`.
fn trim_trailing_blanks(out: &mut String, from: usize) {
    let keep = out[from..].trim_end_matches([' ', '\t']).len();
    out.truncate(from + keep);
}

/// Whether a cell shows anything: a glyph, or a blank whose background or
/// line decorations are visible.
fn cell_is_visible(tables: &Tables, cell: grid::Cell) -> bool {
    !cell.is_blank() || tables.pen(cell.pen).blank_is_visible()
}

/// Cells up to and including the last visible one (a wide character's
/// fragment is included with its head).
fn visible_len(tables: &Tables, row: &Row) -> usize {
    let Some(last) = row.cells.iter().rposition(|&c| {
        (c.code & FRAGMENT == 0 || c.is_tab_head_fragment()) && cell_is_visible(tables, c)
    }) else {
        return 0;
    };
    let mut end = last + 1;
    while end < row.cells.len() && row.cells[end].code == FRAGMENT {
        end += 1;
    }
    end
}

/// Whether a tab at `col` spanning `width` columns is exactly what `\t`
/// produces under the default tab stops (every 8 columns).
fn tab_ends_on_default_stop(col: usize, width: usize) -> bool {
    col + width == (col / 8 + 1) * 8
}

fn row_is_visible(tables: &Tables, row: &Row) -> bool {
    visible_len(tables, row) > 0
}

/// Whether a captured stream moves the cursor vertically or edits the screen
/// in ways a line-oriented strip cannot reproduce: absolute or vertical cursor
/// motion (`CUP`, `HVP`, `VPA`, `CUU`, `CUD`, `CPL`, `CNL`), explicit horizontal
/// motion (`CUF`, `CUB`, `CHA`, `HPA`), scroll regions
/// (`DECSTBM`), index/next line/reverse index (`IND`/`NEL`/`RI`), line
/// insertion/deletion, character edits (`ICH`/`DCH`/`ECH`), tab movement
/// (`CHT`/`CBT`), scrolling (`SU`/`SD`), cursor restore (`DECRC`, `CSI u`),
/// screen alignment (`DECALN`), a full reset (`RIS`) or an erase beyond the
/// current line (`ED`, `DECSED`). UTF-8 encoded C1 controls count like their
/// ESC forms, including U+009B for CSI. False positives only cost time — the
/// screen replay of plain line output equals the plain strip — so the scan
/// errs on the side of `true`.
pub fn stream_needs_screen_replay(bytes: &[u8]) -> bool {
    let mut i = 0;
    while let Some(offset) = memchr::memchr2(0x1b, 0xc2, &bytes[i..]) {
        let at = i + offset;
        let body = if bytes[at] == 0xc2 {
            // Only UTF-8 encoded C1 controls count, never a lone continuation
            // byte or the same low byte inside another Unicode character.
            match bytes.get(at + 1) {
                Some(0x84 | 0x85 | 0x8d) => return true,
                Some(0x9b) => at + 2,
                _ => {
                    i = at + 1;
                    continue;
                }
            }
        } else {
            match bytes.get(at + 1) {
                Some(b'D' | b'E' | b'M' | b'8' | b'c') => return true,
                Some(b'#') if bytes.get(at + 2) == Some(&b'8') => return true,
                Some(b'[') => at + 2,
                _ => {
                    i = at + 1;
                    continue;
                }
            }
        };
        match csi_needs_screen_replay(bytes, body) {
            CsiScan::Needs => return true,
            CsiScan::Unterminated => return false,
            CsiScan::Plain(next) => i = next,
        }
    }
    false
}

enum CsiScan {
    Needs,
    Unterminated,
    /// A CSI the strip handles; scanning resumes at this index.
    Plain(usize),
}

/// Scans the CSI whose parameters start at `body` (just past `ESC [` or C1).
fn csi_needs_screen_replay(bytes: &[u8], body: usize) -> CsiScan {
    let mut j = body;
    let private = matches!(bytes.get(j), Some(0x3c..=0x3f));
    while j < bytes.len() && !(0x40..=0x7e).contains(&bytes[j]) {
        if bytes[j] == 0x1b {
            break;
        }
        j += 1;
    }
    let Some(&fin) = bytes.get(j) else {
        return CsiScan::Unterminated;
    };
    let intermediate = bytes[body..j].iter().any(|b| (0x20..=0x2f).contains(b));
    // DECSED (`CSI ? J`) erases like ED; other private sequences are modes.
    let decsed = private && bytes[body] == b'?' && fin == b'J';
    if (!private || decsed)
        && !intermediate
        && matches!(
            fin,
            b'@' | b'A'
                | b'B'
                | b'C'
                | b'D'
                | b'E'
                | b'F'
                | b'G'
                | b'H'
                | b'I'
                | b'f'
                | b'd'
                | b'J'
                | b'L'
                | b'M'
                | b'P'
                | b'S'
                | b'T'
                | b'X'
                | b'Z'
                | b'`'
                | b'r'
                | b'u'
        )
    {
        return CsiScan::Needs;
    }
    CsiScan::Plain(j)
}

/// Re-synchronises a byte ring whose front was dropped at an arbitrary byte:
/// returns the stream from the first escape sequence or the first full line,
/// whichever comes first, so a CSI tail (`8;29H`) or half a UTF-8 character at
/// the cut is not printed as text. Only call it when the ring actually dropped
/// its front; an intact stream starts at a real boundary already. When
/// neither an `ESC` nor a line feed exists, only a leading run of UTF-8
/// continuation bytes is skipped.
pub fn resync_ring_head(bytes: &[u8]) -> &[u8] {
    let after_lf = memchr::memchr(b'\n', bytes).map(|i| i + 1);
    let esc = memchr::memchr(0x1b, bytes);
    let start = match (esc, after_lf) {
        (Some(e), Some(l)) => e.min(l),
        (Some(e), None) => e,
        (None, Some(l)) => l,
        (None, None) => bytes
            .iter()
            .position(|&b| b & 0xc0 != 0x80)
            .unwrap_or(bytes.len()),
    };
    &bytes[start..]
}
