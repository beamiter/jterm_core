use crate::{
    frame::Row,
    hyperlink::{capture_row_hyperlinks, HyperlinkId},
    retained_bytes::{RetainedBytes, RetainedBytesBudget},
    row_annotations::RowAnnotations,
    ScrollbackLine, TerminalCell, UnderlineColorRun,
};
use std::{
    collections::VecDeque,
    ops::Range,
    sync::{Arc, Mutex, OnceLock, Weak},
};

const MAX_PROJECTED_ROWS: usize = 65_536;
const PROCESS_HISTORY_VIEWPORT_BYTES: usize = 8 * 1024 * 1024;

/// An original, immutable history row and physical column within it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct HistoryAnchor {
    pub row: u64,
    pub column: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ProjectedHistoryRow {
    pub anchor: HistoryAnchor,
    pub cells: u16,
    pub wrapped: bool,
}

/// Source ordinals fit because projection admits at most 65,536 source rows.
#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(crate) struct StoredProjectedRow {
    source_row: u16,
    column: u16,
    cells: u16,
    wrapped: bool,
    uncertain_reference: bool,
}

const _: () = assert!(size_of::<StoredProjectedRow>() == 8);

impl StoredProjectedRow {
    #[inline]
    fn new(anchor: HistoryAnchor, first: u64, cells: usize, wrapped: bool) -> Self {
        debug_assert!(anchor.row >= first && anchor.row - first <= u64::from(u16::MAX));
        Self {
            source_row: (anchor.row - first) as u16,
            column: anchor.column,
            cells: cells as u16,
            wrapped,
            uncertain_reference: false,
        }
    }

    #[inline]
    fn absolute(self, first: u64) -> ProjectedHistoryRow {
        ProjectedHistoryRow {
            anchor: HistoryAnchor {
                row: first + u64::from(self.source_row),
                column: self.column,
            },
            cells: self.cells,
            wrapped: self.wrapped,
        }
    }
}

#[test]
fn relative_projection_preserves_maximum_ordinal_and_anchor_clamps() {
    let first = 1u64 << 48;
    let empty = ScrollbackLine::compress(&[], false);
    let mut history: VecDeque<_> = std::iter::repeat_n(empty.clone(), MAX_PROJECTED_ROWS).collect();
    let layout = HistoryLayout::new(&history, first..first + history.len() as u64, 80);
    let stored = layout.projected.as_ref().unwrap();
    assert_eq!(stored.last().unwrap().source_row, u16::MAX);
    let last = HistoryAnchor {
        row: first + u64::from(u16::MAX),
        column: 0,
    };
    assert_eq!(layout.anchor_at(MAX_PROJECTED_ROWS - 1), Some(last));
    assert_eq!(
        layout.projected_row(MAX_PROJECTED_ROWS - 1).unwrap().anchor,
        last
    );
    assert_eq!(
        layout.row_at(HistoryAnchor {
            row: first - 1,
            column: u16::MAX
        }),
        0
    );
    assert_eq!(
        layout.row_at(HistoryAnchor {
            column: u16::MAX,
            ..last
        }),
        MAX_PROJECTED_ROWS - 1
    );
    assert_eq!(
        layout.row_at(HistoryAnchor {
            row: first + MAX_PROJECTED_ROWS as u64,
            column: 0
        }),
        MAX_PROJECTED_ROWS
    );
    assert_eq!(
        layout.index_bytes(),
        size_of::<HistoryLayout>() + 2 * size_of::<usize>() + stored.capacity() * 8
    );
    history.push_back(empty);
    assert!(
        HistoryLayout::new(&history, first..first + history.len() as u64, 80)
            .projected
            .is_none()
    );

    let mut cells = [TerminalCell::default(); 8];
    for (cell, character) in cells.iter_mut().zip("abc".chars()) {
        cell.character = character;
    }
    let raw = VecDeque::from([ScrollbackLine::compress(&cells, false)]);
    let trimmed = HistoryLayout::new(&raw, first..first + 1, 80);
    assert_eq!(trimmed.projected_row(0).unwrap().cells, 3);
    assert_eq!(
        trimmed.row_at(HistoryAnchor {
            row: first,
            column: 7
        }),
        0
    );
}

