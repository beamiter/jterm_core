use crate::{
    terminal::{ImageAnnotation, InlineImage, InlineImageRow},
    TerminalCell,
};
use std::{ops::Range, sync::Arc};

// With 256 four-byte base scalars this stays within the 4 KiB row text budget.
const MAX_ROW_CLUSTER_BYTES: usize = 3 * 1024;
// Match the charged capacity of the first insertion into an empty row.
const INITIAL_TEXT_ANNOTATION_CAPACITY: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Text(Arc<str>),
    Image(ImageAnnotation),
}

impl Value {
    fn text_bytes(&self) -> usize {
        match self {
            Self::Text(text) => text.len(),
            Self::Image(_) => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Annotation {
    column: u16,
    value: Value,
}

impl Annotation {
    fn has_shared_text(&self, column: usize, text: &Arc<str>) -> bool {
        usize::from(self.column) == column
            && matches!(&self.value, Value::Text(existing) if Arc::ptr_eq(existing, text))
    }
}

/// Multi-scalar graphemes in ascending physical column order within a row.
#[derive(Default)]
pub struct RowClusters<'a> {
    cells: std::slice::Iter<'a, Annotation>,
    column_offset: usize,
}

impl<'a> Iterator for RowClusters<'a> {
    type Item = (usize, &'a str);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.cells.find_map(|cell| match &cell.value {
            Value::Text(text) => {
                Some((usize::from(cell.column) - self.column_offset, text.as_ref()))
            }
            Value::Image(_) => None,
        })
    }
}

/// Metadata that moves with a physical cell through edits and history reflow.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowAnnotations {
    cells: Vec<Annotation>,
    text_bytes: usize,
}

/// An admitted text mutation tied to its row's unchanged sorted entries.
pub(crate) struct TextWrite {
    index: usize,
    text_bytes: usize,
}

impl TextWrite {
    pub(crate) fn first(bytes: usize) -> Self {
        Self {
            index: 0,
            text_bytes: bytes,
        }
    }
}

impl RowAnnotations {
    pub(crate) fn with_text(column: usize, text: Arc<str>) -> Arc<Self> {
        let text_bytes = text.len();
        let mut cells = Vec::with_capacity(INITIAL_TEXT_ANNOTATION_CAPACITY);
        cells.push(Annotation {
            column: column as u16,
            value: Value::Text(text),
        });
        Arc::new(Self { cells, text_bytes })
    }

    pub(crate) fn prepare_text_write(&self, column: usize, bytes: usize) -> Option<TextWrite> {
        let (index, replaced) = match self.cells.last() {
            Some(last) if usize::from(last.column) == column => {
                (self.cells.len() - 1, last.value.text_bytes())
            }
            Some(last) if usize::from(last.column) > column => {
                let index = self.position(column);
                let previous = &self.cells[index];
                let replaced = if usize::from(previous.column) == column {
                    previous.value.text_bytes()
                } else {
                    0
                };
                (index, replaced)
            }
            _ => (self.cells.len(), 0),
        };
        let text_bytes = self.text_bytes - replaced + bytes;
        (text_bytes <= MAX_ROW_CLUSTER_BYTES).then_some(TextWrite { index, text_bytes })
    }

    pub(crate) fn write_text(&mut self, write: TextWrite, column: usize, text: Arc<str>) {
        let cell = Annotation {
            column: column as u16,
            value: Value::Text(text),
        };
        self.text_bytes = write.text_bytes;
        if self
            .cells
            .get(write.index)
            .is_some_and(|previous| previous.column == cell.column)
        {
            self.cells[write.index] = cell;
        } else {
            self.cells.insert(write.index, cell);
        }
    }

    pub(crate) fn append_preflighted_text(&mut self, column: usize, text: Arc<str>) {
        debug_assert!(self.end() <= column && self.fits_without_displacement(text.len()));
        self.text_bytes += text.len();
        self.cells.push(Annotation {
            column: column as u16,
            value: Value::Text(text),
        });
    }

