//! Live VT screen ownership, row edits, region shifts and physical resizing.
//!
//! The host selects a compatibility profile and consumes history and graphics
//! effects. Public fields are an explicit transitional orchestration boundary,
//! not a mirrored screen or a Deref facade. Every row operation returns bounded
//! effects which the host must consume before the next protocol command.
pub use crate::grid::RegionDirection;
use crate::grid::{
    AsciiOverwritePolicy, Color, CursorShape, RawRowId, RegionWrapPolicy, ScrollbackLine,
    StyleFlags, TerminalCell, TerminalGrid, WideArchiveCache, WideCellEditPolicy,
    WideContinuationProtection,
};
use crate::hyperlink::HyperlinkId;
use crate::protocol_state::ProtocolState;
use smallvec::SmallVec;
use std::ops::{Range, RangeInclusive};
use unicode_normalization::UnicodeNormalization;

/// Choose how many primary rows to move into history on a height reduction.
/// Use blank space below the cursor first and keep the cursor on screen.
pub fn rows_to_archive_on_height_shrink(
    old_rows: usize,
    new_rows: usize,
    cursor_row: usize,
    mut blank_row: impl FnMut(usize) -> bool,
) -> usize {
    let shrink = old_rows.saturating_sub(new_rows);
    let blank_below = (cursor_row.saturating_add(1)..old_rows)
        .rev()
        .take(shrink)
        .take_while(|&row| blank_row(row))
        .count();
    shrink.saturating_sub(blank_below).min(cursor_row)
}

/// NFC composition accepted by scalar-cell legacy profiles. Multi-scalar
/// results stay unrepresented, as in the original Ember/Frost cell models.
pub fn compose_scalar_pair(base: char, mark: char) -> Option<char> {
    let mut normalized = [base, mark].into_iter().nfc();
    match (normalized.next(), normalized.next()) {
        (Some(ch), None) => Some(ch),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Charset {
    #[default]
    Ascii,
    DecSpecialGraphics,
}

impl Charset {
    fn translate_hosted_gl(self, ch: char) -> char {
        if self == Self::DecSpecialGraphics && ch == '_' {
            ' '
        } else {
            self.translate(ch)
        }
    }

    /// Map a graphic character under the selected DEC character set.
    pub fn translate(self, ch: char) -> char {
        match self {
            Charset::Ascii => ch,
            Charset::DecSpecialGraphics => match ch {
                '`' => '◆',
                'a' => '▒',
                'b' => '␉',
                'c' => '␌',
                'd' => '␍',
                'e' => '␊',
                'f' => '°',
                'g' => '±',
                'h' => '␤',
                'i' => '␋',
                'j' => '┘',
                'k' => '┐',
                'l' => '┌',
                'm' => '└',
                'n' => '┼',
                'o' => '⎺',
                'p' => '⎻',
                'q' => '─',
                'r' => '⎼',
                's' => '⎽',
                't' => '├',
                'u' => '┤',
                'v' => '┴',
                'w' => '┬',
                'x' => '│',
                'y' => '≤',
                'z' => '≥',
                '{' => 'π',
                '|' => '≠',
                '}' => '£',
                '~' => '·',
                _ => ch,
            },
        }
    }
}

#[derive(Clone, Copy)]
struct CharsetBanks {
    upper: [Charset; 2],
    invoked: u8,
    invoked_gr: u8,
    latin1: u8,
    british: u8,
    single_shift: Option<u8>,
}
impl Default for CharsetBanks {
    fn default() -> Self {
        Self {
            upper: [Charset::Ascii; 2],
            invoked: 0,
            invoked_gr: 2,
            latin1: 0,
            british: 0,
            single_shift: None,
        }
    }
}

/// DECSC/DECRC 保存的完整光标状态(含 SGR 属性、字符集、模式),
/// 与备用屏幕缓冲使用的 saved_cursor_row/col 解耦。
#[derive(Clone, Debug)]
pub struct SavedCursorState {
    pub row: usize,
    pub col: usize,
    pub fg: Color,
    pub bg: Color,
    pub flags: StyleFlags,
    pub g0: Charset,
    pub g1: Charset,
    pub active: Charset,
    pub origin_mode: bool,
    pub autowrap: bool,
    // VT510: DECSC 须保存 Last Column Flag(延迟换行标志),DECRC 须恢复。
    // 否则右 prompt(如 starship cmd_duration)写到末列后 pending_wrap=true,
    // 经 CSI u/ESC 8 恢复光标到 prompt 之后,下一字符(如 zsh-autosuggestions 的
    // ghost 文本)会立刻触发换行,在屏底触发滚动,光标看似下移一行。
    pub pending_wrap: bool,
}

/// A borrow of the active cursor, pen and character set. The DECSC slot and
/// the hidden primary screen both use the same snapshot representation.
pub struct CursorDrawing<'a> {
    pub position: (&'a mut usize, &'a mut usize),
    pub fg: &'a mut Color,
    pub bg: &'a mut Color,
    pub flags: &'a mut StyleFlags,
    pub g0: &'a mut Charset,
    pub g1: &'a mut Charset,
    pub active: &'a mut Charset,
    pub origin_mode: &'a mut bool,
    pub pending_wrap: &'a mut bool,
}

impl CursorDrawing<'_> {
    pub fn snapshot(&self, autowrap: bool) -> SavedCursorState {
        SavedCursorState {
            row: *self.position.0,
            col: *self.position.1,
            fg: *self.fg,
            bg: *self.bg,
            flags: *self.flags,
            g0: *self.g0,
            g1: *self.g1,
            active: *self.active,
            origin_mode: *self.origin_mode,
            autowrap,
            pending_wrap: *self.pending_wrap,
        }
    }

    fn restore_pen(&mut self, saved: &SavedCursorState) {
        *self.fg = saved.fg;
        *self.bg = saved.bg;
        *self.flags = saved.flags;
        *self.g0 = saved.g0;
        *self.g1 = saved.g1;
        *self.active = saved.active;
        *self.origin_mode = saved.origin_mode;
    }

    /// DECRC clamps saved coordinates to the current geometry. The caller owns
    /// protocol mode 7 and chooses whether to restore the snapshot's value.
    pub fn restore(&mut self, saved: Option<&SavedCursorState>, rows: usize, cols: usize) {
        if let Some(saved) = saved {
            *self.position.0 = saved.row.min(rows.saturating_sub(1));
            *self.position.1 = saved.col.min(cols.saturating_sub(1));
            self.restore_pen(saved);
            *self.pending_wrap = saved.pending_wrap;
        } else {
            // DEC DECRC defines a normal home drawing state when DECSC has
            // never populated this slot. This is not a screen or mode reset.
            *self.position.0 = 0;
            *self.position.1 = 0;
            *self.fg = Color::Default;
            *self.bg = Color::Default;
            *self.flags = StyleFlags::default();
            *self.g0 = Charset::Ascii;
            *self.g1 = Charset::Ascii;
            *self.active = Charset::Ascii;
            *self.origin_mode = false;
            *self.pending_wrap = false;
        }
    }
}

/// A completed, nonstructural edit of one physical row. `changed` includes
/// collateral wide-pair repairs; `printed` includes only cells actually written
/// by printable output. Erases and shifts must never claim output ownership.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowMutation {
    pub row: usize,
    pub row_id: RawRowId,
    pub changed: Range<usize>,
    pub printed: Option<Range<usize>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WriteProfile {
    Ember,
    FrostLegacy,
}

/// One printable-ASCII overwrite step, never an accumulated effect batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AsciiWriteStep {
    /// No bytes consumed. Complete host wrap/scroll/rebase before retrying.
    NeedsWrap,
    /// Apply this row mutation immediately, then advance by `consumed` bytes.
    Written {
        consumed: usize,
        mutation: RowMutation,
    },
    /// Empty input or the original row writer's no-progress result.
    Stopped,
}

/// Physical vertical operations. LF also covers VT, FF, IND and NEL's
/// second half. Wrap is admitted by the existing printable-output path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerticalMotion {
    LineFeed,
    ReverseIndex,
    Wrap,
}

/// Original departure coordinates, captured before any physical row shift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VerticalDeparture {
    pub row_id: RawRowId,
    pub row: usize,
    pub width: usize,
}

/// One synchronous physical operation, not an event queue. Consume `region`
/// completely before hard-LF ownership or initial-wrap rebasing. RI has no
/// departure ownership notification. Host archive admission and all revisions,
/// graphics, history, viewport and output ownership remain outside the engine.
#[derive(Clone, Debug)]
pub struct VerticalMutation {
    pub departure: Option<VerticalDeparture>,
    pub region: Option<RegionMutation>,
}

/// A physical row removed by a completed region operation. The original identity
/// is retained even when untracked. Captured content belongs to this removed row,
/// not to a still-live snapshot. Capturing it does not decide to archive it.
#[derive(Clone, Debug)]
pub struct RemovedRow {
    pub original_row: usize,
    pub row_id: RawRowId,
    pub captured: Option<ScrollbackLine>,
}

/// Bounded structural effects, to be applied before another protocol operation.
/// No host revisions, graphics, history, selection or output ownership are
/// updated here. Retained row identities move with their cells; only vacancies
/// receive new IDs. No part of a region shift is printable output.
#[derive(Clone, Debug)]
pub struct RegionMutation {
    pub direction: RegionDirection,
    pub top: usize,
    pub bottom: usize,
    pub count: usize,
    pub removed: SmallVec<[RemovedRow; 1]>,
    pub dirty_rows: Range<usize>,
}

/// Completed physical resize. Only the host-selected top prefix is captured;
/// bottom rows truncated by either grid are discarded, not copied to history.
/// The transferred rows retain their original widths, wrap flags and identities.
/// Consume these effects before another operation; history admission/pinning,
/// graphics, cache invalidation, revisions and selection remain host concerns.
#[derive(Clone, Debug)]
pub struct ResizeMutation {
    pub old_rows: usize,
    pub old_cols: usize,
    pub rows: usize,
    pub cols: usize,
    pub transferred: SmallVec<[ScrollbackLine; 1]>,
    pub dirty_rows: Range<usize>,
}

/// Frost resize effects for a host that tracks alternate-screen row movement.
#[derive(Clone, Debug)]
pub struct FrostLegacyResizeMutation {
    pub geometry: ResizeMutation,
    /// Count of old alternate rows discarded above the retained rows. The host
    /// must clip and rebase alternate anchors before publishing the new geometry.
    pub discarded_alternate_top: usize,
}

/// Completed entry into the alternate screen. A clear is an in-place BCE fill,
/// not a row replacement: identities and wraps are unchanged. The host applies
/// its clear/provenance/dirty/graphics hooks only when this range is present.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlternateEntry {
    pub cleared_rows: Option<Range<usize>>,
}

/// Completed return to the primary screen. Apply drawing effects after the
/// host's keyboard-stack switch and before dispatching another command.
/// Autowrap remains owned by ProtocolState; None retains its current mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlternateExit {
    pub global_background: Color,
    pub restore_autowrap: Option<bool>,
    pub dirty_rows: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlternateRestorePolicy {
    /// Preserve Ember's prior 47/1047 behavior and the 1049 cursor save.
    Standard { restore_position: bool },
    /// Frost historically restores position and the last-column latch for all
    /// three alternate modes, and keeps the live DECAWM protocol flag.
    Frost,
}

/// Live buffer pair with matching dimensions. The grid type includes any host
/// row metadata that accompanies the grid during the swap. History admission,
/// screen clearing, cursor shape, colors outside the cursor pen, hyperlinks and
/// keyboard state are applied by the caller in its original event order.
pub struct AlternateScreenControls<'a, Grid> {
    pub grid: &'a mut Grid,
    pub alt_grid: &'a mut Grid,
    pub use_alt_buffer: &'a mut bool,
    pub cursor: CursorDrawing<'a>,
    pub primary_position: (&'a mut usize, &'a mut usize),
    pub alternate_position: (&'a mut usize, &'a mut usize),
    pub saved_primary: &'a mut Option<SavedCursorState>,
    charset_banks: &'a mut CharsetBanks,
    saved_primary_banks: &'a mut CharsetBanks,
    pub margins: (&'a mut usize, &'a mut usize),
    pub rows: usize,
}

impl<Grid> AlternateScreenControls<'_, Grid> {
    fn reset_margins(&mut self) {
        *self.margins.0 = 0;
        *self.margins.1 = self.rows.saturating_sub(1);
    }

    /// Record the primary cursor if requested and swap the actual grid pair.
    /// The alternate cursor slot records the pre-clear cursor at entry.
    pub fn enter(&mut self, save_cursor: bool, autowrap: bool) -> bool {
        if *self.use_alt_buffer {
            return false;
        }
        if save_cursor {
            *self.primary_position.0 = *self.cursor.position.0;
            *self.primary_position.1 = *self.cursor.position.1;
            *self.saved_primary = Some(self.cursor.snapshot(autowrap));
            *self.saved_primary_banks = *self.charset_banks;
        }
        std::mem::swap(self.grid, self.alt_grid);
        *self.alternate_position.0 = *self.cursor.position.0;
        *self.alternate_position.1 = *self.cursor.position.1;
        *self.use_alt_buffer = true;
        self.reset_margins();
        true
    }

    fn swap_to_primary(&mut self) -> bool {
        if !*self.use_alt_buffer {
            return false;
        }
        *self.alternate_position.0 = *self.cursor.position.0;
        *self.alternate_position.1 = *self.cursor.position.1;
        std::mem::swap(self.grid, self.alt_grid);
        *self.use_alt_buffer = false;
        true
    }

    /// A successful swap yields the optional DECAWM setting to apply after the
    /// host switches its protocol screen. No saved cursor is consumed on no-op.
    pub fn leave(&mut self, policy: AlternateRestorePolicy) -> Option<AlternateExit> {
        if !self.swap_to_primary() {
            return None;
        }
        let frost = policy == AlternateRestorePolicy::Frost;
        if frost
            || matches!(
                policy,
                AlternateRestorePolicy::Standard {
                    restore_position: true
                }
            )
        {
            *self.cursor.position.0 = *self.primary_position.0;
            *self.cursor.position.1 = *self.primary_position.1;
        }
        self.reset_margins();
        *self.cursor.pending_wrap = false;
        let restore_autowrap = if let Some(saved) = self.saved_primary.take() {
            self.cursor.restore_pen(&saved);
            *self.charset_banks = *self.saved_primary_banks;
            *self.cursor.pending_wrap = frost && saved.pending_wrap;
            (!frost).then_some(saved.autowrap)
        } else {
            *self.cursor.fg = Color::Default;
            *self.cursor.bg = Color::Default;
            *self.cursor.flags = StyleFlags::default();
            if frost {
                *self.cursor.origin_mode = false;
            }
            None
        };
        Some(AlternateExit {
            global_background: *self.cursor.bg,
            restore_autowrap,
            dirty_rows: 0..self.rows,
        })
    }
}

/// Tab stops at columns 8, 16, and so on. The engine and Frost retain their
/// respective initial flag at column zero, which is also the backward fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabStopOrigin {
    Set,
    Clear,
}

pub fn default_tab_stops(cols: usize, origin: TabStopOrigin) -> Vec<bool> {
    let mut stops = Vec::new();
    resize_tab_stops(&mut stops, cols, origin);
    stops
}

/// Preserve customized stops in retained columns and initialize only new ones.
pub fn resize_tab_stops(stops: &mut Vec<bool>, cols: usize, origin: TabStopOrigin) {
    let old_len = stops.len();
    stops.resize(cols, false);
    for (col, stop) in stops.iter_mut().enumerate().skip(old_len) {
        *stop = col % 8 == 0 && (col != 0 || origin == TabStopOrigin::Set);
    }
}

fn next_tab_stop(stops: &[bool], cols: usize, col: usize) -> usize {
    let mut next = col.saturating_add(1);
    while next < cols {
        if stops.get(next).copied().unwrap_or(false) {
            return next;
        }
        next += 1;
    }
    cols.saturating_sub(1)
}

fn previous_tab_stop(stops: &[bool], cols: usize, col: usize) -> usize {
    let mut prev = col.min(cols);
    while prev > 0 {
        prev -= 1;
        if stops.get(prev).copied().unwrap_or(false) {
            return prev;
        }
    }
    0
}

/// Mutate the actual live cursor and margin state for VT controls. Both screen
/// hosts borrow their existing state here, so no cursor copy needs reconciling.
/// These operations never scroll physical rows and require a nonempty grid.
pub struct CursorControls<'a> {
    pub rows: usize,
    pub cols: usize,
    pub row: &'a mut usize,
    pub col: &'a mut usize,
    pub top: &'a mut usize,
    pub bottom: &'a mut usize,
    pub origin_mode: &'a mut bool,
    pub pending_wrap: &'a mut bool,
    pub tab_stops: &'a mut [bool],
    horizontal: Range<usize>,
}

impl CursorControls<'_> {
    pub fn move_up(&mut self, count: usize) {
        *self.pending_wrap = false;
        let limit = if *self.row >= *self.top { *self.top } else { 0 };
        *self.row = self.row.saturating_sub(count).max(limit);
    }

    pub fn move_down(&mut self, count: usize) {
        *self.pending_wrap = false;
        let limit = if *self.row <= *self.bottom {
            *self.bottom
        } else {
            self.rows - 1
        };
        *self.row = self.row.saturating_add(count).min(limit);
    }

    pub fn move_forward(&mut self, count: usize) {
        *self.pending_wrap = false;
        let end = if *self.col < self.horizontal.end {
            self.horizontal.end
        } else {
            self.cols
        };
        *self.col = self.col.saturating_add(count).min(end - 1);
    }

    pub fn move_backward(&mut self, count: usize) {
        *self.pending_wrap = false;
        let left = if *self.col >= self.horizontal.start {
            self.horizontal.start
        } else {
            0
        };
        *self.col = self.col.saturating_sub(count).max(left);
    }

    pub fn set_column(&mut self, one_based: usize) {
        *self.pending_wrap = false;
        let column = one_based.saturating_sub(1);
        *self.col = if *self.origin_mode {
            self.horizontal
                .start
                .saturating_add(column)
                .min(self.horizontal.end - 1)
        } else {
            column.min(self.cols - 1)
        };
    }

    pub fn set_row(&mut self, one_based: usize) {
        *self.pending_wrap = false;
        let row = one_based.saturating_sub(1);
        *self.row = if *self.origin_mode {
            self.top.saturating_add(row).min(*self.bottom)
        } else {
            row.min(self.rows - 1)
        };
    }

    pub fn set_position(&mut self, row: usize, col: usize) {
        self.set_row(row);
        self.set_column(col);
    }

    pub fn tab_forward(&mut self, count: usize) {
        *self.pending_wrap = false;
        if count == 0 || self.cols == 0 {
            return;
        }
        let right = self.horizontal.end;
        let end = right.min(self.tab_stops.len());
        let start = self.col.saturating_add(1).min(end);
        *self.col = self.tab_stops[start..end]
            .iter()
            .enumerate()
            .filter(|(_, stop)| **stop)
            .nth(count - 1)
            .map_or(right - 1, |(index, _)| start + index);
    }

    pub fn tab_backward(&mut self, count: usize) {
        *self.pending_wrap = false;
        if count == 0 || self.cols == 0 {
            return;
        }
        let end = (*self.col).min(self.cols).min(self.tab_stops.len());
        let left = if *self.origin_mode {
            self.horizontal.start
        } else {
            0
        };
        let start = left.min(end);
        *self.col = self.tab_stops[start..end]
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, stop)| **stop)
            .nth(count - 1)
            .map_or(left, |(index, _)| start + index);
    }

    pub fn set_tab_stop(&mut self, enabled: bool) {
        if let Some(stop) = self.tab_stops.get_mut(*self.col) {
            *stop = enabled;
        }
    }

    pub fn clear_all_tab_stops(&mut self) {
        self.tab_stops.fill(false);
    }

    /// DECSTBM uses the page limits when the requested bounds are reversed.
    /// The caller resolves default parameters before setting the margins.
    pub fn set_scroll_region(&mut self, top: usize, bottom: usize) {
        let last_row = self.rows - 1;
        *self.top = top.saturating_sub(1).min(last_row);
        *self.bottom = bottom.saturating_sub(1).min(last_row);
        if *self.top > *self.bottom {
            *self.top = 0;
            *self.bottom = last_row;
        }
        self.set_position(1, 1);
    }

    pub fn set_origin_mode(&mut self, enabled: bool) {
        *self.origin_mode = enabled;
        self.set_position(1, 1);
    }
}

