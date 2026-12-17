//! Compare typed cell data for immutable frame captures. A delivery
//! still retains each logical row including its own wrapping and sidecars.
use super::{Color, TerminalCell, TerminalGrid, DEFAULT_COLOR_TAG};

/// When comparing consecutive table rows, try the last differing
/// column first. A match there still requires a full typed comparison.
#[derive(Default)]
pub(crate) struct RowComparison {
    column: usize,
}
impl RowComparison {
    /// A saved column changes only comparison order. Frames wider than
    /// the hint can represent fall back to probing the first column.
    pub(crate) fn column(&self) -> u16 {
        u16::try_from(self.column).unwrap_or(0)
    }

    pub(crate) fn from_column(column: u16) -> Self {
        Self {
            column: usize::from(column),
        }
    }

    /// Probe a prior capture separately. On a miss, start the usual
    /// typed comparison at column zero so moving colors need one scan.
    #[inline]
    pub(crate) fn differs_at(
        &mut self,
        column: u16,
        a: &[TerminalCell],
        b: &[TerminalCell],
    ) -> bool {
        let column = usize::from(column);
        if column < a.len() && column < b.len() && a[column] != b[column] {
            self.column = column;
            return true;
        }
        false
    }

    #[inline]
    pub(crate) fn equal(&mut self, a: &[TerminalCell], b: &[TerminalCell]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        if self.column < a.len() && a[self.column] != b[self.column] {
            return false;
        }
        // A varying field can move between successive rows. Once the
        // previous column misses, look for a scalar difference before
        // checking the complete rendition of both equal prefixes.
        if self.column >= 8 {
            if let Some(column) = a
                .iter()
                .zip(b)
                .position(|(x, y)| x.character != y.character)
            {
                self.column = column;
                return false;
            }
            self.column = 0;
        }
        if let Some(column) = a.iter().zip(b).position(|(x, y)| x != y) {
            self.column = column;
            return false;
        }
        true
    }
}

// Compare only initialized fields. Color payloads are irrelevant when
// the discriminants prove both paint planes are default in every cell.
#[inline(never)]
fn equal_default_rows(a: &[TerminalCell], b: &[TerminalCell]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let metadata =
        |c: &TerminalCell| u32::from(c.flags.0) | (u32::from(c.hyperlink_id.as_raw()) << 16);
    let mut diff = 0u32;
    for (x, y) in a.iter().zip(b) {
        diff |= x.character as u32 ^ y.character as u32;
        diff |= metadata(x) ^ metadata(y);
        diff |= u32::from(
            (x.foreground.tag() ^ DEFAULT_COLOR_TAG)
                | (x.background.tag() ^ DEFAULT_COLOR_TAG)
                | (y.foreground.tag() ^ DEFAULT_COLOR_TAG)
                | (y.background.tag() ^ DEFAULT_COLOR_TAG),
        );
    }
    diff == 0
}

/// Nondefault cell bounds belonging to the last successful capture.
#[derive(Default)]
pub(crate) struct FrameCellBounds(Vec<usize>);

impl FrameCellBounds {
    pub(crate) fn record(&mut self, grid: &TerminalGrid) {
        self.0.clone_from(&grid.archive_content_ends);
    }

    #[inline]
    pub(crate) fn matches(
        &self,
        old: &[TerminalCell],
        grid: &TerminalGrid,
        row: usize,
        comparison: &mut RowComparison,
    ) -> bool {
        let current = &grid[row];
        if old.len() != current.len() {
            return false;
        }
        let before = self.0.get(row).copied().unwrap_or(old.len());
        debug_assert!(old[before..]
            .iter()
            .all(|cell| *cell == TerminalCell::DEFAULT));
        let end = before.max(grid.archive_content_end(row, current));
        comparison.equal(&old[..end], &current[..end])
    }
}

