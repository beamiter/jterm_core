use crate::{
    terminal::{ImageAnnotation, InlineImage, InlineImageRow},
    TerminalCell,
};
use smallvec::SmallVec;
use std::{fmt, ops::Range, sync::Arc};

// With 256 four-byte base scalars this stays within the 4 KiB row text budget.
const MAX_ROW_CLUSTER_BYTES: usize = 3 * 1024;
// Keep the first annotation in the same allocation as its row metadata.
const INLINE_ANNOTATIONS: usize = 1;
// Leave one byte for the length in the space used by an Arc<str>.
// On 64-bit targets a joined pair with a skin-tone modifier fits here.
const INLINE_CLUSTER_BYTES: usize = size_of::<Arc<str>>() - 1;

// Keep the 16-byte payload word-aligned inside ClusterText so marked
// letter runs can move it without splitting the copy around the tag.
#[cfg_attr(target_pointer_width = "64", repr(align(8)))]
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct InlineClusterText {
    bytes: [u8; INLINE_CLUSTER_BYTES],
    len: u8,
}

#[derive(Clone)]
pub(crate) enum ClusterText {
    Shared(Arc<str>),
    Inline(InlineClusterText),
}

impl ClusterText {
    pub(crate) fn short(text: &str) -> Option<Self> {
        let mut bytes = [0; INLINE_CLUSTER_BYTES];
        bytes
            .get_mut(..text.len())?
            .copy_from_slice(text.as_bytes());
        Some(Self::Inline(InlineClusterText {
            bytes,
            len: text.len() as u8,
        }))
    }

    pub(crate) fn as_shared(&self) -> Option<&Arc<str>> {
        match self {
            Self::Shared(text) => Some(text),
            Self::Inline(_) => None,
        }
    }
}

impl From<Arc<str>> for ClusterText {
    fn from(value: Arc<str>) -> Self {
        Self::Shared(value)
    }
}

impl fmt::Debug for ClusterText {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_ref(), formatter)
    }
}

impl PartialEq for ClusterText {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Shared(left), Self::Shared(right)) => left == right,
            _ => self.as_ref() == other.as_ref(),
        }
    }
}

impl Eq for ClusterText {}

impl AsRef<str> for ClusterText {
    fn as_ref(&self) -> &str {
        match self {
            Self::Shared(text) => text,
            // SAFETY: The inline constructor copies a complete, valid UTF-8 string.
            Self::Inline(text) => unsafe {
                std::str::from_utf8_unchecked(&text.bytes[..usize::from(text.len)])
            },
        }
    }
}

impl std::ops::Deref for ClusterText {
    type Target = str;