#[derive(Default)]
struct HostedCursorSave {
    state: Option<SavedCursorState>,
    banks: CharsetBanks,
    cir_offset: Option<usize>,
}

/// Sole live owner of the active and inactive grids and their drawing state.
/// Autowrap is deliberately absent: ProtocolState mode 7 is authoritative.
///
/// During this transitional extraction the host may mutate fields for structural
/// operations. It must keep both grids nonempty, cursor positions in bounds and
/// margins valid before calling row operations, and immediately consume their
/// effects. Rows keep their identities throughout each nonstructural operation.
pub struct ScreenState<Grid = TerminalGrid> {
    pub grid: Grid,
    pub alt_grid: Grid,
    archive_scratch: Vec<u8>,
    wide_archive_cache: WideArchiveCache,
    compact_archives: bool,
    revivable_archives: bool,
    pub use_alt_buffer: bool,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub saved_cursor_row: usize,
    pub saved_cursor_col: usize,
    pub alt_cursor_row: usize,
    pub alt_cursor_col: usize,
    pub cursor_shape: CursorShape,
    pub saved_primary_cursor_shape: Option<CursorShape>,
    pub saved_state: Option<SavedCursorState>,
    pub saved_primary_screen_state: Option<SavedCursorState>,
    pub insert_mode: bool,
    // Hosted ANSI LNM, independent of DEC private mode 20.
    pub(crate) line_feed_new_line: bool,
    pub last_printed_char: Option<char>,
    pub origin_mode: bool,
    pub tab_stops: Vec<bool>,
    is_hosted: bool,
    virgin_inactive_alternate: bool,
    pub pending_wrap: bool,
    // Hosted DECRSPS or tab-motion physical column, keyed by row, paint column,
    // and right limit. Kept separate from the public saved-cursor contract.
    pub(crate) hosted_cir_column: Option<(usize, usize, usize, usize)>,
    // Preserve the displacement from the saved paint head when resize moves
    // or clamps the saved position.
    pub(crate) saved_hosted_cir_column_offset: Option<usize>,
    pub current_fg: Color,
    pub current_bg: Color,
    pub current_flags: StyleFlags,
    pub(crate) extended_rendition: bool,
    pub current_hyperlink: HyperlinkId,
    pub scroll_region_top: usize,
    pub scroll_region_bottom: usize,
    // DECLRMM and its half-open columns are owned by the live screen.
    horizontal_margins: Option<(usize, usize)>,
    pub g0_charset: Charset,
    pub g1_charset: Charset,
    pub active_charset: Charset,
    // UK NRCS glyph selection over fixed UTF-8. DECNRCM changes this mapping
    // without XTerm's separate UTF-8/ISO-2022 decoder switch and bank reset.
    pub(crate) national_replacement_mode: bool,
    charset_banks: CharsetBanks,
    saved_cursor_banks: CharsetBanks,
    inactive_hosted_cursor_save: HostedCursorSave,
    saved_primary_banks: CharsetBanks,
}

impl<Grid: AsRef<TerminalGrid>> ScreenState<Grid> {
    /// Adopt the actual grid pair, including host row identity and metadata.
    ///
    /// # Panics
    /// Both grids must have matching, nonzero dimensions.
    pub fn with_grid_pair(grid: Grid, alt_grid: Grid, tab_stop_origin: TabStopOrigin) -> Self {
        let (rows, cols) = (grid.as_ref().rows(), grid.as_ref().cols());
        assert!(rows > 0 && cols > 0);
        assert_eq!(
            (rows, cols),
            (alt_grid.as_ref().rows(), alt_grid.as_ref().cols())
        );
        Self {
            grid,
            alt_grid,
            archive_scratch: Vec::new(),
            wide_archive_cache: WideArchiveCache::default(),
            compact_archives: false,
            revivable_archives: false,
            use_alt_buffer: false,
            cursor_row: 0,
            cursor_col: 0,
            saved_cursor_row: 0,
            saved_cursor_col: 0,
            alt_cursor_row: 0,
            alt_cursor_col: 0,
            cursor_shape: CursorShape::default(),
            saved_primary_cursor_shape: None,
            saved_state: None,
            saved_primary_screen_state: None,
            insert_mode: false,
            line_feed_new_line: false,
            last_printed_char: None,
            origin_mode: false,
            tab_stops: default_tab_stops(cols, tab_stop_origin),
            is_hosted: false,
            virgin_inactive_alternate: false,
            pending_wrap: false,
            hosted_cir_column: None,
            saved_hosted_cir_column_offset: None,
            current_fg: Color::Default,
            current_bg: Color::Default,
            current_flags: StyleFlags::default(),
            extended_rendition: false,
            current_hyperlink: HyperlinkId::NONE,
            scroll_region_top: 0,
            scroll_region_bottom: rows - 1,
            horizontal_margins: None,
            g0_charset: Charset::Ascii,
            g1_charset: Charset::Ascii,
            active_charset: Charset::Ascii,
            national_replacement_mode: false,
            charset_banks: CharsetBanks::default(),
            saved_cursor_banks: CharsetBanks::default(),
            inactive_hosted_cursor_save: HostedCursorSave::default(),
            saved_primary_banks: CharsetBanks::default(),
        }
    }

    /// Admit conceal and overline when the native consumer can draw them.
    pub fn enable_extended_rendition(&mut self) {
        self.extended_rendition = true;
    }

    pub fn alternate_screen_controls(&mut self) -> AlternateScreenControls<'_, Grid> {
        self.charset_banks.invoked = self.invoked_charset_bank();
        let rows = self.grid.as_ref().rows();
        AlternateScreenControls {
            grid: &mut self.grid,
            alt_grid: &mut self.alt_grid,
            use_alt_buffer: &mut self.use_alt_buffer,
            cursor: CursorDrawing {
                position: (&mut self.cursor_row, &mut self.cursor_col),
                fg: &mut self.current_fg,
                bg: &mut self.current_bg,
                flags: &mut self.current_flags,
                g0: &mut self.g0_charset,
                g1: &mut self.g1_charset,
                active: &mut self.active_charset,
                origin_mode: &mut self.origin_mode,
                pending_wrap: &mut self.pending_wrap,
            },
            primary_position: (&mut self.saved_cursor_row, &mut self.saved_cursor_col),
            alternate_position: (&mut self.alt_cursor_row, &mut self.alt_cursor_col),
            saved_primary: &mut self.saved_primary_screen_state,
            charset_banks: &mut self.charset_banks,
            saved_primary_banks: &mut self.saved_primary_banks,
            margins: (&mut self.scroll_region_top, &mut self.scroll_region_bottom),
            rows,
        }
    }

    pub fn cursor_controls(&mut self) -> CursorControls<'_> {
        let horizontal = self.horizontal_margins();
        CursorControls {
            rows: self.grid.as_ref().rows(),
            cols: self.grid.as_ref().cols(),
            row: &mut self.cursor_row,
            col: &mut self.cursor_col,
            top: &mut self.scroll_region_top,
            bottom: &mut self.scroll_region_bottom,
            origin_mode: &mut self.origin_mode,
            pending_wrap: &mut self.pending_wrap,
            tab_stops: &mut self.tab_stops,
            horizontal,
        }
    }

    pub(crate) fn horizontal_margin_mode(&self) -> bool {
        self.horizontal_margins.is_some()
    }

    #[inline]
    pub(crate) fn horizontal_margins(&self) -> Range<usize> {
        let (left, end) = self
            .horizontal_margins
            .unwrap_or((0, self.grid.as_ref().cols()));
        left..end
    }

    #[inline]
    pub(crate) fn has_partial_horizontal_margins(&self) -> bool {
        self.horizontal_margins
            .is_some_and(|(left, end)| left != 0 || end != self.grid.as_ref().cols())
    }

    #[inline]
    pub(crate) fn in_horizontal_margins(&self) -> bool {
        self.horizontal_margins
            .is_none_or(|(left, right)| left <= self.cursor_col && self.cursor_col < right)
    }

    pub(crate) fn set_horizontal_margin_mode(&mut self, enabled: bool) {
        if enabled {
            self.horizontal_margins
                .get_or_insert((0, self.grid.as_ref().cols()));
        } else if self.horizontal_margins.take().is_some() {
            self.pending_wrap = false;
        }
    }

    pub(crate) fn set_horizontal_margins(&mut self, left: usize, right: usize) -> bool {
        let columns = self.grid.as_ref().cols();
        let left = left.max(1);
        let right = if right == 0 {
            columns
        } else {
            right.min(columns)
        };
        if !self.horizontal_margin_mode() || left >= right {
            return false;
        }
        self.horizontal_margins = Some((left - 1, right));
        self.cursor_controls().set_position(1, 1);
        true
    }

    fn reset_horizontal_margins(&mut self) {
        if self.horizontal_margin_mode() {
            self.horizontal_margins = Some((0, self.grid.as_ref().cols()));
        }
    }

    #[inline]
    pub(crate) fn write_column_limit(&self) -> usize {
        match self.horizontal_margins {
            Some((_, right)) if self.cursor_col < right => right,
            _ => self.grid.as_ref().cols(),
        }
    }

    /// Hosted DECSC aliases address a separate retained slot in each buffer.
    /// Native xterm-compatible transitions and Hosted share the same bank pair.
    pub(crate) fn switch_hosted_cursor_save_slot(&mut self) {
        std::mem::swap(
            &mut self.saved_state,
            &mut self.inactive_hosted_cursor_save.state,
        );
        std::mem::swap(
            &mut self.saved_cursor_banks,
            &mut self.inactive_hosted_cursor_save.banks,
        );
        std::mem::swap(
            &mut self.saved_hosted_cir_column_offset,
            &mut self.inactive_hosted_cursor_save.cir_offset,
        );
    }

    pub(crate) fn primary_hosted_cursor_save(&self) -> Option<&SavedCursorState> {
        if self.use_alt_buffer {
            self.inactive_hosted_cursor_save.state.as_ref()
        } else {
            self.saved_state.as_ref()
        }
    }

    pub(crate) fn primary_hosted_cursor_save_mut(&mut self) -> Option<&mut SavedCursorState> {
        if self.use_alt_buffer {
            self.inactive_hosted_cursor_save.state.as_mut()
        } else {
            self.saved_state.as_mut()
        }
    }

    pub fn save_cursor(&mut self, autowrap: bool) {
        self.saved_hosted_cir_column_offset = (self.is_hosted && self.pending_wrap).then(|| {
            crate::cursor_report::hosted_cursor_column(self).saturating_sub(self.cursor_col)
        });
        self.charset_banks.invoked = self.invoked_charset_bank();
        self.saved_cursor_banks = self.charset_banks;
        self.saved_state = Some(self.alternate_screen_controls().cursor.snapshot(autowrap));
    }

    /// Restore the drawing state and report the saved autowrap value to the
    /// caller. The terminal profile decides whether DECRC restores that mode.
    pub fn restore_cursor(&mut self) -> Option<bool> {
        let saved = self.saved_state.clone();
        let (rows, cols) = (self.grid.as_ref().rows(), self.grid.as_ref().cols());
        self.alternate_screen_controls()
            .cursor
            .restore(saved.as_ref(), rows, cols);
        if self.horizontal_margin_mode() && self.origin_mode {
            // DECRC restores physical coordinates, bounded by the current
            // right/bottom margins. The saved last-column flag stays intact.
            self.cursor_col = self.cursor_col.min(self.horizontal_margins().end - 1);
            self.cursor_row = self.cursor_row.min(self.scroll_region_bottom);
        }
        self.hosted_cir_column = self
            .saved_hosted_cir_column_offset
            .filter(|_| self.pending_wrap)
            .map(|offset| {
                let limit = self.write_column_limit();
                // Without origin mode, DECRC can restore a physical column
                // outside the current horizontal margins.
                let physical_limit = if self.origin_mode {
                    self.horizontal_margins().end
                } else {
                    cols
                };
                let column = self
                    .cursor_col
                    .saturating_add(offset)
                    .min(physical_limit.saturating_sub(1));
                (self.cursor_row, self.cursor_col, limit, column)
            });
        if saved.is_some() {
            self.charset_banks = self.saved_cursor_banks;
        } else {
            // Reset supported bank designations/invocation, including pending
            // single shifts. Default GR remains the engine's Latin-1 fallback.
            self.reset_charset_banks();
        }
        saved.map(|state| state.autowrap)
    }

    pub(crate) fn charset_bank(&self, index: u8) -> Charset {
        match index {
            0 => self.g0_charset,
            1 => self.g1_charset,
            2 | 3 => self.charset_banks.upper[usize::from(index - 2)],
            _ => Charset::Ascii,
        }
    }
    pub(crate) fn invoked_charset_bank(&self) -> u8 {
        let current = self.charset_banks.invoked;
        if self.charset_bank(current) == self.active_charset {
            return current;
        }
        // Public legacy drawing state may be set directly by a native host.
        (0..4)
            .find(|&index| self.charset_bank(index) == self.active_charset)
            .unwrap_or(0)
    }
    pub(crate) fn invoked_g1(&self) -> bool {
        self.invoked_charset_bank() == 1
    }
    pub(crate) fn invoke_charset(&mut self, g1: bool) {
        self.invoke_charset_bank(u8::from(g1));
    }
    pub(crate) fn invoke_charset_bank(&mut self, index: u8) {
        if index < 4 {
            self.charset_banks.invoked = index;
            self.active_charset = self.charset_bank(index);
        }
    }
    pub(crate) fn invoked_gr_charset_bank(&self) -> u8 {
        self.charset_banks.invoked_gr
    }
    pub(crate) fn invoke_gr_charset_bank(&mut self, index: u8) {
        if index < 4 {
            self.charset_banks.invoked_gr = index;
        }
    }
    /// Numeric DECFRA uses the selected GL/GR table without consuming SS2/SS3.
    /// Ordinary Unicode text uses take_graphic_charset and never this mapping.
    pub(crate) fn translate_fill_character(&self, value: u8) -> char {
        if value < 128 {
            let bank = self
                .single_shift_bank()
                .unwrap_or(self.invoked_charset_bank());
            if self.national_replacement_mode && self.charset_is_british(bank) && value == b'#' {
                return '£';
            }
            let charset = self
                .single_shift_bank()
                .map_or(self.active_charset, |index| self.charset_bank(index));
            return charset.translate_hosted_gl(char::from(value));
        }
        let bank = self.invoked_gr_charset_bank();
        if self.national_replacement_mode && self.charset_is_british(bank) {
            return if matches!(value, 0xa0 | 0xff) {
                ' '
            } else {
                self.translate_bank(bank, char::from(value & 0x7f))
            };
        }
        if self.charset_bank(bank) == Charset::Ascii {
            return char::from(value);
        }
        if matches!(value, 0xa0 | 0xff) {
            return ' ';
        }
        let base = char::from(value & 0x7f);
        let mapped = Charset::DecSpecialGraphics.translate(base);
        if mapped == base {
            char::from(value)
        } else {
            mapped
        }
    }
    /// ISO Latin-1 is identity on this UTF-8 terminal, as in XTerm's ISO
    /// Latin-1 output path. Private designation bits preserve the 96-set wire
    /// identity without adding a variant to the public legacy Charset enum.
    pub(crate) fn designate_latin1(&mut self, index: u8) {
        if index < 4 {
            self.designate_charset_bank(index, Charset::Ascii);
            self.charset_banks.latin1 |= 1 << index;
        }
    }
    pub(crate) fn charset_is_latin1(&self, index: u8) -> bool {
        index < 4
            && self.charset_bank(index) == Charset::Ascii
            && self.charset_banks.latin1 & (1 << index) != 0
    }
    pub(crate) fn designate_charset_bank(&mut self, index: u8, charset: Charset) {
        if index >= 4 {
            return;
        }
        self.charset_banks.latin1 &= !(1 << index);
        self.charset_banks.british &= !(1 << index);
        let invoked = self.invoked_charset_bank();
        match index {
            0 => self.g0_charset = charset,
            1 => self.g1_charset = charset,
            _ => self.charset_banks.upper[usize::from(index - 2)] = charset,
        }
        if invoked == index {
            self.invoke_charset_bank(index);
        }
    }
    pub(crate) fn designate_british(&mut self, index: u8) {
        self.designate_charset_bank(index, Charset::Ascii);
        if index < 4 {
            self.charset_banks.british |= 1 << index;
        }
    }
    pub(crate) fn charset_is_british(&self, index: u8) -> bool {
        index < 4
            && self.charset_bank(index) == Charset::Ascii
            && self.charset_banks.british & (1 << index) != 0
    }
    pub(crate) fn ascii_graphics(&self) -> bool {
        self.active_charset == Charset::Ascii && !self.uses_british_charset()
    }
    fn uses_british_charset(&self) -> bool {
        self.national_replacement_mode && self.charset_is_british(self.invoked_charset_bank())
    }
    fn translate_bank(&self, bank: u8, ch: char) -> char {
        if self.national_replacement_mode && self.charset_is_british(bank) && ch == '#' {
            '£'
        } else {
            self.charset_bank(bank).translate(ch)
        }
    }
    pub(crate) fn translate_graphic(&mut self, ch: char) -> char {
        if !self.national_replacement_mode {
            return self.take_graphic_charset(ch).translate_hosted_gl(ch);
        }
        let bank = if (' '..='~').contains(&ch) {
            self.charset_banks
                .single_shift
                .unwrap_or(self.invoked_charset_bank())
        } else {
            self.invoked_charset_bank()
        };
        let charset = self.take_graphic_charset(ch);
        if self.national_replacement_mode && self.charset_is_british(bank) && ch == '#' {
            '£'
        } else {
            charset.translate_hosted_gl(ch)
        }
    }
    pub(crate) fn single_shift(&mut self, index: u8) {
        if matches!(index, 2 | 3) {
            self.charset_banks.single_shift = Some(index);
        }
    }
    pub(crate) fn single_shift_bank(&self) -> Option<u8> {
        self.charset_banks.single_shift
    }
    pub(crate) fn single_shift_pending(&self) -> bool {
        self.charset_banks.single_shift.is_some()
    }
    pub(crate) fn take_graphic_charset(&mut self, ch: char) -> Charset {
        if (' '..='~').contains(&ch) {
            if let Some(index) = self.charset_banks.single_shift.take() {
                return self.charset_bank(index);
            }
        }
        self.active_charset
    }
    pub(crate) fn reset_charset_banks(&mut self) {
        self.g0_charset = Charset::Ascii;
        self.g1_charset = Charset::Ascii;
        self.active_charset = Charset::Ascii;
        self.charset_banks = CharsetBanks::default();
    }

    pub(crate) fn designate_charset(&mut self, g1: bool, charset: Charset) {
        self.charset_banks.latin1 &= !(1 << u8::from(g1));
        self.charset_banks.british &= !(1 << u8::from(g1));
        if g1 {
            let active = self.invoked_g1();
            self.g1_charset = charset;
            if active {
                self.invoke_charset(true);
            }
        } else {
            self.g0_charset = charset;
            self.invoke_charset(false);
        }
    }
}