/// Maps visual history rows to stable source coordinates at one viewport width.
/// Indexing uses compressed row geometry. Cell decoding is deferred to paging.
/// Histories that exceed the projection budget use their original row geometry.
pub struct HistoryLayout {
    pub(crate) extent: Range<u64>,
    pub(crate) columns: usize,
    pub(crate) projected: Option<Vec<StoredProjectedRow>>,
    pub(crate) viewport: Mutex<HistoryViewportCache>,
}

#[derive(Default)]
pub(crate) struct HistoryLayoutCache {
    current: Weak<HistoryLayout>,
    retained: Option<RetainedLayout>,
}

enum RetainedLayout {
    Current(Arc<HistoryLayout>, RetainedBytes),
    Retired(HistoryLayout, RetainedBytes),
}

impl HistoryLayoutCache {
    pub(crate) fn read(
        &mut self,
        history: &VecDeque<ScrollbackLine>,
        extent: Range<u64>,
        columns: usize,
        retention: Option<&Arc<RetainedBytesBudget>>,
    ) -> Arc<HistoryLayout> {
        let layout = self
            .current
            .upgrade()
            .filter(|layout| layout.extent == extent && layout.columns == columns)
            .unwrap_or_else(|| {
                let next = match self.retained.take() {
                    Some(RetainedLayout::Retired(layout, _lease)) => {
                        layout.refresh(history, extent, columns)
                    }
                    _ => HistoryLayout::new(history, extent, columns),
                };
                let layout = Arc::new(next);
                self.current = Arc::downgrade(&layout);
                layout
            });
        if self.retained.is_none() && !layout.is_empty() {
            self.retained = retention
                .and_then(|budget| budget.reserve(layout.index_bytes()))
                .map(|lease| RetainedLayout::Current(Arc::clone(&layout), lease));
        }
        layout
    }

    pub(crate) fn release_retained(&mut self) {
        self.retained = None;
    }

    pub(crate) fn retire_for_output(&mut self) {
        let Some(RetainedLayout::Current(layout, lease)) = self
            .retained
            .take_if(|retained| matches!(retained, RetainedLayout::Current(..)))
        else {
            return;
        };
        // An active reader keeps its exact snapshot. A cache-only layout can
        // instead reuse its index once new rows have arrived.
        self.retained = Arc::into_inner(layout).map(|mut layout| {
            layout.viewport = Mutex::default();
            RetainedLayout::Retired(layout, lease)
        });
    }
}

impl HistoryLayout {
    pub(crate) fn new(
        history: &VecDeque<ScrollbackLine>,
        extent: Range<u64>,
        columns: usize,
    ) -> Self {
        let projected = if extent.is_empty() {
            Some(Vec::new())
        } else {
            debug_assert_eq!(extent.end - extent.start, history.len() as u64);
            Self::project(history, extent.start, columns)
        };
        Self {
            extent,
            columns,
            projected,
            viewport: Mutex::default(),
        }
    }

    fn refresh(
        mut self,
        history: &VecDeque<ScrollbackLine>,
        extent: Range<u64>,
        columns: usize,
    ) -> Self {
        if self.columns != columns
            || columns == 1
            || extent.start < self.extent.start
            || extent.start >= self.extent.end
            || extent.end <= self.extent.end
            || history.len() > MAX_PROJECTED_ROWS
        {
            return Self::new(history, extent, columns);
        }
        let Some(rows) = &mut self.projected else {
            return Self::new(history, extent, columns);
        };

        // New output can continue the last logical line, so reflow it from
        // the preceding hard break. If eviction cuts another logical line
        // at the front, its old projection cannot be used at the new origin.
        let shared_rows = (self.extent.end - extent.start) as usize;
        let Some(last_break) = history
            .range(..shared_rows)
            .rposition(|line| !line.is_wrapped)
        else {
            return Self::new(history, extent, columns);
        };
        let tail_start = last_break + 1;
        let dropped = (extent.start - self.extent.start) as usize;
        let first = rows.partition_point(|row| usize::from(row.source_row) < dropped);
        if dropped != 0
            && (first == 0
                || rows[first - 1].wrapped
                || rows
                    .get(first)
                    .is_none_or(|row| usize::from(row.source_row) != dropped || row.column != 0))
        {
            return Self::new(history, extent, columns);
        }
        let end = rows.partition_point(|row| usize::from(row.source_row) < dropped + tail_start);
        rows.truncate(end);
        if first != 0 {
            rows.drain(..first);
            for row in rows.iter_mut() {
                row.source_row -= dropped as u16;
            }
        }
        if Self::project_from(history, extent.start, columns, tail_start, rows).is_none() {
            self.projected = None;
        }
        self.extent = extent;
        self
    }

