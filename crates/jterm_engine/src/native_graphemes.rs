//! Rich-grapheme admission and font selection for native consumers.
//!
//! This does not change NativeTerminal's scalar/NFC profile. A consumer
//! must opt in before scalar dispatch, supply its VT-owner incarnation, and
//! invalidate on every non-graphic boundary (including REP,
//! charset/control changes, reset, resize and alternate-screen transitions).
//! ASCII batching must inspect the prior head and reanchor its completed last
//! scalar; a feed boundary never ends a cluster. Frost UTF-8 decoder Boundary
//! notifications also do not end a cluster (its native dispatcher ignores them).
//! Only width-preserving extensions can be committed here. Width changes need
//! the hosted profile's reversible placement/history contract, not cursor edits.
//! Native archive, copy, selection and renderer adapters remain unchanged; live
//! sidecar admission alone does not make any native frontend cluster-aware.
pub(crate) mod early_wrap;
use crate::{
    graphemes,
    graphic_write::GraphicProfile,
    row_annotations::ClusterText,
    screen::{RowMutation, ScreenState},
    RawRowId, TerminalCell,
};
use smallvec::SmallVec;
use std::{num::NonZeroU64, sync::Arc};
use unicode_width::UnicodeWidthChar;

pub const MAX_NATIVE_GRAPHEME_BYTES: usize = graphemes::MAX_CLUSTER_BYTES;

/// Whether a native renderer should try a color emoji font before text
/// fallback for this cell. `cluster` is the original, already segmented text
/// for a single head. `wide` is its committed two-cell span. Font selection
/// never changes that span or consumes a selector in an adjacent cell.
#[inline]
pub fn prefers_emoji_font(head: char, cluster: Option<&str>, wide: bool) -> bool {
    if head.is_ascii() {
        return matches!(head, '#' | '*' | '0'..='9')
            && cluster.is_some_and(|s| s.contains('\u{20e3}') && !s.contains('\u{fe0e}'));
    }
    if cluster.is_some_and(|s| s.contains('\u{fe0e}')) {
        return false;
    }
    if matches!(head, '\u{1f1e6}'..='\u{1f1ff}') {
        return cluster
            .is_some_and(|s| matches!(s.chars().nth(1), Some('\u{1f1e6}'..='\u{1f1ff}')));
    }
    if !(wide || cluster.is_some_and(|s| s.contains('\u{fe0f}')))
        || graphemes::is_fixed_wide_ideograph(head)
    {
        return false;
    }
    graphemes::is_fixed_wide_emoticon(head)
        || matches!(head, '\u{1f3fb}'..='\u{1f3ff}')
        || graphemes::is_emoji_pictograph(head)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeedReport {
    pub unsupported: usize,
    pub needs_placement: usize,
    pub scope_exhausted: bool,
}

/// Result of an explicitly selected native rich scalar transaction. Neither
/// the ordinary native scanner nor its scalar/NFC entrypoints call this route.
#[must_use = "handle NeedsPlacement explicitly; it is not a completed rich write"]
#[derive(Clone, Debug)]
pub enum WriteOutcome {
    Scalar,
    Extended,
    NeedsPlacement(Extension),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WidthChange {
    Unchanged,
    Grow,
    Contract,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdmissionError {
    StaleAnchor,
    InvalidWrite,
    ClusterBudget,
    AnnotationBudget,
    PlacementRequired,
    Exhausted,
    /// The host changed VT state during a committed late wrap. Never restore
    /// a source checkpoint across this boundary.
    InterruptedAfterWrap,
}

/// A proposal is not a write. A consumer must not silently scalar-write a
/// rejected continuation: the hosted budget/placement policy consumes it.
#[derive(Clone, Debug)]
pub enum Admission {
    Scalar,
    Extension(Extension),
    Rejected(AdmissionError),
}
#[derive(Clone, Debug)]
pub struct Extension {
    generation: u64,
    scope: NonZeroU64,
    row_id: RawRowId,
    row: usize,
    column: usize,
    previous: AnchorText,
    text: ClusterText,
    width: usize,
    change: WidthChange,
}
impl Extension {
    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn width(&self) -> usize {
        self.width
    }
    pub fn width_change(&self) -> WidthChange {
        self.change
    }
}

// Scalar proposals need the original character for stale-proposal checks,
// but only a committed multi-scalar cluster has a grid text annotation.
#[derive(Clone, Debug, PartialEq, Eq)]
enum AnchorText {
    Scalar(char),
    Cluster(ClusterText),
}

impl AnchorText {
    fn with_suffix<'a>(
        &self,
        next: char,
        bytes: &'a mut [u8; MAX_NATIVE_GRAPHEME_BYTES + 4],
    ) -> &'a str {
        let len = match self {
            Self::Scalar(base) => base.encode_utf8(bytes).len(),
            Self::Cluster(text) => {
                bytes[..text.len()].copy_from_slice(text.as_bytes());
                text.len()
            }
        };
        let end = len + next.encode_utf8(&mut bytes[len..]).len();
        std::str::from_utf8(&bytes[..end]).expect("original head and scalar")
    }

    fn extension<'a>(
        &self,
        scalars: &mut graphemes::ScalarCache,
        next: char,
        bytes: &'a mut [u8; MAX_NATIVE_GRAPHEME_BYTES + 4],
    ) -> Option<&'a str> {
        match self {
            // The pinned Unicode tables break between two plain Han
            // ideographs. Clusters still need their full left context.
            Self::Scalar(base)
                if graphemes::is_fixed_wide_ideograph(*base)
                    && graphemes::is_fixed_wide_ideograph(next) =>
            {
                None
            }
            Self::Scalar(base) => scalars.scalar_extension(*base, next, bytes),
            Self::Cluster(text) => graphemes::extension(text, next, bytes),
        }
    }
}

struct Anchor {
    scope: NonZeroU64,
    row: usize,
    column: usize,
    row_id: RawRowId,
    grid_revision: u64,
    size: (usize, usize),
    alternate: bool,
    wrapped: bool,
    insert_mode: bool,
    columns: std::ops::Range<usize>,
    cursor: (usize, usize, bool),
    cells: SmallVec<[TerminalCell; 2]>,
    text: AnchorText,
}
impl Anchor {
    fn valid(&self, scope: NonZeroU64, screen: &ScreenState) -> bool {
        self.scope == scope
            && self.alternate == screen.use_alt_buffer
            && screen.grid.row_wrapped.get(self.row) == Some(&self.wrapped)
            && self.insert_mode == screen.insert_mode
            && self.columns == screen.write_columns_for(self.column)
            && self.size == (screen.grid.rows(), screen.grid.cols())
            && self.grid_revision == screen.grid.identity_revision()
            && screen.grid.raw_row_id(self.row) == Some(self.row_id)
            && self.cursor == (screen.cursor_row, screen.cursor_col, screen.pending_wrap)
            && screen
                .grid
                .row_slice(self.row)
                .and_then(|r| r.get(self.column..self.column + self.cells.len()))
                == Some(self.cells.as_slice())
            && screen.grid.cluster_text(self.row, self.column)
                == match &self.text {
                    AnchorText::Scalar(_) => None,
                    AnchorText::Cluster(text) => Some(text.as_ref()),
                }
    }
}

/// Keep one active physical head. Incarnations must not alias across VT owners;
/// row IDs alone are insufficient because Ember's allocator is session-local.
/// A retained proposal is rejected after any observed write or invalidation.
#[derive(Default)]
pub struct NativeGraphemeInput {
    scalar_widths: bool,
    generation: u64,
    active: Option<Anchor>,
    scalars: Box<graphemes::ScalarCache>,
    provisional: Option<Provisional>,
    contraction: Option<Contraction>,
    pub(crate) early_wrap: Option<Box<early_wrap::EarlyWrap>>,
    nowrap: Option<NowrapGrowth>,
}
pub(crate) struct Contraction {
    scope: NonZeroU64,
    row: usize,
    column: usize,
    footprint: crate::grid::PrintCheckpoint,
    frost_after: Option<crate::grid::PrintCheckpoint>,
}
pub(crate) struct NowrapGrowth {
    scope: NonZeroU64,
    row: usize,
    column: usize,
    footprint: crate::grid::PrintCheckpoint,
    left: TerminalCell,
    annotations_after: Option<Arc<crate::row_annotations::RowAnnotations>>,
    underline_after: [crate::Color; 2],
    frost_after: Option<crate::grid::PrintCheckpoint>,
}
pub(crate) struct Provisional {
    scope: NonZeroU64,
    row: usize,
    column: usize,
    footprint: crate::grid::PrintCheckpoint,
    neighbor: Option<TerminalCell>,
    annotations_after: Option<Arc<crate::row_annotations::RowAnnotations>>,
    underline_after: Option<[crate::Color; 2]>,
    frost_edge_after: Option<crate::grid::PrintCheckpoint>,
}
impl NativeGraphemeInput {
    /// Keep original zero-width suffixes on their physical head, but advance
    /// independently for each spacing scalar. Native hosts retain their own
    /// screen, history and control policies. Set once before PTY dispatch.
    pub fn vte_widths() -> Self {
        Self {
            scalar_widths: true,
            ..Self::default()
        }
    }