impl ScreenState {
    pub(crate) fn is_hosted(&self) -> bool {
        self.is_hosted
    }

    /// Only the Hosted owner opts into the internal compact archive encoding.
    pub(crate) fn enable_compact_archives(&mut self) {
        self.compact_archives = true;
    }

    pub(crate) fn enable_revivable_archives(&mut self, enabled: bool) {
        self.revivable_archives = self.is_hosted && enabled;
    }

    pub(crate) fn capture_archive_row(&mut self, row: usize, allow_margin: bool) -> ScrollbackLine {
        if self.revivable_archives && !self.use_alt_buffer {
            self.grid.archive_revivable_row(
                row,
                allow_margin,
                &mut self.archive_scratch,
                &mut self.wide_archive_cache,
            )
        } else if self.compact_archives {
            self.grid.archive_row_compact_cached(
                row,
                allow_margin,
                &mut self.archive_scratch,
                &mut self.wide_archive_cache,
            )
        } else {
            self.grid
                .archive_row(row, allow_margin, &mut self.archive_scratch)
        }
    }

    pub(crate) fn capture_hidden_primary_row(&mut self, row: usize) -> ScrollbackLine {
        debug_assert!(self.is_hosted && self.use_alt_buffer);
        if self.revivable_archives {
            self.alt_grid.archive_revivable_row(
                row,
                true,
                &mut self.archive_scratch,
                &mut self.wide_archive_cache,
            )
        } else if self.compact_archives {
            self.alt_grid.archive_row_compact_cached(
                row,
                true,
                &mut self.archive_scratch,
                &mut self.wide_archive_cache,
            )
        } else {
            self.alt_grid
                .archive_row(row, true, &mut self.archive_scratch)
        }
    }

    /// Archive a Frost legacy row with its identity and blink bit.
    pub fn archive_frost_legacy_row(&mut self, row: usize) -> ScrollbackLine {
        self.grid
            .archive_frost_legacy_row_with(row, Some(&mut self.archive_scratch))
    }

    /// Opt-in text-only Frost archive; ordinary FrostLegacy remains lossy.
    pub fn archive_frost_rich_text_row(&mut self, row: usize) -> ScrollbackLine {
        self.grid
            .archive_frost_rich_text_row_with(row, Some(&mut self.archive_scratch))
    }

    /// NEL's first stage. The host must notify cursor reposition immediately
    /// after this call, BEFORE running LineFeed. Pending wrap is deliberately
    /// retained until that second stage; no action can span protocol events.
    pub fn begin_next_line(&mut self) {
        self.cursor_col = 0;
        if self.is_hosted && self.pending_wrap {
            // NEL homes before its index stage. Keep that explicit physical
            // column while the second stage still owns clearing the latch.
            self.hosted_cir_column = Some((self.cursor_row, 0, self.write_column_limit(), 0));
        }
    }

    #[inline]
    pub(crate) fn carriage_return(&mut self) {
        self.cursor_col = match self.horizontal_margins {
            Some((left, _)) if self.origin_mode || self.physical_cursor_column() >= left => left,
            _ => 0,
        };
        self.pending_wrap = false;
    }

    /// Apply the actual physical motion and (when needed) one region shift.
    /// `capture_outgoing` is host-selected archive eligibility, not a policy
    /// decision. The allocator contract is the same as `scroll_region_one`:
    /// exactly one call for a valid replacement and none for a no-op.
    ///
    /// Consume returned region effects synchronously in host order: identity,
    /// graphics, dirty, captured history. Only THEN compute LF's next boundary
    /// using the updated history counter, or rebase an initial autowrap. The
    /// host snapshots its history counter before calling for LF's departure.
    pub fn vertical_motion(
        &mut self,
        motion: VerticalMotion,
        capture_outgoing: bool,
        allocate_id: impl FnMut() -> RawRowId,
    ) -> VerticalMutation {
        self.vertical_motion_impl(motion, capture_outgoing, allocate_id, false)
    }

    /// Move the cursor for an LF that cannot shift the scroll region.
    #[inline]
    pub(crate) fn try_hosted_line_feed_without_scroll(&mut self) -> bool {
        debug_assert!(self.is_hosted);
        if self.pending_wrap || self.cursor_row == self.scroll_region_bottom {
            return false;
        }
        self.cursor_row = (self.cursor_row + 1).min(self.grid.rows() - 1);
        true
    }

    /// Apply Hosted motion and return the one archived row, if captured.
    pub(crate) fn hosted_vertical_motion(
        &mut self,
        motion: VerticalMotion,
        capture_outgoing: bool,
        allocate_id: impl FnMut() -> RawRowId,
    ) -> Option<ScrollbackLine> {
        let direction = self.prepare_vertical_region(motion, false)?;
        let top = self.scroll_region_top;
        let bottom = self.scroll_region_bottom;
        if top > bottom || bottom >= self.grid.rows() {
            return None;
        }
        if self.has_partial_horizontal_margins() {
            self.shift_partial_region(direction, top..bottom + 1, 1);
            return None;
        }
        let region = top..=bottom;
        let wrap_policy = RegionWrapPolicy::MoveWithRows;
        let captured = (capture_outgoing && direction == RegionDirection::Up).then(|| {
            let preserve_margin = self
                .grid
                .preserves_shift_margin(direction, &region, wrap_policy);
            if self.compact_archives && !self.revivable_archives {
                if let Some(plain) = self.grid.plain_archive(top) {
                    return plain.into_line();
                }
            }
            self.capture_archive_row(top, preserve_margin)
        });
        let blank = self.create_blank_cell();
        self.grid
            .shift_rows(direction, region, 1, blank, wrap_policy, allocate_id)?;
        captured
    }

    /// Perform an early wrap and attach archive-only proof when it leaves a
    /// virgin margin in a full-height region. Opt-in callers must pass the
    /// width of the admitted printable after resolving deferred wrap and
    /// checking DECAWM via `prepare_character_width`. Consume returned region
    /// effects in order, then write that printable to the next row before
    /// handling another input event. Host history admission is unchanged.
    pub fn vertical_early_wide_wrap(
        &mut self,
        width: usize,
        capture_outgoing: bool,
        allocate_id: impl FnMut() -> RawRowId,
    ) -> VerticalMutation {
        let margin_candidate = width == 2 && !self.pending_wrap;
        self.vertical_motion_impl(
            VerticalMotion::Wrap,
            capture_outgoing,
            allocate_id,
            margin_candidate,
        )
    }

    /// Destination of a wrap and whether its row will be replaced by a blank.
    /// Used to admit a late graphic before committing its one real wrap.
    pub(crate) fn wrap_target(&self) -> (usize, bool) {
        if self.cursor_row == self.scroll_region_bottom {
            (self.cursor_row, self.wrap_scrolls_region())
        } else {
            ((self.cursor_row + 1).min(self.grid.rows() - 1), false)
        }
    }

    fn wrap_scrolls_region(&self) -> bool {
        self.cursor_row == self.scroll_region_bottom
            && self.scroll_region_top <= self.scroll_region_bottom
            && self.scroll_region_bottom < self.grid.rows()
            && self.in_horizontal_margins()
    }

    /// Apply Frost's physical cursor move and identify the region shift, if
    /// needed. Frost preserves the row's legacy wrap metadata. The caller
    /// decides whether to archive the outgoing row before shifting the region.
    pub fn frost_legacy_vertical_cursor_motion(
        &mut self,
        motion: VerticalMotion,
    ) -> Option<RegionDirection> {
        if motion == VerticalMotion::Wrap {
            self.record_wrap_margin(false);
            self.grid.row_wrapped[self.cursor_row] = true;
            self.cursor_col = 0;
        } else {
            self.pending_wrap = false;
        }
        self.advance_vertical_cursor(motion)
    }

    fn advance_vertical_cursor(&mut self, motion: VerticalMotion) -> Option<RegionDirection> {
        if motion == VerticalMotion::ReverseIndex {
            if self.cursor_row == self.scroll_region_top {
                return self
                    .in_horizontal_margins()
                    .then_some(RegionDirection::Down);
            }
            self.cursor_row = self.cursor_row.saturating_sub(1);
        } else if self.cursor_row == self.scroll_region_bottom {
            return self.in_horizontal_margins().then_some(RegionDirection::Up);
        } else if self.cursor_row + 1 < self.grid.rows() {
            self.cursor_row += 1;
        }
        None
    }

    /// Hosted DECRST69 changes the wrap bounds without consuming the latch.
    /// Keep its physical position bound to the new limits and retain the wide
    /// paint head; internal resets continue using the original mode setter.
    pub(crate) fn set_hosted_horizontal_margin_mode(&mut self, enabled: bool) {
        let physical = (!enabled && self.horizontal_margin_mode() && self.pending_wrap)
            .then(|| crate::cursor_report::hosted_cursor_column(self));
        self.set_horizontal_margin_mode(enabled);
        if let Some(physical) = physical {
            self.pending_wrap = true;
            self.hosted_cir_column = Some((
                self.cursor_row,
                self.cursor_col,
                self.write_column_limit(),
                physical,
            ));
        }
    }

    /// Resolve the Hosted wide paint head or explicit latched column before
    /// a motion or edit hands the cursor back to physical-cell positioning.
    pub(crate) fn materialize_hosted_cursor_column(&mut self) {
        if self.is_hosted && self.pending_wrap {
            self.cursor_col = crate::cursor_report::hosted_cursor_column(self);
            self.hosted_cir_column = None;
        }
    }

    pub(crate) fn physical_cursor_column(&self) -> usize {
        if self.is_hosted {
            crate::cursor_report::hosted_cursor_column(self)
        } else {
            self.cursor_col
        }
    }

    /// A cell edit can remove a wide paint head while leaving the terminal's
    /// physical cursor and deferred-wrap latch in place.
    pub(crate) fn pin_hosted_latched_cursor_column(&mut self, column: usize) {
        debug_assert!(self.is_hosted && self.pending_wrap);
        self.cursor_col = column;
        let limit = self.write_column_limit();
        self.hosted_cir_column =
            (column != limit.saturating_sub(1)).then_some((self.cursor_row, column, limit, column));
    }

    fn record_wrap_margin(&mut self, early_wide: bool) {
        let row = self.cursor_row;
        let next_row_exists = row + 1 < self.grid.rows();
        let full_region = self.scroll_region_top == 0
            && self.scroll_region_bottom == self.grid.rows().saturating_sub(1);
        let candidate = (early_wide || self.grid.native_wrap_margin_pending(row))
            && !self.has_partial_horizontal_margins()
            && full_region
            && (next_row_exists || self.wrap_scrolls_region());
        self.grid
            .record_wrap_margin(row, self.cursor_col, candidate);
    }

    fn vertical_motion_impl(
        &mut self,
        motion: VerticalMotion,
        capture_outgoing: bool,
        allocate_id: impl FnMut() -> RawRowId,
        margin_candidate: bool,
    ) -> VerticalMutation {
        let departure = (motion != VerticalMotion::ReverseIndex).then(|| VerticalDeparture {
            row_id: self.grid.row_id(self.cursor_row),
            row: self.cursor_row,
            width: self.grid.row_len(),
        });
        let region = self.vertical_region(motion, capture_outgoing, allocate_id, margin_candidate);
        VerticalMutation { departure, region }
    }

    fn vertical_region(
        &mut self,
        motion: VerticalMotion,
        capture_outgoing: bool,
        allocate_id: impl FnMut() -> RawRowId,
        margin_candidate: bool,
    ) -> Option<RegionMutation> {
        let direction = self.prepare_vertical_region(motion, margin_candidate)?;
        self.scroll_region_one(
            direction,
            self.scroll_region_top,
            self.scroll_region_bottom,
            capture_outgoing && direction == RegionDirection::Up,
            allocate_id,
        )
    }

    fn prepare_vertical_region(
        &mut self,
        motion: VerticalMotion,
        margin_candidate: bool,
    ) -> Option<RegionDirection> {
        if motion != VerticalMotion::Wrap {
            self.materialize_hosted_cursor_column();
            self.pending_wrap = false;
        }
        if motion == VerticalMotion::Wrap {
            self.record_wrap_margin(margin_candidate);
            let joins_logical_line = !self.has_partial_horizontal_margins();
            if self.is_hosted {
                self.grid
                    .record_hosted_wrap(self.cursor_row, joins_logical_line);
            } else {
                self.grid.row_wrapped[self.cursor_row] = joins_logical_line;
            }
        }
        let direction = self.advance_vertical_cursor(motion);
        if motion == VerticalMotion::Wrap {
            self.cursor_col = self.horizontal_margins().start;
        }
        direction
    }

    /// ED2: fill every physical active cell with a BCE blank, including protected
    /// cells and wide pairs. This is not printable output or a row replacement:
    /// identities, row wraps, margins, cursor, drawing state and the inactive
    /// grid are retained. Host provenance must be invalidated before this call;
    /// dirty bookkeeping, history policy and graphics remain with the host.
    pub fn erase_screen(&mut self) {
        self.materialize_hosted_cursor_column();
        self.pending_wrap = false;
        let blank = self.create_blank_cell();
        self.grid.fill_cells(blank);
    }

    pub(crate) fn erase_hosted_display(&mut self) {
        self.erase_screen();
        if let Some(saved) = self.saved_state.as_ref().filter(|saved| saved.pending_wrap) {
            let rows = self.grid.rows();
            let row = if self.horizontal_margin_mode() && saved.origin_mode {
                saved.row.min(self.scroll_region_bottom)
            } else {
                saved.row
            };
            self.grid.seed_erased_copy_anchor(row.min(rows - 1));
        }
    }

    /// FrostLegacyV1 ED0/ED1 erase physical cells using the current BCE pen.
    /// Row identities, wrap metadata, pending wrap and cursor state survive.
    /// The host handles ED2 history, ED3 retention, provenance and damage.
    pub fn erase_frost_legacy_display(&mut self, mode: u16) -> Option<RangeInclusive<usize>> {
        let cols = self.grid.row_len();
        let blank = self.create_blank_cell();
        match mode {
            0 => {
                self.grid
                    .erase_cells(self.cursor_row, self.cursor_col..cols, blank);
                for row in self.cursor_row + 1..self.grid.rows() {
                    self.grid.erase_cells(row, 0..cols, blank);
                }
                Some(self.cursor_row..=self.grid.rows().saturating_sub(1))
            }
            1 => {
                for row in 0..self.cursor_row {
                    self.grid.erase_cells(row, 0..cols, blank);
                }
                self.grid
                    .erase_cells(self.cursor_row, 0..self.cursor_col + 1, blank);
                Some(0..=self.cursor_row)
            }
            _ => None,
        }
    }

    /// FrostLegacyV1 DECALN keeps its existing scrolling margins.
    pub fn frost_legacy_alignment_test(&mut self) {
        self.grid.fill_cells(TerminalCell {
            character: 'E',
            ..TerminalCell::default()
        });
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.pending_wrap = false;
    }

    /// DECALN: fill the physical active grid with default-style E cells, reset
    /// margins and home the cursor. Unlike ED2 this deliberately does not use
    /// the current background. Origin mode and all other drawing/saved state,
    /// row metadata and the inactive grid are retained. The host invalidates
    /// provenance first and owns reposition notification and dirty bookkeeping.
    pub fn screen_alignment_test(&mut self) {
        self.grid.fill_cells(TerminalCell {
            character: 'E',
            ..TerminalCell::default()
        });
        self.scroll_region_top = 0;
        self.scroll_region_bottom = self.grid.rows().saturating_sub(1);
        self.reset_horizontal_margins();
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.pending_wrap = false;
    }

    /// Swap the actual grids and enter the alternate screen. DECSET 47 uses
    /// (false, false), 1047 uses (false, true), and 1049 uses (true, true).
    /// Repeated entry is a complete no-op, including saved slots and clears.
    ///
    /// DECSC is a single shared slot and is never overwritten here. The old
    /// alternate cursor is recorded but deliberately not loaded on entry.
    /// Clearing homes the live cursor without cancelling pending wrap, moving
    /// row IDs or resetting wrap flags. Host selection, history, graphics,
    /// keyboard stacks, watches, cache/revision and provenance hooks stay out.
    pub fn enter_alternate_screen(
        &mut self,
        save_cursor: bool,
        clear: bool,
        protocol: &ProtocolState,
    ) -> Option<AlternateEntry> {
        if !self
            .alternate_screen_controls()
            .enter(save_cursor, protocol.modes().contains(&7))
        {
            return None;
        }
        // Delay seeding until the first successful swap. Resizes of the
        // hidden, unused grid can then keep their ordinary blank-row path.
        if std::mem::take(&mut self.virgin_inactive_alternate) {
            self.grid.seed_fresh_alternate_copy_rows();
        }
        self.saved_primary_cursor_shape = Some(self.cursor_shape);
        self.current_hyperlink = HyperlinkId::NONE;
        let cleared_rows = clear.then(|| {
            let blank = self.create_blank_cell();
            self.grid.fill_cells(blank);
            self.cursor_row = 0;
            self.cursor_col = 0;
            0..self.grid.rows()
        });
        Some(AlternateEntry { cleared_rows })
    }

    /// Enter the native xterm buffer without clearing its contents. Native
    /// mode 47 keeps the legacy margin reset; 1047/1049 keep the global region.
    pub(crate) fn enter_xterm_alternate_screen(
        &mut self,
        mode: u16,
        protocol: &ProtocolState,
    ) -> Option<AlternateEntry> {
        if mode == 47 {
            return self.enter_alternate_screen(false, false, protocol);
        }
        self.enter_alternate_screen_preserving_margins(mode == 1049, protocol)
    }

    pub(crate) fn enter_alternate_screen_preserving_margins(
        &mut self,
        save_cursor: bool,
        protocol: &ProtocolState,
    ) -> Option<AlternateEntry> {
        let margins = (self.scroll_region_top, self.scroll_region_bottom);
        let entry = self.enter_alternate_screen(save_cursor, false, protocol)?;
        (self.scroll_region_top, self.scroll_region_bottom) = margins;
        Some(entry)
    }

    pub(crate) fn clear_hosted_alternate_screen(&mut self) {
        if self.use_alt_buffer {
            self.erase_screen();
            self.grid.reset_hosted_wraps();
            self.grid.seed_fresh_alternate_copy_rows();
        }
    }

    pub(crate) fn leave_xterm_alternate_screen(&mut self, mode: u16) -> Option<AlternateExit> {
        if mode == 47 {
            return self.leave_alternate_screen(false);
        }
        let restore_cursor = mode == 1049;
        let margins = (self.scroll_region_top, self.scroll_region_bottom);
        let exit = self.leave_alternate_screen(restore_cursor)?;
        (self.scroll_region_top, self.scroll_region_bottom) = margins;
        if restore_cursor && self.origin_mode {
            self.cursor_row = self.cursor_row.min(self.scroll_region_bottom);
        }
        Some(exit)
    }

