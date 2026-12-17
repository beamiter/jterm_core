//! A complete default ASCII row may scroll into history before any reader
//! requests individual cells. Keep its existing compact repaint payload and
//! expand it only on observation or an ordinary edit. The key is a physical
//! row in the same ring as the cells, independent of logical wrap metadata.
use super::{plain_ascii::AsciiPayload, GridCells, TerminalCell, TerminalGrid};
use std::ops::{Index, IndexMut, Range};
use std::sync::{Arc, OnceLock};

pub(super) struct CellStorage {
    dense: Vec<TerminalCell>,
    pub(super) text: AsciiPayload,
    pending: Option<Box<Pending>>,
}

#[derive(Default)]
struct Deferred {
    offset: u16,
    len: u16,
    tracked: bool,
    view: OnceLock<Arc<[TerminalCell]>>,
}

struct Pending {
    rows: Box<[Deferred]>,
    active: usize,
    cols: usize,
}

impl Deferred {
    fn paint(&self, cells: &mut [TerminalCell], text: &AsciiPayload) {
        let bytes = text.read(self.offset, self.len);
        let len = bytes.len();
        TerminalGrid::write_default_ascii::<false>(&mut cells[..len], bytes, self.tracked);
        GridCells::clear_cells(&mut cells[len..], TerminalCell::DEFAULT);
    }

    fn materialize(&mut self, cells: &mut [TerminalCell], text: &AsciiPayload) {
        if self.len == 0 {
            return;
        }
        if let Some(view) = self.view.take() {
            cells.copy_from_slice(&view);
        } else {
            self.paint(cells, text);
        }
        self.len = 0;
    }
}

impl CellStorage {
    pub(super) fn new(cells: Vec<TerminalCell>) -> Self {
        Self {
            dense: cells,
            text: AsciiPayload::default(),
            pending: None,
        }
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.dense.len()
    }

    /// One descriptor per physical row. Only batches fitting the bounded
    /// ASCII payload enter this path. No second copy of the byte slab.
    pub(super) fn prepare(&mut self, cols: usize) {
        debug_assert!(cols > 0 && self.len() % cols == 0);
        let size = self.len();
        self.pending.get_or_insert_with(|| {
            Box::new(Pending {
                active: 0,
                rows: std::iter::repeat_with(Deferred::default)
                    .take(size / cols)
                    .collect(),
                cols,
            })
        });
    }

    // Called only after a complete overwrite and a proof of the blank suffix.
    // An empty line is filled immediately so a following partial write is cheap.
    #[inline]
    pub(super) fn stage(&mut self, base: usize, offset: u16, len: u16, tracked: bool) {
        let pending = self.pending.as_mut().unwrap();
        debug_assert_eq!(base % pending.cols, 0);
        debug_assert!(usize::from(len) <= pending.cols);
        let row = &mut pending.rows[base / pending.cols];
        pending.active -= usize::from(row.len != 0);
        pending.active += usize::from(len != 0);
        row.view.take();
        row.len = len;
        row.tracked = tracked;
        row.offset = offset;
        if len == 0 {
            GridCells::clear_cells(
                &mut self.dense[base..base + pending.cols],
                TerminalCell::DEFAULT,
            );
        }
    }

    #[inline]
    fn deferred(&self, index: usize) -> Option<(usize, &Arc<[TerminalCell]>)> {
        let pending = self.pending.as_deref()?;
        self.resolve(pending, index)
    }

    #[inline(never)]
    fn resolve<'a>(
        &'a self,
        pending: &'a Pending,
        index: usize,
    ) -> Option<(usize, &'a Arc<[TerminalCell]>)> {
        let physical = index / pending.cols;
        let row = pending.rows.get(physical)?;
        if row.len == 0 {
            return None;
        }
        let base = physical * pending.cols;
        // Allocate at most once per pending physical row. A delivered frame
        // shares this allocation, even when the next edit reuses the ring.
        let view = row.view.get_or_init(|| {
            let mut out = Arc::<[TerminalCell]>::from(&self.dense[base..base + pending.cols]);
            row.paint(Arc::get_mut(&mut out).unwrap(), &self.text);
            out
        });
        Some((base, view))
    }

    pub(super) fn dense_mut(&mut self) -> &mut [TerminalCell] {
        if let Some(mut pending) = self.pending.take() {
            for (row, cells) in pending
                .rows
                .iter_mut()
                .zip(self.dense.chunks_exact_mut(pending.cols))
            {
                row.materialize(cells, &self.text);
            }
        }
        &mut self.dense
    }

    pub(super) fn copy_within(&mut self, range: Range<usize>, to: usize) {
        self.dense_mut().copy_within(range, to);
    }

    pub(super) fn clone_rotated(&self, start: usize) -> Self {
        let mut dense = Vec::with_capacity(self.len());
        let (head, tail) = self.dense.split_at(start);
        dense.extend_from_slice(tail);
        dense.extend_from_slice(head);
        if let Some(pending) = &self.pending {
            for (row, cells) in pending
                .rows
                .iter()
                .cycle()
                .skip(start / pending.cols)
                .zip(dense.chunks_exact_mut(pending.cols))
            {
                if row.len != 0 {
                    row.paint(cells, &self.text);
                }
            }
        }
        Self {
            dense,
            text: self.text.clone(),
            pending: None,
        }
    }

    #[inline]
    pub(super) fn paint_parts(
        &mut self,
        span: Range<usize>,
    ) -> (&mut [TerminalCell], &mut AsciiPayload) {
        self.prepare_edit(span.clone());
        (&mut self.dense[span], &mut self.text)
    }

    // Only a mutation exposes dense storage. Resolve precisely the affected
    // rows before lending it out. Multi-row copies use dense_mut instead.
    #[inline]
    fn prepare_edit(&mut self, range: Range<usize>) {
        if let Some(pending) = self.pending.as_mut() {
            pending.resolve_edit(range, &mut self.dense, &self.text);
            // Retire the table on the last edit, so a later interactive
            // application does not pay for the preceding stream of text.
            if pending.active == 0 {
                self.pending = None;
            }
        }
    }
}