    pub fn len(&self) -> usize {
        self.projected
            .as_ref()
            .map_or_else(|| (self.extent.end - self.extent.start) as usize, Vec::len)
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn index_bytes(&self) -> usize {
        size_of::<Self>()
            + 2 * size_of::<usize>()
            + self
                .projected
                .as_ref()
                .map_or(0, |rows| rows.capacity() * size_of::<StoredProjectedRow>())
    }

    pub fn anchor_at(&self, visual_row: usize) -> Option<HistoryAnchor> {
        if visual_row >= self.len() {
            return None;
        }
        Some(self.projected.as_ref().map_or(
            HistoryAnchor {
                row: self.extent.start + visual_row as u64,
                column: 0,
            },
            |rows| rows[visual_row].absolute(self.extent.start).anchor,
        ))
    }

    /// Find the visual row containing the anchor, clamping an evicted source
    /// coordinate to the oldest retained row. The live boundary is `len()`.
    pub fn row_at(&self, anchor: HistoryAnchor) -> usize {
        if anchor.row >= self.extent.end {
            return self.len();
        }
        if anchor.row < self.extent.start {
            return 0;
        }
        let relative = anchor.row - self.extent.start;
        self.projected.as_ref().map_or_else(
            || relative as usize,
            |rows| {
                rows.partition_point(|row| {
                    (u64::from(row.source_row), row.column) <= (relative, anchor.column)
                })
                .saturating_sub(1)
            },
        )
    }

    #[inline]
    pub(crate) fn projected_row(&self, index: usize) -> Option<ProjectedHistoryRow> {
        self.projected
            .as_ref()?
            .get(index)
            .map(|row| row.absolute(self.extent.start))
    }

    pub(crate) fn has_uncertain_reference_boundary(&self, index: usize) -> Option<bool> {
        self.projected
            .as_ref()?
            .get(index)
            .map(|row| row.uncertain_reference)
    }

    fn project(
        history: &VecDeque<ScrollbackLine>,
        first: u64,
        columns: usize,
    ) -> Option<Vec<StoredProjectedRow>> {
        if history.len() > MAX_PROJECTED_ROWS {
            return None;
        }
        let capacity = if columns == 1 {
            Self::single_column_rows(history)?
        } else {
            history.len()
        };
        let mut rows = Vec::with_capacity(capacity);
        Self::project_from(history, first, columns, 0, &mut rows)?;
        debug_assert!(columns != 1 || rows.len() == capacity);
        Some(rows)
    }

    fn project_from(
        history: &VecDeque<ScrollbackLine>,
        first: u64,
        columns: usize,
        start_index: usize,
        rows: &mut Vec<StoredProjectedRow>,
    ) -> Option<()> {
        let mut start = None;
        let mut used = 0;
        let mut wrapped_tail = false;
        let mut group_start = rows.len();
        let mut group_uncertain = false;
        for (index, line) in history.range(start_index..).enumerate() {
            let row = first + (start_index + index) as u64;
            let length = source_columns(line);
            group_uncertain |= line.has_uncertain_reference_boundary();
            if columns > 1 && start.is_none() && !line.is_wrapped && length <= columns {
                // A complete logical line needs no wrapping or continuation checks.
                push_projected(rows, first, HistoryAnchor { row, column: 0 }, length, false)?;
                rows[group_start].uncertain_reference = group_uncertain;
                group_start = rows.len();
                group_uncertain = false;
                wrapped_tail = false;
                continue;
            }
            let continuations = line.reflow_wide_continuations();
            start.get_or_insert(HistoryAnchor { row, column: 0 });
            if continuations.is_empty() {
                let room = columns - used;
                if length <= room {
                    used += length;
                } else {
                    // The last row stays open until its logical line ends.
                    let complete_rows = (length - room - 1) / columns;
                    if complete_rows + 1 > MAX_PROJECTED_ROWS - rows.len() {
                        return None;
                    }
                    rows.push(StoredProjectedRow::new(start.take()?, first, columns, true));
                    rows.extend((0..complete_rows).map(|index| {
                        StoredProjectedRow::new(
                            HistoryAnchor {
                                row,
                                column: (room + index * columns) as u16,
                            },
                            first,
                            columns,
                            true,
                        )
                    }));
                    let tail = room + complete_rows * columns;
                    start = Some(HistoryAnchor {
                        row,
                        column: tail as u16,
                    });
                    used = length - tail;
                }
            } else if columns == 1 {
                // Continuation cells are omitted at this width. Their
                // columns and the scan advance together in source order.
                let mut continuations = continuations.iter().copied().peekable();
                for column in 0..length {
                    if continuations.next_if_eq(&(column as u16)).is_some() {
                        continue;
                    }
                    if used != 0 {
                        rows.push(StoredProjectedRow::new(start.take()?, first, 1, true));
                        start = Some(HistoryAnchor {
                            row,
                            column: column as u16,
                        });
                    }
                    used = 1;
                }
            } else {
                let mut column = 0;
                while column < length {
                    let mut take = (columns - used).min(length - column);
                    if take != 0
                        && continuations
                            .binary_search(&((column + take) as u16))
                            .is_ok()
                    {
                        take -= 1;
                    }
                    used += take;
                    column += take;
                    // Keep the last fragment pending for a soft wrap. With
                    // cells left in this source row, the boundary is known.
                    if column < length {
                        push_projected(rows, first, start.take()?, used, true)?;
                        start = Some(HistoryAnchor {
                            row,
                            column: column as u16,
                        });
                        used = 0;
                    }
                }
            }
            if !line.is_wrapped {
                push_projected(rows, first, start.take()?, used, false)?;
                used = 0;
                if group_uncertain {
                    for row in &mut rows[group_start..] {
                        row.uncertain_reference = true;
                    }
                }
                group_start = rows.len();
                group_uncertain = false;
            }
            wrapped_tail = line.is_wrapped;
        }
        if let Some(anchor) = start {
            push_projected(rows, first, anchor, used, wrapped_tail)?;
            if group_uncertain {
                for row in &mut rows[group_start..] {
                    row.uncertain_reference = true;
                }
            }
        }
        Some(())
    }

    fn single_column_rows(history: &VecDeque<ScrollbackLine>) -> Option<usize> {
        // Count the cells that can occupy a row alone. An empty logical line
        // still occupies one row, including an unfinished soft-wrapped tail.
        let mut rows = 0;
        let mut has_cells = false;
        for line in history {
            let length = source_columns(line);
            let omitted = line
                .reflow_wide_continuations()
                .partition_point(|&column| usize::from(column) < length);
            let visible = length - omitted;
            rows += visible;
            has_cells |= visible != 0;
            if !line.is_wrapped {
                rows += usize::from(!has_cells);
                has_cells = false;
            }
            if rows > MAX_PROJECTED_ROWS {
                return None;
            }
        }
        if !has_cells && history.back().is_some_and(|line| line.is_wrapped) {
            rows += 1;
        }
        (rows <= MAX_PROJECTED_ROWS).then_some(rows)
    }
}

#[test]
fn projected_rows_keep_anchors_at_wide_and_empty_wrap_boundaries() {
    let wide_line = |first, wide, last, wrapped| {
        let mut cells = [
            TerminalCell {
                character: first,
                ..TerminalCell::default()
            },
            TerminalCell {
                character: wide,
                ..TerminalCell::default()
            },
            TerminalCell::default(),
            TerminalCell {
                character: last,
                ..TerminalCell::default()
            },
        ];
        cells[1].flags.set_wide(true);
        cells[2].flags.set_wide_continuation(true);
        ScrollbackLine::compress(&cells, wrapped)
    };
    let history = VecDeque::from([
        wide_line('a', '界', 'b', true),
        ScrollbackLine::compress(&[], true),
        wide_line('c', '字', 'd', false),
        ScrollbackLine::compress(&[], false),
        ScrollbackLine::compress(&[], true),
    ]);
    let single_column = [
        (50, 0, 1, true),
        (50, 1, 1, true),
        (50, 3, 1, true),
        (52, 0, 1, true),
        (52, 1, 1, true),
        (52, 3, 1, false),
        (53, 0, 0, false),
        (54, 0, 0, true),
    ];
    let two_columns = [
        (50, 0, 1, true),
        (50, 1, 2, true),
        (50, 3, 2, true),
        (52, 1, 2, true),
        (52, 3, 1, false),
        (53, 0, 0, false),
        (54, 0, 0, true),
    ];
    for (columns, expected) in [(1, &single_column[..]), (2, &two_columns[..])] {
        let rows = HistoryLayout::project(&history, 50, columns).unwrap();
        let actual: Vec<_> = rows
            .iter()
            .map(|row| {
                let row = row.absolute(50);
                (row.anchor.row, row.anchor.column, row.cells, row.wrapped)
            })
            .collect();
        assert_eq!(actual, expected);
    }
}

#[test]
fn projected_reference_uncertainty_follows_the_full_source_line() {
    let row = |text: &str, wrapped| {
        let cells: Vec<_> = text
            .chars()
            .map(|character| TerminalCell {
                character,
                ..TerminalCell::default()
            })
            .collect();
        ScrollbackLine::compress(&cells, wrapped)
    };
    let mut unknown = row("ghi", false);
    unknown.mark_uncertain_reference_boundary();
    let raw = VecDeque::from([
        row("a", false),
        row("abcdef", true),
        unknown,
        row("b", false),
    ]);
    let layout = HistoryLayout::new(&raw, 20..24, 4);
    let uncertainty: Vec<_> = (0..layout.len())
        .map(|index| layout.has_uncertain_reference_boundary(index).unwrap())
        .collect();
    assert_eq!(uncertainty, [false, true, true, true, false]);
}

#[test]
fn single_column_projection_counts_cells_and_empty_tails_at_the_cap() {
    let mut wide = TerminalCell {
        character: '界',
        ..TerminalCell::default()
    };
    wide.flags.set_wide(true);
    let mut continuation = TerminalCell::default();
    continuation.flags.set_wide_continuation(true);
    let line = ScrollbackLine::compress(&[wide, continuation].repeat(128), false);
    let count = MAX_PROJECTED_ROWS / 128;
    let mut history: VecDeque<_> = std::iter::repeat_n(line, count).collect();
    let projected = HistoryLayout::project(&history, 0, 1).unwrap();
    assert_eq!(projected.len(), MAX_PROJECTED_ROWS);
    assert_eq!(
        projected.last().unwrap().absolute(0).anchor,
        HistoryAnchor {
            row: count as u64 - 1,
            column: 254
        }
    );

    // Even an unfinished empty logical line needs a row.
    history.push_back(ScrollbackLine::compress(&[], true));
    let layout = HistoryLayout::new(&history, 0..history.len() as u64, 1);
    assert!(layout.projected.is_none());
    assert_eq!(layout.len(), history.len());
}

#[derive(Clone)]
pub(crate) struct HistoryCopyRow {
    pub(crate) row: Row,
    pub(crate) underline_colors: Option<Arc<[UnderlineColorRun]>>,
    pub(crate) annotations: Option<Arc<RowAnnotations>>,
    pub(crate) hyperlink_ids: Option<Arc<[HyperlinkId]>>,
    // Physical addressing retains this slot. Only text extraction omits it.
    pub(crate) synthetic_gap: Option<usize>,
    pub(crate) synthetic_copy_suffix: Option<usize>,
}

impl HistoryCopyRow {
    pub(crate) fn from_line(line: &ScrollbackLine, decoded: &mut Vec<TerminalCell>) -> Self {
        line.decompress_into(decoded);
        Self {
            row: Row {
                cells: Arc::from(decoded.as_slice()),
                wrapped: line.is_wrapped,
            },
            underline_colors: (!line.underline_color_runs().is_empty())
                .then(|| Arc::from(line.underline_color_runs())),
            annotations: line.row_annotations().cloned(),
            hyperlink_ids: None,
            synthetic_gap: line.synthetic_margin_gap(),
            synthetic_copy_suffix: line.synthetic_copy_suffix_start(),
        }
    }