    /// A Hosted buffer swap keeps the live cursor and pen. The owner switches
    /// the active saved cursor slot independently.
    pub(crate) fn leave_hosted_alternate_preserving_cursor(&mut self) -> bool {
        if !self.alternate_screen_controls().swap_to_primary() {
            return false;
        }
        self.saved_primary_screen_state = None;
        self.saved_primary_cursor_shape = None;
        self.current_hyperlink = HyperlinkId::NONE;
        true
    }

    /// Swap the actual grids back to primary. DECRST 1049 restores separately
    /// saved cursor coordinates; 47/1047 do not. Any saved primary drawing state
    /// is restored independently of that flag, including saved autowrap via an
    /// effect. Without a snapshot only colors and style flags reset: charsets,
    /// origin and the current autowrap mode are retained. Shape is always restored
    /// if saved. Exit cancels pending wrap, even when the saved snapshot had it.
    /// Repeated exit is a complete no-op. No row identity is allocated or lost.
    pub fn leave_alternate_screen(&mut self, restore_cursor: bool) -> Option<AlternateExit> {
        let effect = self
            .alternate_screen_controls()
            .leave(AlternateRestorePolicy::Standard {
                restore_position: restore_cursor,
            })?;
        if restore_cursor && self.horizontal_margin_mode() && self.origin_mode {
            self.cursor_col = self.cursor_col.min(self.horizontal_margins().end - 1);
            self.cursor_row = self.cursor_row.min(self.scroll_region_bottom);
        }
        if let Some(shape) = self.saved_primary_cursor_shape.take() {
            self.cursor_shape = shape;
        }
        self.current_hyperlink = HyperlinkId::NONE;
        Some(effect)
    }

    /// Resize both actual grids without reflow. The host chooses how many top
    /// rows to transfer; this method does not decide primary/alternate/history
    /// policy. The count must fit the height reduction and must not transfer
    /// the live cursor row itself. Zero dimensions, unchanged geometry and invalid
    /// transfer counts are no-ops, returning None without allocating identities.
    ///
    /// Admission limits belong to the host, as for `new`. All final UNTRACKED
    /// rows receive IDs in active-then-hidden order. Compaction creates no
    /// temporary identities. The infallible allocator must return a fresh ID or
    /// UNTRACKED after exhaustion and must not publish host effects.
    ///
    /// Active growth/edge repair uses the current BCE background; hidden growth
    /// and repair use default blanks. DECSC coordinates are clipped but its
    /// saved wrap flag and pen are retained. The separate saved-primary state
    /// is deliberately untouched, matching existing alternate-screen semantics.
    /// Hosted height-only changes and physical alternate resizes retain the
    /// latch when its source row survives transfer or cropping.
    pub fn resize_geometry(
        &mut self,
        rows: usize,
        cols: usize,
        transfer_top: usize,
        allocate_id: impl FnMut() -> RawRowId,
    ) -> Option<ResizeMutation> {
        self.resize_geometry_with_transfer(
            rows,
            cols,
            transfer_top,
            true,
            Some(transfer_top),
            allocate_id,
        )
    }

    /// Physical Hosted height shrink uses the live cursor to decide how
    /// many rows to remove from the top of the edit buffers.
    pub(crate) fn hosted_physical_rows_displaced_by_shrink(&self, rows: usize) -> usize {
        if self.is_hosted && rows != 0 && rows < self.grid.rows() {
            self.cursor_row.saturating_sub(rows - 1)
        } else {
            0
        }
    }

    /// Transfer the active primary's displaced rows while its saved cursor
    /// keeps its original numeric coordinates until DECRC restores it.
    pub(crate) fn resize_hosted_primary_physically(
        &mut self,
        rows: usize,
        cols: usize,
        transfer_top: usize,
        archive_top: bool,
        allocate_id: impl FnMut() -> RawRowId,
    ) -> Option<ResizeMutation> {
        debug_assert!(self.is_hosted && !self.use_alt_buffer);
        self.resize_geometry_with_transfer(rows, cols, transfer_top, archive_top, None, allocate_id)
    }

    /// Move live rows down after physical growth and keep the cursor on its row.
    pub(crate) fn make_room_for_backfilled_history(&mut self, count: usize) {
        debug_assert!(self.is_hosted && !self.use_alt_buffer);
        self.grid.make_room_for_backfilled_history(count);
        self.cursor_row += count;
        if let Some((row, _, _, _)) = &mut self.hosted_cir_column {
            *row += count;
        }
    }

    /// Follow document rows transferred from the hidden primary into history.
    /// Physical Hosted cursor slots use their numeric coordinates on resize.
    pub(crate) fn move_hidden_primary_cursor_with_rows(&mut self, count: usize) {
        debug_assert!(self.is_hosted && self.use_alt_buffer);
        self.alt_cursor_row = self.alt_cursor_row.saturating_sub(count);
        self.saved_cursor_row = self.saved_cursor_row.saturating_sub(count);
        for saved in [
            &mut self.saved_primary_screen_state,
            &mut self.inactive_hosted_cursor_save.state,
        ]
        .into_iter()
        .flatten()
        {
            saved.row = saved.row.saturating_sub(count);
        }
    }

    /// Retire alternate rows above a clipped cursor without admitting them to
    /// history. Saved cursor coordinates keep the existing physical clipping.
    pub(crate) fn resize_alternate_discarding_top(
        &mut self,
        rows: usize,
        cols: usize,
        discard_top: usize,
        allocate_id: impl FnMut() -> RawRowId,
    ) -> Option<ResizeMutation> {
        debug_assert!(self.is_hosted && self.use_alt_buffer);
        self.resize_geometry_with_transfer(rows, cols, discard_top, false, Some(0), allocate_id)
    }

    fn resize_geometry_with_transfer(
        &mut self,
        rows: usize,
        cols: usize,
        transfer_top: usize,
        archive_top: bool,
        // Physical primary resizes retain saved coordinates until restore.
        saved_offset: Option<usize>,
        mut allocate_id: impl FnMut() -> RawRowId,
    ) -> Option<ResizeMutation> {
        let old_rows = self.grid.rows();
        let old_cols = self.grid.cols();
        if rows == 0
            || cols == 0
            || (rows == old_rows && cols == old_cols)
            || transfer_top > old_rows.saturating_sub(rows).min(self.cursor_row)
        {
            return None;
        }
        // Physical Hosted geometry keeps a pending wrap on its surviving row.
        // Document-oriented primary width changes use their own policy.
        let physical_width = self.use_alt_buffer || saved_offset.is_none();
        let retained_latch_column = (self.is_hosted
            && (cols == old_cols || physical_width)
            && self.pending_wrap
            && self.cursor_row - transfer_top < rows)
            .then(|| self.physical_cursor_column().min(cols - 1));
        let retained_lr_copy_row = (self.is_hosted
            && physical_width
            && cols > old_cols
            && self.horizontal_margins().end < old_cols
            && retained_latch_column == Some(self.horizontal_margins().end - 1))
        .then_some(self.cursor_row - transfer_top);
        let had_full_screen_region =
            self.scroll_region_top == 0 && self.scroll_region_bottom >= old_rows.saturating_sub(1);
        let blank = self.create_blank_cell();
        let hidden_blank = TerminalCell::default();
        let preserve_margin =
            self.scroll_region_top == 0 && self.scroll_region_bottom == old_rows - 1;
        let transferred = if archive_top {
            (0..transfer_top)
                .map(|row| self.capture_archive_row(row, preserve_margin))
                .collect()
        } else {
            SmallVec::new()
        };
        self.grid.scroll_up_by(transfer_top, blank);
        self.cursor_row -= transfer_top;
        self.grid.resize(rows, cols, blank);
        if self.is_hosted && cols > old_cols {
            if self.use_alt_buffer {
                self.grid
                    .certify_width_growth_padding(old_cols, 0..old_rows - transfer_top);
            } else if retained_latch_column.is_some() {
                // The pending row still wraps from the old physical edge.
                self.grid
                    .certify_width_growth_padding(old_cols, self.cursor_row..self.cursor_row + 1);
            }
        }
        if let Some(row) = retained_lr_copy_row {
            self.grid.publish_retained_lr_copy_row(row);
        }
        self.alt_grid.resize(rows, cols, hidden_blank);
        for id in self
            .grid
            .row_ids_mut()
            .iter_mut()
            .chain(self.alt_grid.row_ids_mut())
        {
            if !id.is_tracked() {
                *id = allocate_id();
            }
        }
        // The legacy path repairs every real resize, including height-only
        // changes, not only column shrink. Keep that behavior for both grids.
        for row in 0..rows {
            self.grid.clear_dangling_wide_at_row_end(row, blank);
            self.alt_grid
                .clear_dangling_wide_at_row_end(row, hidden_blank);
        }
        if let Some(saved_offset) = saved_offset {
            if let Some(saved) = self.saved_state.as_mut() {
                saved.row = saved.row.saturating_sub(saved_offset).min(rows - 1);
                saved.col = saved.col.min(cols - 1);
            }
            if let Some(saved) = self.inactive_hosted_cursor_save.state.as_mut() {
                saved.row = saved.row.min(rows - 1);
                saved.col = saved.col.min(cols - 1);
            }
        }
        self.finish_physical_resize(rows, cols, had_full_screen_region, TabStopOrigin::Set);
        if let Some(column) = retained_latch_column {
            self.pending_wrap = true;
            if cols != old_cols {
                self.grid.mark_resized_wrap_boundary(self.cursor_row);
            }
            self.hosted_cir_column = Some((
                self.cursor_row,
                self.cursor_col,
                self.write_column_limit(),
                column,
            ));
        }
        Some(ResizeMutation {
            old_rows,
            old_cols,
            rows,
            cols,
            transferred,
            dirty_rows: 0..rows,
        })
    }

    /// Resize both actual FrostLegacyV1 grids and transfer any displaced
    /// primary rows. A resize to the current dimensions still repairs wide
    /// pairs, clears pending wrap, and advances the physical grid revision.
    ///
    /// # Panics
    /// Both dimensions must be nonzero. The host applies its admission limits
    /// before calling and settles history and view effects before the next feed.
    pub fn resize_frost_legacy(&mut self, rows: usize, cols: usize) -> ResizeMutation {
        self.resize_frost_legacy_geometry::<false>(rows, cols, false)
            .geometry
    }

    /// Keep the active alternate cursor's row on height shrink and preserve
    /// a pending full-width wrap across physical alternate resize.
    /// The host settles the returned alternate row discard together with its
    /// other resize effects.
    ///
    /// # Panics
    /// Both dimensions must be nonzero.
    pub fn resize_frost_legacy_with_alternate_cursor_gravity(
        &mut self,
        rows: usize,
        cols: usize,
    ) -> FrostLegacyResizeMutation {
        self.resize_frost_legacy_geometry::<false>(rows, cols, true)
    }

    /// Frost alternate cursor gravity with text-only cluster retention.
    /// Row identity, blink and alternate movement follow the scalar path.
    /// A decorated space counts as content when trimming blank rows.
    /// Displaced primary rows keep their original text and width.
    ///
    /// # Panics
    /// Both dimensions must be nonzero.
    pub fn resize_frost_rich_text_with_alternate_cursor_gravity(
        &mut self,
        rows: usize,
        cols: usize,
    ) -> FrostLegacyResizeMutation {
        self.resize_frost_legacy_geometry::<true>(rows, cols, true)
    }

    fn resize_frost_legacy_geometry<const RICH_TEXT: bool>(
        &mut self,
        rows: usize,
        cols: usize,
        keep_alternate_cursor: bool,
    ) -> FrostLegacyResizeMutation {
        assert!(rows > 0 && cols > 0);
        let old_rows = self.grid.rows();
        let old_cols = self.grid.cols();
        let had_full_screen_region =
            self.scroll_region_top == 0 && self.scroll_region_bottom >= old_rows - 1;
        let alternate_resize =
            keep_alternate_cursor && self.use_alt_buffer && (rows != old_rows || cols != old_cols);
        // A resized page still has a physical full-width edge, but resetting DEC
        // margins must not move a deferred wrap from a former partial write range.
        let retain_alternate_wrap = alternate_resize
            && self.pending_wrap
            && self.write_columns_for(self.cursor_col) == (0..old_cols);
        let blank = self.create_blank_cell();
        let mut transferred = SmallVec::new();
        let mut discarded_alternate_top = 0;
        if self.use_alt_buffer {
            if alternate_resize && rows < old_rows {
                discarded_alternate_top = self.cursor_row.saturating_sub(rows - 1);
                self.grid.scroll_up_by(discarded_alternate_top, blank);
                self.cursor_row -= discarded_alternate_top;
            }
        } else if rows < old_rows {
            let transfer_top =
                rows_to_archive_on_height_shrink(old_rows, rows, self.cursor_row, |row| {
                    // A cluster may be anchored to a space below the cursor.
                    if RICH_TEXT
                        && self
                            .grid
                            .row_annotations(row)
                            .is_some_and(|map| map.has_text())
                    {
                        return false;
                    }
                    self.grid[row]
                        .iter()
                        .all(TerminalCell::is_reflow_trimmable_blank)
                });
            if transfer_top > 0 {
                transferred.extend((0..transfer_top).map(|row| {
                    if RICH_TEXT {
                        self.archive_frost_rich_text_row(row)
                    } else {
                        self.archive_frost_legacy_row(row)
                    }
                }));
                self.grid.scroll_up_by(transfer_top, blank);
                self.cursor_row -= transfer_top;
                self.saved_cursor_row = self.saved_cursor_row.saturating_sub(transfer_top);
                if let Some(saved) = self.saved_state.as_mut() {
                    saved.row = saved.row.saturating_sub(transfer_top);
                }
            }
        }

        let mut hidden_blank = blank;
        if self.use_alt_buffer {
            hidden_blank.background = self
                .saved_primary_screen_state
                .as_ref()
                .map_or(Color::Default, |state| state.bg);
        }
        self.grid.resize_frost::<RICH_TEXT>(rows, cols, blank);
        self.alt_grid
            .resize_frost::<RICH_TEXT>(rows, cols, hidden_blank);
        self.finish_physical_resize(rows, cols, had_full_screen_region, TabStopOrigin::Clear);
        self.pending_wrap = retain_alternate_wrap;
        if retain_alternate_wrap && cols != old_cols {
            self.grid.mark_resized_wrap_boundary(self.cursor_row);
        }
        FrostLegacyResizeMutation {
            geometry: ResizeMutation {
                old_rows,
                old_cols,
                rows,
                cols,
                transferred,
                dirty_rows: 0..rows,
            },
            discarded_alternate_top,
        }
    }

    fn finish_physical_resize(
        &mut self,
        rows: usize,
        cols: usize,
        had_full_screen_region: bool,
        tab_stop_origin: TabStopOrigin,
    ) {
        self.pending_wrap = false;
        if self.horizontal_margin_mode() {
            self.reset_horizontal_margins();
            self.origin_mode = false;
        }
        // A physical Hosted resize resets active DEC origin and margins;
        // saved cursor/mode slots and native resize policy remain separate.
        if self.is_hosted {
            self.origin_mode = false;
        }
        self.cursor_row = self.cursor_row.min(rows - 1);
        self.cursor_col = self.cursor_col.min(cols - 1);
        self.saved_cursor_row = self.saved_cursor_row.min(rows - 1);
        self.saved_cursor_col = self.saved_cursor_col.min(cols - 1);
        self.alt_cursor_row = self.alt_cursor_row.min(rows - 1);
        self.alt_cursor_col = self.alt_cursor_col.min(cols - 1);
        if !self.is_hosted {
            resize_tab_stops(&mut self.tab_stops, cols, tab_stop_origin);
        }
        if self.is_hosted || had_full_screen_region {
            self.scroll_region_top = 0;
            self.scroll_region_bottom = rows - 1;
        } else {
            self.scroll_region_top = self.scroll_region_top.min(rows - 1);
            self.scroll_region_bottom = self.scroll_region_bottom.min(rows - 1);
            if self.scroll_region_top > self.scroll_region_bottom {
                self.scroll_region_top = 0;
                self.scroll_region_bottom = rows - 1;
            }
        }
    }

    /// Move one physical row through an inclusive region. Repeated SU/SD calls
    /// deliberately stay separate transactions so the host can apply history,
    /// graphics and revision effects after each row. Both cells and wrap flags
    /// move; the newly blank row has no wrap flag.
    ///
    /// `capture_outgoing` requests compression before the source is removed. It
    /// is not archive permission: primary/alternate/sync/CLI policy stays with
    /// the host. No full row allocation is required when content is discarded.
    /// The infallible allocator must return a fresh tracked ID or UNTRACKED.
    /// It is called exactly once after validating the
    /// region; it may return UNTRACKED after exhaustion and must not publish
    /// host effects. Invalid regions are no-ops and consume no identity.
    pub fn scroll_region_one(
        &mut self,
        direction: RegionDirection,
        top: usize,
        bottom: usize,
        capture_outgoing: bool,
        allocate_id: impl FnMut() -> RawRowId,
    ) -> Option<RegionMutation> {
        self.scroll_rows(direction, top..=bottom, 1, capture_outgoing, allocate_id)
    }

    pub(crate) fn scroll_rows(
        &mut self,
        direction: RegionDirection,
        region: RangeInclusive<usize>,
        count: usize,
        capture_outgoing: bool,
        allocate_id: impl FnMut() -> RawRowId,
    ) -> Option<RegionMutation> {
        self.shift_region(
            direction,
            region,
            count,
            RegionWrapPolicy::MoveWithRows,
            capture_outgoing,
            allocate_id,
        )
    }

    /// Batched IL/DL physical edits: Down inserts, Up deletes. The host passes
    /// cursor..=bottom only when the cursor is within its current margins.
    /// Counts are capped to the region height; zero/invalid requests are no-ops
    /// and do not invoke the allocator. No outgoing content is captured.
    ///
    /// Compatibility detail: Ember's existing IL/DL leave `row_wrapped` at its
    /// physical indices, unlike SU/SD. Preserve that behavior during extraction;
    /// changing it is a separate terminal-semantics change. Cursor, pending wrap
    /// and the inactive grid are untouched by both kinds of region operation.
    pub fn edit_lines(
        &mut self,
        direction: RegionDirection,
        top: usize,
        bottom: usize,
        count: usize,
        allocate_id: impl FnMut() -> RawRowId,
    ) -> Option<RegionMutation> {
        if self.horizontal_margin_mode() && !self.in_horizontal_margins() {
            return None;
        }
        let mutation = self.shift_region(
            direction,
            top..=bottom,
            count,
            RegionWrapPolicy::KeepPhysicalIndices,
            false,
            allocate_id,
        )?;
        if self.horizontal_margin_mode() {
            self.cursor_col = self.horizontal_margins().start;
            self.pending_wrap = false;
        }
        Some(mutation)
    }

    /// Hosted xterm IL/DL: full rows carry wrap marks; rectangular edits
    /// retain marks at their physical rows. Native legacy edits stay separate.
    pub(crate) fn edit_hosted_lines(
        &mut self,
        direction: RegionDirection,
        top: usize,
        bottom: usize,
        count: usize,
        allocate_id: impl FnMut() -> RawRowId,
    ) -> Option<RegionMutation> {
        if !self.in_horizontal_margins() {
            return None;
        }
        if top > bottom || bottom >= self.grid.rows() || count == 0 {
            return None;
        }
        let mutation = if self.has_partial_horizontal_margins() {
            self.shift_partial_region_with_wrap_policy(
                direction,
                top..bottom + 1,
                count.min(bottom - top + 1),
                true,
            )?
        } else {
            self.shift_region(
                direction,
                top..=bottom,
                count,
                RegionWrapPolicy::MoveWithRows,
                false,
                allocate_id,
            )?
        };
        self.cursor_col = self.horizontal_margins().start;
        self.pending_wrap = false;
        Some(mutation)
    }

