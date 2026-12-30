//! Immutable raw-cell paint values and their referenced style metadata.
use crate::{
    colors::ColorState,
    grid::{Color, CursorShape, RowComparison, TerminalCell, UnderlineColorRun, WrapMargin},
    hyperlink::{resolve_resource, retain_resources, HyperlinkResources},
    row_annotations::RowAnnotations,
    HyperlinkId, RowClusters,
};
use smallvec::SmallVec;
use std::{
    fmt,
    num::NonZeroU64,
    sync::{Arc, Weak},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Primary,
    Alternate,
}
/// Epoch is supplied by the owning publisher, never a pointer or grid dirty
/// version. This is a frame stream stamp, not a runtime or attachment lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub epoch: u64,
    pub revision: u64,
    pub layout: u64,
    pub screen: Screen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PublicationEpoch(NonZeroU64);
impl PublicationEpoch {
    pub(crate) fn from_raw(epoch: u64) -> Option<Self> {
        NonZeroU64::new(epoch).map(Self)
    }

    pub(crate) fn into_raw(self) -> u64 {
        self.0.get()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct FrameRevision(NonZeroU64);
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct LayoutRevision(NonZeroU64);

/// Stored in place of the raw public stamp. Only admitted values participate in
/// publication ordering; epoch, frame revision and layout cannot be interchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AdmittedStamp {
    pub(crate) epoch: PublicationEpoch,
    pub(crate) revision: FrameRevision,
    pub(crate) layout: LayoutRevision,
    screen: Screen,
}

impl TryFrom<Stamp> for AdmittedStamp {
    type Error = Error;

    fn try_from(stamp: Stamp) -> Result<Self, Self::Error> {
        Ok(Self {
            epoch: PublicationEpoch::from_raw(stamp.epoch).ok_or(Error::Revision)?,
            revision: FrameRevision(NonZeroU64::new(stamp.revision).ok_or(Error::Revision)?),
            layout: LayoutRevision(NonZeroU64::new(stamp.layout).ok_or(Error::Revision)?),
            screen: stamp.screen,
        })
    }
}

impl From<AdmittedStamp> for Stamp {
    fn from(stamp: AdmittedStamp) -> Self {
        Self {
            epoch: stamp.epoch.into_raw(),
            revision: stamp.revision.0.get(),
            layout: stamp.layout.0.get(),
            screen: stamp.screen,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub row: usize,
    pub col: usize,
    pub pending_wrap: bool,
    pub visible: bool,
    pub shape: CursorShape,
}
impl Cursor {
    /// Paint stays in the physical cell even when a protocol report adds a column.
    pub fn paint_position(self) -> (usize, usize) {
        (self.row, self.col)
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub cells: Arc<[TerminalCell]>,
    pub wrapped: bool,
}

impl Row {
    fn shares_cells_and_wrap(&self, other: &Self) -> bool {
        self.wrapped == other.wrapped && Arc::ptr_eq(&self.cells, &other.cells)
    }

    #[inline]
    fn same_content(&self, other: &Self, comparison: &mut RowComparison) -> bool {
        self.wrapped == other.wrapped
            && (Arc::ptr_eq(&self.cells, &other.cells)
                || comparison.equal(&self.cells, &other.cells))
    }
}

/// Borrowed physical cells and logical-text provenance of one visual row.
pub struct RowText<'a> {
    pub cells: &'a [TerminalCell],
    pub wrapped: bool,
    pub clusters: RowClusters<'a>,
    pub synthetic_gap: Option<usize>,
    pub synthetic_copy_suffix: Option<usize>,
}

impl<'a> RowText<'a> {
    /// Visit physical grapheme spans, including padding and synthetic gaps.
    pub fn into_graphemes(self) -> impl Iterator<Item = CellGrapheme<'a>> {
        row_graphemes(self.cells, self.clusters)
    }
}

/// One text span to shape and draw at a physical column. The head is
/// `cells[0]`, and `cells.len()` is the actual terminal advance (one or two).
/// Use this advance even if the font or a Unicode width table disagrees.
#[derive(Clone, Copy, Debug)]
pub struct CellGrapheme<'a> {
    pub column: usize,
    pub cells: &'a [TerminalCell],
    text: GraphemeText<'a>,
}

#[derive(Clone, Copy, Debug)]
enum GraphemeText<'a> {
    Scalar([u8; 4], u8),
    Cluster(&'a str),
}

impl CellGrapheme<'_> {
    /// Complete UTF-8 text, including retained variation selectors and joiners.
    pub fn text(&self) -> &str {
        match &self.text {
            GraphemeText::Scalar(bytes, len) => {
                std::str::from_utf8(&bytes[..usize::from(*len)]).expect("encoded scalar")
            }
            GraphemeText::Cluster(text) => text,
        }
    }
}

// Merge ordered annotations with the physical cells once. No row string,
// annotation copies, per-cell binary searches, or new segmentation pass.
pub(crate) fn row_graphemes<'a>(
    cells: &'a [TerminalCell],
    clusters: RowClusters<'a>,
) -> impl Iterator<Item = CellGrapheme<'a>> {
    let mut clusters = clusters.peekable();
    cells.iter().enumerate().filter_map(move |(column, cell)| {
        if cell.flags.wide_continuation() {
            return None;
        }
        while clusters.next_if(|&(at, _)| at < column).is_some() {}
        let text = if let Some((_, text)) = clusters.next_if(|&(at, _)| at == column) {
            GraphemeText::Cluster(text)
        } else {
            let mut bytes = [0; 4];
            let len = cell.character.encode_utf8(&mut bytes).len();
            GraphemeText::Scalar(bytes, len as u8)
        };
        let wide = cell.flags.wide()
            && cells
                .get(column + 1)
                .is_some_and(|tail| tail.flags.wide_continuation());
        Some(CellGrapheme {
            column,
            cells: &cells[column..=column + usize::from(wide)],
            text,
        })
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WrapProvenance {
    pub(crate) synthetic_gaps: u128,
    pub(crate) resized_boundaries: u128,
}

#[derive(Clone, Copy, Default)]
struct CapturedRows {
    // Public stream stamps can be reused by independently constructed terminals.
    lineage: Option<NonZeroU64>,
    // When present, touched covers every paint change since this capture.
    oldest_base: Option<FrameRevision>,
    touched: u128,
}

#[derive(Clone)]
pub struct CellFrame {
    stamp: AdmittedStamp,
    cols: usize,
    rows: Arc<[Row]>,
    cursor: Cursor,
    cursor_blink: bool,
    reverse_video: bool,
    wrap_provenance: WrapProvenance,
    copy_suffixes: Option<Arc<[Option<usize>]>>,
    underline_colors: Option<UnderlineRows>,
    hyperlinks: Option<HyperlinkResources>,
    annotations: Option<AnnotationRows>,
    paint_colors: Option<Arc<ColorState>>,
    captured: CapturedRows,
    // Comparison order only. This is not part of paint or delta identity.
    pub(crate) probe_column: u16,
}

impl PartialEq for CellFrame {
    fn eq(&self, other: &Self) -> bool {
        self.stamp == other.stamp
            && self.cols == other.cols
            && self.rows == other.rows
            && self.cursor == other.cursor
            && self.cursor_blink == other.cursor_blink
            && self.reverse_video == other.reverse_video
            && self.wrap_provenance == other.wrap_provenance
            && self.copy_suffixes == other.copy_suffixes
            && self.underline_colors == other.underline_colors
            && self.hyperlinks == other.hyperlinks
            && self.annotations == other.annotations
            && self.paint_colors == other.paint_colors
    }
}

impl Eq for CellFrame {}

impl fmt::Debug for CellFrame {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("CellFrame");
        debug
            .field("stamp", &self.stamp)
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .field("cursor", &self.cursor)
            .field("cursor_blink", &self.cursor_blink)
            .field("reverse_video", &self.reverse_video);
        if let Some(underline_colors) = &self.underline_colors {
            debug.field("underline_colors", underline_colors);
        }
        if let Some(hyperlinks) = &self.hyperlinks {
            debug.field("hyperlink_count", &hyperlinks.len());
        }
        if let Some(annotations) = &self.annotations {
            debug.field("annotations", annotations);
        }
        debug.finish()
    }
}

type RowMetadata<T> = Arc<[Option<Arc<T>>]>;
pub(crate) type UnderlineRows = RowMetadata<[UnderlineColorRun]>;
pub(crate) type AnnotationRows = RowMetadata<RowAnnotations>;

fn same_shared_table<T: ?Sized>(before: &Option<Arc<T>>, after: &Option<Arc<T>>) -> bool {
    match (before, after) {
        (Some(before), Some(after)) => Arc::ptr_eq(before, after),
        (None, None) => true,
        _ => false,
    }
}

// Consecutive complete deltas can each advance by one line.
// Keep a private table private so the next edit need not detach all rows.
// The packet may finish the previous line before starting the new one.
fn shift_rows(rows: &mut [Row], patches: &[(usize, Row)]) -> bool {
    debug_assert_eq!(rows.len(), patches.len());
    if rows.len() < 3 {
        return false;
    }
    let end = rows.len() - 2;
    if !rows[1..=end]
        .iter()
        .zip(&patches[..end])
        .all(|(before, (_, after))| before.shares_cells_and_wrap(after))
    {
        return false;
    }
    rows.rotate_left(1);
    for (row, (_, patch)) in rows[end..].iter_mut().zip(&patches[end..]) {
        *row = patch.clone();
    }
    true
}

// The caller validates that all edit/patch indices are in bounds and that
// each metadata patch belongs to an edited row. A raw row replacement clears
// its metadata unless the delta explicitly supplies a replacement.
fn patch_row_metadata<T: ?Sized>(
    table: &mut Option<RowMetadata<T>>,
    edited: &[(usize, Row)],
    changes: &MetadataChanges<Arc<T>>,
    row_count: usize,
    keep_private: bool,
) {
    let fallback;
    let patches = match changes {
        MetadataChanges::Sparse(patches) => patches,
        MetadataChanges::Full(rows) if rows.len() == row_count && edited.len() == row_count => {
            // An edit can detach this table independently of the cells.
            // Verify its own surviving entries before moving them.
            if keep_private {
                if let Some(target) = table.as_mut().and_then(Arc::get_mut) {
                    let end = row_count.saturating_sub(2);
                    if end > 0
                        && target[1..=end]
                            .iter()
                            .zip(&rows[..end])
                            .all(|(before, after)| same_shared_table(before, after))
                    {
                        target.rotate_left(1);
                        target[end..].clone_from_slice(&rows[end..]);
                    } else {
                        target.clone_from_slice(rows);
                    }
                    return;
                }
            }
            *table = Some(rows.clone());
            return;
        }
        // The public edits can be shortened after capture. Missing edits
        // on undecorated rows must preserve their original metadata.
        MetadataChanges::Full(rows) => {
            fallback = rows
                .iter()
                .enumerate()
                .filter_map(|(i, value)| value.as_ref().map(|value| (i, value.clone())))
                .collect();
            &fallback
        }
    };
    if patches.is_empty() {
        if edited.len() == row_count {
            *table = None;
            return;
        }
        if table
            .as_ref()
            .is_none_or(|rows| edited.iter().all(|(index, _)| rows[*index].is_none()))
        {
            return;
        }
    } else if let Some(table) = table.as_ref() {
        // Patches are unique and validated against the edit set, even for
        // reordered rows. Every decoration must match, and no other edited
        // row can have a decoration that would be cleared by its replacement.
        let unchanged = patches.iter().all(|(index, value)| {
            table[*index]
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, value))
        });
        if unchanged
            && (patches.len() == edited.len()
                || patches.len() == edited.iter().filter(|(i, _)| table[*i].is_some()).count())
        {
            return;
        }
    }
    // A receiver can own these tables independently of the cell rows.
    // Detach only if a snapshot still shares the table being changed.
    let target = match table.as_mut().and_then(Arc::get_mut) {
        Some(rows) => rows,
        None if patches.len() == row_count => {
            // delta_to emits metadata in row order. Build a complete
            // replacement directly without cloning discarded rows.
            *table = Some(
                patches
                    .iter()
                    .map(|(_, patch)| Some(patch.clone()))
                    .collect(),
            );
            return;
        }
        None => Arc::make_mut(table.get_or_insert_with(|| (0..row_count).map(|_| None).collect())),
    };
    if patches.len() != edited.len() {
        for (index, _) in edited {
            target[*index] = None;
        }
    }
    for (index, patch) in patches {
        target[*index] = Some(patch.clone());
    }
    if patches.is_empty() && target.iter().all(Option::is_none) {
        *table = None;
    }
}