    pub(crate) fn checkpoint_frost_growth(
        &mut self,
        scope: NonZeroU64,
        screen: &ScreenState,
        ch: char,
        width: usize,
        allow_edge: bool,
    ) -> Option<Provisional> {
        let column = screen.cursor_col;
        let head = screen.grid.get(screen.cursor_row, column);
        if head.flags.wide() || head.flags.wide_continuation() {
            return None;
        }
        if column + 2 > screen.write_columns_for(column).end {
            if allow_edge {
                return self.checkpoint_growth(scope, screen, ch, width);
            }
            return None;
        }
        // Frost admits only untouched neighbors, including after a host wrap.
        let neighbor = screen.grid.get(screen.cursor_row, column + 1);
        if neighbor.character != ' '
            || neighbor.is_written_space()
            || neighbor.flags.wide()
            || neighbor.flags.wide_continuation()
        {
            return None;
        }
        self.checkpoint_growth(scope, screen, ch, width)
    }

    pub(crate) fn checkpoint_growth(
        &mut self,
        scope: NonZeroU64,
        screen: &ScreenState,
        ch: char,
        width: usize,
    ) -> Option<Provisional> {
        let column = screen.cursor_col;
        if width != 1
            || !self.presentation_can_change(ch, width)
            || screen.pending_wrap
            || screen.insert_mode
            || column + 1 > screen.write_columns_for(column).end
        {
            return None;
        }
        let end = screen.write_columns_for(column).end;
        let neighbor = if column + 2 <= end {
            let neighbor = screen.grid.get(screen.cursor_row, column + 1);
            let original = screen.grid.get(screen.cursor_row, column);
            if neighbor.character.width() != Some(1)
                || neighbor.flags.wide()
                || neighbor.flags.wide_continuation()
                || original.flags.wide()
                || original.flags.wide_continuation()
                || !neighbor.hyperlink_id.is_none()
                || screen
                    .grid
                    .row_annotations(screen.cursor_row)
                    .is_some_and(|row| row.has_columns(column + 1..column + 2))
            {
                return None;
            }
            Some(*neighbor)
        } else {
            None
        };
        Some(Provisional {
            neighbor,
            annotations_after: None,
            underline_after: None,
            frost_edge_after: None,
            scope,
            row: screen.cursor_row,
            column,
            footprint: screen.grid.checkpoint_print(
                screen.cursor_row,
                column,
                if neighbor.is_some() { 2 } else { 1 },
                false,
            ),
        })
    }
    pub(crate) fn retain_growth(
        &mut self,
        mut checkpoint: Option<Provisional>,
        screen: &ScreenState,
    ) {
        if let Some(p) = checkpoint.as_mut() {
            p.annotations_after = screen.grid.row_annotations(p.row).cloned();
            if p.neighbor.is_some() {
                p.underline_after = Some(std::array::from_fn(|i| {
                    screen
                        .grid
                        .underline_colors(p.row)
                        .get(p.column + i)
                        .copied()
                        .unwrap_or(crate::Color::Default)
                }));
            }
        }
        self.provisional = checkpoint;
    }

    pub(crate) fn seal_frost_edge_source(&mut self, screen: &ScreenState) {
        if let Some(checkpoint) = self.provisional.as_mut().filter(|p| p.neighbor.is_none()) {
            checkpoint.frost_edge_after = Some(screen.grid.checkpoint_print(
                checkpoint.row,
                0,
                screen.grid.cols(),
                false,
            ));
        }
    }

    pub(crate) fn validate_frost_edge_source(
        &mut self,
        screen: &ScreenState,
    ) -> Result<bool, AdmissionError> {
        let Some(checkpoint) = self.provisional.as_ref() else {
            return Ok(false);
        };
        let Some(after) = checkpoint.frost_edge_after.as_ref() else {
            return Ok(false);
        };
        if !screen.grid.print_checkpoint_matches(checkpoint.row, after) {
            self.invalidate();
            return Err(AdmissionError::StaleAnchor);
        }
        Ok(true)
    }
    pub(crate) fn in_row_growth_columns(
        &mut self,
        scope: NonZeroU64,
        screen: &ScreenState,
        extension: &Extension,
    ) -> Result<Option<std::ops::Range<usize>>, AdmissionError> {
        let Some(anchor) = self.active.as_ref() else {
            return Err(AdmissionError::StaleAnchor);
        };
        if !anchor.valid(scope, screen)
            || self.generation != extension.generation
            || extension.scope != scope
            || extension.row_id != anchor.row_id
            || extension.column != anchor.column
            || extension.previous != anchor.text
        {
            return Err(AdmissionError::StaleAnchor);
        }
        if extension.change != WidthChange::Grow
            || extension.width != 2
            || self.provisional.as_ref().is_none_or(|p| {
                p.scope != scope || p.row != anchor.row || p.column != anchor.column
            })
        {
            return Ok(None);
        }
        let column = anchor.column;
        let row = anchor.row;
        if column + 2 > screen.write_columns_for(column).end || screen.insert_mode {
            return Ok(None);
        }
        let checkpoint = self.provisional.as_ref().unwrap();
        if Some(*screen.grid.get(row, column + 1)) != checkpoint.neighbor
            || screen.grid.row_annotations(row).map(Arc::as_ref)
                != checkpoint.annotations_after.as_deref()
            || checkpoint.underline_after.is_none_or(|colors| {
                (0..2).any(|i| {
                    screen
                        .grid
                        .underline_colors(row)
                        .get(column + i)
                        .copied()
                        .unwrap_or(crate::Color::Default)
                        != colors[i]
                })
            })
        {
            self.invalidate();
            return Err(AdmissionError::StaleAnchor);
        }
        let line = self
            .provisional
            .as_ref()
            .unwrap()
            .footprint
            .row_annotations();
        if line.is_some_and(|line| {
            !line.can_store_after_displacing(column..column + 2, extension.text.len())
        }) {
            return Err(AdmissionError::AnnotationBudget);
        }
        Ok(Some(column..column + 2))
    }
    pub(crate) fn grow_in_row(
        &mut self,
        scope: NonZeroU64,
        screen: &mut ScreenState,
        extension: &Extension,
        autowrap: bool,
    ) -> Result<Option<RowMutation>, AdmissionError> {
        self.grow_in_row_profile(scope, screen, extension, autowrap, false)
    }
    pub(crate) fn grow_frost_in_row(
        &mut self,
        scope: NonZeroU64,
        screen: &mut ScreenState,
        extension: &Extension,
        autowrap: bool,
    ) -> Result<Option<RowMutation>, AdmissionError> {
        self.grow_in_row_profile(scope, screen, extension, autowrap, true)
    }
    fn grow_in_row_profile(
        &mut self,
        scope: NonZeroU64,
        screen: &mut ScreenState,
        extension: &Extension,
        autowrap: bool,
        frost: bool,
    ) -> Result<Option<RowMutation>, AdmissionError> {
        if self
            .in_row_growth_columns(scope, screen, extension)?
            .is_none()
        {
            return Ok(None);
        }
        let anchor = self.active.as_ref().unwrap();
        let (row, column, head) = (anchor.row, anchor.column, anchor.cells[0].character);
        let checkpoint = self.provisional.take().unwrap();
        screen.grid.restore_print(row, checkpoint.footprint);
        screen.cursor_row = row;
        screen.cursor_col = column;
        screen.pending_wrap = false;
        let mutation = if frost {
            screen.write_frost_legacy_char_in_row(head, 2, autowrap)
        } else {
            screen.write_char_in_row(head, 2, autowrap)
        };
        self.invalidate();
        // The shared selector rule has already certified this two-column head.
        let cells = SmallVec::from_slice(&screen.grid[row][column..column + 2]);
        let stored = screen
            .grid
            .set_native_cluster_text(row, column, &extension.text)
            .expect("preflight row annotation budget");
        self.active = Some(Anchor {
            scope,
            row,
            column,
            row_id: mutation.row_id,
            grid_revision: screen.grid.identity_revision(),
            size: (screen.grid.rows(), screen.grid.cols()),
            alternate: screen.use_alt_buffer,
            wrapped: screen.grid.row_wrapped[row],
            insert_mode: screen.insert_mode,
            columns: screen.write_columns_for(column),
            cursor: (screen.cursor_row, screen.cursor_col, screen.pending_wrap),
            cells,
            text: AnchorText::Cluster(stored),
        });
        Ok(Some(mutation))
    }

    /// Consume only a last-column provisional narrow print. All admission is
    /// completed before restoration; the native owner must then synchronously
    /// drive one two-cell GraphicWrite, including its ordinary wrap callback.
    pub(crate) fn prepare_edge_growth(
        &mut self,
        scope: NonZeroU64,
        screen: &mut ScreenState,
        extension: &Extension,
        autowrap: bool,
    ) -> Result<Option<char>, AdmissionError> {
        let Some(anchor) = self.active.as_ref() else {
            return Err(AdmissionError::StaleAnchor);
        };
        if !anchor.valid(scope, screen)
            || self.generation != extension.generation
            || extension.scope != scope
            || extension.row_id != anchor.row_id
            || extension.column != anchor.column
            || extension.previous != anchor.text
        {
            return Err(AdmissionError::StaleAnchor);
        }
        let columns = screen.write_columns_for(anchor.column);
        if !autowrap
            || screen.insert_mode
            || columns.len() < 2
            || anchor.column + 1 != columns.end
            || extension.change != WidthChange::Grow
            || extension.width != 2
            || self.provisional.as_ref().is_none_or(|p| {
                p.scope != scope
                    || p.row != anchor.row
                    || p.column != anchor.column
                    || p.neighbor.is_some()
            })
        {
            return Ok(None);
        }
        let (target, cleared) = screen.wrap_target();
        let start = screen.horizontal_margins().start;
        if !cleared && !edge_destination_available(screen, target, start, extension.text.len()) {
            return Ok(None);
        }
        let head = anchor.cells[0].character;
        let checkpoint = self.provisional.take().unwrap();
        screen
            .grid
            .restore_print(checkpoint.row, checkpoint.footprint);
        screen.cursor_row = checkpoint.row;
        screen.cursor_col = checkpoint.column;
        screen.pending_wrap = false;
        self.invalidate();
        Ok(Some(head))
    }