    fn shift_region(
        &mut self,
        direction: RegionDirection,
        region: RangeInclusive<usize>,
        count: usize,
        wrap_policy: RegionWrapPolicy,
        capture_outgoing: bool,
        allocate_id: impl FnMut() -> RawRowId,
    ) -> Option<RegionMutation> {
        let (top, bottom) = (*region.start(), *region.end());
        if top > bottom || bottom >= self.grid.rows() || count == 0 {
            return None;
        }
        let height = bottom - top + 1;
        let count = count.min(height);
        let end = bottom + 1;
        if self.has_partial_horizontal_margins() {
            return self.shift_partial_region(direction, top..end, count);
        }
        let removed_rows = match direction {
            RegionDirection::Up => top..top + count,
            RegionDirection::Down => end - count..end,
        };
        let preserve_margin = self
            .grid
            .preserves_shift_margin(direction, &region, wrap_policy);
        let mut remove = |row| RemovedRow {
            original_row: row,
            row_id: self.grid.row_id(row),
            captured: capture_outgoing.then(|| self.capture_archive_row(row, preserve_margin)),
        };
        // The ordinary line feed removes exactly one row. Initialize
        // its inline slot directly, before the allocator reuses that row.
        let removed = if count == 1 {
            SmallVec::from_buf([remove(removed_rows.start)])
        } else {
            removed_rows.map(remove).collect()
        };

        let blank = self.create_blank_cell();
        let dirty_rows =
            self.grid
                .shift_rows(direction, region, count, blank, wrap_policy, allocate_id)?;
        Some(RegionMutation {
            direction,
            top,
            bottom,
            count,
            removed,
            dirty_rows,
        })
    }

    #[cold]
    fn shift_partial_region(
        &mut self,
        direction: RegionDirection,
        rows: Range<usize>,
        count: usize,
    ) -> Option<RegionMutation> {
        self.shift_partial_region_with_wrap_policy(direction, rows, count, false)
    }

    fn shift_partial_region_with_wrap_policy(
        &mut self,
        direction: RegionDirection,
        rows: Range<usize>,
        count: usize,
        preserve_wraps: bool,
    ) -> Option<RegionMutation> {
        let columns = self.horizontal_margins();
        let blank = self.create_blank_cell();
        let top = rows.start;
        let bottom = rows.end - 1;
        let dirty_rows = if preserve_wraps {
            self.grid.shift_rectangular_rows_with_wrap_policy(
                direction, rows, columns, count, blank, true,
            )
        } else {
            if self.is_hosted {
                self.grid.preserve_hosted_cursor_wraps(rows.clone());
            }
            self.grid
                .shift_rectangular_rows(direction, rows, columns, count, blank)
        }?;
        Some(RegionMutation {
            direction,
            top,
            bottom,
            count,
            removed: SmallVec::new(),
            dirty_rows,
        })
    }

    /// Dimensions must be nonzero; admission limits belong to the host.
    /// # Panics
    /// Panics for zero dimensions, as does `with_grids`.
    pub fn new(rows: usize, cols: usize) -> Self {
        Self::with_grids(TerminalGrid::new(rows, cols), TerminalGrid::new(rows, cols))
    }

    pub(crate) fn new_hosted(rows: usize, cols: usize, max_cols: usize) -> Self {
        let mut screen = Self::with_grid_pair(
            TerminalGrid::new(rows, cols),
            TerminalGrid::new(rows, cols),
            TabStopOrigin::Clear,
        );
        // Tab positions are physical columns, independent of the current window width.
        resize_tab_stops(&mut screen.tab_stops, max_cols, TabStopOrigin::Clear);
        screen.is_hosted = true;
        screen.virgin_inactive_alternate = true;
        screen
    }

    pub(crate) fn tab_stop_restore_columns(&self) -> usize {
        if self.is_hosted {
            self.tab_stops.len()
        } else {
            self.grid.cols()
        }
    }

    /// Adopt FrostLegacyV1's process-wide row identities and tab stops.
    /// Panics for zero dimensions, as does `new`.
    pub fn new_frost_legacy(rows: usize, cols: usize) -> Self {
        Self::with_grid_pair(
            TerminalGrid::with_row_ids(rows, cols, RawRowId::allocate_process_unique),
            TerminalGrid::with_row_ids(rows, cols, RawRowId::allocate_process_unique),
            TabStopOrigin::Clear,
        )
    }

    /// Adopt real grids, including any identities already allocated by the host.
    /// # Panics
    /// Both grids must have matching, nonzero dimensions.
    pub fn with_grids(grid: TerminalGrid, alt_grid: TerminalGrid) -> Self {
        Self::with_grid_pair(grid, alt_grid, TabStopOrigin::Set)
    }

    pub fn default_tab_stops(cols: usize) -> Vec<bool> {
        default_tab_stops(cols, TabStopOrigin::Set)
    }

    pub fn next_tab_stop(&self, col: usize) -> usize {
        next_tab_stop(&self.tab_stops, self.horizontal_margins().end, col)
    }

    /// Default xterm tab motion leaves the Last Column Flag set. Resolve
    /// from the physical cell, retaining a wide paint head on a physical no-op.
    fn pending_hosted_tab(&mut self, count: usize, forward: bool, mark_spaces: bool) -> bool {
        if !self.is_hosted || !self.pending_wrap || count == 0 {
            return false;
        }
        let row = self.cursor_row;
        let paint_column = self.cursor_col;
        let first = crate::cursor_report::hosted_cursor_column(self);
        self.cursor_col = first;
        if forward {
            self.cursor_controls().tab_forward(count);
        } else {
            self.cursor_controls().tab_backward(count);
        }
        let target = self.cursor_col;
        if target == first {
            self.cursor_col = paint_column;
        } else if target > 0 {
            let tail = self.grid.get(row, target).flags;
            let head = self.grid.get(row, target - 1).flags;
            let columns = self.horizontal_margins();
            // Keep physical wrap/scroll admission at a margin boundary.
            if tail.wide_continuation()
                && !tail.wide()
                && head.wide()
                && !head.wide_continuation()
                && columns.contains(&target) == columns.contains(&(target - 1))
            {
                self.cursor_col = target - 1;
            }
        }
        self.pending_wrap = true;
        self.hosted_cir_column = Some((row, self.cursor_col, self.write_column_limit(), target));
        if mark_spaces && target > first {
            self.grid.mark_tab_spaces(row, first..target);
        }
        true
    }

    #[inline]
    pub(crate) fn horizontal_tab(&mut self) {
        if self.pending_hosted_tab(1, true, true) {
            return;
        }
        self.pending_wrap = false;
        let first = self.cursor_col;
        self.cursor_col = self.next_tab_stop(first);
        self.grid
            .mark_tab_spaces(self.cursor_row, first..self.cursor_col);
    }

    pub fn prev_tab_stop(&self, col: usize) -> usize {
        previous_tab_stop(&self.tab_stops, self.grid.cols(), col)
    }

    pub fn save_cursor_state(&mut self, protocol: &ProtocolState) {
        self.save_cursor(protocol.modes().contains(&7));
    }

    pub(crate) fn restore_hosted_cursor_state(&mut self, protocol: &mut ProtocolState) {
        self.restore_cursor_state(protocol);
        if self.origin_mode {
            self.cursor_row = self.cursor_row.min(self.scroll_region_bottom);
            if let Some((row, _, _, _)) = &mut self.hosted_cir_column {
                *row = self.cursor_row;
            }
        }
    }

    pub fn restore_cursor_state(&mut self, protocol: &mut ProtocolState) {
        if let Some(autowrap) = self.restore_cursor() {
            if autowrap {
                protocol.modes_mut().insert(7);
            } else {
                protocol.modes_mut().remove(&7);
            }
        }
    }

    pub fn set_cursor_position(&mut self, row_param: usize, col_param: usize) {
        self.cursor_controls().set_position(row_param, col_param);
    }

    pub fn create_blank_cell(&self) -> TerminalCell {
        TerminalCell {
            character: ' ',
            foreground: if self.is_hosted {
                self.current_fg
            } else {
                Color::Default
            },
            background: self.current_bg, // Preserve current background color
            flags: StyleFlags::default(),
            hyperlink_id: HyperlinkId::NONE,
        }
    }

    pub(crate) fn column_edit_blank(&self, horizontal_scroll: bool) -> TerminalCell {
        if horizontal_scroll || self.is_hosted {
            self.create_blank_cell()
        } else {
            TerminalCell::default()
        }
    }

    pub fn translate_char(&self, ch: char) -> char {
        if self.uses_british_charset() && ch == '#' {
            '£'
        } else {
            self.active_charset.translate(ch)
        }
    }

    pub fn expanded_cell_mutation_span(
        &self,
        row: usize,
        start: usize,
        end: usize,
    ) -> (usize, usize) {
        let affected = self.grid.expanded_wide_span(row, start..end);
        (affected.start, affected.end)
    }

    /// Consume the deferred-wrap latch. Structural wrap/scroll is host-owned.
    pub fn take_pending_wrap(&mut self, autowrap: bool) -> bool {
        let pending = self.pending_wrap;
        if pending && !autowrap {
            self.materialize_hosted_cursor_column();
        }
        self.pending_wrap = false;
        if self.is_hosted {
            self.hosted_cir_column = None;
        }
        pending && autowrap
    }

    /// Request a host wrap when a wide glyph does not fit, or clamp with DECAWM off.
    pub fn prepare_character_width(&mut self, width: usize, autowrap: bool) -> bool {
        let end = self.write_column_limit();
        if self.cursor_col.saturating_add(width) > end {
            if autowrap {
                return true;
            }
            let start = self.write_columns_for(self.cursor_col).start;
            self.cursor_col = end.saturating_sub(width).max(start);
        }
        false
    }

    #[inline]
    pub(crate) fn write_columns_for(&self, column: usize) -> Range<usize> {
        let cols = self.grid.cols();
        match self.horizontal_margins {
            Some((left, right)) if column < right => {
                let start = if column < left { 0 } else { left };
                start..right
            }
            Some((_, right)) if right < cols => right..cols,
            _ => 0..cols,
        }
    }

    fn row_mutation(
        &self,
        row: usize,
        start: usize,
        end: usize,
        printed: Option<Range<usize>>,
    ) -> RowMutation {
        let (start, end) = self.expanded_cell_mutation_span(row, start, end);
        RowMutation {
            row,
            row_id: self.grid.row_id(row),
            changed: start..end,
            printed,
        }
    }

    /// Write one already-translated graphic character after host wrap resolution.
    /// Width comes from the host's Unicode width policy and must be one or two.
    /// The one-column viewport retains Ember's existing truncated-wide behavior:
    /// its lead occupies the only cell, with no out-of-bounds continuation.
    /// # Panics
    /// A zero/invalid width or an out-of-bounds host cursor violates this contract.
    pub fn write_char_in_row(&mut self, ch: char, width: usize, autowrap: bool) -> RowMutation {
        self.write_char_profile(
            ch,
            width,
            autowrap,
            WriteProfile::Ember,
            false,
            Self::graphic_row_mutation,
        )
    }

    /// Frost's translated REP source, IRM edge repair and continuation style.
    /// The host finishes wrapping and records output ownership before this call.
    pub fn write_frost_legacy_char_in_row(
        &mut self,
        ch: char,
        width: usize,
        autowrap: bool,
    ) -> RowMutation {
        self.write_char_profile(
            ch,
            width,
            autowrap,
            WriteProfile::FrostLegacy,
            false,
            Self::graphic_row_mutation,
        )
    }

    /// Hosted IRM retains a logical continuation through rectangular insertion.
    pub(crate) fn write_hosted_char_in_row(
        &mut self,
        ch: char,
        width: usize,
        autowrap: bool,
    ) -> (usize, Range<usize>) {
        self.write_char_profile(
            ch,
            width,
            autowrap,
            WriteProfile::Ember,
            true,
            |_, row, printed, _| (row, printed),
        )
    }

    /// Paint a fixed-width Hosted glyph that fits on the current row.
    pub(crate) fn write_hosted_fitting_graphic(
        &mut self,
        ch: char,
        width: usize,
        limit: usize,
    ) -> (usize, Range<usize>) {
        let (row, printed, ()) = self.write_hosted_fitting_graphic_with(
            ch,
            width,
            limit,
            |grid, row, col, rendition, blank| {
                grid.overwrite_graphic(
                    row,
                    col,
                    width,
                    rendition,
                    blank,
                    WideContinuationProtection::FromLead,
                )
            },
        );
        (row, printed)
    }

    pub(crate) fn try_write_hosted_emoji_spaces(
        &mut self,
        characters: impl ExactSizeIterator<Item = char>,
        replacement: Option<crate::row_annotations::EmojiReplacement>,
        limit: usize,
    ) -> usize {
        debug_assert!(self.is_hosted && !self.insert_mode && !self.pending_wrap);
        let col = self.cursor_col;
        let row = self.cursor_row;
        if col + 3 * characters.len() >= limit {
            return 0;
        }
        let blank = self.create_blank_cell();
        let rendition = TerminalCell {
            character: ' ',
            foreground: self.current_fg,
            background: self.current_bg,
            flags: self.current_flags,
            hyperlink_id: self.current_hyperlink,
        };
        let written = self.grid.try_overwrite_emoji_spaces(
            row,
            col,
            characters,
            replacement,
            rendition,
            blank,
        );
        if written != 0 {
            self.hosted_cir_column = None;
            self.cursor_col += 3 * written;
        }
        written
    }