#[inline(never)]
fn retain_delta_hyperlinks(
    resources: &HyperlinkResources,
    rows: &[Row],
) -> Option<HyperlinkResources> {
    retain_resources(
        resources,
        rows.iter()
            .flat_map(|row| row.cells.iter().map(|cell| cell.hyperlink_id)),
    )
}

fn same_underline_runs(
    before: Option<&Arc<[UnderlineColorRun]>>,
    after: Option<&Arc<[UnderlineColorRun]>>,
) -> bool {
    match (before, after) {
        (Some(before), Some(after)) => before == after,
        (Some(runs), None) | (None, Some(runs)) => runs.is_empty(),
        (None, None) => true,
    }
}

pub(crate) fn underline_color_at(runs: &[UnderlineColorRun], col: usize) -> Option<Color> {
    let run = runs.get(runs.partition_point(|run| usize::from(run.end) <= col))?;
    (usize::from(run.start) <= col).then_some(run.color)
}

fn valid_underline_colors(runs: &[UnderlineColorRun], cols: usize) -> bool {
    let mut previous_end = 0;
    runs.iter().all(|run| {
        let valid = run.start >= previous_end
            && run.start < run.end
            && usize::from(run.end) <= cols
            && run.color != Color::Default;
        previous_end = run.end;
        valid
    })
}

#[cfg(test)]
#[test]
fn recapture_validates_changed_metadata_geometry_and_current_limits() {
    let limits = Limits {
        max_rows: 2,
        max_cols: 4,
        max_cells: 8,
    };
    let stamp = Stamp {
        epoch: 1,
        revision: 1,
        layout: 1,
        screen: Screen::Primary,
    };
    let cursor = Cursor {
        row: 0,
        col: 0,
        pending_wrap: false,
        visible: true,
        shape: CursorShape::Block,
    };
    let rows: Arc<[Row]> = vec![
        Row {
            cells: vec![TerminalCell::default(); 4].into(),
            wrapped: false
        };
        2
    ]
    .into();
    let colors: UnderlineRows = vec![
        Some(
            vec![UnderlineColorRun {
                start: 0,
                end: 4,
                color: Color::Red,
            }]
            .into(),
        ),
        None,
    ]
    .into();
    let base = CellFrame::new_with_underline_colors(
        stamp,
        4,
        rows.clone(),
        cursor,
        limits,
        Some(colors.clone()),
        None,
    )
    .unwrap();
    let capture = |cols, rows, cursor, limits, colors| {
        CellFrame::new_with_underline_colors(stamp, cols, rows, cursor, limits, colors, Some(&base))
    };
    assert_eq!(
        capture(4, rows.clone(), cursor, limits, Some(colors.clone())),
        Ok(base.clone())
    );
    let invalid: UnderlineRows = vec![
        colors[0].clone(),
        Some(
            vec![UnderlineColorRun {
                start: 0,
                end: 5,
                color: Color::Blue,
            }]
            .into(),
        ),
    ]
    .into();
    assert_eq!(
        capture(4, rows.clone(), cursor, limits, Some(invalid)),
        Err(Error::Bounds)
    );
    assert_eq!(
        capture(3, rows.clone(), cursor, limits, Some(colors.clone())),
        Err(Error::Bounds)
    );
    assert_eq!(
        capture(
            4,
            rows.clone(),
            cursor,
            Limits {
                max_cells: 7,
                ..limits
            },
            Some(colors.clone())
        ),
        Err(Error::Bounds)
    );
    assert_eq!(
        capture(4, rows, Cursor { col: 4, ..cursor }, limits, Some(colors)),
        Err(Error::Cursor)
    );
    assert!(!base.cursor_blink());
    let blinking = base
        .recapture_cursor(2, cursor, None)
        .unwrap()
        .with_cursor_blink(true);
    let delta = base.delta_to(&blinking).unwrap();
    assert!(delta.rows.is_empty());
    assert_eq!(base.apply(&delta, limits), Ok(blinking.clone()));
    let inherited = Delta::new(
        blinking.stamp(),
        Stamp {
            revision: 3,
            ..blinking.stamp()
        },
        cursor,
        Vec::new(),
    );
    let inherited = blinking.apply(&inherited, limits).unwrap();
    assert!(inherited.cursor_blink());
    let steady = inherited
        .recapture_cursor(4, cursor, None)
        .unwrap()
        .with_cursor_blink(false);
    assert_eq!(
        inherited.apply(&inherited.delta_to(&steady).unwrap(), limits),
        Ok(steady)
    );
}
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_rows: usize,
    pub max_cols: usize,
    pub max_cells: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Bounds,
    Cursor,
    Revision,
    Base,
    Layout,
    Duplicate,
}
#[derive(Clone, Debug)]
pub struct Delta {
    pub base: Stamp,
    pub next: Stamp,
    pub cursor: Cursor,
    pub rows: Vec<(usize, Row)>,
    // Only full-height updates can share a producer's entire row table.
    complete_rows: Option<Weak<[Row]>>,
    properties: Option<FrameProperties>,
    underline_colors: MetadataChanges<Arc<[UnderlineColorRun]>>,
    hyperlinks: HyperlinkDelta,
    annotations: MetadataChanges<Arc<RowAnnotations>>,
}

// Captured deltas carry all of these together. A raw delta has none and
// inherits the base frame's state except for edited copy boundaries.
#[derive(Clone, Debug)]
struct FrameProperties {
    cursor_blink: bool,
    reverse_video: bool,
    wrap_provenance: WrapProvenance,
    copy_suffixes: Option<Arc<[Option<usize>]>>,
    paint_colors: Option<Arc<ColorState>>,
}

#[derive(Clone, Debug)]
enum MetadataChanges<T> {
    Sparse(Vec<(usize, T)>),
    Full(Arc<[Option<T>]>),
}

impl<T> MetadataChanges<T> {
    // Sparse deltas are built incrementally. A full table is installed
    // directly when the scan already proved every row changed.
    fn patches_mut(&mut self) -> &mut Vec<(usize, T)> {
        let Self::Sparse(patches) = self else {
            unreachable!("complete metadata has no incremental edits");
        };
        patches
    }

    fn is_empty(&self) -> bool {
        matches!(self, Self::Sparse(patches) if patches.is_empty())
    }

    // On a full redraw an empty sparse list clears the table. Nonempty
    // sparse patches may still share unchanged decorations with the base.
    fn replaces_table(&self) -> bool {
        self.is_empty() || matches!(self, Self::Full(_))
    }

    fn any(&self, mut check: impl FnMut(usize, &T) -> bool) -> bool {
        match self {
            Self::Sparse(patches) => patches.iter().any(|(i, value)| check(*i, value)),
            Self::Full(rows) => rows
                .iter()
                .enumerate()
                .any(|(i, value)| value.as_ref().is_some_and(|value| check(i, value))),
        }
    }
}

#[derive(Clone, Debug)]
enum HyperlinkDelta {
    Inherit,
    Snapshot(Option<HyperlinkResources>),
}

impl Delta {
    /// Construct raw cell changes without explicit text or underline decoration.
    pub fn new(base: Stamp, next: Stamp, cursor: Cursor, rows: Vec<(usize, Row)>) -> Self {
        Self {
            base,
            next,
            cursor,
            rows,
            complete_rows: None,
            properties: None,
            underline_colors: MetadataChanges::Sparse(Vec::new()),
            hyperlinks: HyperlinkDelta::Inherit,
            annotations: MetadataChanges::Sparse(Vec::new()),
        }
    }

    // Validate ordered patches and their live destination in one pass.
    fn ordered_replacement(&self, base: &CellFrame) -> Option<Arc<[Row]>> {
        let hint = self.complete_rows.as_ref()?;
        if self.rows.len() != base.rows.len() {
            return None;
        }
        let rows = hint.upgrade()?;
        (rows.len() == self.rows.len()
            && self.rows.iter().zip(rows.iter()).enumerate().all(
                |(slot, ((index, patch), row))| {
                    slot == *index
                        && patch.cells.len() == base.cols
                        && row.shares_cells_and_wrap(patch)
                },
            ))
        .then_some(rows)
    }