    fn cache_hyperlinks(&mut self, ids: &mut Vec<HyperlinkId>) {
        capture_row_hyperlinks(&self.row.cells, ids);
        self.hyperlink_ids = (!ids.is_empty()).then(|| Arc::from(ids.as_slice()));
    }
}

pub(crate) fn history_rows_retained_bytes(rows: &[HistoryCopyRow]) -> usize {
    let header = 2 * size_of::<usize>();
    header
        + std::mem::size_of_val(rows)
        + rows
            .iter()
            .map(|row| {
                header
                    + std::mem::size_of_val(row.row.cells.as_ref())
                    + row
                        .underline_colors
                        .as_ref()
                        .map_or(0, |runs| header + std::mem::size_of_val(runs.as_ref()))
                    + row
                        .annotations
                        .as_ref()
                        .map_or(0, |data| data.retained_bytes())
                    + row
                        .hyperlink_ids
                        .as_deref()
                        .map_or(0, |ids| header + std::mem::size_of_val(ids))
            })
            .sum::<usize>()
}

pub(crate) fn process_history_viewport_budget() -> &'static Arc<RetainedBytesBudget> {
    static BUDGET: OnceLock<Arc<RetainedBytesBudget>> = OnceLock::new();
    BUDGET.get_or_init(|| Arc::new(RetainedBytesBudget::new(PROCESS_HISTORY_VIEWPORT_BYTES)))
}