    pub(crate) fn try_write_hosted_wide_ascii<'a>(
        &mut self,
        runs: impl ExactSizeIterator<Item = (&'a [char], &'a [u8])>,
        width: usize,
        limit: usize,
    ) -> bool {
        let col = self.cursor_col;
        if col + width >= limit {
            return false;
        }
        let blank = self.create_blank_cell();
        let rendition = TerminalCell {
            character: ' ',
            foreground: self.current_fg,
            background: self.current_bg,
            flags: self.current_flags,
            hyperlink_id: self.current_hyperlink,
        };
        if !self
            .grid
            .try_overwrite_wide_ascii(self.cursor_row, col, runs, width, rendition, blank)
        {
            return false;
        }
        self.hosted_cir_column = None;
        self.cursor_col += width;
        true
    }

    pub(crate) fn write_hosted_fitting_cluster(
        &mut self,
        base: char,
        limit: usize,
        text: &crate::row_annotations::ClusterText,
    ) -> (
        usize,
        Range<usize>,
        Option<crate::row_annotations::TextWrite>,
    ) {
        self.write_hosted_fitting_graphic_with(
            base,
            2,
            limit,
            |grid, row, col, rendition, blank| {
                grid.overwrite_complete_cluster(row, col, rendition, blank, text)
            },
        )
    }

    #[inline]
    fn write_hosted_fitting_graphic_with<T>(
        &mut self,
        ch: char,
        width: usize,
        limit: usize,
        paint: impl FnOnce(&mut TerminalGrid, usize, usize, TerminalCell, TerminalCell) -> T,
    ) -> (usize, Range<usize>, T) {
        debug_assert!(self.is_hosted && !self.insert_mode && !self.pending_wrap);
        let row = self.cursor_row;
        let start = self.cursor_col;
        let end = start + width;
        debug_assert!(matches!(width, 1 | 2) && end <= limit);
        self.hosted_cir_column = None;
        let blank = self.create_blank_cell();
        let rendition = TerminalCell {
            character: ch,
            foreground: self.current_fg,
            background: self.current_bg,
            flags: self.current_flags,
            hyperlink_id: self.current_hyperlink,
        };
        let annotations = paint(&mut self.grid, row, start, rendition, blank);
        self.pending_wrap = end == limit;
        self.cursor_col = end - width * usize::from(self.pending_wrap);
        (row, start..end, annotations)
    }

    fn graphic_row_mutation(
        &self,
        row: usize,
        printed: Range<usize>,
        changed_end: usize,
    ) -> RowMutation {
        self.row_mutation(row, printed.start, changed_end, Some(printed))
    }

    fn write_char_profile<T>(
        &mut self,
        ch: char,
        width: usize,
        autowrap: bool,
        profile: WriteProfile,
        hosted: bool,
        report: impl FnOnce(&Self, usize, Range<usize>, usize) -> T,
    ) -> T {
        assert!(width > 0 && (profile == WriteProfile::FrostLegacy || width <= 2));
        let row = self.cursor_row;
        let col = self.cursor_col;
        let cols = self.write_column_limit();
        let insert_mode = self.insert_mode && self.in_horizontal_margins();
        let blank = self.create_blank_cell();
        let end = col.saturating_add(width).min(cols);
        let effect = report(self, row, col..end, if insert_mode { cols } else { end });
        if insert_mode {
            match profile {
                WriteProfile::Ember => {
                    if cols < self.grid.cols() {
                        self.grid.shift_rectangular_cells_with_wrap_policy(
                            row,
                            col..cols,
                            width,
                            true,
                            blank,
                            hosted,
                        );
                    } else {
                        for _ in 0..width {
                            self.grid.insert_cell_in_row(row, col, blank);
                        }
                        self.grid.clear_dangling_wide_at_row_end(row, blank);
                    }
                }
                WriteProfile::FrostLegacy => {
                    self.insert_frost_legacy_blanks(width);
                }
            }
        }
        self.grid.overwrite_graphic(
            row,
            col,
            width,
            TerminalCell {
                character: ch,
                foreground: self.current_fg,
                background: self.current_bg,
                flags: self.current_flags,
                hyperlink_id: self.current_hyperlink,
            },
            blank,
            match profile {
                WriteProfile::Ember => WideContinuationProtection::FromLead,
                WriteProfile::FrostLegacy => WideContinuationProtection::FromBlank,
            },
        );
        self.cursor_col += width;
        if self.cursor_col >= cols {
            self.cursor_col = cols.saturating_sub(width);
            if autowrap || hosted {
                self.pending_wrap = true;
            }
        }
        if profile == WriteProfile::FrostLegacy {
            self.last_printed_char = Some(ch);
        }
        effect
    }

    /// One step of Ember's printable ASCII, ASCII-charset, non-insert lane.
    /// The parser/host guarantees printable bytes (0x20..=0x7e), ASCII charset
    /// and no insert mode. Unicode, charset translation and REP stay elsewhere.
    /// Read autowrap once per run. On NeedsWrap, finish host vertical/history/
    /// identity/provenance effects before calling again with the same input.
    /// On Written, consume the mutation before advancing input or taking another
    /// step. Never aggregate row effects or add per-row takeover observations.
    /// Empty input leaves the latch alone; nonempty input clears it even when
    /// autowrap is disabled. Cursor bounds/no-progress retain the row contract.
    pub fn step_ascii_write(&mut self, bytes: &[u8], autowrap: bool) -> AsciiWriteStep {
        self.step_narrow_write(bytes, autowrap, Self::write_ascii_in_row)
    }

    /// The caller has consumed any one-shot character-set shift on the first
    /// scalar. Map the remaining printable bytes with the active character set.
    pub(crate) fn step_mapped_ascii_write(
        &mut self,
        bytes: &[u8],
        autowrap: bool,
    ) -> AsciiWriteStep {
        debug_assert!(!self.single_shift_pending());
        self.step_narrow_write(bytes, autowrap, Self::write_mapped_ascii_in_row)
    }

    #[inline]
    fn step_narrow_write(
        &mut self,
        bytes: &[u8],
        autowrap: bool,
        write: impl FnOnce(&mut Self, &[u8], bool) -> Option<(usize, RowMutation)>,
    ) -> AsciiWriteStep {
        if bytes.is_empty() {
            return AsciiWriteStep::Stopped;
        }
        if self.take_pending_wrap(autowrap) {
            return AsciiWriteStep::NeedsWrap;
        }
        match write(self, bytes, autowrap) {
            Some((consumed, mutation)) => AsciiWriteStep::Written { consumed, mutation },
            None => AsciiWriteStep::Stopped,
        }
    }

    /// The bounded ASCII overwrite fast path. The host resolves wrap between chunks.
    /// Returns the number consumed, never crossing a physical row boundary.
    pub fn write_ascii_in_row(
        &mut self,
        bytes: &[u8],
        autowrap: bool,
    ) -> Option<(usize, RowMutation)> {
        self.write_ascii_profile(bytes, autowrap, WriteProfile::Ember)
    }

    /// Frost records REP once for the whole parser run before the first wrap.
    /// Keep that source while sharing bounded writes and cursor advancement.
    pub fn write_frost_legacy_ascii_in_row(
        &mut self,
        bytes: &[u8],
        autowrap: bool,
    ) -> Option<(usize, RowMutation)> {
        self.write_ascii_profile(bytes, autowrap, WriteProfile::FrostLegacy)
    }

    /// Write an admitted Hosted ASCII span without building a dirty-row report.
    #[inline]
    pub(crate) fn write_hosted_ascii_in_row<const REPAINT: bool>(
        &mut self,
        bytes: &[u8],
        limit: usize,
    ) {
        self.write_hosted_ascii_in_row_impl::<REPAINT, false>(bytes, limit);
    }

    pub(crate) fn write_hosted_palette_line(
        &mut self,
        archive: bool,
        input: &[u8],
        spans: &[crate::grid::PaletteSpan],
        end: usize,
        erased: bool,
    ) {
        debug_assert!(self.is_hosted && self.cursor_col == 0 && !self.pending_wrap);
        self.hosted_cir_column = None;
        self.grid
            .write_certified_palette_line(self.cursor_row, input, spans, end, erased, archive);
    }

    #[inline]
    pub(crate) fn write_hosted_palette_ascii_in_row(&mut self, bytes: &[u8], limit: usize) {
        self.write_hosted_ascii_in_row_impl::<false, true>(bytes, limit);
    }

    #[inline]
    fn write_hosted_ascii_in_row_impl<const REPAINT: bool, const PALETTE: bool>(
        &mut self,
        bytes: &[u8],
        limit: usize,
    ) {
        debug_assert!(self.is_hosted && !self.insert_mode && !self.pending_wrap);
        debug_assert!(!bytes.is_empty() && self.cursor_col + bytes.len() <= limit);
        self.hosted_cir_column = None;
        let col = self.cursor_col;
        let row = self.cursor_row;
        let blank = self.create_blank_cell();
        let rendition = TerminalCell {
            character: ' ',
            foreground: self.current_fg,
            background: self.current_bg,
            flags: self.current_flags,
            hyperlink_id: self.current_hyperlink,
        };
        if REPAINT {
            debug_assert_eq!(col, 0);
            self.grid
                .overwrite_ascii_repaint(row, bytes, rendition, blank);
        } else if PALETTE {
            self.grid
                .overwrite_palette_ascii(row, col, bytes, rendition, blank);
        } else if row + 1 != self.grid.rows()
            || rendition != TerminalCell::default()
            || !self.grid.append_scrolling_ascii(row, col, bytes)
        {
            self.grid.overwrite_ascii(
                row,
                col,
                bytes,
                rendition,
                blank,
                AsciiOverwritePolicy::SharedScreen,
            );
        }
        let end = col + bytes.len();
        self.pending_wrap = end == limit;
        self.cursor_col = end - usize::from(self.pending_wrap);
    }

    pub(crate) fn write_hosted_fixed_run<const WIDTH: usize, const MIXED_ASCII: bool>(
        &mut self,
        glyphs: &[char],
        limit: usize,
    ) {
        let col = self.cursor_col;
        let end = col + WIDTH * glyphs.len();
        debug_assert!(self.is_hosted && !self.insert_mode && !self.pending_wrap);
        debug_assert!(glyphs.len() >= 2 && end <= limit);
        self.hosted_cir_column = None;
        let blank = self.create_blank_cell();
        self.grid.overwrite_fixed_run::<WIDTH, MIXED_ASCII>(
            self.cursor_row,
            col,
            glyphs,
            TerminalCell {
                character: glyphs[0],
                foreground: self.current_fg,
                background: self.current_bg,
                flags: self.current_flags,
                hyperlink_id: self.current_hyperlink,
            },
            blank,
        );
        self.pending_wrap = end == limit;
        self.cursor_col = end - WIDTH * usize::from(self.pending_wrap);
    }

    fn write_ascii_profile(
        &mut self,
        bytes: &[u8],
        autowrap: bool,
        profile: WriteProfile,
    ) -> Option<(usize, RowMutation)> {
        let written = self.write_narrow_in_row(
            bytes.len(),
            autowrap,
            |grid, row, columns, rendition, blank| {
                grid.overwrite_ascii_changed(
                    row,
                    columns.start,
                    &bytes[..columns.len()],
                    rendition,
                    blank,
                    match profile {
                        WriteProfile::Ember => AsciiOverwritePolicy::SharedScreen,
                        WriteProfile::FrostLegacy => AsciiOverwritePolicy::FrostLegacy,
                    },
                )
            },
        )?;
        if profile == WriteProfile::Ember {
            self.last_printed_char = Some(char::from(bytes[written.0 - 1]));
        }
        Some(written)
    }

    fn write_mapped_ascii_in_row(
        &mut self,
        bytes: &[u8],
        autowrap: bool,
    ) -> Option<(usize, RowMutation)> {
        let charset = self.active_charset;
        let british = self.uses_british_charset();
        let map = |byte| {
            if british && byte == b'#' {
                '£'
            } else {
                charset.translate(char::from(byte))
            }
        };
        let written = self.write_narrow_in_row(
            bytes.len(),
            autowrap,
            |grid, row, columns, rendition, blank| {
                grid.overwrite_mapped_ascii(
                    row,
                    columns.start,
                    &bytes[..columns.len()],
                    rendition,
                    blank,
                    map,
                )
            },
        )?;
        self.last_printed_char = Some(map(bytes[written.0 - 1]));
        Some(written)
    }

    pub(crate) fn write_repeated_narrow_in_row(
        &mut self,
        character: char,
        requested: usize,
        autowrap: bool,
    ) -> Option<(usize, RowMutation)> {
        let written = self.write_narrow_in_row(
            requested,
            autowrap,
            |grid, row, columns, mut rendition, blank| {
                rendition.character = character;
                grid.overwrite_repeated_narrow(row, columns, rendition, blank)
            },
        )?;
        self.last_printed_char = Some(character);
        Some(written)
    }

    fn write_narrow_in_row(
        &mut self,
        requested: usize,
        autowrap: bool,
        overwrite: impl FnOnce(
            &mut TerminalGrid,
            usize,
            Range<usize>,
            TerminalCell,
            TerminalCell,
        ) -> Range<usize>,
    ) -> Option<(usize, RowMutation)> {
        assert!(!self.insert_mode);
        let cols = self.write_column_limit();
        let col = self.cursor_col;
        let row = self.cursor_row;
        let count = requested.min(cols.saturating_sub(col));
        if count == 0 {
            return None;
        }
        let blank = self.create_blank_cell();
        let changed = overwrite(
            &mut self.grid,
            row,
            col..col + count,
            TerminalCell {
                character: ' ',
                foreground: self.current_fg,
                background: self.current_bg,
                flags: self.current_flags,
                hyperlink_id: self.current_hyperlink,
            },
            blank,
        );
        let effect = RowMutation {
            row,
            row_id: self.grid.row_id(row),
            changed,
            printed: Some(col..col + count),
        };
        self.cursor_col += count;
        if self.cursor_col >= cols {
            self.cursor_col = cols - 1;
            if autowrap || self.is_hosted {
                self.pending_wrap = true;
            }
        }
        Some((count, effect))
    }

    pub fn combining_target(&self) -> Option<(usize, char)> {
        self.combining_target_profile(WriteProfile::Ember)
    }

    fn combining_target_profile(&self, profile: WriteProfile) -> Option<(usize, char)> {
        let mut col = if self.pending_wrap {
            self.cursor_col
        } else {
            self.cursor_col.checked_sub(1)?
        };
        if self
            .grid
            .get(self.cursor_row, col)
            .flags
            .wide_continuation()
            && (col > 0 || profile == WriteProfile::Ember)
        {
            col = col.checked_sub(1)?;
        }
        let ch = self.grid.get(self.cursor_row, col).character;
        (profile == WriteProfile::FrostLegacy || !matches!(ch, ' ' | '\0')).then_some((col, ch))
    }

    /// Ember commits only changed single-scalar compositions and retains
    /// explicit underline color through the ordinary replacement primitive.
    pub fn compose_combining_mark(&mut self, mark: char) -> Option<RowMutation> {
        self.compose_mark_profile(mark, WriteProfile::Ember)
    }

    /// Frost invalidates the mutable row before normalizing, including when
    /// the pair remains unrepresentable. A successful composition dirties its
    /// cell even when the resulting scalar matches the previous value.
    pub fn compose_frost_legacy_mark(&mut self, mark: char) -> Option<RowMutation> {
        self.compose_mark_profile(mark, WriteProfile::FrostLegacy)
    }

    fn compose_mark_profile(&mut self, mark: char, profile: WriteProfile) -> Option<RowMutation> {
        let (col, base) = self.combining_target_profile(profile)?;
        if profile == WriteProfile::Ember {
            let composed = compose_scalar_pair(base, mark)?;
            return (composed != base).then(|| self.replace_combining_target(col, composed));
        }
        let row = self.cursor_row;
        let mutation = RowMutation {
            row,
            row_id: self.grid.row_id(row),
            changed: col..col + 1,
            printed: Some(col..col + 1),
        };
        let cell = self.grid.get_mut(row, col);
        cell.character = compose_scalar_pair(cell.character, mark)?;
        Some(mutation)
    }

    /// Commit a normalized single-codepoint combination without moving the cursor.
    pub fn replace_combining_target(&mut self, col: usize, ch: char) -> RowMutation {
        let row = self.cursor_row;
        let effect = RowMutation {
            row,
            row_id: self.grid.row_id(row),
            changed: col..col + 1,
            printed: Some(col..col + 1),
        };
        let color = self.grid.underline_colors(row).get(col).copied();
        self.grid.get_mut(row, col).character = ch;
        if let Some(color) = color {
            self.grid.set_underline_color(row, col..col + 1, color);
        }
        effect
    }

    pub fn insert_characters(&mut self, count: usize) -> Option<RowMutation> {
        self.edit_characters(count, true, false)
    }

    pub fn delete_characters(&mut self, count: usize) -> Option<RowMutation> {
        self.edit_characters(count, false, false)
    }

    pub(crate) fn edit_hosted_characters(
        &mut self,
        count: usize,
        insert: bool,
    ) -> Option<RowMutation> {
        self.edit_characters(count, insert, true)
    }

    fn edit_characters(&mut self, count: usize, insert: bool, hosted: bool) -> Option<RowMutation> {
        if hosted && insert && self.pending_wrap {
            // XTerm ICH consumes the latch even when the margin guard rejects
            // the cell edit. DCH retains its no-op cursor policy.
            self.materialize_hosted_cursor_column();
            self.pending_wrap = false;
        }
        let row = self.cursor_row;
        let col = if hosted {
            crate::cursor_report::hosted_cursor_column(self)
        } else {
            self.cursor_col
        };
        let columns = self.horizontal_margins();
        if !columns.contains(&col) {
            return None;
        }
        let cols = columns.end;
        let count = count.min(cols.saturating_sub(col));
        if count == 0 {
            return None;
        }
        if hosted {
            self.materialize_hosted_cursor_column();
        }
        let effect = self.row_mutation(row, col, cols, None);
        self.pending_wrap = false;
        let blank = self.create_blank_cell();
        if cols < self.grid.cols() {
            self.grid.shift_rectangular_cells_with_wrap_policy(
                row,
                col..cols,
                count,
                insert,
                blank,
                hosted && insert,
            )?;
        } else if insert {
            self.grid.insert_blank_cells(
                row,
                col,
                count,
                blank,
                WideCellEditPolicy::RepairSplitPairs,
            );
        } else {
            self.grid
                .delete_cells(row, col, count, blank, WideCellEditPolicy::RepairSplitPairs);
        }
        if hosted && !insert {
            self.grid.break_hosted_wrap(row);
        }
        Some(effect)
    }

    /// Frost uses the same wide-cell boundary edit for ICH and printable IRM.
    /// It preserves the deferred-wrap latch.
    pub fn insert_frost_legacy_blanks(&mut self, count: usize) -> bool {
        let blank = self.create_blank_cell();
        self.grid.insert_blank_cells(
            self.cursor_row,
            self.cursor_col,
            count,
            blank,
            WideCellEditPolicy::ClearBoundaryPairs,
        )
    }

    fn selective_erase_protected(&self, row: usize, col: usize) -> bool {
        let flags = self.grid.get(row, col).flags;
        if flags.protected() {
            return true;
        }
        if flags.wide() && !flags.wide_continuation() && col + 1 < self.grid.cols() {
            let next = self.grid.get(row, col + 1).flags;
            if next.wide_continuation() && !next.wide() {
                return next.protected();
            }
        }
        if flags.wide_continuation() && !flags.wide() && col > 0 {
            let previous = self.grid.get(row, col - 1).flags;
            if previous.wide() && !previous.wide_continuation() {
                return previous.protected();
            }
        }
        false
    }

    /// At most one effect per eligible run, bounded by the width of this row.
    /// Protected-only selective erasure leaves the Last Column Flag untouched.
    pub fn erase_span(
        &mut self,
        row: usize,
        start: usize,
        end: usize,
        selective: bool,
    ) -> SmallVec<[RowMutation; 4]> {
        let mut effects = SmallVec::new();
        if row >= self.grid.rows() {
            return effects;
        }
        let end = end.min(self.grid.cols());
        let mut col = start.min(end);
        while col < end {
            if selective && self.selective_erase_protected(row, col) {
                col += 1;
                continue;
            }
            let start = col;
            col += 1;
            while col < end && !(selective && self.selective_erase_protected(row, col)) {
                col += 1;
            }
            effects.push(self.row_mutation(row, start, col, None));
            self.materialize_hosted_cursor_column();
            self.pending_wrap = false;
            let blank = self.create_blank_cell();
            self.grid.erase_cells(row, start..col, blank);
        }
        effects
    }

    pub fn move_cursor_up(&mut self, count: usize) {
        self.materialize_hosted_cursor_column();
        self.cursor_controls().move_up(count);
    }
    pub fn move_cursor_down(&mut self, count: usize) {
        self.materialize_hosted_cursor_column();
        self.cursor_controls().move_down(count);
    }
    pub fn move_cursor_forward(&mut self, count: usize) {
        self.materialize_hosted_cursor_column();
        self.cursor_controls().move_forward(count);
    }
    /// Reverse cursor motion uses live viewport rows and leaves row metadata
    /// intact. Mode 45 can cross an earlier recorded autowrap.
    pub(crate) fn move_cursor_backward_with_wrap(
        &mut self,
        count: usize,
        protocol: &ProtocolState,
    ) {
        self.materialize_hosted_cursor_column();
        // XTerm also decrements the count before its reverse-wrap loop when
        // the last-column flag is set.
        let pending_steps = usize::from(self.pending_wrap) * (1 + usize::from(self.is_hosted));
        if protocol.modes().contains(&1045) && protocol.modes().contains(&7) {
            let mut remaining = count.saturating_sub(pending_steps);
            self.pending_wrap = false;
            let margins = self.horizontal_margins();
            let left = if self.cursor_col < margins.start {
                0
            } else {
                margins.start
            };
            let right = margins.end - 1;
            let before_wrap = self.cursor_col - left;
            if remaining <= before_wrap {
                self.cursor_col -= remaining;
                return;
            }
            remaining -= before_wrap + 1;
            let width = right - left + 1;
            if self.is_hosted {
                self.cursor_row = self.hosted_extended_reverse_wrap_row(remaining / width + 1);
                self.cursor_col = right - remaining % width;
                return;
            }
            let top = self.scroll_region_top;
            let bottom = self.scroll_region_bottom;
            let started_above = self.cursor_row < top;
            if self.cursor_row == top {
                self.cursor_row = bottom;
            } else if self.cursor_row != 0 {
                self.cursor_row -= 1;
            } else {
                // Upstream steps to a negative row here. Keep the physical corner.
                self.cursor_col = left;
                return;
            }
            if started_above {
                let position = self.cursor_row * width + width - 1;
                let position = position.saturating_sub(remaining);
                self.cursor_row = position / width;
                self.cursor_col = left + position % width;
            } else {
                // A start below the region first traverses into it. Once the
                // top is crossed, every whole rectangle is an identical cycle.
                let position = (self.cursor_row - top) * width + width - 1;
                let position = if remaining <= position {
                    position - remaining
                } else {
                    let cycle = (bottom - top + 1) * width;
                    cycle - 1 - (remaining - position - 1) % cycle
                };
                self.cursor_row = top + position / width;
                self.cursor_col = left + position % width;
            }
            return;
        }
        if !protocol.modes().contains(&45) || !protocol.modes().contains(&7) {
            self.move_cursor_backward(count);
            return;
        }
        let mut remaining = count.saturating_sub(pending_steps);
        self.pending_wrap = false;
        let (left, right, top) = if self.is_hosted {
            let margins = self.horizontal_margins();
            let left = if self.cursor_col < margins.start {
                0
            } else {
                margins.start
            };
            (left, margins.end - 1, self.scroll_region_top)
        } else {
            if self.has_partial_horizontal_margins() {
                self.move_cursor_backward(remaining);
                return;
            }
            (0, self.grid.cols() - 1, 0)
        };
        let (mut row, mut col) = (self.cursor_row, self.cursor_col);
        while remaining != 0 {
            let within_row = remaining.min(col - left);
            col -= within_row;
            remaining -= within_row;
            if remaining == 0 {
                break;
            }
            if row <= top {
                row = top;
                break;
            }
            if !self.grid.hosted_cursor_wrapped(row - 1) {
                break;
            }
            row -= 1;
            col = right;
            remaining -= 1;
        }
        self.cursor_row = row;
        self.cursor_col = col;
    }

    fn hosted_extended_reverse_wrap_row(&self, mut steps: usize) -> usize {
        let top = self.scroll_region_top;
        let bottom = self.scroll_region_bottom;
        let mut row = self.cursor_row;
        if row < top {
            let rows_before_page_wrap = row.saturating_sub(1);
            if steps <= rows_before_page_wrap {
                return row - steps;
            }
            // XTerm enters the physical last row when a step above the
            // scroll region reaches the page's first row or goes past it.
            steps -= rows_before_page_wrap + 1;
            row = self.grid.rows() - 1;
        } else if row == 0 {
            steps -= 1;
            row = bottom;
        }

        // With a region starting at the page top, XTerm cycles back to
        // the region's last row before landing on its first row.
        let cycle_top = top.max(1).min(bottom);
        let rows_before_cycle = row - cycle_top;
        if steps <= rows_before_cycle {
            row - steps
        } else {
            let cycle = bottom - cycle_top + 1;
            bottom - (steps - rows_before_cycle - 1) % cycle
        }
    }

    pub fn move_cursor_backward(&mut self, count: usize) {
        self.cursor_controls().move_backward(count);
    }
    pub fn set_cursor_column(&mut self, column: usize) {
        if self.is_hosted && self.origin_mode {
            self.cursor_row = self
                .cursor_row
                .clamp(self.scroll_region_top, self.scroll_region_bottom);
        }
        self.cursor_controls().set_column(column);
    }
    pub fn set_cursor_row(&mut self, row: usize) {
        self.materialize_hosted_cursor_column();
        if self.is_hosted && self.origin_mode {
            let columns = self.horizontal_margins();
            self.cursor_col = self.cursor_col.clamp(columns.start, columns.end - 1);
        }
        self.cursor_controls().set_row(row);
    }
    pub fn tab_forward(&mut self, count: usize) {
        if !self.pending_hosted_tab(count, true, false) {
            self.cursor_controls().tab_forward(count);
        }
    }
    pub fn tab_backward(&mut self, count: usize) {
        if !self.pending_hosted_tab(count, false, false) {
            self.cursor_controls().tab_backward(count);
        }
    }
    pub fn set_tab_stop(&mut self) {
        self.update_tab_stop(true);
    }
    pub fn clear_tab_stop(&mut self) {
        self.update_tab_stop(false);
    }
    fn update_tab_stop(&mut self, enabled: bool) {
        if self.is_hosted {
            // Editing the map uses the physical cursor without consuming the
            // latch or moving a wide graphic's retained paint head.
            let column = crate::cursor_report::hosted_cursor_column(self);
            if let Some(stop) = self.tab_stops.get_mut(column) {
                *stop = enabled;
            }
        } else {
            self.cursor_controls().set_tab_stop(enabled);
        }
    }
    pub fn clear_all_tab_stops(&mut self) {
        self.cursor_controls().clear_all_tab_stops();
    }
    pub fn reset_eight_column_tab_stops(&mut self) {
        let columns = if self.is_hosted {
            self.grid.cols()
        } else {
            self.tab_stops.len()
        };
        for (column, stop) in self.tab_stops.iter_mut().enumerate() {
            *stop = column < columns && column != 0 && column % 8 == 0;
        }
    }
    pub fn set_scroll_region(&mut self, top: usize, bottom: usize) {
        self.cursor_controls().set_scroll_region(top, bottom);
    }
}