    pub(crate) fn finish_edge_growth(
        &mut self,
        scope: NonZeroU64,
        screen: &mut ScreenState,
        mutation: &RowMutation,
        extension: &Extension,
    ) {
        let column = mutation.printed.as_ref().expect("native wide print").start;
        let row = mutation.row;
        let stored = screen
            .grid
            .set_native_cluster_text(row, column, &extension.text)
            .expect("preflight edge annotation budget");
        self.active = Some(Anchor {
            scope,
            row,
            column,
            row_id: mutation.row_id,
            grid_revision: screen.grid.identity_revision(),
            size: (screen.grid.rows(), screen.grid.cols()),
            alternate: screen.use_alt_buffer,
            wrapped: screen.grid.row_wrapped[row],
            insert_mode: screen.insert_mode,
            columns: screen.write_columns_for(column),
            cursor: (screen.cursor_row, screen.cursor_col, screen.pending_wrap),
            cells: SmallVec::from_slice(&screen.grid[row][column..column + 2]),
            text: AnchorText::Cluster(stored),
        });
    }

    pub(crate) fn checkpoint_contraction(
        &mut self,
        scope: NonZeroU64,
        screen: &ScreenState,
        ch: char,
        width: usize,
    ) -> Option<Contraction> {
        let column = screen.cursor_col;
        if width != 2
            || graphemes::is_fixed_wide_ideograph(ch)
            || !self.presentation_can_change(ch, width)
            || screen.pending_wrap
            || screen.insert_mode
            || column + 2 > screen.write_columns_for(column).end
        {
            return None;
        }
        // This slice restores only independent original cells, never half of
        // another original wide glyph or its collateral neighbour.
        if (column..column + 2).any(|col| {
            let c = screen.grid.get(screen.cursor_row, col);
            c.flags.wide() || c.flags.wide_continuation()
        }) {
            return None;
        }
        Some(Contraction {
            scope,
            row: screen.cursor_row,
            column,
            footprint: screen
                .grid
                .checkpoint_print(screen.cursor_row, column, 2, false),
            frost_after: None,
        })
    }
    pub(crate) fn retain_contraction(&mut self, checkpoint: Option<Contraction>) {
        self.contraction = checkpoint;
    }

    pub(crate) fn retain_frost_reversible(
        &mut self,
        mut contraction: Option<Contraction>,
        mut nowrap: Option<NowrapGrowth>,
        screen: &ScreenState,
    ) {
        if let Some(checkpoint) = &mut contraction {
            checkpoint.frost_after = Some(screen.grid.checkpoint_print(
                checkpoint.row,
                checkpoint.column,
                2,
                false,
            ));
        }
        if let Some(checkpoint) = &mut nowrap {
            checkpoint.frost_after = Some(screen.grid.checkpoint_print(
                checkpoint.row,
                checkpoint.column - 1,
                2,
                false,
            ));
        }
        self.retain_contraction(contraction);
        self.retain_nowrap(nowrap, screen);
    }

    pub(crate) fn contraction_columns(
        &self,
        scope: NonZeroU64,
        screen: &ScreenState,
        extension: &Extension,
    ) -> Result<Option<std::ops::Range<usize>>, AdmissionError> {
        let Some(anchor) = self.active.as_ref() else {
            return Err(AdmissionError::StaleAnchor);
        };
        if !anchor.valid(scope, screen)
            || extension.generation != self.generation
            || extension.scope != scope
            || extension.row_id != anchor.row_id
            || extension.column != anchor.column
            || extension.previous != anchor.text
        {
            return Err(AdmissionError::StaleAnchor);
        }
        let Some(checkpoint) = self.contraction.as_ref().filter(|checkpoint| {
            checkpoint.scope == scope
                && checkpoint.row == anchor.row
                && checkpoint.column == anchor.column
        }) else {
            return Ok(None);
        };
        if extension.change != WidthChange::Contract || extension.width != 1 {
            return Ok(None);
        }
        if checkpoint
            .frost_after
            .as_ref()
            .is_some_and(|after| !screen.grid.print_checkpoint_matches(checkpoint.row, after))
        {
            return Err(AdmissionError::StaleAnchor);
        }
        let column = anchor.column;
        if checkpoint.footprint.row_annotations().is_some_and(|line| {
            !line.can_store_after_displacing(column..column + 1, extension.text.len())
        }) {
            return Err(AdmissionError::AnnotationBudget);
        }
        Ok(Some(column..column + 1))
    }

    pub(crate) fn contract_in_row(
        &mut self,
        scope: NonZeroU64,
        screen: &mut ScreenState,
        extension: &Extension,
        autowrap: bool,
    ) -> Result<Option<RowMutation>, AdmissionError> {
        self.contract_in_row_profile(scope, screen, extension, autowrap, GraphicProfile::Ember)
    }

    pub(crate) fn contract_in_row_profile(
        &mut self,
        scope: NonZeroU64,
        screen: &mut ScreenState,
        extension: &Extension,
        autowrap: bool,
        profile: GraphicProfile,
    ) -> Result<Option<RowMutation>, AdmissionError> {
        let mut mutation =
            self.contract_native_head(scope, screen, extension, autowrap, profile)?;
        if let (GraphicProfile::FrostLegacy, Some(mutation)) = (profile, &mut mutation) {
            // Ordinary Frost publication must expose the restored former tail.
            let printed = mutation
                .printed
                .as_ref()
                .expect("contraction rewrites the head");
            mutation.changed.end = mutation.changed.end.max(printed.start + 2);
        }
        Ok(mutation)
    }

    pub(crate) fn contract_frost_in_row(
        &mut self,
        scope: NonZeroU64,
        screen: &mut ScreenState,
        extension: &Extension,
        autowrap: bool,
    ) -> Result<Option<RowMutation>, AdmissionError> {
        // The owner transaction republishes the restored tail itself.
        self.contract_native_head(
            scope,
            screen,
            extension,
            autowrap,
            GraphicProfile::FrostLegacy,
        )
    }

    fn contract_native_head(
        &mut self,
        scope: NonZeroU64,
        screen: &mut ScreenState,
        extension: &Extension,
        autowrap: bool,
        profile: GraphicProfile,
    ) -> Result<Option<RowMutation>, AdmissionError> {
        if self
            .contraction_columns(scope, screen, extension)?
            .is_none()
        {
            return Ok(None);
        }
        let anchor = self.active.as_ref().unwrap();
        let row = anchor.row;
        let column = anchor.column;
        let head = anchor.cells[0].character;
        let checkpoint = self.contraction.take().unwrap();
        screen.grid.restore_print(row, checkpoint.footprint);
        screen.cursor_row = row;
        screen.cursor_col = column;
        screen.pending_wrap = false;
        Ok(Some(self.finish_contracted_head(
            scope, screen, extension, autowrap, profile, head,
        )))
    }
    fn finish_contracted_head(
        &mut self,
        scope: NonZeroU64,
        screen: &mut ScreenState,
        extension: &Extension,
        autowrap: bool,
        profile: GraphicProfile,
        head: char,
    ) -> RowMutation {
        let (row, column) = (screen.cursor_row, screen.cursor_col);
        let mutation = Self::rewrite_native_head(screen, head, 1, autowrap, profile);
        self.invalidate();
        let stored = screen
            .grid
            .set_native_cluster_text(row, column, &extension.text)
            .expect("preflight contraction annotations");
        self.active = Some(Anchor {
            scope,
            row,
            column,
            row_id: mutation.row_id,
            grid_revision: screen.grid.identity_revision(),
            size: (screen.grid.rows(), screen.grid.cols()),
            alternate: screen.use_alt_buffer,
            wrapped: screen.grid.row_wrapped[row],
            insert_mode: screen.insert_mode,
            columns: screen.write_columns_for(column),
            cursor: (screen.cursor_row, screen.cursor_col, screen.pending_wrap),
            cells: SmallVec::from_slice(&screen.grid[row][column..column + 1]),
            text: AnchorText::Cluster(stored),
        });
        mutation
    }

