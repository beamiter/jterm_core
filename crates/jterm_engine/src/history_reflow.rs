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

/// The low 16 bits identify a source row within a retained extent of at most
/// 65,536 rows. Compare keys relative to the current extent's start.
#[derive(Clone, Copy, Default)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
pub(crate) struct StoredProjectedRow {
    key: u32,
    cells: u16,
    wrapped: bool,
    uncertain_reference: bool,
}

const _: () = assert!(size_of::<StoredProjectedRow>() == 8);

impl StoredProjectedRow {
    #[inline]
    fn key(source_row: u16, column: u16) -> u32 {
        (u32::from(source_row) << 16) | u32::from(column)
    }

    #[inline]
    fn relative_key(self, first: u64) -> u32 {
        self.key.wrapping_sub(Self::key(first as u16, 0))
    }

    #[inline]
    fn new((source_row, column): (u16, u16), cells: usize, wrapped: bool) -> Self {
        Self {
            key: Self::key(source_row, column),
            cells: cells as u16,
            wrapped,
            uncertain_reference: false,
        }
    }

    #[inline]
    fn absolute(self, first: u64) -> ProjectedHistoryRow {
        ProjectedHistoryRow {
            anchor: HistoryAnchor {
                row: first + u64::from(self.relative_key(first) >> 16),
                column: self.key as u16,
            },
            cells: self.cells,
            wrapped: self.wrapped,
        }
    }
}

const PROJECTED_PAGE_ROWS: usize = 512;
// Small indexes are cheaper to copy than to allocate and share pages.
const SHARE_PROJECTED_ROWS: usize = 8192;
type ProjectedPage = [StoredProjectedRow; PROJECTED_PAGE_ROWS];

#[cfg_attr(test, derive(Debug))]
pub(crate) enum ProjectionIndex {
    Ring(VecDeque<StoredProjectedRow>),
    Shared(ProjectedPages),
}

/// All pages are full allocations. The first and last may expose only part
/// of their storage. A refresh can reuse interior pages across readers.
#[derive(Clone, Default)]
#[cfg_attr(test, derive(Debug))]
pub(crate) struct ProjectedPages {
    pages: VecDeque<Arc<ProjectedPage>>,
    first: usize,
    len: usize,
}

impl ProjectedPages {
    fn get(&self, index: usize) -> &StoredProjectedRow {
        let offset = self.first + index;
        &self.pages[offset / PROJECTED_PAGE_ROWS][offset % PROJECTED_PAGE_ROWS]
    }

    fn partition_point(&self, mut before: impl FnMut(&StoredProjectedRow) -> bool) -> usize {
        if self.pages.is_empty() {
            return 0;
        }
        // Find the first page that may contain the split, then search one
        // contiguous slice. Only the last page can lack a logical last row.
        let mut low = 0;
        let mut high = self.pages.len() - 1;
        while low < high {
            let middle = low + (high - low) / 2;
            if before(&self.pages[middle][PROJECTED_PAGE_ROWS - 1]) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let base = low * PROJECTED_PAGE_ROWS;
        let begin = if low == 0 { self.first } else { 0 };
        let end = (self.first + self.len - base).min(PROJECTED_PAGE_ROWS);
        base + begin + self.pages[low][begin..end].partition_point(before) - self.first
    }

    fn retain(&mut self, range: Range<usize>) {
        if range.is_empty() {
            self.pages.clear();
            self.first = 0;
            self.len = 0;
            return;
        }
        let start = self.first + range.start;
        let end = self.first + range.end;
        self.pages.truncate(end.div_ceil(PROJECTED_PAGE_ROWS));
        self.pages.drain(..start / PROJECTED_PAGE_ROWS);
        self.first = start % PROJECTED_PAGE_ROWS;
        self.len = range.len();
    }

    fn append(&mut self, mut rows: &[StoredProjectedRow]) {
        while !rows.is_empty() {
            let offset = (self.first + self.len) % PROJECTED_PAGE_ROWS;
            if offset == 0 {
                self.pages.push_back(Arc::new(
                    [StoredProjectedRow::default(); PROJECTED_PAGE_ROWS],
                ));
            }
            let count = rows.len().min(PROJECTED_PAGE_ROWS - offset);
            let page = Arc::make_mut(self.pages.back_mut().expect("page for appended rows"));
            page[offset..offset + count].copy_from_slice(&rows[..count]);
            self.len += count;
            rows = &rows[count..];
        }
    }

    fn prepend(&mut self, mut rows: &[StoredProjectedRow]) {
        while !rows.is_empty() {
            if self.first == 0 {
                self.pages.push_front(Arc::new(
                    [StoredProjectedRow::default(); PROJECTED_PAGE_ROWS],
                ));
                self.first = PROJECTED_PAGE_ROWS;
            }
            let count = rows.len().min(self.first);
            let (rest, chunk) = rows.split_at(rows.len() - count);
            let page = Arc::make_mut(self.pages.front_mut().expect("page for prepended rows"));
            page[self.first - count..self.first].copy_from_slice(chunk);
            self.first -= count;
            self.len += count;
            rows = rest;
        }
    }
}

impl ProjectionIndex {
    fn len(&self) -> usize {
        match self {
            Self::Ring(rows) => rows.len(),
            Self::Shared(rows) => rows.len,
        }
    }