#[derive(Default)]
pub(crate) struct HistoryViewportCache(Option<CachedViewport>);

struct CachedViewport {
    first: usize,
    rows: Arc<[HistoryCopyRow]>,
    links_cached: bool,
    lease: RetainedBytes,
}

impl HistoryViewportCache {
    pub(crate) fn read(
        &mut self,
        range: Range<usize>,
        mut materialize: impl FnMut(usize) -> HistoryCopyRow,
        collect_links: bool,
        budget: &Arc<RetainedBytesBudget>,
    ) -> (Arc<[HistoryCopyRow]>, bool) {
        let first = range.start;
        let cached = self
            .0
            .as_ref()
            .filter(|window| window.first < range.end && first < window.first + window.rows.len());
        // A page jump needs its link table once. Build row summaries when a
        // later overlapping request can reuse them during scrolling.
        let cache_links = collect_links && cached.is_some();
        let links_ready = cached.is_some_and(|window| window.links_cached);
        if let Some(window) = cached.filter(|window| {
            window.first == first
                && window.rows.len() == range.len()
                && (!cache_links || links_ready)
        }) {
            return (Arc::clone(&window.rows), links_ready);
        }
        let rows: Arc<[HistoryCopyRow]> = if let Some(window) = cached {
            let mut ids = Vec::new();
            range
                .map(|index| {
                    let retained = index
                        .checked_sub(window.first)
                        .and_then(|row| window.rows.get(row));
                    let mut row = retained.cloned().unwrap_or_else(|| materialize(index));
                    if cache_links && (!links_ready || retained.is_none()) {
                        row.cache_hyperlinks(&mut ids);
                    }
                    row
                })
                .collect()
        } else {
            range.map(materialize).collect()
        };
        if rows.is_empty() {
            return (rows, cache_links);
        }
        let bytes = history_rows_retained_bytes(&rows);
        // A cache miss or a full budget leaves delivery available. The layout
        // owns at most one decoded window and releases it with its lease.
        if let Some(window) = &mut self.0 {
            if window.lease.try_resize(bytes) {
                window.first = first;
                window.rows = Arc::clone(&rows);
                window.links_cached = cache_links;
            }
        } else if let Some(lease) = budget.reserve(bytes) {
            self.0 = Some(CachedViewport {
                first,
                rows: Arc::clone(&rows),
                links_cached: cache_links,
                lease,
            });
        }
        (rows, cache_links)
    }
}