impl TerminalGrid {
    /// Compare only the prefix when the remaining cells in both rows
    /// are known default blanks. Unequal bounds can simply skip reuse.
    #[inline]
    pub(crate) fn can_share_cells(
        &self,
        a: usize,
        b: usize,
        comparison: &mut RowComparison,
        repeated: bool,
    ) -> bool {
        if self.archive_content_ends.is_empty() {
            return false;
        }
        let (x, y) = (&self[a], &self[b]);
        let end = self.archive_content_end(a, x);
        if end != self.archive_content_end(b, y) {
            return false;
        }
        let (x, y) = (&x[..end], &y[..end]);
        if repeated
            && end >= 64
            && x[0] == y[0]
            && x[0].foreground == Color::Default
            && x[0].background == Color::Default
            && equal_default_rows(x, y)
        {
            return true;
        }
        comparison.equal(x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HyperlinkId;

    #[test]
    fn frame_row_comparisons_find_moving_differences_and_color_payloads() {
        let mut comparison = RowComparison::default();
        for len in [400, 120, 65, 64, 63, 31, 8, 1, 0] {
            let mut a = vec![TerminalCell::default(); len];
            let mut b = a.clone();
            assert!(comparison.equal(&a, &b));
            assert!(equal_default_rows(&a, &b));
            for col in (0..len).rev() {
                let cell = TerminalCell::default();
                let mut styled = cell;
                styled.flags.set_bold(true);
                for changed in [
                    TerminalCell {
                        character: '界',
                        ..cell
                    },
                    TerminalCell {
                        character: '\u{10ffff}',
                        ..cell
                    },
                    styled,
                    TerminalCell {
                        hyperlink_id: HyperlinkId::from_raw(17),
                        ..cell
                    },
                    TerminalCell {
                        foreground: Color::Blue,
                        ..cell
                    },
                    TerminalCell {
                        background: Color::Indexed(3),
                        ..cell
                    },
                    TerminalCell {
                        foreground: Color::Rgb(1, 2, 3),
                        ..cell
                    },
                ] {
                    b[col] = changed;
                    assert!(!comparison.equal(&a, &b));
                    assert!(!equal_default_rows(&a, &b));
                    a[col] = changed;
                    assert!(comparison.equal(&a, &b));
                    assert_eq!(
                        equal_default_rows(&a, &b),
                        changed.foreground == Color::Default
                            && changed.background == Color::Default
                    );
                    a[col] = cell;
                    b[col] = cell;
                }
                a[col].foreground = Color::Rgb(31, 42, 55);
                b[col].foreground = Color::Rgb(31, 42, 56);
                assert!(!comparison.equal(&a, &b));
                a[col] = cell;
                b[col] = cell;
            }
            b.push(TerminalCell::default());
            assert!(!comparison.equal(&a, &b));
            assert!(!equal_default_rows(&a, &b));
        }
    }

    #[test]
    fn row_comparison_checks_differences_outside_the_hint_range() {
        let mut comparison = RowComparison::default();
        let a = vec![TerminalCell::default(); usize::from(u16::MAX) + 2];
        let mut b = a.clone();
        b.last_mut().unwrap().character = 'x';
        assert!(!comparison.equal(&a, &b));
        assert_eq!(comparison.column(), 0);
        let mut restored = RowComparison::from_column(comparison.column());
        assert!(!restored.equal(&a, &b));
        assert!(restored.equal(&a, &a));
        assert!(!restored.differs_at(5, &a[..3], &b));
    }

    #[test]
    fn frame_cell_bounds_cover_erased_and_new_content_across_row_moves() {
        let mut grid = TerminalGrid::new(3, 212);
        grid.track_archive_content_ends(true, true);
        let mut bounds = FrameCellBounds::default();
        let mut comparison = RowComparison::default();
        let mut old = grid[0].to_vec();
        for i in [1, 212, 37, 210, 3, 134, 0, 1, 0] {
            grid.fill_cells(TerminalCell::default());
            if i != 0 {
                grid.row_cells_mut(0, i - 1..i)[0].character = 'X';
            }
            assert_eq!(
                bounds.matches(&old, &grid, 0, &mut comparison),
                old == grid[0]
            );
            bounds.record(&grid);
            old.copy_from_slice(&grid[0]);
            assert!(bounds.matches(&old, &grid, 0, &mut comparison));
            grid.scroll_up_by(1, TerminalCell::default());
            assert_eq!(
                bounds.matches(&old, &grid, 0, &mut comparison),
                old == grid[0]
            );
        }
        grid.track_archive_content_ends(false, false);
        bounds.record(&grid);
        let old = grid[0].to_vec();
        grid.row_cells_mut(0, 211..212)[0].character = 'Y';
        assert!(!bounds.matches(&old, &grid, 0, &mut comparison));
        assert!(!grid.can_share_cells(0, 1, &mut comparison, true));
    }
}