    fn get(&self, index: usize) -> Option<&StoredProjectedRow> {
        match self {
            Self::Ring(rows) => rows.get(index),
            Self::Shared(rows) => (index < rows.len).then(|| rows.get(index)),
        }
    }

    fn partition_point(&self, before: impl FnMut(&StoredProjectedRow) -> bool) -> usize {
        match self {
            Self::Ring(rows) => rows.partition_point(before),
            Self::Shared(rows) => rows.partition_point(before),
        }
    }

    fn snapshot(&self) -> Self {
        match self {
            Self::Ring(rows) if rows.len() >= SHARE_PROJECTED_ROWS => {
                let mut shared = ProjectedPages::default();
                let (first, second) = rows.as_slices();
                shared.append(first);
                shared.append(second);
                Self::Shared(shared)
            }
            Self::Ring(rows) => Self::Ring(rows.clone()),
            Self::Shared(rows) => Self::Shared(rows.clone()),
        }
    }

    fn heap_bytes(&self) -> usize {
        match self {
            Self::Ring(rows) => rows.capacity() * size_of::<StoredProjectedRow>(),
            Self::Shared(rows) => {
                rows.pages.capacity() * size_of::<Arc<ProjectedPage>>()
                    + rows.pages.len() * (size_of::<ProjectedPage>() + 2 * size_of::<usize>())
            }
        }
    }
}

#[cfg(test)]
impl PartialEq for ProjectionIndex {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && (0..self.len()).all(|row| self.get(row) == other.get(row))
    }
}