impl Pending {
    #[inline(never)]
    fn resolve_edit(
        &mut self,
        range: Range<usize>,
        dense: &mut [TerminalCell],
        text: &AsciiPayload,
    ) {
        if range.is_empty() {
            return;
        }
        let first = range.start / self.cols;
        let last = (range.end - 1) / self.cols;
        for index in first..=last {
            let base = index * self.cols;
            let row = &mut self.rows[index];
            self.active -= usize::from(row.len != 0);
            row.materialize(&mut dense[base..base + self.cols], text);
        }
    }
}

impl Index<usize> for CellStorage {
    type Output = TerminalCell;
    #[inline]
    fn index(&self, index: usize) -> &TerminalCell {
        if let Some((base, cells)) = self.deferred(index) {
            return &cells[index - base];
        }
        &self.dense[index]
    }
}

impl Index<Range<usize>> for CellStorage {
    type Output = [TerminalCell];
    #[inline]
    fn index(&self, range: Range<usize>) -> &Self::Output {
        // A borrowed slice cannot span two independently represented rows.
        if let Some(pending) = self.pending.as_deref() {
            debug_assert!(
                range.is_empty() || range.start / pending.cols == (range.end - 1) / pending.cols
            );
            if let Some((base, cells)) = self.resolve(pending, range.start) {
                return &cells[range.start - base..range.end - base];
            }
        }
        &self.dense[range]
    }
}

impl IndexMut<Range<usize>> for CellStorage {
    #[inline]
    fn index_mut(&mut self, range: Range<usize>) -> &mut Self::Output {
        self.prepare_edit(range.clone());
        &mut self.dense[range]
    }
}

impl IndexMut<usize> for CellStorage {
    #[inline]
    fn index_mut(&mut self, index: usize) -> &mut TerminalCell {
        &mut self[index..index + 1][0]
    }
}

impl TerminalGrid {
    #[inline]
    pub(crate) fn capture_row_cells(&self, row: usize) -> Arc<[TerminalCell]> {
        let offset = self.cells.physical_offset(row * self.cols);
        let storage = &self.cells.storage;
        if let Some((_, view)) = storage.deferred(offset) {
            return Arc::clone(view);
        }
        Arc::from(&storage.dense[offset..offset + self.cols])
    }
}

#[cfg(test)]
impl CellStorage {
    pub(super) fn capacity(&self) -> usize {
        self.dense.capacity()
    }
    pub(super) fn as_ptr(&self) -> *const TerminalCell {
        self.dense.as_ptr()
    }
    pub(super) fn copy_from_slice(&mut self, cells: &[TerminalCell]) {
        self.dense_mut().copy_from_slice(cells);
    }
    pub(super) fn iter(&self) -> impl Iterator<Item = &TerminalCell> {
        (0..self.len()).map(|index| &self[index])
    }
}

#[cfg(test)]
impl std::fmt::Debug for CellStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

#[cfg(test)]
impl PartialEq for CellStorage {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{RawRowId, RegionDirection, RegionWrapPolicy};

    fn batch(grid: &mut TerminalGrid) {
        grid.scroll_ascii_lines(
            &[b"A B ", b"Second", b"THIRD", b"four", b"Last"],
            6,
            TerminalCell::DEFAULT,
            TerminalCell::DEFAULT,
            true,
            || RawRowId::UNTRACKED,
        );
    }