    fn deref(&self) -> &str {
        self.as_ref()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Text(ClusterText),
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
    fn has_same_text(&self, column: usize, text: &ClusterText) -> bool {
        usize::from(self.column) == column
            && match (&self.value, text) {
                (Value::Text(ClusterText::Shared(a)), ClusterText::Shared(b)) => Arc::ptr_eq(a, b),
                (Value::Text(ClusterText::Inline(a)), ClusterText::Inline(b)) => a == b,
                _ => false,
            }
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
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct RowAnnotations {
    cells: SmallVec<[Annotation; INLINE_ANNOTATIONS]>,
    text_bytes: usize,
}

/// A run with one old text head for every new wide glyph and separator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EmojiReplacement {
    start: u16,
    pub(crate) shift: u8,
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

impl Clone for RowAnnotations {
    fn clone(&self) -> Self {
        // Copy-on-write charges the cloned entries at their exact capacity.
        self.clone_with_capacity(self.cells.len())
    }
}

impl RowAnnotations {
    fn clone_with_capacity(&self, capacity: usize) -> Self {
        let mut cells = SmallVec::with_capacity(capacity);
        cells.extend(self.cells.iter().cloned());
        Self {
            cells,
            text_bytes: self.text_bytes,
        }
    }

    // Keep the archived byte charge and avoid sharing the live row Arc.
    pub(crate) fn clone_for_replay(&self) -> Arc<Self> {
        Arc::new(self.clone_with_capacity(self.cells.capacity()))
    }

    // A later copy-on-write edit clones an annotation list at its exact
    // length. Preserve spare capacity (and its archive charge) independently
    // for those rows. Inline and exactly full lists can be shared directly.
    pub(crate) fn for_repeated_row(self: &Arc<Self>) -> Arc<Self> {
        if self.cells.spilled() && self.cells.len() != self.cells.capacity() {
            self.clone_for_replay()
        } else {
            Arc::clone(self)
        }
    }

    pub(crate) fn with_text(column: usize, text: impl Into<ClusterText>) -> Arc<Self> {
        let text = text.into();
        let text_bytes = text.len();
        let cells = SmallVec::from_buf([Annotation {
            column: column as u16,
            value: Value::Text(text),
        }]);
        Arc::new(Self { cells, text_bytes })
    }

    pub(crate) fn matches_inline_text(&self, column: usize, text: &ClusterText) -> bool {
        let [cell] = self.cells.as_slice() else {
            return false;
        };
        usize::from(cell.column) == column
            && matches!(&cell.value, Value::Text(current @ ClusterText::Inline(_)) if current == text)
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

    pub(crate) fn write_text(
        &mut self,
        write: TextWrite,
        column: usize,
        text: impl Into<ClusterText>,
    ) {
        let cell = Annotation {
            column: column as u16,
            value: Value::Text(text.into()),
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

    pub(crate) fn reserve_preflighted_texts(&mut self, count: usize) {
        self.cells.reserve(count);
    }

    pub(crate) fn append_preflighted_text(&mut self, column: usize, text: ClusterText) {
        debug_assert!(self.end() <= column && self.fits_without_displacement(text.len()));
        self.text_bytes += text.len();
        self.cells.push(Annotation {
            column: column as u16,
            value: Value::Text(text),
        });
    }

    // A previous, untouched annotation anchors the allocation. Each
    // single-column paint replaces at most one entry, so the final count
    // also bounds the capacity that individual inserts would require.
    pub(crate) fn can_insert_marked_run(&self, col: usize, bytes: usize) -> bool {
        self.fits_without_displacement(bytes)
            && self
                .cells
                .first()
                .is_some_and(|entry| usize::from(entry.column) < col)
    }

    pub(crate) fn insert_marked_run(
        &mut self,
        cols: Range<usize>,
        clusters: impl ExactSizeIterator<Item = (usize, ClusterText)>,
    ) -> ClusterText {
        let count = clusters.len();
        let index = if cols.start >= self.end() {
            self.cells.len()
        } else {
            self.position(cols.start)
        };
        debug_assert_eq!(self.position(cols.end), index);
        let mut additional = 0;
        self.cells.insert_many(
            index,
            clusters.map(|(offset, text)| {
                additional += text.len();
                Annotation {
                    column: (cols.start + offset) as u16,
                    value: Value::Text(text),
                }
            }),
        );
        self.text_bytes += additional;
        debug_assert!(self.text_bytes <= MAX_ROW_CLUSTER_BYTES);
        let Value::Text(last) = &self.cells[index + count - 1].value else {
            unreachable!("inserted text")
        };
        last.clone()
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
        self.cluster_text(column).map(AsRef::as_ref)
    }

    #[cfg(test)]
    pub(crate) fn shared_text(&self, column: usize) -> Option<&Arc<str>> {
        self.cluster_text(column)?.as_shared()
    }

    pub(crate) fn cluster_text(&self, column: usize) -> Option<&ClusterText> {
        match self.get(column)? {
            Value::Text(text) => Some(text),
            Value::Image(_) => None,
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[inline]
    pub(crate) fn prefetch_clusters(&self) {
        use std::arch::x86_64::{_mm_prefetch, _MM_HINT_T0};
        if self.cells.spilled() && !self.cells.is_empty() {
            // SAFETY: x86-64 provides SSE, both pointers identify live entries.
            unsafe {
                _mm_prefetch(self.cells.as_ptr().cast(), _MM_HINT_T0);
                if let Some(end) = self.cells.last() {
                    _mm_prefetch(std::ptr::from_ref(end).cast(), _MM_HINT_T0);
                }
            }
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

    // Keep the same byte charge as projecting into a fresh SmallVec.
    // append_columns_from reserves the exact entry count rounded up to a
    // power of two. Edits or earlier copy-on-write can leave other capacities.
    pub(crate) fn can_share_in_prefix(&self, end: usize) -> bool {
        !self.is_empty()
            && self.end() <= end
            && self.cells.capacity() == self.cells.len().next_power_of_two()
    }

    /// Rebuild in column order to retain exactly the capacity of an independent
    /// text archive. Sharing the live row would also retain images and spare
    /// slots left by edits. Only the immutable cluster bytes can be shared.
    pub(crate) fn text_only_archive(&self) -> Self {
        let mut archive = Self::default();
        for entry in &self.cells {
            if let Value::Text(text) = &entry.value {
                archive.append_preflighted_text(usize::from(entry.column), text.clone());
            }
        }
        archive
    }

    pub(crate) fn has_text(&self) -> bool {
        self.text_bytes != 0
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        let arc_header = 2 * size_of::<usize>();
        size_of::<Self>()
            + usize::from(self.cells.spilled()) * self.cells.capacity() * size_of::<Annotation>()
            + self.text_bytes
            // Use one charge for inline and shared text so feed partitioning
            // cannot affect eviction. Shared image leases pay the same overhead.
            + (self.cells.len() + 1) * arc_header
    }

    pub(crate) fn available_text_bytes(&self) -> usize {
        MAX_ROW_CLUSTER_BYTES.saturating_sub(self.text_bytes)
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

    pub(crate) fn set(&mut self, column: usize, text: impl Into<ClusterText>) {
        self.set_value(column, Value::Text(text.into()));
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

    /// A run replaces one existing text owner per three-cell group.
    /// A shift by two inserts a new cluster before the literal separator
    /// erases the previous one. Preserve that temporary capacity increase.
    pub(crate) fn emoji_run(&self, col: usize, count: usize) -> Option<EmojiReplacement> {
        let start = self.position(col);
        let end = start + count;
        let run = self.cells.get(start..end)?;
        let shift = usize::from(run.first()?.column) - col;
        if shift > 2 {
            return None;
        }
        let len = self.cells.len();
        if len != self.cells.capacity()
            && !(shift == 2 && self.cells.capacity() == (len + 1).next_power_of_two())
        {
            return None;
        }
        let first = col + shift;
        if !run.iter().enumerate().all(|(i, cell)| {
            usize::from(cell.column) == first + 3 * i && matches!(cell.value, Value::Text(_))
        }) || self.cells.get(end).is_some_and(|cell| {
            usize::from(cell.column) < col + count * 3 + usize::from(shift == 2)
        }) {
            return None;
        }
        Some(EmojiReplacement {
            start: u16::try_from(start).ok()?,
            shift: shift as u8,
        })
    }

    pub(crate) fn replace_emoji_run<'a>(
        slot: &mut Arc<Self>,
        plan: EmojiReplacement,
        col: usize,
        texts: impl ExactSizeIterator<Item = &'a ClusterText> + Clone,
    ) {
        debug_assert_eq!(slot.emoji_run(col, texts.len()), Some(plan));
        let start = usize::from(plan.start);
        let shift = plan.shift;
        if shift == 0
            && texts
                .clone()
                .enumerate()
                .all(|(i, text)| slot.cells[start + i].has_same_text(col + i * 3, text))
        {
            return;
        }
        let row = Arc::make_mut(slot);
        if shift == 2 {
            row.cells.reserve(1);
        }
        let mut bytes = row.text_bytes;
        for (i, text) in texts.enumerate() {
            let entry = &mut row.cells[start + i];
            entry.column = (col + i * 3) as u16;
            if !entry.has_same_text(col + i * 3, text) {
                bytes = bytes - entry.value.text_bytes() + text.len();
                entry.value = Value::Text(text.clone());
            }
        }
        debug_assert!(bytes <= MAX_ROW_CLUSTER_BYTES);
        row.text_bytes = bytes;
    }

    /// Match a row clone's capacity before a unique partial overwrite.
    /// True means the temporary sharing reference can be omitted.
    pub(crate) fn prepare_partial_copy(slot: &mut Option<Arc<Self>>, span: Range<usize>) -> bool {
        let Some(shared) = slot else {
            return true;
        };
        // Complete replacement has its own capacity and pointer fast paths.
        if span.end >= shared.end()
            && shared
                .cells
                .first()
                .is_some_and(|cell| usize::from(cell.column) >= span.start)
        {
            return false;
        }
        let Some(row) = Arc::get_mut(shared) else {
            return false;
        };
        row.cells.shrink_to_fit();
        row.cells.len() == row.cells.capacity()
    }

    /// Make a shared row writable only when the requested cells own annotations.
    pub(crate) fn erase_shared(slot: &mut Option<Arc<Self>>, cols: Range<usize>) -> bool {
        let Some(row) = slot else { return false };
        let last = row.end();
        if cols.start >= last || cols.is_empty() {
            return false;
        }
        let cells = row.cells.as_slice();
        // Compute both ends of a sparse erase in one pass. Sorted columns
        // guarantee that all hits form a single interval.
        let hit = |cell: &Annotation| {
            u8::from(usize::from(cell.column).wrapping_sub(cols.start) < cols.len())
        };
        let mask = match cells {
            [a] => hit(a),
            [a, b] => hit(a) | hit(b) << 1,
            [a, b, c] => hit(a) | hit(b) << 1 | hit(c) << 2,
            [a, b, c, d] => hit(a) | hit(b) << 1 | hit(c) << 2 | hit(d) << 3,
            _ => {
                if cols.end >= last && usize::from(cells[0].column) >= cols.start {
                    *slot = None;
                    return true;
                }
                let start = row.position(cols.start);
                if usize::from(cells[start].column) >= cols.end {
                    return false;
                }
                let end = row.position(cols.end);
                Arc::make_mut(row).erase_entries(start..end);
                return true;
            }
        };
        if mask == 0 {
            return false;
        }
        let start = mask.trailing_zeros() as usize;
        let end = (u8::BITS - mask.leading_zeros()) as usize;
        if start == 0 && end == cells.len() {
            *slot = None;
            return true;
        }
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
        text: &ClusterText,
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
                && row.cells.capacity() == INLINE_ANNOTATIONS
                && row.cells[0].has_same_text(col, text)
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
            && row.cells[start].has_same_text(col, text)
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
        self.cells.insert_many(target, copied);
        debug_assert!(self.text_bytes <= MAX_ROW_CLUSTER_BYTES);
    }

    fn in_columns(&self, columns: Range<usize>) -> &[Annotation] {
        // Reflow often requests a prefix followed by a suffix of the row.
        // Their outer boundaries are known without a binary search.
        let first = if columns.start == 0 {
            0
        } else {
            self.position(columns.start)
        };
        let last = if columns.end >= self.end() {
            self.cells.len()
        } else {
            self.position(columns.end)
        };
        &self.cells[first..last]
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
                value: Value::Text(text.clone()),
            })
        });
        self.cells.insert_many(target, copied);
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
                        Value::Image(image) => {
                            (cell.character == ' ' || image.resource().0.preserves_cells())
                                && !cell.flags.wide()
                        }
                    }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn aligned_inline_clusters_fit_the_row_storage_budget() {
        assert_eq!(align_of::<InlineClusterText>(), 8);
        assert_eq!(size_of::<InlineClusterText>(), 16);
        assert!(size_of::<ClusterText>() <= 24);
        assert!(size_of::<Annotation>() <= 32);
        assert!(size_of::<RowAnnotations>() <= 48);
    }

    #[test]
    fn clipped_annotations_follow_half_open_columns_across_both_edges() {
        let mut source = RowAnnotations::default();
        for next in [None, Some(0), Some(7), Some(11), Some(13)] {
            if let Some(column) = next {
                source.set(column, Arc::from("e\u{301}"));
            }
            for start in 0..16 {
                for end in start..=16 {
                    let columns = start..end;
                    let visible: Vec<_> = source.texts_in(columns.clone()).collect();
                    let expected: Vec<_> = source
                        .texts()
                        .filter(|(column, _)| columns.contains(column))
                        .map(|(column, text)| (column - start, text))
                        .collect();
                    assert_eq!(visible, expected, "{columns:?}");
                }
            }
        }
    }

    #[test]
    fn repeated_rows_share_only_when_editing_preserves_the_archive_charge() {
        for count in 1..=12 {
            let mut seed = RowAnnotations::default();
            for column in 0..count {
                seed.set(2 * column, Arc::from("e\u{301}"));
            }
            for capacity in [count, count + 3] {
                let original = Arc::new(seed.clone_with_capacity(capacity));
                let mut actual = original.for_repeated_row();
                let mut independent = original.clone_for_replay();
                assert_eq!(Arc::ptr_eq(&original, &actual), capacity == count);
                let before = original.retained_bytes();
                assert_eq!(actual.retained_bytes(), before);
                for row in [&mut actual, &mut independent] {
                    let row = Arc::make_mut(row);
                    row.erase(0..1);
                    row.set(1, Arc::from("👩\u{200d}🔬"));
                    row.set(2 * count, Arc::from("a\u{301}"));
                }
                assert_eq!(actual, independent);
                assert_eq!(actual.retained_bytes(), independent.retained_bytes());
                assert_eq!(original.retained_bytes(), before);
                assert_eq!(*original, seed);
            }
        }
    }

    #[test]
    fn sparse_erases_match_sorted_ranges_and_leave_unaffected_frames_shared() {
        let positions = [0, 1, 3, 7, 8, 13, 63, 127];
        let edges = [
            0,
            1,
            2,
            3,
            6,
            7,
            8,
            9,
            12,
            13,
            14,
            63,
            64,
            127,
            128,
            usize::MAX,
        ];
        for bits in 0..=u8::MAX {
            let mut line = RowAnnotations::default();
            for (i, &column) in positions.iter().enumerate() {
                if bits & (1 << i) != 0 {
                    let text = if i % 2 == 0 {
                        "e\u{301}"
                    } else {
                        "👩‍💻"
                    };
                    line.set(column, Arc::from(text));
                }
            }
            let held = Arc::new(line);
            for (i, &start) in edges.iter().enumerate() {
                for &end in &edges[i..] {
                    let mut actual = Some(held.clone());
                    let mut expected = held.clone();
                    let changed = held.has_columns(start..end);
                    assert_eq!(
                        RowAnnotations::erase_shared(&mut actual, start..end),
                        changed
                    );
                    if changed {
                        Arc::make_mut(&mut expected).erase(start..end);
                        assert_eq!(actual.is_none(), expected.is_empty());
                        if let Some(retained) = actual {
                            assert_eq!(retained, expected);
                            assert_eq!(retained.retained_bytes(), expected.retained_bytes());
                        }
                    } else {
                        assert!(Arc::ptr_eq(actual.as_ref().unwrap(), &held));
                    }
                }
            }
        }
    }

    #[test]
    fn identical_text_keeps_shared_storage_at_the_expected_capacity() {
        let text = ClusterText::Shared(Arc::from("👩🏽‍🔬"));
        let fresh = RowAnnotations::with_text(3, text.clone());
        let mut ordinary = RowAnnotations::default();
        ordinary.write_text(TextWrite::first(text.len()), 3, text.clone());
        assert_eq!(*fresh, ordinary);
        assert_eq!(fresh.retained_bytes(), ordinary.retained_bytes());
        assert!(!fresh.cells.spilled());

        let mut row = Some(fresh.clone());
        assert!(RowAnnotations::overwrite_or_plan_text(&mut row, 2..4, 3, &text).is_none());
        assert!(Arc::ptr_eq(row.as_ref().unwrap(), &fresh));

        let mut multi = RowAnnotations::with_text(3, text.clone());
        for col in [0, 5, 7] {
            Arc::get_mut(&mut multi)
                .unwrap()
                .set(col, Arc::from("e\u{301}"));
        }
        assert!(multi.cells.spilled());
        let mut row = Some(multi.clone());
        assert!(RowAnnotations::overwrite_or_plan_text(&mut row, 2..4, 3, &text).is_none());
        assert!(Arc::ptr_eq(row.as_ref().unwrap(), &multi));

        let mut spare = RowAnnotations::with_text(3, text.clone());
        Arc::get_mut(&mut spare)
            .unwrap()
            .cells
            .reserve_exact(INLINE_ANNOTATIONS * 2);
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
        let attach = |slot: &mut Option<Arc<RowAnnotations>>, col, text: &ClusterText| {
            let line = slot.get_or_insert_with(Arc::default);
            let write = line.prepare_text_write(col, text.len()).unwrap();
            Arc::make_mut(line).write_text(write, col, text.clone());
        };
        let text = ClusterText::Shared(Arc::from("👨🏽‍🔬"));
        for columns in [&[][..], &[3][..], &[0, 2, 3, 5, 7][..]] {
            for mutability in 0..3 {
                for start in 0..8 {
                    for end in start + 1..=8 {
                        for col in start..end {
                            let make_line = || {
                                let mut line = RowAnnotations {
                                    cells: SmallVec::with_capacity(13),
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

#[cfg(test)]
#[path = "row_annotations/partial_capacity_tests.rs"]
mod partial_capacity_tests;