    // Public patches can be removed, reordered, or rewritten. Check their
    // actual cell allocations and wrap bits after validating every index.
    fn matching_rows(&self, height: usize) -> Option<Arc<[Row]>> {
        if self.rows.len() != height {
            return None;
        }
        let rows = self.complete_rows.as_ref()?.upgrade()?;
        (rows.len() == height
            && self
                .rows
                .iter()
                .all(|(index, patch)| rows[*index].shares_cells_and_wrap(patch)))
        .then_some(rows)
    }

    fn reserve_changed_rows(&mut self, frame: &CellFrame, indices: &[u8]) {
        fn count<T: ?Sized>(table: &Option<RowMetadata<T>>, indices: &[u8]) -> usize {
            table.as_ref().map_or(0, |rows| {
                indices
                    .iter()
                    .filter(|&&i| rows[usize::from(i)].is_some())
                    .count()
            })
        }

        self.rows.reserve_exact(indices.len());
        self.underline_colors
            .patches_mut()
            .reserve_exact(count(&frame.underline_colors, indices));
        self.annotations
            .patches_mut()
            .reserve_exact(count(&frame.annotations, indices));
    }

    fn push_row(&mut self, frame: &CellFrame, index: usize, row: &Row) {
        self.rows.push((index, row.clone()));
        if let Some(runs) = frame.underline_row(index) {
            self.underline_colors
                .patches_mut()
                .push((index, runs.clone()));
        }
        if let Some(line) = frame.row_annotations(index) {
            self.annotations.patches_mut().push((index, line.clone()));
        }
    }
}
impl CellFrame {
    pub fn new(
        stamp: Stamp,
        cols: usize,
        rows: Arc<[Row]>,
        cursor: Cursor,
        limits: Limits,
    ) -> Result<Self, Error> {
        Self::new_with_underline_colors(stamp, cols, rows, cursor, limits, None, None)
    }

    pub(crate) fn new_with_underline_colors(
        stamp: Stamp,
        cols: usize,
        rows: Arc<[Row]>,
        cursor: Cursor,
        limits: Limits,
        underline_colors: Option<UnderlineRows>,
        previous: Option<&Self>,
    ) -> Result<Self, Error> {
        let stamp = stamp.try_into()?;
        let previous =
            previous.filter(|frame| frame.cols == cols && frame.rows.len() == rows.len());
        if cols == 0
            || rows.is_empty()
            || cols > limits.max_cols
            || rows.len() > limits.max_rows
            || rows
                .len()
                .checked_mul(cols)
                .is_none_or(|n| n > limits.max_cells)
            || (!previous.is_some_and(|frame| Arc::ptr_eq(&frame.rows, &rows))
                && rows.iter().any(|r| r.cells.len() != cols))
        {
            return Err(Error::Bounds);
        }
        if cursor.row >= rows.len() || cursor.col >= cols {
            return Err(Error::Cursor);
        }
        if let Some(colors) = &underline_colors {
            let previous_colors = previous.and_then(|frame| frame.underline_colors.as_ref());
            let shared_table = previous_colors.is_some_and(|old| Arc::ptr_eq(old, colors));
            if colors.len() != rows.len()
                || (!shared_table
                    && colors.iter().enumerate().any(|(row, runs)| {
                        let Some(runs) = runs else { return false };
                        let old = previous_colors.and_then(|table| table[row].as_ref());
                        !old.is_some_and(|old| Arc::ptr_eq(old, runs))
                            && !valid_underline_colors(runs, cols)
                    }))
            {
                return Err(Error::Bounds);
            }
        }
        Ok(Self {
            stamp,
            cols,
            rows,
            cursor,
            cursor_blink: false,
            reverse_video: false,
            wrap_provenance: WrapProvenance::default(),
            copy_suffixes: None,
            underline_colors,
            hyperlinks: None,
            paint_colors: None,
            annotations: None,
            captured: CapturedRows::default(),
            probe_column: 0,
        })
    }
    /// Exclusive physical copy endpoint of a certified synthetic blank suffix.
    /// Pixels and physical column addressing remain unchanged.
    pub fn synthetic_copy_suffix_start(&self, row: usize) -> Option<usize> {
        self.rows.get(row).filter(|line| line.wrapped)?;
        self.copy_suffixes.as_ref()?.get(row).copied().flatten()
    }

    pub(crate) fn with_copy_suffixes(mut self, suffixes: Option<Arc<[Option<usize>]>>) -> Self {
        self.copy_suffixes = suffixes;
        self.captured = CapturedRows::default();
        self
    }

    pub(crate) fn shared_copy_suffixes(&self) -> Option<&Arc<[Option<usize>]>> {
        self.copy_suffixes.as_ref()
    }

    pub(crate) fn copy_suffixes(&self) -> Option<&[Option<usize>]> {
        self.copy_suffixes.as_deref()
    }

    pub(crate) fn with_wrap_provenance(mut self, provenance: WrapProvenance) -> Self {
        self.wrap_provenance = provenance;
        self.captured = CapturedRows::default();
        self
    }

    pub(crate) fn wrap_provenance(&self) -> WrapProvenance {
        self.wrap_provenance
    }

    /// Rows whose last column was skipped when a wide glyph wrapped early.
    pub fn synthetic_wrap_gaps(&self) -> u128 {
        self.wrap_provenance.synthetic_gaps
    }

    /// Provenance stamped with the captured row. Raw constructors carry no wrap proof.
    pub fn wrap_margin(&self, row: usize) -> WrapMargin {
        let Some(line) = self.rows.get(row).filter(|line| line.wrapped) else {
            return WrapMargin::Unknown;
        };
        let bit = if row < u128::BITS as usize {
            1 << row
        } else {
            0
        };
        if self.wrap_provenance.resized_boundaries & bit != 0 {
            WrapMargin::Resized
        } else if self.wrap_provenance.synthetic_gaps & bit != 0 {
            WrapMargin::SyntheticGap
        } else if line
            .cells
            .last()
            .is_some_and(TerminalCell::is_written_space)
        {
            WrapMargin::WrittenSpace
        } else {
            WrapMargin::Unknown
        }
    }