#[cfg(test)]
#[test]
fn index_retention_is_bounded_and_a_new_width_releases_its_predecessor() {
    let cells = [TerminalCell {
        character: 'A',
        ..TerminalCell::default()
    }; 8];
    let history = VecDeque::from([ScrollbackLine::compress(&cells, false)]);
    let extent = 0..1;
    let mut cache = HistoryLayoutCache::default();
    let initial = cache.read(&history, extent.clone(), 8, None);
    let bytes = initial.index_bytes();
    let budget = Arc::new(RetainedBytesBudget::new(bytes));
    let retained = cache.read(&history, extent.clone(), 8, Some(&budget));
    assert!(Arc::ptr_eq(&initial, &retained));
    let weak = Arc::downgrade(&retained);
    drop(initial);
    drop(retained);
    assert!(weak.upgrade().is_some());
    assert_eq!(budget.usage().retained_bytes, bytes);

    let narrow = cache.read(&history, extent, 1, Some(&budget));
    assert!(weak.upgrade().is_none());
    assert_eq!(narrow.len(), 8);
    assert!(narrow.index_bytes() > bytes);
    let narrow_weak = Arc::downgrade(&narrow);
    drop(narrow);
    assert!(narrow_weak.upgrade().is_none());
    assert_eq!(budget.usage().retained_bytes, 0);
}