#[cfg(test)]
mod composition_tests {
    use super::*;

    #[test]
    fn scalar_pair_keeps_the_single_scalar_nfc_contract() {
        assert_eq!(compose_scalar_pair('e', '\u{0301}'), Some('é'));
        assert_eq!(compose_scalar_pair('\u{1100}', '\u{1161}'), Some('가'));
        assert_eq!(compose_scalar_pair('가', '\u{11a8}'), Some('각'));
        assert_eq!(compose_scalar_pair('e', '\u{200d}'), None);
        assert_eq!(compose_scalar_pair(' ', '\u{0301}'), None);
        assert_eq!(compose_scalar_pair('e', '\u{05c8}'), None);
    }

    #[test]
    fn composition_profiles_preserve_their_original_row_invalidation_and_attributes() {
        for frost in [false, true] {
            for (mark, accepted) in [('\u{0301}', true), ('\u{200d}', false)] {
                let mut screen = ScreenState::new(1, 3);
                screen.grid.get_mut(0, 1).character = 'e';
                screen.grid.set_cluster_text(0, 1, "e\u{fe0e}").unwrap();
                screen.grid.set_underline_color(0, 1..2, Color::Indexed(3));
                screen.grid.begin_capture_revision(1);
                screen.grid.begin_capture_revision(2);
                screen.cursor_col = 2;
                screen.last_printed_char = Some('e');
                let effect = if frost {
                    screen.compose_frost_legacy_mark(mark)
                } else {
                    screen.compose_combining_mark(mark)
                };
                assert_eq!(effect.is_some(), accepted);
                assert_eq!(
                    screen.grid.get(0, 1).character,
                    if accepted { 'é' } else { 'e' }
                );
                assert_eq!(screen.grid.row_changed_after(0, 1), frost || accepted);
                assert_eq!(
                    screen.grid.cluster_text(0, 1),
                    if frost || accepted {
                        None
                    } else {
                        Some("e\u{fe0e}")
                    }
                );
                assert_eq!(
                    screen.grid.underline_colors(0)[1],
                    if frost {
                        Color::Default
                    } else {
                        Color::Indexed(3)
                    }
                );
                assert_eq!(screen.cursor_col, 2);
                assert!(!screen.pending_wrap);
                assert_eq!(screen.last_printed_char, Some('e'));
            }
        }
    }
}