    pub(crate) fn checkpoint_nowrap(
        &mut self,
        scope: NonZeroU64,
        screen: &ScreenState,
        ch: char,
        width: usize,
        autowrap: bool,
    ) -> Option<NowrapGrowth> {
        let column = screen.cursor_col;
        let columns = screen.write_columns_for(column);
        if autowrap
            || width != 1
            || !self.presentation_can_change(ch, width)
            || screen.pending_wrap
            || screen.insert_mode
            || columns.len() < 2
            || column + 1 != columns.end
        {
            return None;
        }
        let left = screen.grid.get(screen.cursor_row, column - 1);
        let original = screen.grid.get(screen.cursor_row, column);
        if left.character != ' '
            || left.is_written_space()
            || left.flags.wide()
            || left.flags.wide_continuation()
            || !left.hyperlink_id.is_none()
            || original.flags.wide()
            || original.flags.wide_continuation()
            || screen
                .grid
                .row_annotations(screen.cursor_row)
                .is_some_and(|r| r.has_columns(column - 1..column))
        {
            return None;
        }
        Some(NowrapGrowth {
            scope,
            row: screen.cursor_row,
            column,
            left: *left,
            footprint: screen
                .grid
                .checkpoint_print(screen.cursor_row, column - 1, 2, false),
            annotations_after: None,
            underline_after: [crate::Color::Default; 2],
            frost_after: None,
        })
    }
    pub(crate) fn retain_nowrap(
        &mut self,
        mut checkpoint: Option<NowrapGrowth>,
        screen: &ScreenState,
    ) {
        if let Some(p) = checkpoint.as_mut() {
            p.annotations_after = screen.grid.row_annotations(p.row).cloned();
            for i in 0..2 {
                p.underline_after[i] = screen
                    .grid
                    .underline_colors(p.row)
                    .get(p.column - 1 + i)
                    .copied()
                    .unwrap_or(crate::Color::Default);
            }
        }
        self.nowrap = checkpoint;
    }
    pub(crate) fn grow_nowrap(
        &mut self,
        scope: NonZeroU64,
        screen: &mut ScreenState,
        extension: &Extension,
        autowrap: bool,
    ) -> Result<Option<RowMutation>, AdmissionError> {
        self.grow_nowrap_profile(scope, screen, extension, autowrap, GraphicProfile::Ember)
    }

    pub(crate) fn nowrap_growth_columns(
        &mut self,
        scope: NonZeroU64,
        screen: &ScreenState,
        extension: &Extension,
        autowrap: bool,
    ) -> Result<Option<std::ops::Range<usize>>, AdmissionError> {
        let Some(anchor) = self.active.as_ref() else {
            self.invalidate();
            return Err(AdmissionError::StaleAnchor);
        };
        if !anchor.valid(scope, screen)
            || extension.generation != self.generation
            || extension.scope != scope
            || extension.row_id != anchor.row_id
            || extension.column != anchor.column
            || extension.previous != anchor.text
        {
            self.invalidate();
            return Err(AdmissionError::StaleAnchor);
        }
        if autowrap
            || extension.change != WidthChange::Grow
            || extension.width != 2
            || self.nowrap.as_ref().is_none_or(|p| {
                p.scope != scope || p.row != anchor.row || p.column != anchor.column
            })
        {
            return Ok(None);
        }
        let checkpoint = self.nowrap.as_ref().unwrap();
        if checkpoint
            .frost_after
            .as_ref()
            .is_some_and(|after| !screen.grid.print_checkpoint_matches(checkpoint.row, after))
            || screen.grid.get(checkpoint.row, checkpoint.column - 1) != &checkpoint.left
            || screen.grid.row_annotations(checkpoint.row).map(Arc::as_ref)
                != checkpoint.annotations_after.as_deref()
            || (0..2).any(|i| {
                screen
                    .grid
                    .underline_colors(checkpoint.row)
                    .get(checkpoint.column - 1 + i)
                    .copied()
                    .unwrap_or(crate::Color::Default)
                    != checkpoint.underline_after[i]
            })
        {
            self.invalidate();
            return Err(AdmissionError::StaleAnchor);
        }
        let column = anchor.column - 1;
        if checkpoint.footprint.row_annotations().is_some_and(|r| {
            !r.can_store_after_displacing(column..column + 2, extension.text.len())
        }) {
            return Err(AdmissionError::AnnotationBudget);
        }
        Ok(Some(column..column + 2))
    }

    pub(crate) fn grow_nowrap_profile(
        &mut self,
        scope: NonZeroU64,
        screen: &mut ScreenState,
        extension: &Extension,
        autowrap: bool,
        profile: GraphicProfile,
    ) -> Result<Option<RowMutation>, AdmissionError> {
        let Some(columns) = self.nowrap_growth_columns(scope, screen, extension, autowrap)? else {
            return Ok(None);
        };
        let anchor = self.active.as_ref().unwrap();
        let row = anchor.row;
        let column = columns.start;
        let head = anchor.cells[0].character;
        let checkpoint = self.nowrap.take().unwrap();
        screen.grid.restore_print(row, checkpoint.footprint);
        screen.cursor_row = row;
        screen.cursor_col = checkpoint.column;
        screen.pending_wrap = false;
        assert!(!screen.prepare_character_width(2, false));
        debug_assert_eq!(screen.cursor_col, column);
        let mutation = Self::rewrite_native_head(screen, head, 2, false, profile);
        self.invalidate();
        let text = screen
            .grid
            .set_native_cluster_text(row, column, &extension.text)
            .expect("preflight nowrap annotations");
        self.active = Some(Anchor {
            scope,
            row,
            column,
            row_id: mutation.row_id,
            grid_revision: screen.grid.identity_revision(),
            size: (screen.grid.rows(), screen.grid.cols()),
            alternate: screen.use_alt_buffer,
            wrapped: screen.grid.row_wrapped[row],
            insert_mode: screen.insert_mode,
            columns: screen.write_columns_for(column),
            cursor: (screen.cursor_row, screen.cursor_col, screen.pending_wrap),
            cells: SmallVec::from_slice(&screen.grid[row][column..column + 2]),
            text: AnchorText::Cluster(text),
        });
        Ok(Some(mutation))
    }

    fn rewrite_native_head(
        screen: &mut ScreenState,
        head: char,
        width: usize,
        autowrap: bool,
        profile: GraphicProfile,
    ) -> RowMutation {
        match profile {
            GraphicProfile::Ember => screen.write_char_in_row(head, width, autowrap),
            GraphicProfile::FrostLegacy => {
                let repeat = screen.last_printed_char;
                let mutation = screen.write_frost_legacy_char_in_row(head, width, autowrap);
                screen.last_printed_char = repeat;
                mutation
            }
        }
    }

    /// Mint a non-aliasing opt-in owner scope; exhaustion fails closed.
    pub fn fresh_scope() -> Option<NonZeroU64> {
        RawRowId::allocate_process_unique()
            .get()
            .and_then(NonZeroU64::new)
    }

    /// Classify the first scalar before its write, using hosted selector rules.
    /// The consumer must capture any reversible placement checkpoint then;
    /// this helper never reconstructs overwritten cells or committed history.
    pub fn presentation_can_change(&mut self, translated: char, scalar_width: usize) -> bool {
        !self.scalar_widths
            && matches!(scalar_width, 1 | 2)
            && self
                .scalars
                .presentation_can_change(translated, scalar_width)
    }

    /// Check the boundary with the previous head once. Printable ASCII
    /// always breaks after another printable ASCII scalar.
    /// The caller leaves the final byte for the normal scalar transaction so
    /// a later combining mark, keycap or presentation selector can still use
    /// its exact pre-write checkpoint, even across a feed boundary.
    pub(crate) fn retire_ascii_prefix(
        &mut self,
        scope: NonZeroU64,
        screen: &ScreenState,
        prefix: &[u8],
    ) -> bool {
        let Some(&first) = prefix.first() else {
            return false;
        };
        self.retire_scalar_prefix(scope, screen, char::from(first), prefix.len(), prefix.len())
    }

    pub(crate) fn retire_han_prefix(
        &mut self,
        scope: NonZeroU64,
        screen: &ScreenState,
        heads: &[char],
    ) -> bool {
        let Some(&first) = heads.first() else {
            return false;
        };
        debug_assert!(heads
            .iter()
            .all(|&ch| graphemes::is_fixed_wide_ideograph(ch)));
        self.retire_scalar_prefix(scope, screen, first, heads.len(), 2 * heads.len())
    }

    // Only the first boundary may depend on the previous anchor. Both
    // callers prove that no interior pair can form a grapheme cluster.
    // Generation counts use scalars, ownership checks use physical cells.
    fn retire_scalar_prefix(
        &mut self,
        scope: NonZeroU64,
        screen: &ScreenState,
        first: char,
        count: usize,
        width: usize,
    ) -> bool {
        let grid = &screen.grid;
        let row = screen.cursor_row;
        let col = screen.cursor_col;
        if count == 0
            || screen.pending_wrap
            || screen.insert_mode
            || screen.horizontal_margin_mode()
            || !screen.ascii_graphics()
            || screen.single_shift_pending()
            || width >= grid.cols().saturating_sub(col)
            || !grid.raw_row_id(row).is_some_and(|id| id.is_tracked())
            // A prior cluster is safe only when the complete annotation
            // prefix ends before this span. Keep overlapping annotations,
            // copy padding and ambiguous wraps on the scalar path.
            || grid.row_wrapped[row]
            || grid.has_copy_padding(row)
            || grid.row_annotations(row).is_some_and(|notes| notes.end() > col)
            || !grid.underline_colors(row).is_empty()
            || grid.native_wrap_margin_pending(row)
            || grid[row][col..col + width].iter().any(|c| c.flags.wide() || c.flags.wide_continuation())
        {
            return false;
        }
        if let Some(anchor) = &self.active {
            if !anchor.valid(scope, screen) {
                return false;
            }
            if !matches!(anchor.text, AnchorText::Scalar(' '..='~')) {
                // GB9b permits a Prepend character to join the first scalar.
                // Test the actual head before skipping any anchors.
                let mut bytes = [0; MAX_NATIVE_GRAPHEME_BYTES + 4];
                if anchor
                    .text
                    .extension(&mut self.scalars, first, &mut bytes)
                    .is_some()
                {
                    return false;
                }
            }
        }
        // Every skipped write observes a fresh scalar, then its successor
        // retires that anchor. Include a possible incoming anchor too.
        let steps = 2 * count as u64 + u64::from(self.active.is_some());
        let Some(next) = self.generation.checked_add(steps) else {
            return false;
        };
        if next >= u64::MAX - 1 {
            return false;
        }
        self.invalidate();
        self.generation = next;
        true
    }