#[test]
fn refreshing_retained_projection_matches_rebuilding_after_growth_and_eviction() {
    let line = |text: &str, wrapped| {
        let cells: Vec<_> = text
            .chars()
            .map(|character| TerminalCell {
                character,
                ..TerminalCell::default()
            })
            .collect();
        ScrollbackLine::compress(&cells, wrapped)
    };
    let mut appended = line("long suffix", false);
    appended.mark_uncertain_reference_boundary();
    let original = VecDeque::from([
        line("hi", true),
        line("there", false),
        line("normal", false),
        line("start", true),
    ]);
    let origin = 1u64 << 48;
    let budget = Arc::new(RetainedBytesBudget::new(64 * 1024));
    for columns in [1, 4, 24] {
        for dropped in 0..=original.len() {
            for held_by_reader in [false, true] {
                let mut history = original.clone();
                let extent = origin..origin + history.len() as u64;
                let mut cache = HistoryLayoutCache::default();
                let old = cache.read(&history, extent.clone(), columns, Some(&budget));
                let weak = Arc::downgrade(&old);
                let index_bytes = old.index_bytes();
                let reader = held_by_reader.then_some(old);
                cache.retire_for_output();
                assert_eq!(weak.upgrade().is_some(), held_by_reader);
                let retained = if held_by_reader { 0 } else { index_bytes };
                assert_eq!(budget.usage().retained_bytes, retained);
                history.drain(..dropped);
                history.push_back(appended.clone());
                history.push_back(line("last", false));
                let next_extent = origin + dropped as u64..extent.end + 2;
                let next = cache.read(&history, next_extent.clone(), columns, Some(&budget));
                let rebuilt = HistoryLayout::new(&history, next_extent, columns);
                assert_eq!(next.projected, rebuilt.projected);
                assert_eq!(budget.usage().retained_bytes, next.index_bytes());
                if let Some(old) = reader {
                    assert_eq!(old.extent, extent);
                    assert_eq!(
                        old.projected,
                        HistoryLayout::new(&original, extent, columns).projected
                    );
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn viewport_cache_serves_larger_windows_when_the_retention_budget_is_full() {
    fn row(index: usize) -> HistoryCopyRow {
        HistoryCopyRow {
            row: Row {
                cells: Arc::from([TerminalCell {
                    character: char::from(b'a' + index as u8),
                    ..TerminalCell::default()
                }]),
                wrapped: false,
            },
            underline_colors: None,
            annotations: None,
            hyperlink_ids: None,
            synthetic_gap: None,
            synthetic_copy_suffix: None,
        }
    }

    let capacity = history_rows_retained_bytes(&[row(0)]);
    let budget = Arc::new(RetainedBytesBudget::new(capacity));
    let mut cache = HistoryViewportCache::default();
    let (first, _) = cache.read(0..1, row, false, &budget);
    assert_eq!(budget.usage().retained_bytes, capacity);

    let (larger, _) = cache.read(0..2, row, false, &budget);
    assert!(Arc::ptr_eq(&first[0].row.cells, &larger[0].row.cells));
    assert_eq!(larger[1].row.cells[0].character, 'b');
    assert_eq!(budget.usage().retained_bytes, capacity);
    let (first_again, _) = cache.read(0..1, |_| panic!("original cached row"), false, &budget);
    assert!(Arc::ptr_eq(&first, &first_again));

    let (replacement, _) = cache.read(1..2, row, false, &budget);
    assert!(!Arc::ptr_eq(
        &larger[1].row.cells,
        &replacement[0].row.cells
    ));
    assert_eq!(replacement[0].row.cells[0].character, 'b');
    drop(cache);
    assert_eq!(budget.usage().retained_bytes, 0);
}

fn push_projected(
    rows: &mut Vec<StoredProjectedRow>,
    first: u64,
    anchor: HistoryAnchor,
    cells: usize,
    wrapped: bool,
) -> Option<()> {
    if rows.len() == MAX_PROJECTED_ROWS {
        return None;
    }
    rows.push(StoredProjectedRow::new(anchor, first, cells, wrapped));
    Some(())
}

pub(crate) fn source_columns(line: &ScrollbackLine) -> usize {
    if line.is_wrapped {
        return line.synthetic_copy_suffix_start().unwrap_or_else(|| {
            line.synthetic_margin_gap()
                .unwrap_or_else(|| line.columns())
        });
    }
    let underline_end = line
        .underline_color_runs()
        .last()
        .map_or(0, |run| usize::from(run.end));
    line.reflow_content_len()
        .max(line.drawn_space_end())
        .max(underline_end)
}

/// Emit reflowed physical rows from decompressed history. Soft wraps join
/// adjacent source rows. The caller retains output, assigns row identities,
/// and chooses the compression policy. Scratch holds one source row and one
/// destination row regardless of the length of a wrapped logical line.
pub fn reflow_cell_rows(
    source: impl IntoIterator<Item = (Vec<TerminalCell>, bool)>,
    columns: usize,
    blank: TerminalCell,
    mut emit: impl FnMut(&[TerminalCell], bool),
) {
    reflow_reference_rows(
        source.into_iter().map(|(cells, wrapped)| {
            let content = cells
                .iter()
                .rposition(|cell| !cell.is_reflow_trimmable_blank())
                .map_or(0, |last| last + 1);
            ReferenceReflowSource {
                cells,
                content,
                wrapped,
                uncertain: false,
            }
        }),
        columns,
        blank,
        |event| {
            if let ReferenceReflowEvent::Row { cells, wrapped, .. } = event {
                emit(cells, wrapped);
            }
        },
    );
}

pub(crate) struct ReferenceReflowSource {
    pub cells: Vec<TerminalCell>,
    pub content: usize,
    pub wrapped: bool,
    pub uncertain: bool,
}

pub(crate) enum ReferenceReflowEvent<'a> {
    Row {
        cells: &'a [TerminalCell],
        wrapped: bool,
        synthetic_gap: bool,
    },
    EndGroup {
        uncertain: bool,
    },
}

/// Reflow exact source extents in one pass; the caller can apply final group
/// uncertainty to its retained output after each logical line has arrived.
pub(crate) fn reflow_reference_rows(
    source: impl IntoIterator<Item = ReferenceReflowSource>,
    columns: usize,
    blank: TerminalCell,
    mut emit: impl FnMut(ReferenceReflowEvent<'_>),
) {
    assert!(columns > 0);
    let mut row = Vec::with_capacity(columns);
    let mut group_open = false;
    let mut group_has_cells = false;
    let mut group_uncertain = false;
    for source in source.into_iter().map(Some).chain(std::iter::once(None)) {
        let mut wrapped = false;
        if let Some(source) = source {
            group_open = true;
            wrapped = source.wrapped;
            group_uncertain |= source.uncertain;
            group_has_cells |= source.content != 0;
            for mut cell in source.cells.into_iter().take(source.content) {
                if columns == 1 && cell.flags.wide_continuation() {
                    continue;
                }
                if row.len() == columns {
                    if columns > 1 && cell.flags.wide_continuation() {
                        // Move the wide body and certify the new unused cell.
                        let body = row.pop().expect("full reflow row");
                        row.resize(columns, blank);
                        emit(ReferenceReflowEvent::Row {
                            cells: &row,
                            wrapped: true,
                            synthetic_gap: true,
                        });
                        row.clear();
                        row.push(body);
                    } else {
                        emit(ReferenceReflowEvent::Row {
                            cells: &row,
                            wrapped: true,
                            synthetic_gap: false,
                        });
                        row.clear();
                    }
                }
                if columns == 1 {
                    cell.flags.set_wide(false);
                }
                row.push(cell);
            }
        } else if group_open {
            // The source ended before supplying the continuation.
            group_uncertain = true;
        }
        if group_open && !wrapped {
            if !row.is_empty() || !group_has_cells {
                row.resize(columns, blank);
                emit(ReferenceReflowEvent::Row {
                    cells: &row,
                    wrapped: false,
                    synthetic_gap: false,
                });
                row.clear();
            }
            emit(ReferenceReflowEvent::EndGroup {
                uncertain: group_uncertain,
            });
            group_open = false;
            group_has_cells = false;
            group_uncertain = false;
        }
    }
}
