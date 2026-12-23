//! Explicit cluster-aware physical-row reads for the native opt-in route.
//! Ordinary native selection/render/history APIs are unchanged. A row read
//! emits retained original UTF-8 at selected heads and never repeats a tail.
use crate::{
    row_annotations::RowAnnotations, RawRowId, ScrollbackLine, TerminalCell, TerminalGrid,
};
use std::{borrow::Cow, ops::Range};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyError {
    MissingRow,
    ColumnBudget,
    ByteBudget,
    InvalidRange,
}

/// Bounded borrowed live row or bounded decoded retained row. No row/cluster
/// clone escapes its source lifetime. Copy output has a separate byte limit.
pub struct NativeRichRow<'a> {
    cells: Cow<'a, [TerminalCell]>,
    annotations: Option<&'a RowAnnotations>,
    row_id: RawRowId,
    wrapped: bool,
    margin_gap: Option<usize>,
    suffix_start: Option<usize>,
}
impl<'a> NativeRichRow<'a> {
    pub fn live_cluster(grid: &'a TerminalGrid, row: usize, column: usize) -> Option<&'a str> {
        (column < grid.cols())
            .then(|| grid.row_annotations(row)?.text(column))
            .flatten()
    }
    pub fn retained_cluster(line: &'a ScrollbackLine, column: usize) -> Option<&'a str> {
        (column < line.columns())
            .then(|| line.row_annotations()?.text(column))
            .flatten()
    }

    pub fn live(grid: &'a TerminalGrid, row: usize, max_columns: usize) -> Result<Self, CopyError> {
        let cells = grid.row_slice(row).ok_or(CopyError::MissingRow)?;
        if cells.len() > max_columns {
            return Err(CopyError::ColumnBudget);
        }
        Ok(Self {
            cells: Cow::Borrowed(cells),
            annotations: grid.row_annotations(row).map(AsRef::as_ref),
            row_id: grid.row_id(row),
            wrapped: grid.row_wrapped[row],
            margin_gap: grid.synthetic_margin_gap(row),
            suffix_start: grid.synthetic_copy_suffix_start(row),
        })
    }
    /// Reject oversized rows before allocating the decoded cell buffer.
    pub fn retained(line: &'a ScrollbackLine, max_columns: usize) -> Result<Self, CopyError> {
        if line.columns() > max_columns {
            return Err(CopyError::ColumnBudget);
        }
        Ok(Self {
            cells: Cow::Owned(line.decompress()),
            annotations: line.row_annotations().map(AsRef::as_ref),
            row_id: line.raw_row_id(),
            wrapped: line.is_wrapped,
            margin_gap: line.synthetic_margin_gap(),
            suffix_start: line.synthetic_copy_suffix_start(),
        })
    }
    pub fn row_id(&self) -> RawRowId {
        self.row_id
    }
    pub fn columns(&self) -> usize {
        self.cells.len()
    }
    pub fn wrapped(&self) -> bool {
        self.wrapped
    }
    /// Physical text spans in paint order, including padding and synthetic gaps.
    pub fn graphemes(&self) -> impl Iterator<Item = crate::frame::CellGrapheme<'_>> {
        let clusters = self
            .annotations
            .map_or_else(Default::default, RowAnnotations::texts);
        crate::frame::row_graphemes(&self.cells, clusters)
    }

    /// Half-open physical columns, clipped to the row's original geometry.
    /// Selecting a head emits its complete cluster; selecting only its tail
    /// emits nothing, matching existing native wide-cell copy semantics.
    /// Certified synthetic gaps/suffixes are omitted; literal spaces remain.
    /// Errors return no partial output and do not mutate retained storage.
    pub fn copy_columns(
        &self,
        columns: Range<usize>,
        max_bytes: usize,
    ) -> Result<String, CopyError> {
        let mut output = String::new();
        self.append_columns(columns, &mut output, max_bytes)?;
        Ok(output)
    }

    pub(crate) fn append_columns(
        &self,
        columns: Range<usize>,
        output: &mut String,
        max_bytes: usize,
    ) -> Result<(), CopyError> {
        if columns.start > columns.end {
            return Err(CopyError::InvalidRange);
        }
        for col in columns.start.min(self.cells.len())..columns.end.min(self.cells.len()) {
            let cell = &self.cells[col];
            if cell.flags.wide_continuation()
                || self.margin_gap == Some(col)
                || self.suffix_start.is_some_and(|start| col >= start)
            {
                continue;
            }
            let mut scalar = [0; 4];
            let text = self
                .annotations
                .and_then(|row| row.text(col))
                .unwrap_or_else(|| cell.character.encode_utf8(&mut scalar));
            if text.len() > max_bytes.saturating_sub(output.len()) {
                return Err(CopyError::ByteBudget);
            }
            output.push_str(text);
        }
        Ok(())
    }
}