    pub fn invalidate(&mut self) {
        self.active = None;
        self.early_wrap = None;
        self.provisional = None;
        self.contraction = None;
        self.nowrap = None;
        self.generation = self.generation.saturating_add(1);
    }

    /// Call only for a completed scalar GraphicStep::Written after its host
    /// effects. This slice accepts only unclipped canonical scalar widths;
    /// native custom-width or non-fitting writes require a separate placement
    /// contract. Do not derive an anchor from cursor arithmetic or failed writes.
    pub fn observe_written(
        &mut self,
        scope: NonZeroU64,
        screen: &ScreenState,
        written: &RowMutation,
    ) -> Result<(), AdmissionError> {
        self.invalidate();
        if self.generation == u64::MAX {
            return Err(AdmissionError::Exhausted);
        }
        let range = written
            .printed
            .as_ref()
            .ok_or(AdmissionError::InvalidWrite)?;
        let width = range
            .end
            .checked_sub(range.start)
            .filter(|w| matches!(w, 1 | 2))
            .ok_or(AdmissionError::InvalidWrite)?;
        let cells = screen
            .grid
            .row_slice(written.row)
            .and_then(|r| r.get(range.clone()))
            .ok_or(AdmissionError::InvalidWrite)?;
        if !written.row_id.is_tracked()
            || screen.grid.raw_row_id(written.row) != Some(written.row_id)
            || written.row != screen.cursor_row
            || cells[0].character.width() != Some(width)
            || cells[0].flags.wide_continuation()
            || cells[0].flags.wide() != (width == 2)
            || (width == 2 && !cells[1].flags.wide_continuation())
            || screen.grid.cluster_text(written.row, range.start).is_some()
        {
            return Err(AdmissionError::InvalidWrite);
        }
        self.active = Some(Anchor {
            scope,
            row: written.row,
            column: range.start,
            row_id: written.row_id,
            grid_revision: screen.grid.identity_revision(),
            size: (screen.grid.rows(), screen.grid.cols()),
            alternate: screen.use_alt_buffer,
            wrapped: screen.grid.row_wrapped[written.row],
            insert_mode: screen.insert_mode,
            columns: screen.write_columns_for(range.start),
            cursor: (screen.cursor_row, screen.cursor_col, screen.pending_wrap),
            cells: SmallVec::from_slice(cells),
            text: AnchorText::Scalar(cells[0].character),
        });
        Ok(())
    }

    /// `translated` is the already charset-translated scalar, exactly once.
    /// By default use hosted segmentation and selector rules. Both policies
    /// preserve original bytes and enforce the 64-byte limit.
    pub fn admit(
        &mut self,
        scope: NonZeroU64,
        screen: &ScreenState,
        translated: char,
    ) -> Admission {
        let Some(anchor) = self.active.as_ref() else {
            return Admission::Scalar;
        };
        if !anchor.valid(scope, screen) {
            self.invalidate();
            return Admission::Rejected(AdmissionError::StaleAnchor);
        }
        let mut bytes = [0; MAX_NATIVE_GRAPHEME_BYTES + 4];
        let candidate = if self.scalar_widths {
            (translated.width() == Some(0)).then(|| anchor.text.with_suffix(translated, &mut bytes))
        } else {
            anchor
                .text
                .extension(&mut self.scalars, translated, &mut bytes)
        };
        let Some(text) = candidate else {
            self.invalidate();
            return Admission::Scalar;
        };
        if text.len() > MAX_NATIVE_GRAPHEME_BYTES {
            if graphemes::can_restart_cluster(translated) {
                self.invalidate();
                return Admission::Scalar;
            }
            return Admission::Rejected(AdmissionError::ClusterBudget);
        }
        if screen
            .grid
            .row_annotations(anchor.row)
            .is_some_and(|line| !line.can_store(anchor.column, text.len()))
            && graphemes::can_restart_cluster(translated)
        {
            self.invalidate();
            return Admission::Scalar;
        }
        let physical = anchor.cells.len();
        let width = if self.scalar_widths {
            physical
        } else if physical == 1 && graphemes::widens_cluster(text) {
            2
        } else if physical == 2 && graphemes::has_narrow_text_presentation(text) {
            1
        } else {
            physical
        };
        let change = match width.cmp(&physical) {
            std::cmp::Ordering::Equal => WidthChange::Unchanged,
            std::cmp::Ordering::Greater => WidthChange::Grow,
            std::cmp::Ordering::Less => WidthChange::Contract,
        };
        Admission::Extension(Extension {
            generation: self.generation,
            scope,
            row_id: anchor.row_id,
            row: anchor.row,
            column: anchor.column,
            previous: anchor.text.clone(),
            text: ClusterText::short(text).unwrap_or_else(|| Arc::<str>::from(text).into()),
            width,
            change,
        })
    }

    /// Store only original cluster bytes on the existing head. Cells, pen,
    /// cursor, wrap state, REP source and history are untouched. The returned
    /// mutation must be consumed synchronously by the host's dirty/ownership
    /// adapter, just like a native Composed mutation. Not activated by default.
    pub fn commit_unchanged(
        &mut self,
        scope: NonZeroU64,
        screen: &mut ScreenState,
        extension: &Extension,
    ) -> Result<RowMutation, AdmissionError> {
        let anchor = self.active.as_mut().ok_or(AdmissionError::StaleAnchor)?;
        if self.generation != extension.generation
            || extension.scope != scope
            || extension.row_id != anchor.row_id
            || extension.row != anchor.row
            || extension.column != anchor.column
            || extension.previous != anchor.text
            || !anchor.valid(scope, screen)
        {
            return Err(AdmissionError::StaleAnchor);
        }
        if extension.change != WidthChange::Unchanged {
            return Err(AdmissionError::PlacementRequired);
        }
        let next = self
            .generation
            .checked_add(1)
            .ok_or(AdmissionError::Exhausted)?;
        let before = (self.provisional.is_some() || self.nowrap.is_some())
            .then(|| screen.grid.row_annotations(anchor.row).cloned());
        let stored = screen
            .grid
            .set_native_cluster_text(anchor.row, anchor.column, &extension.text)
            .ok_or(AdmissionError::AnnotationBudget)?;
        if let Some(before) = before {
            // A virama or joiner may extend a still-narrow glyph before later
            // input widens it. Carry forward only the annotation change we
            // just made, retaining the original geometry and owner checks.
            let after = screen.grid.row_annotations(anchor.row);
            if let Some(checkpoint) = &mut self.provisional {
                if checkpoint.annotations_after.as_deref() == before.as_deref() {
                    checkpoint.annotations_after = after.cloned();
                }
                if let Some(source) = &mut checkpoint.frost_edge_after {
                    source.advance_annotations(before.as_ref(), after);
                }
            }
            if let Some(checkpoint) = &mut self.nowrap {
                if checkpoint.annotations_after.as_deref() == before.as_deref() {
                    checkpoint.annotations_after = after.cloned();
                }
                if let Some(source) = &mut checkpoint.frost_after {
                    source.advance_annotations(before.as_ref(), after);
                }
            }
        }
        anchor.text = AnchorText::Cluster(stored);
        self.generation = next;
        Ok(RowMutation {
            row: anchor.row,
            row_id: anchor.row_id,
            changed: anchor.column..anchor.column + anchor.cells.len(),
            printed: Some(anchor.column..anchor.column + anchor.cells.len()),
        })
    }
}

