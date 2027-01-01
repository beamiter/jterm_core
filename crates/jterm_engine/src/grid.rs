use super::hyperlink::HyperlinkId;
use crate::{
    graphemes::MAX_CLUSTER_BYTES,
    row_annotations::{ClusterText, EmojiReplacement, RowAnnotations, TextWrite},
};
use smallvec::SmallVec;
use std::ops::{Index, IndexMut, Range, RangeInclusive};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

#[cfg(target_arch = "x86_64")]
#[path = "grid/ascii_avx2.rs"]
mod ascii_avx2;

#[cfg(test)]
#[path = "grid/archive_shape_tests.rs"]
mod archive_shape_tests;
#[cfg(test)]
#[path = "grid/ascii_archive_tests.rs"]
mod ascii_archive_tests;
#[cfg(test)]
#[path = "grid/compact_ascii_span_tests.rs"]
mod compact_ascii_span_tests;
#[path = "grid/compact_ascii_spans.rs"]
mod compact_ascii_spans;
#[cfg(test)]
#[path = "grid/compact_run_tests.rs"]
mod compact_run_tests;
#[path = "grid/compact_wide.rs"]
mod compact_wide;
mod deferred;
mod foreground_runs;
mod frame_capture;
pub(crate) use frame_capture::{FrameCellBounds, RowComparison};
mod plain_ascii;
mod rgb_line;
pub(crate) use compact_wide::WideArchiveCache;
use plain_ascii::AsciiRepaints;
pub(crate) use plain_ascii::PlainArchive;
use rgb_line::RgbLine;
pub(crate) use rgb_line::RgbPaint;

// Keep certificate IDs unique without wrapping, including at the Rust 1.86 MSRV.
fn next_archive_shape(counter: &AtomicU64) -> Option<u64> {
    let mut previous = counter.load(Ordering::Relaxed);
    loop {
        let next = previous.checked_add(1)?;
        match counter.compare_exchange_weak(previous, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Some(previous),
            Err(observed) => previous = observed,
        }
    }
}

/// Reusable snapshot of one source row for overlap-safe rectangular copies.
#[derive(Default)]
pub(crate) struct RectangularCopyScratch {
    cells: Vec<TerminalCell>,
    colors: Vec<Color>,
}

enum RectangularCopyMode {
    Text { hosted: bool },
    Cells(Option<Range<usize>>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionDirection {
    Up,
    Down,
}

/// How a physical row shift treats the legacy wrap flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionWrapPolicy {
    MoveWithRows,
    KeepPhysicalIndices,
}

/// Wide-cell compatibility when a character edit changes row coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WideCellEditPolicy {
    /// Repair pairs split by the affected range or the edge of the row.
    RepairSplitPairs,
    /// Clear a complete pair when either edit boundary touches it.
    ClearBoundaryPairs,
}

/// Edge repair and metadata rules for an in-row ASCII overwrite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsciiOverwritePolicy {
    /// Inspect adjacent cells and preserve untouched row metadata.
    SharedScreen,
    /// Inspect the overwritten edge cells and invalidate the mutable row view.
    FrostLegacy,
}

/// Source of the selective-erase protection bit on a wide continuation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WideContinuationProtection {
    FromLead,
    FromBlank,
}

/// Explicit underline color for a half-open range of physical columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnderlineColorRun {
    pub start: u16,
    pub end: u16,
    pub color: Color,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MarginOrigin {
    /// A newly allocated right cell with exact default attributes.
    VirginDefault,
    PendingWideGap,
    Unknown,
    WideGap,
}

/// Provenance at a physical soft-wrap boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WrapMargin {
    #[default]
    Unknown,
    WrittenSpace,
    SyntheticGap,
    /// A width change physically padded or clipped this source row. The
    /// resulting soft wrap is valid for display but cannot join file paths.
    Resized,
}

// Keep whole-cell loads from these immutable paint templates aligned.
#[repr(align(16))]
struct CellTemplate<const LEN: usize>([TerminalCell; LEN]);

static BLANK_CELLS: CellTemplate<128> = CellTemplate([TerminalCell::DEFAULT; 128]);

impl<const LEN: usize> CellTemplate<LEN> {
    #[inline]
    fn paint(&self, cells: &mut [TerminalCell]) {
        for chunk in cells.chunks_mut(LEN) {
            chunk.copy_from_slice(&self.0[..chunk.len()]);
        }
    }
}

// Certified blanks allocated by physical alternate width growth. Kept apart
// from cell flags: identical real spaces must retain their copy meaning.
#[derive(Clone, Debug)]
struct CopyPadding {
    growth_start: usize,
    copy_floor: usize,
    cells: Vec<bool>,
}

/// Reversible footprint of a glyph whose presentation can change as bytes arrive.
pub(crate) struct PrintCheckpoint {
    cols: Range<usize>,
    cells: SmallVec<[TerminalCell; 4]>,
    colors: SmallVec<[Color; 4]>,
    annotations: Option<Arc<RowAnnotations>>,
    margin_origin: MarginOrigin,
    resized_wrap: Option<usize>,
    copy_padding: Option<Arc<CopyPadding>>,
    fresh_copy: bool,
    preserves_annotation_prefix: bool,
}

pub(crate) struct WrapCheckpoint {
    row: usize,
    wrapped: bool,
    cursor_wrapped: bool,
    margin_origin: MarginOrigin,
}

impl PrintCheckpoint {
    pub(crate) fn row_annotations(&self) -> Option<&RowAnnotations> {
        debug_assert!(!self.preserves_annotation_prefix);
        self.annotations.as_deref()
    }

    pub(crate) fn can_store_after_restoring(
        &self,
        live: Option<&RowAnnotations>,
        displaced: Range<usize>,
        bytes: usize,
    ) -> bool {
        if self.preserves_annotation_prefix {
            let start = self.cols.start;
            let displaced_prefix = displaced.start.min(start)..displaced.end.min(start);
            live.is_none_or(|line| {
                line.can_store_after_displacing_ranges(displaced_prefix, self.cols.clone(), bytes)
            })
        } else {
            self.annotations
                .as_deref()
                .is_none_or(|line| line.can_store_after_displacing(displaced, bytes))
        }
    }

    pub(crate) fn advance_annotations(
        &mut self,
        before: Option<&Arc<RowAnnotations>>,
        after: Option<&Arc<RowAnnotations>>,
    ) {
        debug_assert!(!self.preserves_annotation_prefix);
        if self.annotations.as_ref().map(Arc::as_ptr) == before.map(Arc::as_ptr) {
            self.annotations = after.cloned();
        }
    }
}

/// A fixed-size row ring. `start` moves only by whole rows, so each physical
/// row remains contiguous even when the visible row order wraps.
struct GridCells {
    storage: deferred::CellStorage,
    start: usize,
}

impl GridCells {
    fn new(storage: Vec<TerminalCell>) -> Self {
        Self {
            storage: deferred::CellStorage::new(storage),
            start: 0,
        }
    }

    #[inline]
    fn split_index(&self) -> usize {
        self.storage.len() - self.start
    }

    #[inline]
    fn physical_offset(&self, logical: usize) -> usize {
        let offset = self.start + logical;
        if offset < self.storage.len() {
            offset
        } else {
            offset - self.storage.len()
        }
    }

    fn make_contiguous(&mut self) -> &mut [TerminalCell] {
        let data = self.storage.dense_mut();
        data.rotate_left(self.start);
        self.start = 0;
        data
    }

    fn iter_rows(&self, columns: usize) -> GridRows<'_> {
        GridRows {
            cells: self,
            cols: columns,
            indices: 0..self.storage.len() / columns,
        }
    }

    fn fill(&mut self, rows: Range<usize>, blank: TerminalCell) {
        let split = self.split_index();
        if rows.start < split {
            self.storage[self.start + rows.start..self.start + rows.end.min(split)].fill(blank);
        }
        if rows.end > split {
            self.storage[rows.start.saturating_sub(split)..rows.end - split].fill(blank);
        }
    }

    fn copy_within(&mut self, source: Range<usize>, target: usize) {
        if self.start == 0 {
            self.storage.copy_within(source, target);
        } else if target < source.start {
            self.copy_forward(source, target);
        } else if target > source.start {
            self.copy_backward(source, target);
        }
    }

    // Split the transfer at each physical end. The logical copy direction
    // keeps overlapping sections safe even when their real addresses wrap.
    fn copy_forward(&mut self, source: Range<usize>, target: usize) {
        let len = self.storage.len();
        let mut from = (self.start + source.start) % len;
        let mut to = (self.start + target) % len;
        let mut remaining = source.len();
        while remaining != 0 {
            let count = remaining.min(len - from).min(len - to);
            self.storage.copy_within(from..from + count, to);
            remaining -= count;
            from += count;
            to += count;
            if from == len {
                from = 0;
            }
            if to == len {
                to = 0;
            }
        }
    }

    fn copy_backward(&mut self, source: Range<usize>, target: usize) {
        let len = self.storage.len();
        let mut from = (self.start + source.end) % len;
        let mut to = (self.start + target + source.len()) % len;
        let mut remaining = source.len();
        while remaining != 0 {
            if from == 0 {
                from = len;
            }
            if to == 0 {
                to = len;
            }
            let count = remaining.min(from).min(to);
            self.storage.copy_within(from - count..from, to - count);
            remaining -= count;
            from -= count;
            to -= count;
        }
    }

    fn clear_cells(cells: &mut [TerminalCell], blank: TerminalCell) {
        if blank == TerminalCell::DEFAULT {
            BLANK_CELLS.paint(cells);
        } else {
            cells.fill(blank);
        }
    }

    fn slide_up(&mut self, region: Range<usize>, count: usize, blank: TerminalCell) {
        let len = self.storage.len();
        let next = self.start + count;
        if region.start == 0 && region.end == len && next <= len {
            // Before rebasing, the new bottom cells are the old top cells.
            let recycled = &mut self.storage[self.start..next];
            Self::clear_cells(recycled, blank);
            self.start = if next == len { 0 } else { next };
            return;
        }
        if region.start != 0 {
            self.copy_backward(0..region.start, count);
        }
        if region.end != len {
            self.copy_backward(region.end..len, region.end + count);
        }
        self.start += count;
        if self.start >= len {
            self.start -= len;
        }
        self.fill(region.end - count..region.end, blank);
    }

    fn slide_down(&mut self, region: Range<usize>, count: usize, blank: TerminalCell) {
        let len = self.storage.len();
        if region.end != len {
            self.copy_forward(region.end..len, region.end - count);
        }
        if region.start != 0 {
            self.copy_forward(0..region.start, len - count);
        }
        self.start = if count <= self.start {
            self.start - count
        } else {
            len - (count - self.start)
        };
        self.fill(region.start..region.start + count, blank);
    }
}

impl Clone for GridCells {
    fn clone(&self) -> Self {
        Self {
            storage: self.storage.clone_rotated(self.start),
            start: 0,
        }
    }
}

impl Index<usize> for GridCells {
    type Output = TerminalCell;

    #[inline]
    fn index(&self, index: usize) -> &Self::Output {
        let split = self.split_index();
        if index < split {
            &self.storage[self.start + index]
        } else {
            assert!(index < self.storage.len());
            &self.storage[index - split]
        }
    }
}

impl IndexMut<usize> for GridCells {
    #[inline]
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        let split = self.split_index();
        if index < split {
            &mut self.storage[self.start + index]
        } else {
            assert!(index < self.storage.len());
            &mut self.storage[index - split]
        }
    }
}

impl Index<Range<usize>> for GridCells {
    type Output = [TerminalCell];

    // These ranges stay within a single row; multirow operations use copy or fill.
    #[inline]
    fn index(&self, range: Range<usize>) -> &Self::Output {
        if self.start == 0 {
            return &self.storage[range];
        }
        let split = self.split_index();
        if range.start < split {
            assert!(range.end <= split);
            &self.storage[self.start + range.start..self.start + range.end]
        } else {
            assert!(range.end <= self.storage.len());
            &self.storage[range.start - split..range.end - split]
        }
    }
}

impl IndexMut<Range<usize>> for GridCells {
    #[inline]
    fn index_mut(&mut self, range: Range<usize>) -> &mut Self::Output {
        if self.start == 0 {
            return &mut self.storage[range];
        }
        let split = self.split_index();
        if range.start < split {
            assert!(range.end <= split);
            &mut self.storage[self.start + range.start..self.start + range.end]
        } else {
            assert!(range.end <= self.storage.len());
            &mut self.storage[range.start - split..range.end - split]
        }
    }
}

/// Contiguous rows in the terminal's current visible order.
#[derive(Clone)]
pub struct GridRows<'a> {
    cells: &'a GridCells,
    cols: usize,
    indices: Range<usize>,
}

impl std::fmt::Debug for GridRows<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.clone()).finish()
    }
}

impl<'a> Iterator for GridRows<'a> {
    type Item = &'a [TerminalCell];
    fn next(&mut self) -> Option<Self::Item> {
        self.nth(0)
    }
    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        let row = self.indices.nth(n)?;
        Some(&self.cells[row * self.cols..(row + 1) * self.cols])
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.indices.size_hint()
    }
    fn count(self) -> usize {
        self.indices.len()
    }
    fn last(mut self) -> Option<Self::Item> {
        self.next_back()
    }
}

impl DoubleEndedIterator for GridRows<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.nth_back(0)
    }
    fn nth_back(&mut self, n: usize) -> Option<Self::Item> {
        let row = self.indices.nth_back(n)?;
        Some(&self.cells[row * self.cols..(row + 1) * self.cols])
    }
}
impl ExactSizeIterator for GridRows<'_> {}

impl std::iter::FusedIterator for GridRows<'_> {}

// Palette lines admit the default foreground and the sixteen ANSI colors.
// The low five bits use their archive codes. Bits 5..7 carry bold, dim
// and protection. A reset preserves only the protected-cell attribute.
#[derive(Clone, Copy)]
pub(crate) struct PalettePen(u8);

impl PalettePen {
    const COLOR: u8 = 0x1f;
    const BOLD: u8 = 1 << 5;
    const DIM: u8 = 1 << 6;
    const PROTECTED: u8 = 1 << 7;

    pub(crate) fn from_flags(flags: StyleFlags) -> Self {
        debug_assert_eq!(flags.0 & !(BOLD_BIT | DIM_BIT | PROTECTED_BIT), 0);
        Self(
            (u8::from(flags.bold()) * Self::BOLD)
                | (u8::from(flags.dim()) * Self::DIM)
                | (u8::from(flags.protected()) * Self::PROTECTED),
        )
    }

    pub(crate) fn bold(self) -> bool {
        self.0 & Self::BOLD != 0
    }

    pub(crate) fn set_bold(&mut self) {
        self.0 |= Self::BOLD;
    }
    pub(crate) fn set_dim(&mut self) {
        self.0 |= Self::DIM;
    }
    pub(crate) fn clear_intensity(&mut self) {
        self.0 &= !(Self::BOLD | Self::DIM);
    }
    pub(crate) fn colored(self) -> bool {
        self.0 & Self::COLOR != 0
    }
    pub(crate) fn set_color(&mut self, code: u8) {
        debug_assert!(code <= 16);
        self.0 = (self.0 & !Self::COLOR) | code;
    }

    #[inline]
    pub(crate) fn cell(self) -> TerminalCell {
        const fn build() -> [TerminalCell; 256] {
            let mut cells = [TerminalCell::DEFAULT; 256];
            let mut i = 0;
            while i < cells.len() {
                let bits = i as u8;
                cells[i].foreground = match i & PalettePen::COLOR as usize {
                    code @ 1..=8 => crate::semantics::ANSI_COLORS[code - 1],
                    code @ 9..=16 => crate::semantics::ANSI_BRIGHT_COLORS[code - 9],
                    _ => Color::Default,
                };
                let mut flags = 0;
                if bits & PalettePen::BOLD != 0 {
                    flags |= BOLD_BIT;
                }
                if bits & PalettePen::DIM != 0 {
                    flags |= DIM_BIT;
                }
                if bits & PalettePen::PROTECTED != 0 {
                    flags |= PROTECTED_BIT;
                }
                cells[i].flags = StyleFlags(flags);
                i += 1;
            }
            cells
        }
        static CELLS: CellTemplate<256> = CellTemplate(build());
        CELLS.0[usize::from(self.0)]
    }

    #[inline]
    fn record(self) -> u16 {
        // Color and bold occupy adjacent archive fields. Dim goes into
        // bit 15. The non-revivable archive omits protection.
        (u16::from(self.0 & (Self::COLOR | Self::BOLD)) << 7) | (u16::from(self.0 & Self::DIM) << 9)
    }
}

/// Byte range and named rendition of one printable part of a line.
#[derive(Clone, Copy)]
pub(crate) struct PaletteSpan {
    start: u8,
    length: u8,
    pen: PalettePen,
}
impl PaletteSpan {
    pub(crate) const EMPTY: Self = Self {
        start: 0,
        length: 0,
        pen: PalettePen(0),
    };
    pub(crate) fn new(start: usize, length: usize, pen: PalettePen) -> Option<Self> {
        Some(Self {
            start: u8::try_from(start).ok()?,
            length: u8::try_from(length).ok()?,
            pen,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ArchiveCertificate {
    Prefix(ArchivePrefix),
    // Globally unique group and touched column pairs. Byte arrays keep
    // the same alignment and storage as the existing prefix certificate.
    Similar([u8; 8], [u8; 8]),
    Replay([u8; 8]),
    Number([u8; 8], u16, u8),
    Rgb(RgbLine),
}

impl ArchiveCertificate {
    #[inline]
    fn prefix(self) -> Option<ArchivePrefix> {
        match self {
            Self::Prefix(prefix) => Some(prefix),
            Self::Similar(..) | Self::Replay(_) | Self::Number(..) | Self::Rgb(_) => None,
        }
    }
    #[cfg(test)]
    fn shape(&self) -> u64 {
        self.binding().token
    }

    #[inline]
    fn binding(&self) -> compact_wide::SimilarBinding {
        if let Self::Similar(id, pairs) = self {
            compact_wide::SimilarBinding {
                token: u64::from_le_bytes(*id),
                pairs: u64::from_le_bytes(*pairs),
            }
        } else {
            compact_wide::SimilarBinding::default()
        }
    }
}

/// A freshly painted, single-column text prefix with a default erase suffix.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ArchivePrefix {
    narrow_utf8: bool,
    text_len: u16,
    space_flags: u8,
    span_count: u8,
    records: [[u8; 2]; foreground_runs::MAX_RUNS],
}

impl ArchivePrefix {
    fn encode(&self, row: &[TerminalCell], wrapped: bool) -> Option<ScrollbackLine> {
        let text_len = usize::from(self.text_len);
        let cells = &row[..text_len];
        let cols = row.len() as u16;
        if !self.narrow_utf8 && self.span_count == 0 {
            let trailing = cols - self.text_len;
            return Some(ScrollbackLine {
                data: CompressedLineData::plain(cells, trailing, true),
                is_wrapped: wrapped,
                archive_flags: ARCHIVE_PLAIN_ASCII
                    | self.space_flags
                    | (u8::from(wrapped && trailing != 0) * ARCHIVE_UNPROVEN_WRAP_EDGE),
                cols,
                reflow_content_len: self.text_len,
                reflow_wide_continuations: SmallVec::new(),
                reflow_wide_count: 0,
                raw_row_id: RawRowId::UNTRACKED,
            });
        }
        // Leave ambiguous trailing whitespace and soft margins to the full
        // reflow scan. A graphic end makes the reflow and text lengths equal.
        if text_len >= row.len() || cells.last()?.character == ' ' {
            return None;
        }
        let tracked = self.space_flags == ARCHIVE_PRINTED_SPACES;
        let records = &self.records[..usize::from(self.span_count)];
        let encoded = if self.narrow_utf8 {
            let (bytes, flags, mask) =
                compact_wide::encode_certified_narrow(cells, tracked, records)?;
            (CompressedLineData::encoded(bytes), flags, mask)
        } else {
            compact_ascii_spans::encode_certified_named(cells, records, tracked)?
        };
        Some(ScrollbackLine::finish_styled_narrow(
            text_len, cols, wrapped, encoded,
        ))
    }
}

/// A verified physical row and any decimal replacement within its text.
/// Row storage is borrowed only for the duration of the paint.
pub(crate) struct ReplayedRow<'a> {
    cells: &'a [TerminalCell],
    annotations: Option<&'a Arc<RowAnnotations>>,
    id: Option<[u8; 8]>,
    patch: Option<(usize, &'a [u8])>,
}

impl<'a> ReplayedRow<'a> {
    pub(crate) fn new(
        cells: &'a [TerminalCell],
        annotations: Option<&'a Arc<RowAnnotations>>,
        id: Option<[u8; 8]>,
        patch: Option<(usize, &'a [u8])>,
    ) -> Self {
        Self {
            cells,
            annotations,
            id,
            patch,
        }
    }
}

/// A complete row copied into a freshly exposed line.
pub(crate) enum ReplayedLine<'a> {
    Ascii(&'a [u8]),
    Cached(ReplayedRow<'a>),
}

/// Source positions relative to a captured frame. Full-screen upward
/// scrolls compose by adding their distances. Mixed moves need an entry
/// per row, including holes left by rows inserted since that capture.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScrollOrigins {
    upward: usize,
    explicit: Vec<Option<usize>>,
}

impl ScrollOrigins {
    #[inline]
    pub(crate) fn source(&self, row: usize, height: usize) -> Option<usize> {
        if self.explicit.is_empty() {
            (row < height - self.upward).then_some(row + self.upward)
        } else {
            self.explicit[row]
        }
    }

    /// Include edits both before and after a move. The grid moves
    /// mutation revisions with the rows, and a hole has no source.
    /// Full upward scrolls have no explicit mapping and use dense capture.
    pub(crate) fn sparse_changes(&self, grid: &TerminalGrid, revision: u64) -> Option<u128> {
        if self.explicit.len() != grid.rows || grid.rows > u128::BITS as usize {
            return None;
        }
        let mut changed = 0u128;
        for (row, &source) in self.explicit.iter().enumerate() {
            if source != Some(row) || grid.row_changed_after(row, revision) {
                changed |= 1 << row;
            }
        }
        ((changed.count_ones() as usize) < (grid.rows / 4).max(2)).then_some(changed)
    }

    #[inline]
    fn shift(&mut self, height: usize, source: Range<usize>, target: usize, blank: Range<usize>) {
        if self.explicit.is_empty() {
            if target == 0 && source.end == height {
                self.upward = (self.upward + source.start).min(height);
                return;
            }
            self.explicit.extend((self.upward..height).map(Some));
            self.explicit.resize(height, None);
            self.upward = 0;
        }
        self.explicit.copy_within(source, target);
        self.explicit[blank].fill(None);
    }
}

/// A logical row-major grid. Each row occupies one contiguous slice.
#[derive(Clone)]
pub struct TerminalGrid {
    cells: GridCells,
    rows: usize,
    cols: usize,
    /// Legacy wrap bits. Hosts opting into certified archive gaps must use
    /// engine structural edits, not rewrite these bits independently of cells.
    pub row_wrapped: Vec<bool>,
    // Hosted cursor wrap marks use the logical wrap bits until their
    // lifecycle diverges, for example when a wrap crosses partial margins.
    cursor_wrapped: Vec<bool>,
    /// Stable identity travels with retained physical rows across structural
    /// moves. `UNTRACKED` is fail-closed after allocator exhaustion.
    row_ids: Vec<RawRowId>,
    identity_revision: u64,
    margin_origin: Vec<MarginOrigin>,
    // Some(n) records a resized wrap source with n fully rewritten prefix cells.
    resized_wrap_boundaries: Vec<Option<usize>>,
    copy_padding: Vec<Option<Arc<CopyPadding>>>,
    fresh_copy_rows: Vec<bool>,
    // Allocate the row table on first colored output, and allocate cells only
    // for rows with explicit decoration. The base cell stays 16 bytes.
    underline_colors: Vec<Option<Vec<Color>>>,
    annotations: Vec<Option<Arc<RowAnnotations>>>,
    // A repeated single cluster can share a still-live row annotation.
    recent_inline_annotation: Weak<RowAnnotations>,
    // Allocate only for retained default-ASCII batches. Physical row moves
    // carry the proof, while ordinary mutation retires it before exposing cells.
    archive_certificates: Vec<Option<ArchiveCertificate>>,
    // Same order as the physical rows. A short default prefix proves a
    // repaint match. A complete line plus a default suffix can be archived.
    ascii_repaints: AsciiRepaints,
    // Cells at and after this exclusive bound are raw default blanks.
    // An empty vector disables tracking for this grid.
    archive_content_ends: Vec<usize>,
    capture_revision: u64,
    last_row_change: u64,
    row_changes: Vec<u64>,
    frame_base_revision: u64,
    scroll_origins_revision: u64,
    scroll_origins: ScrollOrigins,
    pub(crate) track_printed_spaces: bool,
}

impl TerminalGrid {
    pub fn new(rows: usize, cols: usize) -> Self {
        TerminalGrid {
            cells: GridCells::new(vec![TerminalCell::default(); rows * cols]),
            rows,
            cols,
            row_wrapped: vec![false; rows],
            cursor_wrapped: Vec::new(),
            row_ids: vec![RawRowId::UNTRACKED; rows],
            identity_revision: 1,
            margin_origin: vec![MarginOrigin::VirginDefault; rows],
            resized_wrap_boundaries: Vec::new(),
            copy_padding: Vec::new(),
            fresh_copy_rows: Vec::new(),
            underline_colors: Vec::new(),
            annotations: Vec::new(),
            recent_inline_annotation: Weak::new(),
            archive_certificates: Vec::new(),
            ascii_repaints: AsciiRepaints::default(),
            archive_content_ends: Vec::new(),
            capture_revision: 0,
            last_row_change: 0,
            row_changes: Vec::new(),
            frame_base_revision: 0,
            scroll_origins_revision: 0,
            scroll_origins: ScrollOrigins::default(),
            track_printed_spaces: false,
        }
    }

    /// Initialize the physical rows in ascending order with the caller's IDs.
    pub fn with_row_ids(
        rows: usize,
        cols: usize,
        mut allocate_id: impl FnMut() -> RawRowId,
    ) -> Self {
        let mut grid = Self::new(rows, cols);
        for id in &mut grid.row_ids {
            *id = allocate_id();
        }
        grid
    }

    pub(crate) fn begin_capture_revision(&mut self, revision: u64) {
        debug_assert!(revision >= self.capture_revision);
        self.capture_revision = revision;
        if self.row_changes.len() != self.rows {
            self.row_changes.resize(self.rows, revision);
            self.last_row_change = revision;
        }
    }

    pub(crate) fn set_frame_base_revision(&mut self, revision: u64) {
        self.frame_base_revision = revision;
    }

    /// Source row positions in a captured frame, before subsequent structural
    /// moves. An inserted row has no source even if its cells match old paint.
    pub(crate) fn scroll_origins(&self, revision: u64) -> Option<&ScrollOrigins> {
        (revision != 0 && self.scroll_origins_revision == revision).then_some(&self.scroll_origins)
    }

    /// Grid users that do not start capture revisions have no change certificate.
    /// Legacy public wrap bits are compared independently of this certificate.
    pub(crate) fn row_changed_after(&self, row: usize, revision: u64) -> bool {
        self.row_changes
            .get(row)
            .is_none_or(|changed_at| *changed_at > revision)
    }

    // Wrap bits remain independently observable through the public legacy
    // vector; this certificate covers cells and row-owned paint metadata only.
    #[inline]
    pub(crate) fn captured_rows_unchanged_after(&self, revision: u64) -> bool {
        self.row_changes.len() == self.rows && self.last_row_change <= revision
    }

    /// Candidate paint rows for the hosted frame, which supports at most 128 rows.
    /// A grid without capture revisions must be checked in full.
    pub(crate) fn captured_row_changes_after(&self, revision: u64) -> Option<u128> {
        if self.rows > u128::BITS as usize || self.row_changes.len() != self.rows {
            return None;
        }
        if self.last_row_change <= revision {
            return Some(0);
        }
        let prefix = self
            .row_changes
            .iter()
            .position(|&changed_at| changed_at <= revision)
            .unwrap_or(self.rows);
        let mut rows = u128::MAX
            .checked_shr(u128::BITS - prefix as u32)
            .unwrap_or(0);
        for (row, changed_at) in self.row_changes.iter().enumerate().skip(prefix) {
            if *changed_at > revision {
                rows |= 1u128 << row;
            }
        }
        Some(rows)
    }

    #[inline]
    fn mark_row_changed(&mut self, row: usize) {
        if self.capture_revision != 0 {
            self.row_changes[row] = self.capture_revision;
            self.last_row_change = self.capture_revision;
        }
        if !self.archive_certificates.is_empty() {
            self.archive_certificates[row] = None;
        }
        if !self.ascii_repaints.slots.is_empty() {
            self.ascii_repaints.slots[row].len = 0;
        }
    }

    pub(crate) fn track_archive_content_ends(&mut self, enabled: bool, newly_blank: bool) {
        if enabled {
            if self.archive_content_ends.is_empty() {
                debug_assert!(
                    !newly_blank
                        || self
                            .iter()
                            .all(|row| row.iter().all(|cell| *cell == TerminalCell::DEFAULT))
                );
                self.archive_content_ends
                    .resize(self.rows, if newly_blank { 0 } else { self.cols });
            }
        } else {
            self.archive_content_ends.clear();
        }
    }

    #[inline]
    fn extend_archive_content(&mut self, row: usize, end: usize) {
        if !self.archive_content_ends.is_empty() {
            let right = &mut self.archive_content_ends[row];
            *right = (*right).max(end);
        }
    }

    pub(crate) fn visible_cell_end(&self, row: usize) -> usize {
        self.archive_content_ends
            .get(row)
            .copied()
            .unwrap_or(self.cols)
    }

    fn archive_content_end(&self, row: usize, cells: &[TerminalCell]) -> usize {
        let end = self.visible_cell_end(row);
        debug_assert!(cells[end..]
            .iter()
            .all(|cell| *cell == TerminalCell::DEFAULT));
        end
    }

    /// Flat cells with a fixed length. Hosts must preserve wide-cell invariants.
    pub fn cells_mut(&mut self) -> &mut [TerminalCell] {
        self.archive_certificates.clear();
        self.ascii_repaints = AsciiRepaints::default();
        self.archive_content_ends.fill(self.cols);
        self.row_changes.fill(self.capture_revision);
        self.last_row_change = self.capture_revision;
        self.margin_origin.fill(MarginOrigin::Unknown);
        self.copy_padding.clear();
        self.fresh_copy_rows.clear();
        for rewritten in self.resized_wrap_boundaries.iter_mut().flatten() {
            *rewritten = 0;
        }
        self.underline_colors = Vec::new();
        self.annotations = Vec::new();
        self.recent_inline_annotation = Weak::new();
        self.cells.make_contiguous()
    }

    /// Stable row identities in physical row order.
    pub fn row_ids(&self) -> &[RawRowId] {
        &self.row_ids
    }

    /// Fixed-length identity view for host-owned allocation and region moves.
    /// The host must keep identities synchronized with physical cell moves.
    pub fn row_ids_mut(&mut self) -> &mut [RawRowId] {
        &mut self.row_ids
    }

    /// Revision of physical row shifts and resizes. Direct repairs to the
    /// tracking IDs and changes to cells have their own invalidation paths.
    pub fn identity_revision(&self) -> u64 {
        self.identity_revision
    }

    fn bump_identity_revision(&mut self) {
        self.identity_revision = self.identity_revision.wrapping_add(1).max(1);
    }

    /// Account for the individual line feeds covered by one physical shift.
    fn record_batched_line_shifts(&mut self, count: usize) {
        let (revision, overflow) = self.identity_revision.overflowing_add((count - 1) as u64);
        self.identity_revision = revision + u64::from(overflow);
    }

    pub fn row_slice(&self, row: usize) -> Option<&[TerminalCell]> {
        (row < self.rows).then(|| &self[row])
    }

    pub fn raw_row_id(&self, row: usize) -> Option<RawRowId> {
        self.row_ids.get(row).copied()
    }

    #[inline]
    pub fn get(&self, row: usize, col: usize) -> &TerminalCell {
        &self.cells[row * self.cols + col]
    }

    #[inline]
    pub fn get_mut(&mut self, row: usize, col: usize) -> &mut TerminalCell {
        if col < self.cols {
            self.extend_archive_content(row, col + 1);
        } else {
            // This accessor indexes flat storage. An out-of-column offset can
            // reach a different row, so retire all suffix bounds in that case.
            self.archive_content_ends.fill(self.cols);
        }
        self.mark_row_changed(row);
        self.take_fresh_copy_row(row);
        self.clear_copy_padding(row, col..col + 1);
        if col == self.cols.saturating_sub(1) {
            self.margin_origin[row] = MarginOrigin::Unknown;
        }
        self.set_underline_color(row, col..col + 1, Color::Default);
        self.erase_annotations(row, col..col + 1);
        &mut self.cells[row * self.cols + col]
    }

    pub(crate) fn prepare_partial_annotations_copy(
        &mut self,
        row: usize,
        span: Range<usize>,
    ) -> bool {
        self.annotations
            .get_mut(row)
            .is_none_or(|slot| RowAnnotations::prepare_partial_copy(slot, span))
    }

    pub(crate) fn row_annotations(&self, row: usize) -> Option<&Arc<RowAnnotations>> {
        self.annotations.get(row)?.as_ref()
    }

    pub(crate) fn cluster_text(&self, row: usize, col: usize) -> Option<&str> {
        self.row_annotations(row)?.text(col)
    }

    #[cfg(test)]
    pub(crate) fn set_cluster_text(
        &mut self,
        row: usize,
        col: usize,
        text: &str,
    ) -> Option<Arc<str>> {
        self.set_native_cluster_text(row, col, &Arc::<str>::from(text).into())?
            .as_shared()
            .cloned()
    }

    pub(crate) fn set_native_cluster_text(
        &mut self,
        row: usize,
        col: usize,
        text: &ClusterText,
    ) -> Option<ClusterText> {
        let write = self.prepare_cluster_text_write(row, col, text.len())?;
        // Native callbacks can clear and recreate identical text. A checkpoint
        // distinguishes those rows by annotation identity, even for short text.
        self.write_cluster_text_impl::<false>(row, col, write, text.clone());
        Some(text.clone())
    }

    fn prepare_cluster_text_write(
        &self,
        row: usize,
        col: usize,
        bytes: usize,
    ) -> Option<TextWrite> {
        if bytes > MAX_CLUSTER_BYTES {
            return None;
        }
        match self.row_annotations(row) {
            Some(line) => line.prepare_text_write(col, bytes),
            None => Some(TextWrite::first(bytes)),
        }
    }

    pub(crate) fn set_cluster_text_with(
        &mut self,
        row: usize,
        col: usize,
        bytes: usize,
        text: impl FnOnce() -> ClusterText,
    ) -> Option<ClusterText> {
        let write = self.prepare_cluster_text_write(row, col, bytes)?;
        let text = text();
        debug_assert_eq!(text.len(), bytes);
        self.write_cluster_text(row, col, write, text.clone());
        Some(text)
    }

    pub(crate) fn write_cluster_text(
        &mut self,
        row: usize,
        col: usize,
        write: TextWrite,
        text: ClusterText,
    ) {
        self.write_cluster_text_impl::<true>(row, col, write, text);
    }

    fn write_cluster_text_impl<const REUSE_INLINE: bool>(
        &mut self,
        row: usize,
        col: usize,
        write: TextWrite,
        text: ClusterText,
    ) {
        self.retire_fresh_copy_origin(row);
        self.mark_row_changed(row);
        if self.annotations.len() != self.rows {
            self.annotations.resize_with(self.rows, || None);
        }
        let slot = &mut self.annotations[row];
        if let Some(line) = slot {
            Arc::make_mut(line).write_text(write, col, text);
        } else if REUSE_INLINE && matches!(&text, ClusterText::Inline(_)) {
            let cached = self
                .recent_inline_annotation
                .upgrade()
                .filter(|cached| cached.matches_inline_text(col, &text));
            let line = cached.unwrap_or_else(|| {
                let line = RowAnnotations::with_text(col, text);
                self.recent_inline_annotation = Arc::downgrade(&line);
                line
            });
            *slot = Some(line);
        } else {
            *slot = Some(RowAnnotations::with_text(col, text));
        }
    }

    /// Attach a validated cluster after painting a span beyond this row's
    /// last annotation. The paint has already marked the row changed.
    pub(crate) fn append_painted_cluster(&mut self, row: usize, col: usize, text: ClusterText) {
        debug_assert!(text.len() <= MAX_CLUSTER_BYTES);
        self.retire_fresh_copy_origin(row);
        if self.annotations.len() != self.rows {
            self.annotations.resize_with(self.rows, || None);
        }
        let slot = &mut self.annotations[row];
        if let Some(line) = slot {
            Arc::make_mut(line).append_preflighted_text(col, text);
        } else {
            *slot = Some(RowAnnotations::with_text(col, text));
        }
    }

    pub(crate) fn set_image(
        &mut self,
        row: usize,
        column: usize,
        image: crate::terminal::ImageAnnotation,
    ) {
        self.retire_fresh_copy_origin(row);
        self.mark_row_changed(row);
        self.annotations.resize_with(self.rows, || None);
        let line = self.annotations[row].get_or_insert_with(Arc::default);
        Arc::make_mut(line).set_image(column, image);
    }

    pub(crate) fn remove_image(&mut self, id: crate::terminal::InlineImageId) {
        for row in 0..self.annotations.len() {
            if self
                .row_annotations(row)
                .is_some_and(|line| line.image_rows().any(|(_, image)| image.image == id))
            {
                self.edit_annotations(row, |line| line.remove_image(id));
            }
        }
    }

    fn edit_annotations(&mut self, row: usize, edit: impl FnOnce(&mut RowAnnotations)) {
        self.mark_row_changed(row);
        let Some(slot) = self.annotations.get_mut(row) else {
            return;
        };
        let Some(line) = slot else { return };
        let line = Arc::make_mut(line);
        edit(line);
        if line.is_empty() {
            *slot = None;
        }
    }

    pub(crate) fn erase_annotations(&mut self, row: usize, cols: Range<usize>) {
        let Some(slot) = self.annotations.get_mut(row) else {
            return;
        };
        if RowAnnotations::erase_shared(slot, cols) {
            self.mark_row_changed(row);
        }
    }

    pub(crate) fn checkpoint_print(
        &self,
        row: usize,
        col: usize,
        width: usize,
        insert: bool,
    ) -> PrintCheckpoint {
        self.make_print_checkpoint::<false>(row, col, width, insert)
    }

    /// Shared row metadata that would participate in checkpoint copy-on-write.
    pub(crate) fn has_print_checkpoint_metadata(&self, row: usize) -> bool {
        self.row_annotations(row).is_some() || self.has_copy_padding(row)
    }

    pub(crate) fn has_copy_padding(&self, row: usize) -> bool {
        self.copy_padding.get(row).is_some_and(Option::is_some)
    }

    pub(crate) fn checkpoint_hosted_print(
        &self,
        row: usize,
        col: usize,
        width: usize,
        insert: bool,
    ) -> PrintCheckpoint {
        self.make_print_checkpoint::<true>(row, col, width, insert)
    }

    fn make_print_checkpoint<const HOSTED: bool>(
        &self,
        row: usize,
        col: usize,
        width: usize,
        insert: bool,
    ) -> PrintCheckpoint {
        // Insert mode may drop old suffix cells or clear a split wide pair at
        // either edge, so its reversible footprint includes the complete row.
        let cols = if insert {
            0..self.cols
        } else {
            self.expanded_wide_span(row, col..col + width)
        };
        let cells = SmallVec::from_slice(&self[row][cols.clone()]);
        let colors = self
            .underline_colors(row)
            .get(cols.clone())
            .map_or_else(SmallVec::new, SmallVec::from_slice);
        let annotations = self.row_annotations(row);
        // A Hosted grapheme can only edit its own footprint until the next
        // terminal action. Keep earlier annotations in the live row when
        // that footprint and the remaining suffix contain none.
        let preserves_annotation_prefix =
            HOSTED && !insert && annotations.is_some_and(|line| line.end() <= cols.start);
        PrintCheckpoint {
            cols,
            cells,
            colors,
            annotations: if preserves_annotation_prefix {
                None
            } else {
                annotations.cloned()
            },
            margin_origin: self.margin_origin[row],
            resized_wrap: self.resized_wrap_boundaries.get(row).copied().flatten(),
            copy_padding: self.copy_padding.get(row).cloned().flatten(),
            fresh_copy: self.fresh_copy_rows.get(row) == Some(&true),
            preserves_annotation_prefix,
        }
    }

    /// Fail closed if a host callback changed any source restored by a print.
    pub(crate) fn print_checkpoint_matches(&self, row: usize, p: &PrintCheckpoint) -> bool {
        debug_assert!(!p.preserves_annotation_prefix);
        if row >= self.rows || p.cols.end > self.cols {
            return false;
        }
        self[row][p.cols.clone()] == p.cells[..]
            && self
                .underline_colors(row)
                .get(p.cols.clone())
                .unwrap_or_default()
                == &p.colors[..]
            && match (self.row_annotations(row), p.annotations.as_ref()) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && self.margin_origin[row] == p.margin_origin
            && self.resized_wrap_boundaries.get(row).copied().flatten() == p.resized_wrap
            && match (
                self.copy_padding.get(row).and_then(Option::as_ref),
                p.copy_padding.as_ref(),
            ) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
            && (self.fresh_copy_rows.get(row) == Some(&true)) == p.fresh_copy
    }

    pub(crate) fn restore_print(&mut self, row: usize, checkpoint: PrintCheckpoint) {
        self.mark_row_changed(row);
        let start = row * self.cols + checkpoint.cols.start;
        self.extend_archive_content(row, checkpoint.cols.end);
        self.cells[start..start + checkpoint.cells.len()].copy_from_slice(&checkpoint.cells);
        if let Some(Some(colors)) = self.underline_colors.get_mut(row) {
            if checkpoint.colors.is_empty() {
                colors[checkpoint.cols.clone()].fill(Color::Default);
            } else {
                colors[checkpoint.cols.clone()].copy_from_slice(&checkpoint.colors);
            }
        }
        // The live row table persists after an empty row's last cluster dies.
        if checkpoint.preserves_annotation_prefix {
            self.erase_annotations(row, checkpoint.cols);
        } else if let Some(slot) = self.annotations.get_mut(row) {
            *slot = checkpoint.annotations;
        }
        self.margin_origin[row] = checkpoint.margin_origin;
        self.restore_fresh_copy_row(row, checkpoint.fresh_copy);
        if let Some(slot) = self.copy_padding.get_mut(row) {
            *slot = checkpoint.copy_padding;
        }
        if let Some(resized) = self.resized_wrap_boundaries.get_mut(row) {
            *resized = checkpoint.resized_wrap;
        }
    }

    pub(crate) fn hosted_cursor_wrapped(&self, row: usize) -> bool {
        self.cursor_wrapped
            .get(row)
            .copied()
            .unwrap_or(self.row_wrapped[row])
    }

    pub(crate) fn separate_hosted_cursor_wraps(&self) -> &[bool] {
        &self.cursor_wrapped
    }

    fn set_hosted_cursor_wrap(&mut self, row: usize, wrapped: bool) {
        if self.cursor_wrapped.is_empty() && self.row_wrapped[row] != wrapped {
            self.cursor_wrapped.clone_from(&self.row_wrapped);
        }
        if let Some(mark) = self.cursor_wrapped.get_mut(row) {
            *mark = wrapped;
        }
    }

    pub(crate) fn record_hosted_wrap(&mut self, row: usize, joins_logical_line: bool) {
        self.row_wrapped[row] = joins_logical_line;
        self.set_hosted_cursor_wrap(row, true);
    }

    pub(crate) fn break_hosted_wrap(&mut self, row: usize) {
        self.row_wrapped[row] = false;
        self.set_hosted_cursor_wrap(row, false);
    }

    pub(crate) fn reset_hosted_wraps(&mut self) {
        self.row_wrapped.fill(false);
        self.cursor_wrapped.clear();
    }

    // Snapshot physical marks before an edit discards only logical joins.
    pub(crate) fn preserve_hosted_cursor_wraps(&mut self, affected: Range<usize>) {
        if self.cursor_wrapped.is_empty() && self.row_wrapped[affected].contains(&true) {
            self.cursor_wrapped.clone_from(&self.row_wrapped);
        }
    }

    // Early native wrapping updates just this item in the source row's
    // print checkpoint. All cells and other metadata still need to match.
    pub(crate) fn accept_wrap_margin(&self, row: usize, print: &mut PrintCheckpoint) {
        if row < self.rows {
            print.margin_origin = self.margin_origin[row];
        }
    }

    pub(crate) fn checkpoint_wrap(&self, row: usize) -> WrapCheckpoint {
        WrapCheckpoint {
            row,
            wrapped: self.row_wrapped[row],
            cursor_wrapped: self.hosted_cursor_wrapped(row),
            margin_origin: self.margin_origin[row],
        }
    }

    pub(crate) fn restore_wrap(&mut self, checkpoint: WrapCheckpoint) {
        self.row_wrapped[checkpoint.row] = checkpoint.wrapped;
        self.set_hosted_cursor_wrap(checkpoint.row, checkpoint.cursor_wrapped);
        self.margin_origin[checkpoint.row] = checkpoint.margin_origin;
    }

    pub(crate) fn underline_colors(&self, row: usize) -> &[Color] {
        self.underline_colors
            .get(row)
            .and_then(Option::as_deref)
            .unwrap_or_default()
    }

    pub(crate) fn underline_color_runs(
        &self,
        row: usize,
    ) -> impl Iterator<Item = UnderlineColorRun> + '_ {
        self.underline_colors(row)
            .chunk_by(|left, right| left == right)
            .scan(0, |column, cells| {
                let start = *column;
                *column += cells.len();
                Some((start, *column, cells[0]))
            })
            .filter_map(|(start, end, color)| {
                (color != Color::Default).then_some(UnderlineColorRun {
                    start: start as u16,
                    end: end as u16,
                    color,
                })
            })
    }

    /// Update underline color after the caller has painted the row.
    #[inline]
    pub(crate) fn apply_painted_underline(&mut self, row: usize, cols: Range<usize>, color: Color) {
        if color != Color::Default || !self.underline_colors.is_empty() {
            self.set_underline_color(row, cols, color);
        }
    }

    pub(crate) fn set_underline_color(&mut self, row: usize, cols: Range<usize>, color: Color) {
        self.mark_row_changed(row);
        if color != Color::Default {
            debug_assert!(u16::try_from(self.cols).is_ok());
            self.underline_colors.resize_with(self.rows, || None);
            self.underline_colors[row].get_or_insert_with(|| vec![Color::Default; self.cols])[cols]
                .fill(color);
        } else if let Some(Some(line)) = self.underline_colors.get_mut(row) {
            line[cols].fill(Color::Default);
        }
    }

    fn shift_underline_colors(&mut self, row: usize, col: usize, count: usize, insert: bool) {
        if let Some(Some(line)) = self.underline_colors.get_mut(row) {
            let tail = &mut line[col..];
            let retained = tail.len() - count;
            if insert {
                tail.copy_within(..retained, count);
                tail[..count].fill(Color::Default);
            } else {
                tail.copy_within(count.., 0);
                tail[retained..].fill(Color::Default);
            }
        }
    }

    #[inline]
    pub fn rows(&self) -> usize {
        self.rows
    }

    #[inline]
    pub fn cols(&self) -> usize {
        self.cols
    }

    /// 返回行数（兼容 `grid[i].len()`）。
    #[inline]
    pub fn row_len(&self) -> usize {
        self.cols
    }

    #[inline]
    pub fn row_id(&self, row: usize) -> RawRowId {
        self.raw_row_id(row).unwrap_or(RawRowId::UNTRACKED)
    }

    /// Report a printed space, an early double-width gap, or a resized edge.
    #[inline]
    pub fn wrap_margin(&self, row: usize) -> WrapMargin {
        if self.row_wrapped.get(row) != Some(&true) {
            return WrapMargin::Unknown;
        }
        match self.wrapped_boundary(row) {
            WrapMargin::Unknown if self[row].last().is_some_and(TerminalCell::is_written_space) => {
                WrapMargin::WrittenSpace
            }
            margin => margin,
        }
    }

    // A frame stores these two flags separately. Its cells already record
    // whether a space was written, so capture need not read the last cell.
    #[inline]
    pub(crate) fn wrapped_boundary(&self, row: usize) -> WrapMargin {
        debug_assert!(self.row_wrapped[row]);
        if self
            .resized_wrap_boundaries
            .get(row)
            .is_some_and(Option::is_some)
        {
            WrapMargin::Resized
        } else if self.synthetic_margin_gap(row).is_some() {
            WrapMargin::SyntheticGap
        } else {
            WrapMargin::Unknown
        }
    }

    pub(crate) fn mark_resized_wrap_boundary(&mut self, row: usize) {
        self.resized_wrap_boundaries.resize(self.rows, None);
        self.resized_wrap_boundaries[row] = Some(0);
    }

    fn mark_resized_wrapped_boundaries(&mut self) {
        if self.resized_wrap_boundaries.is_empty() && !self.row_wrapped.contains(&true) {
            return;
        }
        self.resized_wrap_boundaries.resize(self.rows, None);
        for (resized, wrapped) in self
            .resized_wrap_boundaries
            .iter_mut()
            .zip(&self.row_wrapped)
        {
            if *wrapped || resized.is_some() {
                *resized = Some(0);
            }
        }
    }

    fn record_resized_wrap_rewrite(&mut self, row: usize, columns: Range<usize>) {
        let Some(resized) = self.resized_wrap_boundaries.get_mut(row) else {
            return;
        };
        if let Some(prefix) = *resized {
            if columns.start <= prefix {
                let end = columns.end.max(prefix);
                *resized = (end < self.cols).then_some(end);
            }
        }
    }

    fn invalidate_resized_wrap_rewrite(&mut self, row: usize) {
        if let Some(Some(prefix)) = self.resized_wrap_boundaries.get_mut(row) {
            *prefix = 0;
        }
    }

    pub(crate) fn prepare_native_wrap_margin(&mut self, row: usize) {
        if matches!(self.margin_origin[row], MarginOrigin::VirginDefault) {
            self.margin_origin[row] = MarginOrigin::PendingWideGap;
        }
    }

    pub(crate) fn native_wrap_margin_pending(&self, row: usize) -> bool {
        matches!(self.margin_origin[row], MarginOrigin::PendingWideGap)
    }

    /// Record exactly one wrap departure. An ordinary or ambiguous wrap must
    /// not carry an earlier proof through a new logical row relationship.
    pub(crate) fn record_wrap_margin(&mut self, row: usize, col: usize, early_wide: bool) {
        self.margin_origin[row] = if early_wide
            && self.cols >= 2
            && u16::try_from(self.cols).is_ok()
            && col == self.cols - 1
            && matches!(
                self.margin_origin[row],
                MarginOrigin::VirginDefault | MarginOrigin::PendingWideGap
            )
            && *self.get(row, col) == TerminalCell::default()
        {
            MarginOrigin::WideGap
        } else {
            MarginOrigin::Unknown
        };
    }

    // Only an actual Hosted alternate clear starts this certificate. Ordinary
    // graphic writes retain it through their existing drawn-space cell flags;
    // raw mutation retires it. No per-row masks are allocated on first paint.
    pub(crate) fn seed_fresh_alternate_copy_rows(&mut self) {
        self.fresh_copy_rows.resize(self.rows, true);
        self.fresh_copy_rows.fill(true);
    }

    #[inline]
    fn take_fresh_copy_row(&mut self, row: usize) -> bool {
        self.fresh_copy_rows
            .get_mut(row)
            .is_some_and(std::mem::take)
    }

    #[inline]
    fn restore_fresh_copy_row(&mut self, row: usize, fresh: bool) {
        if let Some(slot) = self.fresh_copy_rows.get_mut(row) {
            *slot = fresh;
        }
    }

    pub(crate) fn retire_fresh_copy_origin(&mut self, row: usize) {
        self.take_fresh_copy_row(row);
        if let Some(slot) = self.copy_padding.get_mut(row) {
            if slot
                .as_deref()
                .is_some_and(|padding| padding.growth_start == 0)
            {
                *slot = None;
                self.mark_row_changed(row);
            }
        }
    }

    fn materialize_fresh_copy_row(&mut self, row: usize) {
        if !self.take_fresh_copy_row(row) {
            return;
        }
        let cells = (0..self.cols)
            .map(|column| !self.cell_drawn(row, column))
            .collect();
        self.copy_padding.resize(self.rows, None);
        self.copy_padding[row] = Some(Arc::new(CopyPadding {
            growth_start: 0,
            copy_floor: self.cols,
            cells,
        }));
    }

    #[inline]
    fn begin_fresh_graphic(
        &mut self,
        row: usize,
        repairs_pair: impl FnOnce(&Self) -> bool,
    ) -> bool {
        if self.fresh_copy_rows.get(row) != Some(&true) {
            return false;
        }
        // Wide-partner repair is not a literal write. Preserve it using the
        // existing mask path instead of inferring occupancy from the repair.
        if repairs_pair(self) {
            self.materialize_fresh_copy_row(row);
        }
        self.take_fresh_copy_row(row)
    }

    pub(crate) fn publish_retained_lr_copy_row(&mut self, row: usize) {
        let Some(Some(padding)) = self.copy_padding.get_mut(row) else {
            return;
        };
        if padding.growth_start == 0 && padding.copy_floor != 0 {
            Arc::make_mut(padding).copy_floor = 0;
            self.mark_row_changed(row);
        }
    }

    /// Exclusive copy endpoint of a certified, newly allocated blank suffix.
    pub(crate) fn synthetic_copy_suffix_start(&self, row: usize) -> Option<usize> {
        if self.row_wrapped.get(row) != Some(&true) {
            return None;
        }
        let padding = self.copy_padding.get(row)?.as_deref()?;
        // Dormant fresh-clear evidence cannot publish before the retained LR
        // guard is armed. Avoid scanning its cell mask during ordinary frames.
        if padding.copy_floor >= self.cols {
            return None;
        }
        let end = padding
            .cells
            .iter()
            .rposition(|&synthetic| !synthetic)
            .map_or(0, |col| col + 1)
            .max(padding.copy_floor);
        if end >= self.cols {
            return None;
        }
        // Certification never hides text, hyperlinks, rendition decoration or
        // annotations, including image slices revealed by later width growth.
        if self[row][end..].iter().any(|cell| {
            cell.character != ' '
                || cell.flags.wide()
                || cell.flags.wide_continuation()
                || cell.flags.underline() != UnderlineStyle::None
                || cell.flags.strikethrough()
                || cell.flags.overline()
                || !cell.hyperlink_id.is_none()
        }) || self
            .underline_colors(row)
            .get(end..)
            .is_some_and(|colors| colors.iter().any(|color| *color != Color::Default))
            || self.row_annotations(row).is_some_and(|annotations| {
                annotations.texts().any(|(col, _)| col >= end)
                    || annotations.images().any(|(col, image, _)| {
                        col < self.cols && col + usize::from(image.columns()) > end
                    })
            })
        {
            return None;
        }
        Some(end)
    }

    pub(crate) fn copy_suffixes(&self) -> Option<Arc<[Option<usize>]>> {
        if self.copy_padding.is_empty() {
            return None;
        }
        let (first, endpoint) = (0..self.rows)
            .find_map(|row| self.synthetic_copy_suffix_start(row).map(|end| (row, end)))?;
        // Allocate only after proving presence. Resume classification after
        // the cached first hit, preserving the original Vec-to-Arc positive path.
        let mut suffixes = Vec::with_capacity(self.rows);
        suffixes.resize(first, None);
        suffixes.push(Some(endpoint));
        suffixes.extend((first + 1..self.rows).map(|row| self.synthetic_copy_suffix_start(row)));
        Some(suffixes.into())
    }

    fn clear_copy_padding(&mut self, row: usize, columns: Range<usize>) {
        if let Some(Some(padding)) = self.copy_padding.get_mut(row) {
            Arc::make_mut(padding).cells[columns].fill(false);
        }
    }

    fn shifted_copy_padding(
        &self,
        row: usize,
        columns: Range<usize>,
        count: usize,
        insert: bool,
    ) -> Option<Arc<CopyPadding>> {
        let mut padding = self.copy_padding.get(row)?.as_deref()?.clone();
        let count = count.min(columns.len());
        let (start, end) = (columns.start, columns.end);
        if insert {
            padding.cells.copy_within(start..end - count, start + count);
            padding.cells[start..start + count].fill(false);
        } else {
            padding.cells.copy_within(start + count..end, start);
            for col in end - count..end {
                padding.cells[col] = col >= padding.growth_start;
            }
        }
        Some(Arc::new(padding))
    }

    fn restore_copy_padding(&mut self, row: usize, padding: Option<Arc<CopyPadding>>) {
        if let Some(slot) = self.copy_padding.get_mut(row) {
            *slot = padding;
        }
    }

    // Record cells allocated to the right of physical rows retained by resize.
    pub(crate) fn certify_width_growth_padding(&mut self, old_cols: usize, rows: Range<usize>) {
        let rows = rows.start..rows.end.min(self.rows);
        if old_cols >= self.cols || rows.is_empty() {
            return;
        }
        self.copy_padding.resize(self.rows, None);
        for row in rows {
            let slot = self.copy_padding[row].get_or_insert_with(|| {
                Arc::new(CopyPadding {
                    growth_start: old_cols,
                    copy_floor: old_cols,
                    cells: vec![false; self.cols],
                })
            });
            let padding = Arc::make_mut(slot);
            padding.growth_start = padding.growth_start.min(old_cols);
            padding.copy_floor = padding.copy_floor.min(old_cols);
            padding.cells[old_cols..].fill(true);
        }
    }

    pub(crate) fn synthetic_margin_gap(&self, row: usize) -> Option<usize> {
        (self.row_wrapped[row] && matches!(self.margin_origin[row], MarginOrigin::WideGap))
            .then(|| self.cols - 1)
    }

    pub(crate) fn row_cells_mut(
        &mut self,
        row: usize,
        cols: std::ops::Range<usize>,
    ) -> &mut [TerminalCell] {
        self.take_fresh_copy_row(row);
        self.prepare_row_paint(row, cols.clone());
        let base = row * self.cols;
        &mut self.cells[base + cols.start..base + cols.end]
    }

    #[inline]
    fn prepare_row_paint(&mut self, row: usize, columns: Range<usize>) {
        self.extend_archive_content(row, columns.end);
        self.mark_row_changed(row);
        if columns.end == self.cols && !columns.is_empty() {
            self.margin_origin[row] = MarginOrigin::Unknown;
        }
        self.clear_copy_padding(row, columns);
    }

    // Ordinary writes can repair wide neighbors and update row sidecars.
    // Replaying from a clean suffix avoids depending on those old values.
    fn has_utf8_replay_geometry(&self, row: usize) -> bool {
        !self.row_wrapped[row]
            && self.fresh_copy_rows.get(row) != Some(&true)
            && self.copy_padding.get(row).is_none_or(Option::is_none)
            && self
                .resized_wrap_boundaries
                .get(row)
                .is_none_or(Option::is_none)
            && self.underline_colors.get(row).is_none_or(Option::is_none)
            && self.row_annotations(row).is_none()
    }

    pub(crate) fn known_default_row(&self, row: usize) -> bool {
        self.archive_content_ends.get(row) == Some(&0) && self.has_utf8_replay_geometry(row)
    }

    pub(crate) fn can_replay_utf8(&self, row: usize, col: usize) -> bool {
        col < self.cols && self.can_replay_utf8_span(row, col..self.cols)
    }

    pub(crate) fn can_replay_utf8_span(&self, row: usize, columns: Range<usize>) -> bool {
        // The tracked archive end is an upper bound on nondefault cells.
        columns.end <= self.cols
            && self.has_utf8_replay_geometry(row)
            && (self
                .archive_content_ends
                .get(row)
                .is_some_and(|&end| columns.start >= end)
                || self[row][columns]
                    .iter()
                    .all(|cell| *cell == TerminalCell::default()))
    }

    /// An exact text replay replaces every cell of the span. Erase colors
    /// on otherwise untouched blanks cannot survive inside that span.
    pub(crate) fn can_replay_over_blanks(&self, row: usize, columns: Range<usize>) -> bool {
        columns.end <= self.cols
            && self.has_utf8_replay_geometry(row)
            && (self
                .archive_content_ends
                .get(row)
                .is_some_and(|&end| end <= columns.start)
                || self[row][columns].iter().all(|cell| {
                    cell.character == ' ' && cell.flags.0 == 0 && cell.hyperlink_id.is_none()
                }))
    }

    pub(crate) fn archive_token() -> Option<[u8; 8]> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        // Exhaustion falls back to full validation.
        next_archive_shape(&NEXT).map(u64::to_le_bytes)
    }

    pub(crate) fn replay_utf8(&mut self, row: usize, col: usize, paint: ReplayedRow<'_>) {
        self.paint_replay::<false>(row, col, paint);
    }

    fn paint_replay<const FRESH: bool>(&mut self, row: usize, col: usize, paint: ReplayedRow<'_>) {
        let ReplayedRow {
            cells,
            annotations,
            id: identity,
            patch,
        } = paint;
        let target = self.row_cells_mut(row, col..col + cells.len());
        target.copy_from_slice(cells);
        if let Some((at, digits)) = patch {
            for (cell, &digit) in target[at..at + digits.len()].iter_mut().zip(digits) {
                debug_assert!(cell.character.is_ascii_digit() && digit.is_ascii_digit());
                cell.character = char::from(digit);
            }
        }
        if let Some(id) = identity.filter(|_| {
            col == 0 && (FRESH || self.archive_content_ends.get(row) == Some(&cells.len()))
        }) {
            self.archive_certificates.resize(self.rows, None);
            self.archive_certificates[row] = Some(match patch {
                None => ArchiveCertificate::Replay(id),
                Some((at, digits)) => ArchiveCertificate::Number(id, at as u16, digits.len() as u8),
            });
        }
        if let Some(annotations) = annotations {
            if self.annotations.len() != self.rows {
                self.annotations.resize_with(self.rows, || None);
            }
            self.annotations[row] = Some(annotations.for_repeated_row());
        }
    }

    /// Write printable ASCII to a physical row span. Hosts handle cursor
    /// movement, wraps and their own effects before and after this write.
    ///
    /// The caller provides a valid row and a span that fits within it.
    #[inline]
    pub fn overwrite_ascii(
        &mut self,
        row: usize,
        col: usize,
        bytes: &[u8],
        rendition: TerminalCell,
        blank: TerminalCell,
        policy: AsciiOverwritePolicy,
    ) {
        self.overwrite_ascii_changed(row, col, bytes, rendition, blank, policy);
    }

    #[inline]
    pub(crate) fn overwrite_ascii_changed(
        &mut self,
        row: usize,
        col: usize,
        bytes: &[u8],
        rendition: TerminalCell,
        blank: TerminalCell,
        policy: AsciiOverwritePolicy,
    ) -> Range<usize> {
        if policy == AsciiOverwritePolicy::SharedScreen
            && self
                .archive_certificates
                .get(row)
                .is_some_and(|certificate| {
                    certificate
                        .and_then(ArchiveCertificate::prefix)
                        .is_some_and(|prefix| prefix.span_count != 0)
                })
        {
            return self.overwrite_ascii_styled(row, col, bytes, rendition, blank);
        }
        self.overwrite_ascii_inner::<false>(row, col, bytes, rendition, blank, policy)
    }

    pub(crate) fn admits_certified_palette_line(&self, row: usize) -> bool {
        self.archive_content_ends.get(row).map_or_else(
            || self[row].iter().all(|cell| *cell == TerminalCell::DEFAULT),
            |&end| end == 0,
        ) && self.fresh_copy_rows.get(row) != Some(&true)
            && !self.has_print_checkpoint_metadata(row)
            && self.underline_colors.get(row).is_none_or(Option::is_none)
            && self
                .resized_wrap_boundaries
                .get(row)
                .is_none_or(Option::is_none)
    }

    pub(crate) fn write_certified_palette_line(
        &mut self,
        row: usize,
        input: &[u8],
        spans: &[PaletteSpan],
        end: usize,
        erased: bool,
        archive: bool,
    ) {
        debug_assert!(self.admits_certified_palette_line(row) && end <= 128 && end < self.cols);
        if erased {
            // EL0 always breaks both wrap relationships and touches the
            // rightmost cell, even when the erased suffix was already blank.
            self.break_hosted_wrap(row);
            self.margin_origin[row] = MarginOrigin::Unknown;
        }
        self.record_resized_wrap_rewrite(row, 0..end);
        self.prepare_row_paint(row, 0..end);
        self.paint_palette_prefix(row, input, spans, end, archive);
    }

    // Metadata has already been updated by a foreground write or by the
    // full-screen scroll that allocated the replacement row.
    // Tracking the previous suffix for clearing does not require an archive
    // proof. A capture after history is reenabled can scan the cells.
    #[inline]
    fn paint_palette_prefix(
        &mut self,
        row: usize,
        input: &[u8],
        spans: &[PaletteSpan],
        width: usize,
        archive: bool,
    ) {
        if archive {
            self.paint_palette_cells::<true>(row, input, spans, width);
        } else {
            self.paint_palette_cells::<false>(row, input, spans, width);
        }
    }
    fn paint_palette_cells<const ARCHIVE: bool>(
        &mut self,
        row: usize,
        input: &[u8],
        spans: &[PaletteSpan],
        end: usize,
    ) {
        let offset = self.cells.physical_offset(row * self.cols);
        // Resolve a recycled physical row once for the entire attribute run.
        let cells = &mut self.cells.storage[offset..offset + end];
        let mut column = 0;
        let mut span_count = 0;
        let mut records = [[0; 2]; foreground_runs::MAX_RUNS];
        let mut previous = u8::MAX;
        let mut certify = ARCHIVE && spans.len() <= records.len();
        let mut narrow_utf8 = false;
        let space_bit = if self.track_printed_spaces {
            PRINTED_SPACE_BIT
        } else {
            TAB_PADDING_BIT
        };
        for span in spans {
            let start = usize::from(span.start);
            let bytes = &input[start..start + usize::from(span.length)];
            let pen = span.pen.cell();
            let next = if !bytes[0].is_ascii() {
                let target = &mut cells[column..];
                let width = Self::write_palette_graphics(target, bytes, pen, space_bit);
                // Only three-byte spans can contain a wide Han glyph.
                // Preserve independent continuation cells in that case.
                narrow_utf8 = spans[0].pen.record() != 0;
                certify &= narrow_utf8 && (bytes[0] < 0xe0 || width * 3 == bytes.len());
                column + width
            } else {
                let next = column + bytes.len();
                let target = &mut cells[column..next];
                if bytes.len() < 16 {
                    // The certified pen supplies all attributes except the drawn-space marker.
                    debug_assert!(!pen.flags.wide() && !pen.flags.wide_continuation());
                    debug_assert!(pen.flags.0 & (PRINTED_SPACE_BIT | TAB_PADDING_BIT) == 0);
                    for (cell, &byte) in target.iter_mut().zip(bytes) {
                        *cell = TerminalCell {
                            character: char::from(byte),
                            flags: StyleFlags(pen.flags.0 | (u16::from(byte == b' ') * space_bit)),
                            ..pen
                        };
                    }
                } else {
                    Self::write_ascii_cells::<false>(
                        target,
                        bytes,
                        pen,
                        self.track_printed_spaces,
                        char::from,
                    );
                }
                next
            };
            if certify {
                // Certified spans use named foregrounds and a default background.
                let key = span.pen.0;
                span_count += usize::from(key != previous);
                let packed = span.pen.record();
                debug_assert_eq!(
                    Some(packed),
                    compact_ascii_spans::foreground_record(&pen, pen.flags, false)
                );
                records[span_count - 1] = ((next - 1) as u16 | packed).to_le_bytes();
                previous = key;
            }
            column = next;
        }
        debug_assert_eq!(column, end);
        if certify && span_count != 0 && !self.archive_content_ends.is_empty() {
            if self.archive_certificates.is_empty() {
                self.archive_certificates.resize(self.rows, None);
            }
            self.archive_certificates[row] = Some(ArchiveCertificate::Prefix(ArchivePrefix {
                narrow_utf8,
                text_len: end as u16,
                space_flags: u8::from(self.track_printed_spaces) * ARCHIVE_PRINTED_SPACES,
                span_count: span_count as u8,
                records,
            }));
        }
    }

    fn write_palette_graphics(
        target: &mut [TerminalCell],
        bytes: &[u8],
        pen: TerminalCell,
        space_bit: u16,
    ) -> usize {
        if bytes[0] < 0xe0 {
            let mut rest = bytes;
            let mut count = 0;
            while let Some(&lead) = rest.first() {
                let ch = if lead.is_ascii() {
                    char::from(lead)
                } else {
                    crate::graphemes::palette_pair(rest).expect("preflighted pair")
                };
                target[count] = TerminalCell {
                    character: ch,
                    flags: StyleFlags(pen.flags.0 | (u16::from(lead == b' ') * space_bit)),
                    ..pen
                };
                count += 1;
                rest = &rest[ch.len_utf8()..];
            }
            return count;
        }
        let mut column = 0;
        for triple in bytes.chunks_exact(3) {
            let (character, width) =
                crate::graphemes::palette_graphic(triple).expect("preflighted fixed-width glyph");
            let mut lead = TerminalCell { character, ..pen };
            if width == 2 {
                lead.flags.set_wide(true);
                let mut continuation = TerminalCell {
                    foreground: pen.foreground,
                    ..TerminalCell::DEFAULT
                };
                continuation.flags.set_wide_continuation(true);
                continuation.flags.set_protected(pen.flags.protected());
                target[column + 1] = continuation;
            }
            target[column] = lead;
            column += width;
        }
        column
    }

    pub(crate) const MAX_PALETTE_SCROLL: usize = 32;
    pub(crate) const MAX_SIMILAR_SCROLL: usize = 32;

    /// Shift the full grid and paint the recycled rows in output order.
    pub(crate) fn scroll_certified_palette_rows<'a>(
        &mut self,
        archive: bool,
        lines: impl ExactSizeIterator<Item = (&'a [u8], &'a [PaletteSpan], usize, bool)>,
        allocate_id: impl FnMut() -> RawRowId,
    ) {
        self.scroll_printed_rows::<_, { Self::MAX_PALETTE_SCROLL }>(
            lines,
            TerminalCell::DEFAULT,
            allocate_id,
            |grid, row, (input, spans, width, erased)| {
                // The shift has already reset the wraps, sidecars and
                // certificates and recorded damage. EL0 still touched the margin.
                if erased {
                    grid.margin_origin[row] = MarginOrigin::Unknown;
                }
                grid.paint_palette_prefix(row, input, spans, width, archive);
                width
            },
        );
    }

    /// In-place screen refreshes preserve the untouched suffix and never
    /// import metadata from a neighboring line. Require compatible existing
    /// annotations and no wide pair spanning the end of the overwrite.
    pub(crate) fn can_refresh_prefix(&self, source: usize, row: usize, width: usize) -> bool {
        width < self.cols
            && !self.row_wrapped[row]
            && self.fresh_copy_rows.get(row) != Some(&true)
            && self.copy_padding.get(row).is_none_or(Option::is_none)
            && self
                .resized_wrap_boundaries
                .get(row)
                .is_none_or(Option::is_none)
            && self.underline_colors.get(row).is_none_or(Option::is_none)
            && !self[row][width].flags.wide_continuation()
            && match (self.row_annotations(source), self.row_annotations(row)) {
                (None, None) => true,
                (Some(a), Some(b)) => {
                    a.end() <= width && a == b && a.retained_bytes() == b.retained_bytes()
                }
                _ => false,
            }
    }

    pub(crate) fn refresh_prefixes<'a>(
        &mut self,
        source: usize,
        width: usize,
        edits: impl Iterator<Item = &'a [u8]>,
    ) {
        let from = self.cells.physical_offset(source * self.cols);
        for (row, changes) in (source + 1..).zip(edits) {
            debug_assert!(self.can_refresh_prefix(source, row, width));
            debug_assert!(changes.len() < width && changes.iter().all(u8::is_ascii_digit));
            self.prepare_row_paint(row, 0..width);
            let to = self.cells.physical_offset(row * self.cols);
            self.cells.storage.copy_within(from..from + width, to);
            let cells = &mut self.cells.storage[to..to + width];
            for (cell, &byte) in cells.iter_mut().zip(changes) {
                cell.character = char::from(byte);
            }
        }
    }

    /// A run of complete lines with the same geometry and rendition. The
    /// original stays visible, so copy directly from its physical row.
    /// Edits are prevalidated ASCII bytes or single BMP scalar values.
    pub(crate) fn scroll_similar_rows<'a, C: Copy + Into<u32> + 'a>(
        &mut self,
        width: usize,
        certify: bool,
        lines: impl ExactSizeIterator<Item = &'a [(u8, C)]>,
        allocate_id: impl FnMut() -> RawRowId,
    ) {
        // One bit per pair covers the whole 128-column template. Wider
        // inputs, if supplied, can still scroll without a certificate.
        if certify && width <= u64::BITS as usize * 2 {
            self.scroll_similar_rows_impl::<true, _>(width, lines, allocate_id);
        } else {
            self.scroll_similar_rows_impl::<false, _>(width, lines, allocate_id);
        }
    }

    fn scroll_similar_rows_impl<'a, const CERTIFY: bool, C: Copy + Into<u32> + 'a>(
        &mut self,
        width: usize,
        lines: impl ExactSizeIterator<Item = &'a [(u8, C)]>,
        allocate_id: impl FnMut() -> RawRowId,
    ) {
        let source = self.rows - lines.len() - 2;
        if CERTIFY {
            self.archive_certificates.resize(self.rows, None);
        }
        if CERTIFY
            && !matches!(
                self.archive_certificates[self.rows - 1],
                Some(ArchiveCertificate::Similar(..))
            )
        {
            self.archive_certificates[self.rows - 1] =
                Self::archive_token().map(|id| ArchiveCertificate::Similar(id, [0; 8]));
        }
        self.scroll_printed_rows::<_, { Self::MAX_SIMILAR_SCROLL }>(
            lines,
            TerminalCell::DEFAULT,
            allocate_id,
            |grid, row, changes| {
                let src = grid.cells.physical_offset(source * grid.cols);
                let dst = grid.cells.physical_offset(row * grid.cols);
                grid.cells.storage.copy_within(src..src + width, dst);
                let target = &mut grid.cells.storage[dst..dst + width];
                let mut touched = 0u64;
                for &(column, glyph) in changes {
                    target[usize::from(column)].character =
                        char::from_u32(glyph.into()).expect("validated scalar");
                    if CERTIFY {
                        touched |= 1u64 << (column / 2);
                    }
                }
                if CERTIFY {
                    if let Some(ArchiveCertificate::Similar(id, earlier)) =
                        grid.archive_certificates[source]
                    {
                        grid.archive_certificates[row] = Some(ArchiveCertificate::Similar(
                            id,
                            (u64::from_le_bytes(earlier) | touched).to_le_bytes(),
                        ));
                    }
                }
                if !grid.annotations.is_empty() {
                    grid.annotations[row] = grid.annotations[source]
                        .as_ref()
                        .map(RowAnnotations::for_repeated_row);
                }
                width
            },
        );
    }

    pub(crate) fn scroll_replayed_rows<'a>(
        &mut self,
        lines: impl ExactSizeIterator<Item = ReplayedLine<'a>>,
        blank: TerminalCell,
        allocate_id: impl FnMut() -> RawRowId,
    ) {
        self.scroll_printed_rows::<_, { Self::MAX_PALETTE_SCROLL }>(
            lines,
            blank,
            allocate_id,
            Self::paint_replayed_line,
        );
    }

    #[inline]
    fn paint_replayed_line(&mut self, row: usize, line: ReplayedLine<'_>) -> usize {
        match line {
            ReplayedLine::Ascii(bytes) => {
                self.paint_plain_line(row, bytes);
                bytes.len()
            }
            ReplayedLine::Cached(paint) => {
                let len = paint.cells.len();
                self.paint_replay::<true>(row, 0, paint);
                len
            }
        }
    }

    fn scroll_printed_rows<T, const MAX: usize>(
        &mut self,
        lines: impl ExactSizeIterator<Item = T>,
        blank: TerminalCell,
        allocate_id: impl FnMut() -> RawRowId,
        mut paint: impl FnMut(&mut Self, usize, T) -> usize,
    ) {
        let count = lines.len() + 1;
        debug_assert!((2..self.rows).contains(&count) && count <= MAX);
        let mut old_ends = [self.cols; MAX];
        // A history-free grid can start tracking its recycled suffixes here.
        // Its existing rows are still conservatively treated as full width.
        self.track_archive_content_ends(true, false);
        let default = blank == TerminalCell::DEFAULT;
        // Prepare a nondefault erase rendition once for the whole shift.
        let colored;
        let fill = if default {
            old_ends[..count].copy_from_slice(&self.archive_content_ends[..count]);
            &BLANK_CELLS
        } else {
            colored = CellTemplate([blank; 128]);
            &colored
        };
        self.shift_rows_impl::<true>(
            RegionDirection::Up,
            0..=self.rows - 1,
            count,
            blank,
            RegionWrapPolicy::MoveWithRows,
            allocate_id,
        );
        self.record_batched_line_shifts(count);
        let mut lines = lines;
        for (row, old_end) in (self.rows - count..self.rows).zip(old_ends) {
            let width = lines.next().map_or(0, |line| paint(self, row, line));
            // With a nondefault erase color every cell after the paint
            // must be filled and the full line remains significant.
            self.archive_content_ends[row] = if default { width } else { self.cols };
            if width < old_end {
                let offset = self.cells.physical_offset(row * self.cols);
                fill.paint(&mut self.cells.storage[offset + width..offset + old_end]);
            }
        }
    }

    pub(crate) fn overwrite_palette_ascii(
        &mut self,
        row: usize,
        col: usize,
        bytes: &[u8],
        rendition: TerminalCell,
        blank: TerminalCell,
    ) {
        if self.archive_content_ends.is_empty() {
            self.overwrite_ascii_inner::<false>(
                row,
                col,
                bytes,
                rendition,
                blank,
                AsciiOverwritePolicy::SharedScreen,
            );
        } else {
            self.overwrite_ascii_styled(row, col, bytes, rendition, blank);
        }
    }

    #[inline(never)]
    fn overwrite_ascii_styled(
        &mut self,
        row: usize,
        col: usize,
        bytes: &[u8],
        rendition: TerminalCell,
        blank: TerminalCell,
    ) -> Range<usize> {
        let styled = if bytes.is_empty() {
            None
        } else {
            self.extend_styled_ascii_certificate(row, col, bytes, &rendition)
        };
        let changed = self.overwrite_ascii_inner::<false>(
            row,
            col,
            bytes,
            rendition,
            blank,
            AsciiOverwritePolicy::SharedScreen,
        );
        if let Some(certificate) = styled {
            if changed.start == col && changed.end == col + bytes.len() {
                // Painting cleared the previous certificate. Restore the proof
                // only for an append that needed no neighbor repair.
                if self.archive_certificates.is_empty() {
                    self.archive_certificates.resize(self.rows, None);
                }
                self.archive_certificates[row] = Some(certificate);
            }
        }
        changed
    }

    #[inline]
    pub(crate) fn overwrite_ascii_repaint(
        &mut self,
        row: usize,
        bytes: &[u8],
        rendition: TerminalCell,
        blank: TerminalCell,
    ) {
        self.overwrite_ascii_inner::<true>(
            row,
            0,
            bytes,
            rendition,
            blank,
            AsciiOverwritePolicy::SharedScreen,
        );
    }

    #[inline(never)]
    fn extend_styled_ascii_certificate(
        &self,
        row: usize,
        col: usize,
        bytes: &[u8],
        rendition: &TerminalCell,
    ) -> Option<ArchiveCertificate> {
        let end = col.checked_add(bytes.len())?;
        // Extending the recorded content bound leaves the untouched suffix default.
        // A zero bound lets a palette write seed a new certificate.
        if end > 128
            || self.archive_content_ends.is_empty()
            || !compact_ascii_spans::named_pen(rendition)
            || rendition.flags.0 & (PRINTED_SPACE_BIT | TAB_PADDING_BIT) != 0
            || rendition.flags.wide()
            || rendition.flags.wide_continuation()
            || crate::parser::printable_ascii_prefix(bytes) != bytes.len()
        {
            return None;
        }
        let space_flags = u8::from(self.track_printed_spaces) * ARCHIVE_PRINTED_SPACES;
        let mut certificate = if col == 0 {
            if self.archive_content_ends.get(row).copied() != Some(0)
                || (rendition.foreground == Color::Default
                    && rendition.background == Color::Default)
            {
                return None;
            }
            ArchivePrefix {
                narrow_utf8: false,
                text_len: 0,
                space_flags,
                span_count: 0,
                records: [[0; 2]; 8],
            }
        } else {
            let mut previous = self
                .archive_certificates
                .get(row)
                .copied()
                .flatten()?
                .prefix()?;
            if previous.narrow_utf8
                || previous.span_count == 0
                || usize::from(previous.text_len) != col
                || previous.space_flags != space_flags
            {
                return None;
            }
            // A certified row ends in its current pen. The space bits do
            // not participate in the pen comparison.
            let cell = self.get(row, col - 1);
            if cell.foreground.tag() == rendition.foreground.tag()
                && cell.background.tag() == rendition.background.tag()
                && (cell.flags.0 ^ rendition.flags.0) & !(PRINTED_SPACE_BIT | TAB_PADDING_BIT) == 0
            {
                previous.span_count -= 1;
            }
            previous
        };
        let span = certificate
            .records
            .get_mut(usize::from(certificate.span_count))?;
        *span = (compact_ascii_spans::foreground_record(rendition, rendition.flags, false)?
            | (end - 1) as u16)
            .to_le_bytes();
        certificate.span_count += 1;
        certificate.text_len = end as u16;
        Some(ArchiveCertificate::Prefix(certificate))
    }

    /// A complete default prefix was already painted at column zero.
    /// Reuse it only if no wide, resize or annotation repair is required.
    #[inline]
    pub(crate) fn repaint_default_ascii(&mut self, row: usize, input: &[u8]) -> Option<usize> {
        // An exact match against previously painted printable bytes proves
        // the entire prefix in one pass. Check the hard break separately so
        // a partial, shorter or extended line still uses the regular parser.
        let len = usize::from(self.ascii_repaints.slots.get(row)?.len);
        if len < 32
            || !input.get(len..)?.starts_with(b"\r\n")
            || !self.ascii_repaints.matches(
                &self.cells.storage.text,
                row,
                &input[..len],
                self.track_printed_spaces,
            )
            || !self.has_utf8_replay_geometry(row)
        {
            return None;
        }
        self.record_ascii_repaint(row, len);
        Some(len)
    }

    #[inline]
    fn record_ascii_repaint(&mut self, row: usize, len: usize) {
        // The exact hit and clean geometry prove the cells and sidecars
        // are unchanged. Maintain the publication and archive bookkeeping
        // without overwriting any earlier, real damage to this row.
        debug_assert!(self.has_utf8_replay_geometry(row));
        self.last_row_change = self.capture_revision;
        self.extend_archive_content(row, len);
        if len == self.cols {
            self.margin_origin[row] = MarginOrigin::Unknown;
        }
        if let Some(certificate) = self.archive_certificates.get_mut(row) {
            *certificate = None;
        }
        self.ascii_repaints.restore_prefix(row, len);
    }

    #[inline]
    fn overwrite_ascii_inner<const REPAINT: bool>(
        &mut self,
        row: usize,
        col: usize,
        bytes: &[u8],
        rendition: TerminalCell,
        blank: TerminalCell,
        policy: AsciiOverwritePolicy,
    ) -> Range<usize> {
        if bytes.is_empty() {
            return col..col;
        }
        assert!(row < self.rows && bytes.len() <= self.cols.saturating_sub(col));
        let track_spaces = self.track_printed_spaces;
        debug_assert!(bytes.iter().all(|byte| (0x20..=0x7e).contains(byte)));
        let cacheable = REPAINT
            && rendition == TerminalCell::default()
            && bytes.len() >= 32
            && AsciiRepaints::fits(self.rows, bytes.len());
        let hit = cacheable
            && self
                .ascii_repaints
                .matches(&self.cells.storage.text, row, bytes, track_spaces);
        // The complete footprint is already known to consist of narrow
        // default cells. Preserve the normal damage and margin transitions
        // without borrowing a mutable cell slice or copying the prefix.
        if hit && self.has_utf8_replay_geometry(row) {
            debug_assert_eq!(col, 0);
            self.record_ascii_repaint(row, bytes.len());
            return 0..bytes.len();
        }
        // The edge check limits recording to plausible repaints. A hit always
        // requires previously painted bytes and an exact comparison.
        let observe = cacheable
            && (hit
                || (self.get(row, col).character == char::from(bytes[0])
                    && self.get(row, col + bytes.len() - 1).character
                        == char::from(bytes[bytes.len() - 1])));
        // A hit still needs the normal write's damage and sidecar updates.
        let (target, changed, fresh) =
            self.narrow_overwrite_cells(row, col..col + bytes.len(), blank, policy);
        if !hit {
            Self::write_ascii_cells::<false>(target, bytes, rendition, track_spaces, char::from);
        }
        if observe {
            if self.ascii_repaints.slots.len() != self.rows {
                self.ascii_repaints =
                    AsciiRepaints::new(&mut self.cells.storage.text, self.rows, self.cols);
            }
            self.ascii_repaints.remember_prefix(
                &mut self.cells.storage.text,
                row,
                bytes,
                track_spaces,
                hit,
            );
        }
        if fresh {
            self.restore_fresh_copy_row(row, true);
        }
        changed
    }

    /// Write printable bytes mapped to single-column graphics. The supported
    /// character sets preserve spaces as well as the number of columns.
    pub(crate) fn overwrite_mapped_ascii(
        &mut self,
        row: usize,
        col: usize,
        bytes: &[u8],
        rendition: TerminalCell,
        blank: TerminalCell,
        map: impl Fn(u8) -> char,
    ) -> Range<usize> {
        let track_spaces = self.track_printed_spaces;
        let (target, changed, fresh) = self.narrow_overwrite_cells(
            row,
            col..col + bytes.len(),
            blank,
            AsciiOverwritePolicy::SharedScreen,
        );
        Self::write_ascii_cells::<true>(target, bytes, rendition, track_spaces, map);
        if fresh {
            self.restore_fresh_copy_row(row, true);
        }
        changed
    }

    #[inline]
    fn narrow_overwrite_cells(
        &mut self,
        row: usize,
        columns: Range<usize>,
        blank: TerminalCell,
        policy: AsciiOverwritePolicy,
    ) -> (&mut [TerminalCell], Range<usize>, bool) {
        debug_assert!(row < self.rows && columns.end <= self.cols);
        let offset = self.cells.physical_offset(row * self.cols);
        let changed = if columns.is_empty() {
            columns.clone()
        } else {
            self.expand_physical_span(offset, columns.clone())
        };
        let fresh = if self.fresh_copy_rows.get(row) == Some(&true) {
            if changed != columns {
                self.materialize_fresh_copy_row(row);
            }
            self.take_fresh_copy_row(row)
        } else {
            false
        };
        self.record_resized_wrap_rewrite(row, columns.clone());
        let target = match policy {
            AsciiOverwritePolicy::SharedScreen => {
                if changed.start < columns.start {
                    *self.get_mut(row, changed.start) = blank;
                }
                if changed.end > columns.end {
                    *self.get_mut(row, columns.end) = blank;
                }
                self.erase_annotations(row, columns.clone());
                self.prepare_row_paint(row, columns.clone());
                &mut self.cells.storage[offset + columns.start..offset + columns.end]
            }
            AsciiOverwritePolicy::FrostLegacy => {
                let (col, end) = (columns.start, columns.end);
                if col > 0 && self.get(row, col).flags.wide_continuation() {
                    *self.get_mut(row, col - 1) = blank;
                }
                if end < self.cols && self.get(row, end - 1).flags.wide() {
                    *self.get_mut(row, end) = blank;
                }
                // Preserve a virgin edge before the next wrap when this
                // legacy prefix write has no row decoration to discard.
                let dropped_underline = self
                    .underline_colors
                    .get_mut(row)
                    .and_then(Option::take)
                    .is_some();
                let dropped_annotations = self
                    .annotations
                    .get_mut(row)
                    .and_then(Option::take)
                    .is_some();
                if dropped_underline
                    || dropped_annotations
                    || !matches!(self.margin_origin[row], MarginOrigin::VirginDefault)
                {
                    self.margin_origin[row] = MarginOrigin::Unknown;
                }
                self.row_cells_mut(row, col..end)
            }
        };
        (target, changed, fresh)
    }

    #[inline]
    fn write_default_ascii<const CHECK_SPACES: bool>(
        target: &mut [TerminalCell],
        bytes: &[u8],
        track_spaces: bool,
    ) -> bool {
        const fn default_ascii_cells(space_flag: u16) -> [TerminalCell; 256] {
            let mut cells = [TerminalCell {
                character: ' ',
                foreground: Color::Default,
                background: Color::Default,
                flags: StyleFlags(0),
                hyperlink_id: HyperlinkId::NONE,
            }; 256];
            let mut index = 0;
            while index < cells.len() {
                cells[index].character = index as u8 as char;
                index += 1;
            }
            cells[b' ' as usize].flags = StyleFlags(space_flag);
            cells
        }

        static TRACKED: CellTemplate<256> = CellTemplate(default_ascii_cells(PRINTED_SPACE_BIT));
        static UNTRACKED: CellTemplate<256> = CellTemplate(default_ascii_cells(TAB_PADDING_BIT));
        let cells = if track_spaces {
            &TRACKED.0
        } else {
            &UNTRACKED.0
        };
        #[cfg(target_arch = "x86_64")]
        if bytes.len() >= 16 && std::is_x86_feature_detected!("avx2") {
            let flags = if track_spaces {
                PRINTED_SPACE_BIT
            } else {
                TAB_PADDING_BIT
            };
            // SAFETY: The dispatch checked AVX2.
            return unsafe {
                ascii_avx2::write_default_cells::<CHECK_SPACES>(target, bytes, flags, cells)
            };
        }
        // Copy each complete default cell, including its space provenance.
        for (target, &byte) in target.iter_mut().zip(bytes) {
            *target = cells[usize::from(byte)];
        }
        CHECK_SPACES && bytes.contains(&b' ')
    }

    #[inline]
    fn write_ascii_cells<const MAPPED: bool>(
        target: &mut [TerminalCell],
        bytes: &[u8],
        mut rendition: TerminalCell,
        track_spaces: bool,
        map: impl Fn(u8) -> char,
    ) {
        rendition.flags.set_wide(false);
        rendition.flags.set_wide_continuation(false);
        let space_cell = || {
            let mut space = rendition;
            space.character = ' ';
            if track_spaces {
                space.flags.set_printed_space(true);
            } else if !space.flags.printed_space() {
                space.flags.mark_untracked_drawn_space();
            }
            space
        };
        if bytes.first() == Some(&b' ') {
            let mut chunks = bytes.chunks_exact(8);
            if chunks.by_ref().all(|chunk| chunk == b"        ")
                && chunks.remainder().iter().all(|&byte| byte == b' ')
            {
                target.fill(space_cell());
                return;
            }
        }
        if !MAPPED
            && rendition.flags.0 == 0
            && rendition.foreground == Color::Default
            && rendition.background == Color::Default
            && rendition.hyperlink_id == HyperlinkId::NONE
        {
            Self::write_default_ascii::<false>(target, bytes, track_spaces);
            return;
        }
        #[cfg(target_arch = "x86_64")]
        if !MAPPED && bytes.len() >= 16 && std::is_x86_feature_detected!("avx2") {
            let space_flags = space_cell().flags;
            if track_spaces {
                rendition.flags.set_printed_space(false);
            }
            // SAFETY: AVX2 was checked and the only changed bits mark spaces.
            unsafe { ascii_avx2::write_styled_cells(target, bytes, rendition, space_flags) };
            return;
        }
        if track_spaces || bytes.contains(&b' ') {
            let space = space_cell();
            if track_spaces {
                rendition.flags.set_printed_space(false);
            }
            if MAPPED {
                for (cell, &byte) in target.iter_mut().zip(bytes) {
                    if byte == b' ' {
                        *cell = space;
                    } else {
                        rendition.character = map(byte);
                        *cell = rendition;
                    }
                }
            } else {
                // Apply the space flags in the same write as the character.
                let space_flags = rendition.flags.0 ^ space.flags.0;
                for (cell, &byte) in target.iter_mut().zip(bytes) {
                    *cell = TerminalCell {
                        character: map(byte),
                        flags: StyleFlags(
                            rendition.flags.0 ^ (space_flags * u16::from(byte == b' ')),
                        ),
                        ..rendition
                    };
                }
            }
        } else {
            for (cell, &byte) in target.iter_mut().zip(bytes) {
                rendition.character = map(byte);
                *cell = rendition;
            }
        }
    }

    /// Fill a valid span with the same single-column graphic and rendition.
    pub(crate) fn overwrite_repeated_narrow(
        &mut self,
        row: usize,
        columns: Range<usize>,
        mut rendition: TerminalCell,
        blank: TerminalCell,
    ) -> Range<usize> {
        self.mark_drawn_space(rendition.character, &mut rendition.flags);
        rendition.flags.set_wide(false);
        rendition.flags.set_wide_continuation(false);
        let (target, changed, fresh) =
            self.narrow_overwrite_cells(row, columns, blank, AsciiOverwritePolicy::SharedScreen);
        target.fill(rendition);
        if fresh {
            self.restore_fresh_copy_row(row, true);
        }
        changed
    }

    #[inline]
    fn mark_drawn_space(&self, character: char, flags: &mut StyleFlags) {
        if self.track_printed_spaces {
            flags.set_printed_space(character == ' ');
        } else if character == ' ' && !flags.printed_space() {
            flags.mark_untracked_drawn_space();
        }
    }

    /// Replace a glyph at a valid row and column. The caller has already
    /// resolved wrapping and any insert-mode shift.
    ///
    /// The full display width determines which old pairs need edge repair.
    /// A width of two writes a lead and a continuation if it fits. Other
    /// positive widths write only the lead, preserving the host's width policy.
    pub fn overwrite_graphic(
        &mut self,
        row: usize,
        col: usize,
        width: usize,
        rendition: TerminalCell,
        blank: TerminalCell,
        protection: WideContinuationProtection,
    ) {
        self.overwrite_graphic_with(row, col, width, rendition, blank, |grid, changed| {
            if !grid.annotations.is_empty() {
                grid.erase_annotations(row, changed);
            }
            (protection, ())
        });
    }

    // Commit a checked replacement or the appendable prefix of a new run.
    pub(crate) fn try_overwrite_emoji_spaces(
        &mut self,
        row: usize,
        col: usize,
        characters: impl ExactSizeIterator<Item = char>,
        replacement: Option<EmojiReplacement>,
        rendition: TerminalCell,
        blank: TerminalCell,
    ) -> usize {
        let end = col + 3 * characters.len();
        // The ordinary writes repair split wide pairs and maintain the
        // existing copy and underline sidecars. Fuse only clear spans.
        if end >= self.cols
            || self.fresh_copy_rows.get(row) == Some(&true)
            || self.copy_padding.get(row).is_some_and(Option::is_some)
            || self
                .resized_wrap_boundaries
                .get(row)
                .is_some_and(Option::is_some)
            || self.underline_colors.get(row).is_some_and(Option::is_some)
        {
            return 0;
        }
        let offset = self.cells.physical_offset(row * self.cols);
        let minimum = 2.min(characters.len());
        let repair = replacement.is_some_and(|plan| plan.shift == 2);
        let written = if let Some(plan) = replacement {
            // A shifted run can cover old wide pairs. When a new separator
            // displaces an old lead, its final partner lies beyond the run.
            let old_end = end + usize::from(repair);
            if old_end >= self.cols {
                return 0;
            }
            let old = &self.cells.storage[offset + col..offset + old_end];
            let shift = usize::from(plan.shift);
            let wide_or_tail =
                |cell: &TerminalCell| cell.flags.wide() || cell.flags.wide_continuation();
            if old[..shift].iter().any(wide_or_tail)
                || old[shift..].chunks(3).any(|cells| {
                    !cells[0].flags.wide()
                        || !cells[1].flags.wide_continuation()
                        || cells.get(2).is_some_and(wide_or_tail)
                })
            {
                return 0;
            }
            if repair {
                self.cells.storage[offset + end] = blank;
            }
            characters.len()
        } else if self
            .archive_content_ends
            .get(row)
            .is_some_and(|&bound| col >= bound)
        {
            characters.len()
        } else {
            self.cells.storage[offset + col..offset + end]
                .chunks_exact(3)
                .position(|cells| {
                    cells[0].flags.wide_continuation()
                        || cells[2].flags.wide()
                        || cells[2].flags.wide_continuation()
                })
                .unwrap_or(characters.len())
        };
        if written < minimum {
            return 0;
        }
        let end = col + 3 * written;
        debug_assert!(self
            .row_annotations(row)
            .is_none_or(|row| row.end() <= col || row.emoji_run(col, written) == replacement));
        self.extend_archive_content(row, end + usize::from(repair));
        self.mark_row_changed(row);
        let mut lead = rendition;
        lead.flags.set_wide(true);
        lead.flags.set_wide_continuation(false);
        let mut continuation = blank;
        continuation.flags.set_wide_continuation(true);
        continuation
            .flags
            .set_protected(rendition.flags.protected());
        continuation.hyperlink_id = rendition.hyperlink_id;
        let mut space = rendition;
        space.flags.set_wide(false);
        space.flags.set_wide_continuation(false);
        self.mark_drawn_space(' ', &mut space.flags);
        for (cells, character) in self.cells.storage[offset + col..offset + end]
            .chunks_exact_mut(3)
            .zip(characters)
        {
            lead.character = character;
            cells.copy_from_slice(&[lead, continuation, space]);
        }
        written
    }

    pub(crate) fn try_overwrite_wide_ascii<'a>(
        &mut self,
        row: usize,
        col: usize,
        runs: impl ExactSizeIterator<Item = (&'a [char], &'a [u8])>,
        width: usize,
        rendition: TerminalCell,
        blank: TerminalCell,
    ) -> bool {
        let end = col + width;
        if end >= self.cols
            || self.fresh_copy_rows.get(row) == Some(&true)
            || self.copy_padding.get(row).is_some_and(Option::is_some)
            || self
                .resized_wrap_boundaries
                .get(row)
                .is_some_and(Option::is_some)
            || self.underline_colors.get(row).is_some_and(Option::is_some)
            || self.row_annotations(row).is_some_and(|row| row.end() > col)
        {
            return false;
        }
        let offset = self.cells.physical_offset(row * self.cols);
        let target = &self.cells.storage[offset + col..offset + end];
        if target[0].flags.wide_continuation()
            || target
                .last()
                .is_some_and(|cell| cell.flags.wide() || cell.flags.wide_continuation())
        {
            return false;
        }
        self.extend_archive_content(row, end);
        self.mark_row_changed(row);
        let mut lead = rendition;
        lead.flags.set_wide(true);
        lead.flags.set_wide_continuation(false);
        let mut continuation = blank;
        continuation.flags.set_wide_continuation(true);
        continuation
            .flags
            .set_protected(rendition.flags.protected());
        continuation.hyperlink_id = rendition.hyperlink_id;
        // Decide once for a row of short default suffixes. Styled text
        // and single suffixes use the regular ASCII writer.
        let default_suffixes = runs.len() > 1
            && rendition.flags.0 == 0
            && rendition.foreground == Color::Default
            && rendition.background == Color::Default
            && rendition.hyperlink_id == HyperlinkId::NONE;
        let mut remaining = &mut self.cells.storage[offset + col..offset + end];
        for (glyphs, bytes) in runs {
            debug_assert!(!glyphs.is_empty() && !bytes.is_empty());
            let (wide, rest) = remaining.split_at_mut(2 * glyphs.len());
            for (pair, &ch) in wide.chunks_exact_mut(2).zip(glyphs) {
                lead.character = ch;
                pair.copy_from_slice(&[lead, continuation]);
            }
            let (suffix, rest) = rest.split_at_mut(bytes.len());
            if default_suffixes {
                Self::write_default_ascii::<false>(suffix, bytes, self.track_printed_spaces);
            } else {
                Self::write_ascii_cells::<false>(
                    suffix,
                    bytes,
                    rendition,
                    self.track_printed_spaces,
                    char::from,
                );
            }
            remaining = rest;
        }
        debug_assert!(remaining.is_empty());
        true
    }

    pub(crate) fn replace_painted_clusters<'a>(
        &mut self,
        row: usize,
        col: usize,
        plan: EmojiReplacement,
        texts: impl ExactSizeIterator<Item = &'a ClusterText> + Clone,
    ) {
        let slot = self.annotations[row]
            .as_mut()
            .expect("admitted annotation row");
        RowAnnotations::replace_emoji_run(slot, plan, col, texts);
    }

    pub(crate) fn can_write_marked_letters(
        &self,
        row: usize,
        cols: Range<usize>,
        bytes: usize,
    ) -> bool {
        self.row_annotations(row)
            .is_some_and(|line| line.can_insert_marked_run(cols.start, bytes))
            && self.fresh_copy_rows.get(row) != Some(&true)
            && self.copy_padding.get(row).is_none_or(Option::is_none)
            && self
                .resized_wrap_boundaries
                .get(row)
                .is_none_or(Option::is_none)
            && (self
                .archive_content_ends
                .get(row)
                .is_some_and(|&end| end <= cols.start)
                || self[row][cols]
                    .iter()
                    .all(|cell| !cell.flags.wide() && !cell.flags.wide_continuation()))
    }

    pub(crate) fn attach_marked_letters(
        &mut self,
        row: usize,
        cols: Range<usize>,
        clusters: impl ExactSizeIterator<Item = (usize, ClusterText)>,
    ) -> ClusterText {
        let slot = self.annotations[row]
            .as_mut()
            .expect("admitted annotation row");
        Arc::make_mut(slot).insert_marked_run(cols, clusters)
    }

    pub(crate) fn append_painted_clusters(
        &mut self,
        row: usize,
        col: usize,
        clusters: impl ExactSizeIterator<Item = ClusterText>,
    ) {
        self.retire_fresh_copy_origin(row);
        if self.annotations.len() != self.rows {
            self.annotations.resize_with(self.rows, || None);
        }
        let mut clusters = clusters.enumerate();
        let slot = &mut self.annotations[row];
        let line = if let Some(line) = slot {
            Arc::make_mut(line)
        } else {
            let (_, first) = clusters.next().expect("admitted cluster run");
            Arc::get_mut(slot.insert(RowAnnotations::with_text(col, first)))
                .expect("new annotation row")
        };
        // Reserve the preflighted run at once. SmallVec rounds up to the
        // same capacity that sequential pushes would reach.
        line.reserve_preflighted_texts(clusters.len());
        for (index, cluster) in clusters {
            line.append_preflighted_text(col + index * 3, cluster);
        }
    }

    pub(crate) fn overwrite_complete_cluster(
        &mut self,
        row: usize,
        col: usize,
        rendition: TerminalCell,
        blank: TerminalCell,
        text: &ClusterText,
    ) -> Option<TextWrite> {
        self.overwrite_graphic_with(row, col, 2, rendition, blank, |grid, changed| {
            let write = grid.annotations.get_mut(row).map_or_else(
                || Some(TextWrite::first(text.len())),
                |slot| RowAnnotations::overwrite_or_plan_text(slot, changed, col, text),
            );
            (WideContinuationProtection::FromLead, write)
        })
    }

    #[inline]
    fn overwrite_graphic_with<T>(
        &mut self,
        row: usize,
        col: usize,
        width: usize,
        rendition: TerminalCell,
        blank: TerminalCell,
        write_annotations: impl FnOnce(&mut Self, Range<usize>) -> (WideContinuationProtection, T),
    ) -> T {
        assert!(row < self.rows && col < self.cols && width > 0);
        let offset = self.cells.physical_offset(row * self.cols);
        let end = col.saturating_add(width).min(self.cols);
        let affected = self.expand_physical_span(offset, col..end);
        let fresh = self.begin_fresh_graphic(row, |_| affected != (col..end));
        let paired = width == 2 && col + 1 < self.cols;
        let painted_end = col + 1 + usize::from(paired);
        // A legacy width above two writes only the lead. Clear a distant
        // right partner separately so untouched intervening cells retain metadata.
        let right_partner = affected.end > end;
        if right_partner && end != painted_end {
            *self.get_mut(row, end) = blank;
        }
        let changed_end = painted_end + usize::from(right_partner && end == painted_end);
        let changed = affected.start..changed_end;
        self.prepare_row_paint(row, changed.clone());
        if let Some(Some(colors)) = self.underline_colors.get_mut(row) {
            colors[changed.clone()].fill(Color::Default);
        }
        let (protection, annotations) = write_annotations(self, changed);
        // Keep the updated flags separate from the incoming cell while painting.
        let mut lead_flags = rendition.flags;
        self.mark_drawn_space(rendition.character, &mut lead_flags);
        lead_flags.set_wide(width == 2);
        lead_flags.set_wide_continuation(false);
        let row_cells = &mut self.cells.storage[offset..offset + self.cols];
        if affected.start < col {
            row_cells[affected.start] = blank;
        }
        if changed_end > painted_end {
            row_cells[painted_end] = blank;
        }
        let lead = &mut row_cells[col];
        lead.character = rendition.character;
        lead.foreground = rendition.foreground;
        lead.background = rendition.background;
        lead.flags = lead_flags;
        lead.hyperlink_id = rendition.hyperlink_id;
        if paired {
            let mut flags = blank.flags;
            flags.set_wide_continuation(true);
            if protection == WideContinuationProtection::FromLead {
                flags.set_protected(rendition.flags.protected());
            }
            let continuation = &mut row_cells[col + 1];
            continuation.character = blank.character;
            continuation.foreground = blank.foreground;
            continuation.background = blank.background;
            continuation.flags = flags;
            continuation.hyperlink_id = rendition.hyperlink_id;
        }
        self.record_resized_wrap_rewrite(row, col..painted_end);
        if fresh {
            self.restore_fresh_copy_row(row, true);
        }
        annotations
    }

    /// Paint consecutive fixed-width Hosted glyphs in one physical row.
    pub(crate) fn overwrite_fixed_run<const WIDTH: usize, const MIXED_ASCII: bool>(
        &mut self,
        row: usize,
        col: usize,
        glyphs: &[char],
        mut rendition: TerminalCell,
        mut blank: TerminalCell,
    ) {
        let end = col + WIDTH * glyphs.len();
        debug_assert!(
            matches!(WIDTH, 1 | 2)
                && (!MIXED_ASCII || WIDTH == 1)
                && row < self.rows
                && !glyphs.is_empty()
                && end <= self.cols
        );
        let offset = self.cells.physical_offset(row * self.cols);
        let changed = self.expand_physical_span(offset, col..end);
        let fresh = self.begin_fresh_graphic(row, |grid| {
            changed != (col..end)
                || grid.cells.storage[offset + col + WIDTH..offset + end]
                    .iter()
                    .step_by(WIDTH)
                    .any(|cell| cell.flags.wide_continuation())
        });
        self.extend_archive_content(row, changed.end);
        self.clear_copy_padding(row, changed.clone());
        if changed.end == self.cols {
            self.margin_origin[row] = MarginOrigin::Unknown;
        }
        self.mark_row_changed(row);
        if let Some(Some(colors)) = self.underline_colors.get_mut(row) {
            colors[changed.clone()].fill(Color::Default);
        }
        self.erase_annotations(row, changed.clone());
        self.record_resized_wrap_rewrite(row, col..end);

        let first = if MIXED_ASCII { '\0' } else { glyphs[0] };
        self.mark_drawn_space(first, &mut rendition.flags);
        rendition.flags.set_wide(WIDTH == 2);
        rendition.flags.set_wide_continuation(false);
        let mut space_flags = rendition.flags;
        if MIXED_ASCII {
            self.mark_drawn_space(' ', &mut space_flags);
        }
        let cells = &mut self.cells.storage[offset..offset + self.cols];
        if changed.start < col {
            cells[changed.start] = blank;
        }
        if changed.end > end {
            cells[end] = blank;
        }
        if WIDTH == 2 {
            blank.flags.set_wide_continuation(true);
            blank.flags.set_protected(rendition.flags.protected());
            blank.hyperlink_id = rendition.hyperlink_id;
        }
        let cells = &mut cells[col..end];
        for (pair, &character) in cells.chunks_exact_mut(WIDTH).zip(glyphs) {
            pair[0] = TerminalCell {
                character,
                flags: if MIXED_ASCII && character == ' ' {
                    space_flags
                } else {
                    rendition.flags
                },
                ..rendition
            };
            if WIDTH == 2 {
                pair[1] = blank;
            }
        }
        if fresh {
            self.restore_fresh_copy_row(row, true);
        }
    }

    pub(crate) fn archive_row(
        &self,
        row: usize,
        allow_margin: bool,
        scratch: &mut Vec<u8>,
    ) -> ScrollbackLine {
        self.archive_row_with_policy(row, allow_margin, scratch, false, false, None)
    }

    #[cfg(test)]
    pub(crate) fn archive_row_compact(
        &self,
        row: usize,
        allow_margin: bool,
        scratch: &mut Vec<u8>,
    ) -> ScrollbackLine {
        self.archive_row_with_policy(row, allow_margin, scratch, true, false, None)
    }

    pub(crate) fn archive_row_compact_cached(
        &self,
        row: usize,
        allow_margin: bool,
        scratch: &mut Vec<u8>,
        cache: &mut WideArchiveCache,
    ) -> ScrollbackLine {
        self.archive_row_with_policy(row, allow_margin, scratch, true, false, Some(cache))
    }

    fn archive_row_with_policy(
        &self,
        row: usize,
        allow_margin: bool,
        scratch: &mut Vec<u8>,
        compact: bool,
        preserve_blink: bool,
        mut cache: Option<&mut WideArchiveCache>,
    ) -> ScrollbackLine {
        let wrapped = self.row_wrapped[row];
        let cells = &self[row];
        if let Some(cache) = cache.as_deref_mut() {
            cache.set_preserve_blink(preserve_blink);
        }
        if compact && !preserve_blink {
            if let Some(Some(ArchiveCertificate::Rgb(proof))) = self.archive_certificates.get(row) {
                if !wrapped {
                    if let Some(line) = compact_wide::encode_rgb_row(cells, *proof) {
                        if let Some(cache) = cache {
                            cache.retain_within(
                                ARCHIVE_SCRATCH_LIMIT.saturating_sub(scratch.capacity()),
                            );
                        }
                        return self.finish_archive_row(row, allow_margin, line);
                    }
                }
            }
            if let Some(Some(ArchiveCertificate::Prefix(certificate))) =
                self.archive_certificates.get(row)
            {
                if let Some(line) = certificate.encode(cells, wrapped) {
                    if let Some(cache) = cache {
                        cache.retain_within(
                            ARCHIVE_SCRATCH_LIMIT.saturating_sub(scratch.capacity()),
                        );
                    }
                    return self.finish_archive_row(row, allow_margin, line);
                }
            }
        }
        let (replay, number) = match self.archive_certificates.get(row) {
            Some(Some(ArchiveCertificate::Replay(id)))
                if compact && !preserve_blink && !wrapped =>
            {
                (u64::from_le_bytes(*id), None)
            }
            Some(Some(ArchiveCertificate::Number(id, at, count)))
                if compact && !preserve_blink && !wrapped =>
            {
                (
                    u64::from_le_bytes(*id),
                    Some((usize::from(*at), usize::from(*count))),
                )
            }
            _ => (0, None),
        };
        if replay != 0 {
            if let Some(line) = cache.as_deref().and_then(|c| c.replay_row(replay, cells)) {
                return self.finish_archive_row(row, allow_margin, line);
            }
        }
        let archive_end = self.archive_content_end(row, cells);
        let shape = self
            .archive_certificates
            .get(row)
            .and_then(Option::as_ref)
            .map_or_else(
                compact_wide::SimilarBinding::default,
                ArchiveCertificate::binding,
            );
        let cached = cache
            .as_deref_mut()
            .and_then(|cache| cache.reuse_in_shape(cells, wrapped, archive_end, shape));
        let line = if let Some(line) = cached {
            line
        } else {
            let line = ScrollbackLine::compress_with_content_end(
                cells,
                archive_end,
                wrapped,
                preserve_blink,
                Some(scratch),
                compact,
            );
            if let Some(cache) = cache.as_deref_mut() {
                let budget = ARCHIVE_SCRATCH_LIMIT.saturating_sub(scratch.capacity());
                cache.observe_in_shape(cells, &line, budget, archive_end, shape);
            }
            line
        };
        if replay != 0 {
            if let Some(cache) = cache {
                cache.bind_replay(
                    replay,
                    &line,
                    number.map(|(at, count)| (cells, at, count)),
                    ARCHIVE_SCRATCH_LIMIT.saturating_sub(scratch.capacity()),
                );
            }
        }
        self.finish_archive_row(row, allow_margin, line)
    }

    pub(crate) fn archive_revivable_row(
        &self,
        row: usize,
        allow_margin: bool,
        scratch: &mut Vec<u8>,
        cache: &mut WideArchiveCache,
    ) -> ScrollbackLine {
        let mut line =
            self.archive_row_with_policy(row, allow_margin, scratch, true, true, Some(cache));
        let cells = &self[row];
        let archive_end = self.archive_content_end(row, cells);
        let protected: Vec<_> = cells[..archive_end]
            .iter()
            .enumerate()
            .filter_map(|(column, cell)| cell.flags.protected().then_some(column as u16))
            .collect();
        let cursor_wrapped = self.hosted_cursor_wrapped(row);
        if cursor_wrapped != line.is_wrapped || !protected.is_empty() {
            let base =
                std::mem::replace(&mut line.data, CompressedLineData::Encoded(Box::default()));
            line.data = CompressedLineData::Revivable(Box::new(RevivableLineData {
                base,
                cursor_wrapped,
                protected: protected.into_boxed_slice(),
            }));
        }
        line
    }

    #[inline]
    fn finish_archive_row(
        &self,
        row: usize,
        allow_margin: bool,
        mut line: ScrollbackLine,
    ) -> ScrollbackLine {
        line.set_raw_row_id(self.row_id(row));
        // Copy suffixes and wrap-margin evidence belong to wrapped rows.
        // Plain hard lines need no decoration buffers or metadata traversal.
        if !line.is_wrapped
            && self.underline_colors.get(row).is_none_or(Option::is_none)
            && self.annotations.get(row).is_none_or(Option::is_none)
        {
            return line;
        }
        line.attach_decorations(
            self.underline_color_runs(row).collect(),
            self.row_annotations(row).cloned(),
        );
        if let Some(start) = self
            .synthetic_copy_suffix_start(row)
            .and_then(|col| u16::try_from(col).ok())
        {
            line.data.set_copy_suffix(start);
        }
        match self.wrap_margin(row) {
            WrapMargin::SyntheticGap if allow_margin => line.set_synthetic_margin_gap(true),
            WrapMargin::Resized => line.mark_uncertain_reference_boundary(),
            _ => {}
        }
        line
    }

    /// Transfer a FrostLegacyV1 row with its original identity and blink bit.
    pub fn archive_frost_legacy_row(&self, row: usize) -> ScrollbackLine {
        self.archive_frost_legacy_row_with(row, None)
    }

    pub(crate) fn archive_frost_legacy_row_with(
        &self,
        row: usize,
        scratch: Option<&mut Vec<u8>>,
    ) -> ScrollbackLine {
        let mut line =
            ScrollbackLine::compress_with_style(&self[row], self.row_wrapped[row], true, scratch);
        line.set_raw_row_id(self.row_id(row));
        match self.wrap_margin(row) {
            WrapMargin::SyntheticGap => line.set_synthetic_margin_gap(true),
            WrapMargin::Resized => line.mark_uncertain_reference_boundary(),
            _ => {}
        }
        line
    }

    /// Explicit text-only native opt-in archive. Keep Frost legacy codec,
    /// blink and row identity; images and underline transport stay unchanged.
    pub(crate) fn archive_frost_rich_text_row_with(
        &self,
        row: usize,
        scratch: Option<&mut Vec<u8>>,
    ) -> ScrollbackLine {
        let mut line = self.archive_frost_legacy_row_with(row, scratch);
        if let Some(original) = self.row_annotations(row).filter(|map| map.has_text()) {
            line.attach_decorations(Vec::new(), Some(Arc::new(original.text_only_archive())));
        }
        line
    }

    pub(crate) fn install_projected_row(
        &mut self,
        row: usize,
        cells: &[TerminalCell],
        wrapped: bool,
        wide_gap: bool,
        underline: &[UnderlineColorRun],
        annotations: Option<Arc<RowAnnotations>>,
    ) {
        self.row_cells_mut(row, 0..cells.len())
            .copy_from_slice(cells);
        self.row_wrapped[row] = wrapped;
        if wide_gap {
            debug_assert!(wrapped && cells.len() + 1 == self.cols);
            let margin = self.cols - 1;
            *self.get_mut(row, margin) = TerminalCell::default();
            self.margin_origin[row] = MarginOrigin::WideGap;
        }
        for run in underline {
            self.set_underline_color(row, usize::from(run.start)..usize::from(run.end), run.color);
        }
        if let Some(annotations) = annotations {
            self.annotations.resize_with(self.rows, || None);
            self.annotations[row] = Some(annotations);
        }
    }

    /// Restore a physical archive row. Keep its raw identity if the resize
    /// did not discard source cells or decorations.
    pub(crate) fn install_revived_archive_row(
        &mut self,
        row: usize,
        line: &ScrollbackLine,
        scratch: &mut Vec<TerminalCell>,
    ) -> bool {
        let columns = self.cols;
        let same_width = columns == line.columns();
        let mut cursor_wrapped = line.is_wrapped;
        line.decompress_into(scratch);
        let complete = scratch.len() == line.columns();
        if let CompressedLineData::Revivable(data) = &line.data {
            cursor_wrapped = data.cursor_wrapped;
            for &column in &data.protected {
                if let Some(cell) = scratch.get_mut(usize::from(column)) {
                    cell.flags.set_protected(true);
                }
            }
        }
        let clipped = scratch
            .get(columns..)
            .is_some_and(|tail| tail.iter().any(|cell| cell.is_resize_source_content(true)))
            || line.underline_color_end() > columns
            || line
                .row_annotations()
                .is_some_and(|notes| notes.end() > columns);
        scratch.resize(columns, TerminalCell::default());
        let clipped_wide = scratch[columns - 1].flags.wide();
        let wide_gap = same_width && line.synthetic_margin_gap().is_some();
        let underline: SmallVec<[UnderlineColorRun; 4]> = line
            .underline_color_runs()
            .iter()
            .filter_map(|run| {
                let end = usize::from(run.end).min(columns) as u16;
                (run.start < end).then_some(UnderlineColorRun { end, ..*run })
            })
            .collect();
        let mut annotations = line.row_annotations().cloned();
        RowAnnotations::erase_shared(&mut annotations, columns..usize::MAX);
        if let Some(slot) = self.annotations.get_mut(row) {
            *slot = None;
        }
        self.set_underline_color(row, 0..columns, Color::Default);
        self.restore_copy_padding(row, None);
        self.margin_origin[row] = MarginOrigin::Unknown;
        if let Some(boundary) = self.resized_wrap_boundaries.get_mut(row) {
            *boundary = None;
        }
        self.install_projected_row(
            row,
            scratch,
            line.is_wrapped,
            false,
            &underline,
            annotations,
        );
        self.set_hosted_cursor_wrap(row, cursor_wrapped);
        if wide_gap {
            self.margin_origin[row] = MarginOrigin::WideGap;
        }
        self.clear_dangling_wide_at_row_end(row, TerminalCell::default());
        if line.is_wrapped && (!same_width || line.archive_flags & ARCHIVE_UNCERTAIN_REFERENCE != 0)
        {
            self.mark_resized_wrap_boundary(row);
        }
        if line.is_wrapped {
            let copy_end = line.synthetic_copy_suffix_start().unwrap_or_else(|| {
                if wide_gap {
                    columns
                } else {
                    line.synthetic_margin_gap()
                        .unwrap_or_else(|| line.columns())
                }
            });
            self.certify_width_growth_padding(copy_end, row..row + 1);
        }
        complete && !clipped && !clipped_wide && line.raw_row_id().is_tracked()
    }

    /// Fill a control-command span without cursor movement or output ownership.
    /// Repair clipped wide partners with default blanks, never the fill glyph.
    pub(crate) fn fill_rectangular_span(
        &mut self,
        row: usize,
        columns: Range<usize>,
        mut cell: TerminalCell,
        underline: Color,
    ) {
        let fresh = self.begin_fresh_graphic(row, |grid| {
            grid.expanded_wide_span(row, columns.clone()) != columns
        });
        if columns == (0..self.cols) {
            self.record_resized_wrap_rewrite(row, columns.clone());
        }
        cell.flags.clear_cell_contents();
        if cell.character == ' ' {
            if self.track_printed_spaces {
                cell.flags.set_printed_space(true);
            } else {
                cell.flags.mark_untracked_drawn_space();
            }
        }
        self.repair_wide_edges(row, columns.clone(), TerminalCell::default());
        self.row_cells_mut(row, columns.clone()).fill(cell);
        self.erase_annotations(row, columns.clone());
        self.set_underline_color(row, columns, underline);
        if fresh {
            self.restore_fresh_copy_row(row, true);
        }
    }

    /// XTerm DECERA and DECFRA apply the current rendition within the rectangle.
    /// A clipped wide partner becomes a blank with its previous paint.
    pub(crate) fn fill_hosted_rectangular_span(
        &mut self,
        row: usize,
        columns: Range<usize>,
        mut fill: TerminalCell,
        underline: Color,
    ) {
        let affected = self.expanded_wide_span(row, columns.clone());
        let fresh = self.begin_fresh_graphic(row, |_| affected != columns);
        if columns == (0..self.cols) {
            self.record_resized_wrap_rewrite(row, columns.clone());
        }
        fill.flags.clear_cell_contents();
        self.mark_drawn_space(fill.character, &mut fill.flags);
        let target = self.blank_hosted_wide_partners(row, columns.clone(), affected.clone());
        if fill.foreground == Color::Default && fill.background == Color::Default {
            // An all-default pen leaves the existing pair of colors attached.
            for cell in target {
                *cell = TerminalCell {
                    foreground: cell.foreground,
                    background: cell.background,
                    ..fill
                };
            }
        } else {
            target.fill(fill);
        }
        self.erase_annotations(row, affected);
        self.set_underline_color(row, columns, underline);
        if fresh {
            self.restore_fresh_copy_row(row, true);
        }
    }

    fn blank_hosted_wide_partners(
        &mut self,
        row: usize,
        columns: Range<usize>,
        affected: Range<usize>,
    ) -> &mut [TerminalCell] {
        let track_spaces = self.track_printed_spaces;
        let cells = self.row_cells_mut(row, affected.clone());
        let (left, cells) = cells.split_at_mut(columns.start - affected.start);
        let (target, right) = cells.split_at_mut(columns.len());
        if let Some(tail) = right.first_mut() {
            tail.flags = tail
                .flags
                .resolve_wide_tail_paint(target.last().unwrap().flags);
        }
        for partner in left.iter_mut().chain(right) {
            partner.character = ' ';
            partner.hyperlink_id = HyperlinkId::NONE;
            partner.flags.clear_cell_contents();
            if track_spaces {
                partner.flags.set_printed_space(true);
            } else {
                partner.flags.mark_untracked_drawn_space();
            }
        }
        target
    }

    pub(crate) fn erase_selective_rectangular_span(
        &mut self,
        row: usize,
        columns: Range<usize>,
        hosted: bool,
    ) {
        let mut previous = StyleFlags::default();
        for cell in self.row_cells_mut(row, columns.clone()) {
            if hosted && cell.flags.wide_continuation() && previous.wide() {
                cell.flags = cell.flags.resolve_wide_tail_paint(previous);
            }
            previous = cell.flags;
            cell.character = ' ';
            cell.hyperlink_id = HyperlinkId::NONE;
            cell.flags.clear_cell_contents();
            if hosted {
                // DECSERA replaces the glyph with a drawn space.
                cell.flags.mark_untracked_drawn_space();
            }
        }
        // Separate underline paint stays at its physical column.
        self.erase_annotations(row, columns);
    }

    pub(crate) fn apply_rectangular_rendition(
        &mut self,
        row: usize,
        columns: Range<usize>,
        rectangle_extent: bool,
        rendition: RectangularRendition,
        hosted: bool,
    ) -> Option<Range<usize>> {
        self.retire_fresh_copy_origin(row);
        let base = row * self.cols;
        let mut changed: Option<Range<usize>> = None;
        for column in columns {
            let drawn = self.cell_drawn(row, column);
            if !rectangle_extent && !drawn {
                continue;
            }
            let original = self.cells[base + column].flags;
            let hosted_tail = hosted
                && original.wide_continuation()
                && column > 0
                && self.cells[base + column - 1].flags.wide();
            let before = if hosted_tail {
                original.resolve_wide_tail_paint(self.cells[base + column - 1].flags)
            } else {
                original
            };
            let mut flags = rendition.apply(before, hosted);
            if !drawn {
                flags.mark_untracked_drawn_space();
            }
            if flags == before {
                continue;
            }
            if hosted_tail {
                flags = flags.with_explicit_wide_tail_paint();
            }
            let mut end = column + 1;
            if hosted && original.wide() && end < self.cols {
                let next = &mut self.cells[base + end].flags;
                if next.wide_continuation() {
                    // Preserve the old continuation before changing its lead.
                    let paint = next
                        .resolve_wide_tail_paint(original)
                        .with_explicit_wide_tail_paint();
                    if *next != paint {
                        *next = paint;
                        end += 1;
                    }
                }
            }
            self.cells[base + column].flags = flags;
            if let Some(span) = &mut changed {
                span.end = span.end.max(end);
            } else {
                changed = Some(column..end);
            }
        }
        if let Some(span) = &changed {
            self.extend_archive_content(row, span.end);
            self.mark_row_changed(row);
        }
        changed
    }

    pub(crate) fn cell_drawn(&self, row: usize, column: usize) -> bool {
        let cell = self.get(row, column);
        cell.character != ' '
            || cell.flags.wide_continuation()
            || cell.flags.untracked_drawn_space()
            || (cell.flags.printed_space() && !cell.flags.tab_padding())
    }

    /// Exclusive authored end for a directly mapped live FrostLegacy hard row.
    ///
    /// This is a copy-time observation, not proof that an erase command ran.
    /// The caller must restrict it to a linear selection of a full-width,
    /// one-to-one viewport row, with the source identity from its current
    /// plan. Never use it for history, reflowed slices or rectangular copy.
    /// Empty, untracked, soft-wrapped and fully occupied rows fall back to the
    /// caller's existing policy. No per-cell write or cached state is added.
    #[must_use]
    pub fn frost_live_hard_row_text_end(
        &self,
        row: usize,
        source_id: RawRowId,
        source_width: usize,
    ) -> Option<usize> {
        if source_width != self.cols
            || !source_id.is_tracked()
            || self.raw_row_id(row) != Some(source_id)
            || self.row_wrapped.get(row) != Some(&false)
        {
            return None;
        }

        (0..self.cols)
            .rfind(|&column| {
                let cell = self.get(row, column);
                self.cell_drawn(row, column)
                    || cell.flags.wide()
                    || cell.flags.tab_padding()
                    || self.cluster_text(row, column).is_some()
            })
            .map(|last| last + 1)
            .filter(|&end| end < self.cols)
    }

    fn rectangular_text_columns(&self, row: usize, columns: Range<usize>) -> Range<usize> {
        let mut retained = columns;
        if self.get(row, retained.start).flags.wide_continuation() {
            retained.start += 1;
        }
        if retained.start < retained.end && self.get(row, retained.end - 1).flags.wide() {
            retained.end -= 1;
        }
        retained
    }

    pub(crate) fn rectangular_copy_fits(
        &self,
        source_row: usize,
        source: Range<usize>,
        target_row: usize,
        target_col: usize,
    ) -> bool {
        if source_row >= self.rows
            || target_row >= self.rows
            || source.start >= source.end
            || source.end > self.cols
        {
            return false;
        }
        let Some(end) = target_col
            .checked_add(source.len())
            .filter(|end| *end <= self.cols)
        else {
            return false;
        };
        let columns = self.rectangular_text_columns(source_row, source);
        let bytes = self
            .row_annotations(source_row)
            .map_or(0, |line| line.text_bytes_in(columns));
        self.row_annotations(target_row).is_none_or(|line| {
            line.can_store_after_displacing(
                self.expanded_wide_span(target_row, target_col..end),
                bytes,
            )
        })
    }

    /// Snapshot before repairing the destination, including same-row overlaps.
    pub(crate) fn copy_rectangular_row(
        &mut self,
        source_row: usize,
        source: Range<usize>,
        target_row: usize,
        target_col: usize,
        scratch: &mut RectangularCopyScratch,
        hosted: bool,
    ) -> Range<usize> {
        self.copy_rectangular_row_impl(
            source_row,
            source,
            target_row,
            target_col,
            scratch,
            RectangularCopyMode::Text { hosted },
        )
    }

    fn copy_rectangular_row_impl(
        &mut self,
        source_row: usize,
        source: Range<usize>,
        target_row: usize,
        target_col: usize,
        scratch: &mut RectangularCopyScratch,
        mode: RectangularCopyMode,
    ) -> Range<usize> {
        let (move_images, clear_annotations, hosted_copy) = match mode {
            RectangularCopyMode::Text { hosted } => (false, None, hosted),
            RectangularCopyMode::Cells(clear) => (true, clear, false),
        };
        debug_assert!(
            clear_annotations.is_some()
                || self.rectangular_copy_fits(source_row, source.clone(), target_row, target_col)
        );
        self.materialize_fresh_copy_row(source_row);
        self.materialize_fresh_copy_row(target_row);
        let target = target_col..target_col + source.len();
        self.invalidate_resized_wrap_rewrite(target_row);
        let affected = self.expanded_wide_span(target_row, target.clone());
        let text_columns = self.rectangular_text_columns(source_row, source.clone());
        let source_annotations = self.row_annotations(source_row).cloned();
        scratch.cells.clear();
        let base = source_row * self.cols;
        scratch
            .cells
            .extend_from_slice(&self.cells[base + source.start..base + source.end]);
        for column in [source.start, source.end - 1] {
            if !text_columns.contains(&column) {
                let cell = &mut scratch.cells[column - source.start];
                if hosted_copy && column > 0 && cell.flags.wide_continuation() && !cell.flags.wide()
                {
                    let lead = self.cells[base + column - 1].flags;
                    if lead.wide() && !lead.wide_continuation() {
                        cell.flags = cell.flags.resolve_wide_tail_paint(lead);
                    }
                }
                cell.character = ' ';
                cell.hyperlink_id = HyperlinkId::NONE;
                cell.flags.clear_cell_contents();
            }
        }
        if hosted_copy {
            for cell in &mut scratch.cells {
                if cell.character == ' '
                    && !cell.flags.wide()
                    && !cell.flags.wide_continuation()
                    && !cell.is_written_space()
                {
                    // DECCRA draws destination blanks, including copied tab
                    // padding. The original tab cells remain untouched.
                    cell.flags.mark_untracked_drawn_space();
                }
            }
        }
        scratch.colors.clear();
        let colors = self.underline_colors(source_row);
        if !colors.is_empty() {
            scratch.colors.extend_from_slice(&colors[source.clone()]);
        }
        if let Some(clear) = clear_annotations {
            self.erase_annotations(target_row, clear);
        }
        if hosted_copy && affected != target {
            self.blank_hosted_wide_partners(target_row, target.clone(), affected.clone())
                .copy_from_slice(&scratch.cells);
            self.erase_annotations(target_row, affected.clone());
        } else {
            self.repair_wide_edges(target_row, target.clone(), TerminalCell::default());
            self.row_cells_mut(target_row, target.clone())
                .copy_from_slice(&scratch.cells);
            self.erase_annotations(target_row, target.clone());
        }
        self.set_underline_color(target_row, target.clone(), Color::Default);
        let mut offset = 0;
        for run in scratch.colors.chunk_by(|a, b| a == b) {
            if run[0] != Color::Default {
                self.set_underline_color(
                    target_row,
                    target_col + offset..target_col + offset + run.len(),
                    run[0],
                );
            }
            offset += run.len();
        }
        if let Some(line) = source_annotations.filter(|line| {
            if move_images {
                line.has_columns(text_columns.clone())
            } else {
                line.text_bytes_in(text_columns.clone()) != 0
            }
        }) {
            self.annotations.resize_with(self.rows, || None);
            let destination = self.annotations[target_row]
                .get_or_insert_with(|| Arc::new(RowAnnotations::default()));
            let destination = Arc::make_mut(destination);
            let target_start = target_col + text_columns.start - source.start;
            if move_images {
                destination.copy_columns_from(&line, text_columns, target_start);
            } else {
                destination.copy_text_from(&line, text_columns, target_start);
            }
        }
        affected
    }

    /// Move only the admitted columns vertically, preserving physical row identities.
    /// A rejected annotation budget leaves the complete rectangle untouched.
    pub(crate) fn shift_rectangular_rows(
        &mut self,
        direction: RegionDirection,
        rows: Range<usize>,
        columns: Range<usize>,
        count: usize,
        blank: TerminalCell,
    ) -> Option<Range<usize>> {
        self.shift_rectangular_rows_with_wrap_policy(direction, rows, columns, count, blank, false)
    }

    pub(crate) fn shift_rectangular_rows_with_wrap_policy(
        &mut self,
        direction: RegionDirection,
        rows: Range<usize>,
        columns: Range<usize>,
        count: usize,
        blank: TerminalCell,
        preserve_wraps: bool,
    ) -> Option<Range<usize>> {
        if rows.start >= rows.end
            || rows.end > self.rows
            || columns.start >= columns.end
            || columns.end > self.cols
            || count == 0
        {
            return None;
        }
        let count = count.min(rows.len());
        let (sources, targets, blanks) = match direction {
            RegionDirection::Up => (
                rows.start + count..rows.end,
                rows.start..rows.end - count,
                rows.end - count..rows.end,
            ),
            RegionDirection::Down => (
                rows.start..rows.end - count,
                rows.start + count..rows.end,
                rows.start..rows.start + count,
            ),
        };
        if sources
            .clone()
            .zip(targets.clone())
            .any(|(source, target)| {
                !self.rectangular_copy_fits(source, columns.clone(), target, columns.start)
            })
        {
            return None;
        }
        let mut scratch = RectangularCopyScratch::default();
        let copy = |grid: &mut Self, source, target, scratch: &mut RectangularCopyScratch| {
            grid.materialize_fresh_copy_row(source);
            grid.materialize_fresh_copy_row(target);
            let copy_padding = grid.copy_padding.get(source).cloned().flatten();
            grid.copy_rectangular_row_impl(
                source,
                columns.clone(),
                target,
                columns.start,
                scratch,
                RectangularCopyMode::Cells(None),
            );
            if let Some(source) = copy_padding {
                grid.copy_padding.resize(grid.rows, None);
                let destination = grid.copy_padding[target].get_or_insert_with(|| {
                    Arc::new(CopyPadding {
                        growth_start: source.growth_start,
                        copy_floor: source.copy_floor,
                        cells: vec![false; grid.cols],
                    })
                });
                let destination = Arc::make_mut(destination);
                destination.growth_start = destination.growth_start.min(source.growth_start);
                destination.copy_floor = destination.copy_floor.min(source.copy_floor);
                destination.cells[columns.clone()].copy_from_slice(&source.cells[columns.clone()]);
            }
        };
        match direction {
            RegionDirection::Up => {
                for (source, target) in sources.zip(targets) {
                    copy(self, source, target, &mut scratch);
                }
            }
            RegionDirection::Down => {
                for (source, target) in sources.zip(targets).rev() {
                    copy(self, source, target, &mut scratch);
                }
            }
        }
        for row in blanks {
            self.fill_rectangular_span(row, columns.clone(), blank, Color::Default);
        }
        if !preserve_wraps {
            self.row_wrapped[rows.clone()].fill(false);
        }
        self.margin_origin[rows.clone()].fill(MarginOrigin::Unknown);
        Some(rows)
    }

    /// Shift a physical row inside its right bound for ICH, DCH, and insert mode.
    pub(crate) fn shift_rectangular_cells(
        &mut self,
        row: usize,
        columns: Range<usize>,
        count: usize,
        insert: bool,
        blank: TerminalCell,
    ) -> Option<Range<usize>> {
        self.shift_rectangular_cells_with_wrap_policy(row, columns, count, insert, blank, false)
    }

    pub(crate) fn shift_rectangular_cells_with_wrap_policy(
        &mut self,
        row: usize,
        columns: Range<usize>,
        count: usize,
        insert: bool,
        blank: TerminalCell,
        preserve_wrap: bool,
    ) -> Option<Range<usize>> {
        if row >= self.rows || columns.start >= columns.end || columns.end > self.cols || count == 0
        {
            return None;
        }
        self.materialize_fresh_copy_row(row);
        let count = count.min(columns.len());
        let copy_padding = self.shifted_copy_padding(row, columns.clone(), count, insert);
        let affected = self.expanded_wide_span(row, columns.clone());
        let (source, target, blanks) = if insert {
            (
                columns.start..columns.end - count,
                columns.start + count,
                columns.start..columns.start + count,
            )
        } else {
            (
                columns.start + count..columns.end,
                columns.start,
                columns.end - count..columns.end,
            )
        };
        if !source.is_empty() {
            let text_columns = self.rectangular_text_columns(row, source.clone());
            if self.row_annotations(row).is_some_and(|line| {
                !line.can_store_after_displacing(affected.clone(), line.text_bytes_in(text_columns))
            }) {
                return None;
            }
            self.copy_rectangular_row_impl(
                row,
                source,
                row,
                target,
                &mut RectangularCopyScratch::default(),
                RectangularCopyMode::Cells(Some(affected.clone())),
            );
        }
        self.fill_rectangular_span(row, blanks, blank, Color::Default);
        if !preserve_wrap {
            self.row_wrapped[row] = false;
        }
        self.restore_copy_padding(row, copy_padding);
        self.margin_origin[row] = MarginOrigin::Unknown;
        Some(affected)
    }

    pub(crate) fn mark_tab_spaces(&mut self, row: usize, columns: std::ops::Range<usize>) {
        if !columns.is_empty() {
            self.retire_fresh_copy_origin(row);
        }
        if !self.track_printed_spaces || columns.is_empty() {
            return;
        }
        for cell in self.row_cells_mut(row, columns) {
            if cell.character == ' ' && !cell.flags.wide_continuation() {
                cell.flags.set_printed_space(true);
                cell.flags.set_tab_padding(true);
            }
        }
    }

    fn reset_blank_row_metadata(&mut self, rows: Range<usize>, blank: TerminalCell) {
        if !self.archive_content_ends.is_empty() {
            let end = if blank == TerminalCell::DEFAULT {
                0
            } else {
                self.cols
            };
            self.archive_content_ends[rows.clone()].fill(end);
        }
        if !self.archive_certificates.is_empty() {
            self.archive_certificates[rows.clone()].fill(None);
        }
        if !self.ascii_repaints.slots.is_empty() {
            for repaint in self.ascii_repaints.slots.range_mut(rows.clone()) {
                repaint.len = 0;
            }
        }
        if !self.underline_colors.is_empty() {
            self.underline_colors[rows.clone()].fill(None);
        }
        if !self.annotations.is_empty() {
            self.annotations[rows.clone()].fill(None);
        }
        if !self.resized_wrap_boundaries.is_empty() {
            self.resized_wrap_boundaries[rows.clone()].fill(None);
        }
        if !self.fresh_copy_rows.is_empty() {
            self.fresh_copy_rows[rows.clone()].fill(false);
        }
        if !self.copy_padding.is_empty() {
            self.copy_padding[rows.clone()].fill(None);
        }
        self.margin_origin[rows].fill(Self::new_margin_origin(blank));
    }

    fn forget_region_margins(&mut self, rows: Range<usize>) {
        self.margin_origin[rows].fill(MarginOrigin::Unknown);
    }

    pub(crate) fn preserves_shift_margin(
        &self,
        direction: RegionDirection,
        region: &RangeInclusive<usize>,
        wrap_policy: RegionWrapPolicy,
    ) -> bool {
        wrap_policy == RegionWrapPolicy::MoveWithRows
            && direction == RegionDirection::Up
            && *region.start() == 0
            && region.end().checked_add(1) == Some(self.rows())
    }

    /// Shift rows in an inclusive physical range, returning the dirty rows.
    /// Counts are capped to the region height. Retained cells and IDs travel
    /// together. The infallible allocator fills blank rows in ascending
    /// destination order, returning a fresh ID or `RawRowId::UNTRACKED`.
    /// Capture outgoing content before calling if the host archives it.
    pub fn shift_rows(
        &mut self,
        direction: RegionDirection,
        region: RangeInclusive<usize>,
        count: usize,
        blank: TerminalCell,
        wrap_policy: RegionWrapPolicy,
        allocate_id: impl FnMut() -> RawRowId,
    ) -> Option<Range<usize>> {
        if direction == RegionDirection::Up
            && count == 1
            && wrap_policy == RegionWrapPolicy::MoveWithRows
            && !region.is_empty()
            && *region.start() == 0
            && region.end().checked_add(1) == Some(self.rows)
        {
            return self.shift_rows_general::<false, true>(
                direction,
                region,
                count,
                blank,
                wrap_policy,
                allocate_id,
            );
        }
        self.shift_rows_impl::<false>(direction, region, count, blank, wrap_policy, allocate_id)
    }

    fn shift_rows_impl<const REPAINT: bool>(
        &mut self,
        direction: RegionDirection,
        region: RangeInclusive<usize>,
        count: usize,
        blank: TerminalCell,
        wrap_policy: RegionWrapPolicy,
        allocate_id: impl FnMut() -> RawRowId,
    ) -> Option<Range<usize>> {
        self.shift_rows_general::<REPAINT, false>(
            direction,
            region,
            count,
            blank,
            wrap_policy,
            allocate_id,
        )
    }

    fn shift_rows_general<const REPAINT: bool, const FULL_UP_ONE: bool>(
        &mut self,
        direction: RegionDirection,
        region: RangeInclusive<usize>,
        count: usize,
        blank: TerminalCell,
        wrap_policy: RegionWrapPolicy,
        mut allocate_id: impl FnMut() -> RawRowId,
    ) -> Option<Range<usize>> {
        let (top, bottom) = if FULL_UP_ONE {
            (0, self.rows - 1)
        } else {
            (*region.start(), *region.end())
        };
        if !FULL_UP_ONE && (region.is_empty() || bottom >= self.rows() || count == 0) {
            return None;
        }
        let direction = if FULL_UP_ONE {
            RegionDirection::Up
        } else {
            direction
        };
        let end = bottom + 1;
        let height = end - top;
        let count = if FULL_UP_ONE { 1 } else { count.min(height) };
        let move_wraps = FULL_UP_ONE || wrap_policy == RegionWrapPolicy::MoveWithRows;
        let preserve_margin =
            FULL_UP_ONE || self.preserves_shift_margin(direction, &region, wrap_policy);
        let (source, target, blank_rows) = match direction {
            RegionDirection::Up => (top + count..end, top, end - count..end),
            RegionDirection::Down => (top..end - count, top + count, top..top + count),
        };
        // The vacated top row becomes the new bottom row. Keep its
        // certified default suffix when the erase pen is also default.
        // Read the bound before the metadata follows the surviving rows.
        let clear_width = if FULL_UP_ONE && blank == TerminalCell::DEFAULT {
            self.visible_cell_end(0)
        } else {
            self.cols
        };
        if !self.archive_certificates.is_empty() {
            self.archive_certificates
                .copy_within(source.clone(), target);
        }
        if !self.archive_content_ends.is_empty() {
            self.archive_content_ends
                .copy_within(source.clone(), target);
        }
        if !self.ascii_repaints.slots.is_empty() {
            if height == self.rows {
                match direction {
                    RegionDirection::Up => self.ascii_repaints.slots.rotate_left(count),
                    RegionDirection::Down => self.ascii_repaints.slots.rotate_right(count),
                }
            } else {
                // Rebasing part of the screen changes the association of byte slots
                // with physical rows, so resolve any pending rows before rotation.
                self.cells.storage.dense_mut();
                // Slot offsets are unique. Copying descriptors would make a
                // recycled row share its byte span with a surviving row.
                let rows = &mut self.ascii_repaints.slots.make_contiguous()[top..end];
                match direction {
                    RegionDirection::Up => rows.rotate_left(count),
                    RegionDirection::Down => rows.rotate_right(count),
                }
            }
        }
        if self.capture_revision != 0 {
            self.row_changes.copy_within(source.clone(), target);
            self.row_changes[blank_rows.clone()].fill(self.capture_revision);
            self.last_row_change = self.capture_revision;
            if self.frame_base_revision != 0 {
                if self.scroll_origins_revision != self.frame_base_revision {
                    self.scroll_origins.upward = 0;
                    self.scroll_origins.explicit.clear();
                    self.scroll_origins_revision = self.frame_base_revision;
                }
                self.scroll_origins
                    .shift(self.rows, source.clone(), target, blank_rows.clone());
            }
        }
        if count < height && !self.underline_colors.is_empty() {
            let rows = &mut self.underline_colors[top..end];
            match direction {
                RegionDirection::Up => rows.rotate_left(count),
                RegionDirection::Down => rows.rotate_right(count),
            }
        }
        if count < height && !self.annotations.is_empty() {
            let rows = &mut self.annotations[top..end];
            match direction {
                RegionDirection::Up => rows.rotate_left(count),
                RegionDirection::Down => rows.rotate_right(count),
            }
        }
        if count < height && !self.fresh_copy_rows.is_empty() {
            match direction {
                RegionDirection::Up => self.fresh_copy_rows[top..end].rotate_left(count),
                RegionDirection::Down => self.fresh_copy_rows[top..end].rotate_right(count),
            }
        }
        if count < height && !self.copy_padding.is_empty() {
            let rows = &mut self.copy_padding[top..end];
            match direction {
                RegionDirection::Up => rows.rotate_left(count),
                RegionDirection::Down => rows.rotate_right(count),
            }
        }
        let mut slid = false;
        if count < height {
            // Use the window when it moves fewer rows. A counted shift of a
            // cache-sized region can instead copy it without rebasing often.
            const SMALL_COPY_CELLS: usize = 48 * 1024 / std::mem::size_of::<TerminalCell>();
            let retained = height - count;
            let slide = height == self.rows
                || (self.rows - height < retained
                    && (count == 1 || retained * self.cols >= SMALL_COPY_CELLS));
            if slide {
                let cells = top * self.cols..end * self.cols;
                let count = count * self.cols;
                match direction {
                    RegionDirection::Up => {
                        if REPAINT {
                            self.cells.start = self.cells.physical_offset(count);
                        } else if FULL_UP_ONE {
                            let start = self.cells.start;
                            GridCells::clear_cells(
                                &mut self.cells.storage[start..start + clear_width],
                                blank,
                            );
                            self.cells.start = self.cells.physical_offset(self.cols);
                        } else {
                            self.cells.slide_up(cells, count, blank);
                        }
                    }
                    RegionDirection::Down => self.cells.slide_down(cells, count, blank),
                }
                slid = true;
            }
            if !slid {
                self.cells.copy_within(
                    source.start * self.cols..source.end * self.cols,
                    target * self.cols,
                );
            }
            if preserve_margin {
                self.margin_origin.copy_within(source.clone(), target);
            }
            if move_wraps {
                self.row_wrapped.copy_within(source.clone(), target);
                if !self.cursor_wrapped.is_empty() {
                    self.cursor_wrapped.copy_within(source.clone(), target);
                }
            }
            if !self.resized_wrap_boundaries.is_empty() {
                self.resized_wrap_boundaries
                    .copy_within(source.clone(), target);
            }
            self.row_ids.copy_within(source, target);
        }
        let repaint_full_grid = REPAINT && count == self.rows;
        if !(slid || repaint_full_grid) {
            self.cells.fill(
                blank_rows.start * self.cols..blank_rows.end * self.cols,
                blank,
            );
        }
        self.reset_blank_row_metadata(blank_rows.clone(), blank);
        if !preserve_margin {
            self.forget_region_margins(top.saturating_sub(1)..end);
        }
        if move_wraps {
            self.row_wrapped[blank_rows.clone()].fill(false);
            if !self.cursor_wrapped.is_empty() {
                self.cursor_wrapped[blank_rows.clone()].fill(false);
            }
        }
        for row in blank_rows {
            self.row_ids[row] = allocate_id();
        }
        self.bump_identity_revision();
        Some(top..end)
    }

    fn new_margin_origin(blank: TerminalCell) -> MarginOrigin {
        if blank == TerminalCell::default() {
            MarginOrigin::VirginDefault
        } else {
            MarginOrigin::Unknown
        }
    }

    /// 获取所有行为 `Vec<Vec<_>>`（用于兼容旧代码）。
    pub fn to_vec(&self) -> Vec<Vec<TerminalCell>> {
        self.iter().map(<[TerminalCell]>::to_vec).collect()
    }

    /// 在行内指定列插入一个cell，右侧cell右移，末尾cell被丢弃
    pub fn insert_cell_in_row(&mut self, row: usize, col: usize, cell: TerminalCell) {
        if row >= self.rows || col >= self.cols {
            return;
        }
        self.materialize_fresh_copy_row(row);
        let copy_padding = self.shifted_copy_padding(row, col..self.cols, 1, true);
        self.invalidate_resized_wrap_rewrite(row);
        self.extend_archive_content(row, self.cols);
        self.mark_row_changed(row);
        self.margin_origin[row] = MarginOrigin::Unknown;
        let start = row * self.cols;
        self.cells
            .copy_within(start + col..start + self.cols - 1, start + col + 1);
        self.cells[start + col] = cell;
        self.shift_underline_colors(row, col, 1, true);
        let cols = self.cols;
        self.edit_annotations(row, |line| line.insert_columns(col, 1, cols));
        self.restore_copy_padding(row, copy_padding);
    }

    /// 删除行内指定列的cell，右侧cell左移，末尾补blank
    pub fn remove_cell_from_row(&mut self, row: usize, col: usize) {
        if row >= self.rows || col >= self.cols {
            return;
        }
        self.materialize_fresh_copy_row(row);
        let copy_padding = self.shifted_copy_padding(row, col..self.cols, 1, false);
        self.invalidate_resized_wrap_rewrite(row);
        self.extend_archive_content(row, self.cols);
        self.mark_row_changed(row);
        self.margin_origin[row] = MarginOrigin::Unknown;
        let start = row * self.cols;
        self.cells
            .copy_within(start + col + 1..start + self.cols, start + col);
        // Fill last cell with default
        self.cells[start + self.cols - 1] = TerminalCell::default();
        self.shift_underline_colors(row, col, 1, false);
        self.edit_annotations(row, |line| line.delete_columns(col, 1));
        self.restore_copy_padding(row, copy_padding);
    }

    /// Clear a double-width character left holding only its lead half at the
    /// right edge. The renderer paints `wide()` cells two columns wide, and a
    /// later shift would carry the half character back into the middle of the
    /// row, where it hides or overpaints a neighbour. Callers use this after an
    /// operation that can push a continuation cell off the row: an ICH/IRM
    /// insert, or a resize that narrows the grid.
    pub fn clear_dangling_wide_at_row_end(&mut self, row: usize, blank: TerminalCell) {
        if row >= self.rows || self.cols == 0 {
            return;
        }
        let last = row * self.cols + self.cols - 1;
        if self.cells[last].flags.wide() {
            self.extend_archive_content(row, self.cols);
            self.mark_row_changed(row);
            self.margin_origin[row] = MarginOrigin::Unknown;
            self.cells[last] = blank;
            self.set_underline_color(row, self.cols - 1..self.cols, Color::Default);
            self.erase_annotations(row, self.cols - 1..self.cols);
        }
    }

    /// Expand a valid overwrite span to include any adjacent wide partners.
    pub fn expanded_wide_span(&self, row: usize, cols: Range<usize>) -> Range<usize> {
        let start = cols.start.min(self.cols);
        let end = cols.end.min(self.cols);
        if row >= self.rows || start >= end {
            return start..end;
        }
        let offset = self.cells.physical_offset(row * self.cols);
        self.expand_physical_span(offset, start..end)
    }

    #[inline]
    fn expand_physical_span(&self, offset: usize, cols: Range<usize>) -> Range<usize> {
        let cells = &self.cells.storage[offset..offset + self.cols];
        let left = cols.start > 0 && cells[cols.start - 1].flags.wide();
        let right = cols.end < self.cols && cells[cols.end].flags.wide_continuation();
        cols.start - usize::from(left)..cols.end + usize::from(right)
    }

    /// Blank the partners left outside an overwrite span.
    pub fn repair_wide_edges(&mut self, row: usize, cols: Range<usize>, blank: TerminalCell) {
        let start = cols.start;
        let end = cols.end.min(self.cols);
        if row >= self.rows || start >= end {
            return;
        }
        let affected = self.expanded_wide_span(row, start..end);
        if affected.start < start {
            *self.get_mut(row, affected.start) = blank;
        }
        if affected.end > end {
            *self.get_mut(row, end) = blank;
        }
    }

    fn erase_wide_pair_touching(&mut self, row: usize, col: usize, blank: TerminalCell) {
        if col < self.cols && self.get(row, col).flags.wide_continuation() && col > 0 {
            *self.get_mut(row, col - 1) = blank;
            *self.get_mut(row, col) = blank;
        } else if col + 1 < self.cols && self.get(row, col).flags.wide() {
            *self.get_mut(row, col) = blank;
            *self.get_mut(row, col + 1) = blank;
        } else if col > 0 && self.get(row, col - 1).flags.wide() {
            *self.get_mut(row, col - 1) = blank;
            if col < self.cols {
                *self.get_mut(row, col) = blank;
            }
        }
    }

    /// Insert up to the remaining row width. Returns whether cells were edited.
    pub fn insert_blank_cells(
        &mut self,
        row: usize,
        col: usize,
        count: usize,
        blank: TerminalCell,
        policy: WideCellEditPolicy,
    ) -> bool {
        let count = count.min(self.cols.saturating_sub(col));
        if row >= self.rows || count == 0 {
            return false;
        }
        self.materialize_fresh_copy_row(row);
        match policy {
            WideCellEditPolicy::RepairSplitPairs => {
                if self.get(row, col).flags.wide_continuation() {
                    self.erase_cells(row, col..col + 1, blank);
                }
            }
            WideCellEditPolicy::ClearBoundaryPairs => {
                self.erase_wide_pair_touching(row, col, blank);
            }
        }
        let copy_padding = self.shifted_copy_padding(row, col..self.cols, count, true);
        self.invalidate_resized_wrap_rewrite(row);
        let line = self.row_cells_mut(row, col..self.cols);
        line.copy_within(..line.len() - count, count);
        line[..count].fill(blank);
        self.shift_underline_colors(row, col, count, true);
        let cols = self.cols;
        self.edit_annotations(row, |line| line.insert_columns(col, count, cols));
        self.clear_dangling_wide_at_row_end(row, blank);
        self.restore_copy_padding(row, copy_padding);
        true
    }

    /// Delete up to the remaining row width and fill the vacated cells.
    pub fn delete_cells(
        &mut self,
        row: usize,
        col: usize,
        count: usize,
        blank: TerminalCell,
        policy: WideCellEditPolicy,
    ) -> bool {
        let count = count.min(self.cols.saturating_sub(col));
        if row >= self.rows || count == 0 {
            return false;
        }
        self.materialize_fresh_copy_row(row);
        match policy {
            WideCellEditPolicy::RepairSplitPairs => {
                self.repair_wide_edges(row, col..col + count, blank);
            }
            WideCellEditPolicy::ClearBoundaryPairs => {
                self.erase_wide_pair_touching(row, col, blank);
                self.erase_wide_pair_touching(row, col + count, blank);
            }
        }
        let copy_padding = self.shifted_copy_padding(row, col..self.cols, count, false);
        self.invalidate_resized_wrap_rewrite(row);
        let line = self.row_cells_mut(row, col..self.cols);
        line.copy_within(count.., 0);
        let retained = line.len() - count;
        line[retained..].fill(blank);
        self.shift_underline_colors(row, col, count, false);
        self.edit_annotations(row, |line| line.delete_columns(col, count));
        self.restore_copy_padding(row, copy_padding);
        true
    }

    // A successful erase run to the physical right edge clears drawn cells.
    // Keep the dormant pre-resize proof on its existing publication path.
    pub(crate) fn recertify_right_erased_suffix(&mut self, row: usize, columns: Range<usize>) {
        if columns.end != self.cols || columns.is_empty() {
            return;
        }
        let Some(Some(padding)) = self.copy_padding.get_mut(row) else {
            return;
        };
        let active = padding.copy_floor < self.cols;
        let start = if active {
            // A wholly blank wrapped source contributes one selection cell.
            columns.start.max(1)
        } else {
            // A shrink can clip the entire earlier growth span. Its original
            // boundary survives, but there are no cells left to certify.
            if padding.growth_start >= self.cols {
                return;
            }
            columns.start.max(padding.growth_start)
        };
        let floor = if active {
            padding.copy_floor.min(start)
        } else {
            padding.copy_floor
        };
        if floor == padding.copy_floor && padding.cells[start..].iter().all(|&cell| cell) {
            return;
        }
        let padding = Arc::make_mut(padding);
        padding.copy_floor = floor;
        padding.cells[start..].fill(true);
        self.mark_row_changed(row);
    }

    /// The copy proof needs the physical damage span only on resized
    /// or freshly allocated rows. Erasure can materialize fresh padding.
    pub(crate) fn erase_hosted_right(&mut self, row: usize, start: usize, blank: TerminalCell) {
        let cols = start..self.cols;
        let changed = (self.copy_padding.get(row).is_some_and(Option::is_some)
            || self.fresh_copy_rows.get(row) == Some(&true))
        .then(|| self.expanded_wide_span(row, cols.clone()));
        self.erase_cells(row, cols, blank);
        if let Some(span) = changed {
            self.recertify_right_erased_suffix(row, span);
        }
    }

    /// Erase a row span and its wide partners. Callers select any protected runs.
    pub fn erase_cells(&mut self, row: usize, cols: Range<usize>, blank: TerminalCell) {
        let end = cols.end.min(self.cols);
        if row >= self.rows || cols.start >= end {
            return;
        }
        self.materialize_fresh_copy_row(row);
        if cols.start == 0 && end == self.cols {
            self.record_resized_wrap_rewrite(row, 0..end);
        }
        let right_partner = end < self.cols && self.get(row, end - 1).flags.wide();
        // Adjacent malformed leads and wide blanks can change the flags that
        // scalar erasure reads at the last selected cell.
        let scalar_edges = end < self.cols
            && (blank.flags.wide()
                || (right_partner && end - cols.start > 1 && self.get(row, end - 2).flags.wide()));
        if !scalar_edges {
            let mut start = cols.start;
            if start > 0 && self.get(row, start).flags.wide_continuation() {
                start -= 1;
            }
            let affected_end = end + usize::from(right_partner);
            self.row_cells_mut(row, start..affected_end).fill(blank);
            self.apply_painted_underline(row, start..affected_end, Color::Default);
            self.erase_annotations(row, start..affected_end);
            return;
        }
        for col in cols.start..end {
            let flags = self.get(row, col).flags;
            if col > 0 && flags.wide_continuation() {
                *self.get_mut(row, col - 1) = blank;
            }
            if col + 1 < self.cols && flags.wide() {
                *self.get_mut(row, col + 1) = blank;
            }
            *self.get_mut(row, col) = blank;
        }
    }

    /// Fill the physical grid while preserving row IDs and wrap flags.
    pub fn fill_cells(&mut self, cell: TerminalCell) {
        let cells = self.cells_mut();
        if cells.len() < 128 {
            cells.fill(cell);
        } else {
            // Grow the initialized prefix with bulk copies of typed cells.
            cells[0] = cell;
            let mut initialized = 1;
            while initialized < cells.len() {
                let count = initialized.min(cells.len() - initialized);
                let (prefix, remaining) = cells.split_at_mut(initialized);
                remaining[..count].copy_from_slice(&prefix[..count]);
                initialized += count;
            }
        }
        if cell == TerminalCell::DEFAULT {
            self.archive_content_ends.fill(0);
        }
        self.margin_origin.fill(Self::new_margin_origin(cell));
        self.resized_wrap_boundaries.clear();
    }

    pub(crate) fn seed_erased_copy_anchor(&mut self, row: usize) {
        if self.cols <= 1 {
            return;
        }
        // A wholly erased source contributes one selection cell if the
        // pre-erase deferred wrap is later restored.
        let mut cells = vec![true; self.cols];
        cells[0] = false;
        self.copy_padding.resize(self.rows, None);
        self.copy_padding[row] = Some(Arc::new(CopyPadding {
            growth_start: self.cols,
            copy_floor: 1,
            cells,
        }));
        self.mark_row_changed(row);
    }

    /// 是否为空
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    /// 调整网格大小
    pub fn resize(&mut self, new_rows: usize, new_cols: usize, default_cell: TerminalCell) {
        self.archive_certificates.clear();
        self.ascii_repaints = AsciiRepaints::default();
        if self.capture_revision != 0 {
            self.row_changes.resize(new_rows, self.capture_revision);
            self.row_changes.fill(self.capture_revision);
            self.last_row_change = self.capture_revision;
            self.scroll_origins_revision = 0;
        }
        let width_changed = self.cols != new_cols;
        if width_changed {
            for row in 0..self.rows {
                self.materialize_fresh_copy_row(row);
            }
        }
        if !self.fresh_copy_rows.is_empty() {
            self.fresh_copy_rows.resize(new_rows, false);
        }

        if !self.copy_padding.is_empty() {
            self.copy_padding.resize(new_rows, None);
            for padding in self.copy_padding.iter_mut().flatten() {
                Arc::make_mut(padding).cells.resize(new_cols, false);
            }
        }
        // Copy each surviving row in logical ring order. Only new columns
        // and rows need the erase pen, not every cell we are about to copy.
        let mut new_cells = Vec::with_capacity(new_rows * new_cols);
        let copy_rows = self.rows.min(new_rows);
        let copy_cols = self.cols.min(new_cols);
        for row in 0..copy_rows {
            let start = row * self.cols;
            // A mutable slice materializes deferred ASCII in the retiring
            // storage instead of allocating a snapshot just for this copy.
            let source = &mut self.cells[start..start + copy_cols];
            new_cells.extend_from_slice(source);
            if copy_cols < new_cols {
                new_cells.resize((row + 1) * new_cols, default_cell);
            }
        }
        new_cells.resize(new_rows * new_cols, default_cell);
        let blank_origin = Self::new_margin_origin(default_cell);
        self.margin_origin.resize(new_rows, blank_origin);
        if new_cols < self.cols && blank_origin == MarginOrigin::VirginDefault {
            // Narrowing changes which old cell is the margin. Only a
            // still-virgin blank row proves that new edge unused.
            for row in 0..copy_rows {
                if self.row_wrapped[row]
                    || self.margin_origin[row] != MarginOrigin::VirginDefault
                    || self[row]
                        .iter()
                        .any(|cell| *cell != TerminalCell::default())
                {
                    self.margin_origin[row] = MarginOrigin::Unknown;
                }
            }
        } else if width_changed {
            self.margin_origin.fill(blank_origin);
        } else if new_rows < self.rows && new_rows > 0 {
            self.margin_origin[new_rows - 1] = MarginOrigin::Unknown;
        }
        self.cells = GridCells::new(new_cells);
        // Legacy hosts can leave extra entries in this public vector.
        self.row_wrapped.truncate(copy_rows);
        self.row_wrapped.resize(new_rows, false);
        if !self.cursor_wrapped.is_empty() {
            self.cursor_wrapped.resize(new_rows, false);
        }
        if !self.resized_wrap_boundaries.is_empty() {
            self.resized_wrap_boundaries.resize(new_rows, None);
        }
        self.row_ids.resize(new_rows, RawRowId::UNTRACKED);
        if !self.underline_colors.is_empty() {
            self.underline_colors.resize_with(new_rows, || None);
            for colors in self.underline_colors.iter_mut().flatten() {
                colors.resize(new_cols, Color::Default);
            }
        }
        if !self.annotations.is_empty() {
            self.annotations.resize_with(new_rows, || None);
            if new_cols < self.cols {
                for row in 0..copy_rows {
                    self.erase_annotations(row, new_cols..self.cols);
                }
            }
        }
        if !self.archive_content_ends.is_empty() {
            self.archive_content_ends.resize(new_rows, new_cols);
            self.archive_content_ends.fill(new_cols);
        }
        self.rows = new_rows;
        self.cols = new_cols;
        if width_changed {
            self.mark_resized_wrapped_boundaries();
        }
        self.bump_identity_revision();
    }

    /// Resize using FrostLegacyV1's wide-pair repair and identity cadence.
    /// The original grid reserves an ID for every destination row, including
    /// the retained rows whose existing identities are copied forward.
    pub fn resize_frost_legacy(&mut self, rows: usize, cols: usize, blank: TerminalCell) {
        self.resize_frost::<false>(rows, cols, blank);
    }

    pub(crate) fn resize_frost<const RICH_TEXT: bool>(
        &mut self,
        rows: usize,
        cols: usize,
        blank: TerminalCell,
    ) {
        let retained = self.rows.min(rows);
        self.resize(rows, cols, blank);
        for row in 0..retained {
            let margin = self.margin_origin[row];
            // The whole-row mutable borrow invalidates every decoration. A
            // native cluster survives only if its physical owner does too.
            // resize() already clipped the right suffix. Keep text only,
            // sharing the live map unless an image must be stripped.
            let mut text = if RICH_TEXT {
                self.annotations
                    .get_mut(row)
                    .and_then(Option::take)
                    .filter(|map| map.has_text())
                    .map(|map| {
                        if map.images().next().is_some() {
                            Arc::new(map.text_only_archive())
                        } else {
                            map
                        }
                    })
            } else {
                None
            };
            let line = &mut self[row];
            for col in 0..cols {
                if line[col].flags.wide()
                    && (col + 1 >= cols || !line[col + 1].flags.wide_continuation())
                {
                    line[col] = blank;
                    RowAnnotations::erase_shared(&mut text, col..col + 1);
                }
            }
            for col in 0..cols {
                if line[col].flags.wide_continuation() && (col == 0 || !line[col - 1].flags.wide())
                {
                    line[col] = blank;
                    RowAnnotations::erase_shared(&mut text, col..col + 1);
                }
            }
            // Taking the mutable row clears the previous proof. Restore it
            // only when resize and wide-pair repair left the exact edge intact.
            if matches!(margin, MarginOrigin::VirginDefault | MarginOrigin::WideGap)
                && line.last() == Some(&TerminalCell::default())
            {
                self.margin_origin[row] = margin;
            }
            if text.is_some() {
                self.annotations[row] = text;
            }
        }
        for (row, id) in self.row_ids.iter_mut().enumerate() {
            let fresh = RawRowId::allocate_process_unique();
            if row >= retained {
                *id = fresh;
            }
        }
    }

    pub(crate) fn make_room_for_backfilled_history(&mut self, count: usize) {
        let end = self.rows - count;
        let margins = self.margin_origin[..end].to_vec();
        self.shift_rows(
            RegionDirection::Down,
            0..=self.rows - 1,
            count,
            TerminalCell::default(),
            RegionWrapPolicy::MoveWithRows,
            || RawRowId::UNTRACKED,
        );
        // Backfill repositions unchanged rows. Keep their margin proofs.
        self.margin_origin[count..].copy_from_slice(&margins);
    }

    /// 向上滚动 n 行:丢弃顶部 n 行,其余行上移,底部补 blank。缩小高度前调用,
    /// 把底部内容(光标行/近期输出)上移保留;调用方负责把被丢弃的顶部行存入 scrollback。
    pub fn scroll_up_by(&mut self, n: usize, blank: TerminalCell) {
        self.shift_rows(
            RegionDirection::Up,
            0..=self.rows.saturating_sub(1),
            n,
            blank,
            RegionWrapPolicy::MoveWithRows,
            || RawRowId::UNTRACKED,
        );
    }

    /// 获取mut访问所有行
    pub fn iter_mut(&mut self) -> std::slice::ChunksMut<'_, TerminalCell> {
        let columns = self.cols;
        self.cells_mut().chunks_mut(columns)
    }

    /// 获取只读访问所有行
    pub fn iter(&self) -> GridRows<'_> {
        self.cells.iter_rows(self.cols)
    }
}

impl AsRef<TerminalGrid> for TerminalGrid {
    fn as_ref(&self) -> &TerminalGrid {
        self
    }
}

impl std::ops::Index<usize> for TerminalGrid {
    type Output = [TerminalCell];
    fn index(&self, row: usize) -> &[TerminalCell] {
        let start = row * self.cols;
        &self.cells[start..start + self.cols]
    }
}

impl std::ops::IndexMut<usize> for TerminalGrid {
    fn index_mut(&mut self, row: usize) -> &mut [TerminalCell] {
        self.extend_archive_content(row, self.cols);
        self.mark_row_changed(row);
        self.invalidate_resized_wrap_rewrite(row);
        self.take_fresh_copy_row(row);
        self.clear_copy_padding(row, 0..self.cols);
        self.margin_origin[row] = MarginOrigin::Unknown;
        if let Some(colors) = self.underline_colors.get_mut(row) {
            *colors = None;
        }
        if let Some(line) = self.annotations.get_mut(row) {
            *line = None;
        }
        let start = row * self.cols;
        &mut self.cells[start..start + self.cols]
    }
}

const DEFAULT_COLOR_TAG: u8 = 18;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Color {
    Black,
    Red,
    Green,
    Yellow,
    Blue,
    Magenta,
    Cyan,
    White,
    BrightBlack,
    BrightRed,
    BrightGreen,
    BrightYellow,
    BrightBlue,
    BrightMagenta,
    BrightCyan,
    BrightWhite,
    Indexed(u8),
    Rgb(u8, u8, u8),
    Default = DEFAULT_COLOR_TAG,
}

impl Color {
    /// Palette slot shared by named ANSI and explicit indexed colors.
    /// Direct RGB and the foreground/background defaults bypass the palette.
    #[inline]
    pub fn palette_index(self) -> Option<u8> {
        match self {
            Self::Rgb(..) | Self::Default => None,
            Self::Indexed(index) => Some(index),
            // The first sixteen discriminants follow ANSI palette order.
            _ => Some(self.tag()),
        }
    }

    #[inline]
    fn tag(&self) -> u8 {
        // SAFETY: A repr(u8) enum's discriminant occupies its initialized first byte.
        unsafe { *core::ptr::from_ref(self).cast::<u8>() }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    Block, // 0 or 1 - block cursor (default)
    Underline, // 2 - underline cursor
    Beam,      // 3 - beam/vertical line cursor
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum UnderlineStyle {
    #[default]
    None,
    Single,
    Double,
    Curly,  // SGR 4:3
    Dotted, // SGR 4:4
    Dashed, // SGR 4:5
}

/// Packed style flags in a u16 bitfield (includes wide character bits).
/// Layout:
///   bit 0: bold
///   bit 1: italic
///   bit 2-4: underline style (0-5; private 6 retains both basic underline bits)
///   bit 5: inverse
///   bit 6: dim
///   bit 7: blink
///   bit 8: strikethrough
///   bit 9: wide
///   bit 10: wide_continuation
///   bit 11: protected (DECSCA)
///   bit 12: a printed space, distinct from erase padding
///   bits 12–13 together distinguish printed spaces, tab padding, and drawn
///   spaces that do not change history trimming
///   bits 14-15: overline and conceal
#[derive(Clone, Copy, PartialEq, Eq, Default)]
#[repr(transparent)]
pub struct StyleFlags(u16);

impl std::fmt::Debug for StyleFlags {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StyleFlags")
            .field("bold", &self.bold())
            .field("italic", &self.italic())
            .field("underline", &self.underline())
            .field("inverse", &self.inverse())
            .field("dim", &self.dim())
            .field("blink", &self.blink())
            .field("strikethrough", &self.strikethrough())
            .field("protected", &self.protected())
            .finish()
    }
}

const BOLD_BIT: u16 = 1 << 0;
const ITALIC_BIT: u16 = 1 << 1;
const UNDERLINE_SHIFT: u32 = 2;
const UNDERLINE_MASK: u16 = 0b111 << 2;
const COMBINED_UNDERLINE_VALUE: u16 = 6;
const COMBINED_UNDERLINE: u16 = COMBINED_UNDERLINE_VALUE << UNDERLINE_SHIFT;
const INVERSE_BIT: u16 = 1 << 5;
const DIM_BIT: u16 = 1 << 6;
const BLINK_BIT: u16 = 1 << 7;
const STRIKETHROUGH_BIT: u16 = 1 << 8;
const WIDE_BIT: u16 = 1 << 9;
const WIDE_CONT_BIT: u16 = 1 << 10;
const PROTECTED_BIT: u16 = 1 << 11;
const PRINTED_SPACE_BIT: u16 = 1 << 12;
const TAB_PADDING_BIT: u16 = 1 << 13;
const OVERLINE_BIT: u16 = 1 << 14;
const CONCEALED_BIT: u16 = 1 << 15;

/// A command's DEC rendition edits, compiled once for all affected cells.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RectangularRendition {
    keep: u16,
    xor: u16,
    underline: RectangularUnderline,
}

#[derive(Clone, Copy, Debug)]
enum RectangularUnderline {
    Preserve { toggle: bool },
    Constant { enabled: bool },
}

impl RectangularRendition {
    pub(crate) fn compile(params: &[u16], reverse: bool, hosted: bool) -> Self {
        let mut result = Self {
            keep: u16::MAX,
            xor: 0,
            underline: RectangularUnderline::Preserve { toggle: false },
        };
        for &parameter in if params.is_empty() { &[0][..] } else { params } {
            let (bits, underline) = match parameter {
                0 => (BOLD_BIT | BLINK_BIT | INVERSE_BIT, true),
                1 | 22 if !reverse || parameter == 1 => (BOLD_BIT, false),
                4 | 24 if !reverse || parameter == 4 => (0, true),
                5 | 25 if !reverse || parameter == 5 => (BLINK_BIT, false),
                7 | 27 if !reverse || parameter == 7 => (INVERSE_BIT, false),
                8 | 28 if hosted && (!reverse || parameter == 8) => (CONCEALED_BIT, false),
                _ => continue,
            };
            if reverse {
                result.xor ^= bits;
                if underline {
                    result.underline = match result.underline {
                        RectangularUnderline::Preserve { toggle } => {
                            RectangularUnderline::Preserve { toggle: !toggle }
                        }
                        RectangularUnderline::Constant { enabled } => {
                            RectangularUnderline::Constant { enabled: !enabled }
                        }
                    };
                }
            } else {
                let enabled = matches!(parameter, 1 | 4 | 5 | 7 | 8);
                result.keep &= !bits;
                if enabled {
                    result.xor |= bits;
                } else {
                    result.xor &= !bits;
                }
                if underline {
                    result.underline = RectangularUnderline::Constant { enabled };
                }
            }
        }
        result
    }

    pub(crate) fn apply(self, flags: StyleFlags, hosted: bool) -> StyleFlags {
        let mut result = StyleFlags((flags.0 & self.keep) ^ self.xor);
        // DEC rectangular rendition edits address the basic underscore bit.
        // Hosted SGR can store it alongside the independent double underline.
        let keep_double = hosted && flags.double_underline();
        let enabled = match self.underline {
            RectangularUnderline::Preserve { toggle: false } => return result,
            RectangularUnderline::Preserve { toggle: true } if keep_double => {
                !flags.single_underline()
            }
            RectangularUnderline::Preserve { toggle: true } => {
                flags.underline() == UnderlineStyle::None
            }
            RectangularUnderline::Constant { enabled } => enabled,
        };
        if keep_double {
            result.set_basic_underline_component(false, enabled);
        } else {
            result.set_underline(if enabled {
                UnderlineStyle::Single
            } else {
                UnderlineStyle::None
            });
        }
        result
    }
}

impl StyleFlags {
    pub(crate) fn common_sgr(self, other: Self) -> Self {
        let mut mask = BOLD_BIT
            | ITALIC_BIT
            | INVERSE_BIT
            | DIM_BIT
            | BLINK_BIT
            | STRIKETHROUGH_BIT
            | OVERLINE_BIT
            | CONCEALED_BIT;
        if (self.0 ^ other.0) & UNDERLINE_MASK == 0 {
            mask |= UNDERLINE_MASK;
        }
        let combined_common = match (self.0 & UNDERLINE_MASK, other.0 & UNDERLINE_MASK) {
            (COMBINED_UNDERLINE, raw) | (raw, COMBINED_UNDERLINE)
                if raw == 1 << UNDERLINE_SHIFT || raw == 2 << UNDERLINE_SHIFT =>
            {
                raw
            }
            _ => 0,
        };
        Self((self.0 & other.0 & mask) | combined_common)
    }

    /// Remove attributes that describe the contents of one cell.
    pub(crate) fn clear_cell_contents(&mut self) {
        self.0 &= !(WIDE_BIT | WIDE_CONT_BIT | PRINTED_SPACE_BIT | TAB_PADDING_BIT);
    }

    /// Renderable attributes without live cell geometry or protection.
    pub(crate) fn archive_rendition(self) -> Self {
        Self(
            self.0
                & (BOLD_BIT
                    | ITALIC_BIT
                    | UNDERLINE_MASK
                    | INVERSE_BIT
                    | DIM_BIT
                    | BLINK_BIT
                    | STRIKETHROUGH_BIT
                    | OVERLINE_BIT
                    | CONCEALED_BIT),
        )
    }

    pub(crate) fn resolve_wide_tail_paint(self, lead: Self) -> Self {
        if self.archive_rendition() == Self::default() && !self.tab_padding() {
            Self(self.0 | lead.archive_rendition().0)
        } else {
            self
        }
    }

    fn with_explicit_wide_tail_paint(self) -> Self {
        debug_assert!(self.wide_continuation());
        // Space provenance is unused on a wide continuation. The tab pattern
        // distinguishes explicit paint from paint inherited from its lead,
        // even when the archive drops a blink-only rendition.
        Self(self.0 | PRINTED_SPACE_BIT | TAB_PADDING_BIT)
    }

    #[inline(always)]
    pub fn new() -> Self {
        Self(0)
    }

    /// Whether this cell has only ordinary text occupancy flags. Rendition,
    /// protection, and wide-cell geometry all disqualify plain text.
    #[inline]
    pub fn is_plain_text(&self) -> bool {
        self.0 & !(PRINTED_SPACE_BIT | TAB_PADDING_BIT) == 0
    }

    #[inline(always)]
    pub fn bold(&self) -> bool {
        self.0 & BOLD_BIT != 0
    }
    #[inline(always)]
    pub fn italic(&self) -> bool {
        self.0 & ITALIC_BIT != 0
    }
    #[inline(always)]
    pub fn underline(&self) -> UnderlineStyle {
        match (self.0 & UNDERLINE_MASK) >> UNDERLINE_SHIFT {
            1 => UnderlineStyle::Single,
            2 | COMBINED_UNDERLINE_VALUE => UnderlineStyle::Double,
            3 => UnderlineStyle::Curly,
            4 => UnderlineStyle::Dotted,
            5 => UnderlineStyle::Dashed,
            _ => UnderlineStyle::None,
        }
    }
    pub(crate) fn single_underline(self) -> bool {
        matches!(
            (self.0 & UNDERLINE_MASK) >> UNDERLINE_SHIFT,
            1 | COMBINED_UNDERLINE_VALUE
        )
    }
    pub(crate) fn double_underline(self) -> bool {
        matches!(
            (self.0 & UNDERLINE_MASK) >> UNDERLINE_SHIFT,
            2 | COMBINED_UNDERLINE_VALUE
        )
    }
    pub(crate) fn copy_underline(&mut self, source: Self) {
        self.0 = (self.0 & !UNDERLINE_MASK) | (source.0 & UNDERLINE_MASK);
    }
    pub(crate) fn set_basic_underline_component(&mut self, double: bool, enabled: bool) {
        let style = self.underline();
        if matches!(
            style,
            UnderlineStyle::Curly | UnderlineStyle::Dotted | UnderlineStyle::Dashed
        ) {
            if double && !enabled {
                return;
            }
            self.set_underline(if enabled {
                if double {
                    UnderlineStyle::Double
                } else {
                    UnderlineStyle::Single
                }
            } else {
                UnderlineStyle::None
            });
            return;
        }
        let single = if double {
            self.single_underline()
        } else {
            enabled
        };
        let double = if double {
            enabled
        } else {
            self.double_underline()
        };
        let raw = match (single, double) {
            (false, false) => 0,
            (true, false) => 1,
            (false, true) => 2,
            (true, true) => COMBINED_UNDERLINE_VALUE,
        };
        self.0 = (self.0 & !UNDERLINE_MASK) | (raw << UNDERLINE_SHIFT);
    }
    #[inline(always)]
    pub fn inverse(&self) -> bool {
        self.0 & INVERSE_BIT != 0
    }
    #[inline(always)]
    pub fn dim(&self) -> bool {
        self.0 & DIM_BIT != 0
    }
    #[inline(always)]
    pub fn blink(&self) -> bool {
        self.0 & BLINK_BIT != 0
    }
    #[inline(always)]
    pub fn strikethrough(&self) -> bool {
        self.0 & STRIKETHROUGH_BIT != 0
    }
    pub fn overline(&self) -> bool {
        self.0 & OVERLINE_BIT != 0
    }
    pub fn concealed(&self) -> bool {
        self.0 & CONCEALED_BIT != 0
    }
    pub fn set_overline(&mut self, enabled: bool) {
        self.0 = (self.0 & !OVERLINE_BIT) | if enabled { OVERLINE_BIT } else { 0 };
    }
    pub fn set_concealed(&mut self, enabled: bool) {
        self.0 = (self.0 & !CONCEALED_BIT) | if enabled { CONCEALED_BIT } else { 0 };
    }
    #[inline(always)]
    pub fn wide(&self) -> bool {
        self.0 & WIDE_BIT != 0
    }
    #[inline(always)]
    pub fn wide_continuation(&self) -> bool {
        self.0 & WIDE_CONT_BIT != 0
    }
    #[inline(always)]
    pub fn protected(&self) -> bool {
        self.0 & PROTECTED_BIT != 0
    }

    pub(crate) fn printed_space(&self) -> bool {
        self.0 & PRINTED_SPACE_BIT != 0
    }

    pub(crate) fn tab_padding(&self) -> bool {
        self.0 & (PRINTED_SPACE_BIT | TAB_PADDING_BIT) == (PRINTED_SPACE_BIT | TAB_PADDING_BIT)
    }

    pub(crate) fn untracked_drawn_space(&self) -> bool {
        self.0 & (PRINTED_SPACE_BIT | TAB_PADDING_BIT) == TAB_PADDING_BIT
    }

    pub(crate) fn mark_untracked_drawn_space(&mut self) {
        self.0 = (self.0 & !PRINTED_SPACE_BIT) | TAB_PADDING_BIT;
    }

    fn set_printed_space(&mut self, printed: bool) {
        if printed {
            self.0 |= PRINTED_SPACE_BIT;
        } else {
            self.0 &= !PRINTED_SPACE_BIT;
        }
    }

    fn set_tab_padding(&mut self, tab: bool) {
        if tab {
            self.0 |= TAB_PADDING_BIT;
        } else {
            self.0 &= !TAB_PADDING_BIT;
        }
    }

    #[inline(always)]
    pub fn set_bold(&mut self, v: bool) {
        if v {
            self.0 |= BOLD_BIT;
        } else {
            self.0 &= !BOLD_BIT;
        }
    }
    #[inline(always)]
    pub fn set_italic(&mut self, v: bool) {
        if v {
            self.0 |= ITALIC_BIT;
        } else {
            self.0 &= !ITALIC_BIT;
        }
    }
    #[inline(always)]
    pub fn set_underline(&mut self, v: UnderlineStyle) {
        self.0 = (self.0 & !UNDERLINE_MASK) | ((v as u16) << UNDERLINE_SHIFT);
    }
    #[inline(always)]
    pub fn set_inverse(&mut self, v: bool) {
        if v {
            self.0 |= INVERSE_BIT;
        } else {
            self.0 &= !INVERSE_BIT;
        }
    }
    #[inline(always)]
    pub fn set_dim(&mut self, v: bool) {
        if v {
            self.0 |= DIM_BIT;
        } else {
            self.0 &= !DIM_BIT;
        }
    }
    #[inline(always)]
    pub fn set_blink(&mut self, v: bool) {
        if v {
            self.0 |= BLINK_BIT;
        } else {
            self.0 &= !BLINK_BIT;
        }
    }
    #[inline(always)]
    pub fn set_strikethrough(&mut self, v: bool) {
        if v {
            self.0 |= STRIKETHROUGH_BIT;
        } else {
            self.0 &= !STRIKETHROUGH_BIT;
        }
    }
    #[inline(always)]
    pub fn set_wide(&mut self, v: bool) {
        if v {
            self.0 |= WIDE_BIT;
        } else {
            self.0 &= !WIDE_BIT;
        }
    }
    #[inline(always)]
    pub fn set_wide_continuation(&mut self, v: bool) {
        if v {
            self.0 |= WIDE_CONT_BIT;
        } else {
            self.0 &= !WIDE_CONT_BIT;
        }
    }
    #[inline(always)]
    pub fn set_protected(&mut self, v: bool) {
        if v {
            self.0 |= PROTECTED_BIT;
        } else {
            self.0 &= !PROTECTED_BIT;
        }
    }

    #[inline(always)]
    pub fn is_default_style(&self) -> bool {
        self.0 & 0x1FF == 0
    }
}

/// Stable identity of one retained physical raw row. Zero means the row is
/// deliberately untracked (allocator exhausted); it never aliases a real id.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RawRowId(u64);

impl RawRowId {
    pub const UNTRACKED: Self = Self(0);

    /// Allocate within the process-wide row identity domain used by Frost.
    /// Session-local domains can use their own allocator and `RawRowId::new`.
    #[allow(deprecated)] // fetch_update supports the engine's Rust 1.86 MSRV.
    pub fn allocate_process_unique() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
            next.checked_add(1)
        })
        .map(Self::new)
        .unwrap_or(Self::UNTRACKED)
    }

    #[allow(dead_code)] // Public library accessor; binary keeps the id opaque.
    pub const fn get(self) -> Option<u64> {
        if self.0 == 0 {
            None
        } else {
            Some(self.0)
        }
    }

    pub const fn is_tracked(self) -> bool {
        self.0 != 0
    }

    pub const fn new(value: u64) -> Self {
        Self(value)
    }
}

#[cfg(test)]
#[test]
fn structural_grid_revision_stays_nonzero_after_wrap() {
    let mut grid = TerminalGrid::new(2, 2);
    grid.identity_revision = u64::MAX;
    grid.scroll_up_by(1, TerminalCell::default());
    assert_eq!(grid.identity_revision(), 1);
    grid.resize(2, 3, TerminalCell::default());
    assert_eq!(grid.identity_revision(), 2);
}

#[cfg(test)]
#[test]
fn scroll_ring_preserves_flat_access_through_wrap_and_resize() {
    let (rows, cols) = (12, 8);
    let mut grid = TerminalGrid::new(rows, cols);
    let mut expected: Vec<TerminalCell> = (0..rows * cols)
        .map(|cell| TerminalCell {
            character: char::from(b'a' + (cell % 26) as u8),
            ..TerminalCell::default()
        })
        .collect();
    grid.cells_mut().copy_from_slice(&expected);
    let blank = TerminalCell {
        background: Color::Rgb(1, 2, 3),
        ..TerminalCell::default()
    };
    let mut wrapped = false;
    for step in 0..rows * 2 {
        let before = grid.cells.start;
        grid.scroll_up_by(1, blank);
        wrapped |= grid.cells.start < before;
        expected.rotate_left(cols);
        expected[(rows - 1) * cols..].fill(blank);
        assert!(grid.iter().flatten().eq(&expected));

        if step == 0 {
            assert_ne!(grid.cells.start, 0);
            let cloned = grid.clone();
            assert_eq!(cloned.cells.start, 0);
            assert_eq!(cloned.cells.storage.len(), expected.len());
            assert!(cloned.iter().flatten().eq(&expected));

            grid.shift_rows(
                RegionDirection::Down,
                1..=2,
                1,
                blank,
                RegionWrapPolicy::KeepPhysicalIndices,
                || RawRowId::UNTRACKED,
            );
            expected[cols..3 * cols].rotate_right(cols);
            expected[cols..2 * cols].fill(blank);
        }
        grid.get_mut(rows - 1, cols - 1).character = 'z';
        expected[rows * cols - 1].character = 'z';
        assert!(grid.iter().flatten().eq(&expected));
    }
    assert!(wrapped);
    assert_eq!(grid.cells_mut(), expected.as_slice());
    assert_eq!(grid.cells.start, 0);
    grid.iter_mut().next_back().unwrap()[cols - 1].character = 'b';
    expected[rows * cols - 1].character = 'b';

    grid.scroll_up_by(1, blank);
    expected.rotate_left(cols);
    grid.resize(2, cols - 1, blank);
    assert_eq!(grid.cells.start, 0);
    assert_eq!(&grid[0], &expected[..cols - 1]);
    assert_eq!(&grid[1], &expected[cols..2 * cols - 1]);
}

#[cfg(test)]
#[test]
fn resize_copies_pending_ring_rows_and_erases_only_exposed_cells() {
    let blank = TerminalCell {
        background: Color::Rgb(10, 20, 30),
        ..TerminalCell::default()
    };
    for (rows, cols) in [(7, 3), (12, 20), (8, 11), (9, 16)] {
        let mut grid = TerminalGrid::with_row_ids(9, 16, RawRowId::allocate_process_unique);
        grid.track_printed_spaces = true;
        grid.scroll_ascii_lines(
            &[b"A B ", b"Second", b"THIRD", b"four", b"Last"],
            6,
            TerminalCell::DEFAULT,
            TerminalCell::DEFAULT,
            true,
            RawRowId::allocate_process_unique,
        );
        grid.row_wrapped[4] = true;
        grid.row_wrapped.push(true); // Not a physical row, even after growth.
        let held = grid.capture_row_cells(3);
        let before = grid.clone();
        grid.resize(rows, cols, blank);
        assert_eq!(grid.cells.storage.capacity(), rows * cols);
        assert_eq!(held.as_ref(), &before[3]);
        assert_eq!(
            grid.wrap_margin(4),
            if cols == 16 {
                WrapMargin::Unknown
            } else {
                WrapMargin::Resized
            }
        );
        for row in 0..rows {
            let kept = if row < before.rows() { cols.min(16) } else { 0 };
            if kept != 0 {
                assert_eq!(&grid[row][..kept], &before[row][..kept]);
            }
            assert!(grid[row][kept..].iter().all(|cell| *cell == blank));
            assert_eq!(grid.row_id(row), before.row_id(row));
            assert_eq!(grid.row_wrapped[row], row == 4);
        }
    }
}

#[cfg(test)]
#[test]
fn full_screen_scroll_storage_stays_fixed_across_wraps() {
    let (rows, cols) = (40, 120);
    let visible = rows * cols;
    let blank = TerminalCell::default();
    let mut grid = TerminalGrid::new(rows, cols);
    let pointer = grid.cells.storage.as_ptr();

    for step in 0..rows * 2 {
        grid.scroll_up_by(1, blank);
        assert_eq!(grid.cells.start, ((step + 1) % rows) * cols);
        assert_eq!(grid.cells.storage.capacity(), visible);
        assert_eq!(grid.cells.storage.as_ptr(), pointer);
    }
}

#[cfg(test)]
#[test]
fn scrolling_a_region_preserves_stationary_cells_across_ring_wraps() {
    const ROWS: usize = 40;
    const COLS: usize = 96;
    let mut grid = TerminalGrid::new(ROWS, COLS);
    let mut expected: Vec<TerminalCell> = (0..ROWS * COLS)
        .map(|cell| TerminalCell {
            character: char::from(b'a' + (cell % 26) as u8),
            ..TerminalCell::default()
        })
        .collect();
    grid.cells_mut().copy_from_slice(&expected);
    let blank = TerminalCell {
        background: Color::Rgb(1, 2, 3),
        ..TerminalCell::default()
    };

    for (direction, top, end, count) in [
        (RegionDirection::Up, 1, ROWS - 2, 1),
        (RegionDirection::Down, 2, ROWS - 1, 3),
    ] {
        let mut advanced = false;
        let mut retreated = false;
        for i in 0..ROWS * 3 {
            let row = top + i % (end - top);
            let character = char::from(b'A' + (i % 26) as u8);
            grid.get_mut(row, 0).character = character;
            expected[row * COLS].character = character;

            let previous = grid.cells.start;
            assert_eq!(
                grid.shift_rows(
                    direction,
                    top..=end - 1,
                    count,
                    blank,
                    RegionWrapPolicy::MoveWithRows,
                    || RawRowId::UNTRACKED,
                ),
                Some(top..end)
            );
            advanced |= grid.cells.start > previous;
            retreated |= grid.cells.start < previous;

            let region = &mut expected[top * COLS..end * COLS];
            let shift = count * COLS;
            match direction {
                RegionDirection::Up => {
                    region.rotate_left(shift);
                    let blank_start = region.len() - shift;
                    region[blank_start..].fill(blank);
                }
                RegionDirection::Down => {
                    region.rotate_right(shift);
                    region[..shift].fill(blank);
                }
            }
            assert!(
                grid.iter().flatten().eq(&expected),
                "{direction:?} step {i}"
            );
            assert_eq!(grid.cells.storage.capacity(), expected.len());
        }
        assert!(advanced && retreated, "{direction:?} must slide and wrap");
    }
}

#[cfg(test)]
#[test]
fn scroll_ring_agrees_with_flat_rows_at_each_wrap_position() {
    const ROWS: usize = 6;
    const COLS: usize = 7;
    let cells = (0..ROWS * COLS)
        .map(|index| TerminalCell {
            character: char::from(b'A' + index as u8),
            ..TerminalCell::default()
        })
        .collect::<Vec<_>>();
    let blank = TerminalCell {
        background: Color::Rgb(15, 16, 17),
        ..TerminalCell::default()
    };
    for offset in 0..ROWS {
        for top in 0..ROWS {
            for end in top + 1..=ROWS {
                for count in 1..=end - top {
                    for direction in [RegionDirection::Up, RegionDirection::Down] {
                        let mut grid = TerminalGrid::new(ROWS, COLS);
                        grid.cells.storage.copy_from_slice(&cells);
                        grid.cells.start = offset * COLS;
                        let mut expected = cells.clone();
                        expected.rotate_left(offset * COLS);
                        let region = &mut expected[top * COLS..end * COLS];
                        match direction {
                            RegionDirection::Up => {
                                region.rotate_left(count * COLS);
                                let retained = region.len() - count * COLS;
                                region[retained..].fill(blank);
                            }
                            RegionDirection::Down => {
                                region.rotate_right(count * COLS);
                                region[..count * COLS].fill(blank);
                            }
                        }
                        grid.shift_rows(
                            direction,
                            top..=end - 1,
                            count,
                            blank,
                            RegionWrapPolicy::MoveWithRows,
                            || RawRowId::UNTRACKED,
                        );
                        assert!(
                            grid.iter().flatten().eq(&expected),
                            "{direction:?}, offset={offset}, rows={top}..{end}, count={count}"
                        );
                        assert!(grid.iter().rev().eq(expected.chunks(COLS).rev()));
                        let mut iter = grid.iter();
                        assert_eq!(iter.len(), ROWS);
                        assert_eq!(iter.nth(1), Some(&expected[COLS..2 * COLS]));
                        assert_eq!(iter.nth_back(1), Some(&expected[4 * COLS..5 * COLS]));
                        assert_eq!(iter.len(), 2);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn full_up_scroll_blanks_wide_rows_at_the_ring_boundary() {
    let cols = 129;
    let blank = TerminalCell::default();
    let cells = ['a', 'b', 'c', 'd']
        .into_iter()
        .flat_map(|character| std::iter::repeat_n(TerminalCell { character, ..blank }, cols))
        .collect::<Vec<_>>();

    for start in [0, cols, 2 * cols, 3 * cols] {
        for count in [cols, 2 * cols] {
            let mut grid = GridCells::new(cells.clone());
            grid.start = start;
            let mut expected = cells.clone();
            expected.rotate_left(start);
            expected.rotate_left(count);
            let blank_start = expected.len() - count;
            expected[blank_start..].fill(blank);

            grid.slide_up(0..cells.len(), count, blank);
            assert_eq!(grid.start, (start + count) % cells.len());
            assert!(grid.iter_rows(cols).flatten().eq(expected.iter()));
        }
    }
}

#[cfg(test)]
#[test]
fn short_counted_region_scrolls_use_the_existing_storage() {
    let (rows, cols) = (24, 132);
    let mut grid = TerminalGrid::new(rows, cols);
    for direction in [RegionDirection::Up, RegionDirection::Down] {
        assert_eq!(
            grid.shift_rows(
                direction,
                1..=rows - 2,
                4,
                TerminalCell::default(),
                RegionWrapPolicy::MoveWithRows,
                || RawRowId::UNTRACKED,
            ),
            Some(1..rows - 1)
        );
        assert_eq!(grid.cells.start, 0);
        assert_eq!(grid.cells.storage.capacity(), rows * cols);
    }
}

#[derive(Clone, Debug)]
pub struct ScrollbackLine {
    data: CompressedLineData,
    pub is_wrapped: bool,
    archive_flags: u8,
    cols: u16,
    /// Number of cells retained when historical soft-wrapped rows are joined
    /// before being split at the current terminal width.  Computing this when
    /// the line is compressed lets viewport reflow count rows without first
    /// allocating and decoding every line in the scrollback tail.
    reflow_content_len: u16,
    /// Physical columns containing wide-character continuation cells inside
    /// the exact prefix retained by projection reflow. Keeping this compact
    /// geometry beside the compressed row lets the projection planner avoid
    /// decoding historical cells merely to preserve wide glyph boundaries.
    reflow_wide_continuations: ArchiveGeometry,
    // Geometry occupies the prefix; packed drawn-space occupancy follows it.
    reflow_wide_count: u16,
    raw_row_id: RawRowId,
}

const ARCHIVE_PRINTED_SPACES: u8 = 1 << 1;
const ARCHIVE_EXTENDED_RENDITION: u8 = 1 << 3;
const ARCHIVE_PLAIN_ASCII: u8 = 1 << 4;
// Unlike the per-cell rendition bits below, these are in the row header.
const ARCHIVE_UNPROVEN_WRAP_EDGE: u8 = 1 << 5;
const ARCHIVE_UNCERTAIN_REFERENCE: u8 = 1 << 6;
const ARCHIVE_CELL_OVERLINE: u8 = 1 << 5;
const ARCHIVE_CELL_CONCEALED: u8 = 1 << 6;
const ARCHIVE_PLAIN_DRAWN_SPACES: u8 = 1 << 7;
const ARCHIVE_SCRATCH_LIMIT: usize = 8 * 1024;
const ARCHIVE_ERASE_BLOCK_CELLS: usize = 8;
const ARCHIVE_COLOR_DEFAULT: u8 = 0;
const ARCHIVE_COLOR_RGB: u8 = 18;
// Fit short text in the space already required by the String variant.
const INLINE_PLAIN_BYTES: usize = size_of::<String>();
// The existing row union can hold a String, a trailing-column count and
// variant metadata. Keep the payload inline up to one byte for its length.
const INLINE_ENCODED_BYTES: usize = size_of::<String>() + size_of::<usize>() - 2;
// The SmallVec union's heap member uses two machine words. The inline
// coordinates and drawn-space words fit in the same footprint.
const INLINE_ARCHIVE_GEOMETRY_WORDS: usize = size_of::<usize>();
type ArchiveGeometry = SmallVec<[u16; INLINE_ARCHIVE_GEOMETRY_WORDS]>;

#[derive(Clone, Debug)]
enum CompressedLineData {
    Plain(String, u16),
    InlinePlain(inline_plain::Text, u16),
    InlineEncoded {
        len: u8,
        bytes: [u8; INLINE_ENCODED_BYTES],
    },
    Encoded(Box<[u8]>),
    // An encoded payload and its annotation owner fit in the row entry.
    AnnotatedEncoded {
        bytes: Box<[u8]>,
        annotations: Arc<RowAnnotations>,
    },
    Decorated {
        data: Box<DecoratedLineData>,
        // Projection needs this bound for every hard row during a cold scan.
        underline_end: u16,
    },
    CopySuffix(Box<CopySuffixLineData>),
    Revivable(Box<RevivableLineData>),
}

// Rare physical-growth copy metadata must not enlarge every archived row.
#[derive(Clone, Debug)]
struct CopySuffixLineData {
    base: CompressedLineData,
    start: u16,
}

#[derive(Clone, Debug)]
struct RevivableLineData {
    base: CompressedLineData,
    cursor_wrapped: bool,
    protected: Box<[u16]>,
}

#[derive(Clone, Debug)]
struct DecoratedLineData {
    base: CompressedLineData,
    underline_colors: Box<[UnderlineColorRun]>,
    annotations: Option<Arc<RowAnnotations>>,
}

impl CompressedLineData {
    fn inline_encoded(data: &[u8]) -> Self {
        let mut bytes = [0; INLINE_ENCODED_BYTES];
        bytes[..data.len()].copy_from_slice(data);
        Self::InlineEncoded {
            len: data.len() as u8,
            bytes,
        }
    }

    #[inline]
    fn encoded_slice(bytes: &[u8]) -> Self {
        if bytes.len() <= INLINE_ENCODED_BYTES {
            Self::inline_encoded(bytes)
        } else {
            Self::Encoded(Box::from(bytes))
        }
    }

    #[inline]
    fn encoded(bytes: Box<[u8]>) -> Self {
        if bytes.len() <= INLINE_ENCODED_BYTES {
            Self::inline_encoded(&bytes)
        } else {
            Self::Encoded(bytes)
        }
    }

    fn set_copy_suffix(&mut self, start: u16) {
        match self {
            Self::Decorated { data, .. } => data.base.set_copy_suffix(start),
            Self::Revivable(data) => data.base.set_copy_suffix(start),
            Self::CopySuffix(data) => data.start = start,
            _ => {
                let base = std::mem::replace(self, Self::Encoded(Box::default()));
                *self = Self::CopySuffix(Box::new(CopySuffixLineData { base, start }));
            }
        }
    }

    fn copy_suffix_start(&self) -> Option<usize> {
        match self {
            Self::Decorated { data, .. } => data.base.copy_suffix_start(),
            Self::Revivable(data) => data.base.copy_suffix_start(),
            Self::CopySuffix(data) => Some(usize::from(data.start)),
            _ => None,
        }
    }

    fn plain(cells: &[TerminalCell], trailing: u16, ascii: bool) -> Self {
        if let Some(inline) = inline_plain::Text::from_cells(cells, ascii) {
            return Self::InlinePlain(inline, trailing);
        }
        let text = if ascii {
            let mut bytes = Vec::new();
            bytes.extend(cells.iter().map(|cell| cell.character as u8 & 0x7f));
            // SAFETY: Every byte is in the ASCII subset of UTF-8.
            unsafe { String::from_utf8_unchecked(bytes) }
        } else {
            cells.iter().map(|cell| cell.character).collect()
        };
        Self::Plain(text, trailing)
    }

    fn content(&self) -> ScrollbackContent<'_> {
        match self {
            Self::Plain(text, trailing) => ScrollbackContent::Plain(text, *trailing),
            Self::InlinePlain(text, trailing) => ScrollbackContent::Plain(text.as_str(), *trailing),
            Self::InlineEncoded { len, bytes } => {
                ScrollbackContent::Encoded(&bytes[..usize::from(*len)])
            }
            Self::Encoded(bytes) | Self::AnnotatedEncoded { bytes, .. } => {
                ScrollbackContent::Encoded(bytes)
            }
            Self::Decorated { data, .. } => data.base.content(),
            Self::CopySuffix(data) => data.base.content(),
            Self::Revivable(data) => data.base.content(),
        }
    }

    fn heap_bytes(&self) -> usize {
        match self {
            Self::Plain(text, _) => text.capacity(),
            Self::InlinePlain(..) | Self::InlineEncoded { .. } => 0,
            Self::Encoded(bytes) => bytes.len(),
            Self::AnnotatedEncoded { bytes, annotations } => {
                bytes.len() + annotations.retained_bytes()
            }
            Self::CopySuffix(data) => size_of::<CopySuffixLineData>() + data.base.heap_bytes(),
            Self::Revivable(data) => {
                size_of::<RevivableLineData>()
                    + size_of_val(data.protected.as_ref())
                    + data.base.heap_bytes()
            }
            Self::Decorated { data, .. } => {
                size_of::<DecoratedLineData>()
                    + data.base.heap_bytes()
                    + size_of_val(data.underline_colors.as_ref())
                    + data
                        .annotations
                        .as_ref()
                        .map_or(0, |row| row.retained_bytes())
            }
        }
    }
}

mod inline_plain {
    use super::{Color, TerminalCell, INLINE_PLAIN_BYTES, PRINTED_SPACE_BIT};

    #[derive(Clone, Debug)]
    pub(super) struct Text {
        bytes: [u8; INLINE_PLAIN_BYTES],
        length: u8,
    }

    impl Text {
        #[inline]
        pub(super) fn from_text(text: &str) -> Option<Self> {
            let mut bytes = [0u8; INLINE_PLAIN_BYTES];
            bytes
                .get_mut(..text.len())?
                .copy_from_slice(text.as_bytes());
            Some(Self {
                bytes,
                length: text.len() as u8,
            })
        }
        pub(super) fn from_cells(cells: &[TerminalCell], ascii: bool) -> Option<Self> {
            if cells.is_empty() || cells.len() > INLINE_PLAIN_BYTES {
                return None;
            }
            let mut bytes = [0; INLINE_PLAIN_BYTES];
            let length = if ascii {
                for (byte, cell) in bytes.iter_mut().zip(cells) {
                    debug_assert!(cell.character.is_ascii());
                    *byte = cell.character as u8 & 0x7f;
                }
                cells.len()
            } else {
                let mut length = 0;
                for cell in cells {
                    let end = length + cell.character.len_utf8();
                    cell.character.encode_utf8(bytes.get_mut(length..end)?);
                    length = end;
                }
                length
            };
            Some(Self {
                bytes,
                length: u8::try_from(length).ok()?,
            })
        }

        #[inline(never)]
        pub(super) fn stage_archive_ascii(cells: &[TerminalCell]) -> Option<(Self, bool)> {
            let mut bytes = [0; INLINE_PLAIN_BYTES];
            let mut printed_spaces = false;
            for (byte, cell) in bytes.get_mut(..cells.len())?.iter_mut().zip(cells) {
                let is_space = cell.character == ' ';
                if !cell.character.is_ascii()
                    || cell.foreground != Color::Default
                    || cell.background != Color::Default
                    || !cell.hyperlink_id.is_none()
                    || cell.flags.0 != u16::from(is_space) * PRINTED_SPACE_BIT
                {
                    return None;
                }
                *byte = cell.character as u8;
                printed_spaces |= is_space;
            }
            Some((
                Self {
                    bytes,
                    length: cells.len() as u8,
                },
                printed_spaces,
            ))
        }

        pub(super) fn as_str(&self) -> &str {
            // SAFETY: Every constructor either copies a complete str,
            // writes ASCII bytes or encodes complete UTF-8 scalars.
            unsafe { std::str::from_utf8_unchecked(&self.bytes[..usize::from(self.length)]) }
        }
    }
}

/// Borrowed compressed content for history search, accounting and replay.
/// A plain row holds narrow text and the count of implicit trailing blanks.
#[derive(Clone, Copy, Debug)]
pub enum ScrollbackContent<'a> {
    Plain(&'a str, u16),
    /// Internal row codec bytes. Hosted compact rows carry a format tag;
    /// use the row's decoding methods to read cell values.
    Encoded(&'a [u8]),
}

struct CompactAscii<'a> {
    text: &'a [u8],
    pen: TerminalCell,
    space: StyleFlags,
    erased: usize,
}

impl CompactAscii<'_> {
    fn text_cells(&self) -> impl Iterator<Item = TerminalCell> + '_ {
        self.text.iter().map(|&byte| TerminalCell {
            character: char::from(byte),
            flags: if byte == b' ' {
                self.space
            } else {
                self.pen.flags
            },
            ..self.pen
        })
    }

    fn erased_cell(&self) -> TerminalCell {
        TerminalCell {
            foreground: self.pen.foreground,
            ..TerminalCell::default()
        }
    }

    fn cells(&self) -> impl Iterator<Item = TerminalCell> + '_ {
        self.text_cells()
            .chain(std::iter::repeat_n(self.erased_cell(), self.erased))
    }

    fn decode_into(&self, cells: &mut Vec<TerminalCell>, cols: usize) {
        cells.extend(self.text_cells());
        // Version two keeps the erased foreground through the whole suffix.
        let fill = if self.erased != 0 {
            self.erased_cell()
        } else {
            TerminalCell::default()
        };
        cells.resize(cols, fill);
    }
}

pub(crate) struct ArchiveTextRun {
    pub column: usize,
    pub count: usize,
    pub character: char,
    pub wide_continuation: bool,
    pub printed_space: bool,
}

/// A row's text or cells before matching. Plain history has identity columns.
/// Encoded history can stream through the codec without building a cell vector.
pub enum SearchLine<'a> {
    Text(&'a str),
    Cells(std::borrow::Cow<'a, [TerminalCell]>),
    Scrollback(&'a ScrollbackLine),
}

impl<'a> SearchLine<'a> {
    /// Use bulk decode for encoded rows past the caller's streaming threshold.
    pub fn from_retained(line: &'a ScrollbackLine, stream_columns: usize) -> Self {
        match line.content() {
            ScrollbackContent::Plain(text, _) => Self::Text(text.trim_end_matches(' ')),
            ScrollbackContent::Encoded(_) if line.columns() > stream_columns => {
                Self::Cells(std::borrow::Cow::Owned(line.decompress()))
            }
            ScrollbackContent::Encoded(_) => Self::Scrollback(line),
        }
    }
}

impl ScrollbackLine {
    #[inline]
    pub fn columns(&self) -> usize {
        self.cols as usize
    }

    pub fn compress(cells: &[TerminalCell], is_wrapped: bool) -> Self {
        Self::compress_with_style(cells, is_wrapped, false, None)
    }

    /// Preserve blink for history profiles that already retain it. The legacy
    /// default codec drops blink while preserving all its other encoded flags.
    pub fn compress_preserving_blink(cells: &[TerminalCell], is_wrapped: bool) -> Self {
        Self::compress_with_style(cells, is_wrapped, true, None)
    }

    pub(crate) fn compress_hosted_preserving_blink(
        cells: &[TerminalCell],
        is_wrapped: bool,
    ) -> Self {
        Self::compress_with_policy(cells, is_wrapped, true, None, true)
    }

    /// Archive an independent Frost row, preserving blink and assigning a fresh
    /// identity even when the archived cells came from another tracked row.
    pub fn compress_frost_legacy(cells: &[TerminalCell], is_wrapped: bool) -> Self {
        let id = RawRowId::allocate_process_unique();
        let mut line = Self::compress_preserving_blink(cells, is_wrapped);
        line.set_raw_row_id(id);
        line
    }

    fn compress_with_style(
        cells: &[TerminalCell],
        is_wrapped: bool,
        preserve_blink: bool,
        scratch: Option<&mut Vec<u8>>,
    ) -> Self {
        Self::compress_with_policy(cells, is_wrapped, preserve_blink, scratch, false)
    }

    #[inline(never)]
    fn stage_default_ascii<'a>(
        cells: &'a [TerminalCell],
        trailing: u16,
    ) -> Result<(CompressedLineData, u8), &'a TerminalCell> {
        if cells.len() <= INLINE_PLAIN_BYTES {
            return inline_plain::Text::stage_archive_ascii(cells)
                .map(|(text, printed)| {
                    (
                        CompressedLineData::InlinePlain(text, trailing),
                        u8::from(printed) * ARCHIVE_PRINTED_SPACES,
                    )
                })
                .ok_or(&cells[0]);
        }
        let mut bytes = [0; 128];
        let text = &mut bytes[..cells.len()];
        // Check the tail first so a final color, link or tab runs through
        // the existing codec without a redundant scan of preceding text.
        let (prefix, suffix) = cells.split_at(cells.len() - 8);
        let (text_prefix, text_suffix) = text.split_at_mut(prefix.len());
        let mut drawn_spaces = false;
        let mut encode_cell = |(byte, cell): (&mut u8, &'a TerminalCell)| {
            let is_space = cell.character == ' ';
            if !cell.character.is_ascii()
                || cell.foreground != Color::Default
                || cell.background != Color::Default
                || !cell.hyperlink_id.is_none()
                || cell.flags.0 != u16::from(is_space) * TAB_PADDING_BIT
            {
                return Err(cell);
            }
            *byte = cell.character as u8;
            drawn_spaces |= is_space;
            Ok(())
        };
        text_suffix
            .iter_mut()
            .zip(suffix)
            .try_for_each(&mut encode_cell)?;
        text_prefix
            .iter_mut()
            .zip(prefix)
            .try_for_each(encode_cell)?;
        let text = String::from_utf8(text.to_vec()).expect("validated ASCII");
        Ok((
            CompressedLineData::Plain(text, trailing),
            u8::from(drawn_spaces) * ARCHIVE_PLAIN_DRAWN_SPACES,
        ))
    }

    #[inline]
    fn archive_without_default_tail_blocks(mut cells: &[TerminalCell]) -> &[TerminalCell] {
        while let Some((prefix, block)) = cells.split_last_chunk::<ARCHIVE_ERASE_BLOCK_CELLS>() {
            // All comparisons are independent, so the common untouched
            // erase suffix can be tested as a block.
            let untouched = block.iter().fold(true, |all, cell| {
                all & (cell.character == ' ')
                    & (cell.flags.0 == 0)
                    & (cell.foreground == Color::Default)
                    & (cell.background == Color::Default)
                    & cell.hyperlink_id.is_none()
            });
            if !untouched {
                break;
            }
            cells = prefix;
        }
        cells
    }

    fn write_archive_space_words(cells: &[TerminalCell], words: &mut [u16]) {
        for (word, block) in words.iter_mut().zip(cells.chunks(16)) {
            *word = block.iter().rev().fold(0, |bits, cell| {
                (bits << 1) | u16::from(cell.flags.untracked_drawn_space())
            });
        }
    }

    #[cold]
    #[inline(never)]
    fn archive_styled_ascii(
        active: &[TerminalCell],
        columns: u16,
        is_wrapped: bool,
        preserve_blink: bool,
        rejected: &TerminalCell,
        spans_rejected: &mut bool,
    ) -> Option<Self> {
        let first = &active[0];
        let last = active.last()?;
        let same_pen = |cell: &TerminalCell| {
            cell.foreground == first.foreground
                && cell.background == first.background
                && cell.hyperlink_id == first.hyperlink_id
                && (cell.flags.0 ^ first.flags.0) & !(PRINTED_SPACE_BIT | TAB_PADDING_BIT) == 0
        };
        // Both default padding and reflow were established by the caller.
        // A differing pen proves that the single-pen codec cannot accept the
        // row. Span encoding then retains the same glyph and space metadata.
        if active.len() == usize::from(columns)
            || !matches!(rejected.character, ' '..='~')
            || (same_pen(rejected) && same_pen(last))
        {
            return None;
        }

        *spans_rejected = true;
        let (bytes, flags, mask) = compact_ascii_spans::encode_with_flags(active, preserve_blink)?;
        let encoded = (CompressedLineData::encoded(bytes), flags, mask);
        Some(Self::finish_styled_narrow(
            active.len(),
            columns,
            is_wrapped,
            encoded,
        ))
    }

    #[inline]
    fn space_words(space_mask: u128) -> ArchiveGeometry {
        let words = (u128::BITS - space_mask.leading_zeros()).div_ceil(16) as usize;
        if INLINE_ARCHIVE_GEOMETRY_WORDS == 8 {
            SmallVec::from_buf_and_len(
                std::array::from_fn(|index| (space_mask >> (index * 16)) as u16),
                words,
            )
        } else {
            let mut spaces = SmallVec::with_capacity(words);
            spaces.extend((0..words).map(|index| (space_mask >> (index * 16)) as u16));
            spaces
        }
    }

    fn finish_styled_narrow(
        active_len: usize,
        columns: u16,
        is_wrapped: bool,
        (data, flags, space_mask): (CompressedLineData, u16, u128),
    ) -> Self {
        let spaces = Self::space_words(space_mask);
        Self {
            data,
            is_wrapped,
            archive_flags: (u8::from(StyleFlags(flags).printed_space()) * ARCHIVE_PRINTED_SPACES)
                | (u8::from(flags & (OVERLINE_BIT | CONCEALED_BIT) != 0)
                    * ARCHIVE_EXTENDED_RENDITION)
                | (u8::from(is_wrapped) * ARCHIVE_UNPROVEN_WRAP_EDGE),
            cols: columns,
            reflow_content_len: active_len as u16,
            reflow_wide_continuations: spaces,
            reflow_wide_count: 0,
            raw_row_id: RawRowId::UNTRACKED,
        }
    }

    fn compress_with_policy(
        cells: &[TerminalCell],
        is_wrapped: bool,
        preserve_blink: bool,
        scratch: Option<&mut Vec<u8>>,
        compact: bool,
    ) -> Self {
        Self::compress_with_content_end(
            cells,
            cells.len(),
            is_wrapped,
            preserve_blink,
            scratch,
            compact,
        )
    }

    fn compress_with_content_end(
        cells: &[TerminalCell],
        archive_end: usize,
        is_wrapped: bool,
        preserve_blink: bool,
        scratch: Option<&mut Vec<u8>>,
        compact: bool,
    ) -> Self {
        let needs_encoded_flags =
            |flags: StyleFlags| flags.0 & !(PROTECTED_BIT | TAB_PADDING_BIT) != 0;
        let default_colors_and_no_link = |cell: &TerminalCell| {
            cell.foreground == Color::Default
                && cell.background == Color::Default
                && cell.hyperlink_id.is_none()
        };
        let mut scanned_flags = 0;
        // Long native rows can carry the same untouched default tail
        // as Hosted rows. A nonblank last character needs no block scan.
        let suffix = if compact || cells.last().is_some_and(|cell| cell.character == ' ') {
            Self::archive_without_default_tail_blocks(&cells[..archive_end])
        } else {
            cells
        };
        let active_len = suffix
            .iter()
            .rposition(|cell| {
                scanned_flags |= cell.flags.0;
                cell.character != ' '
                    || needs_encoded_flags(cell.flags)
                    || !default_colors_and_no_link(cell)
            })
            .map_or(0, |column| column + 1);
        let active = &cells[..active_len];
        let mut spans_rejected = false;
        if compact
            && cells.len() <= usize::from(u16::MAX)
            && active_len <= 128
            && scanned_flags == 0
            && active.last().is_some_and(|cell| cell.character != ' ')
        {
            let trailing = (cells.len() - active_len) as u16;
            let rejected = match Self::stage_default_ascii(active, trailing) {
                Ok((data, space_flags)) => {
                    // The proved row has only default cells after its text.
                    let archive_flags = ARCHIVE_PLAIN_ASCII
                        | space_flags
                        | (u8::from(is_wrapped && trailing != 0) * ARCHIVE_UNPROVEN_WRAP_EDGE);
                    return Self {
                        data,
                        is_wrapped,
                        archive_flags,
                        cols: cells.len() as u16,
                        reflow_content_len: active_len as u16,
                        reflow_wide_continuations: SmallVec::new(),
                        reflow_wide_count: 0,
                        raw_row_id: RawRowId::UNTRACKED,
                    };
                }
                Err(cell) => cell,
            };
            if active_len > INLINE_PLAIN_BYTES {
                if let Some(line) = Self::archive_styled_ascii(
                    active,
                    cells.len() as u16,
                    is_wrapped,
                    preserve_blink,
                    rejected,
                    &mut spans_rejected,
                ) {
                    return line;
                }
            }
        }
        // Storage can keep styled trailing cells that reflow omits.
        let reflow_content_len = active
            .iter()
            .rposition(|cell| !cell.is_reflow_trimmable_blank())
            .map_or(0, |index| index + 1);
        // Include trimmed cells so their drawn spaces can still be restored.
        let row_flags = StyleFlags(
            active
                .iter()
                .fold(scanned_flags, |bits, cell| bits | cell.flags.0),
        );
        // A plain row can infer literal space metadata when every stored
        // space is printed and all remaining cells have default attributes.
        let plain_printed_spaces =
            row_flags.0 == PRINTED_SPACE_BIT && cells.len() <= usize::from(u16::MAX);
        let mut ascii_bits = 0;
        let mut remaining = active.iter();
        let mut plain = !needs_encoded_flags(row_flags) || plain_printed_spaces;
        let mut infer_drawn_spaces = false;
        let has_space_markers = row_flags.0 & TAB_PADDING_BIT != 0;
        // The tail scan includes the last stored cell. On an untracked
        // plain row that cell is not a space, so a marker anywhere in
        // the scanned portion requires explicit occupancy.
        if plain && has_space_markers && scanned_flags & TAB_PADDING_BIT == 0 {
            let first_exception = remaining.find(|cell| {
                ascii_bits |= cell.character as u32;
                !default_colors_and_no_link(cell)
                    || (cell.character == ' ') != cell.flags.untracked_drawn_space()
            });
            infer_drawn_spaces = first_exception.is_none();
            // If only the occupancy differed, continue the plain check
            // at the next cell without rechecking the retained prefix.
            plain = first_exception.is_none_or(default_colors_and_no_link);
        }
        let stores_plain = plain
            && remaining.all(|cell| {
                ascii_bits |= cell.character as u32;
                default_colors_and_no_link(cell)
                    && (!plain_printed_spaces
                        || (cell.character == ' ') == cell.flags.printed_space())
            });
        let ascii_only = ascii_bits <= 0x7f;
        let last_drawn = if has_space_markers && !infer_drawn_spaces {
            cells[..archive_end]
                .iter()
                .rposition(|cell| cell.flags.untracked_drawn_space())
        } else {
            None
        };
        let wide_cells = if row_flags.wide_continuation() {
            // The original column index has to fit in the archived geometry.
            &cells[..reflow_content_len.min(usize::from(u16::MAX) + 1)]
        } else {
            &[]
        };
        let wide_count = wide_cells
            .iter()
            .filter(|cell| cell.flags.wide_continuation())
            .count();
        let space_words = last_drawn.map_or(0, |last| last / 16 + 1);
        // Both streams share one allocation. Dense wide rows previously grew
        // the coordinate list several times before appending the space bitmap.
        let mut reflow_wide_continuations =
            ArchiveGeometry::with_capacity(wide_count + space_words);
        if wide_count != 0 {
            reflow_wide_continuations.extend(wide_cells.iter().enumerate().filter_map(
                |(column, cell)| cell.flags.wide_continuation().then_some(column as u16),
            ));
        }
        let reflow_wide_count = wide_count as u16;
        if let Some(last) = last_drawn {
            reflow_wide_continuations.resize(wide_count + space_words, 0);
            Self::write_archive_space_words(
                &cells[..=last],
                &mut reflow_wide_continuations[wide_count..],
            );
        }
        let (data, archive_flags) = if stores_plain {
            (
                CompressedLineData::plain(active, (cells.len() - active_len) as u16, ascii_only),
                (u8::from(cells.len() > usize::from(u16::MAX)) << 2)
                    | (u8::from(ascii_only) * ARCHIVE_PLAIN_ASCII)
                    | (u8::from(plain_printed_spaces) * ARCHIVE_PRINTED_SPACES)
                    | (u8::from(infer_drawn_spaces) * ARCHIVE_PLAIN_DRAWN_SPACES),
            )
        } else {
            let compact_bytes = (compact && cells.len() <= usize::from(u16::MAX))
                .then(|| {
                    // The palette format also stores single-column UTF-8 scalars.
                    // A non-ASCII head takes this path before the ASCII encoders.
                    if row_flags.wide() || row_flags.wide_continuation() {
                        // Short styled rows can pack sparse wide glyphs too.
                        // Each continuation keeps its own selector. Preserve
                        // template reuse for dense and plain-led UTF-8 rows.
                        if (1..8).contains(&wide_count)
                            && wide_count * 4 < active_len
                            && (!active[0].flags.is_plain_text()
                                || active[0].foreground != Color::Default
                                || active[0].background != Color::Default)
                            && compact_ascii_spans::named_pen(&active[0])
                        {
                            if let Some(bytes) =
                                compact_wide::encode_packed_named(active, preserve_blink)
                            {
                                return Some(bytes);
                            }
                        }
                        return compact_wide::encode(active, preserve_blink);
                    }
                    if active
                        .first()
                        .is_some_and(|cell| !cell.character.is_ascii())
                    {
                        return compact_wide::encode_packed_named(active, preserve_blink)
                            .or_else(|| compact_wide::encode(active, preserve_blink));
                    }
                    if spans_rejected {
                        return None;
                    }
                    if active_len == cells.len() && active_len - reflow_content_len > 2 {
                        let mut shape_rejected = false;
                        if let Some(bytes) = Self::encode_compact_ascii_erased_tail(
                            active,
                            reflow_content_len,
                            preserve_blink,
                            &mut shape_rejected,
                        ) {
                            return Some(bytes);
                        }
                        // A prefix that breaks the compact row rules cannot
                        // become valid by adding erased cells to its end.
                        if shape_rejected {
                            return compact_ascii_spans::encode(active, preserve_blink);
                        }
                    }
                    let mut shape_rejected = false;
                    let bytes =
                        Self::encode_compact_ascii(active, preserve_blink, &mut shape_rejected);
                    if shape_rejected {
                        compact_ascii_spans::encode(active, preserve_blink)
                    } else {
                        bytes
                    }
                })
                .flatten();
            let data = if let Some(bytes) = compact_bytes {
                CompressedLineData::encoded(bytes)
            } else if let Some(scratch) = scratch {
                Self::encode_cells_into(active, preserve_blink, scratch);
                if compact && scratch.len() <= INLINE_ENCODED_BYTES {
                    let result = CompressedLineData::inline_encoded(scratch);
                    if scratch.capacity() > ARCHIVE_SCRATCH_LIMIT {
                        *scratch = Vec::new();
                    } else {
                        scratch.clear();
                    }
                    result
                } else if scratch.capacity() > ARCHIVE_SCRATCH_LIMIT {
                    // Keep this allocation with the row and release the large scratch.
                    CompressedLineData::Encoded(std::mem::take(scratch).into_boxed_slice())
                } else {
                    let retained = CompressedLineData::Encoded(Box::from(scratch.as_slice()));
                    scratch.clear();
                    retained
                }
            } else {
                let bytes = Self::encode_cells(active, preserve_blink).into_boxed_slice();
                if compact {
                    CompressedLineData::encoded(bytes)
                } else {
                    CompressedLineData::Encoded(bytes)
                }
            };
            (
                data,
                (u8::from(row_flags.printed_space()) * ARCHIVE_PRINTED_SPACES)
                    | (u8::from(row_flags.0 & (OVERLINE_BIT | CONCEALED_BIT) != 0)
                        * ARCHIVE_EXTENDED_RENDITION),
            )
        };
        let unproven_wrap_edge = is_wrapped
            && cells.last().is_some_and(|cell| {
                cell.character == ' ' && !cell.flags.wide_continuation() && !cell.is_written_space()
            });
        ScrollbackLine {
            data,
            is_wrapped,
            archive_flags: archive_flags
                | (u8::from(unproven_wrap_edge) * ARCHIVE_UNPROVEN_WRAP_EDGE),
            cols: cells.len() as u16,
            reflow_content_len: u16::try_from(reflow_content_len).unwrap_or(u16::MAX),
            reflow_wide_continuations,
            reflow_wide_count,
            raw_row_id: RawRowId::UNTRACKED,
        }
    }

    pub(crate) fn set_synthetic_copy_suffix_start(&mut self, start: usize) {
        debug_assert!(self.is_wrapped && start <= self.columns());
        self.data.set_copy_suffix(start as u16);
    }

    pub(crate) fn synthetic_copy_suffix_start(&self) -> Option<usize> {
        self.is_wrapped
            .then(|| self.data.copy_suffix_start())
            .flatten()
    }

    /// Physical column certified as a synthetic early-wide-wrap gap.
    /// Unlike the projection reflow estimate, no visible-cell heuristic is used.
    pub fn synthetic_margin_gap(&self) -> Option<usize> {
        if self.archive_flags & 1 != 0 && self.is_wrapped {
            self.columns().checked_sub(1)
        } else {
            None
        }
    }

    /// Source columns that can contribute to a retained file reference.
    /// The native drawn-space bitmap keeps literal spaces past the paint extent.
    pub fn reference_content_len(&self) -> usize {
        let paint_end = self.reflow_content_len();
        if !self.is_wrapped {
            return paint_end;
        }
        paint_end.max(self.drawn_space_end()).min(
            self.synthetic_copy_suffix_start().unwrap_or_else(|| {
                self.synthetic_margin_gap()
                    .unwrap_or_else(|| self.columns())
            }),
        )
    }

    /// Exclusive physical end of the separately retained drawn-space bitmap.
    pub(crate) fn drawn_space_end(&self) -> usize {
        let words = &self.reflow_wide_continuations[usize::from(self.reflow_wide_count)..];
        words.split_last().map_or(0, |(last, preceding)| {
            preceding.len() * u16::BITS as usize + (u16::BITS - last.leading_zeros()) as usize
        })
    }

    /// A file reference may cross this unresolved margin, including one
    /// moved into the interior of a physical row by an earlier resize.
    pub fn has_uncertain_reference_boundary(&self) -> bool {
        self.archive_flags & ARCHIVE_UNCERTAIN_REFERENCE != 0
            || (self.is_wrapped
                && self.archive_flags & ARCHIVE_UNPROVEN_WRAP_EDGE != 0
                && self.synthetic_margin_gap().is_none())
    }

    pub(crate) fn mark_uncertain_reference_boundary(&mut self) {
        self.archive_flags |= ARCHIVE_UNCERTAIN_REFERENCE;
    }

    #[inline]
    pub fn reflow_content_len(&self) -> usize {
        self.reflow_content_len as usize
    }

    #[inline]
    pub(crate) fn has_reflow_wide_continuations(&self) -> bool {
        self.reflow_wide_count != 0
    }

    #[inline]
    pub fn reflow_wide_continuations(&self) -> &[u16] {
        &self.reflow_wide_continuations[..usize::from(self.reflow_wide_count)]
    }

    #[inline]
    pub fn raw_row_id(&self) -> RawRowId {
        self.raw_row_id
    }

    #[inline]
    pub fn set_raw_row_id(&mut self, id: RawRowId) {
        self.raw_row_id = id;
    }

    pub(crate) fn attach_decorations(
        &mut self,
        colors: Vec<UnderlineColorRun>,
        annotations: Option<Arc<RowAnnotations>>,
    ) {
        if !colors.is_empty() || annotations.is_some() {
            if let Some(annotations) = &annotations {
                self.reflow_content_len = self.reflow_content_len.max(annotations.end() as u16);
            }
            let base =
                std::mem::replace(&mut self.data, CompressedLineData::Encoded(Box::default()));
            self.data = match (base, annotations) {
                (CompressedLineData::Encoded(bytes), Some(annotations)) if colors.is_empty() => {
                    CompressedLineData::AnnotatedEncoded { bytes, annotations }
                }
                (CompressedLineData::InlineEncoded { len, bytes }, Some(annotations))
                    if colors.is_empty() =>
                {
                    CompressedLineData::AnnotatedEncoded {
                        bytes: Box::from(&bytes[..usize::from(len)]),
                        annotations,
                    }
                }
                (base, annotations) => CompressedLineData::Decorated {
                    underline_end: colors.last().map_or(0, |run| run.end),
                    data: Box::new(DecoratedLineData {
                        base,
                        underline_colors: colors.into_boxed_slice(),
                        annotations,
                    }),
                },
            };
        }
    }

    /// Used by live reflow to preserve an insertion point in unwritten space.
    pub(crate) fn include_reflow_columns(&mut self, columns: usize) {
        self.reflow_content_len = self
            .reflow_content_len
            .max(columns.min(self.columns()) as u16);
    }

    pub(crate) fn set_synthetic_margin_gap(&mut self, present: bool) {
        self.archive_flags = (self.archive_flags & !1) | u8::from(present);
    }

    fn data_with_decorations(&self) -> &CompressedLineData {
        let mut data = &self.data;
        loop {
            data = match data {
                CompressedLineData::Revivable(data) => &data.base,
                CompressedLineData::CopySuffix(data) => &data.base,
                _ => return data,
            };
        }
    }

    #[inline]
    pub(crate) fn underline_color_end(&self) -> usize {
        match self.data_with_decorations() {
            CompressedLineData::Decorated { underline_end, .. } => usize::from(*underline_end),
            _ => 0,
        }
    }

    pub(crate) fn underline_color_runs(&self) -> &[UnderlineColorRun] {
        match self.data_with_decorations() {
            CompressedLineData::Decorated { data, .. } => &data.underline_colors,
            _ => &[],
        }
    }

    pub(crate) fn row_annotations(&self) -> Option<&Arc<RowAnnotations>> {
        match self.data_with_decorations() {
            CompressedLineData::Decorated { data, .. } => data.annotations.as_ref(),
            CompressedLineData::AnnotatedEncoded { annotations, .. } => Some(annotations),
            _ => None,
        }
    }

    /// Cold metadata deletion preserves encoded cells and all source geometry.
    pub(crate) fn remove_graphics_annotations(
        &mut self,
        ids: &[crate::terminal::InlineImageId],
    ) -> bool {
        if !self.row_annotations().is_some_and(|line| {
            line.image_rows()
                .any(|(_, image)| ids.contains(&image.image))
        }) {
            return false;
        }
        let before = self.retained_bytes();
        fn remove(data: &mut CompressedLineData, ids: &[crate::terminal::InlineImageId]) {
            match data {
                CompressedLineData::CopySuffix(data) => remove(&mut data.base, ids),
                CompressedLineData::Revivable(data) => remove(&mut data.base, ids),
                CompressedLineData::Decorated { data, .. } => {
                    if let Some(line) = &mut data.annotations {
                        let line = Arc::make_mut(line);
                        for &id in ids {
                            line.remove_image(id);
                        }
                        if line.is_empty() {
                            data.annotations = None;
                        }
                    }
                }
                CompressedLineData::AnnotatedEncoded { annotations, .. } => {
                    let line = Arc::make_mut(annotations);
                    for &id in ids {
                        line.remove_image(id);
                    }
                    if line.is_empty() {
                        let old =
                            std::mem::replace(data, CompressedLineData::Encoded(Box::default()));
                        if let CompressedLineData::AnnotatedEncoded { bytes, .. } = old {
                            *data = CompressedLineData::encoded(bytes);
                        }
                    }
                }
                _ => {}
            }
        }
        remove(&mut self.data, ids);
        debug_assert!(self.retained_bytes() <= before);
        true
    }

    // The undecorated variants cannot carry annotations or a copy suffix.
    // A drawn space after the stored text still needs the full formatter.
    #[inline]
    pub(crate) fn plain_search_row(&self) -> Option<(&str, usize)> {
        let (text, trailing) = match &self.data {
            CompressedLineData::Plain(text, trailing) => (text.as_str(), *trailing),
            CompressedLineData::InlinePlain(text, trailing) => (text.as_str(), *trailing),
            _ => return None,
        };
        let trailing = usize::from(trailing);
        (self.synthetic_margin_gap().is_none()
            && (self.reflow_wide_continuations.is_empty()
                || self.drawn_space_end() <= self.columns().saturating_sub(trailing)))
        .then_some((text, trailing))
    }

    // Search visits a bounded sequence of independently allocated rows.
    // Start fetching external payloads together before decoding any of them.
    #[cfg(target_arch = "x86_64")]
    #[inline]
    pub(crate) fn prefetch_search_text(&self) -> bool {
        use std::arch::x86_64::{_mm_prefetch, _MM_HINT_T0};
        let mut clusters = false;
        let bytes = match &self.data {
            CompressedLineData::Plain(text, _) => text.as_bytes(),
            CompressedLineData::Encoded(bytes) => bytes,
            CompressedLineData::AnnotatedEncoded { bytes, annotations } => {
                clusters = true;
                // SAFETY: x86-64 includes SSE. The Arc holds live row annotations.
                unsafe {
                    _mm_prefetch(Arc::as_ptr(annotations).cast(), _MM_HINT_T0);
                }
                bytes
            }
            _ => return false,
        };
        // SAFETY: SSE is a baseline x86-64 feature. Each pointer is inside the
        // borrowed allocation. The hint changes neither memory nor lifetimes.
        unsafe {
            if let Some(first) = bytes.first() {
                _mm_prefetch(std::ptr::from_ref(first).cast(), _MM_HINT_T0);
            }
            if let Some(next) = bytes.get(64) {
                _mm_prefetch(std::ptr::from_ref(next).cast(), _MM_HINT_T0);
            }
        }
        clusters
    }

    #[cfg(target_arch = "x86_64")]
    #[inline]
    pub(crate) fn inline_archive(&self) -> bool {
        matches!(
            &self.data,
            CompressedLineData::InlinePlain(..) | CompressedLineData::InlineEncoded { .. }
        )
    }

    pub fn content(&self) -> ScrollbackContent<'_> {
        self.data.content()
    }

    /// Borrow single-width payload text before applying grapheme annotations.
    /// The caller excludes synthetic boundaries and supplies this row's bytes.
    // Keep compact decoding out of the common plain-row formatting path.
    #[inline(never)]
    pub(crate) fn compact_copy_text<'a>(&self, bytes: &'a [u8]) -> Option<(&'a str, usize)> {
        if foreground_runs::is_short(bytes) {
            let runs = foreground_runs::Runs::parse(bytes, self.columns(), self.archive_flags)?;
            // Every stored space in these formats was drawn. A bitmap may
            // also describe omitted cells past the end of the payload.
            if self.reflow_wide_continuations.is_empty() || self.drawn_space_end() <= runs.columns {
                return Some((runs.text, self.columns() - runs.columns));
            }
            return None;
        }
        let (text, end) = if compact_ascii_spans::has_tag(bytes) {
            let compact = compact_ascii_spans::decode(bytes, self.columns(), self.archive_flags)?;
            (compact.text, compact.copy_end())
        } else {
            let compact = Self::compact_ascii(bytes, self.columns(), self.archive_flags)?;
            let end = if compact.space.printed_space() {
                compact.text.len()
            } else {
                compact
                    .text
                    .iter()
                    .rposition(|&byte| byte != b' ')
                    .map_or(0, |column| column + 1)
            };
            (compact.text, end)
        };
        let written_end = self.drawn_space_end();
        if written_end > text.len() {
            // The bitmap names cells omitted from the compact text payload.
            // The streaming reader reconstructs their bytes as needed.
            return None;
        }
        let end = end.max(written_end);
        // SAFETY: the compact decoders validate printable ASCII. All byte
        // boundaries in the borrowed payload are UTF-8 boundaries.
        let prefix = unsafe { std::str::from_utf8_unchecked(&text[..end]) };
        Some((prefix, self.columns() - end))
    }

    pub(crate) fn has_printed_spaces(&self) -> bool {
        self.archive_flags & ARCHIVE_PRINTED_SPACES != 0
    }

    #[inline]
    fn plain_cell(&self, character: char) -> TerminalCell {
        let space_flags = PRINTED_SPACE_BIT * u16::from(self.has_printed_spaces());
        Self::plain_cell_with_space(character, space_flags)
    }

    #[inline]
    fn plain_cell_with_space(character: char, space_flags: u16) -> TerminalCell {
        TerminalCell {
            character,
            flags: StyleFlags(space_flags * u16::from(character == ' ')),
            ..TerminalCell::default()
        }
    }

    #[inline]
    fn plain_space_flags(&self) -> u16 {
        if self.archive_flags & ARCHIVE_PLAIN_DRAWN_SPACES != 0 {
            TAB_PADDING_BIT
        } else {
            PRINTED_SPACE_BIT * u16::from(self.has_printed_spaces())
        }
    }

    fn decode_plain_into(&self, text: &str, cells: &mut Vec<TerminalCell>) {
        let ascii = self.archive_flags & ARCHIVE_PLAIN_ASCII != 0;
        debug_assert_eq!(ascii, text.is_ascii());
        let space_flags = self.plain_space_flags();
        let cell = |character| Self::plain_cell_with_space(character, space_flags);
        if ascii {
            cells.extend(text.bytes().map(|byte| cell(char::from(byte))));
        } else {
            cells.extend(text.chars().map(cell));
        }
    }

    pub fn decompress(&self) -> Vec<TerminalCell> {
        let mut cells = match self.content() {
            ScrollbackContent::Plain(text, trailing) => {
                let mut cells = Vec::with_capacity(self.columns());
                self.decode_plain_into(text, &mut cells);
                cells.resize(cells.len() + usize::from(trailing), TerminalCell::default());
                cells
            }
            ScrollbackContent::Encoded(data) => {
                Self::decode_cells(data, self.cols as usize, self.archive_flags)
            }
        };
        self.restore_drawn_spaces(&mut cells);
        cells
    }

    /// Materialize an ASCII span for text visitors without decoding the full row.
    pub(crate) fn ascii_cells_in(&self, columns: Range<usize>) -> Option<Arc<[TerminalCell]>> {
        self.retained_cells_in::<false>(columns)
    }

    /// Materialize a packed source row or an ASCII span for paint.
    pub(crate) fn paint_cells_in(&self, columns: Range<usize>) -> Option<Arc<[TerminalCell]>> {
        self.retained_cells_in::<true>(columns)
    }

    fn plain_ascii_cells(bytes: &[u8], width: usize, space_flags: u16) -> Arc<[TerminalCell]> {
        #[cfg(target_arch = "x86_64")]
        if bytes.len() >= 16 && std::is_x86_feature_detected!("avx2") {
            // SAFETY: The dispatch checked AVX2. Plain space flags affect
            // only the high byte of a cell's flags.
            return unsafe { ascii_avx2::archived_cells(bytes, width, space_flags) };
        }
        bytes
            .iter()
            .map(|&byte| Self::plain_cell_with_space(char::from(byte), space_flags))
            .chain(std::iter::repeat_n(
                TerminalCell::DEFAULT,
                width - bytes.len(),
            ))
            .collect()
    }

    #[inline(never)]
    fn retained_cells_in<const PACKED: bool>(
        &self,
        columns: Range<usize>,
    ) -> Option<Arc<[TerminalCell]>> {
        if columns.start > columns.end || columns.end > self.columns() {
            return None;
        }
        let first = columns.start;
        let end = columns.end;
        let mut cells: Arc<[TerminalCell]> = match self.content() {
            ScrollbackContent::Plain(text, _) if self.archive_flags & ARCHIVE_PLAIN_ASCII != 0 => {
                let bytes = text.as_bytes();
                let start = first.min(bytes.len());
                let stop = end.min(bytes.len());
                Self::plain_ascii_cells(
                    &bytes[start..stop],
                    columns.len(),
                    self.plain_space_flags(),
                )
            }
            ScrollbackContent::Plain(..) => return None,
            ScrollbackContent::Encoded(data) => {
                if foreground_runs::is_short(data) {
                    if !PACKED && data.starts_with(&foreground_runs::NARROW) {
                        return None;
                    }
                    let runs =
                        foreground_runs::Runs::parse(data, self.columns(), self.archive_flags)?;
                    let cells = runs.cells_in(columns);
                    // The painter already marked every space in the payload.
                    // Only omitted trailing cells can still need the bitmap.
                    if end <= runs.columns || self.drawn_space_end() <= runs.columns {
                        return Some(cells);
                    }
                    cells
                } else if PACKED && first == 0 && compact_wide::has_packed_tag(data) {
                    let compact = compact_wide::decode(data, self.columns(), self.archive_flags)?;
                    compact.packed_cell_prefix(end)
                } else if compact_ascii_spans::has_tag(data) {
                    let compact =
                        compact_ascii_spans::decode(data, self.columns(), self.archive_flags)?;
                    compact.cells_in(columns)
                } else {
                    let compact = Self::compact_ascii(data, self.columns(), self.archive_flags)?;
                    let erased = compact.erased_cell();
                    columns
                        .map(|column| {
                            if let Some(&byte) = compact.text.get(column) {
                                TerminalCell {
                                    character: char::from(byte),
                                    flags: if byte == b' ' {
                                        compact.space
                                    } else {
                                        compact.pen.flags
                                    },
                                    ..compact.pen
                                }
                            } else if compact.erased != 0 {
                                erased
                            } else {
                                TerminalCell::default()
                            }
                        })
                        .collect()
                }
            }
        };
        let occupancy = &self.reflow_wide_continuations[usize::from(self.reflow_wide_count)..];
        if cells.is_empty() || occupancy.is_empty() {
            return Some(cells);
        }
        let target = Arc::get_mut(&mut cells).expect("new source span is unique");
        for (word_index, &word) in occupancy
            .iter()
            .enumerate()
            .skip(first / 16)
            .take(end.div_ceil(16) - first / 16)
        {
            let mut occupied = word;
            while occupied != 0 {
                let column = word_index * 16 + occupied.trailing_zeros() as usize;
                if let Some(cell) = column
                    .checked_sub(first)
                    .and_then(|column| target.get_mut(column))
                {
                    cell.flags.mark_untracked_drawn_space();
                }
                occupied &= occupied - 1;
            }
        }
        Some(cells)
    }

    fn restore_drawn_spaces(&self, cells: &mut [TerminalCell]) {
        for (word_index, &word) in self.reflow_wide_continuations
            [usize::from(self.reflow_wide_count)..]
            .iter()
            .enumerate()
        {
            let mut occupied = word;
            while occupied != 0 {
                let bit = occupied.trailing_zeros() as usize;
                if let Some(cell) = cells.get_mut(word_index * 16 + bit) {
                    cell.flags.mark_untracked_drawn_space();
                }
                occupied &= occupied - 1;
            }
        }
    }

    /// Sufficient proof that decompress_into produces identical physical cells.
    /// Compare the encoded input, including the separate drawn-space bitmap.
    /// Wrapping, row identity and decorations are published independently.
    pub(crate) fn same_cell_payload(&self, other: &Self) -> bool {
        self.cols == other.cols
            && self.archive_flags == other.archive_flags
            && self.reflow_wide_count == other.reflow_wide_count
            && self.reflow_wide_continuations == other.reflow_wide_continuations
            && match (self.content(), other.content()) {
                (ScrollbackContent::Plain(a, left), ScrollbackContent::Plain(b, right)) => {
                    left == right && a == b
                }
                (ScrollbackContent::Encoded(a), ScrollbackContent::Encoded(b)) => a == b,
                _ => false,
            }
    }

    /// Replace scratch cells with this row while retaining reusable capacity.
    pub(crate) fn decompress_into(&self, cells: &mut Vec<TerminalCell>) {
        self.decompress_prefix_into(self.columns(), cells);
    }

    /// A projected source can omit the physical row's right padding.
    /// Validate the codec against the stored width even for a clipped prefix.
    pub(crate) fn decompress_prefix_into(&self, end: usize, cells: &mut Vec<TerminalCell>) {
        let width = end.min(self.columns());
        cells.clear();
        cells.reserve(self.columns());
        match self.content() {
            ScrollbackContent::Plain(text, _) => {
                self.decode_plain_into(text, cells);
                cells.resize(width, TerminalCell::default());
            }
            ScrollbackContent::Encoded(data) => {
                Self::decode_cells_into(data, self.columns(), width, self.archive_flags, cells);
            }
        }
        self.restore_drawn_spaces(cells);
    }

    /// Visit retained cells in column order without materializing the row.
    /// Implicit trailing blanks are omitted and runs are capped at its width.
    pub fn visit_search_cells(&self, mut visit: impl FnMut(usize, TerminalCell)) {
        match self.content() {
            ScrollbackContent::Plain(text, _) => {
                for (column, character) in text.chars().enumerate() {
                    visit(column, self.plain_cell(character));
                }
            }
            ScrollbackContent::Encoded(data) => {
                Self::visit_encoded_cells(data, self.columns(), self.archive_flags, visit);
            }
        }
    }

    /// Borrow checked compact UTF-8 text and copy metadata from a palette row.
    pub(crate) fn wide_search_text(&self) -> Option<compact_wide::WideSearchText<'_>> {
        let ScrollbackContent::Encoded(bytes) = self.content() else {
            return None;
        };
        compact_wide::decode_search(bytes, self.columns(), self.archive_flags)
    }

    /// Visit the stored text and its copy boundaries in physical column order.
    pub(crate) fn visit_text_runs(&self, mut visit: impl FnMut(ArchiveTextRun)) {
        let printed_spaces = self.has_printed_spaces();
        match self.content() {
            ScrollbackContent::Plain(text, _) => {
                for (column, character) in text.chars().enumerate() {
                    visit(ArchiveTextRun {
                        column,
                        count: 1,
                        character,
                        wide_continuation: false,
                        printed_space: printed_spaces && character == ' ',
                    });
                }
            }
            ScrollbackContent::Encoded(data) => {
                let cols = self.columns();
                if foreground_runs::is_short(data) {
                    if let Some(runs) = foreground_runs::Runs::parse(data, cols, self.archive_flags)
                    {
                        for (column, character) in runs.text.chars().enumerate() {
                            visit(ArchiveTextRun {
                                column,
                                count: 1,
                                character,
                                wide_continuation: false,
                                printed_space: runs.printed && character == ' ',
                            });
                        }
                    }
                    return;
                }
                if compact_wide::has_tag(data) {
                    if let Some(compact) = compact_wide::decode(data, cols, self.archive_flags) {
                        for (column, cell) in compact.cells().enumerate() {
                            visit(ArchiveTextRun {
                                column,
                                count: 1,
                                character: cell.character,
                                wide_continuation: cell.flags.wide_continuation(),
                                printed_space: cell.flags.printed_space(),
                            });
                        }
                    }
                    return;
                }
                if compact_ascii_spans::has_tag(data) {
                    if let Some(compact) =
                        compact_ascii_spans::decode(data, cols, self.archive_flags)
                    {
                        for (column, cell) in compact.cells().enumerate() {
                            visit(ArchiveTextRun {
                                column,
                                count: 1,
                                character: cell.character,
                                wide_continuation: false,
                                printed_space: cell.flags.printed_space(),
                            });
                        }
                    }
                    return;
                }
                if let Some(compact) = Self::compact_ascii(data, cols, self.archive_flags) {
                    for (column, &byte) in compact.text.iter().enumerate() {
                        let flags = if byte == b' ' {
                            compact.space
                        } else {
                            compact.pen.flags
                        };
                        visit(ArchiveTextRun {
                            column,
                            count: 1,
                            character: char::from(byte),
                            wide_continuation: false,
                            printed_space: flags.printed_space(),
                        });
                    }
                    if compact.erased != 0 {
                        visit(ArchiveTextRun {
                            column: compact.text.len(),
                            count: compact.erased,
                            character: ' ',
                            wide_continuation: false,
                            printed_space: false,
                        });
                    }
                    return;
                }
                let mut column = 0;
                let mut pos = 0;
                while column < cols {
                    let Some(character) = Self::decode_run_character(data, &mut pos) else {
                        break;
                    };
                    let (extra, run) = Self::read_text_run_tail(data, &mut pos);
                    let count = usize::from(run.max(1)).min(cols - column);
                    visit(ArchiveTextRun {
                        column,
                        count,
                        character,
                        wide_continuation: extra & 2 != 0,
                        printed_space: printed_spaces && extra & 8 != 0,
                    });
                    column += count;
                }
            }
        }
    }

    fn visit_encoded_cells(
        data: &[u8],
        cols: usize,
        archive_flags: u8,
        mut visit: impl FnMut(usize, TerminalCell),
    ) {
        if foreground_runs::is_short(data) {
            if let Some(runs) = foreground_runs::Runs::parse(data, cols, archive_flags) {
                for (column, cell) in runs.search_cells().enumerate() {
                    visit(column, cell);
                }
            }
            return;
        }
        if compact_wide::has_tag(data) {
            if let Some(compact) = compact_wide::decode(data, cols, archive_flags) {
                for (column, cell) in compact.cells().enumerate() {
                    visit(column, cell);
                }
            }
            return;
        }
        if compact_ascii_spans::has_tag(data) {
            if let Some(compact) = compact_ascii_spans::decode(data, cols, archive_flags) {
                for (column, cell) in compact.cells().enumerate() {
                    visit(column, cell);
                }
            }
            return;
        }
        if let Some(compact) = Self::compact_ascii(data, cols, archive_flags) {
            for (column, cell) in compact.cells().enumerate() {
                visit(column, cell);
            }
            return;
        }
        let mut column = 0;
        let mut pos = 0;
        while column < cols {
            let Some((cell, run)) = Self::decode_run(data, &mut pos, archive_flags) else {
                break;
            };
            for _ in 0..run.min(cols - column) {
                visit(column, cell);
                column += 1;
            }
        }
    }

    /// Search-only admission cost. Reading it does not decode or scan text.
    pub fn search_encoded_bytes(&self) -> usize {
        match self.content() {
            ScrollbackContent::Plain(text, _) => text.len(),
            ScrollbackContent::Encoded(data) => data.len(),
        }
    }

    /// Size of a retained entry and its allocations, excluding allocator overhead.
    #[inline]
    pub(crate) fn retained_bytes(&self) -> usize {
        let reflow_bytes = if self.reflow_wide_continuations.spilled() {
            self.reflow_wide_continuations.capacity() * size_of::<u16>()
        } else {
            0
        };
        let heap_bytes = match &self.data {
            CompressedLineData::Encoded(bytes) => bytes.len(),
            CompressedLineData::InlinePlain(..) | CompressedLineData::InlineEncoded { .. } => 0,
            CompressedLineData::Plain(text, _) => text.capacity(),
            other => other.heap_bytes(),
        };
        size_of::<Self>() + heap_bytes + reflow_bytes
    }

    /// Whole-row decode with checked allocation/run limits. Existing render
    /// and copy decoders remain untouched. The caller reserves the entire
    /// row's cells and encoded bytes BEFORE invoking this method.
    pub fn decode_search_row(
        &self,
        max_cells: usize,
        max_encoded: usize,
    ) -> Option<Vec<TerminalCell>> {
        let cols = self.columns();
        if cols > super::MAX_TERMINAL_COLS
            || cols > max_cells
            || self.search_encoded_bytes() > max_encoded
        {
            return None;
        }
        let mut cells = Vec::with_capacity(cols);
        match self.content() {
            ScrollbackContent::Plain(text, trailing) => {
                for character in text.chars() {
                    if cells.len() == cols {
                        return None;
                    }
                    cells.push(self.plain_cell(character));
                }
                if cells.len().checked_add(usize::from(trailing))? != cols {
                    return None;
                }
            }
            ScrollbackContent::Encoded(data) => {
                if foreground_runs::is_short(data) {
                    let runs = foreground_runs::Runs::parse(data, cols, self.archive_flags)?;
                    cells.extend(runs.search_cells());
                    cells.resize(cols, TerminalCell::DEFAULT);
                    return Some(cells);
                }
                if compact_wide::has_tag(data) {
                    compact_wide::decode(data, cols, self.archive_flags)?
                        .decode_into(&mut cells, cols);
                    return Some(cells);
                }
                if compact_ascii_spans::has_tag(data) {
                    compact_ascii_spans::decode(data, cols, self.archive_flags)?
                        .decode_into(&mut cells, cols);
                    return Some(cells);
                }
                if let Some(compact) = Self::compact_ascii(data, cols, self.archive_flags) {
                    compact.decode_into(&mut cells, cols);
                    return Some(cells);
                }
                let mut pos = 0;
                while pos < data.len() {
                    let ch_len = *data.get(pos)? as usize;
                    pos += 1;
                    if !(1..=4).contains(&ch_len) {
                        return None;
                    }
                    let text =
                        std::str::from_utf8(data.get(pos..pos.checked_add(ch_len)?)?).ok()?;
                    let mut chars = text.chars();
                    let character = chars.next()?;
                    if chars.next().is_some() {
                        return None;
                    }
                    pos += ch_len;
                    let foreground = Self::decode_color(data, &mut pos);
                    let background = Self::decode_color(data, &mut pos);
                    let style = *data.get(pos)?;
                    pos += 1;
                    let extra = *data.get(pos)?;
                    pos += 1;
                    let flags = Self::decode_cell_flags(style, extra, self.archive_flags);
                    let hyperlink_id = HyperlinkId::from_raw(u16::from_le_bytes([
                        *data.get(pos)?,
                        *data.get(pos + 1)?,
                    ]));
                    pos += 2;
                    let run = (*data.get(pos)? as usize).max(1);
                    pos += 1;
                    if cells.len().checked_add(run)? > cols {
                        return None;
                    }
                    cells.resize(
                        cells.len() + run,
                        TerminalCell {
                            character,
                            foreground,
                            background,
                            flags,
                            hyperlink_id,
                        },
                    );
                }
            }
        }
        cells.resize(cols, TerminalCell::default());
        Some(cells)
    }

    /// 供搜索使用的行文本视图,避免对 Plain 行做 decompress → 重建字符串的
    /// 往返。返回(文本, 列映射, 可搜索列数):
    /// - Plain 行只含窄字符(压缩时已排除 wide/wide_continuation),直接借用
    ///   内部字符串,列映射为恒等(None)。
    /// - Encoded 窄字符紧凑行可借用已校验的文本并保留列映射。
    ///   稀疏游程按需展开，其它编码行解码后跳过宽字符续接格。
    pub fn search_text(&self) -> (std::borrow::Cow<'_, str>, Option<Vec<usize>>, usize) {
        match self.content() {
            ScrollbackContent::Plain(text, trailing) => {
                let searchable = text.trim_end_matches(' ');
                // Ordinary archive widths and trailing blanks already count scalars.
                // Public callers may compress wider rows than the u16 archive geometry.
                let columns = if self.archive_flags & 4 == 0 {
                    self.columns() - usize::from(trailing) - (text.len() - searchable.len())
                } else {
                    searchable.chars().count()
                };
                (std::borrow::Cow::Borrowed(searchable), None, columns)
            }
            ScrollbackContent::Encoded(data) => {
                if matches!(data, [0, b'S', ..]) {
                    if let Some(text) = self.compact_search_text(data) {
                        let columns = text.chars().count();
                        return (
                            std::borrow::Cow::Borrowed(text),
                            Some((0..columns).collect()),
                            columns,
                        );
                    }
                } else if data.len() <= self.columns() {
                    // Few runs or long implicit padding. Avoid allocating
                    // and populating the full intermediate cell array.
                    let (text, map, width) = self.search_sparse_runs(data);
                    return (std::borrow::Cow::Owned(text), Some(map), width);
                }
                let cells = self.decompress();
                let (text, col_map, total_cols) = searchable_line_text(&cells);
                (std::borrow::Cow::Owned(text), Some(col_map), total_cols)
            }
        }
    }

    #[inline(never)]
    fn search_sparse_runs(&self, data: &[u8]) -> (String, Vec<usize>, usize) {
        let width = self.columns();
        let mut text = String::with_capacity(width);
        let mut map = Vec::with_capacity(width);
        let mut pos = 0;
        let mut column = 0;
        let mut end = (0, 0, 0);
        while column < width {
            let Some((cell, count)) = Self::decode_run(data, &mut pos, self.archive_flags) else {
                break;
            };
            let next = column + count.min(width - column);
            if !cell.flags.wide_continuation() {
                if count == 1 {
                    text.push(cell.character);
                    map.push(column);
                } else {
                    text.extend(std::iter::repeat_n(cell.character, next - column));
                    map.extend(column..next);
                }
            }
            column = next;
            if !search_padding(&cell) {
                end = (text.len(), map.len(), column);
            }
        }
        // Keep internal spaces. Omitted cells after the last run are
        // default blanks and do not contribute to the searched width.
        text.truncate(end.0);
        map.truncate(end.1);
        (text, map, end.2)
    }

    // Keep compact validation off the RLE and plain-row paths. Search
    // trims default-background spaces even when they were explicitly drawn.
    #[inline(never)]
    fn compact_search_text<'a>(&self, data: &'a [u8]) -> Option<&'a str> {
        if foreground_runs::is_short(data) {
            foreground_runs::Runs::parse(data, self.columns(), self.archive_flags)
                .map(|runs| runs.text.trim_end_matches(' '))
        } else if compact_ascii_spans::has_tag(data) {
            compact_ascii_spans::decode(data, self.columns(), self.archive_flags).map(|compact| {
                std::str::from_utf8(&compact.text[..compact.search_end()]).expect("validated ASCII")
            })
        } else {
            Self::compact_ascii(data, self.columns(), self.archive_flags).map(|compact| {
                let text = std::str::from_utf8(compact.text).expect("validated ASCII");
                if compact.pen.background == Color::Default {
                    text.trim_end_matches(' ')
                } else {
                    text
                }
            })
        }
    }

    fn archive_extra(flags: StyleFlags, preserve_blink: bool) -> u8 {
        ((flags.0 & (WIDE_BIT | WIDE_CONT_BIT | PRINTED_SPACE_BIT | OVERLINE_BIT | CONCEALED_BIT))
            >> 9) as u8
            | (u8::from(preserve_blink && flags.blink()) * 4)
            | (u8::from(flags.tab_padding()) * 16)
    }

    // Keep the existing inlined path for ordinary archive rows when the
    // erased-tail encoder also uses this codec.
    #[inline(always)]
    fn encode_compact_ascii(
        cells: &[TerminalCell],
        preserve_blink: bool,
        shape_rejected: &mut bool,
    ) -> Option<Box<[u8]>> {
        Self::encode_ascii_pen::<true>(cells, preserve_blink, shape_rejected)
    }

    #[inline(always)]
    fn encode_ascii_pen<const SHORT: bool>(
        cells: &[TerminalCell],
        preserve_blink: bool,
        shape_rejected: &mut bool,
    ) -> Option<Box<[u8]>> {
        let first = cells.first()?;
        let length = u16::try_from(cells.len()).ok()?;
        let base = StyleFlags(first.flags.0 & !(PRINTED_SPACE_BIT | TAB_PADDING_BIT));
        if base.wide() || base.wide_continuation() {
            *shape_rejected = true;
            return None;
        }
        let mut space = None;
        let mut transitions = 1usize;
        let mut previous = first.character;
        for cell in cells {
            if !matches!(cell.character, ' '..='~')
                || cell.foreground != first.foreground
                || cell.background != first.background
                || cell.hyperlink_id != first.hyperlink_id
                || cell.flags.0 & !(PRINTED_SPACE_BIT | TAB_PADDING_BIT) != base.0
            {
                *shape_rejected = true;
                return None;
            }
            if cell.character == ' ' {
                if space.is_some_and(|flags| flags != cell.flags) {
                    *shape_rejected = true;
                    return None;
                }
                space = Some(cell.flags);
            } else if cell.flags != base {
                *shape_rejected = true;
                return None;
            }
            transitions += usize::from(cell.character != previous);
            previous = cell.character;
        }
        if SHORT && cells.len() <= 128 && first.background == Color::Default {
            if let Some(bytes) =
                compact_ascii_spans::encode_single(cells, base, space, preserve_blink)
            {
                return Some(bytes);
            }
        }
        let mut header = [0u8; 19];
        header[..3].copy_from_slice(&[0, b'S', 1]);
        header[3..5].copy_from_slice(&length.to_le_bytes());
        let mut end = 5;
        end += Self::encode_color(first.foreground, &mut header[end..]);
        end += Self::encode_color(first.background, &mut header[end..]);
        let color_bytes = end - 5;
        let space = space.unwrap_or(base);
        header[end..end + 4].copy_from_slice(&[
            Self::encode_flags(&base),
            Self::archive_extra(base, preserve_blink),
            Self::encode_flags(&space),
            Self::archive_extra(space, preserve_blink),
        ]);
        end += 4;
        header[end..end + 2].copy_from_slice(&first.hyperlink_id.as_raw().to_le_bytes());
        end += 2;
        // Every adjacent character transition requires another legacy RLE record.
        if end + cells.len() >= transitions * (7 + color_bytes) {
            return None;
        }
        let mut bytes = Vec::with_capacity(end + cells.len());
        bytes.extend_from_slice(&header[..end]);
        bytes.extend(cells.iter().map(|cell| cell.character as u8));
        Some(bytes.into_boxed_slice())
    }

    #[cold]
    fn encode_compact_ascii_erased_tail(
        cells: &[TerminalCell],
        content_len: usize,
        preserve_blink: bool,
        shape_rejected: &mut bool,
    ) -> Option<Box<[u8]>> {
        let (content, erased) = cells.split_at(content_len);
        let foreground = content.first()?.foreground;
        if foreground == Color::Default {
            return None;
        }
        let fill = TerminalCell {
            foreground,
            ..TerminalCell::default()
        };
        if erased.first() != Some(&fill) || erased.last() != Some(&fill) {
            return None;
        }
        let mut bytes = Self::encode_ascii_pen::<false>(content, preserve_blink, shape_rejected)?;
        if !erased.iter().all(|cell| *cell == fill) {
            return None;
        }
        // Version 2 fills the remaining physical columns with erased cells.
        bytes[2] = 2;
        Some(bytes)
    }

    fn compact_ascii(data: &[u8], cols: usize, archive_flags: u8) -> Option<CompactAscii<'_>> {
        if !matches!(data.get(..3), Some([0, b'S', 1 | 2])) {
            return None;
        }
        let length = usize::from(u16::from_le_bytes(data.get(3..5)?.try_into().ok()?));
        if length > cols {
            return None;
        }
        let mut pos = 5;
        for _ in 0..2 {
            let tag = *data.get(pos)?;
            if tag > 18 {
                return None;
            }
            data.get(pos..pos + 1 + Self::color_payload_len(tag))?;
            pos += 1 + Self::color_payload_len(tag);
        }
        let mut color_pos = 5;
        let foreground = Self::decode_color(data, &mut color_pos);
        let background = Self::decode_color(data, &mut color_pos);
        let tail = data.get(pos..pos + 6)?;
        let normal = Self::decode_cell_flags(tail[0], tail[1], archive_flags);
        let space = Self::decode_cell_flags(tail[2], tail[3], archive_flags);
        if normal.wide() || normal.wide_continuation() || space.wide() || space.wide_continuation()
        {
            return None;
        }
        let text = data.get(pos + 6..)?;
        if text.len() != length || crate::parser::printable_ascii_prefix(text) != text.len() {
            return None;
        }
        let erased = if data[2] == 2 {
            if length == 0 || length >= cols || foreground == Color::Default {
                return None;
            }
            cols - length
        } else {
            0
        };
        Some(CompactAscii {
            text,
            pen: TerminalCell {
                character: ' ',
                foreground,
                background,
                flags: normal,
                hyperlink_id: HyperlinkId::from_raw(u16::from_le_bytes([tail[4], tail[5]])),
            },
            space,
            erased,
        })
    }

    fn encode_color(color: Color, bytes: &mut [u8]) -> usize {
        bytes[0] = match color {
            Color::Default => ARCHIVE_COLOR_DEFAULT,
            Color::Black => 1,
            Color::Red => 2,
            Color::Green => 3,
            Color::Yellow => 4,
            Color::Blue => 5,
            Color::Magenta => 6,
            Color::Cyan => 7,
            Color::White => 8,
            Color::BrightBlack => 9,
            Color::BrightRed => 10,
            Color::BrightGreen => 11,
            Color::BrightYellow => 12,
            Color::BrightBlue => 13,
            Color::BrightMagenta => 14,
            Color::BrightCyan => 15,
            Color::BrightWhite => 16,
            Color::Indexed(i) => {
                bytes[..2].copy_from_slice(&[17, i]);
                return 2;
            }
            Color::Rgb(r, g, b) => {
                bytes[..4].copy_from_slice(&[ARCHIVE_COLOR_RGB, r, g, b]);
                return 4;
            }
        };
        1
    }

    #[inline]
    fn color_payload_len(tag: u8) -> usize {
        match tag {
            17 => 1,
            ARCHIVE_COLOR_RGB => 3,
            _ => 0,
        }
    }

    #[inline]
    fn read_color_tag(data: &[u8], pos: &mut usize) -> (u8, usize) {
        let Some(&tag) = data.get(*pos) else {
            return (ARCHIVE_COLOR_DEFAULT, *pos);
        };
        let payload = *pos + 1;
        *pos = payload + Self::color_payload_len(tag);
        (tag, payload)
    }

    fn decode_color(data: &[u8], pos: &mut usize) -> Color {
        let (tag, payload) = Self::read_color_tag(data, pos);
        match tag {
            ARCHIVE_COLOR_DEFAULT => Color::Default,
            1 => Color::Black,
            2 => Color::Red,
            3 => Color::Green,
            4 => Color::Yellow,
            5 => Color::Blue,
            6 => Color::Magenta,
            7 => Color::Cyan,
            8 => Color::White,
            9 => Color::BrightBlack,
            10 => Color::BrightRed,
            11 => Color::BrightGreen,
            12 => Color::BrightYellow,
            13 => Color::BrightBlue,
            14 => Color::BrightMagenta,
            15 => Color::BrightCyan,
            16 => Color::BrightWhite,
            17 => {
                let i = data.get(payload).copied().unwrap_or(0);
                Color::Indexed(i)
            }
            ARCHIVE_COLOR_RGB => {
                let r = data.get(payload).copied().unwrap_or(0);
                let g = data.get(payload + 1).copied().unwrap_or(0);
                let b = data.get(payload + 2).copied().unwrap_or(0);
                Color::Rgb(r, g, b)
            }
            _ => Color::Default,
        }
    }

    fn encode_flags(flags: &StyleFlags) -> u8 {
        let bits = flags.0;
        let underline = bits & UNDERLINE_MASK;
        let underline = if underline <= COMBINED_UNDERLINE {
            underline
        } else {
            0
        };
        // The archive shares the low rendition bits and stores strike in bit 7.
        ((bits & (BOLD_BIT | ITALIC_BIT | INVERSE_BIT | DIM_BIT))
            | underline
            | ((bits & STRIKETHROUGH_BIT) >> 1)) as u8
    }

    fn decode_flags(f: u8) -> StyleFlags {
        let bits = u16::from(f);
        let underline = bits & UNDERLINE_MASK;
        let underline = if underline <= COMBINED_UNDERLINE {
            underline
        } else {
            0
        };
        StyleFlags(
            (bits & (BOLD_BIT | ITALIC_BIT | INVERSE_BIT | DIM_BIT))
                | underline
                | ((bits & 128) << 1),
        )
    }

    fn encode_cells(cells: &[TerminalCell], preserve_blink: bool) -> Vec<u8> {
        let mut buf = Vec::new();
        Self::encode_cells_into(cells, preserve_blink, &mut buf);
        buf
    }

    fn encode_ascii_color_prefix(
        cells: &[TerminalCell],
        preserve_blink: bool,
        buf: &mut Vec<u8>,
    ) -> usize {
        let mut index = 0;
        while let Some([first, second]) = cells[index..].first_chunk::<2>() {
            if first.character == second.character
                || !first.character.is_ascii()
                || !second.character.is_ascii()
                || first.foreground != second.foreground
                || first.background != second.background
            {
                break;
            }
            let mut record = [0; 1 + 4 + 4 + 4 + 5];
            record[0] = 1;
            let mut tail = 2;
            tail += Self::encode_color(first.foreground, &mut record[tail..]);
            tail += Self::encode_color(first.background, &mut record[tail..]);
            while let Some(cell) = cells.get(index) {
                if !cell.character.is_ascii()
                    || cell.foreground != first.foreground
                    || cell.background != first.background
                {
                    break;
                }
                let mut run = 1u8;
                while run < u8::MAX && index + usize::from(run) < cells.len() {
                    if cells[index + usize::from(run)] != *cell {
                        break;
                    }
                    run += 1;
                }
                record[1] = cell.character as u8;
                let flags = Self::encode_flags(&cell.flags);
                let extra_flags = Self::archive_extra(cell.flags, preserve_blink);
                let [link_low, link_high] = cell.hyperlink_id.as_raw().to_le_bytes();
                record[tail..tail + 5].copy_from_slice(&[
                    flags,
                    extra_flags,
                    link_low,
                    link_high,
                    run,
                ]);
                if tail == 4 {
                    // Standard foreground and background colors use one byte each.
                    buf.extend_from_slice(&record[..9]);
                } else {
                    buf.extend_from_slice(&record[..tail + 5]);
                }
                index += usize::from(run);
            }
        }
        index
    }

    fn encode_cells_into(cells: &[TerminalCell], preserve_blink: bool, buf: &mut Vec<u8>) {
        buf.clear();
        buf.reserve_exact(cells.len() * 3);
        let mut i = Self::encode_ascii_color_prefix(cells, preserve_blink, buf);
        while i < cells.len() {
            let cell = &cells[i];

            // RLE: count consecutive identical cells (packed flags comparison is a single u16 ==)
            let mut run = 1u8;
            while (run as u16) < 255 && (i + run as usize) < cells.len() {
                let next = &cells[i + run as usize];
                if next.character == cell.character
                    && next.foreground == cell.foreground
                    && next.background == cell.background
                    && next.flags == cell.flags
                    && next.hyperlink_id == cell.hyperlink_id
                {
                    run += 1;
                } else {
                    break;
                }
            }

            let f = Self::encode_flags(&cell.flags);
            let extra = Self::archive_extra(cell.flags, preserve_blink);
            let [link_low, link_high] = cell.hyperlink_id.as_raw().to_le_bytes();
            if let (true, Color::Rgb(r, g, b), Color::Default) =
                (cell.character.is_ascii(), cell.foreground, cell.background)
            {
                // The single-byte glyph and color tags fix every field offset.
                buf.extend_from_slice(&[
                    1,
                    cell.character as u8,
                    ARCHIVE_COLOR_RGB,
                    r,
                    g,
                    b,
                    ARCHIVE_COLOR_DEFAULT,
                    f,
                    extra,
                    link_low,
                    link_high,
                    run,
                ]);
                i += run as usize;
                continue;
            }

            // Format: [char_len:1][char_bytes][fg][bg][flags:1]
            //         [extra_flags:1][hyperlink_id:2][run:1]
            let mut record = [0; 1 + 4 + 4 + 4 + 5];
            let glyph_len = cell.character.encode_utf8(&mut record[1..5]).len();
            record[0] = glyph_len as u8;
            let mut end = 1 + glyph_len;
            end += Self::encode_color(cell.foreground, &mut record[end..]);
            end += Self::encode_color(cell.background, &mut record[end..]);
            record[end..end + 5].copy_from_slice(&[f, extra, link_low, link_high, run]);
            buf.extend_from_slice(&record[..end + 5]);

            i += run as usize;
        }
    }

    fn decode_cells(data: &[u8], cols: usize, archive_flags: u8) -> Vec<TerminalCell> {
        let mut cells = Vec::with_capacity(cols);
        Self::decode_cells_into(data, cols, cols, archive_flags, &mut cells);
        cells
    }

    #[inline]
    fn decode_cells_into(
        data: &[u8],
        stored_cols: usize,
        cols: usize,
        archive_flags: u8,
        cells: &mut Vec<TerminalCell>,
    ) {
        if foreground_runs::is_short(data) {
            if let Some(runs) = foreground_runs::Runs::parse(data, stored_cols, archive_flags) {
                runs.decode_into(cells, cols);
            } else {
                cells.resize(cols, TerminalCell::default());
            }
            return;
        }
        if compact_wide::has_tag(data) {
            if let Some(compact) = compact_wide::decode(data, stored_cols, archive_flags) {
                compact.decode_into(cells, cols);
            } else {
                cells.resize(cols, TerminalCell::default());
            }
            return;
        }
        if compact_ascii_spans::has_tag(data) {
            if let Some(compact) = compact_ascii_spans::decode(data, stored_cols, archive_flags) {
                compact.decode_into(cells, cols);
            } else {
                cells.resize(cols, TerminalCell::default());
            }
            return;
        }
        if let Some(compact) = Self::compact_ascii(data, stored_cols, archive_flags) {
            compact.decode_into(cells, cols);
            return;
        }
        let mut pos = 0;
        while cells.len() < cols {
            let Some((cell, run)) = Self::decode_run(data, &mut pos, archive_flags) else {
                break;
            };
            if run == 1 {
                cells.push(cell);
            } else {
                let end = cells.len() + run.min(cols - cells.len());
                cells.resize(end, cell);
            }
        }
        // Pad to cols
        cells.resize(cols, TerminalCell::default());
    }

    // Keep uncommon lengths out of the hot one-to-three-byte decoder.
    #[inline(never)]
    fn decode_uncommon_run_char(bytes: &[u8]) -> char {
        if let [lead @ 0xf0..=0xf4, second @ 0x80..=0xbf, third @ 0x80..=0xbf, last @ 0x80..=0xbf] =
            bytes
        {
            let scalar = (u32::from(lead & 7) << 18)
                | (u32::from(second & 0x3f) << 12)
                | (u32::from(third & 0x3f) << 6)
                | u32::from(last & 0x3f);
            // The lower bound excludes overlong F0; from_u32 enforces the upper bound.
            if scalar >= 0x10000 {
                return char::from_u32(scalar).unwrap_or(' ');
            }
            return ' ';
        }
        std::str::from_utf8(bytes)
            .ok()
            .and_then(|s| s.chars().next())
            .unwrap_or(' ')
    }

    #[inline]
    fn decode_cell_flags(style: u8, extra: u8, archive_flags: u8) -> StyleFlags {
        // The extra byte starts at the wide-cell bit in the live flags.
        // Its blink bit occupies the slot reserved for protection in live cells.
        let mut mask = WIDE_BIT | WIDE_CONT_BIT;
        if archive_flags & ARCHIVE_PRINTED_SPACES != 0 {
            mask |= PRINTED_SPACE_BIT | TAB_PADDING_BIT;
        }
        if archive_flags & ARCHIVE_EXTENDED_RENDITION != 0 {
            mask |= OVERLINE_BIT | CONCEALED_BIT;
        }
        let high = (u16::from(extra) << WIDE_BIT.trailing_zeros()) & mask;
        let blink = u16::from(extra & 4 != 0) * BLINK_BIT;
        StyleFlags(Self::decode_flags(style).0 | high | blink)
    }

    #[inline]
    fn decode_run_character(data: &[u8], pos: &mut usize) -> Option<char> {
        let ch_len = usize::from(*data.get(*pos)?);
        *pos += 1;
        let bytes = data.get(*pos..*pos + ch_len)?;
        let ch = match bytes {
            [byte] if byte.is_ascii() => char::from(*byte),
            [lead @ 0xc2..=0xdf, last @ 0x80..=0xbf] => {
                let scalar = (u32::from(lead & 0x1f) << 6) | u32::from(last & 0x3f);
                char::from_u32(scalar).unwrap_or(' ')
            }
            // E0 needs an overlong check. from_u32 rejects surrogate scalars.
            [lead @ 0xe1..=0xef, middle @ 0x80..=0xbf, last @ 0x80..=0xbf] => {
                let scalar = (u32::from(lead & 0x0f) << 12)
                    | (u32::from(middle & 0x3f) << 6)
                    | u32::from(last & 0x3f);
                char::from_u32(scalar).unwrap_or(' ')
            }
            _ => Self::decode_uncommon_run_char(bytes),
        };
        *pos += ch_len;
        Some(ch)
    }

    #[inline]
    fn read_run_tail(data: &[u8], pos: &mut usize) -> [u8; 5] {
        let bytes = data.get(*pos..).unwrap_or_default();
        *pos += 5;
        if let Some(tail) = bytes.first_chunk::<5>() {
            *tail
        } else {
            let mut tail = [0; 5];
            tail[..bytes.len()].copy_from_slice(bytes);
            tail
        }
    }

    #[inline]
    fn read_text_run_tail(data: &[u8], pos: &mut usize) -> (u8, u8) {
        // Two single-byte palette codes and the regular five-byte tail fit
        // in one checked read.
        if let Some([foreground, background, _, extra, _, _, run]) =
            data.get(*pos..).and_then(<[u8]>::first_chunk::<7>)
        {
            if Self::color_payload_len(*foreground) | Self::color_payload_len(*background) == 0 {
                *pos += 7;
                return (*extra, *run);
            }
        }
        Self::read_color_tag(data, pos);
        Self::read_color_tag(data, pos);
        let [_, extra, _, _, run] = Self::read_run_tail(data, pos);
        (extra, run)
    }

    #[inline(always)]
    fn decode_run(
        data: &[u8],
        pos: &mut usize,
        archive_flags: u8,
    ) -> Option<(TerminalCell, usize)> {
        let character = Self::decode_run_character(data, pos)?;
        let foreground = Self::decode_color(data, pos);
        let background = Self::decode_color(data, pos);
        let [style, extra_flags, link_low, link_high, run] = Self::read_run_tail(data, pos);
        let flags = Self::decode_cell_flags(style, extra_flags, archive_flags);
        let hyperlink_id = HyperlinkId::from_raw(u16::from_le_bytes([link_low, link_high]));

        Some((
            TerminalCell {
                character,
                foreground,
                background,
                flags,
                hyperlink_id,
            },
            usize::from(run.max(1)),
        ))
    }
}

#[cfg(test)]
pub(crate) fn set_copy_space_flags_for_test(flags: &mut StyleFlags, marked: u8) {
    flags.set_printed_space(marked & 1 != 0);
    flags.set_tab_padding(marked & 2 != 0);
}

#[inline]
fn search_padding(cell: &TerminalCell) -> bool {
    cell.character == ' '
        && cell.background == Color::Default
        && !cell.flags.wide()
        && !cell.flags.wide_continuation()
}

/// 将网格行转换为字符串,并返回每个字符对应的网格列号。
/// 跳过宽字符的续接单元(否则相邻宽字符间会被插入空格导致匹配失败),
/// 因此字符索引与字节偏移都不再等于列号,需经 col_map 映射。
pub fn searchable_line_text(line: &[TerminalCell]) -> (String, Vec<usize>, usize) {
    let mut searchable_len = line.len();
    while searchable_len > 0 && search_padding(&line[searchable_len - 1]) {
        searchable_len -= 1;
    }
    let line = &line[..searchable_len];
    let mut s = String::with_capacity(searchable_len);
    let mut col_map = Vec::with_capacity(searchable_len);
    for (col, cell) in line.iter().enumerate() {
        if cell.flags.wide_continuation() {
            continue;
        }
        s.push(cell.character);
        col_map.push(col);
    }
    (s, col_map, searchable_len)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalCell {
    pub character: char,
    pub foreground: Color,
    pub background: Color,
    pub flags: StyleFlags,
    pub hyperlink_id: HyperlinkId,
}

impl Default for TerminalCell {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl TerminalCell {
    const DEFAULT: Self = Self {
        character: ' ',
        foreground: Color::Default,
        background: Color::Default,
        flags: StyleFlags(0),
        hyperlink_id: HyperlinkId::NONE,
    };

    /// A space explicitly drawn into this cell, rather than tab or erase padding.
    pub fn is_written_space(&self) -> bool {
        self.character == ' '
            && !self.flags.wide_continuation()
            && (self.flags.untracked_drawn_space()
                || (self.flags.printed_space() && !self.flags.tab_padding()))
    }

    /// Physical archive revival preserves explicit occupancy and protection.
    pub(crate) fn is_resize_source_content(&self, preserve_occupancy: bool) -> bool {
        !self.is_reflow_trimmable_blank()
            || (preserve_occupancy && (self.flags.protected() || self.is_written_space()))
    }

    /// Omit trailing padding from a joined logical line. An overline marks
    /// even a space visibly, giving the projected row a cell to paint.
    #[inline]
    pub fn is_reflow_trimmable_blank(&self) -> bool {
        self.character == ' '
            && self.background == Color::Default
            && !self.flags.wide()
            && !self.flags.wide_continuation()
            && !self.flags.printed_space()
            && !self.flags.overline()
            && self.hyperlink_id.is_none()
    }
}

const _: () = assert!(std::mem::size_of::<TerminalCell>() == 16);

/// 追踪改变的行和列区间（脏矩形）
#[derive(Clone, Debug)]
pub struct DirtyRegion {
    pub rows: Vec<(usize, usize)>, // (row_start, row_end)，包含端点
}

impl Default for DirtyRegion {
    fn default() -> Self {
        Self::new()
    }
}

impl DirtyRegion {
    pub fn new() -> Self {
        DirtyRegion { rows: Vec::new() }
    }

    /// 标记某一行为脏
    pub fn mark_row(&mut self, row: usize) {
        if let Some(last) = self.rows.last_mut() {
            if row > 0 && last.1 == row - 1 {
                // 合并相邻的行
                last.1 = row;
                return;
            }
        }
        self.rows.push((row, row));
    }

    /// 标记行范围为脏
    pub fn mark_rows(&mut self, start: usize, end: usize) {
        for row in start..=end {
            self.mark_row(row);
        }
    }

    /// 标记整个网格为脏
    pub fn mark_all(&mut self, rows: usize) {
        self.rows.clear();
        self.rows.push((0, rows.saturating_sub(1)));
    }

    /// 清除脏标记
    pub fn clear(&mut self) {
        self.rows.clear();
    }
}

#[cfg(test)]
mod search_chunk_decode_tests {
    use super::*;
    #[test]
    fn search_chunk_decode_admission_and_rle_expansion_are_bounded() {
        let cells = vec![
            TerminalCell {
                character: 'x',
                foreground: Color::Red,
                ..Default::default()
            };
            1024
        ];
        let mut line = ScrollbackLine::compress(&cells, false);
        let bytes = line.search_encoded_bytes();
        assert!(line.decode_search_row(1023, bytes).is_none());
        assert!(line.decode_search_row(1024, bytes - 1).is_none());
        assert_eq!(line.decode_search_row(1024, bytes).unwrap().len(), 1024);
        // Corrupted compressed input cannot allocate a run beyond cols before
        // its final resize, unlike the general-purpose historical decoder.
        if let CompressedLineData::Encoded(data) = &mut line.data {
            *data.last_mut().unwrap() = 255;
        } else {
            panic!("encoded fixture");
        }
        assert!(line.decode_search_row(1024, bytes).is_none());
    }
    #[test]
    fn search_chunk_plain_padding_has_whole_row_cell_cost() {
        let cells = vec![TerminalCell::default(); 1024];
        let line = ScrollbackLine::compress(&cells, false);
        assert_eq!(line.columns(), 1024);
        assert!(line.decode_search_row(1000, 4096).is_none());
        assert_eq!(line.decode_search_row(1024, 4096).unwrap().len(), 1024);
    }
}

#[cfg(test)]
#[test]
fn latest_capture_change_tracks_cell_region_and_geometry_edits() {
    let mut grid = TerminalGrid::new(4, 8);
    assert!(!grid.captured_rows_unchanged_after(0));
    grid.begin_capture_revision(1);
    grid.begin_capture_revision(2);
    assert!(grid.captured_rows_unchanged_after(1));
    grid.get_mut(3, 0).character = 'X';
    assert!(!grid.captured_rows_unchanged_after(1));
    assert!(grid.captured_rows_unchanged_after(2));

    grid.begin_capture_revision(3);
    grid.scroll_up_by(1, TerminalCell::default());
    assert!(!grid.captured_rows_unchanged_after(2));
    assert!(grid.captured_rows_unchanged_after(3));

    grid.begin_capture_revision(4);
    grid.cells_mut()[0].character = 'Y';
    assert!(!grid.captured_rows_unchanged_after(3));
    grid.begin_capture_revision(5);
    grid.resize(3, 8, TerminalCell::default());
    assert!(!grid.captured_rows_unchanged_after(4));
    assert!(grid.captured_rows_unchanged_after(5));
}

#[cfg(test)]
#[test]
fn cached_ascii_repaint_accepts_only_a_complete_matching_hard_line() {
    let blank = TerminalCell::default();
    let mut grid = TerminalGrid::new(3, 64);
    let text = b"a cached printable line ending in spaces  ";
    for _ in 0..3 {
        grid.overwrite_ascii_repaint(1, text, blank, blank);
    }
    let packet = [text.as_slice(), b"\r\nnext"].concat();
    let len = text.len();
    for cut in 0..len + 2 {
        assert_eq!(grid.repaint_default_ascii(1, &packet[..cut]), None);
    }
    for (index, replacement) in [
        (0, b'X'),
        (16, 0x1b),
        (len - 1, 0x7f),
        (len, b' '),
        (len + 1, b'x'),
    ] {
        let mut changed = packet.clone();
        changed[index] = replacement;
        assert_eq!(grid.repaint_default_ascii(1, &changed), None);
    }
    assert_eq!(grid.repaint_default_ascii(1, &packet), Some(len));
    grid.track_printed_spaces = !grid.track_printed_spaces;
    assert_eq!(grid.repaint_default_ascii(1, &packet), None);
    grid.track_printed_spaces = !grid.track_printed_spaces;
    grid.get_mut(1, 10).foreground = Color::Red;
    assert_eq!(grid.repaint_default_ascii(1, &packet), None);
}

#[cfg(test)]
#[test]
fn ascii_repaint_proof_tracks_row_mutations_and_movement() {
    let input = b"the same ASCII row has printed spaces in its prefix";
    let blank = TerminalCell::default();
    let mut trained = TerminalGrid::new(3, 64);
    trained.track_printed_spaces = true;
    for _ in 0..3 {
        trained.overwrite_ascii_repaint(1, input, blank, blank);
    }
    assert_eq!(
        usize::from(trained.ascii_repaints.slots[1].len),
        input.len()
    );
    trained.begin_capture_revision(1);
    trained.begin_capture_revision(2);
    assert!(trained.captured_rows_unchanged_after(1));
    trained.overwrite_ascii_repaint(1, input, blank, blank);
    assert!(!trained.captured_rows_unchanged_after(1));

    let mutations: &[fn(&mut TerminalGrid)] = &[
        |grid| grid.get_mut(1, 4).foreground = Color::Red,
        |grid| grid[1][5].character = 'w',
        |grid| grid.cells_mut()[64 + 6].character = 'z',
        |grid| grid.row_cells_mut(1, 7..8)[0].flags.set_bold(true),
        |grid| grid.track_printed_spaces = false,
        |grid| grid.resize(4, 63, TerminalCell::default()),
        |grid| {
            grid.shift_rows(
                RegionDirection::Up,
                0..=2,
                1,
                TerminalCell::default(),
                RegionWrapPolicy::MoveWithRows,
                || RawRowId::UNTRACKED,
            );
        },
        |grid| {
            grid.shift_rows(
                RegionDirection::Down,
                0..=2,
                1,
                TerminalCell::default(),
                RegionWrapPolicy::MoveWithRows,
                || RawRowId::UNTRACKED,
            );
        },
    ];
    for mutate in mutations {
        let mut repainted = trained.clone();
        mutate(&mut repainted);
        let mut baseline = repainted.clone();
        for row in 0..repainted.rows() {
            repainted.overwrite_ascii_repaint(row, input, blank, blank);
            baseline.overwrite_ascii(
                row,
                0,
                input,
                blank,
                blank,
                AsciiOverwritePolicy::SharedScreen,
            );
            assert_eq!(repainted[row], baseline[row]);
        }
    }
}

#[cfg(test)]
#[test]
fn ascii_overwrite_changes_only_the_expected_space_and_width_flags() {
    for policy in [
        AsciiOverwritePolicy::SharedScreen,
        AsciiOverwritePolicy::FrostLegacy,
    ] {
        for (tracked, printed) in [(false, false), (false, true), (true, false), (true, true)] {
            let input = b"         a b";
            let mut grid = TerminalGrid::new(1, input.len());
            grid.track_printed_spaces = tracked;
            let mut style = TerminalCell::default();
            style.flags.set_bold(true);
            style.flags.set_protected(true);
            style.flags.set_wide(true);
            style.flags.set_wide_continuation(true);
            style.flags.set_printed_space(printed);
            grid.overwrite_ascii(0, 0, input, style, TerminalCell::default(), policy);
            for (cell, byte) in grid[0].iter().zip(input.iter().copied()) {
                assert_eq!(cell.character, char::from(byte));
                assert_eq!(
                    cell.flags.printed_space(),
                    if tracked { byte == b' ' } else { printed }
                );
                assert_eq!(
                    cell.flags.untracked_drawn_space(),
                    !tracked && !printed && byte == b' '
                );
                assert!(cell.flags.bold() && cell.flags.protected());
                assert!(!cell.flags.wide() && !cell.flags.wide_continuation());
            }
        }
    }
}

#[cfg(test)]
#[test]
fn ascii_overwrite_matches_scalar_cells_for_default_and_styled_renditions() {
    let printable: Vec<u8> = (b' '..=b'~').collect();
    let mut styled = TerminalCell {
        foreground: Color::Rgb(5, 150, 201),
        background: Color::Blue,
        hyperlink_id: HyperlinkId::from_raw(2),
        ..TerminalCell::default()
    };
    styled.flags.set_bold(true);
    let blank = TerminalCell::default();

    for input in [printable.as_slice(), &[b' '; 19]] {
        for rendition in [blank, styled] {
            for track_spaces in [false, true] {
                let mut ascii = TerminalGrid::new(1, input.len());
                let mut scalar = TerminalGrid::new(1, input.len());
                ascii.track_printed_spaces = track_spaces;
                scalar.track_printed_spaces = track_spaces;

                ascii.overwrite_ascii(
                    0,
                    0,
                    input,
                    rendition,
                    blank,
                    AsciiOverwritePolicy::SharedScreen,
                );
                for (column, &byte) in input.iter().enumerate() {
                    scalar.overwrite_graphic(
                        0,
                        column,
                        1,
                        TerminalCell {
                            character: char::from(byte),
                            ..rendition
                        },
                        blank,
                        WideContinuationProtection::FromLead,
                    );
                }
                assert_eq!(ascii[0], scalar[0]);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn fixed_runs_match_scalar_pair_repair_and_copy_provenance() {
    let blank = TerminalCell {
        background: Color::Blue,
        ..TerminalCell::default()
    };
    let mut rendition = TerminalCell {
        foreground: Color::Rgb(5, 81, 171),
        background: blank.background,
        hyperlink_id: HyperlinkId::from_raw(12),
        ..TerminalCell::default()
    };
    rendition.flags.set_protected(true);
    rendition.flags.set_bold(true);
    rendition.flags.set_printed_space(true);

    for fresh in [false, true] {
        for tracked in [false, true] {
            for parity in [0, 1] {
                let mut initial = TerminalGrid::new(2, 15);
                initial.track_printed_spaces = tracked;
                if fresh {
                    initial.seed_fresh_alternate_copy_rows();
                }
                for col in (parity..14).step_by(2) {
                    initial.overwrite_graphic(
                        0,
                        col,
                        2,
                        TerminalCell {
                            character: '界',
                            ..rendition
                        },
                        blank,
                        WideContinuationProtection::FromLead,
                    );
                    if !fresh {
                        initial.set_cluster_text(0, col, "界\u{fe00}").unwrap();
                    }
                }
                initial.set_underline_color(0, 0..15, Color::Red);
                initial.row_wrapped[0] = true;
                initial.mark_resized_wrapped_boundaries();
                initial.begin_capture_revision(11);

                for start in 0..initial.cols() {
                    for (width, mixed, text) in [
                        (1, false, "Ελ"),
                        (1, false, "אבג"),
                        (1, false, "برجل"),
                        (1, true, " α café "),
                        (2, false, "甲乙"),
                        (2, false, "甲乙丙"),
                        (2, false, "甲乙丙丁"),
                    ] {
                        let end = start + width * text.chars().count();
                        if end > initial.cols() {
                            continue;
                        }
                        let (mut batch, mut scalar) = (initial.clone(), initial.clone());
                        let glyphs: Vec<_> = text.chars().collect();
                        match (width, mixed) {
                            (1, true) => batch.overwrite_fixed_run::<1, true>(
                                0, start, &glyphs, rendition, blank,
                            ),
                            (1, false) => batch.overwrite_fixed_run::<1, false>(
                                0, start, &glyphs, rendition, blank,
                            ),
                            _ => batch.overwrite_fixed_run::<2, false>(
                                0, start, &glyphs, rendition, blank,
                            ),
                        }
                        for (index, character) in text.chars().enumerate() {
                            scalar.overwrite_graphic(
                                0,
                                start + width * index,
                                width,
                                TerminalCell {
                                    character,
                                    ..rendition
                                },
                                blank,
                                WideContinuationProtection::FromLead,
                            );
                        }

                        assert_eq!(batch[0], scalar[0]);
                        assert!(batch.margin_origin == scalar.margin_origin);
                        assert_eq!(
                            batch.resized_wrap_boundaries,
                            scalar.resized_wrap_boundaries
                        );
                        assert_eq!(batch.fresh_copy_rows, scalar.fresh_copy_rows);
                        fn padding(
                            row: &Option<Arc<CopyPadding>>,
                        ) -> Option<(usize, usize, &[bool])> {
                            row.as_deref()
                                .map(|row| (row.growth_start, row.copy_floor, row.cells.as_slice()))
                        }
                        assert!(batch
                            .copy_padding
                            .iter()
                            .map(padding)
                            .eq(scalar.copy_padding.iter().map(padding)));
                        assert_eq!(batch.row_annotations(0), scalar.row_annotations(0));
                        assert_eq!(batch.underline_colors, scalar.underline_colors);
                        assert_eq!(batch.row_changes, scalar.row_changes);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn mapped_ascii_keeps_literal_spaces_out_of_the_character_map() {
    let mut grid = TerminalGrid::new(1, 3);
    grid.track_printed_spaces = true;
    grid.overwrite_mapped_ascii(
        0,
        0,
        b"x x",
        TerminalCell::default(),
        TerminalCell::default(),
        |byte| {
            assert_eq!(byte, b'x');
            '│'
        },
    );
    assert_eq!(
        grid[0]
            .iter()
            .map(|cell| cell.character)
            .collect::<String>(),
        "│ │"
    );
    assert!(!grid[0][0].flags.printed_space());
    assert!(grid[0][1].flags.printed_space());
    assert!(!grid[0][2].flags.printed_space());
}

#[cfg(test)]
#[test]
fn ascii_overwrite_preserves_each_profiles_margin_and_decoration_invalidation() {
    for (policy, retained) in [
        (AsciiOverwritePolicy::SharedScreen, true),
        (AsciiOverwritePolicy::FrostLegacy, false),
    ] {
        let mut grid = TerminalGrid::new(1, 6);
        grid.set_cluster_text(0, 0, " \u{301}").unwrap();
        grid.set_underline_color(0, 0..1, Color::Red);
        let blank = TerminalCell::default();
        grid.overwrite_ascii(0, 2, b"AB", blank, blank, policy);
        grid.row_wrapped[0] = true;
        grid.record_wrap_margin(0, 5, true);
        let archived = grid.archive_row(0, true, &mut Vec::new());
        assert_eq!(archived.synthetic_margin_gap(), retained.then_some(5));
        assert_eq!(archived.row_annotations().is_some(), retained);
        assert_eq!(!archived.underline_color_runs().is_empty(), retained);
    }
}

#[cfg(test)]
#[test]
fn graphic_overwrite_repairs_both_partners_with_bce_and_preserves_archive_provenance() {
    let background = Color::Blue;
    let blank = TerminalCell {
        background,
        ..TerminalCell::default()
    };
    let mut protected = StyleFlags::default();
    protected.set_protected(true);
    let rendition = TerminalCell {
        character: '界',
        foreground: Color::Red,
        background,
        flags: protected,
        hyperlink_id: HyperlinkId::from_raw(7),
    };

    for (policy, protects_continuation) in [
        (WideContinuationProtection::FromLead, true),
        (WideContinuationProtection::FromBlank, false),
    ] {
        let mut grid = TerminalGrid::new(1, 7);
        let row_id = RawRowId::new(11);
        grid.row_ids_mut()[0] = row_id;
        grid.overwrite_graphic(0, 1, 2, rendition, blank, policy);
        grid.overwrite_graphic(0, 3, 2, rendition, blank, policy);
        grid.set_cluster_text(0, 1, "界\u{301}").unwrap();
        grid.set_cluster_text(0, 3, "界\u{301}").unwrap();
        grid.set_cluster_text(0, 5, " \u{301}").unwrap();
        grid.set_underline_color(0, 1..6, Color::Red);
        grid.row_wrapped[0] = true;
        grid.record_wrap_margin(0, 6, true);

        grid.overwrite_graphic(0, 2, 2, rendition, blank, policy);

        assert_eq!(*grid.get(0, 1), blank);
        let mut expected_lead = rendition;
        expected_lead.flags.set_wide(true);
        assert_eq!(*grid.get(0, 2), expected_lead);
        let mut expected_continuation = blank;
        expected_continuation.hyperlink_id = rendition.hyperlink_id;
        expected_continuation.flags.set_wide_continuation(true);
        expected_continuation
            .flags
            .set_protected(protects_continuation);
        assert_eq!(*grid.get(0, 3), expected_continuation);
        assert_eq!(*grid.get(0, 4), blank);
        let archived = grid.archive_row(0, true, &mut Vec::new());
        assert_eq!(archived.raw_row_id(), row_id);
        assert_eq!(archived.synthetic_margin_gap(), Some(6));
        let archived_clusters = archived.row_annotations().unwrap();
        assert_eq!(archived_clusters.text(1), None);
        assert_eq!(archived_clusters.text(3), None);
        assert_eq!(archived_clusters.text(5), Some(" \u{301}"));
        assert_eq!(
            archived.underline_color_runs(),
            [UnderlineColorRun {
                start: 5,
                end: 6,
                color: Color::Red,
            }]
        );
    }
}

#[cfg(test)]
#[test]
fn legacy_graphic_repairs_distant_partner_without_touching_intervening_metadata() {
    let cols = 7;
    let mut grid = TerminalGrid::new(2, cols);
    grid.cells.start = cols;
    let blank = TerminalCell {
        background: Color::Blue,
        ..TerminalCell::default()
    };
    let wide = TerminalCell {
        character: '界',
        ..blank
    };
    let narrow = TerminalCell {
        character: 'x',
        ..blank
    };
    let policy = WideContinuationProtection::FromBlank;
    grid.overwrite_graphic(0, 1, 2, wide, blank, policy);
    grid.overwrite_graphic(0, 3, 1, narrow, blank, policy);
    grid.overwrite_graphic(0, 4, 2, wide, blank, policy);
    grid.set_cluster_text(0, 1, "界\u{301}").unwrap();
    grid.set_cluster_text(0, 3, "x\u{301}").unwrap();
    grid.set_cluster_text(0, 4, "界\u{308}").unwrap();
    grid.set_underline_color(0, 1..7, Color::Red);
    grid.seed_fresh_alternate_copy_rows();
    grid.row_wrapped[0] = true;
    grid.resized_wrap_boundaries = vec![Some(2), None];
    grid.begin_capture_revision(2);
    grid.begin_capture_revision(3);
    let previous = grid[0].to_vec();

    grid.overwrite_graphic(0, 2, 3, narrow, blank, policy);

    assert_eq!(
        grid[0],
        [
            previous[0],
            blank,
            narrow,
            previous[3],
            previous[4],
            blank,
            previous[6]
        ]
    );
    assert_eq!(grid.row_annotations(0).unwrap().text(1), None);
    assert_eq!(grid.row_annotations(0).unwrap().text(3), Some("x\u{301}"));
    assert_eq!(grid.row_annotations(0).unwrap().text(4), Some("界\u{308}"));
    assert_eq!(
        grid.underline_colors(0),
        [
            Color::Default,
            Color::Default,
            Color::Default,
            Color::Red,
            Color::Red,
            Color::Default,
            Color::Red,
        ]
    );
    assert!(!grid.fresh_copy_rows[0]);
    assert!(grid.copy_padding[0].is_some());
    assert_eq!(grid.resized_wrap_boundaries[0], Some(3));
    assert_eq!(grid.row_changes, [3, 2]);
}

#[cfg(test)]
#[test]
fn graphic_overwrite_only_copies_shared_annotations_when_a_column_is_removed() {
    let mut grid = TerminalGrid::new(1, 8);
    grid[0][5].character = 'e';
    grid[0][6].character = 'o';
    grid.set_cluster_text(0, 5, "e\u{301}").unwrap();
    grid.set_cluster_text(0, 6, "o\u{308}").unwrap();
    let retained = Arc::clone(grid.row_annotations(0).unwrap());
    let blank = TerminalCell::default();
    let wide = TerminalCell {
        character: '界',
        ..blank
    };

    grid.overwrite_graphic(0, 2, 2, wide, blank, WideContinuationProtection::FromLead);
    assert!(Arc::ptr_eq(grid.row_annotations(0).unwrap(), &retained));

    grid.overwrite_graphic(0, 4, 2, wide, blank, WideContinuationProtection::FromLead);
    let live = grid.row_annotations(0).unwrap();
    assert!(!Arc::ptr_eq(live, &retained));
    assert_eq!(live.text(5), None);
    assert_eq!(live.text(6), Some("o\u{308}"));
    assert_eq!(retained.text(5), Some("e\u{301}"));

    let partially_erased = Arc::clone(live);
    grid.overwrite_graphic(0, 6, 1, blank, blank, WideContinuationProtection::FromLead);
    assert!(grid.row_annotations(0).is_none());
    assert_eq!(partially_erased.text(6), Some("o\u{308}"));
    assert_eq!(retained.text(5), Some("e\u{301}"));
}

#[cfg(test)]
#[test]
fn clipped_right_edge_erase_repairs_wide_lead_and_retains_outside_metadata() {
    let mut grid = TerminalGrid::new(1, 7);
    let blank = TerminalCell {
        background: Color::Blue,
        ..TerminalCell::default()
    };
    let outside = TerminalCell {
        character: 'a',
        foreground: Color::Red,
        ..TerminalCell::default()
    };
    grid.overwrite_graphic(
        0,
        0,
        1,
        outside,
        blank,
        WideContinuationProtection::FromLead,
    );
    grid.overwrite_graphic(
        0,
        2,
        2,
        TerminalCell {
            character: '界',
            ..outside
        },
        blank,
        WideContinuationProtection::FromLead,
    );
    grid.set_cluster_text(0, 0, "a\u{301}").unwrap();
    grid.set_cluster_text(0, 2, "界\u{301}").unwrap();
    grid.set_cluster_text(0, 5, " \u{301}").unwrap();
    grid.set_underline_color(0, 0..7, Color::Red);
    let captured = grid.row_annotations(0).unwrap().clone();

    grid.erase_cells(0, 3..usize::MAX, blank);

    assert_eq!(*grid.get(0, 0), outside);
    assert!(grid[0][2..].iter().all(|cell| *cell == blank));
    assert_eq!(grid.row_annotations(0).unwrap().text(0), Some("a\u{301}"));
    assert_eq!(grid.row_annotations(0).unwrap().text(2), None);
    assert_eq!(grid.row_annotations(0).unwrap().text(5), None);
    assert_eq!(captured.text(2), Some("界\u{301}"));
    assert_eq!(captured.text(5), Some(" \u{301}"));
    assert_eq!(
        grid.underline_color_runs(0).collect::<Vec<_>>(),
        [UnderlineColorRun {
            start: 0,
            end: 2,
            color: Color::Red
        }]
    );
}

#[cfg(test)]
#[test]
fn middle_erase_matches_scalar_order_for_all_small_wide_flag_patterns() {
    fn scalar(grid: &mut TerminalGrid, span: Range<usize>, blank: TerminalCell) {
        for col in span.start..span.end.min(grid.cols()) {
            let flags = grid.get(0, col).flags;
            if col > 0 && flags.wide_continuation() {
                *grid.get_mut(0, col - 1) = blank;
            }
            if col + 1 < grid.cols() && flags.wide() {
                *grid.get_mut(0, col + 1) = blank;
            }
            *grid.get_mut(0, col) = blank;
        }
    }
    for bits in 0..1024usize {
        let mut seed = TerminalGrid::new(1, 5);
        for col in 0..5 {
            let cell = seed.get_mut(0, col);
            cell.character = char::from(b'a' + col as u8);
            cell.flags.set_wide(bits & (1 << (2 * col)) != 0);
            cell.flags
                .set_wide_continuation(bits & (2 << (2 * col)) != 0);
            seed.set_cluster_text(0, col, "e\u{301}").unwrap();
        }
        seed.set_underline_color(0, 0..5, Color::Red);
        for start in 0..5 {
            for end in start + 1..=5 {
                for blank_bits in 0..4 {
                    let mut blank = TerminalCell {
                        background: Color::Blue,
                        ..TerminalCell::default()
                    };
                    blank.flags.set_wide(blank_bits & 1 != 0);
                    blank.flags.set_wide_continuation(blank_bits & 2 != 0);
                    let mut actual = seed.clone();
                    let mut expected = seed.clone();
                    actual.erase_cells(0, start..end, blank);
                    scalar(&mut expected, start..end, blank);
                    assert!(
                        actual.iter().flatten().eq(expected.iter().flatten()),
                        "bits={bits} span={start}..{end} blank={blank_bits}"
                    );
                    assert_eq!(actual.underline_colors, expected.underline_colors);
                    assert_eq!(actual.annotations, expected.annotations);
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn repeated_inline_annotations_share_storage_until_a_row_is_edited() {
    let mut grid = TerminalGrid::new(3, 8);
    let original = "e\u{301}";
    for row in 0..2 {
        grid[row][1].character = 'e';
        grid.set_cluster_text_with(row, 1, original.len(), || {
            ClusterText::short(original).unwrap()
        })
        .unwrap();
    }
    assert!(Arc::ptr_eq(
        grid.row_annotations(0).unwrap(),
        grid.row_annotations(1).unwrap()
    ));

    let edited = "e\u{302}";
    grid.set_cluster_text_with(1, 1, edited.len(), || ClusterText::short(edited).unwrap())
        .unwrap();
    assert_eq!(grid.cluster_text(0, 1), Some(original));
    assert_eq!(grid.cluster_text(1, 1), Some(edited));
    assert!(!Arc::ptr_eq(
        grid.row_annotations(0).unwrap(),
        grid.row_annotations(1).unwrap()
    ));

    grid[2][2].character = 'e';
    grid.set_cluster_text_with(2, 2, original.len(), || {
        ClusterText::short(original).unwrap()
    })
    .unwrap();
    assert_eq!(grid.cluster_text(2, 1), None);
    assert_eq!(grid.cluster_text(2, 2), Some(original));
    grid.erase_annotations(2, 0..8);
    assert!(grid.recent_inline_annotation.upgrade().is_none());
}

#[cfg(test)]
#[test]
fn archived_underline_colors_keep_the_original_row_payload_and_size() {
    assert_eq!(std::mem::size_of::<TerminalCell>(), 16);
    #[cfg(target_pointer_width = "64")]
    assert_eq!(std::mem::size_of::<ScrollbackLine>(), 72);
    for style in [UnderlineStyle::None, UnderlineStyle::Curly] {
        let mut grid = TerminalGrid::new(2, 6);
        grid[0][1].character = 'é';
        grid[0][1].flags.set_underline(style);
        let original = grid.archive_row(0, false, &mut Vec::new());
        grid.set_underline_color(0, 1..3, Color::Rgb(1, 2, 3));
        let decorated = grid.archive_row(0, false, &mut Vec::new());
        assert_eq!(
            format!("{:?}", original.content()),
            format!("{:?}", decorated.content())
        );
        assert_eq!(
            original.search_encoded_bytes(),
            decorated.search_encoded_bytes()
        );
        assert_eq!(original.decompress(), decorated.decompress());
        assert_eq!(crate::history_reflow::source_columns(&original), 2);
        assert_eq!(crate::history_reflow::source_columns(&decorated), 3);
        assert_eq!(
            decorated.underline_color_runs(),
            [UnderlineColorRun {
                start: 1,
                end: 3,
                color: Color::Rgb(1, 2, 3)
            }]
        );
    }
}

#[cfg(test)]
#[test]
fn annotated_encoded_archive_keeps_text_through_copy_suffix_changes() {
    let mut grid = TerminalGrid::new(1, 8);
    grid[0][1].character = 'e';
    grid[0][1].foreground = Color::Rgb(14, 70, 33);
    grid.row_wrapped[0] = true;
    let original = grid.archive_row(0, false, &mut Vec::new());
    let ScrollbackContent::Encoded(expected) = original.content() else {
        panic!("expected encoded baseline row");
    };
    grid.set_cluster_text(0, 1, "e\u{301}").unwrap();
    let mut archived = grid.archive_row(0, false, &mut Vec::new());
    assert!(matches!(
        archived.data,
        CompressedLineData::AnnotatedEncoded { .. }
    ));
    let annotations = archived.row_annotations().unwrap().clone();
    let annotated_bytes = original.retained_bytes() + annotations.retained_bytes();
    assert_eq!(archived.retained_bytes(), annotated_bytes);

    for suffix in [4, 6] {
        archived.set_synthetic_copy_suffix_start(suffix);
        assert_eq!(archived.synthetic_copy_suffix_start(), Some(suffix));
        assert_eq!(archived.reflow_content_len(), original.reflow_content_len());
        assert_eq!(archived.decompress(), original.decompress());
        assert!(
            matches!(archived.content(), ScrollbackContent::Encoded(bytes) if bytes == expected)
        );
        assert!(Arc::ptr_eq(
            archived.row_annotations().unwrap(),
            &annotations
        ));
        assert_eq!(
            archived.row_annotations().unwrap().text(1),
            Some("e\u{301}")
        );
        assert_eq!(
            archived.retained_bytes(),
            annotated_bytes + size_of::<CopySuffixLineData>()
        );
    }
}

#[cfg(test)]
#[test]
fn frost_text_archive_reuses_clusters_and_preserves_independent_retention_charge() {
    for count in 1..=17 {
        let mut grid = TerminalGrid::new(1, 48);
        let mut reference = RowAnnotations::default();
        for i in 0..count {
            let column = i * 2;
            // IndexMut on a whole row discards its previous annotations.
            grid.get_mut(0, column).character = 'e';
            grid.set_cluster_text(0, column, "e\u{301}").unwrap();
            reference.set(column, Arc::from("e\u{301}"));
        }
        // Grow the source beyond the capacity a text-only archive would need.
        for column in 35..48 {
            grid.set_cluster_text(0, column, "x\u{308}").unwrap();
        }
        grid.erase_annotations(0, 35..48);
        assert_eq!(grid.row_annotations(0).unwrap().texts().count(), count);
        let archived = grid.archive_frost_rich_text_row_with(0, None);
        let annotations = archived.row_annotations().unwrap();
        assert_eq!(annotations.retained_bytes(), reference.retained_bytes());
        assert_eq!(
            annotations.texts().collect::<Vec<_>>(),
            reference.texts().collect::<Vec<_>>()
        );
        for column in (0..count * 2).step_by(2) {
            let original = grid
                .row_annotations(0)
                .unwrap()
                .shared_text(column)
                .unwrap();
            assert!(Arc::ptr_eq(
                annotations.shared_text(column).unwrap(),
                original
            ));
        }
        grid.erase_cells(0, 0..48, TerminalCell::default());
        assert_eq!(annotations.text(0), Some("e\u{301}"));
    }
}

#[cfg(test)]
#[test]
fn archived_cluster_preserves_the_codec_and_counts_decorated_space_as_content() {
    let mut grid = TerminalGrid::new(1, 6);
    grid[0][1].character = 'a';
    let original = grid.archive_row(0, false, &mut Vec::new());
    grid.set_cluster_text(0, 1, "a\u{301}").unwrap();
    grid.set_cluster_text(0, 5, " \u{300}").unwrap();
    let decorated = grid.archive_row(0, false, &mut Vec::new());
    assert!(matches!(
        original.content(),
        ScrollbackContent::Plain(" a", 4)
    ));
    assert!(matches!(
        decorated.content(),
        ScrollbackContent::Plain(" a", 4)
    ));
    assert_eq!(original.decompress(), decorated.decompress());
    assert_eq!(original.reflow_content_len(), 2);
    assert_eq!(decorated.reflow_content_len(), 6);
    assert_eq!(decorated.underline_color_end(), 0);
    assert_eq!(crate::history_reflow::source_columns(&decorated), 6);
    assert_eq!(
        decorated.row_annotations().unwrap().text(5),
        Some(" \u{300}")
    );
    grid.erase_cells(0, 0..6, TerminalCell::default());
    assert!(grid.row_annotations(0).is_none());
    assert_eq!(
        decorated.row_annotations().unwrap().text(1),
        Some("a\u{301}")
    );
}

// Regression oracle pinned to fb477d1c; deliberately independent of the streaming visitor.
#[cfg(test)]
impl ScrollbackLine {
    fn pinned_decode_cells(data: &[u8], cols: usize) -> Vec<TerminalCell> {
        let mut cells = Vec::with_capacity(cols);
        let mut pos = 0;
        while pos < data.len() {
            let ch_len = data[pos] as usize;
            pos += 1;
            if pos + ch_len > data.len() {
                break;
            }
            let ch = std::str::from_utf8(&data[pos..pos + ch_len])
                .ok()
                .and_then(|s| s.chars().next())
                .unwrap_or(' ');
            pos += ch_len;

            let fg = Self::decode_color(data, &mut pos);
            let bg = Self::decode_color(data, &mut pos);
            let f = data.get(pos).copied().unwrap_or(0);
            pos += 1;
            let extra_flags = data.get(pos).copied().unwrap_or(0);
            pos += 1;
            let hyperlink = u16::from_le_bytes([
                data.get(pos).copied().unwrap_or(0),
                data.get(pos + 1).copied().unwrap_or(0),
            ]);
            pos += 2;
            let run = data.get(pos).copied().unwrap_or(1).max(1);
            pos += 1;

            let mut flags = Self::decode_flags(f);
            flags.set_wide(extra_flags & 1 != 0);
            flags.set_wide_continuation(extra_flags & 2 != 0);
            flags.set_blink(extra_flags & 4 != 0);

            let cell = TerminalCell {
                character: ch,
                foreground: fg,
                background: bg,
                flags,
                hyperlink_id: HyperlinkId::from_raw(hyperlink),
            };
            for _ in 0..run {
                cells.push(cell);
            }
        }
        // Pad to cols
        cells.resize(cols, TerminalCell::default());
        cells
    }
}

#[cfg(test)]
fn assert_direct_ascii_spans(line: &ScrollbackLine) {
    let expected = line.decompress();
    let mut boundaries = vec![
        0,
        1,
        15,
        16,
        31,
        32,
        line.columns().saturating_sub(1),
        line.columns(),
    ];
    boundaries.retain(|&column| column <= line.columns());
    boundaries.sort_unstable();
    boundaries.dedup();
    for &start in &boundaries {
        for &end in boundaries.iter().filter(|&&end| end >= start) {
            assert_eq!(
                line.ascii_cells_in(start..end).unwrap().as_ref(),
                &expected[start..end]
            );
        }
    }
    assert!(line.ascii_cells_in(0..line.columns() + 1).is_none());
}

#[cfg(test)]
mod decoder_parity {
    use super::*;

    #[test]
    fn standard_color_archive_records_keep_their_byte_layout() {
        let mut flags = StyleFlags::new();
        flags.set_bold(true);
        flags.set_underline(UnderlineStyle::Dashed);
        flags.set_strikethrough(true);
        flags.set_blink(true);
        let cell = TerminalCell {
            character: 'a',
            foreground: Color::Red,
            flags,
            hyperlink_id: HyperlinkId::from_raw(0x1234),
            ..TerminalCell::default()
        };
        let bytes = ScrollbackLine::encode_cells(
            &[
                cell,
                TerminalCell {
                    character: 'b',
                    ..cell
                },
            ],
            true,
        );
        assert_eq!(
            bytes,
            [1, b'a', 2, 0, 149, 4, 0x34, 0x12, 1, 1, b'b', 2, 0, 149, 4, 0x34, 0x12, 1]
        );
    }

    #[test]
    fn compact_styled_ascii_matches_legacy_cells_search_and_text() {
        for color in [Color::Red, Color::Indexed(47), Color::Rgb(1, 2, 3)] {
            for marked in [false, true] {
                for blink in [false, true] {
                    let cells: Vec<_> = "colored archive text with spaces "
                        .repeat(3)
                        .chars()
                        .map(|character| {
                            let mut cell = TerminalCell {
                                character,
                                foreground: color,
                                background: Color::Rgb(4, 5, 6),
                                hyperlink_id: HyperlinkId::from_raw(300),
                                ..TerminalCell::default()
                            };
                            cell.flags.set_bold(true);
                            cell.flags.set_blink(true);
                            cell.flags.set_overline(true);
                            if character == ' ' {
                                if marked {
                                    cell.flags.set_printed_space(true);
                                    cell.flags.set_tab_padding(true);
                                } else {
                                    cell.flags.mark_untracked_drawn_space();
                                }
                            }
                            cell
                        })
                        .collect();
                    let old =
                        ScrollbackLine::compress_with_policy(&cells, false, blink, None, false);
                    let new =
                        ScrollbackLine::compress_with_policy(&cells, false, blink, None, true);
                    let ScrollbackContent::Encoded(bytes) = new.content() else {
                        panic!("styled row")
                    };
                    assert!(bytes.starts_with(&[0, b'S', 1]));
                    assert!(new.search_encoded_bytes() < old.search_encoded_bytes());
                    assert_eq!(new.decompress(), old.decompress());
                    assert_direct_ascii_spans(&new);
                    assert_eq!(
                        new.decode_search_row(256, 4096),
                        old.decode_search_row(256, 4096)
                    );
                    assert_eq!(new.search_text(), old.search_text());
                    let visit = |line: &ScrollbackLine| {
                        let mut result = Vec::new();
                        line.visit_search_cells(|column, cell| result.push((column, cell)));
                        result
                    };
                    assert_eq!(visit(&new), visit(&old));
                    let text = |line: &ScrollbackLine| {
                        let mut result = Vec::new();
                        line.visit_text_runs(|run| {
                            for column in run.column..run.column + run.count {
                                result.push((
                                    column,
                                    run.character,
                                    run.wide_continuation,
                                    run.printed_space,
                                ));
                            }
                        });
                        result
                    };
                    assert_eq!(text(&new), text(&old));
                    for end in 0..bytes.len() {
                        assert!(ScrollbackLine::compact_ascii(
                            &bytes[..end],
                            cells.len(),
                            new.archive_flags
                        )
                        .is_none());
                    }
                }
            }
        }
        let mut repeated = TerminalCell {
            character: 'x',
            foreground: Color::Red,
            ..TerminalCell::default()
        };
        assert!(ScrollbackLine::encode_compact_ascii(&[repeated; 80], false, &mut false).is_none());
        repeated.character = '界';
        assert!(ScrollbackLine::encode_compact_ascii(&[repeated; 80], false, &mut false).is_none());
    }

    #[test]
    fn compact_tail_keeps_full_row_fallback_when_the_prefix_is_too_small() {
        let foreground = Color::Rgb(1, 2, 3);
        let mut cells = [TerminalCell {
            foreground,
            ..TerminalCell::default()
        }; 6];
        for cell in &mut cells[..3] {
            cell.character = 'A';
        }

        let compact = ScrollbackLine::compress_with_policy(&cells, false, false, None, true);
        assert!(
            matches!(compact.content(), ScrollbackContent::Encoded(bytes)
            if bytes.starts_with(&[0, b'S', 1]))
        );
        assert_eq!(compact.decompress(), cells);
    }

    #[test]
    fn compact_erase_tail_preserves_colors_and_space_occupancy() {
        for (content, foreground, background) in [
            (
                "persistent-pen-scrolling-output",
                Color::Red,
                Color::Default,
            ),
            (
                "persistent pen scrolling output",
                Color::Indexed(42),
                Color::Default,
            ),
            (
                "persistent pen scrolling output ",
                Color::Rgb(1, 2, 3),
                Color::Blue,
            ),
        ] {
            let mut cells: Vec<_> = content
                .chars()
                .map(|character| {
                    let mut flags = StyleFlags::default();
                    flags.set_printed_space(character == ' ');
                    TerminalCell {
                        character,
                        foreground,
                        background,
                        flags,
                        ..TerminalCell::default()
                    }
                })
                .collect();
            cells.resize(
                160,
                TerminalCell {
                    foreground,
                    ..TerminalCell::default()
                },
            );
            let archive = |cells: &[TerminalCell], compact| {
                ScrollbackLine::compress_with_policy(cells, false, false, None, compact)
            };
            let compact = archive(&cells, true);
            let legacy = archive(&cells, false);
            let ScrollbackContent::Encoded(bytes) = compact.content() else {
                panic!("expected styled row");
            };
            assert!(bytes.starts_with(&[0, b'S', 2]));
            assert!(compact.search_encoded_bytes() < legacy.search_encoded_bytes());
            assert_eq!(compact.decompress(), cells);
            assert_direct_ascii_spans(&compact);
            assert_eq!(compact.decode_search_row(160, 4096), Some(cells.clone()));
            assert_eq!(compact.search_text(), legacy.search_text());
            let mut decoded = Vec::new();
            compact.decompress_into(&mut decoded);
            assert_eq!(decoded, cells);
            let mut streamed = Vec::new();
            compact.visit_search_cells(|column, cell| streamed.push((column, cell)));
            assert_eq!(
                streamed,
                cells.iter().copied().enumerate().collect::<Vec<_>>()
            );
            let mut text = Vec::new();
            compact.visit_text_runs(|run| {
                if run.column >= content.len() {
                    assert_eq!(
                        (run.column, run.count),
                        (content.len(), 160 - content.len())
                    );
                }
                text.extend(
                    (run.column..run.column + run.count)
                        .map(|column| (column, run.character, run.printed_space)),
                );
            });
            assert_eq!(
                text,
                cells
                    .iter()
                    .enumerate()
                    .map(|(column, cell)| (column, cell.character, cell.flags.printed_space()))
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                compact.compact_copy_text(bytes),
                Some((content, 160 - content.len()))
            );
            for end in 0..bytes.len() {
                assert!(
                    ScrollbackLine::compact_ascii(&bytes[..end], 160, compact.archive_flags)
                        .is_none()
                );
            }
            let mut damaged = bytes.to_vec();
            for index in bytes.len() - content.len()..bytes.len() {
                for byte in [0x1f, 0x7f, 0x80, 0xff] {
                    damaged[index] = byte;
                    assert!(
                        ScrollbackLine::compact_ascii(&damaged, 160, compact.archive_flags)
                            .is_none()
                    );
                }
                damaged[index] = bytes[index];
            }

            // A different rendition inside the prefix must retain legacy cells.
            let mut mixed = cells.clone();
            mixed[1].foreground = Color::Green;
            let mixed_archive = archive(&mixed, true);
            assert!(
                matches!(mixed_archive.content(), ScrollbackContent::Encoded(bytes)
                if !bytes.starts_with(&[0, b'S', 2]))
            );
            assert_eq!(mixed_archive.decompress(), mixed);

            // A partial fill cannot implicitly paint through the row's final column.
            cells[159] = TerminalCell::default();
            let partial = archive(&cells, true);
            assert!(
                matches!(partial.content(), ScrollbackContent::Encoded(bytes)
                if !bytes.starts_with(&[0, b'S', 2]))
            );
            assert_eq!(partial.decompress(), cells);
        }
    }

    #[test]
    fn archived_bytes_leave_the_reusable_encoder_buffer() {
        let mut grid = TerminalGrid::new(1, 120);
        let mut scratch = Vec::new();
        for (column, cell) in grid[0].iter_mut().enumerate() {
            cell.character = char::from(b'a' + (column % 26) as u8);
            cell.foreground = Color::Indexed(47);
        }
        let first = grid.archive_row(0, false, &mut scratch);
        let before = grid[0].to_vec();
        let ScrollbackContent::Encoded(bytes) = first.content() else {
            panic!("indexed cells require encoded storage");
        };
        assert_eq!(
            first.retained_bytes(),
            size_of::<ScrollbackLine>() + bytes.len()
        );
        let capacity = scratch.capacity();
        assert!((1..=ARCHIVE_SCRATCH_LIMIT).contains(&capacity));
        assert!(scratch.is_empty());

        grid[0][0].character = 'Z';
        let second = grid.archive_row(0, false, &mut scratch);
        assert_eq!(first.decompress(), before);
        assert_eq!(second.decompress(), grid[0]);
        assert_eq!(scratch.capacity(), capacity);

        let mut wide = TerminalGrid::new(1, 1024);
        for (column, cell) in wide[0].iter_mut().enumerate() {
            cell.character = char::from(b'a' + (column % 26) as u8);
            cell.foreground = Color::Rgb(1, 2, 3);
            cell.background = Color::Rgb(4, 5, 6);
        }
        let large = wide.archive_row(0, false, &mut scratch);
        assert_eq!(large.decompress(), wide[0]);
        assert_eq!(scratch.capacity(), 0);
    }

    #[test]
    fn archive_text_runs_match_stored_cells_across_truncation_and_width_limits() {
        let glyph = TerminalCell {
            character: '𐐀',
            foreground: Color::Rgb(1, 2, 3),
            background: Color::Indexed(47),
            hyperlink_id: HyperlinkId::from_raw(9),
            ..TerminalCell::default()
        };
        let mut printed = glyph;
        printed.character = ' ';
        printed.flags.set_printed_space(true);
        let mut continuation = glyph;
        continuation.character = ' ';
        continuation.flags.set_wide_continuation(true);
        let mut cells = vec![glyph; 256];
        cells.extend([continuation, printed, printed]);
        let encoded = ScrollbackLine::compress(&cells, false);
        let ScrollbackContent::Encoded(bytes) = encoded.content() else {
            panic!("the mixed-rendition fixture needs encoded storage");
        };
        for length in 0..=bytes.len() {
            let mut line = encoded.clone();
            line.data = CompressedLineData::Encoded(bytes[..length].into());
            for width in [0, 1, 17, 255, 256, 257, 259, 260] {
                line.cols = width;
                let mut expected = Vec::new();
                line.visit_search_cells(|column, cell| {
                    expected.push((
                        column,
                        cell.character,
                        cell.flags.wide_continuation(),
                        cell.flags.printed_space(),
                    ));
                });
                let mut actual = Vec::new();
                line.visit_text_runs(|run| {
                    actual.extend((run.column..run.column + run.count).map(|column| {
                        (
                            column,
                            run.character,
                            run.wide_continuation,
                            run.printed_space,
                        )
                    }));
                });
                assert_eq!(actual, expected, "length {length}, width {width}");
            }
        }
    }

    #[test]
    fn reused_archive_colors_preserve_rendition_and_run_boundaries() {
        let mut style = TerminalCell {
            foreground: Color::Indexed(36),
            background: Color::Rgb(31, 12, 177),
            hyperlink_id: HyperlinkId::from_raw(42),
            ..TerminalCell::default()
        };
        style.flags.set_blink(true);
        style.flags.set_overline(true);

        let recolored = TerminalCell {
            foreground: Color::Rgb(182, 1, 9),
            ..style
        };
        let relinked = TerminalCell {
            hyperlink_id: HyperlinkId::from_raw(300),
            ..style
        };
        let mut concealed = relinked;
        concealed.flags.set_concealed(true);

        let mut drawn_space = style;
        drawn_space.flags.set_printed_space(true);
        let mut tab_space = drawn_space;
        tab_space.flags.set_tab_padding(true);

        let records = [
            ('a', 1, style),
            ('b', 1, style),
            ('c', 1, style),
            ('d', 1, style),
            ('e', 1, relinked),
            (' ', 1, drawn_space),
            (' ', 1, tab_space),
            ('h', 1, concealed),
            ('x', 255, style),
            ('x', 3, style),
            ('r', 1, recolored),
            ('t', 1, recolored),
            ('é', 1, style),
            ('e', 1, style),
            ('界', 1, style),
            ('f', 1, recolored),
            ('g', 1, relinked),
            ('h', 1, concealed),
            ('i', 1, concealed),
            ('😀', 1, concealed),
            ('z', 1, style),
        ];

        for preserve_blink in [false, true] {
            let mut cells = Vec::new();
            let mut expected = Vec::new();
            for (character, run, mut cell) in records {
                cell.character = character;
                cells.extend(std::iter::repeat_n(cell, usize::from(run)));
                let mut record = ScrollbackLine::encode_cells(&[cell], preserve_blink);
                *record.last_mut().unwrap() = run;
                expected.extend(record);
            }
            assert_eq!(
                ScrollbackLine::encode_cells(&cells, preserve_blink),
                expected
            );
        }
    }

    #[test]
    fn packed_archive_flags_match_scalar_reference_for_all_bytes() {
        for byte in 0..=u8::MAX {
            let mut expected = StyleFlags::default();
            expected.set_bold(byte & 1 != 0);
            expected.set_italic(byte & 2 != 0);
            expected.set_underline(match (byte >> 2) & 7 {
                1 => UnderlineStyle::Single,
                2 => UnderlineStyle::Double,
                3 => UnderlineStyle::Curly,
                4 => UnderlineStyle::Dotted,
                5 => UnderlineStyle::Dashed,
                _ => UnderlineStyle::None,
            });
            if (byte >> 2) & 7 == COMBINED_UNDERLINE_VALUE as u8 {
                expected.set_basic_underline_component(false, true);
                expected.set_basic_underline_component(true, true);
            }
            expected.set_inverse(byte & 32 != 0);
            expected.set_dim(byte & 64 != 0);
            expected.set_strikethrough(byte & 128 != 0);
            assert_eq!(ScrollbackLine::decode_flags(byte), expected, "{byte}");
        }
    }

    #[test]
    fn packed_archive_extra_flags_match_scalar_reference_for_all_bytes() {
        for archive_flags in [
            0,
            ARCHIVE_PRINTED_SPACES,
            ARCHIVE_EXTENDED_RENDITION,
            ARCHIVE_PRINTED_SPACES | ARCHIVE_EXTENDED_RENDITION,
        ] {
            for style in [0, 0b1111_0111, u8::MAX] {
                for extra in 0..=u8::MAX {
                    let mut expected = ScrollbackLine::decode_flags(style);
                    expected.set_wide(extra & 1 != 0);
                    expected.set_wide_continuation(extra & 2 != 0);
                    expected.set_blink(extra & 4 != 0);
                    if archive_flags & ARCHIVE_PRINTED_SPACES != 0 {
                        expected.set_printed_space(extra & 8 != 0);
                        expected.set_tab_padding(extra & 16 != 0);
                    }
                    if archive_flags & ARCHIVE_EXTENDED_RENDITION != 0 {
                        expected.set_overline(extra & ARCHIVE_CELL_OVERLINE != 0);
                        expected.set_concealed(extra & ARCHIVE_CELL_CONCEALED != 0);
                    }
                    assert_eq!(
                        ScrollbackLine::decode_cell_flags(style, extra, archive_flags),
                        expected,
                        "{style:#04x} {extra:#04x} {archive_flags:#04x}"
                    );
                }
            }
        }
    }

    #[test]
    fn plain_search_columns_match_scalars_through_archive_geometry_overflow() {
        for width in [0, 1, 96, 200, 65_535, 65_536, 65_537] {
            for (character, trailing) in [('a', 0), ('é', 1), ('Ж', width / 2), (' ', width)] {
                let mut row = vec![TerminalCell::default(); width];
                for cell in row.iter_mut().take(width.saturating_sub(trailing)) {
                    cell.character = character;
                }
                let line = ScrollbackLine::compress(&row, false);
                let (text, map, columns) = line.search_text();
                assert_eq!(columns, text.chars().count(), "width {width}");
                assert!(map.is_none());
            }
        }
    }

    #[test]
    fn reused_decode_scratch_replaces_prior_rows_and_keeps_capacity() {
        let mut scratch = Vec::with_capacity(600);
        let capacity = scratch.capacity();
        for (width, character, colored) in [
            (400, 'x', false),
            (3, 'é', false),
            (256, '界', true),
            (0, ' ', false),
            (120, 'z', true),
        ] {
            let row = vec![
                TerminalCell {
                    character,
                    foreground: if colored { Color::Red } else { Color::Default },
                    ..TerminalCell::default()
                };
                width
            ];
            let retained = ScrollbackLine::compress(&row, false);
            retained.decompress_into(&mut scratch);
            assert_eq!(scratch, row);
            assert_eq!(scratch.capacity(), capacity);
        }
    }

    #[test]
    fn stored_decoder_rle_boundary_clipping_parity() {
        let cell = TerminalCell {
            character: 'İ',
            foreground: Color::Rgb(1, 2, 3),
            hyperlink_id: HyperlinkId::from_raw(65535),
            ..Default::default()
        };
        for n in [0, 1, 254, 255, 256, 510, 511, 600] {
            let bytes = ScrollbackLine::encode_cells(&vec![cell; n], true);
            for cols in [0, 1, 17, 254, 255, 256, 511, 601] {
                for length in 0..=bytes.len() {
                    let mut streamed = Vec::new();
                    ScrollbackLine::visit_encoded_cells(&bytes[..length], cols, 0, |_, cell| {
                        streamed.push(cell)
                    });
                    streamed.resize(cols, TerminalCell::default());
                    assert_eq!(
                        streamed,
                        ScrollbackLine::pinned_decode_cells(&bytes[..length], cols)
                    );
                    assert_eq!(
                        ScrollbackLine::decode_cells(&bytes[..length], cols, 0),
                        streamed
                    );
                }
            }
        }
    }

    #[test]
    fn longest_archive_record_keeps_both_rgb_colors_and_the_run_boundary() {
        let mut cell = TerminalCell {
            character: '𐐀',
            foreground: Color::Rgb(1, 2, 3),
            background: Color::Rgb(4, 5, 6),
            hyperlink_id: HyperlinkId::from_raw(0x1234),
            ..TerminalCell::default()
        };
        cell.flags.set_bold(true);
        cell.flags.set_blink(true);
        cell.flags.set_underline(UnderlineStyle::Dashed);
        let cells = vec![cell; 256];
        let run = [
            4, 0xf0, 0x90, 0x90, 0x80, 18, 1, 2, 3, 18, 4, 5, 6, 21, 4, 0x34, 0x12, 255,
        ];
        let mut expected = run.repeat(2);
        *expected.last_mut().unwrap() = 1;
        let line = ScrollbackLine::compress_preserving_blink(&cells, true);
        assert!(
            matches!(line.content(), ScrollbackContent::Encoded(bytes) if bytes == expected.as_slice())
        );
        assert_eq!(line.decompress(), cells);
    }

    #[test]
    fn encoded_runs_preserve_valid_scalars_and_replace_invalid_utf8() {
        let cell = TerminalCell {
            character: '界',
            foreground: Color::Red,
            ..Default::default()
        };
        let encoded = ScrollbackLine::encode_cells(&[cell; 2], true);
        for (bytes, character) in [
            ([0xc2, 0x80].as_slice(), '\u{80}'),
            ([0xc3, 0xa9].as_slice(), 'é'),
            ([0xd0, 0x96].as_slice(), 'Ж'),
            ([0xdf, 0xbf].as_slice(), '\u{7ff}'),
            ([0xc0, 0x80].as_slice(), ' '),
            ([0xc3, b'A'].as_slice(), ' '),
            ([0xe0, 0xa0, 0x80].as_slice(), '\u{800}'),
            ([0xe0, 0x9f, 0xbf].as_slice(), ' '),
            ([0xe7, 0x95, 0x8c].as_slice(), '界'),
            ([0xed, 0x9f, 0xbf].as_slice(), '\u{d7ff}'),
            ([0xed, 0xa0, 0x80].as_slice(), ' '),
            ([0xef, 0xbf, 0xbd].as_slice(), '\u{fffd}'),
            ([0xf0, 0x90, 0x80, 0x80].as_slice(), '\u{10000}'),
            ([0xf0, 0x9f, 0xa7, 0xaa].as_slice(), '🧪'),
            ([0xf4, 0x8f, 0xbf, 0xbf].as_slice(), '\u{10ffff}'),
            ([0xf0, 0x8f, 0xbf, 0xbf].as_slice(), ' '),
            ([0xf4, 0x90, 0x80, 0x80].as_slice(), ' '),
            ([0xf0, 0x90, 0x80, b'Y'].as_slice(), ' '),
        ] {
            let mut modified = vec![bytes.len() as u8];
            modified.extend_from_slice(bytes);
            modified.extend_from_slice(&encoded[4..]);
            let expected = [TerminalCell { character, ..cell }; 2];
            assert_eq!(
                ScrollbackLine::decode_cells(&modified, 2, 0),
                expected,
                "{bytes:02x?}"
            );
        }
    }

    #[test]
    fn stored_decoder_matches_pinned_oracle_on_truncation_and_runs() {
        let mut seed = 0xdefaced_u64;
        for length in 0..128 {
            for _ in 0..64 {
                let mut bytes = Vec::new();
                for _ in 0..length {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    bytes.push(seed as u8);
                }
                for cols in [0, 1, 2, 17, 255, 512] {
                    let mut streamed = Vec::new();
                    ScrollbackLine::visit_encoded_cells(&bytes, cols, 0, |_, cell| {
                        streamed.push(cell)
                    });
                    streamed.resize(cols, TerminalCell::default());
                    assert_eq!(streamed, ScrollbackLine::pinned_decode_cells(&bytes, cols));
                    assert_eq!(ScrollbackLine::decode_cells(&bytes, cols, 0), streamed);
                }
            }
        }
    }
}

#[cfg(test)]
mod rectangular_copy_tests {
    use super::*;

    #[test]
    fn overlapping_row_copy_snapshots_text_and_decoration() {
        let mut grid = TerminalGrid::new(1, 8);
        for (column, character) in "abcdefgh".chars().enumerate() {
            grid.get_mut(0, column).character = character;
        }
        grid.set_cluster_text(0, 1, "b\u{301}");
        grid.set_cluster_text(0, 7, "h\u{301}");
        grid.set_underline_color(0, 1..3, Color::Rgb(1, 2, 3));
        let original = grid
            .row_annotations(0)
            .unwrap()
            .shared_text(1)
            .unwrap()
            .clone();
        let mut scratch = RectangularCopyScratch::default();
        assert!(grid.rectangular_copy_fits(0, 0..5, 0, 2));
        assert_eq!(
            grid.copy_rectangular_row(0, 0..5, 0, 2, &mut scratch, false),
            2..7
        );
        assert_eq!(
            grid.iter()
                .flatten()
                .map(|cell| cell.character)
                .collect::<String>(),
            "ababcdeh"
        );
        assert!(Arc::ptr_eq(
            grid.row_annotations(0).unwrap().shared_text(3).unwrap(),
            &original
        ));
        assert_eq!(grid.cluster_text(0, 7), Some("h\u{301}"));
        assert_eq!(grid.underline_colors(0)[3..5], [Color::Rgb(1, 2, 3); 2]);
        assert_eq!(grid.underline_colors(0)[2], Color::Default);
    }

    #[test]
    fn clipped_halves_preserve_style_and_clear_target_partners() {
        let mut grid = TerminalGrid::new(2, 8);
        grid.get_mut(0, 1).flags.set_wide(true);
        grid.get_mut(0, 2).flags.set_wide_continuation(true);
        grid.get_mut(0, 4).flags.set_wide(true);
        grid.get_mut(0, 5).flags.set_wide_continuation(true);
        grid.get_mut(0, 2).foreground = Color::Rgb(1, 2, 3);
        grid.set_cluster_text(0, 2, "excluded");
        grid.set_cluster_text(0, 4, "excluded");
        grid.set_underline_color(0, 2..5, Color::Rgb(4, 5, 6));
        grid.get_mut(1, 0).flags.set_wide(true);
        grid.get_mut(1, 1).flags.set_wide_continuation(true);
        grid.get_mut(1, 3).flags.set_wide(true);
        grid.get_mut(1, 4).flags.set_wide_continuation(true);
        let mut scratch = RectangularCopyScratch::default();
        assert_eq!(
            grid.copy_rectangular_row(0, 2..5, 1, 1, &mut scratch, false),
            0..5
        );
        for column in [1, 3] {
            assert_eq!(grid.get(1, column).character, ' ');
            assert!(!grid.get(1, column).flags.wide());
            assert!(!grid.get(1, column).flags.wide_continuation());
            assert_eq!(grid.cluster_text(1, column), None);
        }
        assert_eq!(*grid.get(1, 0), TerminalCell::default());
        assert_eq!(*grid.get(1, 4), TerminalCell::default());
        assert_eq!(grid.get(1, 1).foreground, Color::Rgb(1, 2, 3));
        assert_eq!(grid.underline_colors(1)[1..4], [Color::Rgb(4, 5, 6); 3]);
        assert!(!grid.rectangular_copy_fits(0, 2..5, 1, usize::MAX));
        assert!(!grid.rectangular_copy_fits(0, 5..5, 1, 0));
    }
}

#[cfg(test)]
mod rectangular_rendition_tests {
    use super::*;

    #[test]
    fn explicit_wide_tail_rendition_round_trips_through_both_archives() {
        let mut grid = TerminalGrid::new(1, 80);
        let blank = TerminalCell {
            foreground: Color::Red,
            background: Color::Magenta,
            ..TerminalCell::default()
        };
        let mut pen = TerminalCell {
            character: '界',
            ..blank
        };
        pen.flags.set_bold(true);
        pen.flags.set_inverse(true);
        pen.flags.set_underline(UnderlineStyle::Single);
        for column in (0..80).step_by(2) {
            grid.overwrite_graphic(
                0,
                column,
                2,
                pen,
                blank,
                WideContinuationProtection::FromLead,
            );
        }
        let ordinary_tail = grid[0][1];
        assert_eq!(
            ordinary_tail.flags.archive_rendition(),
            StyleFlags::default()
        );
        assert!(!ordinary_tail.flags.tab_padding());
        grid.apply_rectangular_rendition(
            0,
            1..2,
            true,
            RectangularRendition::compile(&[0], false, false),
            true,
        );
        assert!(grid[0][1].flags.tab_padding());
        assert!(!grid[0][1].is_written_space());
        assert_eq!(grid[0][3], ordinary_tail);
        grid.apply_rectangular_rendition(
            0,
            5..6,
            true,
            RectangularRendition::compile(&[0, 5], false, false),
            true,
        );
        let mut expected = grid[0].to_vec();
        expected[5].flags.set_blink(false);

        for compact in [false, true] {
            let archive =
                ScrollbackLine::compress_with_policy(&grid[0], true, false, None, compact);
            let ScrollbackContent::Encoded(bytes) = archive.content() else {
                panic!("wide archive must be encoded");
            };
            assert_eq!(bytes.starts_with(&[0, b'S', 4]), compact);
            let cells = archive.decompress();
            assert_eq!(cells, expected);
            assert_eq!(archive.drawn_space_end(), 0);
            let mut restored = TerminalGrid::new(1, 80);
            restored.install_projected_row(0, &cells, true, false, &[], None);
            restored.erase_selective_rectangular_span(0, 0..6, true);
            assert!(restored[0][..6].iter().all(TerminalCell::is_written_space));
            assert_eq!(restored[0][0].flags.archive_rendition(), pen.flags);
            assert_eq!(restored[0][2].flags.archive_rendition(), pen.flags);
            assert_eq!(restored[0][3].flags.archive_rendition(), pen.flags);
            let mut erased = blank;
            erased.flags.mark_untracked_drawn_space();
            assert_eq!(restored[0][1], erased);
            assert_eq!(restored[0][5], erased);
        }
    }

    #[test]
    fn compiled_dec_edits_preserve_unrelated_bits_and_compose_in_order() {
        let affected = BOLD_BIT | BLINK_BIT | INVERSE_BIT | UNDERLINE_MASK;
        for bits in 0..=u16::MAX {
            let original = StyleFlags(bits);
            for parameter in [0, 1, 4, 5, 7, 22, 24, 25, 27, 8, 28, 65535] {
                let changed = RectangularRendition::compile(&[parameter], false, false)
                    .apply(original, false);
                assert_eq!(changed.0 & !affected, bits & !affected);
                let mut expected = original;
                match parameter {
                    0 => {
                        expected.set_bold(false);
                        expected.set_underline(UnderlineStyle::None);
                        expected.set_blink(false);
                        expected.set_inverse(false);
                    }
                    1 => expected.set_bold(true),
                    4 => expected.set_underline(UnderlineStyle::Single),
                    5 => expected.set_blink(true),
                    7 => expected.set_inverse(true),
                    22 => expected.set_bold(false),
                    24 => expected.set_underline(UnderlineStyle::None),
                    25 => expected.set_blink(false),
                    27 => expected.set_inverse(false),
                    _ => {}
                }
                assert_eq!(changed, expected);
                let doubled = RectangularRendition::compile(&[parameter, parameter], true, false)
                    .apply(original, false);
                assert_eq!(doubled, original);
            }
            assert_eq!(
                RectangularRendition::compile(&[1, 22, 4, 24, 5, 25, 7, 27], false, false)
                    .apply(original, false),
                RectangularRendition::compile(&[0], false, false).apply(original, false)
            );
            assert_eq!(
                RectangularRendition::compile(&[], false, false).apply(original, false),
                RectangularRendition::compile(&[0], false, false).apply(original, false)
            );
        }
    }

    #[test]
    fn reverse_underline_keeps_all_authored_styles_under_even_parity() {
        for style in [
            UnderlineStyle::None,
            UnderlineStyle::Single,
            UnderlineStyle::Double,
            UnderlineStyle::Curly,
            UnderlineStyle::Dotted,
            UnderlineStyle::Dashed,
        ] {
            let mut original = StyleFlags::default();
            original.set_underline(style);
            assert_eq!(
                RectangularRendition::compile(&[4, 0, 4, 0], true, false).apply(original, false),
                original
            );
            assert_eq!(
                RectangularRendition::compile(&[4], true, false)
                    .apply(original, false)
                    .underline(),
                if style == UnderlineStyle::None {
                    UnderlineStyle::Single
                } else {
                    UnderlineStyle::None
                }
            );
        }
    }

    #[test]
    fn hosted_rectangular_underline_edits_preserve_the_independent_double_bit() {
        for single in [false, true] {
            let mut original = StyleFlags::default();
            original.set_protected(true);
            original.set_bold(true);
            original.set_basic_underline_component(true, true);
            original.set_basic_underline_component(false, single);
            for (params, reverse, expected_single, expected_bold) in [
                (&[4][..], false, true, true),
                (&[24][..], false, false, true),
                (&[0][..], false, false, false),
                (&[4][..], true, !single, true),
                (&[0][..], true, !single, false),
                (&[4, 0][..], true, single, false),
                (&[4, 24, 4][..], false, true, true),
            ] {
                let mut expected = original;
                expected.set_basic_underline_component(false, expected_single);
                expected.set_bold(expected_bold);
                expected.set_blink(reverse && params.contains(&0));
                expected.set_inverse(reverse && params.contains(&0));
                let result =
                    RectangularRendition::compile(params, reverse, true).apply(original, true);
                assert_eq!(result, expected, "params {params:?} and reverse {reverse}");
            }
        }
    }
    #[test]
    fn hosted_rectangular_conceal_uses_only_explicit_set_clear_and_reverse_parameters() {
        for concealed in [false, true] {
            let mut original = StyleFlags::default();
            original.set_concealed(concealed);
            original.set_protected(true);
            original.set_basic_underline_component(true, true);
            for (params, reverse, expected_conceal) in [
                (&[0][..], false, concealed),
                (&[8][..], false, true),
                (&[28][..], false, false),
                (&[8, 28, 8][..], false, true),
                (&[28, 8, 28][..], false, false),
                (&[0][..], true, concealed),
                (&[8][..], true, !concealed),
                (&[28][..], true, concealed),
                (&[8, 28, 8][..], true, concealed),
            ] {
                let result =
                    RectangularRendition::compile(params, reverse, true).apply(original, true);
                assert_eq!(result.concealed(), expected_conceal);
                assert!(result.protected() && result.double_underline());
                let legacy =
                    RectangularRendition::compile(params, reverse, false).apply(original, false);
                assert_eq!(legacy.concealed(), concealed);
            }
        }
    }
}

#[cfg(test)]
mod retained_drawn_space_tests {
    use super::*;

    #[test]
    fn compact_rows_distinguish_literal_spaces_from_erase_padding() {
        let text = " a é  ";
        let active_len = text.chars().count();
        let mut cells: Vec<_> = text
            .chars()
            .map(|character| TerminalCell {
                character,
                flags: StyleFlags(if character == ' ' {
                    PRINTED_SPACE_BIT
                } else {
                    0
                }),
                ..TerminalCell::default()
            })
            .collect();
        cells.resize(active_len + 2, TerminalCell::default());
        let line = ScrollbackLine::compress(&cells, false);
        assert!(matches!(
            line.content(),
            ScrollbackContent::Plain(" a é  ", 2)
        ));
        assert_eq!(line.reflow_content_len(), active_len);
        assert_eq!(line.decompress(), cells);
        let mut scratch = Vec::new();
        line.decompress_into(&mut scratch);
        assert_eq!(scratch, cells);
        assert_eq!(
            line.decode_search_row(cells.len(), text.len()).unwrap(),
            cells
        );
        assert!(line
            .decode_search_row(cells.len(), text.len() - 1)
            .is_none());
        let mut visited = Vec::new();
        line.visit_search_cells(|column, cell| {
            assert_eq!(column, visited.len());
            visited.push(cell);
        });
        assert_eq!(visited, cells[..active_len]);
        assert_eq!(line.search_text(), (" a é".into(), None, 4));
        assert!(matches!(
            SearchLine::from_retained(&line, 0),
            SearchLine::Text(" a é")
        ));

        for flags in [
            StyleFlags::new(),
            StyleFlags(PRINTED_SPACE_BIT | TAB_PADDING_BIT),
        ] {
            // An erased gap and an expanded tab need their own cell flags.
            cells[2].flags = flags;
            let line = ScrollbackLine::compress(&cells, false);
            assert!(matches!(line.content(), ScrollbackContent::Encoded(_)));
            assert_eq!(line.decompress(), cells);
        }
    }

    #[test]
    fn plain_archive_packing_keeps_short_utf8_inline_and_preserves_its_suffix() {
        for text in [
            String::new(),
            "x".into(),
            "\0\u{7f}  ".into(),
            "short  row".into(),
            "0000 Finished tool phase".into(),
            "abc\u{80}".into(),
            "abcé  ".into(),
            "界 abc".into(),
            "x".repeat(INLINE_PLAIN_BYTES),
            "x".repeat(INLINE_PLAIN_BYTES + 1),
            "é".repeat(INLINE_PLAIN_BYTES / 2 + 1),
        ] {
            let mut cells: Vec<_> = text
                .chars()
                .map(|character| {
                    let mut cell = TerminalCell {
                        character,
                        ..TerminalCell::default()
                    };
                    cell.flags.set_printed_space(character == ' ');
                    cell
                })
                .collect();
            cells.extend([TerminalCell::default(); 2]);

            let inline = !text.is_empty() && text.len() <= INLINE_PLAIN_BYTES;
            for line in [
                ScrollbackLine::compress(&cells, false),
                ScrollbackLine::compress_hosted_preserving_blink(&cells, false),
            ] {
                assert!(matches!(
                    line.content(),
                    ScrollbackContent::Plain(stored, 2) if stored == text.as_str()
                ));
                assert_eq!(line.decompress(), cells);
                assert_eq!(
                    matches!(line.data, CompressedLineData::InlinePlain(..)),
                    inline
                );
                if text.is_empty() || inline {
                    assert_eq!(line.retained_bytes(), size_of::<ScrollbackLine>());
                } else {
                    assert!(line.retained_bytes() >= size_of::<ScrollbackLine>() + text.len());
                }
            }
        }
    }

    #[test]
    fn inline_archive_storage_stays_within_the_existing_row_layout() {
        #[allow(dead_code)]
        enum HeapLineData {
            Plain(String, u16),
            Encoded(Box<[u8]>),
            Decorated(Box<DecoratedLineData>),
        }

        assert!(size_of::<CompressedLineData>() <= size_of::<HeapLineData>());
        assert!(size_of::<ArchiveGeometry>() <= size_of::<SmallVec<[u16; 2]>>());
    }

    #[test]
    fn plain_archive_infers_drawn_spaces_only_when_the_text_matches() {
        let text = "word ".repeat(19) + "end";
        let mut cells: Vec<_> = text
            .chars()
            .map(|character| {
                let mut cell = TerminalCell {
                    character,
                    ..TerminalCell::default()
                };
                if character == ' ' {
                    cell.flags.mark_untracked_drawn_space();
                }
                cell
            })
            .collect();
        cells.extend([TerminalCell::default(); 2]);

        let mut gap = cells.clone();
        gap[4].flags = StyleFlags::new();
        let mut tail = cells.clone();
        tail[text.len()].flags.mark_untracked_drawn_space();
        let mut marked_glyph = cells.clone();
        marked_glyph[0].flags.mark_untracked_drawn_space();
        let mut scratch = Vec::new();
        for (cells, inferred) in [
            (cells, true),
            (gap, false),
            (tail, false),
            (marked_glyph, false),
        ] {
            for wrapped in [false, true] {
                let legacy = ScrollbackLine::compress(&cells, wrapped);
                let line = ScrollbackLine::compress_with_policy(&cells, wrapped, false, None, true);
                assert!(matches!(
                    line.content(),
                    ScrollbackContent::Plain(stored, 2) if stored == text
                ));
                assert_eq!(line.reflow_content_len(), text.len());
                assert_eq!(line.archive_flags, legacy.archive_flags);
                assert_eq!(line.retained_bytes(), legacy.retained_bytes());
                assert_eq!(line.reflow_wide_continuations.is_empty(), inferred);
                assert_eq!(line.decompress(), cells);
                line.decompress_into(&mut scratch);
                assert_eq!(scratch, cells);
            }
        }
    }

    #[test]
    fn retained_ascii_spans_match_scalar_cells_at_every_alignment_and_tail() {
        // Space positions cycle through all eight vector lanes, including
        // the last typed character before implicit padding.
        let text: Vec<u8> = (0..264)
            .map(|i| {
                if i % 7 == 0 {
                    b' '
                } else {
                    b'!' + (i % 94) as u8
                }
            })
            .collect();
        for flags in [0, PRINTED_SPACE_BIT, TAB_PADDING_BIT] {
            for offset in 0..8 {
                for len in 0..=256 {
                    let input = &text[offset..offset + len];
                    let mut reference: Vec<_> = input
                        .iter()
                        .map(|&byte| TerminalCell {
                            character: char::from(byte),
                            flags: StyleFlags(if byte == b' ' { flags } else { 0 }),
                            ..TerminalCell::default()
                        })
                        .collect();
                    for padding in [0, 1, 19] {
                        reference.resize(len + padding, TerminalCell::default());
                        let cells = ScrollbackLine::plain_ascii_cells(input, len + padding, flags);
                        assert_eq!(
                            cells.as_ref(),
                            &reference,
                            "{flags} {offset} {len} {padding}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn ascii_plain_spans_match_the_full_row_with_space_occupancy() {
        for text_len in [0, 18, 40] {
            for (printed, drawn) in [(false, false), (true, false), (false, true)] {
                let mut cells = vec![TerminalCell::default(); 72];
                for (index, cell) in cells[..text_len].iter_mut().enumerate() {
                    if index % 3 == 1 && index + 1 < text_len {
                        cell.flags.set_printed_space(printed);
                        if drawn && index % 2 == 1 {
                            cell.flags.mark_untracked_drawn_space();
                        }
                    } else {
                        cell.character = 'a';
                    }
                }
                if drawn {
                    for index in [48, 63, 64, 70] {
                        cells[index].flags.mark_untracked_drawn_space();
                    }
                }
                for compact in [false, true] {
                    let line =
                        ScrollbackLine::compress_with_policy(&cells, false, false, None, compact);
                    assert!(matches!(line.content(), ScrollbackContent::Plain(..)));
                    let decoded = line.decompress();
                    for range in [0..0, 0..72, 4..23, 15..16, 33..56, 62..65, 69..72, 72..72] {
                        assert_eq!(
                            line.ascii_cells_in(range.clone()).unwrap().as_ref(),
                            &decoded[range],
                        );
                    }
                }
            }
        }

        let unicode = ScrollbackLine::compress(
            &[TerminalCell {
                character: 'é',
                ..TerminalCell::default()
            }],
            false,
        );
        assert!(unicode.ascii_cells_in(0..1).is_none());
    }

    #[test]
    fn plain_and_encoded_rows_restore_untracked_drawn_spaces_including_trimmed_tail() {
        for encoded in [false, true] {
            let mut cells = vec![TerminalCell::default(); 49];
            cells[0].character = 'X';
            for column in [1, 15, 16, 32, 48] {
                cells[column].flags.mark_untracked_drawn_space();
            }
            if encoded {
                cells[0].foreground = Color::Red;
                cells[2].character = '界';
                cells[2].flags.set_wide(true);
                cells[3].flags.set_wide_continuation(true);
            }
            let line = ScrollbackLine::compress(&cells, false);
            assert_eq!(
                matches!(line.content(), ScrollbackContent::Encoded(_)),
                encoded
            );
            assert_eq!(
                line.reflow_wide_continuations(),
                if encoded { &[3][..] } else { &[][..] }
            );
            assert_eq!(line.decompress(), cells);
            let ascii = line.ascii_cells_in(0..cells.len());
            if encoded {
                assert!(ascii.is_none());
            } else {
                assert_eq!(ascii.unwrap().as_ref(), cells.as_slice());
            }
            let mut scratch = Vec::new();
            line.decompress_into(&mut scratch);
            assert_eq!(scratch, cells);
            let cloned = line.clone();
            assert_eq!(cloned.decompress(), cells);
            let geometry_words = 4 + usize::from(encoded);
            let spilled = geometry_words > INLINE_ARCHIVE_GEOMETRY_WORDS;
            assert_eq!(line.reflow_wide_continuations.spilled(), spilled);
            let geometry_bytes = usize::from(spilled) * geometry_words * size_of::<u16>();
            let encoded_bytes = if encoded {
                line.search_encoded_bytes()
            } else {
                0
            };
            assert_eq!(
                line.retained_bytes(),
                size_of::<ScrollbackLine>() + encoded_bytes + geometry_bytes
            );
        }
    }

    #[test]
    fn wide_archive_coordinates_share_the_reservation_with_trailing_spaces() {
        let mut scratch = Vec::new();
        for wide_count in [0usize, 1, 4, 5, 30, 63, 96] {
            let wide_end = wide_count * 2;
            let columns = wide_end + 23;
            let mut cells = vec![TerminalCell::default(); columns];
            for pair in cells[..wide_end].chunks_exact_mut(2) {
                pair[0].character = '界';
                pair[0].flags.set_wide(true);
                pair[1].flags.set_wide_continuation(true);
            }
            // This space is outside the reflow prefix but is still restored
            // in the physical row by the bitmap after the coordinates.
            cells[columns - 1].flags.mark_untracked_drawn_space();

            let line = ScrollbackLine::compress(&cells, true);
            let expected: Vec<_> = (1..wide_end as u16).step_by(2).collect();
            assert_eq!(line.reflow_wide_continuations(), expected);
            assert_eq!(line.reflow_content_len(), wide_end);
            let geometry_len = wide_count + columns.div_ceil(16);
            assert_eq!(line.reflow_wide_continuations.len(), geometry_len);
            assert_eq!(
                line.reflow_wide_continuations.capacity(),
                geometry_len.max(INLINE_ARCHIVE_GEOMETRY_WORDS)
            );
            assert_eq!(line.decompress(), cells);
            line.decompress_into(&mut scratch);
            assert_eq!(scratch, cells);
        }
    }

    #[test]
    fn stored_and_reflowed_tails_keep_their_distinct_boundaries() {
        let mut cells = vec![TerminalCell::default(); 33];
        cells[0].character = 'x';
        cells[4].character = '界';
        cells[4].flags.set_wide(true);
        cells[5].flags.set_wide_continuation(true);
        cells[8].flags.set_printed_space(true);
        cells[8].flags.set_tab_padding(true);
        cells[11].foreground = Color::Yellow;
        cells[16].flags.mark_untracked_drawn_space();
        cells[32].flags.mark_untracked_drawn_space();

        let line = ScrollbackLine::compress(&cells, false);
        assert_eq!(line.reflow_content_len(), 9);
        assert_eq!(line.reflow_wide_continuations(), &[5]);
        let mut stored = Vec::new();
        line.visit_search_cells(|column, cell| {
            assert_eq!(column, stored.len());
            stored.push(cell);
        });
        assert_eq!(stored, cells[..12]);
        assert_eq!(line.decompress(), cells);
    }
}

#[cfg(test)]
#[test]
fn styled_history_admission_still_preserves_later_printed_tab_spaces() {
    let mut cells = vec![TerminalCell::default(); 8];
    cells[0].character = 'X';
    cells[0].foreground = Color::Red;
    cells[5].flags.set_printed_space(true);
    cells[5].flags.set_tab_padding(true);
    for line in [
        ScrollbackLine::compress(&cells, false),
        ScrollbackLine::compress_preserving_blink(&cells, false),
    ] {
        assert!(matches!(line.content(), ScrollbackContent::Encoded(_)));
        assert_eq!(line.decompress(), cells);
        let mut scratch = Vec::new();
        line.decompress_into(&mut scratch);
        assert_eq!(scratch, cells);
    }
}

#[cfg(test)]
mod rectangular_shift_tests {
    use super::*;

    fn sample_grid() -> TerminalGrid {
        let mut grid = TerminalGrid::new(5, 8);
        for row in 0..5 {
            for column in 0..8 {
                *grid.get_mut(row, column) = TerminalCell {
                    character: char::from(b'A' + row as u8),
                    foreground: Color::Indexed((row * 8 + column) as u8),
                    hyperlink_id: HyperlinkId::from_raw((row + 1) as u16),
                    ..TerminalCell::default()
                };
            }
            grid.row_ids_mut()[row] = RawRowId::new(row as u64 + 11);
            grid.set_cluster_text(row, 3, &format!("{}\u{301}", char::from(b'A' + row as u8)))
                .unwrap();
            grid.set_underline_color(row, 2..6, Color::Indexed(row as u8 + 60));
            grid.row_wrapped[row] = true;
        }
        grid
    }

    #[test]
    fn vertical_rectangle_preserves_outside_cells_ids_and_decoration() {
        for direction in [RegionDirection::Up, RegionDirection::Down] {
            let mut grid = sample_grid();
            let before = grid.to_vec();
            let ids = grid.row_ids.clone();
            let identity = grid.identity_revision();
            grid.begin_capture_revision(7);
            let blank = TerminalCell {
                background: Color::Blue,
                ..TerminalCell::default()
            };
            assert_eq!(
                grid.shift_rectangular_rows(direction, 1..4, 2..6, 1, blank),
                Some(1..4)
            );
            for row in 0..5 {
                assert_eq!(&grid[row][..2], &before[row][..2]);
                assert_eq!(&grid[row][6..], &before[row][6..]);
                assert_eq!(grid.raw_row_id(row), Some(ids[row]));
                if !(1..4).contains(&row) {
                    assert_eq!(&grid[row][..], &before[row][..]);
                    assert!(grid.row_wrapped[row]);
                    continue;
                }
                assert!(!grid.row_wrapped[row]);
                assert!(grid.row_changed_after(row, 6));
                let source = match direction {
                    RegionDirection::Up if row < 3 => Some(row + 1),
                    RegionDirection::Down if row > 1 => Some(row - 1),
                    _ => None,
                };
                if let Some(source) = source {
                    assert_eq!(&grid[row][2..6], &before[source][2..6]);
                    assert_eq!(
                        grid.cluster_text(row, 3),
                        Some(format!("{}\u{301}", char::from(b'A' + source as u8)).as_str())
                    );
                    assert!(grid.underline_colors(row)[2..6]
                        .iter()
                        .all(|color| *color == Color::Indexed(source as u8 + 60)));
                } else {
                    assert!(grid[row][2..6].iter().all(|cell| cell.character == ' '
                        && cell.background == Color::Blue
                        && cell.hyperlink_id.is_none()));
                    assert!(grid.cluster_text(row, 3).is_none());
                    assert!(grid.underline_colors(row)[2..6]
                        .iter()
                        .all(|color| *color == Color::Default));
                }
            }
            assert_eq!(grid.identity_revision(), identity);
        }
    }

    #[test]
    fn horizontal_shifts_move_text_and_underline_inside_the_right_bound() {
        for insert in [true, false] {
            let mut grid = sample_grid();
            let before = grid.to_vec();
            let ids = grid.row_ids.clone();
            let source = grid
                .row_annotations(2)
                .unwrap()
                .shared_text(3)
                .unwrap()
                .clone();
            assert_eq!(
                grid.shift_rectangular_cells(2, 2..6, 1, insert, TerminalCell::default()),
                Some(2..6)
            );
            assert_eq!(&grid[2][..2], &before[2][..2]);
            assert_eq!(&grid[2][6..], &before[2][6..]);
            let moved = if insert { 4 } else { 2 };
            assert!(Arc::ptr_eq(
                grid.row_annotations(2).unwrap().shared_text(moved).unwrap(),
                &source
            ));
            assert_eq!(grid.underline_colors(2)[moved], Color::Indexed(62));
            assert_eq!(grid.get(2, moved).hyperlink_id, HyperlinkId::from_raw(3));
            assert!(!grid.row_wrapped[2]);
            assert_eq!(grid.row_ids, ids);
        }
    }

    #[test]
    fn rectangular_shift_repairs_both_wide_edges() {
        for insert in [true, false] {
            let mut grid = TerminalGrid::new(1, 8);
            let mut wide = TerminalCell {
                character: '界',
                ..TerminalCell::default()
            };
            wide.flags.set_wide(true);
            let mut continuation = TerminalCell::default();
            continuation.flags.set_wide_continuation(true);
            for column in [0, 4] {
                *grid.get_mut(0, column) = wide;
                *grid.get_mut(0, column + 1) = continuation;
                grid.set_cluster_text(0, column, "界\u{301}").unwrap();
                grid.set_underline_color(0, column..column + 2, Color::Red);
            }
            assert_eq!(
                grid.shift_rectangular_cells(0, 1..5, 1, insert, TerminalCell::default()),
                Some(0..6)
            );
            for cell in &grid[0][..6] {
                assert!(!cell.flags.wide() && !cell.flags.wide_continuation());
            }
            assert!(grid.cluster_text(0, 0).is_none());
            assert!(grid.cluster_text(0, 4).is_none());
        }
    }

    #[test]
    fn rectangle_annotation_limit_rejection_is_atomic() {
        let mut grid = TerminalGrid::new(2, 64);
        let text = "a".repeat(MAX_CLUSTER_BYTES);
        for column in 0..48 {
            grid.set_cluster_text(0, column, &text).unwrap();
        }
        grid.set_cluster_text(1, 50, &text).unwrap();
        let before = grid.to_vec();
        assert_eq!(
            grid.shift_rectangular_rows(
                RegionDirection::Up,
                0..2,
                50..51,
                1,
                TerminalCell::default()
            ),
            None
        );
        assert_eq!(grid.to_vec(), before);
        assert_eq!(grid.cluster_text(0, 0), Some(text.as_str()));
        assert_eq!(grid.cluster_text(1, 50), Some(text.as_str()));
        // Horizontal movement replaces the whole span. Its discarded source
        // metadata must not consume an extra temporary row budget.
        assert_eq!(
            grid.shift_rectangular_cells(0, 0..64, 1, true, TerminalCell::default()),
            Some(0..64)
        );
        assert!(grid.cluster_text(0, 0).is_none());
        assert_eq!(grid.cluster_text(0, 1), Some(text.as_str()));
        assert_eq!(grid.cluster_text(0, 48), Some(text.as_str()));
    }

    #[test]
    fn rectangular_count_caps_and_invalid_inputs_are_noops() {
        let mut grid = sample_grid();
        let before = grid.to_vec();
        assert_eq!(
            grid.shift_rectangular_rows(
                RegionDirection::Up,
                1..4,
                2..6,
                0,
                TerminalCell::default()
            ),
            None
        );
        assert_eq!(
            grid.shift_rectangular_cells(2, 2..9, 1, true, TerminalCell::default()),
            None
        );
        assert_eq!(grid.to_vec(), before);
        assert_eq!(
            grid.shift_rectangular_rows(
                RegionDirection::Down,
                1..4,
                2..6,
                usize::MAX,
                TerminalCell::default()
            ),
            Some(1..4)
        );
        assert!(grid[1][2..6].iter().all(|cell| cell.character == ' '));
        assert!(grid[3][2..6].iter().all(|cell| cell.character == ' '));
    }
}

#[cfg(test)]
#[test]
fn combined_basic_underline_round_trips_archives_without_margin_gap_aliasing() {
    let mut flags = StyleFlags::default();
    flags.set_basic_underline_component(false, true);
    flags.set_basic_underline_component(true, true);
    assert_eq!(flags.underline(), UnderlineStyle::Double);
    assert!(flags.single_underline() && flags.double_underline());
    let cells: Vec<_> = "combined underline archive"
        .chars()
        .map(|character| TerminalCell {
            character,
            flags,
            ..TerminalCell::default()
        })
        .collect();
    for compact in [false, true] {
        let mut archive = ScrollbackLine::compress_with_policy(&cells, true, true, None, compact);
        assert_eq!(archive.synthetic_margin_gap(), None);
        assert_eq!(archive.decompress(), cells);
        assert_eq!(archive.decode_search_row(80, 4096), Some(cells.clone()));
        let mut visited = Vec::new();
        archive.visit_search_cells(|_, cell| visited.push(cell));
        assert_eq!(visited, cells);
        archive.set_synthetic_margin_gap(true);
        assert_eq!(archive.synthetic_margin_gap(), Some(cells.len() - 1));
        assert_eq!(archive.decompress(), cells);
        archive.set_synthetic_margin_gap(false);
        assert_eq!(archive.synthetic_margin_gap(), None);
    }
    assert_eq!(
        ScrollbackLine::decode_flags(COMBINED_UNDERLINE as u8),
        flags
    );
    assert_eq!(
        ScrollbackLine::decode_flags(7 << 2).underline(),
        UnderlineStyle::None
    );
}

#[cfg(test)]
mod growth_copy_padding_tests {
    use super::*;

    fn padded() -> TerminalGrid {
        let mut grid = TerminalGrid::new(3, 8);
        grid.resize(3, 10, TerminalCell::default());
        grid.certify_width_growth_padding(8, 0..3);
        grid.row_wrapped[0] = true;
        grid
    }

    #[test]
    fn copy_suffix_table_is_absent_until_a_wrapped_endpoint_exists() {
        let mut grid = padded();
        grid.row_wrapped.fill(false);
        assert!(!grid.copy_padding.is_empty());
        assert!(grid.copy_suffixes().is_none());
        grid.row_wrapped[2] = true;
        assert_eq!(
            grid.copy_suffixes().as_deref(),
            Some(&[None, None, Some(8)][..])
        );
        grid.row_wrapped[0] = true;
        assert_eq!(
            grid.copy_suffixes().as_deref(),
            Some(&[Some(8), None, Some(8)][..])
        );
        grid.row_wrapped.fill(false);
        assert!(grid.copy_suffixes().is_none());
    }

    #[test]
    fn certified_padding_rolls_back_and_archives_without_cell_changes() {
        let mut grid = padded();
        let before = grid[0].to_vec();
        let checkpoint = grid.checkpoint_print(0, 8, 1, false);
        *grid.get_mut(0, 8) = TerminalCell::default();
        assert_eq!(grid.synthetic_copy_suffix_start(0), Some(9));
        grid.restore_print(0, checkpoint);
        assert_eq!(grid.synthetic_copy_suffix_start(0), Some(8));
        assert_eq!(grid[0].to_vec(), before);
        for compact in [false, true] {
            let mut scratch = Vec::new();
            let line = if compact {
                grid.archive_row_compact(0, true, &mut scratch)
            } else {
                grid.archive_row(0, true, &mut scratch)
            };
            assert_eq!(line.synthetic_copy_suffix_start(), Some(8));
            assert_eq!(line.decompress(), before);
            assert_eq!(crate::history_reflow::source_columns(&line), 8);
        }
    }

    #[test]
    fn rare_archive_suffix_preserves_existing_decoration_payloads() {
        let mut grid = padded();
        grid.set_underline_color(0, 1..3, Color::Red);
        grid.set_cluster_text(0, 1, " \u{301}");
        for compact in [false, true] {
            let mut scratch = Vec::new();
            let line = if compact {
                grid.archive_row_compact(0, true, &mut scratch)
            } else {
                grid.archive_row(0, true, &mut scratch)
            };
            assert_eq!(line.synthetic_copy_suffix_start(), Some(8));
            assert_eq!(line.row_annotations().unwrap().text(1), Some(" \u{301}"));
            assert_eq!(
                line.underline_color_runs(),
                &[UnderlineColorRun {
                    start: 1,
                    end: 3,
                    color: Color::Red,
                }]
            );
            assert!(
                matches!(&line.data, CompressedLineData::Decorated { data, .. }
                if matches!(data.base, CompressedLineData::CopySuffix(_)))
            );
            assert!(
                line.retained_bytes()
                    >= size_of::<ScrollbackLine>() + size_of::<CopySuffixLineData>()
            );
        }
    }

    #[test]
    fn row_moves_preserve_source_identity_and_padding_but_new_rows_do_not_inherit_it() {
        let mut grid = padded();
        grid.row_ids_mut()[0] = RawRowId::new(901);
        let source_id = grid.row_id(0);
        grid.shift_rows(
            RegionDirection::Down,
            0..=2,
            1,
            TerminalCell::default(),
            RegionWrapPolicy::MoveWithRows,
            || RawRowId::UNTRACKED,
        );
        assert_eq!(grid.row_id(1), source_id);
        assert_eq!(grid.synthetic_copy_suffix_start(1), Some(8));
        grid.row_wrapped[0] = true;
        assert_eq!(grid.synthetic_copy_suffix_start(0), None);
    }

    #[test]
    fn decorations_and_annotation_overlap_cannot_authorize_a_hidden_suffix() {
        let mut grid = padded();
        grid.set_underline_color(0, 9..10, Color::Indexed(2));
        assert_eq!(grid.synthetic_copy_suffix_start(0), None);
        grid.set_underline_color(0, 9..10, Color::Default);
        assert_eq!(grid.synthetic_copy_suffix_start(0), Some(8));
        grid.set_cluster_text(0, 8, " \u{301}");
        assert_eq!(grid.synthetic_copy_suffix_start(0), None);
    }
}

#[cfg(test)]
mod fresh_alternate_copy_tests {
    use super::*;

    #[test]
    fn ordinary_first_paint_does_not_materialize_dormant_copy_masks() {
        let mut grid = TerminalGrid::new(24, 80);
        grid.seed_fresh_alternate_copy_rows();
        for row in 0..24 {
            grid.overwrite_ascii(
                row,
                0,
                b"ordinary shell text  ",
                TerminalCell::default(),
                TerminalCell::default(),
                AsciiOverwritePolicy::SharedScreen,
            );
        }
        assert!(grid.copy_padding.is_empty());
        assert!(grid.copy_suffixes().is_none());
        assert!(grid.fresh_copy_rows.iter().all(|&fresh| fresh));
    }

    #[test]
    fn raw_access_and_annotation_ambiguity_cannot_publish_old_tail_proof() {
        for raw in [true, false] {
            let mut grid = TerminalGrid::new(2, 8);
            grid.seed_fresh_alternate_copy_rows();
            if raw {
                grid.get_mut(0, 0).character = 'A';
            } else {
                grid.set_cluster_text(0, 0, "A\u{301}");
            }
            grid.resize(2, 10, TerminalCell::default());
            grid.certify_width_growth_padding(8, 0..2);
            grid.publish_retained_lr_copy_row(0);
            grid.row_wrapped[0] = true;
            assert_eq!(grid.synthetic_copy_suffix_start(0), Some(8));
        }
    }

    #[test]
    fn dormant_and_materialized_checkpoint_state_rolls_back_without_publishing() {
        let mut grid = TerminalGrid::new(2, 8);
        grid.seed_fresh_alternate_copy_rows();
        let checkpoint = grid.checkpoint_print(0, 0, 1, false);
        grid.get_mut(0, 0).character = 'A';
        grid.restore_print(0, checkpoint);
        assert!(grid.fresh_copy_rows[0]);
        assert!(grid.copy_padding.is_empty());
        grid.erase_cells(0, 6..7, TerminalCell::default());
        let checkpoint = grid.checkpoint_print(0, 0, 1, false);
        grid.get_mut(0, 0).character = 'B';
        grid.restore_print(0, checkpoint);
        grid.resize(2, 10, TerminalCell::default());
        grid.certify_width_growth_padding(8, 0..2);
        grid.publish_retained_lr_copy_row(0);
        grid.row_wrapped[0] = true;
        assert_eq!(grid.synthetic_copy_suffix_start(0), Some(7));
    }
}

#[cfg(test)]
#[path = "grid/ascii_scroll_padding_tests.rs"]
mod ascii_scroll_padding_tests;

#[cfg(test)]
#[path = "grid/shift_specialization_tests.rs"]
mod shift_specialization_tests;

#[cfg(test)]
mod frost_live_hard_row_text_end_tests {
    use super::*;

    #[test]
    fn frost_live_end_tracks_authored_cells_and_ignores_paint_only_tail() {
        let mut grid = TerminalGrid::new(1, 8);
        let row = RawRowId::new(19);
        grid.row_ids_mut()[0] = row;
        assert_eq!(grid.frost_live_hard_row_text_end(0, row, 8), None);
        grid.get_mut(0, 0).character = 'A';
        grid.get_mut(0, 3).flags.mark_untracked_drawn_space();
        for column in 4..8 {
            grid.get_mut(0, column).background = Color::Red;
        }
        assert_eq!(grid.frost_live_hard_row_text_end(0, row, 8), Some(4));

        grid.get_mut(0, 6).character = 'X';
        assert_eq!(grid.frost_live_hard_row_text_end(0, row, 8), Some(7));
        grid.erase_cells(0, 6..8, TerminalCell::default());
        assert_eq!(grid.frost_live_hard_row_text_end(0, row, 8), Some(4));

        grid.get_mut(0, 7).flags.mark_untracked_drawn_space();
        assert_eq!(grid.frost_live_hard_row_text_end(0, row, 8), None);
    }

    #[test]
    fn frost_live_end_rejects_stale_wrapped_and_non_identity_projections() {
        let mut grid = TerminalGrid::new(2, 8);
        let row = RawRowId::new(19);
        let other = RawRowId::new(20);
        grid.row_ids_mut().copy_from_slice(&[row, other]);
        grid.get_mut(0, 0).character = 'A';
        assert_eq!(grid.frost_live_hard_row_text_end(0, row, 8), Some(1));
        assert_eq!(grid.frost_live_hard_row_text_end(0, row, 7), None);
        assert_eq!(grid.frost_live_hard_row_text_end(0, other, 8), None);
        assert_eq!(grid.frost_live_hard_row_text_end(1, row, 8), None);
        assert_eq!(grid.frost_live_hard_row_text_end(2, row, 8), None);
        assert_eq!(
            grid.frost_live_hard_row_text_end(0, RawRowId::UNTRACKED, 8),
            None
        );
        grid.row_wrapped[0] = true;
        assert_eq!(grid.frost_live_hard_row_text_end(0, row, 8), None);
        grid.row_wrapped[0] = false;
        grid.row_ids_mut()[0] = other;
        assert_eq!(grid.frost_live_hard_row_text_end(0, row, 8), None);
    }
}

#[cfg(test)]
#[test]
fn encoded_search_matches_materialized_archive() {
    let verify = |line: ScrollbackLine| {
        let (text, map, width) = searchable_line_text(&line.decompress());
        let (actual, columns, count) = line.search_text();
        assert_eq!((actual.as_ref(), count), (text.as_str(), width));
        match line.content() {
            ScrollbackContent::Encoded(_) => assert_eq!(columns, Some(map)),
            ScrollbackContent::Plain(..) => assert!(columns.is_none()),
        }
    };
    let mut seed = 19u64;
    for width in [0, 1, 7, 24, 80, 128, 256, 65536] {
        for phase in 0..12 {
            let mut cells = vec![TerminalCell::default(); width];
            for cell in &mut cells {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                cell.character = match seed % 7 {
                    0 => ' ',
                    1 => '界',
                    2 => 'é',
                    _ => 'a',
                };
                if phase % 3 != 0 {
                    cell.foreground = Color::Rgb(seed as u8, 2, 3);
                }
                if phase % 4 == 0 {
                    cell.background = Color::Blue;
                }
                if phase % 5 == 0 {
                    cell.flags.set_bold(true);
                }
            }
            if width > 4 {
                cells[1].character = '界';
                cells[1].flags.set_wide(true);
                cells[2].character = ' ';
                cells[2].flags.set_wide_continuation(true);
            }
            verify(ScrollbackLine::compress(&cells, false));
            verify(ScrollbackLine::compress_hosted_preserving_blink(
                &cells, false,
            ));
            verify(ScrollbackLine::compress_frost_legacy(&cells, false));
        }
    }
    for color in [Color::Default, Color::Red] {
        let cells: Vec<_> = (0..96)
            .map(|i| TerminalCell {
                character: if i > 60 { ' ' } else { 'A' },
                foreground: if i / 12 % 2 == 0 {
                    Color::Blue
                } else {
                    Color::Red
                },
                background: color,
                ..TerminalCell::default()
            })
            .collect();
        let line = ScrollbackLine::compress_hosted_preserving_blink(&cells, false);
        verify(line.clone());
        if let ScrollbackContent::Encoded(data) = line.content() {
            for end in 0..data.len() {
                let mut damaged = line.clone();
                damaged.data = CompressedLineData::Encoded(data[..end].into());
                verify(damaged);
            }
        }
    }
    // Include runs with internal padding, a wide pair, and a colored
    // blank after a default-background space. The implicit suffix is empty.
    let mut cells = [TerminalCell::default(); 256];
    cells[0].character = 'é';
    cells[0].foreground = Color::Red;
    cells[4].character = '界';
    cells[4].flags.set_wide(true);
    cells[5].flags.set_wide_continuation(true);
    cells[10].background = Color::Blue;
    let sparse = ScrollbackLine::compress(&cells, false);
    let ScrollbackContent::Encoded(data) = sparse.content() else {
        panic!("expected run-length encoding");
    };
    assert!(data.len() <= sparse.columns());
    assert_eq!(sparse.search_text().2, 11);
    for end in 0..=data.len() {
        let mut line = sparse.clone();
        line.data = CompressedLineData::Encoded(data[..end].into());
        verify(line);
    }
    for len in 0..32 {
        let mut line = ScrollbackLine::compress(
            &[TerminalCell {
                foreground: Color::Red,
                ..TerminalCell::default()
            }; 80],
            false,
        );
        line.data = CompressedLineData::Encoded(vec![0xff; len].into_boxed_slice());
        verify(line);
    }
}

#[cfg(test)]
#[test]
fn compact_search_borrows_text_but_keeps_the_column_map() {
    for (background, expected) in [(Color::Default, 92), (Color::Blue, 96)] {
        let cells: Vec<_> = (0..96)
            .map(|i| TerminalCell {
                character: if i >= 92 {
                    ' '
                } else {
                    char::from(b'a' + (i % 26) as u8)
                },
                foreground: if i / 12 % 2 == 0 {
                    Color::Red
                } else {
                    Color::Green
                },
                background,
                ..TerminalCell::default()
            })
            .collect();
        let line = ScrollbackLine::compress_hosted_preserving_blink(&cells, false);
        let (text, map, columns) = line.search_text();
        assert!(matches!(text, std::borrow::Cow::Borrowed(_)));
        assert_eq!(columns, expected);
        assert_eq!(text.len(), expected);
        assert_eq!(map.unwrap(), (0..expected).collect::<Vec<_>>());
    }
}