    fn position(&self, column: usize) -> usize {
        self.cells
            .partition_point(|cell| usize::from(cell.column) < column)
    }

    fn get(&self, column: usize) -> Option<&Value> {
        let cell = self.cells.get(self.position(column))?;
        (usize::from(cell.column) == column).then_some(&cell.value)
    }

    pub(crate) fn text(&self, column: usize) -> Option<&str> {
        self.shared_text(column).map(Arc::as_ref)
    }

    pub(crate) fn shared_text(&self, column: usize) -> Option<&Arc<str>> {
        match self.get(column)? {
            Value::Text(text) => Some(text),
            Value::Image(_) => None,
        }
    }

    pub(crate) fn texts(&self) -> RowClusters<'_> {
        RowClusters {
            cells: self.cells.iter(),
            column_offset: 0,
        }
    }

    pub(crate) fn texts_in(&self, columns: Range<usize>) -> RowClusters<'_> {
        if columns.start == 0 && columns.end >= self.end() {
            return self.texts();
        }
        let column_offset = columns.start;
        RowClusters {
            cells: self.in_columns(columns).iter(),
            column_offset,
        }
    }

    pub(crate) fn image_at(&self, column: usize) -> Option<&ImageAnnotation> {
        match self.get(column)? {
            Value::Image(row) => Some(row),
            Value::Text(_) => None,
        }
    }

    pub(crate) fn image_rows(&self) -> impl Iterator<Item = (usize, InlineImageRow)> + '_ {
        self.cells.iter().filter_map(|cell| match &cell.value {
            Value::Image(image) => Some((usize::from(cell.column), image.row())),
            Value::Text(_) => None,
        })
    }

    pub(crate) fn images(&self) -> impl Iterator<Item = (usize, &InlineImage, u16)> + '_ {
        self.cells.iter().filter_map(|cell| match &cell.value {
            Value::Image(annotation) => {
                let (image, slice) = annotation.resource();
                Some((usize::from(cell.column), image, slice))
            }
            Value::Text(_) => None,
        })
    }

    pub(crate) fn end(&self) -> usize {
        self.cells
            .last()
            .map_or(0, |cell| usize::from(cell.column) + 1)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    pub(crate) fn has_text(&self) -> bool {
        self.text_bytes != 0
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        let arc_header = 2 * size_of::<usize>();
        size_of::<Self>()
            + self.cells.capacity() * size_of::<Annotation>()
            + self.text_bytes
            // Charge each reference conservatively, including shared image leases.
            + (self.cells.len() + 1) * arc_header
    }

    fn fits_without_displacement(&self, bytes: usize) -> bool {
        self.text_bytes.saturating_add(bytes) <= MAX_ROW_CLUSTER_BYTES
    }

    pub(crate) fn can_store(&self, column: usize, bytes: usize) -> bool {
        if self.fits_without_displacement(bytes) {
            return true;
        }
        let previous = self.text(column).map_or(0, str::len);
        self.text_bytes - previous + bytes <= MAX_ROW_CLUSTER_BYTES
    }

    pub(crate) fn can_store_after_displacing(&self, columns: Range<usize>, bytes: usize) -> bool {
        self.fits_without_displacement(bytes)
            || self.text_bytes - self.text_bytes_in(columns) + bytes <= MAX_ROW_CLUSTER_BYTES
    }

    pub(crate) fn can_store_after_displacing_ranges(
        &self,
        first: Range<usize>,
        second: Range<usize>,
        bytes: usize,
    ) -> bool {
        debug_assert!(first.end <= second.start);
        self.fits_without_displacement(bytes)
            || self.text_bytes - self.text_bytes_in(first) - self.text_bytes_in(second) + bytes
                <= MAX_ROW_CLUSTER_BYTES
    }

    pub(crate) fn set(&mut self, column: usize, text: Arc<str>) {
        self.set_value(column, Value::Text(text));
    }

    pub(crate) fn set_image(&mut self, column: usize, row: ImageAnnotation) {
        self.set_value(column, Value::Image(row));
    }

    pub(crate) fn remove_image(&mut self, id: crate::terminal::InlineImageId) {
        self.cells
            .retain(|cell| !matches!(&cell.value, Value::Image(image) if image.row().image == id));
    }

    fn set_value(&mut self, column: usize, value: Value) {
        let index = self.position(column);
        let cell = Annotation {
            column: column as u16,
            value,
        };
        self.text_bytes += cell.value.text_bytes();
        if self
            .cells
            .get(index)
            .is_some_and(|previous| previous.column == cell.column)
        {
            self.text_bytes -= self.cells[index].value.text_bytes();
            self.cells[index] = cell;
        } else {
            self.cells.insert(index, cell);
        }
    }

    pub(crate) fn erase(&mut self, cols: Range<usize>) {
        let range = self.position(cols.start)..self.position(cols.end);
        self.erase_entries(range);
    }

    /// Make a shared row writable only when the requested cells own annotations.
    pub(crate) fn erase_shared(slot: &mut Option<Arc<Self>>, cols: Range<usize>) -> bool {
        let Some(row) = slot else { return false };
        let last = row.end();
        if cols.start >= last {
            return false;
        }
        if cols.end >= last && usize::from(row.cells[0].column) >= cols.start {
            // Released entries can stay with any frame or print checkpoint
            // that still owns this row. The live grid no longer needs a copy.
            *slot = None;
            return true;
        }
        let start = row.position(cols.start);
        if usize::from(row.cells[start].column) >= cols.end {
            return false;
        }
        let end = row.position(cols.end);
        Arc::make_mut(row).erase_entries(start..end);
        true
    }

    /// Replace a displaced span in one pass, preserving the charged capacity
    /// of erasing the old annotations and then attaching the new text.
    /// With no displacement, defer the insert until provisional references
    /// are released so the existing allocation remains available.
    pub(crate) fn overwrite_or_plan_text(
        slot: &mut Option<Arc<Self>>,
        span: Range<usize>,
        col: usize,
        text: &Arc<str>,
    ) -> Option<TextWrite> {
        let bytes = text.len();
        let Some(row) = slot else {
            return Some(TextWrite::first(bytes));
        };
        let last = row.end();
        if span.start >= last {
            return Some(TextWrite {
                index: row.cells.len(),
                text_bytes: row.text_bytes + bytes,
            });
        }
        if span.end >= last && usize::from(row.cells[0].column) >= span.start {
            if row.cells.len() == 1
                && row.cells.capacity() == INITIAL_TEXT_ANNOTATION_CAPACITY
                && row.cells[0].has_shared_text(col, text)
            {
                return None;
            }
            *slot = Some(Self::with_text(col, text.clone()));
            return None;
        }
        let start = row.position(span.start);
        if usize::from(row.cells[start].column) >= span.end {
            return Some(TextWrite {
                index: start,
                text_bytes: row.text_bytes + bytes,
            });
        }
        // A graphic touches at most four columns after wide-partner repair.
        // Visit its adjacent entries once to find the end and sum text bytes.
        let mut end = start;
        let mut removed = 0;
        for cell in &row.cells[start..] {
            if usize::from(cell.column) >= span.end {
                break;
            }
            end += 1;
            removed += cell.value.text_bytes();
        }
        if end == start + 1
            && row.cells.capacity() == row.cells.len()
            && row.cells[start].has_shared_text(col, text)
        {
            // Copy-on-write would preserve this capacity and the same entries.
            return None;
        }
        // The ordinary erase already clones this row if a frame or a
        // reversible write still owns it. The insert fits its resulting Vec.
        let row = Arc::make_mut(row);
        row.text_bytes = row.text_bytes - removed + text.len();
        debug_assert!(row.text_bytes <= MAX_ROW_CLUSTER_BYTES);
        row.cells[start] = Annotation {
            column: col as u16,
            value: Value::Text(text.clone()),
        };
        if start + 1 != end {
            drop(row.cells.drain(start + 1..end));
        }
        None
    }

    fn erase_entries(&mut self, range: Range<usize>) {
        self.text_bytes -= self
            .cells
            .drain(range)
            .map(|cell| cell.value.text_bytes())
            .sum::<usize>();
    }

    pub(crate) fn text_bytes_in(&self, columns: Range<usize>) -> usize {
        if columns.is_empty() || columns.start >= self.end() {
            return 0;
        }
        self.in_columns(columns)
            .iter()
            .map(|cell| cell.value.text_bytes())
            .sum()
    }

    pub(crate) fn has_columns(&self, columns: Range<usize>) -> bool {
        !self.in_columns(columns).is_empty()
    }

    /// Transfer cell-owned metadata into a cleared, preflighted span.
    pub(crate) fn copy_columns_from(
        &mut self,
        source: &Self,
        source_columns: Range<usize>,
        target_start: usize,
    ) {
        let target = self.position(target_start);
        let source_start = source_columns.start;
        let text_bytes = &mut self.text_bytes;
        let copied = source.in_columns(source_columns).iter().map(|cell| {
            *text_bytes += cell.value.text_bytes();
            Annotation {
                column: (target_start + usize::from(cell.column) - source_start) as u16,
                value: cell.value.clone(),
            }
        });
        drop(self.cells.splice(target..target, copied));
        debug_assert!(self.text_bytes <= MAX_ROW_CLUSTER_BYTES);
    }

    fn in_columns(&self, columns: Range<usize>) -> &[Annotation] {
        &self.cells[self.position(columns.start)..self.position(columns.end)]
    }

    /// Append metadata for a consecutive run of physical cells in a projected row.
    pub(crate) fn append_columns_from(
        &mut self,
        source: &Self,
        columns: Range<usize>,
        target_start: usize,
    ) {
        debug_assert!(self.end() <= target_start);
        let start = columns.start;
        let text_bytes = &mut self.text_bytes;
        self.cells
            .extend(source.in_columns(columns).iter().map(|cell| {
                let offset = usize::from(cell.column) - start;
                *text_bytes += cell.value.text_bytes();
                Annotation {
                    column: (target_start + offset) as u16,
                    value: cell.value.clone(),
                }
            }));
    }

    /// Copy text into an already-cleared, preflighted target span. Raster
    /// placements remain owned by their original screen coordinates.
    pub(crate) fn copy_text_from(
        &mut self,
        source: &Self,
        source_columns: Range<usize>,
        target_start: usize,
    ) {
        let target = self.position(target_start);
        let text_bytes = &mut self.text_bytes;
        let source_start = source_columns.start;
        let copied = source.in_columns(source_columns).iter().filter_map(|cell| {
            let Value::Text(text) = &cell.value else {
                return None;
            };
            let offset = usize::from(cell.column) - source_start;
            *text_bytes += text.len();
            Some(Annotation {
                column: (target_start + offset) as u16,
                value: Value::Text(Arc::clone(text)),
            })
        });
        drop(self.cells.splice(target..target, copied));
        debug_assert!(self.text_bytes <= MAX_ROW_CLUSTER_BYTES);
    }

    pub(crate) fn insert_columns(&mut self, column: usize, count: usize, cols: usize) {
        self.erase(cols - count..cols);
        let start = self.position(column);
        for cell in &mut self.cells[start..] {
            cell.column += count as u16;
        }
    }

    pub(crate) fn delete_columns(&mut self, column: usize, count: usize) {
        self.erase(column..column + count);
        let start = self.position(column);
        for cell in &mut self.cells[start..] {
            cell.column -= count as u16;
        }
    }

    pub(crate) fn valid_for(&self, cells: &[TerminalCell]) -> bool {
        self.cells.iter().all(|entry| {
            cells.get(usize::from(entry.column)).is_some_and(|cell| {
                !cell.flags.wide_continuation()
                    && match &entry.value {
                        Value::Text(text) => text.starts_with(cell.character),
                        Value::Image(_) => cell.character == ' ' && !cell.flags.wide(),
                    }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_text_keeps_shared_storage_at_the_expected_capacity() {
        let text: Arc<str> = Arc::from("👩🏽‍🔬");
        let fresh = RowAnnotations::with_text(3, text.clone());
        let mut ordinary = RowAnnotations::default();
        ordinary.write_text(TextWrite::first(text.len()), 3, text.clone());
        assert_eq!(*fresh, ordinary);
        assert_eq!(fresh.retained_bytes(), ordinary.retained_bytes());

        let mut row = Some(fresh.clone());
        assert!(RowAnnotations::overwrite_or_plan_text(&mut row, 2..4, 3, &text).is_none());
        assert!(Arc::ptr_eq(row.as_ref().unwrap(), &fresh));

        let mut multi = RowAnnotations::with_text(3, text.clone());
        for col in [0, 5, 7] {
            Arc::get_mut(&mut multi)
                .unwrap()
                .set(col, Arc::from("e\u{301}"));
        }
        let mut row = Some(multi.clone());
        assert!(RowAnnotations::overwrite_or_plan_text(&mut row, 2..4, 3, &text).is_none());
        assert!(Arc::ptr_eq(row.as_ref().unwrap(), &multi));

        let mut spare = RowAnnotations::with_text(3, text.clone());
        Arc::get_mut(&mut spare)
            .unwrap()
            .cells
            .reserve_exact(INITIAL_TEXT_ANNOTATION_CAPACITY * 2);
        let mut row = Some(spare.clone());
        assert!(RowAnnotations::overwrite_or_plan_text(&mut row, 2..4, 3, &text).is_none());
        assert!(!Arc::ptr_eq(row.as_ref().unwrap(), &spare));
        assert_eq!(
            row.as_ref().unwrap().retained_bytes(),
            fresh.retained_bytes()
        );
        assert_eq!(row, Some(fresh));
    }

    #[test]
    fn fused_erase_and_attach_preserves_annotation_charge() {
        let attach = |slot: &mut Option<Arc<RowAnnotations>>, col, text: &Arc<str>| {
            let line = slot.get_or_insert_with(Arc::default);
            let write = line.prepare_text_write(col, text.len()).unwrap();
            Arc::make_mut(line).write_text(write, col, text.clone());
        };
        let text = Arc::<str>::from("👨🏽‍🔬");
        for columns in [&[][..], &[3][..], &[0, 2, 3, 5, 7][..]] {
            for mutability in 0..3 {
                for start in 0..8 {
                    for end in start + 1..=8 {
                        for col in start..end {
                            let make_line = || {
                                let mut line = RowAnnotations {
                                    cells: Vec::with_capacity(13),
                                    text_bytes: 0,
                                };
                                for &column in columns {
                                    line.set(column, Arc::from("e\u{301}"));
                                }
                                (!line.is_empty()).then(|| Arc::new(line))
                            };
                            let mut sequential = make_line();
                            let mut fused = make_line();
                            let mut held_sequential = if mutability == 0 {
                                None
                            } else {
                                sequential.clone()
                            };
                            let mut held_fused = if mutability == 0 { None } else { fused.clone() };
                            RowAnnotations::erase_shared(&mut sequential, start..end);
                            let write = RowAnnotations::overwrite_or_plan_text(
                                &mut fused,
                                start..end,
                                col,
                                &text,
                            );
                            if mutability == 1 {
                                held_sequential = None;
                                held_fused = None;
                            }
                            attach(&mut sequential, col, &text);
                            if let Some(write) = write {
                                let line = fused.get_or_insert_with(Arc::default);
                                Arc::make_mut(line).write_text(write, col, text.clone());
                            }
                            assert_eq!(sequential, fused, "{start}..{end}, {col}");
                            assert_eq!(
                                sequential.as_ref().unwrap().retained_bytes(),
                                fused.as_ref().unwrap().retained_bytes(),
                                "{start}..{end}, {col}"
                            );
                            assert_eq!(held_sequential, held_fused);
                        }
                    }
                }
            }
        }
    }
}