    #[test]
    fn pending_rows_share_frames_and_detach_before_edit() {
        for tracked in [false, true] {
            let mut grid = TerminalGrid::new(9, 182);
            grid.track_printed_spaces = tracked;
            batch(&mut grid);
            let table = grid.cells.storage.pending.as_deref().unwrap();
            assert_eq!(table.active, 5);
            assert!(table.rows.iter().all(|row| row.view.get().is_none()));

            // The ring has moved six rows. A clone must normalize the physical
            // order without forcing reads or sharing mutable storage.
            let mut cloned = grid.clone();
            assert_eq!(cloned.cells.start, 0);
            assert_eq!(cloned[3][0].character, 'A');
            assert_eq!(cloned[3][1].flags.printed_space(), tracked);
            assert!(table.rows.iter().all(|row| row.view.get().is_none()));

            let snapshot = grid.capture_row_cells(3);
            assert!(Arc::ptr_eq(&snapshot, &grid.capture_row_cells(3)));
            assert_eq!(
                table
                    .rows
                    .iter()
                    .filter(|row| row.view.get().is_some())
                    .count(),
                1
            );
            assert_eq!(snapshot.as_ref(), &cloned[3]);
            assert!(grid.iter().rev().eq(cloned.iter().rev()));
            grid[3][0].character = 'Q';
            assert_eq!(snapshot[0].character, 'A');
            assert_eq!(cloned[3][0].character, 'A');
            assert_eq!(grid[3][0].character, 'Q');
            for row in 4..8 {
                grid[row][1].character = '#';
            }
            assert!(grid.cells.storage.pending.is_none());
            cloned.cells_mut()[3 * 182].character = 'Z';
            assert_eq!(snapshot[0].character, 'A');
        }
    }

    #[test]
    fn full_scroll_recycles_deferred_prefix_without_reviving_old_dense_cells() {
        let mut grid = TerminalGrid::new(9, 182);
        for row in 0..9 {
            grid[row].fill(TerminalCell {
                character: 'Z',
                ..TerminalCell::DEFAULT
            });
        }
        batch(&mut grid);
        let held = grid.capture_row_cells(3);
        let mut dense = grid.clone();
        for _ in 0..9 {
            grid.scroll_up_by(1, TerminalCell::DEFAULT);
            dense.shift_rows_general::<false, false>(
                RegionDirection::Up,
                0..=8,
                1,
                TerminalCell::DEFAULT,
                RegionWrapPolicy::MoveWithRows,
                || RawRowId::UNTRACKED,
            );
            assert!(grid.iter().eq(dense.iter()));
            assert!(grid[8].iter().all(|c| *c == TerminalCell::DEFAULT));
        }
        assert_eq!(held[0].character, 'A');
        assert!(grid.cells.storage.pending.is_none());
    }

    #[test]
    fn unobserved_rotations_partial_scroll_and_resize_match_dense_cells() {
        let mut fast = TerminalGrid::new(9, 182);
        let mut dense = fast.clone();
        for round in 0..27 {
            batch(&mut fast);
            batch(&mut dense);
            dense.cells.storage.dense_mut();
            if round % 4 == 1 {
                for grid in [&mut fast, &mut dense] {
                    grid.shift_rows(
                        RegionDirection::Down,
                        2..=7,
                        2,
                        TerminalCell::DEFAULT,
                        RegionWrapPolicy::MoveWithRows,
                        || RawRowId::UNTRACKED,
                    );
                    grid[3][1].character = '!';
                }
            }
            if round % 6 == 4 {
                for grid in [&mut fast, &mut dense] {
                    grid.resize(9, 139, TerminalCell::DEFAULT);
                    grid.resize(9, 182, TerminalCell::DEFAULT);
                }
            }
            if round % 3 == 2 {
                assert!(fast.iter().eq(dense.iter()));
                for row in 0..fast.rows() {
                    assert_eq!(
                        fast.plain_archive(row).map(|p| p.written_text()),
                        dense.plain_archive(row).map(|p| p.written_text())
                    );
                }
            }
        }
    }

    #[test]
    fn compact_rows_stay_inside_the_byte_budget() {
        for (rows, cols, fits) in [
            (40, 409, true),
            (40, 410, false),
            (128, 128, true),
            (129, 100, false),
        ] {
            let mut grid = TerminalGrid::new(rows, cols);
            let line = vec![b'w'; cols];
            grid.scroll_ascii_lines(
                &vec![line.as_slice(); rows - 1],
                rows,
                TerminalCell::DEFAULT,
                TerminalCell::DEFAULT,
                true,
                || RawRowId::UNTRACKED,
            );
            assert_eq!(grid.cells.storage.pending.is_some(), fits);
            assert_eq!(grid[rows - 2][cols - 1].character, 'w');
            assert!(grid[rows - 1].iter().all(|c| *c == TerminalCell::DEFAULT));
        }
    }
}