pub(crate) fn edge_destination_available(
    screen: &ScreenState,
    row: usize,
    start: usize,
    text_bytes: usize,
) -> bool {
    (start..start + 2).all(|col| {
        let cell = screen.grid.get(row, col);
        cell.character == ' '
            && !cell.is_written_space()
            && !cell.flags.wide()
            && !cell.flags.wide_continuation()
            && cell.hyperlink_id.is_none()
    }) && screen.grid.row_annotations(row).is_none_or(|line| {
        !line.has_columns(start..start + 2)
            && line.can_store_after_displacing(start..start + 2, text_bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        graphic_write::{GraphicProfile, GraphicStep, GraphicWrite},
        grid::TerminalGrid,
        native_terminal::{NativeEffect, NativeProfile, NativeTerminal, NativeTerminalHost},
        parser::{Event, Parser, ParserLimits, ParserProfile},
        protocol_state::ProtocolState,
    };
    use unicode_width::UnicodeWidthChar;
    const FIXTURES: [(&str, &str, usize); 6] = [
        ("combining", "e\u{301}", 1),
        ("zwj", "👩\u{200d}💻", 2),
        ("skin-tone", "👍🏽", 2),
        ("flag", "🇨🇳", 2),
        ("modified-zwj", "👩🏽\u{200d}💻", 2),
        ("emoji-presentation", "✈\u{fe0f}", 2),
    ];
    fn scope() -> NonZeroU64 {
        NonZeroU64::new(1).unwrap()
    }
    fn screen() -> ScreenState {
        ScreenState::with_grids(
            TerminalGrid::with_row_ids(2, 32, RawRowId::allocate_process_unique),
            TerminalGrid::with_row_ids(2, 32, RawRowId::allocate_process_unique),
        )
    }
    fn write(screen: &mut ScreenState, ch: char, profile: GraphicProfile) -> RowMutation {
        let mut write =
            GraphicWrite::new(profile, screen, ch, true, false, |c| c.width().unwrap_or(0));
        let mut result = None;
        while let Some(step) = write.step(screen) {
            match step {
                GraphicStep::Written { mutation, .. } => result = Some(mutation),
                _ => panic!("fixture should be an in-row scalar write"),
            }
        }
        result.unwrap()
    }
    fn extension(input: &mut NativeGraphemeInput, screen: &ScreenState, ch: char) -> Extension {
        match input.admit(scope(), screen, ch) {
            Admission::Extension(value) => value,
            other => panic!("expected extension, got {other:?}"),
        }
    }
    #[test]
    fn stable_admission_preserves_original_bytes_and_native_head_metadata() {
        for (name, text, width) in FIXTURES {
            let mut s = screen();
            s.current_fg = crate::Color::Rgb(12, 34, 56);
            s.current_bg = crate::Color::Indexed(7);
            s.current_flags.set_protected(true);
            s.current_hyperlink = crate::HyperlinkId::from_raw(17);
            let mut input = NativeGraphemeInput::default();
            let mut chars = text.chars();
            let written = write(&mut s, chars.next().unwrap(), GraphicProfile::Ember);
            s.grid.set_underline_color(
                0,
                written.printed.clone().unwrap(),
                crate::Color::Rgb(77, 88, 99),
            );
            let underlines = s.grid.underline_color_runs(0).collect::<Vec<_>>();
            input.observe_written(scope(), &s, &written).unwrap();
            let cells = s.grid[0].to_vec();
            let cursor = (s.cursor_row, s.cursor_col, s.pending_wrap);
            let source = s.last_printed_char;
            let mut placed = true;
            for ch in chars {
                let plan = extension(&mut input, &s, ch);
                if plan.width_change() != WidthChange::Unchanged {
                    assert_eq!(plan.text(), text, "{name}");
                    assert_eq!(plan.width(), width);
                    assert_eq!(
                        input.commit_unchanged(scope(), &mut s, &plan),
                        Err(AdmissionError::PlacementRequired)
                    );
                    placed = false;
                    break;
                }
                let changed = input.commit_unchanged(scope(), &mut s, &plan).unwrap();
                let annotated = s.grid.row_annotations(0).unwrap().cluster_text(0).unwrap();
                assert_eq!(annotated, &plan.text, "{name}");
                if let Some(shared) = plan.text.as_shared() {
                    assert!(
                        Arc::ptr_eq(shared, annotated.as_shared().unwrap()),
                        "{name}"
                    );
                } else {
                    assert!(annotated.as_shared().is_none(), "{name}");
                }
                assert_eq!(changed.printed, Some(0..width));
                assert_eq!(s.grid[0], cells[..]);
                assert_eq!((s.cursor_row, s.cursor_col, s.pending_wrap), cursor);
                assert_eq!(s.last_printed_char, source);
                assert_eq!(
                    s.grid.underline_color_runs(0).collect::<Vec<_>>(),
                    underlines
                );
            }
            if placed {
                assert_eq!(s.grid.cluster_text(0, 0), Some(text), "{name}");
                assert_eq!(cursor.1, width);
            }
        }
    }
    #[test]
    fn native_cluster_storage_preserves_original_bytes_and_archive_charge_across_inline_limit() {
        // Odd and even byte counts exercise both sides of the inline boundary.
        for head in ['e', 'é'] {
            let mut s = screen();
            let mut input = NativeGraphemeInput::default();
            let mut text = head.to_string();
            let written = write(&mut s, head, GraphicProfile::FrostLegacy);
            input.observe_written(scope(), &s, &written).unwrap();
            for _ in 0..size_of::<Arc<str>>() / 2 {
                text.push('\u{301}');
                let plan = extension(&mut input, &s, '\u{301}');
                input.commit_unchanged(scope(), &mut s, &plan).unwrap();
                let AnchorText::Cluster(active) = &input.active.as_ref().unwrap().text else {
                    panic!("committed annotation must remain the active cluster")
                };
                let archived = s.grid.archive_frost_rich_text_row_with(0, None);
                let retained = archived.row_annotations().unwrap();
                let mut reference = crate::row_annotations::RowAnnotations::default();
                reference.set(0, Arc::from(text.as_str()));
                assert_eq!(retained.retained_bytes(), reference.retained_bytes());
                for value in [
                    &plan.text,
                    active,
                    s.grid.row_annotations(0).unwrap().cluster_text(0).unwrap(),
                    retained.cluster_text(0).unwrap(),
                ] {
                    assert_eq!(value.as_ref(), text.as_str());
                    if text.len() < size_of::<Arc<str>>() {
                        assert!(value.as_shared().is_none());
                    } else {
                        assert!(Arc::ptr_eq(
                            value.as_shared().unwrap(),
                            plan.text.as_shared().unwrap()
                        ));
                    }
                }
            }
        }
    }

    #[test]
    fn replacing_identical_inline_text_invalidates_the_native_print_checkpoint() {
        let mut s = screen();
        let mut input = NativeGraphemeInput::default();
        let written = write(&mut s, 'e', GraphicProfile::FrostLegacy);
        input.observe_written(scope(), &s, &written).unwrap();
        let plan = extension(&mut input, &s, '\u{301}');
        input.commit_unchanged(scope(), &mut s, &plan).unwrap();
        let before = s.grid.checkpoint_print(0, 0, 1, false);
        assert!(s.grid.print_checkpoint_matches(0, &before));
        s.grid.erase_annotations(0, 0..1);
        s.grid.set_native_cluster_text(0, 0, &plan.text).unwrap();
        assert_eq!(s.grid.cluster_text(0, 0), Some(plan.text()));
        assert!(!s.grid.print_checkpoint_matches(0, &before));
    }

    #[test]
    fn plans_cannot_replay_or_cross_boundaries_or_owner_incarnations() {
        let mut s = screen();
        let mut input = NativeGraphemeInput::default();
        let w = write(&mut s, 'e', GraphicProfile::Ember);
        input.observe_written(scope(), &s, &w).unwrap();
        let p = extension(&mut input, &s, '\u{301}');
        assert_eq!(
            input.commit_unchanged(NonZeroU64::new(2).unwrap(), &mut s, &p),
            Err(AdmissionError::StaleAnchor)
        );
        input.commit_unchanged(scope(), &mut s, &p).unwrap();
        assert_eq!(
            input.commit_unchanged(scope(), &mut s, &p),
            Err(AdmissionError::StaleAnchor)
        );
        let p = extension(&mut input, &s, '\u{327}');
        input.invalidate();
        assert_eq!(
            input.commit_unchanged(scope(), &mut s, &p),
            Err(AdmissionError::StaleAnchor)
        );
        assert!(matches!(input.admit(scope(), &s, 'A'), Admission::Scalar));
        let mut s = screen();
        let w = write(&mut s, 'e', GraphicProfile::Ember);
        input.observe_written(scope(), &s, &w).unwrap();
        let p = extension(&mut input, &s, '\u{301}');
        assert!(matches!(input.admit(scope(), &s, 'A'), Admission::Scalar));
        assert_eq!(
            input.commit_unchanged(scope(), &mut s, &p),
            Err(AdmissionError::StaleAnchor)
        );
    }
    #[test]
    fn stale_geometry_row_identity_cursor_and_cell_edits_fail_closed() {
        for change in 0..8 {
            let mut s = screen();
            let mut input = NativeGraphemeInput::default();
            let w = write(&mut s, 'e', GraphicProfile::Ember);
            input.observe_written(scope(), &s, &w).unwrap();
            match change {
                0 => s.cursor_col = 3,
                1 => s.use_alt_buffer = true,
                2 => s.grid.row_ids_mut()[0] = RawRowId::allocate_process_unique(),
                3 => s.grid.get_mut(0, 0).character = 'x',
                4 => s.grid.resize(2, 31, TerminalCell::default()),
                5 => s.pending_wrap = true,
                6 => s.grid.row_wrapped[0] = true,
                _ => s.insert_mode = true,
            }
            assert!(matches!(
                input.admit(scope(), &s, '\u{301}'),
                Admission::Rejected(AdmissionError::StaleAnchor)
            ));
        }
    }

    #[test]
    fn adding_a_virama_does_not_adopt_an_independent_row_annotation() {
        let mut screen = screen();
        write(&mut screen, 'A', GraphicProfile::Ember);
        let mut input = NativeGraphemeInput::default();
        let checkpoint = input.checkpoint_growth(scope(), &screen, 'क', 1);
        assert!(checkpoint.is_some());
        let written = write(&mut screen, 'क', GraphicProfile::Ember);
        input.observe_written(scope(), &screen, &written).unwrap();
        input.retain_growth(checkpoint, &screen);

        screen.grid.set_cluster_text(0, 0, "A\u{301}").unwrap();
        let virama = extension(&mut input, &screen, '\u{94d}');
        input
            .commit_unchanged(scope(), &mut screen, &virama)
            .unwrap();
        let conjunct = extension(&mut input, &screen, 'ष');
        assert_eq!(conjunct.width_change(), WidthChange::Grow);
        assert_eq!(
            input.grow_in_row(scope(), &mut screen, &conjunct, true),
            Err(AdmissionError::StaleAnchor)
        );
        assert_eq!(screen.grid.cluster_text(0, 0), Some("A\u{301}"));
        assert_eq!(screen.grid.cluster_text(0, 1), Some("क्"));
    }

    #[test]
    fn budget_rejection_is_bounded_and_does_not_write_a_new_scalar() {
        let mut s = screen();
        let mut input = NativeGraphemeInput::default();
        let w = write(&mut s, 'e', GraphicProfile::Ember);
        input.observe_written(scope(), &s, &w).unwrap();
        for _ in 0..31 {
            let p = extension(&mut input, &s, '\u{301}');
            input.commit_unchanged(scope(), &mut s, &p).unwrap();
        }
        let before = s.grid.cluster_text(0, 0).unwrap().to_string();
        assert_eq!(before.len(), 63);
        assert!(matches!(
            input.admit(scope(), &s, '\u{301}'),
            Admission::Rejected(AdmissionError::ClusterBudget)
        ));
        assert_eq!(s.grid.cluster_text(0, 0), Some(before.as_str()));
        assert_eq!(s.cursor_col, 1);
    }
    #[test]
    fn untracked_or_non_head_writes_are_not_anchors_and_growth_is_not_guessed() {
        let mut s = ScreenState::new(2, 32);
        let mut input = NativeGraphemeInput::default();
        let w = write(&mut s, 'e', GraphicProfile::Ember);
        assert_eq!(
            input.observe_written(scope(), &s, &w),
            Err(AdmissionError::InvalidWrite)
        );
        let mut s = screen();
        let w = write(&mut s, '⌚', GraphicProfile::Ember);
        input.observe_written(scope(), &s, &w).unwrap();
        let p = extension(&mut input, &s, '\u{fe0e}');
        assert_eq!(p.width_change(), WidthChange::Contract);
        assert_eq!(p.width(), 1);
        assert_eq!(
            input.commit_unchanged(scope(), &mut s, &p),
            Err(AdmissionError::PlacementRequired)
        );
    }

    #[test]
    fn native_legacy_archive_and_scalar_copy_remain_activation_blockers() {
        let mut s = screen();
        let mut input = NativeGraphemeInput::default();
        let w = write(&mut s, 'e', GraphicProfile::Ember);
        input.observe_written(scope(), &s, &w).unwrap();
        let p = extension(&mut input, &s, '\u{301}');
        input.commit_unchanged(scope(), &mut s, &p).unwrap();
        assert_eq!(s.grid.cluster_text(0, 0), Some("e\u{301}"));
        let native = s.grid.archive_frost_legacy_row(0);
        assert!(
            native.row_annotations().is_none(),
            "native archive does not yet transfer rich sidecars"
        );
        let scalar = crate::ScrollbackLine::compress(&s.grid[0], false);
        assert!(scalar.row_annotations().is_none());
        assert_eq!(
            scalar.decompress()[0].character,
            'e',
            "scalar consumers cannot copy original accent bytes"
        );
        let hosted = s.grid.archive_row(0, false, &mut vec![]);
        assert_eq!(hosted.row_annotations().unwrap().text(0), Some("e\u{301}"));
    }
    #[test]
    fn scalar_anchors_are_inline_and_reject_replaced_text_at_the_same_coordinate() {
        for profile in [GraphicProfile::Ember, GraphicProfile::FrostLegacy] {
            for (before, after) in [('e', 'a'), ('界', '𠀀')] {
                let mut s = screen();
                let mut left = NativeGraphemeInput::default();
                let mut right = NativeGraphemeInput::default();
                let m = write(&mut s, before, profile);
                left.observe_written(scope(), &s, &m).unwrap();
                let anchor = left.active.as_ref().unwrap();
                assert!(!anchor.cells.spilled());
                assert_eq!(anchor.text, AnchorText::Scalar(before));
                let old = extension(&mut left, &s, '\u{301}');
                s.cursor_col = 0;
                let m = write(&mut s, after, profile);
                right.observe_written(scope(), &s, &m).unwrap();
                assert_eq!(
                    right.commit_unchanged(scope(), &mut s, &old),
                    Err(AdmissionError::StaleAnchor)
                );
                let new = extension(&mut right, &s, '\u{301}');
                right.commit_unchanged(scope(), &mut s, &new).unwrap();
                let next = extension(&mut right, &s, '\u{302}');
                assert_eq!(next.text(), format!("{after}\u{301}\u{302}"));
            }
        }
    }

    #[test]
    fn proposals_are_bound_to_the_actual_physical_head() {
        let mut a = screen();
        let mut left = NativeGraphemeInput::default();
        let mut right = NativeGraphemeInput::default();
        let w = write(&mut a, 'e', GraphicProfile::Ember);
        left.observe_written(scope(), &a, &w).unwrap();
        let p = extension(&mut left, &a, '\u{301}');
        let w = write(&mut a, 'A', GraphicProfile::Ember);
        right.observe_written(scope(), &a, &w).unwrap();
        assert_eq!(
            right.commit_unchanged(scope(), &mut a, &p),
            Err(AdmissionError::StaleAnchor)
        );
    }

    #[test]
    fn row_budget_rejects_without_partial_annotation_or_cursor_changes() {
        let mut s = ScreenState::with_grids(
            TerminalGrid::with_row_ids(2, 64, RawRowId::allocate_process_unique),
            TerminalGrid::with_row_ids(2, 64, RawRowId::allocate_process_unique),
        );
        let text = format!("é{}", "\u{301}".repeat(31));
        assert_eq!(text.len(), 64);
        for col in 0..48 {
            s.grid.get_mut(0, col).character = 'é';
            s.grid.set_cluster_text(0, col, &text).unwrap();
        }
        s.cursor_col = 48;
        let w = write(&mut s, 'e', GraphicProfile::Ember);
        let mut input = NativeGraphemeInput::default();
        input.observe_written(scope(), &s, &w).unwrap();
        let before = s.grid.row_annotations(0).unwrap().clone();
        let cells = s.grid[0].to_vec();
        let cursor = s.cursor_col;
        let p = extension(&mut input, &s, '\u{301}');
        assert_eq!(
            input.commit_unchanged(scope(), &mut s, &p),
            Err(AdmissionError::AnnotationBudget)
        );
        assert!(Arc::ptr_eq(&before, s.grid.row_annotations(0).unwrap()));
        assert_eq!(s.grid[0], cells[..]);
        assert_eq!(s.cursor_col, cursor);
    }
    #[test]
    fn ascii_prefix_retires_each_generation_and_rejects_stale_heads() {
        let mut s = screen();
        let mut input = NativeGraphemeInput::default();
        assert!(input.retire_ascii_prefix(scope(), &s, b"abc"));
        assert_eq!(input.generation, 6);
        let write = write(&mut s, '1', GraphicProfile::Ember);
        input.observe_written(scope(), &s, &write).unwrap();
        let extension = extension(&mut input, &s, '\u{301}');
        assert!(!input.retire_ascii_prefix(NonZeroU64::new(2).unwrap(), &s, b"ab"));
        assert_eq!(input.generation, 7);
        assert!(input.retire_ascii_prefix(scope(), &s, b"ab"));
        assert_eq!(input.generation, 12);
        assert_eq!(
            input.commit_unchanged(scope(), &mut s, &extension),
            Err(AdmissionError::StaleAnchor)
        );
        input.generation = u64::MAX - 4;
        assert!(!input.retire_ascii_prefix(scope(), &s, b"abc"));
        assert_eq!(input.generation, u64::MAX - 4);
    }

    #[test]
    fn scalar_boundaries_preserve_unicode_marks_and_context() {
        let mut scalars = graphemes::ScalarCache::default();
        for left in [
            '界', '㐀', '𠀀', 'A', '1', 'é', 'Ж', 'ע', 'ش', '⌚', '\u{600}', '\u{200d}',
        ] {
            let mut utf8 = [0; 4];
            let encoded = left.encode_utf8(&mut utf8);
            for right in [
                '界', '𠀀', '1', 'A', ' ', 'é', 'Ж', 'ع', '\u{301}', '\u{fe0e}', '\u{fe0f}',
                '\u{200d}', '\u{20e3}', '🏽',
            ] {
                let mut reference = [0; MAX_NATIVE_GRAPHEME_BYTES + 4];
                let mut head = [0; MAX_NATIVE_GRAPHEME_BYTES + 4];
                assert_eq!(
                    AnchorText::Scalar(left).extension(&mut scalars, right, &mut head),
                    graphemes::extension(encoded, right, &mut reference),
                    "{left:?} {right:?}"
                );
            }
        }
    }

    #[test]
    fn ascii_prefix_checks_the_real_previous_head_and_never_extends_a_prepend() {
        for (ch, accepted) in [('界', true), ('é', true), ('Ж', true), ('\u{600}', false)] {
            let mut s = screen();
            let mut input = NativeGraphemeInput::default();
            let w = write(&mut s, ch, GraphicProfile::Ember);
            input.observe_written(scope(), &s, &w).unwrap();
            assert!(!input.retire_ascii_prefix(NonZeroU64::new(2).unwrap(), &s, b"abc"));
            assert_eq!(
                input.retire_ascii_prefix(scope(), &s, b"abc"),
                accepted,
                "{ch:?}"
            );
            if !accepted {
                assert!(matches!(
                    input.admit(scope(), &s, 'a'),
                    Admission::Extension(_)
                ));
            }
        }
    }

    #[test]
    fn ascii_prefix_can_append_after_a_cluster_but_never_overwrite_it() {
        let mut s = screen();
        let mut input = NativeGraphemeInput::default();
        let w = write(&mut s, 'e', GraphicProfile::Ember);
        input.observe_written(scope(), &s, &w).unwrap();
        let p = extension(&mut input, &s, '\u{301}');
        input.commit_unchanged(scope(), &mut s, &p).unwrap();
        assert!(input.retire_ascii_prefix(scope(), &s, b"abc"));
        s.cursor_col = 0;
        assert!(!input.retire_ascii_prefix(scope(), &s, b"abc"));
        assert_eq!(s.grid.cluster_text(0, 0), Some("e\u{301}"));
    }

    #[test]
    fn exhausted_generation_never_reuses_an_old_plan_token() {
        let mut s = screen();
        let w = write(&mut s, 'e', GraphicProfile::Ember);
        let mut input = NativeGraphemeInput {
            generation: u64::MAX - 1,
            ..NativeGraphemeInput::default()
        };
        assert_eq!(
            input.observe_written(scope(), &s, &w),
            Err(AdmissionError::Exhausted)
        );
        assert!(matches!(input.admit(scope(), &s, 'A'), Admission::Scalar));
    }

    #[test]
    fn preflight_uses_hosted_reversible_presentation_classification() {
        let mut input = NativeGraphemeInput::default();
        for (ch, width, expected) in [
            ('✈', 1, true),
            ('🇨', 1, true),
            ('⌚', 2, true),
            ('1', 1, true),
            ('e', 1, false),
            ('A', 1, false),
            ('e', 0, false),
        ] {
            assert_eq!(input.presentation_can_change(ch, width), expected);
        }
    }

    #[test]
    fn noncanonical_physical_width_is_not_a_rich_anchor() {
        let mut s = screen();
        let mut op = GraphicWrite::new(GraphicProfile::Ember, &s, 'A', true, false, |_| 2);
        let mut mutation = None;
        while let Some(step) = op.step(&mut s) {
            if let GraphicStep::Written {
                mutation: written, ..
            } = step
            {
                mutation = Some(written);
            }
        }
        assert_eq!(
            NativeGraphemeInput::default().observe_written(scope(), &s, &mutation.unwrap()),
            Err(AdmissionError::InvalidWrite)
        );
    }
    struct Legacy {
        vt: NativeTerminal,
        writes: usize,
    }
    impl NativeTerminalHost for Legacy {
        fn native_terminal(&mut self) -> &mut NativeTerminal {
            &mut self.vt
        }
        fn native_effect(&mut self, e: NativeEffect<'_>) {
            if matches!(e, NativeEffect::Graphic(GraphicStep::Written { .. })) {
                self.writes += 1;
            }
        }
    }
    #[test]
    fn uni002_reproduces_legacy_gap_across_whole_scalar_and_byte_feeds() {
        for profile in [NativeProfile::Ember, NativeProfile::FrostLegacy] {
            for (name, text, width) in FIXTURES {
                let mut results = vec![];
                let mut placement_flags = vec![];
                for partition in 0..3 {
                    let mut legacy = Legacy {
                        vt: NativeTerminal::adopt(
                            profile,
                            screen(),
                            ProtocolState::default(),
                            Parser::with_bounded_profile(
                                ParserLimits {
                                    pending_bytes: 4096,
                                    kitty_recovery_bytes: 1024,
                                },
                                match profile {
                                    NativeProfile::Ember => ParserProfile::EmberV1,
                                    NativeProfile::FrostLegacy => ParserProfile::FrostLegacyV1,
                                },
                            )
                            .unwrap(),
                        ),
                        writes: 0,
                    };
                    let chunks: Vec<&[u8]> = match partition {
                        0 => vec![text.as_bytes()],
                        1 => text
                            .char_indices()
                            .map(|(i, c)| &text.as_bytes()[i..i + c.len_utf8()])
                            .collect(),
                        _ => text.as_bytes().chunks(1).collect(),
                    };
                    let mut prototype = screen();
                    let mut rich = NativeGraphemeInput::default();
                    let mut placement = None;
                    for bytes in chunks {
                        legacy.vt.parser.begin_feed();
                        let mut at = 0;
                        while at < bytes.len() {
                            let step = legacy.vt.parser.next(&bytes[at..]);
                            assert!(step.consumed > 0);
                            at += step.consumed;
                            let chars: Vec<char> = match step.event {
                                Some(Event::Print(c)) => vec![c],
                                Some(Event::Ascii(s)) => {
                                    s.iter().copied().map(char::from).collect()
                                }
                                None | Some(Event::Boundary) => vec![],
                                other => panic!("unexpected fixture event {other:?}"),
                            };
                            for ch in chars {
                                let op = GraphicWrite::new(
                                    match profile {
                                        NativeProfile::Ember => GraphicProfile::Ember,
                                        NativeProfile::FrostLegacy => GraphicProfile::FrostLegacy,
                                    },
                                    &legacy.vt.screen,
                                    ch,
                                    true,
                                    false,
                                    |c| c.width().unwrap_or(0),
                                );
                                NativeTerminal::graphic(&mut legacy, op);
                                match rich.admit(scope(), &prototype, ch) {
                                    Admission::Scalar => {
                                        let written = write(
                                            &mut prototype,
                                            ch,
                                            match profile {
                                                NativeProfile::Ember => GraphicProfile::Ember,
                                                NativeProfile::FrostLegacy => {
                                                    GraphicProfile::FrostLegacy
                                                }
                                            },
                                        );
                                        rich.observe_written(scope(), &prototype, &written)
                                            .unwrap();
                                    }
                                    Admission::Extension(plan)
                                        if plan.width_change() == WidthChange::Unchanged =>
                                    {
                                        rich.commit_unchanged(scope(), &mut prototype, &plan)
                                            .unwrap();
                                    }
                                    Admission::Extension(plan) => {
                                        assert_eq!(
                                            rich.commit_unchanged(scope(), &mut prototype, &plan),
                                            Err(AdmissionError::PlacementRequired)
                                        );
                                        placement = Some((plan.text().to_string(), plan.width()));
                                    }
                                    other => panic!("fixture admission rejected {other:?}"),
                                }
                            }
                        }
                    }
                    placement_flags.push(placement.is_some());
                    if let Some(plan) = placement {
                        assert_eq!(plan, (text.to_string(), width));
                        assert_eq!(prototype.cursor_col, 1);
                    } else {
                        assert_eq!(prototype.grid.cluster_text(0, 0), Some(text));
                        assert_eq!(prototype.cursor_col, width);
                    }
                    let copy: String = legacy.vt.screen.grid[0]
                        .iter()
                        .filter(|c| !c.flags.wide_continuation())
                        .map(|c| c.character)
                        .collect::<String>()
                        .trim_end()
                        .to_string();
                    results.push((copy, legacy.vt.screen.cursor_col));
                }
                assert!(results.windows(2).all(|p| p[0] == p[1]));
                let expected = match name {
                    "combining" => ("é", 1),
                    "zwj" => ("👩💻", 4),
                    "skin-tone" => ("👍🏽", 4),
                    "flag" => ("🇨🇳", 2),
                    "modified-zwj" => ("👩🏽💻", 6),
                    _ => ("✈", 1),
                };
                assert_eq!(
                    results[0],
                    (expected.0.to_string(), expected.1),
                    "{profile:?} {name}"
                );
                let mut hosted = crate::terminal::Terminal::new(2, 32).unwrap();
                hosted.enable_grapheme_clusters();
                hosted.feed(text.as_bytes()).unwrap();
                let frame = hosted.frame().unwrap();
                assert_eq!(frame.cursor().col, width);
                assert_eq!(frame.cluster_text(0, 0), Some(text));
                assert!(placement_flags.windows(2).all(|p| p[0] == p[1]));
                let native_heads = results[0].0.chars().count();
                if name == "flag" {
                    assert_eq!(native_heads, 2);
                    assert!(frame.rows()[0].cells[0].flags.wide());
                    assert!(frame.rows()[0].cells[1].flags.wide_continuation());
                }

                let hex =
                    |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
                println!("JTERM_NATIVE_GRAPHEME_GAP profile={profile:?} corpus={name} original_hex={} legacy_copy_hex={} legacy_columns={} hosted_columns={} legacy_scalar_heads={native_heads} partitions=3 rich_needs_placement={}",hex(text.as_bytes()),hex(results[0].0.as_bytes()),results[0].1,frame.cursor().col,placement_flags[0]);
            }
        }
    }
}

#[cfg(test)]
mod font_preference_tests {
    use super::prefers_emoji_font;

    #[test]
    fn selectors_stay_with_their_head_and_text_never_steals_emoji_fallback() {
        for text in ["😀", "👩🏽‍💻", "🇨🇳", "🏳️‍🌈", "1️⃣", "#\u{20e3}", "⌚", "❤‍🔥"]
        {
            assert!(
                prefers_emoji_font(text.chars().next().unwrap(), Some(text), true),
                "{text}"
            );
        }
        for text in [
            "⌚\u{fe0e}",
            "😀\u{fe0e}",
            "中",
            "क्‍ष",
            "A\u{fe0f}",
            "1",
            "1\u{fe0e}\u{20e3}",
        ] {
            assert!(
                !prefers_emoji_font(text.chars().next().unwrap(), Some(text), true),
                "{text}"
            );
        }
        assert!(prefers_emoji_font('♥', Some("♥\u{fe0f}"), false));
        assert!(!prefers_emoji_font('♥', None, false));
        assert!(!prefers_emoji_font('a', None, false));
        assert!(prefers_emoji_font('😀', None, true));
    }
}