    pub fn stamp(&self) -> Stamp {
        self.stamp.into()
    }
    pub(crate) fn admitted_stamp(&self) -> AdmittedStamp {
        self.stamp
    }
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }
    pub fn shared_rows(&self) -> Arc<[Row]> {
        Arc::clone(&self.rows)
    }
    /// Updates must have strictly increasing, in-bounds row indices.
    /// `dirty_rows` estimates update density; an upper bound is sufficient.
    pub(crate) fn update_rows(
        &self,
        mut updates: impl Iterator<Item = (usize, Row)>,
        dirty_rows: usize,
    ) -> Arc<[Row]> {
        let Some((index, row)) = updates.next() else {
            return self.shared_rows();
        };
        if dirty_rows < (self.rows.len() / 4).max(2) {
            let mut rows: Arc<[Row]> = Arc::from(self.rows.as_ref());
            let target = Arc::get_mut(&mut rows).expect("new row table is unique");
            target[index] = row;
            for (index, row) in updates {
                target[index] = row;
            }
            return rows;
        }
        debug_assert!(index < self.rows.len());
        let mut pending = Some((index, row));
        // Mapping the existing slice retains its exact length, allowing Arc
        // collection to fill the final allocation directly. Only retained
        // rows clone their cell Arc; replacements move into their slots.
        let rows = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, before)| {
                if pending.as_ref().is_some_and(|(next, _)| *next == index) {
                    let (_, row) = pending.take().expect("matching pending row");
                    pending = updates.next();
                    debug_assert!(pending
                        .as_ref()
                        .is_none_or(|(next, _)| *next > index && *next < self.rows.len()));
                    row
                } else {
                    before.clone()
                }
            })
            .collect();
        debug_assert!(pending.is_none());
        rows
    }
    pub fn cols(&self) -> usize {
        self.cols
    }
    pub fn cursor(&self) -> Cursor {
        self.cursor
    }

    /// The publication's requested cursor blinking mode, independent of UI phase.
    pub fn cursor_blink(&self) -> bool {
        self.cursor_blink
    }

    /// Global screen reversal captured independently of configured colors.
    pub fn reverse_video(&self) -> bool {
        self.reverse_video
    }

    pub(crate) fn with_reverse_video(mut self, reverse: bool) -> Self {
        self.reverse_video = reverse;
        self
    }

    pub(crate) fn with_cursor_blink(mut self, blink: bool) -> Self {
        self.cursor_blink = blink;
        self
    }

    pub(crate) fn recapture_cursor(
        &self,
        revision: u64,
        cursor: Cursor,
        paint_colors: Option<Arc<ColorState>>,
    ) -> Result<Self, Error> {
        let stamp = self.admit_delta_stamp(Stamp {
            revision,
            ..self.stamp()
        })?;
        if cursor.row >= self.rows.len() || cursor.col >= self.cols {
            return Err(Error::Cursor);
        }
        Ok(Self {
            stamp,
            cols: self.cols,
            rows: self.shared_rows(),
            cursor,
            cursor_blink: self.cursor_blink,
            reverse_video: self.reverse_video,
            wrap_provenance: self.wrap_provenance,
            copy_suffixes: self.copy_suffixes.clone(),
            underline_colors: self.shared_underline_rows(),
            hyperlinks: self.shared_hyperlinks(),
            annotations: self.shared_annotations(),
            paint_colors,
            captured: CapturedRows::default(),
            probe_column: self.probe_column,
        })
    }

    /// Colors captured with this immutable publication.
    pub fn paint_colors(&self) -> Option<&ColorState> {
        self.paint_colors.as_deref()
    }

    /// Resolve RGB ink, paper and underline at a physical cell. Includes
    /// reverse video, inverse and conceal, with engine defaults for an
    /// unthemed frame. Out-of-bounds coordinates return `None`.
    pub fn resolved_colors(
        &self,
        row: usize,
        col: usize,
    ) -> Option<crate::colors::ResolvedCellColors> {
        crate::colors::resolve_cell_colors(
            self.paint_colors(),
            self.reverse_video(),
            &self.rows.get(row)?.cells,
            col,
            self.underline_color(row, col),
        )
    }

    pub(crate) fn with_paint_colors(mut self, colors: Option<Arc<ColorState>>) -> Self {
        self.paint_colors = colors;
        self
    }

    /// Conservative application-storage charge for decoded rows and metadata.
    /// Image raster backing is charged by its owning image store.
    pub fn retained_delivery_bytes(&self) -> usize {
        let header = 2 * size_of::<usize>();
        let rows = self.rows.len().saturating_mul(
            size_of::<Row>() + header + self.cols.saturating_mul(size_of::<TerminalCell>()),
        );
        let underlines = self.underline_colors.as_ref().map_or(0, |table| {
            header
                + table.len() * size_of::<Option<Arc<[UnderlineColorRun]>>>()
                + table
                    .iter()
                    .flatten()
                    .map(|runs| header + std::mem::size_of_val(runs.as_ref()))
                    .sum::<usize>()
        });
        let links = self.hyperlinks.as_ref().map_or(0, |table| {
            header
                + std::mem::size_of_val(table.as_ref())
                + table
                    .iter()
                    .map(|(_, uri)| header + uri.len())
                    .sum::<usize>()
        });
        let annotations = self.annotations.as_ref().map_or(0, |table| {
            header
                + table.len() * size_of::<Option<Arc<RowAnnotations>>>()
                + table
                    .iter()
                    .flatten()
                    .map(|row| row.retained_bytes())
                    .sum::<usize>()
        });
        rows + underlines
            + links
            + annotations
            + header
            + size_of::<Self>()
            + self
                .paint_colors
                .as_ref()
                .map_or(0, |_| header + size_of::<ColorState>())
    }

    pub(crate) fn with_hyperlinks(mut self, hyperlinks: Option<HyperlinkResources>) -> Self {
        self.hyperlinks = hyperlinks;
        self
    }

    pub(crate) fn shared_hyperlinks(&self) -> Option<HyperlinkResources> {
        self.hyperlinks.clone()
    }

    /// Resolve a validated target referenced by this immutable frame.
    pub fn hyperlink_target(&self, id: HyperlinkId) -> Option<&str> {
        resolve_resource(&self.hyperlinks, id)
    }

    /// Complete text at a multi-scalar grapheme head. Single-scalar and
    /// continuation cells remain represented by `rows()`.
    pub fn cluster_text(&self, row: usize, column: usize) -> Option<&str> {
        self.row_annotations(row)?.text(column)
    }

    /// Multi-scalar grapheme heads in physical column order, or an empty iterator.
    pub fn row_clusters(&self, row: usize) -> RowClusters<'_> {
        self.row_annotations(row)
            .map_or_else(RowClusters::default, |row| row.texts())
    }

    /// All text heads in paint order, including spaces. Wide continuations
    /// belong to their lead. An out-of-bounds row yields an empty iterator.
    ///
    /// ```
    /// use jterm_engine::terminal::Terminal;
    /// let mut term = Terminal::new(1, 4).unwrap();
    /// term.enable_grapheme_clusters();
    /// term.feed("A👩🏽‍💻B".as_bytes()).unwrap();
    /// let frame = term.frame().unwrap();
    /// let emoji = frame.row_graphemes(0).nth(1).unwrap();
    /// assert_eq!((emoji.column, emoji.cells.len(), emoji.text()), (1, 2, "👩🏽‍💻"));
    /// ```
    pub fn row_graphemes(&self, row: usize) -> impl Iterator<Item = CellGrapheme<'_>> {
        let cells = self
            .rows
            .get(row)
            .map_or(&[][..], |line| line.cells.as_ref());
        row_graphemes(cells, self.row_clusters(row))
    }

    /// Whether the publication has any per-cell resource annotations.
    pub fn has_annotations(&self) -> bool {
        self.annotations.is_some()
    }

    /// Inline image references published with exactly this cell row.
    pub fn inline_image_rows(
        &self,
        row: usize,
    ) -> impl Iterator<Item = (usize, crate::terminal::InlineImageRow)> + '_ {
        self.row_annotations(row)
            .into_iter()
            .flat_map(|row| row.image_rows())
    }

    /// Image resource and vertical slice at each annotated physical column.
    pub fn inline_images(
        &self,
        row: usize,
    ) -> impl Iterator<Item = (usize, &crate::terminal::InlineImage, u16)> + '_ {
        self.row_annotations(row)
            .into_iter()
            .flat_map(|row| row.images())
    }

    pub(crate) fn row_annotations(&self, row: usize) -> Option<&Arc<RowAnnotations>> {
        self.annotations.as_ref()?.get(row)?.as_ref()
    }

    pub(crate) fn shared_annotations(&self) -> Option<AnnotationRows> {
        self.annotations.clone()
    }

    pub(crate) fn with_annotations(mut self, annotations: Option<AnnotationRows>) -> Self {
        debug_assert!(annotations.as_ref().is_none_or(|annotations| {
            annotations.len() == self.rows.len()
                && annotations
                    .iter()
                    .zip(self.rows.iter())
                    .all(|(line, row)| line.as_ref().is_none_or(|line| line.valid_for(&row.cells)))
        }));
        self.annotations = annotations;
        self.captured = CapturedRows::default();
        self
    }

    /// Explicit underline color at an original physical viewport coordinate.
    pub fn underline_color(&self, row: usize, col: usize) -> Option<Color> {
        underline_color_at(self.underline_color_runs(row), col)
    }

    pub fn underline_color_runs(&self, row: usize) -> &[UnderlineColorRun] {
        self.underline_row(row).map_or(&[], Arc::as_ref)
    }

    pub(crate) fn underline_row(&self, row: usize) -> Option<&Arc<[UnderlineColorRun]>> {
        self.underline_colors.as_ref()?.get(row)?.as_ref()
    }

    pub(crate) fn shared_underline_rows(&self) -> Option<UnderlineRows> {
        self.underline_colors.clone()
    }
    /// Fresh publication in the same stream. Screen/layout changes require a full frame.
    pub fn delta_to(&self, next: &Self) -> Result<Delta, Error> {
        let next_stamp = next.stamp();
        self.validate_delta_frame(next)?;
        let mut delta = Delta::new(self.stamp(), next_stamp, next.cursor, Vec::new());
        delta.hyperlinks = HyperlinkDelta::Snapshot(next.shared_hyperlinks());
        delta.properties = Some(FrameProperties {
            cursor_blink: next.cursor_blink,
            reverse_video: next.reverse_video,
            wrap_provenance: next.wrap_provenance,
            copy_suffixes: next.copy_suffixes.clone(),
            paint_colors: next.paint_colors.clone(),
        });
        if self.shares_paint_rows(next) {
            return Ok(delta);
        }
        if self.can_use_captured_rows(next) {
            for (index, after) in self.changed_captured_rows(next) {
                delta.push_row(next, index, after);
            }
            debug_assert!(self
                .changed_rows(next)
                .map(|(index, _)| index)
                .eq(delta.rows.iter().map(|(index, _)| *index)));
        } else if let Some(indices) = self.scan_into(next, &mut [0; 128]) {
            // A scroll or redraw can change every row. Keep the immutable
            // decoration tables instead of copying each entry into a patch.
            if indices.len() == next.rows.len() {
                delta.rows = next.rows.iter().cloned().enumerate().collect();
                if let Some(colors) = next.shared_underline_rows() {
                    delta.underline_colors = MetadataChanges::Full(colors);
                }
                if let Some(lines) = next.shared_annotations() {
                    delta.annotations = MetadataChanges::Full(lines);
                }
            } else {
                delta.reserve_changed_rows(next, indices);
                for &index in indices {
                    let index = usize::from(index);
                    delta.push_row(next, index, &next.rows[index]);
                }
            }
        } else {
            for (index, after) in self.changed_rows(next) {
                delta.push_row(next, index, after);
            }
        }
        // In-flight publications keep the destination frame alive. A weak
        // reference lets receivers use its table without pinning the cells.
        // Bound the backing storage held by an expired weak reference.
        if delta.rows.len() == next.rows.len() && delta.rows.len() <= 128 {
            delta.complete_rows = Some(Arc::downgrade(&next.rows));
        }
        Ok(delta)
    }

    pub(crate) fn with_captured_rows(
        mut self,
        lineage: Option<NonZeroU64>,
        parent: Option<&Self>,
        mut touched: u128,
    ) -> Self {
        let oldest_base = parent.filter(|_| touched.count_ones() <= 8).map(|parent| {
            let union = touched | parent.captured.touched;
            // Keep skipped captures cheap while bounding the work for the
            // most common consumer, which compares adjacent frames.
            if let Some(oldest) = parent.captured.oldest_base {
                if parent.captured.lineage == lineage && union.count_ones() <= 4 {
                    touched = union;
                    return oldest;
                }
            }
            parent.stamp.revision
        });
        self.captured = CapturedRows {
            lineage,
            oldest_base,
            touched,
        };
        self
    }

    /// Indices of rows whose cells, wrapping, margin provenance or decorations
    /// changed. Uses the same stream/revision/layout checks as `delta_to`,
    /// without constructing a delta or cloning row/resource metadata.
    #[inline]
    pub fn changed_row_indices(&self, next: &Self) -> Result<Vec<usize>, Error> {
        self.validate_delta_frame(next)?;
        if self.shares_paint_rows(next) {
            return Ok(Vec::new());
        }
        if self.can_use_captured_rows(next) {
            let changed: Vec<_> = self
                .changed_captured_rows(next)
                .map(|(index, _)| index)
                .collect();
            debug_assert!(self
                .changed_rows(next)
                .map(|(index, _)| index)
                .eq(changed.iter().copied()));
            return Ok(changed);
        }
        Ok(self.scan_changed_row_indices(next))
    }

    // Keep the complete scan out of the inlined sparse path.
    #[inline(never)]
    fn scan_changed_row_indices(&self, next: &Self) -> Vec<usize> {
        if let Some(indices) = self.scan_into(next, &mut [0; 128]) {
            return indices.iter().copied().map(usize::from).collect();
        }
        self.changed_rows(next).map(|(index, _)| index).collect()
    }

    // A hosted viewport fits in 128 bytes of row indices. Compare each
    // row once and size the output from actual changes, even for a redraw
    // with gaps. Taller public frames keep the unrestricted iterator.
    fn scan_into<'a>(&self, next: &Self, indices: &'a mut [u8; 128]) -> Option<&'a [u8]> {
        if self.rows.len() > indices.len() {
            return None;
        }
        let mut count = 0;
        for (index, _) in self.changed_rows(next) {
            indices[count] = index as u8;
            count += 1;
        }
        Some(&indices[..count])
    }

    /// Check whether a row can use the same paint and resource references in
    /// another frame. The caller owns stream admission and palette comparison.
    pub fn shares_row_paint_with(&self, index: usize, other: &Self, target: usize) -> bool {
        let Some((before, after)) = self.rows.get(index).zip(other.rows.get(target)) else {
            return false;
        };
        before.shares_cells_and_wrap(after)
            && same_underline_runs(self.underline_row(index), other.underline_row(target))
            && self.row_annotations(index) == other.row_annotations(target)
            && (same_shared_table(&self.hyperlinks, &other.hyperlinks) || {
                let mut checked_link = HyperlinkId::NONE;
                before.cells.iter().all(|cell| {
                    let id = cell.hyperlink_id;
                    if id.is_none() || id == checked_link {
                        return true;
                    }
                    // A link typically spans several cells of an immutable row.
                    checked_link = id;
                    self.hyperlink_target(id) == other.hyperlink_target(id)
                })
            })
    }

    fn validate_delta_frame(&self, next: &Self) -> Result<(), Error> {
        self.admit_delta_stamp(next.stamp())?;
        if self.cols != next.cols || self.rows.len() != next.rows.len() {
            return Err(Error::Layout);
        }
        Ok(())
    }

    fn shares_paint_rows(&self, next: &Self) -> bool {
        Arc::ptr_eq(&self.rows, &next.rows)
            && self.wrap_provenance == next.wrap_provenance
            && self.copy_suffixes == next.copy_suffixes
            && same_shared_table(&self.underline_colors, &next.underline_colors)
            && same_shared_table(&self.annotations, &next.annotations)
    }

    fn can_use_captured_rows(&self, next: &Self) -> bool {
        next.captured
            .oldest_base
            .is_some_and(|base| base <= self.stamp.revision)
            && self.captured.lineage.is_some()
            && self.captured.lineage == next.captured.lineage
            && self.copy_suffixes == next.copy_suffixes
    }

    fn changed_captured_rows<'a>(
        &'a self,
        next: &'a Self,
    ) -> impl Iterator<Item = (usize, &'a Row)> + 'a {
        let margins = (self.wrap_provenance.synthetic_gaps ^ next.wrap_provenance.synthetic_gaps)
            | (self.wrap_provenance.resized_boundaries ^ next.wrap_provenance.resized_boundaries);
        let mut comparison = RowComparison::from_column(next.probe_column);
        let mut candidates = next.captured.touched | margins;
        std::iter::from_fn(move || {
            if candidates == 0 {
                return None;
            }
            let index = candidates.trailing_zeros() as usize;
            candidates &= candidates - 1;
            Some(index)
        })
        .filter_map(move |index| {
            let after = &next.rows[index];
            (!self.rows[index].same_content(after, &mut comparison)
                || margins & (1 << index) != 0
                || !same_underline_runs(self.underline_row(index), next.underline_row(index))
                || self.row_annotations(index) != next.row_annotations(index))
            .then_some((index, after))
        })
    }

    fn changed_rows<'a>(&'a self, next: &'a Self) -> impl Iterator<Item = (usize, &'a Row)> + 'a {
        let same_underlines = same_shared_table(&self.underline_colors, &next.underline_colors);
        let same_annotations = same_shared_table(&self.annotations, &next.annotations);
        let changed_margins = (self.wrap_provenance.synthetic_gaps
            ^ next.wrap_provenance.synthetic_gaps)
            | (self.wrap_provenance.resized_boundaries ^ next.wrap_provenance.resized_boundaries);
        let mut comparison = RowComparison::default();
        self.rows
            .iter()
            .zip(next.rows.iter())
            .enumerate()
            .filter(move |(index, (before, after))| {
                !before.same_content(after, &mut comparison)
                    || self.synthetic_copy_suffix_start(*index)
                        != next.synthetic_copy_suffix_start(*index)
                    || (*index < u128::BITS as usize && changed_margins & (1 << index) != 0)
                    || (!same_underlines
                        && !same_underline_runs(
                            self.underline_row(*index),
                            next.underline_row(*index),
                        ))
                    || (!same_annotations
                        && self.row_annotations(*index) != next.row_annotations(*index))
            })
            .map(|(index, (_, after))| (index, after))
    }
    fn admit_delta_stamp(&self, next: Stamp) -> Result<AdmittedStamp, Error> {
        // Keep malformed raw-delta error precedence: a mismatched stream or
        // layout (including zero) outranks an invalid next revision.
        let raw = self.stamp();
        if next.epoch != raw.epoch || next.layout != raw.layout || next.screen != raw.screen {
            return Err(Error::Layout);
        }
        let revision = FrameRevision(NonZeroU64::new(next.revision).ok_or(Error::Revision)?);
        if revision <= self.stamp.revision {
            return Err(Error::Revision);
        }
        Ok(AdmittedStamp {
            revision,
            ..self.stamp
        })
    }
    /// Budget checks precede scratch/copy allocation; rejection leaves the original intact.
    pub fn apply(&self, delta: &Delta, limits: Limits) -> Result<Self, Error> {
        // An immutable full update can start with the destination table.
        // Avoid cloning the old rows and decorations just to discard them.
        // Leave decoration-only edits on the normal sharing path.
        if delta.complete_rows.is_some()
            && delta.rows.len() == self.rows.len()
            && matches!(delta.hyperlinks, HyperlinkDelta::Snapshot(None))
            && delta.underline_colors.replaces_table()
            && delta.annotations.replaces_table()
            && !self.rows[0].shares_cells_and_wrap(&delta.rows[0].1)
        {
            let next = self.admit_delta(delta, limits)?;
            if let Some(rows) = delta.ordered_replacement(self) {
                self.validate_details(delta, |index| rows.get(index))?;
                // Snapshot links and complete properties are always set
                // together by delta_to. Raw deltas never reach this branch.
                let mut frame = Self {
                    rows,
                    underline_colors: None,
                    annotations: None,
                    hyperlinks: None,
                    copy_suffixes: None,
                    paint_colors: None,
                    ..*self
                };
                frame.publish_delta(next, delta, false);
                return Ok(frame);
            }
        }
        let mut frame = self.clone();
        frame.apply_delta(delta, limits, false)?;
        Ok(frame)
    }

    fn admit_delta(&self, delta: &Delta, limits: Limits) -> Result<AdmittedStamp, Error> {
        if delta.base != self.stamp() {
            return Err(Error::Base);
        }
        let next = self.admit_delta_stamp(delta.next)?;
        // The base may have been admitted under a larger budget. Check the
        // current budget before allocating either the seen table or copied rows.
        if self.cols > limits.max_cols
            || self.rows.len() > limits.max_rows
            || self
                .rows
                .len()
                .checked_mul(self.cols)
                .is_none_or(|n| n > limits.max_cells)
            || delta.rows.len() > self.rows.len()
        {
            return Err(Error::Bounds);
        }
        Ok(next)
    }

    fn validate_details<'a>(
        &self,
        delta: &Delta,
        patch_at: impl Fn(usize) -> Option<&'a Row>,
    ) -> Result<(), Error> {
        if delta.cursor.row >= self.rows.len() || delta.cursor.col >= self.cols {
            return Err(Error::Cursor);
        }
        if delta.underline_colors.any(|index, runs| {
            patch_at(index).is_none() || !valid_underline_colors(runs, self.cols)
        }) {
            return Err(Error::Bounds);
        }
        // On a one-line scroll a decoration and its cells can travel
        // together. The previous frame already admitted that immutable
        // pair. Check every other line against its actual public patch.
        let previous = match &delta.annotations {
            MetadataChanges::Full(_) => self.annotations.as_deref(),
            MetadataChanges::Sparse(_) => None,
        };
        if delta.annotations.any(|index, line| {
            patch_at(index).is_none_or(|row| {
                let carried = previous
                    .and_then(|lines| lines.get(index + 1))
                    .and_then(Option::as_ref)
                    .is_some_and(|old| {
                        Arc::ptr_eq(old, line)
                            && Arc::ptr_eq(&self.rows[index + 1].cells, &row.cells)
                    });
                !carried && !line.valid_for(&row.cells)
            })
        }) {
            return Err(Error::Bounds);
        }
        Ok(())
    }

    fn apply_delta(
        &mut self,
        delta: &Delta,
        limits: Limits,
        after_single: bool,
    ) -> Result<(), Error> {
        let next = self.admit_delta(delta, limits)?;
        // A single patch cannot be a duplicate. Keep it directly instead
        // of initializing an index the height of the whole viewport.
        let mut edited = SmallVec::<[Option<&Row>; 128]>::new();
        let mut ordered = false;
        // The count only selects a strategy. Mutation still requires Arc::get_mut.
        let replacement = if delta.complete_rows.is_some() && Arc::strong_count(&self.rows) > 1 {
            delta.ordered_replacement(self)
        } else {
            None
        };
        let single = match delta.rows.as_slice() {
            [] => None,
            [(index, row)] => {
                if *index >= self.rows.len() || row.cells.len() != self.cols {
                    return Err(Error::Bounds);
                }
                Some((*index, row))
            }
            // A complete in-order replacement is already indexed. Check
            // every row, including its width. Fall back to the usual
            // validation order on any mismatch to preserve error precedence.
            patches
                if replacement.is_some()
                    || patches.len() == self.rows.len()
                        && patches.iter().enumerate().all(|(slot, (index, row))| {
                            slot == *index && row.cells.len() == self.cols
                        }) =>
            {
                ordered = true;
                None
            }
            patches => {
                edited.resize(self.rows.len(), None);
                for (index, row) in patches {
                    if *index >= self.rows.len() || row.cells.len() != self.cols {
                        return Err(Error::Bounds);
                    }
                    if edited[*index].replace(row).is_some() {
                        return Err(Error::Duplicate);
                    }
                }
                None
            }
        };
        let patch_at = |index: usize| match single {
            Some((at, row)) => (index == at).then_some(row),
            None if ordered => delta.rows.get(index).map(|(_, row)| row),
            None => edited.get(index).copied().flatten(),
        };
        self.validate_details(delta, patch_at)?;
        // Only delta_to sets Snapshot, always with complete frame properties.
        // Both fields are private. Raw deltas inherit links and still need
        // the copy suffix and wrap provenance updates below. Keep one-row
        // viewports on the full-update path so they can share the new table.
        if let Some((index, row)) = single {
            if self.rows.len() > 1 && matches!(delta.hyperlinks, HyperlinkDelta::Snapshot(None)) {
                if let Some(rows) = Arc::get_mut(&mut self.rows) {
                    rows[index] = row.clone();
                    self.hyperlinks = None;
                    self.publish_delta(next, delta, after_single);
                    return Ok(());
                }
            }
        }
        let resources = match &delta.hyperlinks {
            HyperlinkDelta::Inherit => &self.hyperlinks,
            HyperlinkDelta::Snapshot(resources) => resources,
        };
        // Even a decoration-only edit carries a complete row. A matching
        // cell allocation and wrap bit prove the row table can stay shared.
        // Always use the validated patches: callers can edit public rows.
        let replace_rows = delta
            .rows
            .iter()
            .any(|(index, row)| !self.rows[*index].shares_cells_and_wrap(row));
        let links_survive = resources.as_ref().is_some_and(|resources| {
            if !self
                .hyperlinks
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, resources))
            {
                return false;
            }
            if !replace_rows {
                return true;
            }
            // If an ID might disappear with an edited row, check the new
            // row table after applying all edits. Read the old cells first.
            let compare_links = delta.rows.len() <= resources.len();
            delta.rows.iter().all(|(index, row)| {
                self.rows[*index]
                    .cells
                    .iter()
                    .zip(row.cells.iter())
                    .all(|(old, new)| {
                        old.hyperlink_id.is_none()
                            || (compare_links && old.hyperlink_id == new.hyperlink_id)
                    })
            })
        });

        // Nothing below can reject the delta. A receiver may own the only
        // reference to its row table between snapshots. In that case replace
        // just the edited rows without cloning every untouched cell Arc.
        let shifted = replace_rows
            && ordered
            && replacement.is_none()
            && Arc::get_mut(&mut self.rows).is_some_and(|rows| shift_rows(rows, &delta.rows));
        if replace_rows && !shifted {
            if let Some(rows) = replacement.or_else(|| delta.matching_rows(self.rows.len())) {
                self.rows = rows;
            } else if let Some(rows) = Arc::get_mut(&mut self.rows) {
                for (index, row) in &delta.rows {
                    rows[*index] = row.clone();
                }
            } else if let Some((index, row)) = single {
                self.rows = self.rows[..index]
                    .iter()
                    .chain(std::iter::once(row))
                    .chain(&self.rows[index + 1..])
                    .cloned()
                    .collect();
            } else if ordered {
                self.rows = delta.rows.iter().map(|(_, row)| row.clone()).collect();
            } else {
                self.rows = self
                    .rows
                    .iter()
                    .zip(edited.iter())
                    .map(|(before, patch)| patch.unwrap_or(before).clone())
                    .collect();
            }
        }
        self.hyperlinks = if links_survive {
            resources.clone()
        } else {
            resources
                .as_ref()
                .and_then(|targets| retain_delta_hyperlinks(targets, &self.rows))
        };
        if delta.properties.is_none() {
            let replaced = delta.rows.iter().fold(0, |mask, (row, _)| {
                if *row < u128::BITS as usize {
                    mask | (1 << row)
                } else {
                    mask
                }
            });
            // A raw delta supplies neither evidence of a gap nor proof that a
            // previously resized boundary became safe to join.
            self.wrap_provenance.synthetic_gaps &= !replaced;
            if let Some(suffixes) = &mut self.copy_suffixes {
                // Raw row replacements invalidate only their own copy endpoints.
                // Cursor moves and edits elsewhere leave even shared tables intact.
                if delta.rows.iter().any(|(row, _)| suffixes[*row].is_some()) {
                    if suffixes
                        .iter()
                        .enumerate()
                        .any(|(i, suffix)| suffix.is_some() && patch_at(i).is_none())
                    {
                        let target = Arc::make_mut(suffixes);
                        for (row, _) in &delta.rows {
                            target[*row] = None;
                        }
                    } else {
                        self.copy_suffixes = None;
                    }
                }
            }
        }
        self.publish_delta(next, delta, after_single || shifted);
        Ok(())
    }

    fn publish_delta(&mut self, next: AdmittedStamp, delta: &Delta, keep_private: bool) {
        if !delta.rows.is_empty() {
            // Keep private decorations through a run of verified scrolls.
            // Unrelated full redraws still return to sharing after one edit.
            if self.underline_colors.is_some() || !delta.underline_colors.is_empty() {
                patch_row_metadata(
                    &mut self.underline_colors,
                    &delta.rows,
                    &delta.underline_colors,
                    self.rows.len(),
                    keep_private,
                );
            }
            if self.annotations.is_some() || !delta.annotations.is_empty() {
                patch_row_metadata(
                    &mut self.annotations,
                    &delta.rows,
                    &delta.annotations,
                    self.rows.len(),
                    keep_private,
                );
            }
        }
        self.stamp = next;
        self.cursor = delta.cursor;
        if let Some(properties) = &delta.properties {
            self.cursor_blink = properties.cursor_blink;
            self.reverse_video = properties.reverse_video;
            self.wrap_provenance = properties.wrap_provenance;
            self.copy_suffixes.clone_from(&properties.copy_suffixes);
            self.paint_colors.clone_from(&properties.paint_colors);
        }
        self.captured = CapturedRows::default();
        self.probe_column = 0;
    }
}
/// Receiver does not invent epochs: reconnect must explicitly bind an expected epoch.
pub struct Receiver {
    epoch: Option<PublicationEpoch>,
    frame: Option<CellFrame>,
    // Allocation hint only. Rejected updates leave it unchanged.
    after_single: bool,
}
impl Receiver {
    pub fn new(epoch: u64) -> Self {
        Self {
            epoch: PublicationEpoch::from_raw(epoch),
            frame: None,
            after_single: false,
        }
    }
    pub fn frame(&self) -> Option<&CellFrame> {
        self.frame.as_ref()
    }
    pub fn full(&mut self, frame: CellFrame) -> Result<(), Error> {
        if Some(frame.stamp.epoch) != self.epoch
            || self
                .frame
                .as_ref()
                .is_some_and(|old| frame.stamp.revision <= old.stamp.revision)
        {
            return Err(Error::Revision);
        }
        if self.frame.as_ref().is_some_and(|old| {
            frame.stamp.layout < old.stamp.layout
                || (frame.stamp.layout == old.stamp.layout
                    && (frame.cols != old.cols || frame.rows.len() != old.rows.len()))
        }) {
            return Err(Error::Layout);
        }
        self.frame = Some(frame);
        self.after_single = false;
        Ok(())
    }
    pub fn delta(&mut self, delta: &Delta, limits: Limits) -> Result<(), Error> {
        self.frame
            .as_mut()
            .ok_or(Error::Base)?
            .apply_delta(delta, limits, self.after_single)?;
        self.after_single = delta.rows.len() == 1;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn shared_cells_require_the_same_row_decoration_and_link_targets() {
    let mut terminal = crate::terminal::Terminal::new(3, 12).unwrap();
    terminal.enable_hyperlinks(|_, _| true);
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    terminal
        .feed(
            concat!(
                "\x1b]8;;https://example.test/one\x07\x1b[4;58;5;33mXYZ\x1b]8;;\x07 ",
                "\x1b]8;;https://example.test/two\x07QRST\x1b]8;;\x07",
            )
            .as_bytes(),
        )
        .unwrap();
    let base = terminal.frame().unwrap();
    assert!(base.shares_row_paint_with(0, &base, 0));
    assert!(!base.shares_row_paint_with(0, &base, base.rows().len()));

    let link = base.rows()[0].cells[0].hyperlink_id;
    let mut targets = base.shared_hyperlinks().unwrap().to_vec();
    assert_eq!(targets.len(), 2);
    let copied_targets = base.clone().with_hyperlinks(Some(targets.clone().into()));
    assert!(base.shares_row_paint_with(0, &copied_targets, 0));

    targets[1].1 = Arc::from("https://example.test/changed");
    let changed_later_target = base.clone().with_hyperlinks(Some(targets.into()));
    assert!(!base.shares_row_paint_with(0, &changed_later_target, 0));

    let changed_target = base.clone().with_hyperlinks(Some(Arc::from([(
        link,
        Arc::from("https://example.test/two"),
    )])));
    assert!(!base.shares_row_paint_with(0, &changed_target, 0));

    let mut changed_underline = base.clone();
    changed_underline.underline_colors = None;
    assert!(!base.shares_row_paint_with(0, &changed_underline, 0));

    let mut line = RowAnnotations::default();
    line.set(0, Arc::from("X\u{301}"));
    let changed_cluster =
        base.clone()
            .with_annotations(Some(Arc::from([Some(Arc::new(line)), None, None])));
    assert!(!base.shares_row_paint_with(0, &changed_cluster, 0));
}

#[cfg(test)]
#[test]
fn applying_cursor_only_delta_reuses_rows_and_preserves_paint_metadata() {
    let mut terminal = crate::terminal::Terminal::new(3, 8).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, _| true);
    terminal
        .feed(b"\x1b]8;;https://example.test/old\x07\x1b[4;58;2;12;34;56mX\x1b[0m\x1b]8;;\x07")
        .unwrap();
    let base = terminal.frame().unwrap();
    terminal.feed(b"\x1b[2;3H").unwrap();
    let next = terminal.frame().unwrap();
    let delta = base.delta_to(&next).unwrap();
    assert!(delta.rows.is_empty());
    let applied = base
        .apply(
            &delta,
            Limits {
                max_rows: 3,
                max_cols: 8,
                max_cells: 24,
            },
        )
        .unwrap();
    assert!(Arc::ptr_eq(&base.shared_rows(), &applied.shared_rows()));
    assert!(Arc::ptr_eq(
        base.hyperlinks.as_ref().unwrap(),
        applied.hyperlinks.as_ref().unwrap()
    ));
    assert_eq!(applied, next);
    assert_eq!(
        applied.underline_color_runs(0),
        base.underline_color_runs(0)
    );
}

#[cfg(test)]
#[test]
fn captured_row_hints_cover_skips_and_reset_when_paint_spreads() {
    let mut terminal = crate::terminal::Terminal::new(12, 16).unwrap();
    let before = terminal.frame().unwrap();
    terminal.feed(b"\x1b[2;1HA").unwrap();
    let first = terminal.frame().unwrap();
    terminal.feed(b"\x1b[4;1HB").unwrap();
    let second = terminal.frame().unwrap();
    terminal.feed(b"\x1b[2;1H\x1b[K").unwrap();
    let reverted = terminal.frame().unwrap();

    assert_eq!(reverted.captured.oldest_base, Some(before.stamp.revision));
    assert_eq!(before.changed_row_indices(&reverted).unwrap(), [3]);
    assert_eq!(first.changed_row_indices(&reverted).unwrap(), [1, 3]);
    assert_eq!(second.changed_row_indices(&reverted).unwrap(), [1]);
    let limits = Limits {
        max_rows: 12,
        max_cols: 16,
        max_cells: 192,
    };
    for (base, expected) in [(&before, &[3][..]), (&first, &[1, 3]), (&second, &[1])] {
        let delta = base.delta_to(&reverted).unwrap();
        assert!(delta
            .rows
            .iter()
            .map(|(index, _)| *index)
            .eq(expected.iter().copied()));
        assert_eq!(base.apply(&delta, limits).unwrap(), reverted);
    }

    terminal.feed(b"\x1b[5;1HC\x1b[6;1HD\x1b[7;1HE").unwrap();
    let wider = terminal.frame().unwrap();
    assert_eq!(wider.captured.oldest_base, Some(reverted.stamp.revision));
    assert_eq!(before.changed_row_indices(&wider).unwrap(), [3, 4, 5, 6]);
    assert_eq!(reverted.changed_row_indices(&wider).unwrap(), [4, 5, 6]);
}

#[cfg(test)]
#[test]
fn matching_stream_stamps_do_not_share_capture_hints_across_terminals() {
    let mut source = crate::terminal::Terminal::new(128, 8).unwrap();
    let mut other = crate::terminal::Terminal::new(128, 8).unwrap();
    source.feed(b"\x1b[128;1HA").unwrap();
    other.feed(b"\x1b[128;1HB").unwrap();
    let base = source.frame().unwrap();
    assert_eq!(base.stamp(), other.frame().unwrap().stamp());
    other.feed(b"\x1b[1;1HC").unwrap();
    let next = other.frame().unwrap();
    assert_eq!(next.captured.oldest_base, Some(base.stamp.revision));
    assert!(!base.can_use_captured_rows(&next));
    let delta = base.delta_to(&next).unwrap();
    assert!(delta.rows.iter().map(|(index, _)| *index).eq([0, 127]));
    assert_eq!(
        base.apply(
            &delta,
            Limits {
                max_rows: 128,
                max_cols: 8,
                max_cells: 1024,
            },
        )
        .unwrap(),
        next,
    );
}

#[cfg(test)]
#[test]
fn changed_row_indices_match_delta_rows_and_admission_errors() {
    let mut terminal = crate::terminal::Terminal::new(3, 8).unwrap();
    terminal.enable_underline_colors();
    terminal.feed(b"\x1b[4;58;2;12;34;56mX\x1b[1;1H").unwrap();
    let base = terminal.frame().unwrap();
    let check = |next: &CellFrame| {
        assert_eq!(
            base.changed_row_indices(next),
            base.delta_to(next).map(|delta| delta
                .rows
                .into_iter()
                .map(|(index, _)| index)
                .collect())
        );
    };
    check(&base);
    terminal.feed(b"\x1b[2;3H").unwrap();
    check(&terminal.frame().unwrap());
    terminal
        .feed(b"\x1b[1;1H\x1b[58;2;99;88;77mX\x1b[1;1H")
        .unwrap();
    let decorated = terminal.frame().unwrap();
    assert_eq!(base.rows(), decorated.rows());
    assert_eq!(base.changed_row_indices(&decorated), Ok(vec![0]));
    check(&decorated);
    terminal.feed(b"\x1b[3;1HY").unwrap();
    check(&terminal.frame().unwrap());
    terminal.resize(3, 7).unwrap();
    check(&terminal.frame().unwrap());
}

#[cfg(test)]
#[test]
fn cursor_only_delta_admits_resource_replacement_and_inherited_targets() {
    let mut terminal = crate::terminal::Terminal::new(3, 8).unwrap();
    terminal.enable_hyperlinks(|_, _| true);
    terminal
        .feed(b"\x1b]8;;https://example.test/old\x07X\x1b]8;;\x07")
        .unwrap();
    let base = terminal.frame().unwrap();
    terminal.feed(b"\x1b[2;3H").unwrap();
    let next = terminal.frame().unwrap();
    let limits = Limits {
        max_rows: 3,
        max_cols: 8,
        max_cells: 24,
    };
    let id = base.rows()[0].cells[0].hyperlink_id;
    let inherited = Delta::new(base.stamp(), next.stamp(), next.cursor(), Vec::new());
    let inherited_frame = base.apply(&inherited, limits).unwrap();
    assert_eq!(inherited_frame, next);
    assert!(Arc::ptr_eq(
        base.hyperlinks.as_ref().unwrap(),
        inherited_frame.hyperlinks.as_ref().unwrap()
    ));

    let mut changed = base.delta_to(&next).unwrap();
    changed.hyperlinks = HyperlinkDelta::Snapshot(Some(Arc::from([
        (id, Arc::from("https://example.test/new")),
        (
            HyperlinkId::from_raw(4096),
            Arc::from("https://example.test/unused"),
        ),
    ])));
    let replaced = base.apply(&changed, limits).unwrap();
    assert_eq!(
        replaced.hyperlink_target(id),
        Some("https://example.test/new")
    );
    assert_eq!(replaced.hyperlink_target(HyperlinkId::from_raw(4096)), None);
    assert_eq!(replaced.rows(), base.rows());
    assert!(!Arc::ptr_eq(
        base.hyperlinks.as_ref().unwrap(),
        replaced.hyperlinks.as_ref().unwrap()
    ));
}

#[cfg(test)]
#[test]
fn delta_reuses_links_outside_edited_rows_and_releases_the_last_reference() {
    let mut terminal = crate::terminal::Terminal::new(3, 8).unwrap();
    terminal.enable_hyperlinks(|_, _| true);
    terminal
        .feed(b"\x1b]8;;https://example.test/link\x07X\x1b]8;;\x07")
        .unwrap();
    let before = terminal.frame().unwrap();
    terminal.feed(b"\x1b[2;1HY").unwrap();
    let after = terminal.frame().unwrap();
    let limits = Limits {
        max_rows: 3,
        max_cols: 8,
        max_cells: 24,
    };
    let delta = before.delta_to(&after).unwrap();
    let applied = before.apply(&delta, limits).unwrap();
    assert_eq!(applied, after);
    assert!(Arc::ptr_eq(
        before.hyperlinks.as_ref().unwrap(),
        applied.hyperlinks.as_ref().unwrap()
    ));

    terminal.feed(b"\x1b[1;1H\x1b[2K").unwrap();
    let erased = terminal.frame().unwrap();
    let mut delta = after.delta_to(&erased).unwrap();
    delta.hyperlinks = HyperlinkDelta::Inherit;
    let applied = after.apply(&delta, limits).unwrap();
    let id = before.rows()[0].cells[0].hyperlink_id;
    assert_eq!(applied, erased);
    assert_eq!(applied.hyperlink_target(id), None);
}

#[cfg(test)]
#[test]
fn retained_link_target_is_released_when_its_last_frame_drops() {
    const URI: &str = "https://example.test/held-frame";
    let retained = {
        let mut terminal = crate::terminal::Terminal::new(3, 12).unwrap();
        terminal.enable_hyperlinks(|_, _| true);
        terminal
            .feed(format!("\x1b]8;;{URI}\x07label\x1b]8;;\x07").as_bytes())
            .unwrap();
        let old = terminal.frame().unwrap();
        terminal.feed(b"\x1b[2J\x1b[3J").unwrap();
        let id = old.rows()[0].cells[0].hyperlink_id;
        assert_eq!(terminal.frame().unwrap().hyperlink_target(id), None);
        old
    };
    let id = retained.rows()[0].cells[0].hyperlink_id;
    let target = retained
        .hyperlinks
        .as_ref()
        .unwrap()
        .iter()
        .find(|(candidate, _)| *candidate == id)
        .unwrap();
    let recorded = Arc::downgrade(&target.1);
    assert_eq!(retained.hyperlink_target(id), Some(URI));
    assert!(recorded.upgrade().is_some());
    drop(retained);
    assert!(recorded.upgrade().is_none());
}

#[cfg(test)]
#[test]
fn receiver_reuses_unique_decorations_and_isolates_retained_snapshots() {
    let limits = Limits {
        max_rows: 3,
        max_cols: 12,
        max_cells: 36,
    };
    for changed in [1, 3] {
        let mut terminal = crate::terminal::Terminal::new(3, 12).unwrap();
        terminal.enable_underline_colors();
        terminal.enable_grapheme_clusters();
        let mut paint = |count, color, mark| {
            for row in 1..=count {
                terminal
                    .feed(format!("\x1b[{row};1H\x1b[4;58;5;{color}me{mark}\x1b[0m").as_bytes())
                    .unwrap();
            }
            terminal.frame().unwrap()
        };
        let initial = paint(3, 33, '\u{301}');
        let first = paint(changed, 44, '\u{308}');
        let last = paint(changed, 55, '\u{300}');
        let mut delta = initial.delta_to(&first).unwrap();
        delta.rows.reverse();
        let mut receiver = Receiver::new(initial.stamp().epoch);
        receiver.full(initial).unwrap();
        let tables = |frame: &CellFrame| {
            (
                frame.underline_colors.as_ref().unwrap().as_ptr(),
                frame.annotations.as_ref().unwrap().as_ptr(),
            )
        };
        let original = tables(receiver.frame().unwrap());
        receiver.delta(&delta, limits).unwrap();
        assert_eq!(receiver.frame(), Some(&first));
        assert_eq!(tables(receiver.frame().unwrap()), original);

        let retained = receiver.frame().unwrap().clone();
        receiver
            .delta(&first.delta_to(&last).unwrap(), limits)
            .unwrap();
        let updated = tables(receiver.frame().unwrap());
        assert_ne!(updated.0, original.0);
        assert_ne!(updated.1, original.1);
        assert_eq!(receiver.frame(), Some(&last));
        assert_eq!(retained, first);

        // Raw replacements clear touched rows, dropping each table only
        // when its last decorated row disappears.
        for row in 0..3 {
            let frame = receiver.frame().unwrap();
            let mut next = frame.stamp();
            next.revision += 1;
            let raw = Delta::new(
                frame.stamp(),
                next,
                frame.cursor(),
                vec![(row, frame.rows()[row].clone())],
            );
            receiver.delta(&raw, limits).unwrap();
            let current = receiver.frame().unwrap();
            assert!(current.underline_row(row).is_none());
            assert!(current.row_annotations(row).is_none());
            if row < 2 {
                assert_eq!(tables(current), updated);
            } else {
                assert!(current.underline_colors.is_none());
                assert!(current.annotations.is_none());
            }
        }
    }
}

#[cfg(test)]
#[test]
fn sparse_delta_shares_untouched_underline_and_cluster_tables() {
    let mut terminal = crate::terminal::Terminal::new(6, 16).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    terminal
        .feed("\x1b[4;58;5;33munderlined\x1b[0m\x1b[2;1He\u{301}".as_bytes())
        .unwrap();
    let before = terminal.frame().unwrap();
    terminal.feed(b"\x1b[6;1Hupdate").unwrap();
    let after = terminal.frame().unwrap();
    let limits = Limits {
        max_rows: 6,
        max_cols: 16,
        max_cells: 96,
    };
    let delta = before.delta_to(&after).unwrap();
    assert_eq!(delta.rows[0].0, 5);
    assert_eq!(delta.rows.len(), 1);
    let applied = before.apply(&delta, limits).unwrap();
    assert_eq!(applied, after);
    assert!(Arc::ptr_eq(
        before.underline_colors.as_ref().unwrap(),
        applied.underline_colors.as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(
        before.annotations.as_ref().unwrap(),
        applied.annotations.as_ref().unwrap()
    ));

    // A replacement restores only explicitly transported metadata. Updating
    // the underline must not clone the separate, untouched cluster table.
    terminal.feed(b"\x1b[1;1H\x1b[4;58;5;44mu\x1b[0m").unwrap();
    let recolored = terminal.frame().unwrap();
    let delta = applied.delta_to(&recolored).unwrap();
    let updated = applied.apply(&delta, limits).unwrap();
    assert_eq!(updated, recolored);
    assert!(!Arc::ptr_eq(
        applied.underline_colors.as_ref().unwrap(),
        updated.underline_colors.as_ref().unwrap()
    ));
    assert!(Arc::ptr_eq(
        applied.annotations.as_ref().unwrap(),
        updated.annotations.as_ref().unwrap()
    ));

    let mut stamp = updated.stamp();
    stamp.revision += 1;
    let raw = Delta::new(
        updated.stamp(),
        stamp,
        updated.cursor(),
        vec![
            (0, updated.rows()[0].clone()),
            (1, updated.rows()[1].clone()),
        ],
    );
    let stripped = updated.apply(&raw, limits).unwrap();
    assert_eq!(stripped.rows(), updated.rows());
    assert!(stripped.underline_colors.is_none());
    assert!(stripped.annotations.is_none());
}

#[cfg(test)]
#[test]
fn status_edits_share_unchanged_decorations_but_recheck_removed_links() {
    let mut terminal = crate::terminal::Terminal::new(4, 16).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    terminal.enable_hyperlinks(|_, _| true);
    for row in [2, 4] {
        terminal
            .feed(
                format!(
                    "\x1b[{row};1H\x1b]8;;https://example.test/{row}\x07build\x1b]8;;\x07\x1b[4;58;5;33me\u{301}\x1b[0m"
                )
                .as_bytes(),
            )
            .unwrap();
    }
    let limits = Limits {
        max_rows: 4,
        max_cols: 16,
        max_cells: 64,
    };
    let before = terminal.frame().unwrap();
    terminal.feed(b"\x1b[1;8Hdone\x1b[4;8Hqueued").unwrap();
    let after = terminal.frame().unwrap();
    let mut delta = before.delta_to(&after).unwrap();
    delta.rows.reverse();
    let applied = before.apply(&delta, limits).unwrap();
    assert_eq!(applied, after);
    assert!(Arc::ptr_eq(
        before.underline_colors.as_ref().unwrap(),
        applied.underline_colors.as_ref().unwrap(),
    ));
    assert!(Arc::ptr_eq(
        before.annotations.as_ref().unwrap(),
        applied.annotations.as_ref().unwrap(),
    ));

    // A raw edit without metadata clears the original decoration even
    // when every explicit patch still shares its Arc with the base.
    delta.rows[1] = (1, before.rows()[1].clone());
    let cleared = before.apply(&delta, limits).unwrap();
    assert_eq!(cleared.cluster_text(1, 5), None);
    assert!(cleared.underline_color_runs(1).is_empty());
    assert_eq!(cleared.cluster_text(3, 5), Some("e\u{301}"));

    // Public row patches can change after capture. An erased link must
    // release its target even when the delta carries the base's link table.
    let removed = before.rows()[3].cells[0].hyperlink_id;
    let retained = before.rows()[1].cells[0].hyperlink_id;
    assert_eq!(delta.rows[0].0, 3);
    Arc::make_mut(&mut delta.rows[0].1.cells)[..5].fill(TerminalCell::default());
    let stripped = before.apply(&delta, limits).unwrap();
    assert_eq!(stripped.hyperlink_target(removed), None);
    assert_eq!(
        stripped.hyperlink_target(retained),
        Some("https://example.test/2")
    );
    assert_eq!(
        applied.hyperlink_target(removed),
        Some("https://example.test/4")
    );
}

#[cfg(test)]
#[test]
fn full_plain_delta_replaces_every_decorated_row_in_order() {
    let mut terminal = crate::terminal::Terminal::new(12, 16).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    for row in 1..=12 {
        terminal
            .feed(format!("\x1b[{row};1H\x1b[4;58;5;33mX\u{301}\x1b[m").as_bytes())
            .unwrap();
    }
    let decorated = terminal.frame().unwrap();
    assert!(decorated.underline_colors.is_some() && decorated.annotations.is_some());
    for row in 1..=12 {
        terminal
            .feed(format!("\x1b[{row};1Hline {row}").as_bytes())
            .unwrap();
    }
    let plain = terminal.frame().unwrap();
    assert!(plain.underline_colors.is_none() && plain.annotations.is_none());
    let delta = decorated.delta_to(&plain).unwrap();
    assert_eq!(delta.rows.len(), 12);
    for (i, (index, row)) in delta.rows.iter().enumerate() {
        assert_eq!(*index, i);
        assert!(Arc::ptr_eq(&row.cells, &plain.rows()[i].cells));
    }
    assert_eq!(
        decorated
            .apply(
                &delta,
                Limits {
                    max_rows: 12,
                    max_cols: 16,
                    max_cells: 192
                }
            )
            .unwrap(),
        plain
    );
    assert_eq!(decorated.cluster_text(0, 0), Some("X\u{301}"));
}

#[cfg(test)]
#[test]
fn dense_delta_prefix_keeps_later_gaps_and_mixed_row_metadata() {
    let mut terminal = crate::terminal::Terminal::new(24, 16).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    terminal.feed(b"\x1b[16;1Hkeep").unwrap();
    let before = terminal.frame().unwrap();
    for row in 1..=9 {
        terminal.feed(format!("\x1b[{row};1H").as_bytes()).unwrap();
        let text = if row % 2 == 0 {
            "\x1b[4;58;5;33mX\u{301}\x1b[m"
        } else {
            "Y"
        };
        terminal.feed(text.as_bytes()).unwrap();
    }
    terminal.feed(b"\x1b[24;1HZ").unwrap();
    let after = terminal.frame().unwrap();
    let delta = before.delta_to(&after).unwrap();
    assert_eq!(
        delta.rows.iter().map(|(row, _)| *row).collect::<Vec<_>>(),
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 23]
    );
    assert!(
        matches!(&delta.underline_colors, MetadataChanges::Sparse(patches) if patches.len() == 4)
    );
    assert!(matches!(&delta.annotations, MetadataChanges::Sparse(patches) if patches.len() == 4));
    let limits = Limits {
        max_rows: 24,
        max_cols: 16,
        max_cells: 384,
    };
    assert_eq!(before.apply(&delta, limits).unwrap(), after);
}

#[cfg(test)]
#[test]
fn raw_delta_invalidates_only_replaced_copy_endpoints() {
    let limits = Limits {
        max_rows: 4,
        max_cols: 10,
        max_cells: 40,
    };
    let mut terminal = crate::terminal::Terminal::new(4, 8).unwrap();
    terminal
        .feed(b"\x1b[?1049hABCDEFGHIJKLMNOPQRSTUVWXY")
        .unwrap();
    terminal.resize(4, 10).unwrap();
    let initial = terminal.frame().unwrap();
    let mut receiver = Receiver::new(initial.stamp().epoch);
    receiver.full(initial.clone()).unwrap();
    for row in [None, Some(3), Some(1), Some(0), Some(2)] {
        let frame = receiver.frame().unwrap();
        let mut next = frame.stamp();
        next.revision += 1;
        let rows = row
            .into_iter()
            .map(|i: usize| (i, frame.rows()[i].clone()))
            .collect();
        let delta = Delta::new(frame.stamp(), next, frame.cursor(), rows);
        let table = frame.copy_suffixes().unwrap().as_ptr();
        receiver.delta(&delta, limits).unwrap();
        let updated = receiver.frame().unwrap();
        match row {
            None | Some(3) => assert_eq!(updated.copy_suffixes().unwrap().as_ptr(), table),
            Some(1) => {
                assert_ne!(updated.copy_suffixes().unwrap().as_ptr(), table);
                assert_eq!(updated.synthetic_copy_suffix_start(1), None);
                assert_eq!(initial.synthetic_copy_suffix_start(1), Some(8));
            }
            Some(0) => {
                assert_eq!(updated.copy_suffixes().unwrap().as_ptr(), table);
                assert_eq!(updated.synthetic_copy_suffix_start(0), None);
                assert_eq!(updated.synthetic_copy_suffix_start(2), Some(8));
            }
            Some(2) => assert!(updated.copy_suffixes().is_none()),
            _ => unreachable!(),
        }
    }
}

#[cfg(test)]
#[test]
fn copy_endpoint_only_changes_are_published_without_mutating_base_pixels() {
    let mut terminal = crate::terminal::Terminal::new(3, 8).unwrap();
    terminal.feed(b"\x1b[?1049hABCDEFGH").unwrap();
    terminal.resize(3, 10).unwrap();
    terminal.feed(b"X").unwrap();
    let before = terminal.frame().unwrap();
    terminal.feed(b"\x1b[3;1H").unwrap();
    let after = terminal
        .frame()
        .unwrap()
        .with_copy_suffixes(Some(Arc::from([Some(9), None, None])));
    assert_eq!(before.rows(), after.rows());
    assert_eq!(before.changed_row_indices(&after).unwrap(), [0]);
    let applied = before
        .apply(
            &before.delta_to(&after).unwrap(),
            Limits {
                max_rows: 3,
                max_cols: 10,
                max_cells: 30,
            },
        )
        .unwrap();
    assert_eq!(applied.synthetic_copy_suffix_start(0), Some(9));
    assert_eq!(before.synthetic_copy_suffix_start(0), Some(8));
}