#[cfg(test)]
mod charset_bank_tests {
    use super::*;
    #[test]
    fn single_shift_consumes_only_gl_graphics_and_locking_preserves_it() {
        let mut screen = ScreenState::new(2, 8);
        screen.designate_charset_bank(2, Charset::DecSpecialGraphics);
        screen.designate_charset_bank(3, Charset::Ascii);
        screen.single_shift(2);
        screen.invoke_charset_bank(3);
        for ch in ['\n', '\u{7f}', 'é', '界', '\u{301}'] {
            assert_eq!(screen.take_graphic_charset(ch), Charset::Ascii);
            assert!(screen.single_shift_pending());
        }
        assert_eq!(screen.take_graphic_charset('q').translate('q'), '─');
        assert!(!screen.single_shift_pending());
        assert_eq!(screen.invoked_charset_bank(), 3);
        assert_eq!(screen.take_graphic_charset('q').translate('q'), 'q');
        screen.single_shift(2);
        assert_eq!(
            screen.take_graphic_charset(' '),
            Charset::DecSpecialGraphics
        );
        assert!(!screen.single_shift_pending());
        screen.invoke_charset_bank(2);
        screen.designate_charset_bank(3, Charset::DecSpecialGraphics);
        assert_eq!(screen.invoked_charset_bank(), 2);
        screen.designate_charset_bank(2, Charset::Ascii);
        assert_eq!(screen.active_charset, Charset::Ascii);
        assert_eq!(screen.invoked_charset_bank(), 2);
    }
    #[test]
    fn cursor_and_alternate_snapshots_restore_all_banks_and_pending_shift() {
        let mut screen = ScreenState::new(2, 8);
        screen.designate_charset_bank(2, Charset::DecSpecialGraphics);
        screen.designate_charset_bank(3, Charset::DecSpecialGraphics);
        screen.invoke_charset_bank(3);
        screen.single_shift(2);
        screen.save_cursor(true);
        screen.reset_charset_banks();
        assert_eq!(screen.restore_cursor(), Some(true));
        assert_eq!(screen.invoked_charset_bank(), 3);
        assert_eq!(screen.single_shift_bank(), Some(2));
        assert_eq!(screen.charset_bank(2), Charset::DecSpecialGraphics);
        assert_eq!(screen.charset_bank(3), Charset::DecSpecialGraphics);
        let protocol = ProtocolState::default();
        assert!(screen
            .enter_alternate_screen(true, false, &protocol)
            .is_some());
        screen.reset_charset_banks();
        assert!(screen.leave_alternate_screen(true).is_some());
        assert_eq!(screen.invoked_charset_bank(), 3);
        assert_eq!(screen.single_shift_bank(), Some(2));
        assert_eq!(screen.charset_bank(2), Charset::DecSpecialGraphics);
        screen.reset_charset_banks();
        assert_eq!(screen.invoked_charset_bank(), 0);
        assert!(!screen.single_shift_pending());
        assert_eq!(screen.charset_bank(2), Charset::Ascii);
        assert_eq!(screen.charset_bank(3), Charset::Ascii);
    }
    #[test]
    fn gr_fill_mapping_is_separate_from_unicode_gl_and_single_shift() {
        let mut screen = ScreenState::new(2, 8);
        assert_eq!(screen.invoked_gr_charset_bank(), 2);
        for value in 160..=255 {
            assert_eq!(screen.translate_fill_character(value), char::from(value));
        }
        screen.designate_charset_bank(1, Charset::DecSpecialGraphics);
        screen.invoke_gr_charset_bank(1);
        assert_eq!(screen.invoked_charset_bank(), 0);
        assert_eq!(screen.translate_fill_character(0xf1), '─');
        assert_eq!(screen.translate_fill_character(0xa0), ' ');
        assert_eq!(screen.translate_fill_character(0xff), ' ');
        assert_eq!(screen.translate_fill_character(0xdf), 'ß');
        assert_eq!(screen.translate_fill_character(0xa3), '£');
        assert_eq!(screen.take_graphic_charset('ñ').translate('ñ'), 'ñ');
        assert_eq!(screen.translate_fill_character(b'q'), 'q');
        screen.single_shift(2); // ASCII single shift does not suppress GR mapping.
        assert_eq!(screen.translate_fill_character(0xf1), '─');
        assert_eq!(screen.single_shift_bank(), Some(2));
        screen.designate_charset_bank(2, Charset::DecSpecialGraphics);
        assert_eq!(screen.translate_fill_character(b'q'), '─');
        assert_eq!(screen.single_shift_bank(), Some(2));
        assert_eq!(screen.take_graphic_charset('q').translate('q'), '─');
        assert!(!screen.single_shift_pending());
        assert_eq!(screen.take_graphic_charset('q').translate('q'), 'q');
        screen.invoke_gr_charset_bank(4);
        assert_eq!(screen.invoked_gr_charset_bank(), 1);
    }
    #[test]
    fn gr_invocation_survives_cursor_and_alternate_snapshots_and_resets() {
        let mut screen = ScreenState::new(2, 8);
        for gr in 0..4 {
            screen.invoke_gr_charset_bank(gr);
            screen.save_cursor(true);
            screen.invoke_gr_charset_bank((gr + 1) % 4);
            screen.restore_cursor();
            assert_eq!(screen.invoked_gr_charset_bank(), gr);
            assert!(screen
                .enter_alternate_screen(true, false, &ProtocolState::default())
                .is_some());
            screen.invoke_gr_charset_bank((gr + 1) % 4);
            assert!(screen.leave_alternate_screen(true).is_some());
            assert_eq!(screen.invoked_gr_charset_bank(), gr);
        }
        screen.reset_charset_banks();
        assert_eq!(screen.invoked_gr_charset_bank(), 2);
    }
    #[test]
    fn latin1_designation_preserves_identity_and_retires_on_94_redesignation() {
        let mut screen = ScreenState::new(2, 8);
        for index in 0..4 {
            screen.designate_latin1(index);
            assert!(screen.charset_is_latin1(index));
            assert_eq!(screen.charset_bank(index), Charset::Ascii);
            screen.invoke_charset_bank(index);
            assert_eq!(screen.take_graphic_charset('q').translate('q'), 'q');
            screen.invoke_gr_charset_bank(index);
            for value in [0xa0, 0xa3, 0xf1, 0xff] {
                assert_eq!(screen.translate_fill_character(value), char::from(value));
            }
            screen.designate_charset_bank(index, Charset::DecSpecialGraphics);
            assert!(!screen.charset_is_latin1(index));
            screen.designate_latin1(index);
        }
        screen.designate_charset(false, Charset::Ascii);
        screen.designate_charset(true, Charset::Ascii);
        assert!(!screen.charset_is_latin1(0));
        assert!(!screen.charset_is_latin1(1));
        screen.designate_latin1(0);
        screen.g0_charset = Charset::DecSpecialGraphics;
        assert!(!screen.charset_is_latin1(0));
        screen.designate_latin1(9);
        assert!(!screen.charset_is_latin1(9));
    }
    #[test]
    fn latin1_designation_snapshots_and_reset_preserve_private_wire_state() {
        let mut screen = ScreenState::new(2, 8);
        for index in 0..4 {
            screen.designate_latin1(index);
        }
        screen.invoke_charset_bank(1);
        screen.invoke_gr_charset_bank(3);
        screen.single_shift(2);
        screen.save_cursor(true);
        screen.reset_charset_banks();
        screen.restore_cursor();
        for index in 0..4 {
            assert!(screen.charset_is_latin1(index));
        }
        assert_eq!(screen.invoked_charset_bank(), 1);
        assert_eq!(screen.invoked_gr_charset_bank(), 3);
        assert_eq!(screen.single_shift_bank(), Some(2));
        screen.enter_alternate_screen(true, false, &ProtocolState::default());
        screen.reset_charset_banks();
        screen.leave_alternate_screen(true);
        for index in 0..4 {
            assert!(screen.charset_is_latin1(index));
        }
        screen.reset_charset_banks();
        for index in 0..4 {
            assert!(!screen.charset_is_latin1(index));
        }
    }
    #[test]
    fn unsaved_cursor_restore_resets_only_drawing_state_and_keeps_decawm() {
        for autowrap in [false, true] {
            let mut screen = ScreenState::new(3, 8);
            let mut protocol = ProtocolState::default();
            if autowrap {
                protocol.modes_mut().insert(7);
            }
            protocol.modes_mut().insert(25);
            screen.cursor_row = 2;
            screen.cursor_col = 7;
            screen.pending_wrap = true;
            screen.current_fg = Color::Red;
            screen.current_bg = Color::Blue;
            screen.current_flags.set_bold(true);
            screen.current_flags.set_protected(true);
            screen.current_hyperlink = HyperlinkId::from_raw(4);
            screen.origin_mode = true;
            screen.insert_mode = true;
            screen.scroll_region_top = 1;
            screen.scroll_region_bottom = 2;
            screen.tab_stops[3] = true;
            screen.designate_charset_bank(0, Charset::DecSpecialGraphics);
            screen.designate_latin1(1);
            screen.designate_latin1(2);
            screen.designate_charset_bank(3, Charset::DecSpecialGraphics);
            screen.invoke_charset_bank(3);
            screen.invoke_gr_charset_bank(1);
            screen.single_shift(2);
            screen.grid.get_mut(1, 2).character = 'X';
            screen.grid.row_wrapped[1] = true;
            let cells = screen.grid.to_vec();
            let tabs = screen.tab_stops.clone();
            let ids: Vec<_> = (0..3).map(|r| screen.grid.row_id(r)).collect();
            screen.restore_cursor_state(&mut protocol);
            assert_eq!(
                (
                    screen.cursor_row,
                    screen.cursor_col,
                    screen.origin_mode,
                    screen.pending_wrap
                ),
                (0, 0, false, false)
            );
            assert_eq!(
                (screen.current_fg, screen.current_bg, screen.current_flags),
                (Color::Default, Color::Default, StyleFlags::default())
            );
            for index in 0..4 {
                assert_eq!(screen.charset_bank(index), Charset::Ascii);
                assert!(!screen.charset_is_latin1(index));
            }
            assert_eq!(screen.invoked_charset_bank(), 0);
            assert_eq!(screen.invoked_gr_charset_bank(), 2);
            assert!(!screen.single_shift_pending());
            assert_eq!(screen.grid.to_vec(), cells);
            assert_eq!(screen.tab_stops, tabs);
            assert_eq!(
                (0..3).map(|r| screen.grid.row_id(r)).collect::<Vec<_>>(),
                ids
            );
            assert!(
                screen.grid.row_wrapped[1] && screen.insert_mode && protocol.modes().contains(&25)
            );
            assert_eq!(protocol.modes().contains(&7), autowrap);
            assert_eq!(
                (screen.scroll_region_top, screen.scroll_region_bottom),
                (1, 2)
            );
            assert_eq!(screen.current_hyperlink, HyperlinkId::from_raw(4));
            assert!(screen.saved_state.is_none());
        }
    }
    #[test]
    fn reverse_wrap_matches_independent_physical_step_reference() {
        let mut protocol = ProtocolState::default();
        protocol.modes_mut().insert(7);
        protocol.modes_mut().insert(45);
        for wrapped in 0..8 {
            for start_row in 0..3 {
                for start_col in 0..4 {
                    for pending in [false, true] {
                        for count in 1..=20 {
                            let mut screen = ScreenState::new(3, 4);
                            for (row, row_wrapped) in screen.grid.row_wrapped.iter_mut().enumerate()
                            {
                                *row_wrapped = wrapped & (1 << row) != 0;
                            }
                            screen.cursor_row = start_row;
                            screen.cursor_col = start_col;
                            screen.pending_wrap = pending;
                            screen.scroll_region_top = 1;
                            screen.scroll_region_bottom = 2;
                            let (mut row, mut col) = (start_row, start_col);
                            let mut pending = pending;
                            for _ in 0..count {
                                if pending {
                                    pending = false;
                                } else if col > 0 {
                                    col -= 1;
                                } else if row > 0 && wrapped & (1 << (row - 1)) != 0 {
                                    row -= 1;
                                    col = 3;
                                }
                            }
                            screen.move_cursor_backward_with_wrap(count, &protocol);
                            assert_eq!(
                                (screen.cursor_row, screen.cursor_col, screen.pending_wrap),
                                (row, col, false)
                            );
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn reverse_wrap_preserves_legacy_off_policy_and_never_changes_row_contents() {
        let mut protocol = ProtocolState::default();
        let mut screen = ScreenState::new(3, 4);
        screen.grid.row_wrapped[0] = true;
        screen.grid.get_mut(0, 1).flags.set_wide(true);
        screen.grid.get_mut(0, 2).flags.set_wide_continuation(true);
        screen.cursor_row = 1;
        screen.cursor_col = 0;
        screen.move_cursor_backward_with_wrap(1, &protocol);
        assert_eq!((screen.cursor_row, screen.cursor_col), (1, 0));
        protocol.modes_mut().insert(45);
        screen.move_cursor_backward_with_wrap(1, &protocol);
        assert_eq!((screen.cursor_row, screen.cursor_col), (1, 0));
        protocol.modes_mut().insert(7);
        screen.scroll_region_top = 1;
        screen.scroll_region_bottom = 2;
        let cells = screen.grid.to_vec();
        let ids: Vec<_> = (0..3).map(|r| screen.grid.row_id(r)).collect();
        screen.move_cursor_backward_with_wrap(1, &protocol);
        assert_eq!((screen.cursor_row, screen.cursor_col), (0, 3)); // Soft wrap crosses vertical margin.
        screen.move_cursor_backward_with_wrap(1, &protocol);
        assert_eq!(screen.cursor_col, 2); // Physical continuation column is not normalized.
        screen.move_cursor_backward_with_wrap(usize::MAX, &protocol);
        assert_eq!((screen.cursor_row, screen.cursor_col), (0, 0));
        assert_eq!(screen.grid.to_vec(), cells);
        assert!(screen.grid.row_wrapped[0]);
        assert_eq!(
            (0..3).map(|r| screen.grid.row_id(r)).collect::<Vec<_>>(),
            ids
        );
        protocol.modes_mut().remove(&45);
        screen.cursor_col = 3;
        screen.pending_wrap = true;
        screen.move_cursor_backward_with_wrap(1, &protocol);
        assert_eq!((screen.cursor_col, screen.pending_wrap), (2, false));
    }
    #[test]
    fn selective_erasure_protects_valid_wide_pairs_from_either_half() {
        for protected_continuation in [false, true] {
            for requested in [0..1, 1..2, 0..2] {
                let mut screen = ScreenState::new(1, 5);
                screen.current_flags.set_protected(true);
                screen.write_frost_legacy_char_in_row('界', 2, true);
                assert!(screen.grid.get(0, 0).flags.protected());
                assert!(!screen.grid.get(0, 1).flags.protected());
                if protected_continuation {
                    screen.grid.get_mut(0, 0).flags.set_protected(false);
                    screen.grid.get_mut(0, 1).flags.set_protected(true);
                }
                screen.current_flags.set_protected(false);
                screen.pending_wrap = true;
                let before = screen.grid.to_vec();
                assert!(screen
                    .erase_span(0, requested.start, requested.end, true)
                    .is_empty());
                assert_eq!(screen.grid.to_vec(), before);
                assert!(screen.pending_wrap);
                let mutations = screen.erase_span(0, requested.start, requested.end, false);
                assert_eq!(mutations.len(), 1);
                assert_eq!(screen.grid.get(0, 0).character, ' ');
                assert_eq!(screen.grid.get(0, 1).character, ' ');
            }
        }
    }
}

#[cfg(test)]
mod compact_archive_policy_tests {
    use super::*;

    #[test]
    fn native_screen_capture_stays_byte_identical_while_hosted_capture_compacts_style() {
        let mut screen = ScreenState::new(2, 80);
        for col in 0..80 {
            let cell = screen.grid.get_mut(0, col);
            cell.character = char::from(b'a' + (col % 26) as u8);
            cell.foreground = Color::Indexed(47);
            cell.flags.set_blink(true);
        }
        let expected = screen.grid.archive_row(0, false, &mut Vec::new());
        let native = screen.capture_archive_row(0, false);
        match (native.content(), expected.content()) {
            (
                crate::grid::ScrollbackContent::Encoded(actual),
                crate::grid::ScrollbackContent::Encoded(expected),
            ) => assert_eq!(actual, expected),
            _ => panic!("styled native row must retain the encoded byte path"),
        }
        screen.enable_compact_archives();
        let hosted = screen.capture_archive_row(0, false);
        assert_eq!(hosted.decompress(), native.decompress());
        assert_eq!(hosted.raw_row_id(), native.raw_row_id());
        assert_eq!(hosted.is_wrapped, native.is_wrapped);
        assert!(hosted.search_encoded_bytes() < native.search_encoded_bytes());
    }
}

#[cfg(test)]
mod hosted_pending_tab_tests {
    use super::*;

    #[test]
    fn ht_marks_only_skipped_spaces_preserving_inverse_and_native_motion_policy() {
        let mut hosted = ScreenState::new_hosted(3, 8, 256);
        hosted.grid.track_printed_spaces = true;
        hosted.current_flags.set_inverse(true);
        for ch in "A      H".chars() {
            hosted.write_hosted_char_in_row(ch, 1, true);
        }
        hosted.tab_backward(1);
        hosted.tab_forward(1);
        assert!(hosted.pending_wrap);
        assert!(hosted.grid[0].iter().all(|cell| !cell.flags.tab_padding()));
        hosted.tab_backward(1);
        hosted.horizontal_tab();
        assert!(hosted.pending_wrap);
        for (column, cell) in hosted.grid[0].iter().enumerate() {
            assert!(cell.flags.inverse());
            assert_eq!(cell.flags.tab_padding(), (1..7).contains(&column));
        }
        for backward in [false, true] {
            let mut native = ScreenState::new(3, 8);
            native.cursor_col = 7;
            native.pending_wrap = true;
            if backward {
                native.tab_backward(1);
            } else {
                native.tab_forward(1);
            }
            assert!(!native.pending_wrap);
        }
        let mut native = ScreenState::new(3, 8);
        native.cursor_col = 7;
        native.pending_wrap = true;
        native.horizontal_tab();
        assert!(!native.pending_wrap);
    }
}

#[cfg(test)]
#[test]
fn native_classic_reverse_wrap_keeps_legacy_margin_and_pending_steps() {
    let mut protocol = ProtocolState::default();
    protocol.modes_mut().insert(7);
    protocol.modes_mut().insert(45);
    let mut screen = ScreenState::new(5, 8);
    screen.set_horizontal_margin_mode(true);
    assert!(screen.set_horizontal_margins(3, 6));
    screen.set_scroll_region(2, 4);
    screen.grid.row_wrapped[1] = true;
    screen.cursor_row = 2;
    screen.cursor_col = 2;
    screen.move_cursor_backward_with_wrap(1, &protocol);
    assert_eq!((screen.cursor_row, screen.cursor_col), (2, 2));

    screen.cursor_col = 5;
    screen.pending_wrap = true;
    screen.move_cursor_backward_with_wrap(2, &protocol);
    assert_eq!((screen.cursor_row, screen.cursor_col), (2, 4));
    assert!(!screen.pending_wrap);
}

#[cfg(test)]
#[test]
fn native_extended_reverse_wrap_keeps_legacy_row_and_pending_counts() {
    let mut protocol = ProtocolState::default();
    protocol.modes_mut().insert(7);
    protocol.modes_mut().insert(1045);
    let mut screen = ScreenState::new(4, 8);
    screen.cursor_row = 1;
    screen.move_cursor_backward_with_wrap(1, &protocol);
    assert_eq!((screen.cursor_row, screen.cursor_col), (0, 7));

    screen.cursor_row = 1;
    screen.pending_wrap = true;
    screen.move_cursor_backward_with_wrap(2, &protocol);
    assert_eq!((screen.cursor_row, screen.cursor_col), (1, 6));
    assert!(!screen.pending_wrap);
}

#[cfg(test)]
mod native_wide_cursor_handoff_tests {
    use super::*;

    #[test]
    fn native_motion_paths_keep_their_original_wide_lead_coordinates() {
        let make = || {
            let mut screen = ScreenState::new(4, 8);
            screen.set_cursor_position(2, 7);
            screen.write_char_in_row('界', 2, true);
            screen
        };
        let mut down = make();
        down.move_cursor_down(1);
        assert_eq!(
            (down.cursor_row, down.cursor_col, down.pending_wrap),
            (2, 6, false)
        );
        let mut linefeed = make();
        linefeed.vertical_motion(VerticalMotion::LineFeed, false, || RawRowId::UNTRACKED);
        assert_eq!(
            (
                linefeed.cursor_row,
                linefeed.cursor_col,
                linefeed.pending_wrap
            ),
            (2, 6, false)
        );
        let mut back = make();
        let protocol = ProtocolState::default();
        back.move_cursor_backward_with_wrap(1, &protocol);
        assert_eq!(
            (back.cursor_row, back.cursor_col, back.pending_wrap),
            (1, 5, false)
        );
    }
}

#[cfg(test)]
#[test]
fn native_ich_margin_noop_retains_its_original_cursor_latch() {
    let mut screen = ScreenState::new(4, 8);
    screen.set_horizontal_margin_mode(true);
    assert!(screen.set_horizontal_margins(3, 6));
    screen.cursor_col = 7;
    screen.pending_wrap = true;
    assert!(screen.insert_characters(1).is_none());
    assert_eq!(screen.cursor_col, 7);
    assert!(screen.pending_wrap);
}

#[cfg(test)]
#[test]
fn frost_alternate_resize_retires_a_wrap_from_reset_write_bounds() {
    for cols in [6, 8, 10] {
        for left in [1, 3] {
            let mut screen = ScreenState::new_frost_legacy(4, 8);
            screen.enter_alternate_screen(true, true, &ProtocolState::default());
            screen.set_horizontal_margin_mode(true);
            assert!(screen.set_horizontal_margins(left, 6));
            screen.cursor_row = 3;
            screen.cursor_col = left - 1;
            screen
                .write_frost_legacy_ascii_in_row(&b"ABCDEF"[left - 1..], true)
                .unwrap();
            assert!(screen.pending_wrap);

            let change = screen.resize_frost_legacy_with_alternate_cursor_gravity(2, cols);
            assert_eq!(change.discarded_alternate_top, 2);
            assert_eq!((screen.cursor_row, screen.cursor_col), (1, 5));
            assert_eq!(screen.grid[1][5].character, 'F');
            assert_eq!(screen.write_columns_for(screen.cursor_col), 0..cols);
            assert!(!screen.pending_wrap);
        }
    }
}

#[cfg(test)]
#[test]
fn alternate_resize_discards_rows_without_compression_or_identity_replacement() {
    let mut screen = ScreenState::new_hosted(4, 8, 8);
    screen.use_alt_buffer = true;
    for index in 0..4 {
        screen.grid.row_ids_mut()[index] = RawRowId::new(index as u64 + 1);
        screen.alt_grid.row_ids_mut()[index] = RawRowId::new(index as u64 + 101);
        for cell in screen.grid[index].iter_mut() {
            cell.character = char::from(b'A' + index as u8);
        }
    }
    screen.cursor_row = 1;
    screen.save_cursor(true);
    screen.cursor_row = 3;
    screen.cursor_col = 7;
    screen.pending_wrap = true;
    let mut allocations = 0;
    let change = screen
        .resize_alternate_discarding_top(2, 8, 2, || {
            allocations += 1;
            RawRowId::UNTRACKED
        })
        .unwrap();
    assert!(change.transferred.is_empty());
    assert_eq!(allocations, 0);
    assert_eq!(screen.grid.row_ids(), &[RawRowId::new(3), RawRowId::new(4)]);
    assert_eq!(
        screen.alt_grid.row_ids(),
        &[RawRowId::new(101), RawRowId::new(102)]
    );
    assert_eq!(screen.grid[0][0].character, 'C');
    assert_eq!(screen.grid[1][0].character, 'D');
    assert_eq!(screen.saved_state.as_ref().unwrap().row, 1);
    assert_eq!(screen.cursor_row, 1);
    assert!(screen.pending_wrap);
}

#[cfg(test)]
#[test]
fn hosted_vertical_motion_matches_shared_motion_with_and_without_capture() {
    for (motion, capture, top, bottom, row, col, partial, pending) in [
        (VerticalMotion::LineFeed, false, 0, 3, 3, 3, false, false),
        (VerticalMotion::LineFeed, true, 0, 3, 3, 6, false, true),
        (VerticalMotion::LineFeed, false, 1, 2, 2, 3, false, false),
        (VerticalMotion::LineFeed, false, 1, 2, 3, 3, false, false),
        (VerticalMotion::LineFeed, false, 1, 2, 0, 3, false, false),
        (VerticalMotion::LineFeed, false, 1, 3, 2, 0, true, false),
        (VerticalMotion::LineFeed, false, 0, 3, 2, 6, false, true),
        (VerticalMotion::ReverseIndex, true, 0, 3, 0, 6, false, true),
        (VerticalMotion::ReverseIndex, false, 1, 2, 1, 2, true, false),
        (VerticalMotion::LineFeed, false, 0, 3, 3, 4, true, false),
        (VerticalMotion::LineFeed, false, 0, 3, 3, 0, true, false),
        (VerticalMotion::Wrap, false, 0, 3, 3, 6, false, true),
        (VerticalMotion::Wrap, true, 0, 3, 3, 6, false, true),
        (VerticalMotion::Wrap, false, 1, 2, 2, 6, true, true),
    ] {
        let make = || {
            let mut screen = ScreenState::new_hosted(4, 8, 8);
            screen.enable_compact_archives();
            for index in 0..4 {
                screen.grid.row_ids_mut()[index] = RawRowId::new(index as u64 + 1);
                for cell in &mut screen.grid[index] {
                    cell.character = char::from(b'A' + index as u8);
                }
            }
            screen.grid.row_wrapped[1] = true;
            screen.cursor_row = row;
            screen.cursor_col = 6;
            screen.write_hosted_char_in_row('界', 2, true);
            if partial {
                screen.set_horizontal_margin_mode(true);
                assert!(screen.set_horizontal_margins(2, 7));
            }
            screen.grid.begin_capture_revision(8);
            screen.grid.set_frame_base_revision(4);
            screen.scroll_region_top = top;
            screen.scroll_region_bottom = bottom;
            screen.current_fg = Color::Indexed(37);
            screen.current_bg = Color::Rgb(1, 2, 3);
            screen.cursor_row = row;
            screen.cursor_col = col;
            screen.pending_wrap = pending;
            screen
        };
        let (mut ordinary, mut hosted) = (make(), make());
        let (mut ordinary_ids, mut hosted_ids) = (0, 0);
        let old = ordinary.vertical_motion(motion, capture, || {
            ordinary_ids += 1;
            RawRowId::new(100 + ordinary_ids)
        });
        let new =
            if motion == VerticalMotion::LineFeed && hosted.try_hosted_line_feed_without_scroll() {
                None
            } else {
                hosted.hosted_vertical_motion(motion, capture, || {
                    hosted_ids += 1;
                    RawRowId::new(100 + hosted_ids)
                })
            };
        let archive = |effect: Option<RegionMutation>| {
            effect
                .into_iter()
                .flat_map(|effect| effect.removed)
                .filter_map(|row| row.captured)
                .collect::<Vec<_>>()
        };
        let old = archive(old.region);
        assert_eq!(usize::from(new.is_some()), old.len());
        if let (Some(new), [old]) = (new, old.as_slice()) {
            assert_eq!(new.raw_row_id(), old.raw_row_id());
            assert_eq!(new.is_wrapped, old.is_wrapped);
            assert_eq!(new.synthetic_margin_gap(), old.synthetic_margin_gap());
            assert_eq!(new.reflow_content_len(), old.reflow_content_len());
            assert_eq!(new.retained_bytes(), old.retained_bytes());
            assert_eq!(new.decompress(), old.decompress());
        }
        assert_eq!(hosted_ids, ordinary_ids);
        assert_eq!(
            (hosted.cursor_row, hosted.cursor_col),
            (ordinary.cursor_row, ordinary.cursor_col)
        );
        assert_eq!(hosted.pending_wrap, ordinary.pending_wrap);
        assert_eq!(hosted.grid.row_ids(), ordinary.grid.row_ids());
        assert_eq!(hosted.grid.row_wrapped, ordinary.grid.row_wrapped);
        assert_eq!(
            hosted.grid.scroll_origins(4),
            ordinary.grid.scroll_origins(4)
        );
        assert!(hosted.grid.iter().eq(ordinary.grid.iter()));
    }
}

#[cfg(test)]
mod frost_text_resize_tests {
    use super::*;
    use crate::{native_rich_text::NativeRichRow, terminal::Terminal};

    fn decorate(s: &mut ScreenState, row: usize) {
        s.cursor_row = row;
        s.cursor_col = 0;
        s.write_frost_legacy_char_in_row('e', 1, true);
        s.write_frost_legacy_char_in_row('👩', 2, true);
        s.grid.set_cluster_text(row, 0, "e\u{301}").unwrap();
        s.grid.set_cluster_text(row, 1, "👩\u{200d}💻").unwrap();
    }

    #[test]
    fn surviving_heads_and_transferred_rows_keep_text_only_on_opt_in() {
        for rich in [false, true] {
            for (rows, cols) in [(3, 8), (2, 6), (4, 12)] {
                let mut s = ScreenState::new_frost_legacy(3, 8);
                s.current_flags.set_blink(true);
                let ids = s.grid.row_ids().to_vec();
                for row in 0..3 {
                    decorate(&mut s, row);
                    s.grid.set_underline_color(row, 0..2, Color::Red);
                }
                let change = if rich {
                    s.resize_frost_rich_text_with_alternate_cursor_gravity(rows, cols)
                } else {
                    s.resize_frost_legacy_with_alternate_cursor_gravity(rows, cols)
                };
                let moved = 3usize.saturating_sub(rows);
                assert_eq!(change.geometry.transferred.len(), moved);
                if let Some(line) = change.geometry.transferred.first() {
                    assert_eq!(line.raw_row_id(), ids[0]);
                    assert_eq!(line.decompress().len(), 8);
                    assert!(line.decompress()[0].flags.blink());
                    assert!(line.underline_color_runs().is_empty());
                    assert_eq!(
                        NativeRichRow::retained_cluster(line, 1),
                        rich.then_some("👩\u{200d}💻")
                    );
                }
                for (row, id) in ids[moved..].iter().enumerate() {
                    assert_eq!(s.grid.row_id(row), *id);
                    assert!(s.grid.underline_colors(row).is_empty());
                    assert_eq!(s.grid.cluster_text(row, 0), rich.then_some("e\u{301}"));
                    assert_eq!(s.grid.cluster_text(row, 1), rich.then_some("👩\u{200d}💻"));
                }
            }
        }
    }

    #[test]
    fn removed_images_and_clipped_or_orphaned_pairs_never_reappear() {
        let mut t = Terminal::new(1, 8).unwrap();
        let image = t.prepare_inline_image((0, 0), 1, 1, false).unwrap();
        t.place_inline_image(image).unwrap();
        let frame = t.frame().unwrap();
        let image = frame
            .row_annotations(0)
            .unwrap()
            .image_at(0)
            .unwrap()
            .clone();
        let mut s = ScreenState::new_frost_legacy(2, 8);
        decorate(&mut s, 0);
        s.grid.set_image(0, 4, image);
        s.grid.get_mut(1, 0).flags.set_wide_continuation(true);
        s.grid.set_cluster_text(1, 0, "e\u{301}").unwrap();
        let held = s.grid.row_annotations(0).unwrap().clone();
        s.resize_frost_rich_text_with_alternate_cursor_gravity(2, 8);
        assert!(s.grid.row_annotations(0).unwrap().image_at(4).is_none());
        assert_eq!(s.grid.cluster_text(0, 1), Some("👩\u{200d}💻"));
        assert!(s.grid.row_annotations(1).is_none());
        s.resize_frost_rich_text_with_alternate_cursor_gravity(2, 2);
        s.resize_frost_rich_text_with_alternate_cursor_gravity(2, 8);
        assert_eq!(s.grid.cluster_text(0, 0), Some("e\u{301}"));
        assert_eq!(s.grid.cluster_text(0, 1), None);
        assert_eq!(s.grid[0][1], TerminalCell::default());
        assert_eq!(held.text(1), Some("👩\u{200d}💻"));
        assert!(held.image_at(4).is_some());
    }

    #[test]
    fn alternate_resize_separates_primary_and_retained_alternate_text() {
        let mut s = ScreenState::new_frost_legacy(3, 8);
        decorate(&mut s, 0);
        let primary = s.grid.row_id(0);
        s.enter_alternate_screen(true, true, &ProtocolState::default())
            .unwrap();
        decorate(&mut s, 2);
        s.grid.set_cluster_text(2, 0, "e\u{308}").unwrap();
        let alternate = s.grid.row_id(2);
        let change = s.resize_frost_rich_text_with_alternate_cursor_gravity(2, 6);
        assert!(change.geometry.transferred.is_empty());
        assert_eq!(change.discarded_alternate_top, 1);
        assert_eq!(s.grid.row_id(1), alternate);
        assert_eq!(s.grid.cluster_text(1, 0), Some("e\u{308}"));
        s.leave_alternate_screen(true).unwrap();
        assert_eq!(s.grid.row_id(0), primary);
        assert_eq!(s.grid.cluster_text(0, 0), Some("e\u{301}"));
    }

    #[test]
    fn decorated_space_below_cursor_is_content_when_choosing_blank_rows() {
        let mut s = ScreenState::new_frost_legacy(3, 8);
        s.cursor_row = 1;
        s.grid.set_cluster_text(2, 0, " \u{301}").unwrap();
        let change = s.resize_frost_rich_text_with_alternate_cursor_gravity(2, 8);
        assert_eq!(change.geometry.transferred.len(), 1);
        assert_eq!(s.grid.cluster_text(1, 0), Some(" \u{301}"));
    }
}