#[test]
fn relative_projection_preserves_maximum_ordinal_and_anchor_clamps() {
    let first = (1u64 << 48) + 65532;
    let empty = ScrollbackLine::compress(&[], false);
    let mut history: VecDeque<_> = std::iter::repeat_n(empty.clone(), MAX_PROJECTED_ROWS).collect();
    let layout = HistoryLayout::new(&history, first..first + history.len() as u64, 80);
    let Some(ProjectionIndex::Ring(stored)) = &layout.projected else {
        panic!("expected a densely built projection");
    };
    assert_eq!(stored.back().unwrap().relative_key(first) >> 16, 65535);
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
    pub(crate) projected: Option<ProjectionIndex>,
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
        let layout = match self.current.upgrade() {
            Some(layout) if layout.extent == extent && layout.columns == columns => layout,
            previous => {
                let next = match self.retained.take() {
                    Some(RetainedLayout::Retired(layout, _lease)) => {
                        layout.refresh(history, extent, columns)
                    }
                    _ => match previous.filter(|layout| layout.can_refresh(&extent, columns)) {
                        // GTK's rail can hold the old layout while the PTY
                        // advances. The old view keeps its anchor coordinates;
                        // a large index shares its unchanged interior pages.
                        Some(layout) => layout.snapshot_index().refresh(history, extent, columns),
                        None => HistoryLayout::new(history, extent, columns),
                    },
                };
                let layout = Arc::new(next);
                self.current = Arc::downgrade(&layout);
                layout
            }
        };
        if self.retained.is_none() && !layout.is_empty() {
            self.retained = retention
                .and_then(|budget| budget.reserve(layout.index_bytes()))
                .map(|lease| RetainedLayout::Current(Arc::clone(&layout), lease));
        }
        layout
    }

    pub(crate) fn is_current(&self, layout: &HistoryLayout) -> bool {
        std::ptr::eq(self.current.as_ptr(), layout)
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
            Some(VecDeque::new())
        } else {
            debug_assert_eq!(extent.end - extent.start, history.len() as u64);
            Self::project(history, extent.start, columns)
        };
        Self {
            extent,
            columns,
            projected: projected.map(ProjectionIndex::Ring),
            viewport: Mutex::default(),
        }
    }

    fn can_refresh(&self, extent: &Range<u64>, columns: usize) -> bool {
        self.columns == columns
            && columns != 1
            && self.extent.start <= extent.start
            && extent.start < self.extent.end
            && self.extent.end < extent.end
            && extent.end - extent.start <= MAX_PROJECTED_ROWS as u64
            && self.projected.is_some()
    }

    fn snapshot_index(&self) -> Self {
        Self {
            extent: self.extent.clone(),
            columns: self.columns,
            projected: self.projected.as_ref().map(ProjectionIndex::snapshot),
            viewport: Mutex::default(),
        }
    }

    fn refresh(
        mut self,
        history: &VecDeque<ScrollbackLine>,
        extent: Range<u64>,
        columns: usize,
    ) -> Self {
        if !self.can_refresh(&extent, columns) {
            return Self::new(history, extent, columns);
        }
        let rows = self.projected.as_mut().expect("refreshable index");

        // New output can continue the last logical line, so reflow it from
        // the preceding hard break. Eviction can also change the first
        // logical line's wrapping by removing its beginning.
        let shared_rows = (self.extent.end - extent.start) as usize;
        let Some(last_break) = history
            .range(..shared_rows)
            .rposition(|line| !line.is_wrapped)
        else {
            return Self::new(history, extent, columns);
        };
        let tail_start = last_break + 1;
        let old_start = self.extent.start;
        let dropped = (extent.start - old_start) as usize;
        let before_source = |source| {
            rows.partition_point(|row| ((row.relative_key(old_start) >> 16) as usize) < source)
        };
        let first_key = StoredProjectedRow::key(dropped as u16, 0);
        let mut first = if dropped == 0 {
            0
        } else {
            before_source(dropped)
        };
        let mut prefix = VecDeque::new();
        if dropped != 0
            && (first == 0
                || rows.get(first - 1).expect("preceding index row").wrapped
                || rows
                    .get(first)
                    .is_none_or(|row| row.relative_key(old_start) != first_key))
        {
            let prefix_end = history
                .range(..tail_start)
                .position(|line| !line.is_wrapped)
                .expect("tail starts after a hard break")
                + 1;
            first = before_source(dropped + prefix_end);
            if Self::project_range(history, extent.start, columns, 0..prefix_end, &mut prefix)
                .is_none()
            {
                self.projected = None;
                self.extent = extent;
                return self;
            }
        }
        let end = if tail_start == shared_rows {
            rows.len()
        } else {
            before_source(dropped + tail_start)
        };
        let range = tail_start..history.len();
        let complete = match rows {
            ProjectionIndex::Ring(rows) => {
                rows.truncate(end);
                rows.drain(..first);
                let complete = Self::project_range(history, extent.start, columns, range, rows)
                    .is_some()
                    && rows.len() + prefix.len() <= MAX_PROJECTED_ROWS;
                if complete {
                    rows.reserve(prefix.len());
                    for row in prefix.into_iter().rev() {
                        rows.push_front(row);
                    }
                }
                complete
            }
            ProjectionIndex::Shared(rows) => {
                let mut suffix = VecDeque::new();
                let complete =
                    Self::project_range(history, extent.start, columns, range, &mut suffix)
                        .is_some()
                        && end - first + prefix.len() + suffix.len() <= MAX_PROJECTED_ROWS;
                if complete {
                    rows.retain(first..end);
                    rows.prepend(prefix.make_contiguous());
                    rows.append(suffix.make_contiguous());
                }
                complete
            }
        };
        if !complete {
            self.projected = None;
        }
        self.extent = extent;
        self
    }

    pub fn len(&self) -> usize {
        self.projected.as_ref().map_or_else(
            || (self.extent.end - self.extent.start) as usize,
            ProjectionIndex::len,
        )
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
                .map_or(0, ProjectionIndex::heap_bytes)
    }

    pub fn anchor_at(&self, visual_row: usize) -> Option<HistoryAnchor> {
        match &self.projected {
            Some(rows) => rows
                .get(visual_row)
                .map(|row| row.absolute(self.extent.start).anchor),
            None => (visual_row < self.len()).then(|| HistoryAnchor {
                row: self.extent.start + visual_row as u64,
                column: 0,
            }),
        }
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
        self.projected.as_ref().map_or(relative as usize, |rows| {
            debug_assert!(relative <= u64::from(u16::MAX));
            let key = StoredProjectedRow::key(relative as u16, anchor.column);
            rows.partition_point(|row| row.relative_key(self.extent.start) <= key)
                .saturating_sub(1)
        })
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
    ) -> Option<VecDeque<StoredProjectedRow>> {
        if history.len() > MAX_PROJECTED_ROWS {
            return None;
        }
        if columns == 1 {
            return Self::project_single_column(history, first);
        }
        if Self::narrow_projection_overflows(history, columns) {
            return None;
        }
        let mut rows = VecDeque::with_capacity(history.len());
        Self::project_range(history, first, columns, 0..history.len(), &mut rows)?;
        Some(rows)
    }

    fn narrow_projection_overflows(history: &VecDeque<ScrollbackLine>, columns: usize) -> bool {
        if !(2..=4).contains(&columns) || history.len() < 8192 {
            return false;
        }
        // At widths above one, projection preserves these source cells.
        // A dense prefix alone can exceed the global row cap. Checking just
        // that prefix avoids building an index that would be discarded.
        let prefix = (history.len() / 4).min(4096);
        let minimum = MAX_PROJECTED_ROWS * columns / prefix + 1;
        history
            .iter()
            .take(prefix)
            .all(|line| source_columns(line) >= minimum)
    }

    fn project_range(
        history: &VecDeque<ScrollbackLine>,
        first: u64,
        columns: usize,
        range: Range<usize>,
        rows: &mut VecDeque<StoredProjectedRow>,
    ) -> Option<()> {
        let source_rows = (range.start..).map(|index| (first as u16).wrapping_add(index as u16));
        let mut lines = source_rows.zip(history.range(range));
        while let Some((row, line)) = lines.next() {
            let length = source_columns(line);
            if !line.is_wrapped && length <= columns {
                // A complete logical line needs no wrapping or continuation checks.
                if rows.len() == MAX_PROJECTED_ROWS {
                    return None;
                }
                rows.push_back(StoredProjectedRow {
                    uncertain_reference: line.has_uncertain_reference_boundary(),
                    ..StoredProjectedRow::new((row, 0), length, false)
                });
            } else {
                Self::project_group(row, line, length, &mut lines, columns, rows)?;
            }
        }
        Some(())
    }

    #[inline(never)]
    fn project_group<'a>(
        mut row: u16,
        mut line: &'a ScrollbackLine,
        mut length: usize,
        lines: &mut impl Iterator<Item = (u16, &'a ScrollbackLine)>,
        columns: usize,
        rows: &mut VecDeque<StoredProjectedRow>,
    ) -> Option<()> {
        let group_start = rows.len();
        let mut group_uncertain = false;
        let mut start = (row, 0);
        let mut used = 0;
        loop {
            group_uncertain |= line.has_uncertain_reference_boundary();
            if !line.has_reflow_wide_continuations() {
                let room = columns - used;
                if length <= room {
                    used += length;
                } else {
                    // The last row stays open until its logical line ends.
                    let complete_rows = (length - room - 1) / columns;
                    if complete_rows + 1 > MAX_PROJECTED_ROWS - rows.len() {
                        return None;
                    }
                    rows.push_back(StoredProjectedRow::new(start, columns, true));
                    rows.extend((0..complete_rows).map(|index| {
                        StoredProjectedRow::new(
                            (row, (room + index * columns) as u16),
                            columns,
                            true,
                        )
                    }));
                    let tail = room + complete_rows * columns;
                    start = (row, tail as u16);
                    used = length - tail;
                }
            } else {
                let continuations = line.reflow_wide_continuations();
                let mut column = 0;
                while column < length {
                    let mut take = (columns - used).min(length - column);
                    let boundary = (column + take) as u16;
                    if take != 0
                        && continuations.last().is_some_and(|&last| boundary <= last)
                        && continuations.binary_search(&boundary).is_ok()
                    {
                        take -= 1;
                    }
                    used += take;
                    column += take;
                    // Keep the last fragment pending for a soft wrap. With
                    // cells left in this source row, the boundary is known.
                    if column < length {
                        push_projected(rows, start, used, true)?;
                        start = (row, column as u16);
                        used = 0;
                    }
                }
            }
            if !line.is_wrapped {
                push_projected(rows, start, used, false)?;
                break;
            }
            let Some((next, next_line)) = lines.next() else {
                push_projected(rows, start, used, true)?;
                break;
            };
            row = next;
            line = next_line;
            length = source_columns(line);
        }
        if group_uncertain {
            for row in rows.range_mut(group_start..) {
                row.uncertain_reference = true;
            }
        }
        Some(())
    }

    #[inline(never)]
    fn project_single_column(
        history: &VecDeque<ScrollbackLine>,
        first: u64,
    ) -> Option<VecDeque<StoredProjectedRow>> {
        let capacity = Self::single_column_rows(history)?;
        let mut rows = VecDeque::with_capacity(capacity);
        let first = first as u16;
        let mut source_start = first;
        let mut projected_start = 0;
        let mut uncertain = false;
        for (index, line) in history.iter().enumerate() {
            let length = source_columns(line);
            let row = first.wrapping_add(index as u16);
            let anchor = |column| StoredProjectedRow::new((row, column as u16), 1, true);
            uncertain |= line.has_uncertain_reference_boundary();
            let continuations = line.reflow_wide_continuations();
            if let &[skipped] = continuations {
                // One hole can be mapped from visible ordinals in one batch.
                let skipped = usize::from(skipped);
                let count = length - usize::from(skipped < length);
                rows.extend(
                    (0..count).map(|column| anchor(column + usize::from(column >= skipped))),
                );
            } else {
                let mut start = 0;
                for &column in continuations {
                    let column = usize::from(column);
                    if column >= length {
                        break;
                    }
                    rows.extend((start..column).map(anchor));
                    start = column + 1;
                }
                rows.extend((start..length).map(anchor));
            }
            if !line.is_wrapped || index + 1 == history.len() {
                if let Some(first) = rows.get_mut(projected_start) {
                    // The logical line may begin before its first visible cell.
                    first.key = StoredProjectedRow::key(source_start, 0);
                    rows.back_mut().unwrap().wrapped = line.is_wrapped;
                } else {
                    rows.push_back(StoredProjectedRow::new(
                        (source_start, 0),
                        0,
                        line.is_wrapped,
                    ));
                }
                if uncertain {
                    for row in rows.range_mut(projected_start..) {
                        row.uncertain_reference = true;
                    }
                }
                source_start = row.wrapping_add(1);
                projected_start = rows.len();
                uncertain = false;
            }
        }
        debug_assert_eq!(rows.len(), capacity);
        Some(rows)
    }

    fn single_column_rows(history: &VecDeque<ScrollbackLine>) -> Option<usize> {
        // Count the cells that can occupy a row alone. An empty logical line
        // still occupies one row, including an unfinished soft-wrapped tail.
        let mut rows = 0;
        let mut has_cells = false;
        for line in history {
            let length = source_columns(line);
            let continuations = line.reflow_wide_continuations();
            let omitted = if continuations
                .last()
                .is_some_and(|&last| usize::from(last) >= length)
            {
                continuations.partition_point(|&column| usize::from(column) < length)
            } else {
                continuations.len()
            };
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
fn single_column_projection_keeps_an_empty_group_prefix_and_uncertainty() {
    let mut cells = [
        TerminalCell {
            character: '界',
            ..TerminalCell::default()
        },
        TerminalCell::default(),
        TerminalCell {
            character: 'x',
            ..TerminalCell::default()
        },
    ];
    cells[0].flags.set_wide(true);
    cells[1].flags.set_wide_continuation(true);
    let mut uncertain_tail = ScrollbackLine::compress(&[], false);
    uncertain_tail.mark_uncertain_reference_boundary();
    let history = VecDeque::from([
        ScrollbackLine::compress(&[], true),
        ScrollbackLine::compress(&cells, true),
        uncertain_tail,
        ScrollbackLine::compress(&[], true),
    ]);
    let layout = HistoryLayout::new(&history, 57..61, 1);
    let rows: Vec<_> = (0..layout.len())
        .map(|i| {
            let row = layout.projected_row(i).unwrap();
            (
                row.anchor.row,
                row.anchor.column,
                row.cells,
                row.wrapped,
                layout.has_uncertain_reference_boundary(i).unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            (57, 0, 1, true, true),
            (58, 2, 1, false, true),
            (60, 0, 0, true, false)
        ],
    );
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
        unknown.clone(),
        row("b", false),
        unknown,
        row("c", false),
    ]);
    let layout = HistoryLayout::new(&raw, 20..26, 4);
    let uncertainty: Vec<_> = (0..layout.len())
        .map(|index| layout.has_uncertain_reference_boundary(index).unwrap())
        .collect();
    assert_eq!(uncertainty, [false, true, true, true, false, true, false]);
}

#[test]
fn narrow_projection_checks_source_content_before_falling_back() {
    let glyph = TerminalCell {
        character: 'x',
        ..TerminalCell::default()
    };
    for (length, overflows) in [(65, true), (4, false)] {
        let mut cells = [TerminalCell::default(); 120];
        cells[..length].fill(glyph);
        let line = ScrollbackLine::compress(&cells, false);
        let history = std::iter::repeat_n(line, 8192).collect();
        assert_eq!(
            HistoryLayout::narrow_projection_overflows(&history, 2),
            overflows
        );
        let mut expected = VecDeque::new();
        let completed =
            HistoryLayout::project_range(&history, 0, 2, 0..history.len(), &mut expected);
        assert_eq!(completed.is_none(), overflows);
        assert_eq!(
            HistoryLayout::project(&history, 0, 2),
            completed.map(|()| expected)
        );
    }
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
        projected.back().unwrap().absolute(0).anchor,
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
    // Both positions come from a u16-wide archive row. Preserve zero as
    // a valid boundary and widen only when addressing a cell slice.
    pub(crate) synthetic_gap: Option<u16>,
    pub(crate) synthetic_copy_suffix: Option<u16>,
}

impl HistoryCopyRow {
    pub(crate) fn from_line(line: &ScrollbackLine, decoded: &mut Vec<TerminalCell>) -> Self {
        line.decompress_into(decoded);
        Self::from_cells(line, Arc::from(decoded.as_slice()))
    }

    pub(crate) fn from_cells(line: &ScrollbackLine, cells: Arc<[TerminalCell]>) -> Self {
        debug_assert_eq!(line.columns(), cells.len());
        Self {
            row: Row {
                cells,
                wrapped: line.is_wrapped,
            },
            underline_colors: (!line.underline_color_runs().is_empty())
                .then(|| Arc::from(line.underline_color_runs())),
            annotations: line.row_annotations().cloned(),
            hyperlink_ids: None,
            synthetic_gap: line.synthetic_margin_gap().map(|column| column as u16),
            synthetic_copy_suffix: line
                .synthetic_copy_suffix_start()
                .map(|column| column as u16),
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
pub(crate) struct HistoryViewportCache {
    window: Option<CachedViewport>,
    pub(crate) boundaries: ReferenceBoundaries,
}

// The layout is immutable for the lifetime of this cache. Keep a fixed
// mask even if a large page could not be retained under the row budget.
#[derive(Default)]
pub(crate) struct ReferenceBoundaries {
    range: Range<usize>,
    uncertain: u128,
}

impl ReferenceBoundaries {
    pub(crate) fn read(
        &mut self,
        mut range: Range<usize>,
        mut is_uncertain: impl FnMut(usize) -> bool,
    ) -> u128 {
        // Any canvas overscan row outside this mask is always uncertain.
        let width = u128::BITS as usize;
        range.end = range.start + range.len().min(width);
        let mut incoming = range.clone();
        let mut bits = 0;
        if range.len() == self.range.len() {
            let shift = range.start.abs_diff(self.range.start);
            if shift == 0 {
                return self.uncertain;
            }
            if shift < range.len() {
                if range.start > self.range.start {
                    bits = self.uncertain >> shift;
                    incoming.start = self.range.end;
                } else {
                    // Discard rows leaving the bottom before a later reverse scroll.
                    bits = (self.uncertain << shift) & (u128::MAX >> (width - range.len()));
                    incoming.end = self.range.start;
                }
            }
        }
        for index in incoming {
            if is_uncertain(index) {
                bits |= 1 << (index - range.start);
            }
        }
        self.range = range;
        self.uncertain = bits;
        bits
    }
}

#[cfg(test)]
mod viewport_tests;

struct CachedViewport {
    first: usize,
    rows: Arc<[HistoryCopyRow]>,
    links_cached: bool,
    lease: RetainedBytes,
}

impl CachedViewport {
    // When the last consumer has dropped its page, the cache is the sole
    // owner of the row list. Keep the overlap in place during short scrolls.
    fn slide(
        &mut self,
        first: usize,
        materialize: &mut impl FnMut(usize) -> HistoryCopyRow,
        collect_links: bool,
    ) -> Option<Arc<[HistoryCopyRow]>> {
        let shift = first.abs_diff(self.first);
        let mut incoming = smallvec::SmallVec::<[HistoryCopyRow; 8]>::new();
        if shift > incoming.inline_size() {
            return None;
        }
        let rows = Arc::get_mut(&mut self.rows)?;
        let len = rows.len();
        debug_assert!(shift > 0 && shift < len);
        let forward = self.first < first;
        let (old, new) = if forward {
            (0, len - shift)
        } else {
            (len - shift, 0)
        };
        let mut ids = Vec::new();
        for index in first + new..first + new + shift {
            let mut row = materialize(index);
            if collect_links {
                row.cache_hyperlinks(&mut ids);
            }
            incoming.push(row);
        }
        // Both slices contain the same number of rows. The allocation
        // headers and fixed row costs cancel in the replacement charge.
        let bytes = self.lease.bytes() - history_rows_retained_bytes(&rows[old..old + shift])
            + history_rows_retained_bytes(&incoming);
        if !self.lease.try_resize(bytes) {
            // The old viewport still fits. Deliver the larger page without
            // retaining it or decoding its incoming rows a second time.
            return Some(if forward {
                rows[shift..].iter().cloned().chain(incoming).collect()
            } else {
                incoming
                    .into_iter()
                    .chain(rows[..len - shift].iter().cloned())
                    .collect()
            });
        }
        if forward {
            rows.rotate_left(shift);
        } else {
            rows.rotate_right(shift);
        }
        rows[new..new + shift].swap_with_slice(&mut incoming);
        self.first = first;
        self.links_cached = collect_links;
        Some(Arc::clone(&self.rows))
    }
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
            .window
            .as_mut()
            .filter(|window| window.first < range.end && first < window.first + window.rows.len());
        // A page jump needs its link table once. Build row summaries when a
        // later overlapping request can reuse them during scrolling.
        let cache_links = collect_links && cached.is_some();
        let rows: Arc<[HistoryCopyRow]> = if let Some(window) = cached {
            let links_ready = window.links_cached;
            if window.rows.len() == range.len() && (!cache_links || links_ready) {
                if window.first == first {
                    return (Arc::clone(&window.rows), links_ready);
                }
                if let Some(rows) = window.slide(first, &mut materialize, cache_links) {
                    return (rows, cache_links);
                }
            }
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
        if let Some(window) = &mut self.window {
            if window.lease.try_resize(bytes) {
                window.first = first;
                window.rows = Arc::clone(&rows);
                window.links_cached = cache_links;
            }
        } else if let Some(lease) = budget.reserve(bytes) {
            self.window = Some(CachedViewport {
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
    let origin = (1u64 << 48) + 65533;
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

#[test]
fn refreshing_projection_reuses_rows_across_ring_and_source_key_wraps() {
    let cells = [TerminalCell {
        character: 'x',
        ..TerminalCell::default()
    }; 7];
    let line = |index: usize| {
        let mut line = ScrollbackLine::compress(&cells[..index % 8], index % 3 != 2);
        if index % 11 == 0 {
            line.mark_uncertain_reference_boundary();
        }
        line
    };
    for columns in [3, 7, 24] {
        let mut history: VecDeque<_> = (0..16).map(line).collect();
        let origin = (1u64 << 48) + u64::from(u16::MAX) - 24;
        let mut extent = origin..origin + history.len() as u64;
        let mut layout = HistoryLayout::new(&history, extent.clone(), columns);
        let mut wrapped_storage = false;
        for index in 16..200 {
            history.pop_front();
            history.push_back(line(index));
            extent = extent.start + 1..extent.end + 1;
            layout = layout.refresh(&history, extent.clone(), columns);
            let rebuilt = HistoryLayout::new(&history, extent.clone(), columns);
            assert_eq!(layout.projected, rebuilt.projected, "step {index}");
            if let Some(ProjectionIndex::Ring(rows)) = &layout.projected {
                wrapped_storage |= !rows.as_slices().1.is_empty();
            }
            for index in 0..layout.len() {
                let anchor = layout.anchor_at(index).unwrap();
                assert_eq!(Some(anchor), rebuilt.anchor_at(index));
                assert_eq!(layout.row_at(anchor), index);
            }
        }
        assert!(wrapped_storage);
    }
}

#[test]
fn held_large_projections_share_pages_without_mutating_older_snapshots() {
    let mut wide = TerminalCell {
        character: '界',
        ..TerminalCell::default()
    };
    wide.flags.set_wide(true);
    let mut continuation = TerminalCell::default();
    continuation.flags.set_wide_continuation(true);
    let mut end = ScrollbackLine::compress(&[wide, continuation], false);
    end.mark_uncertain_reference_boundary();
    let stem = ScrollbackLine::compress(&[wide, continuation, wide, continuation], true);
    let line = |index: usize| if index % 3 == 2 { &end } else { &stem };
    let mut history: VecDeque<_> = (0..SHARE_PROJECTED_ROWS).map(|i| line(i).clone()).collect();
    let origin = (1u64 << 36) + u64::from(u16::MAX) - 3;
    let mut extent = origin..origin + history.len() as u64;
    let mut cache = HistoryLayoutCache::default();
    let mut current = cache.read(&history, extent.clone(), 4, None);
    for step in [1, 1, 1, PROJECTED_PAGE_ROWS + 1, 2, 2] {
        let old_history = history.clone();
        let old_extent = extent.clone();
        history.drain(..step);
        for index in extent.end..extent.end + step as u64 {
            history.push_back(line((index - origin) as usize).clone());
        }
        extent = extent.start + step as u64..extent.end + step as u64;
        let next = cache.read(&history, extent.clone(), 4, None);
        assert_eq!(
            next.projected,
            HistoryLayout::new(&history, extent.clone(), 4).projected
        );
        assert_eq!(
            current.projected,
            HistoryLayout::new(&old_history, old_extent, 4).projected
        );
        let Some(ProjectionIndex::Shared(next_index)) = &next.projected else {
            panic!("held large layouts must switch to shared pages");
        };
        if let Some(ProjectionIndex::Shared(old_index)) = &current.projected {
            assert!(old_index
                .pages
                .iter()
                .skip(1)
                .take(old_index.pages.len() - 2)
                .any(|old| { next_index.pages.iter().any(|page| Arc::ptr_eq(old, page)) }));
        }
        for row in [
            0,
            1,
            PROJECTED_PAGE_ROWS - 1,
            PROJECTED_PAGE_ROWS,
            next.len() - 1,
        ] {
            let anchor = next.anchor_at(row).unwrap();
            assert_eq!(next.row_at(anchor), row);
        }
        current = next;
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
    rows: &mut VecDeque<StoredProjectedRow>,
    anchor: (u16, u16),
    cells: usize,
    wrapped: bool,
) -> Option<()> {
    if rows.len() == MAX_PROJECTED_ROWS {
        return None;
    }
    rows.push_back(StoredProjectedRow::new(anchor, cells, wrapped));
    Some(())
}

pub(crate) fn source_columns(line: &ScrollbackLine) -> usize {
    if line.is_wrapped {
        return line.synthetic_copy_suffix_start().unwrap_or_else(|| {
            line.synthetic_margin_gap()
                .unwrap_or_else(|| line.columns())
        });
    }
    line.reflow_content_len()
        .max(line.drawn_space_end())
        .max(line.underline_color_end())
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
