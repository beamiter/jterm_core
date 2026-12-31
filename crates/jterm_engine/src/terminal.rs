//! Bounded terminal owner for standalone sessions.

#[cfg(target_arch = "x86_64")]
#[path = "terminal/han_avx2.rs"]
mod han_avx2;

use crate::TerminalCell;
use crate::{
    c1::{C1Width, ReplyFrame},
    colors::{ColorState, TerminalDefaultColors},
    command_blocks::{CommandBlock, CommandBlocks},
    frame::{
        underline_color_at, CellFrame, Cursor, Limits, Row, Screen, Stamp, UnderlineRows,
        WrapProvenance,
    },
    graphemes::{self, MAX_CLUSTER_BYTES},
    grid::{
        FrameCellBounds, PalettePen, PaletteSpan, PrintCheckpoint, RowComparison, ScrollOrigins,
        TerminalGrid, WrapCheckpoint,
    },
    history_reflow::{
        history_rows_retained_bytes, HistoryCopyRow, HistoryLayout, HistoryLayoutCache,
    },
    hyperlink::{
        capture_row_hyperlinks, resolve_resource, HyperlinkPolicy, HyperlinkResources,
        HyperlinkTable,
    },
    kitty_graphics::{self, inline::InlineGraphics},
    mouse::{MouseInput, MousePosition},
    native_window_ops::{self, NativeWindowGeometry, NativeWindowPixels, TextAreaSize},
    parser::{Event, HostedEdit, Parser, ParserLimits, ParserProfile, StringKind},
    protocol_state::{GraphemeClusterMode, ProtocolState},
    retained_history::RetainedHistory,
    row_annotations::{ClusterText, RowAnnotations},
    screen::{
        rows_to_archive_on_height_shrink, AsciiWriteStep, RegionDirection, RegionMutation,
        RowMutation, ScreenState, VerticalMotion,
    },
    semantics::{self, Dispatch, Effect, Effects, UnderlinePen},
    titles::{HostedTitleProtocol, TitleState},
    Color, HyperlinkId, RawRowId, RowClusters, ScrollbackLine, UnderlineColorRun, WrapMargin,
};
#[cfg(test)]
use std::time::Duration;
use std::{
    collections::VecDeque,
    num::NonZeroU64,
    sync::{Arc, Mutex},
    time::Instant,
};
use unicode_segmentation::GraphemeCursor;
use unicode_width::UnicodeWidthChar;

mod ascii_scroll;
mod history_view;
mod inline_image;
pub(crate) mod inline_media;
mod raster;
pub(crate) use inline_image::ImageAnnotation;
pub use inline_image::{
    InlineImage, InlineImageId, InlineImageRow, PlacedInlineImage, PreparedInlineImage,
};
pub use inline_media::{
    InlineMediaPlacement, InlineMediaStore, MediaDecoder, MAX_MEDIA_BYTES, MAX_MEDIA_DIMENSION,
    MAX_MEDIA_FRAMES, MAX_MEDIA_PIXELS_BYTES, PACKET_LIMIT as MAX_MEDIA_PACKET_BYTES,
};
pub use kitty_graphics::inline::PngDecoder;
pub use raster::{InlineRaster, RasterSample, RasterStream, STREAM_MAGIC};
mod primary_reflow;
mod row_sources;
mod similar_rows;
mod text_replay;
use row_sources::RowSources;
pub use row_sources::TranscriptAnchor;

const MAX_ROWS: usize = 128;
const MAX_COLS: usize = 256;
const HOST_MAX_COLS: usize = 400;
/// Maximum UTF-8 bytes admitted by one encoded input operation.
pub const MAX_INPUT_BYTES: usize = 4096;
/// Largest native bracketed clipboard record, including both markers.
pub const MAX_STREAMED_PASTE_BYTES: usize = u16::MAX as usize;
/// Maximum bytes consumed or returned as replies by a single feed.
pub const MAX_FEED_BYTES: usize = 65536;

/// Ordered whole replies retained for one feed, plus bytes refused once the
/// reply budget was exhausted. Reply pressure does not stop parsing PTY bytes.
#[derive(Default)]
pub struct FeedReplies {
    pub bytes: Vec<u8>,
    pub refused_bytes: usize,
    limit_error: Option<&'static str>,
}

impl FeedReplies {
    #[inline(never)]
    fn push_control(&mut self, reply: &[u8], width: C1Width, error: &'static str) {
        if width == C1Width::EightBit {
            if let Some(frame) = ReplyFrame::from_escaped(reply) {
                if self.admit(frame.len(reply.len()), error) {
                    frame.append(&mut self.bytes, reply);
                }
                return;
            }
        }
        self.push(reply, error);
    }

    #[inline(never)]
    fn push_owned_control(&mut self, reply: Vec<u8>, width: C1Width, error: &'static str) {
        self.push_owned(width.reply_bytes(reply), error);
    }

    fn push_owned(&mut self, reply: Vec<u8>, error: &'static str) {
        // Keep the first reply's allocation when its capacity fits the budget.
        if self.bytes.is_empty()
            && self.limit_error.is_none()
            && !reply.is_empty()
            && reply.capacity() <= MAX_FEED_BYTES
        {
            self.bytes = reply;
        } else {
            self.push(&reply, error);
        }
    }

    fn push(&mut self, reply: &[u8], error: &'static str) {
        if self.admit(reply.len(), error) {
            self.bytes.extend_from_slice(reply);
        }
    }

    fn admit(&mut self, bytes: usize, error: &'static str) -> bool {
        if self.limit_error.is_some() || bytes > MAX_FEED_BYTES - self.bytes.len() {
            self.limit_error.get_or_insert(error);
            self.refused_bytes = self.refused_bytes.saturating_add(bytes);
            false
        } else {
            true
        }
    }
}

fn dimensions(rows: usize, cols: usize, max_cols: usize) -> Result<(), String> {
    if rows == 0 || cols == 0 || rows > MAX_ROWS || cols > max_cols {
        Err("viewport out of bounds".into())
    } else {
        Ok(())
    }
}

fn initial_protocol() -> ProtocolState {
    let mut protocol = ProtocolState::default();
    protocol.modes_mut().insert(7);
    protocol.modes_mut().insert(25);
    protocol
}

fn device_answer<'a>(
    event: &Event<'_>,
    enabled: bool,
    legacy_identity: bool,
    terminal_version_answer: Option<&'a [u8]>,
) -> Option<&'a [u8]> {
    let Event::Csi {
        private_prefix,
        params,
        intermediates,
        final_byte,
        ..
    } = event
    else {
        return None;
    };
    if !intermediates.is_empty() {
        return None;
    }
    match (*private_prefix, *final_byte, params.as_slice()) {
        (None, b'c', [] | [0]) if enabled && legacy_identity => Some(b"\x1b[?1;2c"),
        (Some(b'>'), b'c', [] | [0]) if enabled && legacy_identity => Some(b"\x1b[>0;0;0c"),
        (Some(b'='), b'c', [] | [0]) if enabled => Some(b"\x1bP!|00000000\x1b\\"),
        (Some(b'>'), b'q', [] | [0]) => {
            terminal_version_answer.or(enabled.then_some(b"\x1bP>|jterm\x1b\\"))
        }
        _ => None,
    }
}

const MAX_HISTORY_ROWS: usize = 1024;
const MAX_COPY_BYTES: usize = MAX_ROWS * (MAX_COLS * MAX_CLUSTER_BYTES + 1);
const MAX_HYPERLINK_URL_BYTES: usize = 1024 * 1024;

enum HistoryPageText {
    Ready(String),
    Include(Option<usize>),
    Omit,
    Canvas,
}

/// Owned immutable primary-history snapshot. Coordinates address original
/// physical columns, not UTF-8 byte indices. It remains valid after live output.
pub struct HistoryPage {
    pub revision: u64,
    pub offset: usize,
    pub total_rows: usize,
    pub row_count: usize,
    /// Preassembled copy text. A paint-only page leaves this buffer empty.
    pub text: String,
    rows: Arc<[HistoryCopyRow]>,
    raw_rows: bool,
    text_preassembled: bool,
    uncertain_reference_rows: u128,
    reference_start_complete: bool,
    reverse_video: bool,
    paint_colors: Option<Arc<ColorState>>,
    hyperlinks: Option<HyperlinkResources>,
}
impl HistoryPage {
    /// Current colors captured when this history page was requested.
    pub fn paint_colors(&self) -> Option<&ColorState> {
        self.paint_colors.as_deref()
    }

    /// Resolve RGB paint at a page-relative physical cell with the same
    /// snapshot semantics as [`CellFrame::resolved_colors`].
    pub fn resolved_colors(
        &self,
        row: usize,
        col: usize,
    ) -> Option<crate::colors::ResolvedCellColors> {
        crate::colors::resolve_cell_colors(
            self.paint_colors(),
            self.reverse_video,
            &self.row(row)?.cells,
            col,
            self.underline_color(row, col),
        )
    }

    /// Decoded page backing, including copy text and row annotations.
    /// The image store accounts for referenced rasters.
    pub fn retained_delivery_bytes(&self) -> usize {
        let header = 2 * size_of::<usize>();
        let links = self.hyperlinks.as_ref().map_or(0, |table| {
            header
                + std::mem::size_of_val(table.as_ref())
                + table
                    .iter()
                    .map(|(_, uri)| header + uri.len())
                    .sum::<usize>()
        });
        size_of::<Self>()
            + self.text.capacity()
            + history_rows_retained_bytes(&self.rows)
            + links
            + self
                .paint_colors
                .as_ref()
                .map_or(0, |_| header + size_of::<ColorState>())
    }

    /// Physical row and style snapshot for a viewport. Width can differ
    /// between rows retained before and after a resize.
    pub fn row(&self, index: usize) -> Option<&Row> {
        self.rows.get(index).map(|row| &row.row)
    }

    /// Physical column skipped when extracting a logical line from this row.
    pub fn synthetic_margin_gap(&self, index: usize) -> Option<usize> {
        self.rows.get(index)?.synthetic_gap.map(usize::from)
    }

    /// Exclusive physical copy endpoint of a certified synthetic blank suffix.
    pub fn synthetic_copy_suffix_start(&self, row: usize) -> Option<usize> {
        let source = self.rows.get(row)?;
        source
            .row
            .wrapped
            .then_some(source.synthetic_copy_suffix)
            .flatten()
            .map(usize::from)
    }

    /// The projected row contains text from an unproven wrap boundary.
    /// Pages without projected provenance and missing rows cannot authorize a hit.
    pub fn has_uncertain_reference_boundary(&self, index: usize) -> bool {
        index >= self.rows.len()
            || index >= u128::BITS as usize
            || self.uncertain_reference_rows & (1 << index) != 0
    }

    /// The page starts at a known logical line boundary, with no clipped prefix.
    pub fn reference_start_complete(&self) -> bool {
        self.reference_start_complete
    }

    /// Resolve a validated target referenced by this immutable history page.
    pub fn hyperlink_target(&self, id: HyperlinkId) -> Option<&str> {
        resolve_resource(&self.hyperlinks, id)
    }

    /// Complete text at a multi-scalar grapheme's original physical column.
    pub fn cluster_text(&self, row: usize, column: usize) -> Option<&str> {
        self.rows.get(row)?.annotations.as_ref()?.text(column)
    }

    /// Multi-scalar grapheme heads in physical column order, or an empty iterator.
    pub fn row_clusters(&self, row: usize) -> RowClusters<'_> {
        self.rows
            .get(row)
            .and_then(|row| row.annotations.as_ref())
            .map_or_else(RowClusters::default, |row| row.texts())
    }

    /// Physical grapheme spans in paint order, as in [`CellFrame::row_graphemes`].
    pub fn row_graphemes(
        &self,
        row: usize,
    ) -> impl Iterator<Item = crate::frame::CellGrapheme<'_>> {
        let cells = self.row(row).map_or(&[][..], |line| line.cells.as_ref());
        crate::frame::row_graphemes(cells, self.row_clusters(row))
    }

    /// Retained inline image rows in this projected history row.
    pub fn inline_image_rows(
        &self,
        row: usize,
    ) -> impl Iterator<Item = (usize, InlineImageRow)> + '_ {
        self.rows
            .get(row)
            .and_then(|row| row.annotations.as_ref())
            .into_iter()
            .flat_map(|row| row.image_rows())
    }

    /// Image resources and slices share the projected row's paint coordinates.
    pub fn inline_images(
        &self,
        row: usize,
    ) -> impl Iterator<Item = (usize, &InlineImage, u16)> + '_ {
        self.rows
            .get(row)
            .and_then(|row| row.annotations.as_ref())
            .into_iter()
            .flat_map(|row| row.images())
    }

    /// One UTF-16 offset per physical cell boundary in the page's copy text.
    /// Blank padding and wide continuation cells can share an offset.
    pub fn copy_offsets_utf16(&self) -> Result<Vec<Vec<u32>>, String> {
        if !cfg!(debug_assertions) && self.row_count == self.rows.len() {
            if let Some(offsets) = scalar_copy_offsets(&self.rows) {
                return Ok(offsets);
            }
            return Ok(if self.raw_rows {
                copy_page_offsets::<true>(&self.rows)
            } else {
                copy_page_offsets::<false>(&self.rows)
            });
        }
        if self.raw_rows {
            self.copy_offsets_for_rows::<true>()
        } else {
            self.copy_offsets_for_rows::<false>()
        }
    }

    fn copy_offsets_for_rows<const TRIM_PADDING: bool>(&self) -> Result<Vec<Vec<u32>>, String> {
        let mut offsets = Vec::with_capacity(self.row_count);
        // Copy offsets need only UTF-16 lengths and trimming boundaries.
        // Debug builds also materialize text for comparison with text-bearing pages.
        let text = extract_selection_bounded::<{ cfg!(debug_assertions) }, false, TRIM_PADDING>(
            &self.rows,
            (0, 0),
            (self.row_count, 0),
            false,
            Some(&mut offsets),
            None,
        )?
        .expect("unbounded copy returns text");
        if self.text_preassembled {
            debug_assert_eq!(text, self.text);
        }
        Ok(offsets)
    }

    /// Explicit underline color at an original physical history coordinate.
    pub fn underline_color(&self, row: usize, col: usize) -> Option<Color> {
        underline_color_at(self.underline_color_runs(row), col)
    }

    pub fn underline_color_runs(&self, row: usize) -> &[UnderlineColorRun] {
        self.rows
            .get(row)
            .and_then(|row| row.underline_colors.as_deref())
            .unwrap_or_default()
    }

    /// Half-open lexicographic range. End may be (row_count, 0) for whole page.
    /// Wide continuations and certified synthetic margin gaps emit no text.
    pub fn selection_text(
        &self,
        start_row: usize,
        start_col: usize,
        end_row: usize,
        end_col: usize,
    ) -> Result<String, String> {
        // A selected hard break discards its unprinted padding. Avoid
        // appending that padding only to trim it again. The final partial
        // row and soft wraps still retain every selected space.
        extract_selection_bounded::<true, true, true>(
            &self.rows,
            (start_row, start_col),
            (end_row, end_col),
            false,
            None,
            None,
        )
        .map(|text| text.expect("unbounded copy returns text"))
    }
}

#[inline(never)]
fn copy_page_offsets<const TRIM_PADDING: bool>(rows: &[HistoryCopyRow]) -> Vec<Vec<u32>> {
    let mut offsets = Vec::with_capacity(rows.len());
    let mut units = 0u32;
    let mut committed_units = 0u32;
    for (index, source) in rows.iter().enumerate() {
        let cells = &source.row.cells;
        // A single cluster or soft wrap should not send the rest of the
        // page through the grapheme loop. Pending soft-wrap padding still
        // needs the general path because a hard break can trim earlier rows.
        if units == committed_units
            && !source.row.wrapped
            && source.synthetic_gap.is_none()
            && source.synthetic_copy_suffix.is_none()
            && source.annotations.is_none()
        {
            let (boundaries, end) = hard_row_copy_offsets(cells, units);
            offsets.push(boundaries);
            units = end + 1;
            committed_units = units;
            continue;
        }
        let scan_end = if TRIM_PADDING && !source.row.wrapped {
            let annotated_end = source.annotations.as_deref().map_or(0, RowAnnotations::end);
            copy_content_end(cells, annotated_end.min(cells.len()))
        } else {
            cells.len()
        };
        // Visit each grapheme annotation once in physical column order.
        let mut clusters = source.annotations.iter().flat_map(|row| row.texts());
        let mut next_cluster = clusters.next().unwrap_or((usize::MAX, ""));
        let mut boundaries = Vec::with_capacity(cells.len() + 1);
        for (column, cell) in cells[..scan_end].iter().enumerate() {
            boundaries.push(units);
            let cluster = if column == next_cluster.0 {
                let text = next_cluster.1;
                next_cluster = clusters.next().unwrap_or((usize::MAX, ""));
                Some(text)
            } else {
                None
            };
            if cell.flags.wide_continuation()
                || source.synthetic_gap.map(usize::from) == Some(column)
                || source
                    .synthetic_copy_suffix
                    .is_some_and(|end| column >= usize::from(end))
            {
                continue;
            }
            if let Some(cluster) = cluster {
                // A valid UTF-8 scalar contributes one unit at its leading
                // byte, plus one more for a four-byte (non-BMP) scalar.
                units += cluster
                    .bytes()
                    .map(|byte| u32::from(byte & 0xc0 != 0x80) + u32::from(byte >= 0xf0))
                    .sum::<u32>();
                if (!cluster.is_empty() && !cluster.ends_with(' ')) || copy_preserves_space(cell) {
                    committed_units = units;
                } else {
                    let content_bytes = cluster.trim_end_matches(' ').len();
                    if content_bytes > 0 {
                        committed_units = units - (cluster.len() - content_bytes) as u32;
                    }
                }
            } else {
                units += cell.character.len_utf16() as u32;
                if cell.character != ' ' || copy_preserves_space(cell) {
                    committed_units = units;
                }
            }
        }
        boundaries.resize(cells.len() + 1, units);
        offsets.push(boundaries);
        if !source.row.wrapped {
            if units != committed_units {
                units = committed_units;
                trim_copy_offsets(&mut offsets, units);
            }
            if index + 1 < rows.len() {
                units += 1;
                committed_units = units;
            }
        }
    }
    offsets
}

fn trim_copy_offsets(offsets: &mut [Vec<u32>], end: u32) {
    // A hard break can trim padding from previous soft-wrapped rows.
    for boundary in offsets
        .iter_mut()
        .rev()
        .flat_map(|row| row.iter_mut().rev())
    {
        if *boundary <= end {
            break;
        }
        *boundary = end;
    }
}

#[inline(never)]
fn scalar_copy_offsets(rows: &[HistoryCopyRow]) -> Option<Vec<Vec<u32>>> {
    if rows
        .iter()
        .any(|row| row.row.wrapped || row.synthetic_gap.is_some() || row.annotations.is_some())
    {
        return None;
    }
    // Validate the entire page before allocating the boundary vectors.
    let mut content_ends = [0; MAX_ROWS];
    let content_ends = content_ends.get_mut(..rows.len())?;
    for (source, end) in rows.iter().zip(content_ends.iter_mut()) {
        let cells = &source.row.cells;
        *end = copy_content_end(cells, 0);
        if !cells[..*end]
            .iter()
            .all(|cell| !cell.flags.wide_continuation() && cell.character.len_utf16() == 1)
        {
            return None;
        }
    }
    let mut result = Vec::with_capacity(rows.len());
    let mut units = 0u32;
    for (source, &content_end) in rows.iter().zip(content_ends.iter()) {
        let end = units + content_end as u32;
        let width = source.row.cells.len();
        let mut boundaries = Vec::with_capacity(width + 1);
        boundaries.extend(units..=end);
        boundaries.resize(width + 1, end);
        result.push(boundaries);
        units = end + 1;
    }
    Some(result)
}

#[inline(never)]
fn hard_row_copy_offsets(cells: &[crate::TerminalCell], start: u32) -> (Vec<u32>, u32) {
    let end = cells
        .iter()
        .rposition(|cell| {
            !cell.flags.wide_continuation() && (cell.character != ' ' || copy_preserves_space(cell))
        })
        .map_or(0, |column| column + 1);
    let content = &cells[..end];
    let mut boundaries = Vec::with_capacity(cells.len() + 1);
    let mut units = start;
    if content
        .iter()
        .all(|cell| !cell.flags.wide_continuation() && cell.character.len_utf16() == 1)
    {
        units += end as u32;
        boundaries.extend(start..units);
    } else {
        boundaries.extend(content.iter().map(|cell| {
            let before = units;
            if !cell.flags.wide_continuation() {
                units += cell.character.len_utf16() as u32;
            }
            before
        }));
    }
    boundaries.resize(cells.len() + 1, units);
    (boundaries, units)
}

fn copy_preserves_space(cell: &crate::TerminalCell) -> bool {
    !cell.flags.wide_continuation() && (cell.flags.printed_space() || cell.is_written_space())
}

fn copy_content_end(cells: &[crate::TerminalCell], first: usize) -> usize {
    cells[first..]
        .iter()
        .rposition(|cell| cell.character != ' ' || copy_preserves_space(cell))
        .map_or(first, |column| first + column + 1)
}

#[cfg(test)]
fn extract_selection<const MATERIALIZE: bool, const CHECK_COPY_BYTES: bool>(
    rows: &[HistoryCopyRow],
    start: (usize, usize),
    end: (usize, usize),
    require_literal: bool,
    offsets: Option<&mut Vec<Vec<u32>>>,
) -> Result<String, String> {
    extract_selection_bounded::<MATERIALIZE, CHECK_COPY_BYTES, false>(
        rows,
        start,
        end,
        require_literal,
        offsets,
        None,
    )
    .map(|text| text.expect("unbounded copy returns text"))
}

/// Append an ASCII prefix and report its length and last printed column.
/// Keep the staging buffer out of callers that copy without an ASCII prefix.
#[inline(never)]
fn append_ascii_copy_prefix(text: &mut String, cells: &[crate::TerminalCell]) -> (usize, usize) {
    let mut bytes = [std::mem::MaybeUninit::uninit(); crate::MAX_TERMINAL_COLS];
    let mut count = 0;
    let mut printed = 0;
    for (byte, cell) in bytes.iter_mut().zip(cells) {
        if !cell.character.is_ascii() || cell.flags.wide_continuation() {
            break;
        }
        byte.write(cell.character as u8);
        count += 1;
        if copy_preserves_space(cell) {
            printed = count;
        }
    }
    // Keep the page buffer in the same growth buckets as scalar appends.
    let required = text.len() + count;
    if required > text.capacity() {
        text.reserve_exact(required.max(8).next_power_of_two() - text.len());
    }
    // SAFETY: The scan initializes the first count bytes and writes only ASCII.
    let prefix = unsafe {
        let initialized = std::slice::from_raw_parts(bytes.as_ptr().cast::<u8>(), count);
        std::str::from_utf8_unchecked(initialized)
    };
    text.push_str(prefix);
    (count, printed)
}

struct SelectionRow<'a> {
    cells: &'a [crate::TerminalCell],
    wrapped: bool,
    annotations: Option<&'a RowAnnotations>,
    synthetic_gap: Option<usize>,
    synthetic_copy_suffix: Option<usize>,
}

trait SelectionRows {
    fn len(&self) -> usize;
    fn columns(&self, index: usize) -> Option<usize>;
    fn row(&mut self, index: usize) -> SelectionRow<'_>;
}

impl SelectionRows for &[HistoryCopyRow] {
    fn len(&self) -> usize {
        <[HistoryCopyRow]>::len(self)
    }

    fn columns(&self, index: usize) -> Option<usize> {
        self.get(index).map(|source| source.row.cells.len())
    }

    fn row(&mut self, index: usize) -> SelectionRow<'_> {
        let source = &self[index];
        SelectionRow {
            cells: &source.row.cells,
            wrapped: source.row.wrapped,
            annotations: source.annotations.as_deref(),
            synthetic_gap: source.synthetic_gap.map(usize::from),
            synthetic_copy_suffix: source.synthetic_copy_suffix.map(usize::from),
        }
    }
}

fn append_materialized_copy_row(
    text: &mut String,
    source: &SelectionRow<'_>,
    columns: std::ops::Range<usize>,
) -> Option<usize> {
    let first_col = columns.start;
    let cells = &source.cells[columns];
    let gap = source.synthetic_gap;
    let mut printed_end = None;
    if let Some(row) = source.annotations {
        // Seek only to the first selected column. The cells bound the
        // iteration, so a second search for the end would be redundant.
        let mut clusters = row.texts_in(first_col..usize::MAX);
        let mut next = clusters.next().unwrap_or((usize::MAX, ""));
        for (index, cell) in cells.iter().enumerate() {
            let column = first_col + index;
            let cluster = if index == next.0 {
                let cluster = next.1;
                next = clusters.next().unwrap_or((usize::MAX, ""));
                Some(cluster)
            } else {
                None
            };
            if cell.flags.wide_continuation() || gap == Some(column) {
                continue;
            }
            if let Some(cluster) = cluster {
                text.push_str(cluster);
            } else {
                text.push(cell.character);
            }
            if copy_preserves_space(cell) {
                printed_end = Some(text.len());
            }
        }
    } else {
        // A short ASCII prefix favors the scalar loop.
        let mut copied = 0;
        if gap.is_none()
            && cells
                .get(..16)
                .is_some_and(|prefix| prefix.iter().all(|cell| cell.character.is_ascii()))
        {
            let start = text.len();
            let (count, printed) = append_ascii_copy_prefix(text, cells);
            copied = count;
            if printed != 0 {
                printed_end = Some(start + printed);
            }
        }
        for (offset, cell) in cells[copied..].iter().enumerate() {
            let column = first_col + copied + offset;
            if cell.flags.wide_continuation() || gap == Some(column) {
                continue;
            }
            text.push(cell.character);
            if copy_preserves_space(cell) {
                printed_end = Some(text.len());
            }
        }
    }
    printed_end
}

fn extract_selection_bounded<
    const MATERIALIZE: bool,
    const CHECK_COPY_BYTES: bool,
    const TRIM_PADDING: bool,
>(
    mut rows: &[HistoryCopyRow],
    start: (usize, usize),
    end: (usize, usize),
    require_literal: bool,
    offsets: Option<&mut Vec<Vec<u32>>>,
    text_limit: Option<usize>,
) -> Result<Option<String>, String> {
    extract_selection_from::<MATERIALIZE, CHECK_COPY_BYTES, TRIM_PADDING>(
        &mut rows,
        start,
        end,
        require_literal,
        offsets,
        text_limit,
    )
}

fn extract_selection_from<
    const MATERIALIZE: bool,
    const CHECK_COPY_BYTES: bool,
    const TRIM_PADDING: bool,
>(
    rows: &mut impl SelectionRows,
    start: (usize, usize),
    end: (usize, usize),
    require_literal: bool,
    mut offsets: Option<&mut Vec<Vec<u32>>>,
    text_limit: Option<usize>,
) -> Result<Option<String>, String> {
    debug_assert!(MATERIALIZE || text_limit.is_none());
    let row_count = rows.len();
    let valid = |(row, col): (usize, usize)| {
        rows.columns(row).is_some_and(|width| col <= width) || row == row_count && col == 0
    };
    if !valid(start) || !valid(end) || start > end {
        return Err("selection out of bounds".into());
    }
    let mut text = String::new();
    let mut text_bytes = 0usize;
    let mut trailing_spaces = 0usize;
    let mut printed_space_end = 0;
    let mut units = 0u32;
    let mut checked_padding = text_limit.unwrap_or(0);
    for index in start.0..row_count.min(end.0 + 1) {
        let source = rows.row(index);
        let cells = source.cells;
        let first_col = if index == start.0 { start.1 } else { 0 };
        let last_col = if index == end.0 { end.1 } else { cells.len() };
        let copy_end = if TRIM_PADDING && index < end.0 && !source.wrapped && !require_literal {
            // The hard break trims these spaces anyway. Keep annotations
            // and explicit spaces in the prefix, and fill the discarded
            // columns' copy boundaries together.
            let annotated_end = source
                .annotations
                .as_ref()
                .map_or(first_col, |annotations| {
                    annotations.end().clamp(first_col, last_col)
                });
            copy_content_end(&cells[..last_col], annotated_end)
        } else {
            last_col
        };
        let mut boundaries = offsets
            .as_ref()
            .map(|_| Vec::with_capacity(last_col - first_col + 1));
        if MATERIALIZE && boundaries.is_none() {
            let copy_end = source
                .synthetic_copy_suffix
                .map_or(copy_end, |end| copy_end.min(end).max(first_col));
            let columns = first_col..copy_end;
            if require_literal
                && cells[columns.clone()]
                    .iter()
                    .enumerate()
                    .any(|(offset, cell)| {
                        cell.flags.tab_padding()
                            && !cell.flags.wide_continuation()
                            && source.synthetic_gap != Some(first_col + offset)
                    })
            {
                return Err("terminal range has tab expansion".into());
            }
            // Reserve the selected cluster bytes once. One or two short
            // clusters usually fit the initial allocation without a prepass.
            if start.0 == end.0 && columns.len() > 2 {
                if let Some(row) = source.annotations {
                    text.reserve(row.text_bytes_in(columns.clone()));
                }
            }
            if let Some(printed) = append_materialized_copy_row(&mut text, &source, columns) {
                printed_space_end = printed;
            }
        } else {
            for (offset, cell) in cells[first_col..copy_end].iter().enumerate() {
                if let Some(boundaries) = &mut boundaries {
                    boundaries.push(units);
                }
                let col = first_col + offset;
                if cell.flags.wide_continuation()
                    || source.synthetic_gap == Some(col)
                    || source.synthetic_copy_suffix.is_some_and(|end| col >= end)
                {
                    continue;
                }
                if require_literal && cell.flags.tab_padding() {
                    return Err("terminal range has tab expansion".into());
                }
                if let Some(cluster) = source.annotations.as_ref().and_then(|row| row.text(col)) {
                    if MATERIALIZE {
                        text.push_str(cluster);
                    } else {
                        if CHECK_COPY_BYTES {
                            text_bytes += cluster.len();
                        }
                        let trailing = cluster.len() - cluster.trim_end_matches(' ').len();
                        trailing_spaces = if trailing == cluster.len() {
                            trailing_spaces + trailing
                        } else {
                            trailing
                        };
                    }
                    if boundaries.is_some() {
                        units += cluster.encode_utf16().count() as u32;
                    }
                } else {
                    if MATERIALIZE {
                        text.push(cell.character);
                    } else {
                        if CHECK_COPY_BYTES {
                            text_bytes += cell.character.len_utf8();
                        }
                        trailing_spaces = if cell.character == ' ' {
                            trailing_spaces + 1
                        } else {
                            0
                        };
                    }
                    if boundaries.is_some() {
                        units += cell.character.len_utf16() as u32;
                    }
                }
                if copy_preserves_space(cell) {
                    printed_space_end = if MATERIALIZE {
                        text.len()
                    } else if CHECK_COPY_BYTES {
                        text_bytes
                    } else {
                        units as usize
                    };
                }
            }
        }
        if let (Some(offsets), Some(mut boundaries)) = (offsets.as_deref_mut(), boundaries) {
            if TRIM_PADDING && copy_end < last_col {
                boundaries.resize(last_col - first_col + 1, units);
            } else {
                boundaries.push(units);
            }
            offsets.push(boundaries);
        }
        let hard_line_end = index < end.0 && !source.wrapped;
        if hard_line_end {
            // Physical trailing blank padding is not copied across a hard line.
            let length = if MATERIALIZE {
                text.len()
            } else if CHECK_COPY_BYTES {
                text_bytes
            } else {
                units as usize
            };
            let trimmed = if MATERIALIZE {
                text.trim_end_matches(' ').len()
            } else {
                length - trailing_spaces
            };
            let end = trimmed.max(printed_space_end);
            if let Some(offsets) = offsets.as_deref_mut() {
                units -= (length - end) as u32;
                trim_copy_offsets(offsets, units);
            }
            if MATERIALIZE {
                text.truncate(end);
            } else {
                trailing_spaces = trailing_spaces.saturating_sub(length - end);
                if CHECK_COPY_BYTES {
                    text_bytes = end;
                }
            }
            if index + 1 < row_count {
                if MATERIALIZE {
                    text.push('\n');
                } else {
                    if CHECK_COPY_BYTES {
                        text_bytes += 1;
                    }
                    trailing_spaces = 0;
                }
                units += 1;
            }
        }
        if CHECK_COPY_BYTES && (if MATERIALIZE { text.len() } else { text_bytes }) > MAX_COPY_BYTES
        {
            return Err("selection byte limit".into());
        }
        if let Some(limit) = text_limit {
            if text.len() > limit {
                // A later hard break can still trim trailing spaces. Scan
                // each new overflow byte once across soft wraps.
                if hard_line_end
                    || printed_space_end > limit
                    || text.as_bytes()[checked_padding..]
                        .iter()
                        .any(|&byte| byte != b' ')
                {
                    return Ok(None);
                }
                checked_padding = text.len();
            } else {
                checked_padding = limit;
            }
        }
    }
    Ok(text_limit
        .is_none_or(|limit| text.len() <= limit)
        .then_some(text))
}

#[derive(Clone, Copy)]
struct DisplayEraseWrapPolicy {
    mode: u16,
    cursor: usize,
    full_display: bool,
    protected: bool,
}

impl DisplayEraseWrapPolicy {
    fn clear_row(self, row: usize, fully_erased: bool) -> bool {
        match self.mode {
            // Keep the established direct DECSED2 erase-result policy.
            2 => fully_erased,
            _ if self.full_display => !self.protected,
            0 => row == self.cursor || !self.protected,
            1 => row < self.cursor && !self.protected,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrimaryResize {
    Physical,
    PhysicalWithHistoryBackfill,
    PreserveHistory,
    Reflow,
}

impl PrimaryResize {
    fn preserves_history(self) -> bool {
        matches!(self, Self::PreserveHistory | Self::Reflow)
    }
}

/// Bracket markers chosen when a logical paste enters the input queue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BracketedPasteFraming {
    SevenBit,
    EightBit,
}

impl BracketedPasteFraming {
    pub const fn opening(self) -> &'static [u8] {
        match self {
            Self::SevenBit => b"\x1b[200~",
            Self::EightBit => b"\x9b200~",
        }
    }

    pub const fn closing(self) -> &'static [u8] {
        match self {
            Self::SevenBit => b"\x1b[201~",
            Self::EightBit => b"\x9b201~",
        }
    }
}

/// Single owner of an incremental parser, screen, modes, history and frame revisions.
///
/// This initial profile preserves the Aether standalone terminal contract. It
/// accepts bounded control strings, applies ordered local effects, and returns
/// reply bytes to the caller. PTY I/O and effects with external side effects
/// belong to the owning session.
pub struct Terminal {
    mouse_report_generation: u64,
    epoch: NonZeroU64,
    // Independent of caller-selected epochs, revisions and row coordinates.
    // Frames and history cursors use the same per-instance identity.
    lineage: Option<NonZeroU64>,
    max_cols: usize,
    vt: crate::vt_state::VtState,
    underline_pen: Option<UnderlinePen>,
    inactive_saved_underline: Option<Color>,
    hyperlinks: Option<(HyperlinkPolicy, HyperlinkTable)>,
    graphemes: Option<GraphemeInput>,
    vte_initial_history_end: Option<u64>,
    window: Option<WindowState>,
    codex_state: Option<crate::osc::CodexState>,
    remote_clipboard: Option<RemoteClipboard>,
    window_pixels: Option<NativeWindowPixels>,
    c1_width: C1Width,
    hosted_conformance: HostedConformance,
    device_answers: bool,
    legacy_device_identity: bool,
    terminal_version_answer: Option<Box<[u8]>>,
    colors: Option<Arc<ColorState>>,
    palette_stack: Option<Box<crate::palette_stack::PaletteStack>>,
    color_revision: u64,
    // Xterm's sticky DECSCA path selection, used only for ED0/ED1 wrap marks.
    protected_display_wraps: bool,
    revision: u64,
    layout: u64,
    unsupported: u64,
    unsupported_events: Vec<String>,
    negative_query_replies: u64,
    history: RetainedHistory<ScrollbackLine>,
    history_row_limit: usize,
    history_end: u64,
    row_sources: Option<RowSources>,
    next_inline_image_id: u64,
    inline_media: Option<Box<inline_media::MediaState>>,
    inline_graphics: Option<InlineGraphics>,
    retained_layout: Mutex<HistoryLayoutCache>,
    history_hints: crate::history_search::WindowHints,
    primary_resize: PrimaryResize,
    command_blocks: Option<CommandBlocks>,
    capture_sync_end: bool,
    completed_sync_frame: Option<CellFrame>,
    last_frame: Mutex<FrameCache>,
}

#[derive(Default)]
struct FrameCache {
    frame: Option<CellFrame>,
    observed_revision: u64,
    color_revision: u64,
    history_extent: std::ops::Range<u64>,
    row_identity_revision: u64,
    wrapped_rows: Vec<bool>,
    bounds: FrameCellBounds,
    links: FrameLinks,
    // One immutable all-default row, scoped to this terminal and width.
    blank_cells: Option<Arc<[TerminalCell]>>,
}

#[allow(deprecated)] // fetch_update supports the engine's Rust 1.86 MSRV.
fn capture_lineage() -> Option<NonZeroU64> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NonZeroU64::new(
        NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
            next.checked_add(1)
        })
        .ok()?,
    )
}

fn row_indices(mut rows: u128) -> impl Iterator<Item = usize> {
    let prefix = rows.trailing_ones();
    rows &= u128::MAX.checked_shl(prefix).unwrap_or(0);
    (0..prefix as usize).chain(std::iter::from_fn(move || {
        if rows == 0 {
            return None;
        }
        let row = rows.trailing_zeros() as usize;
        rows &= rows - 1;
        Some(row)
    }))
}

#[derive(Default)]
struct FrameLinks {
    rows: Vec<Vec<HyperlinkId>>,
    relocated: Vec<Vec<HyperlinkId>>,
    scratch: Vec<HyperlinkId>,
}

impl FrameLinks {
    fn capture(
        &mut self,
        table: &HyperlinkTable,
        previous: Option<&CellFrame>,
        rows: &[Row],
        scroll_origins: Option<&ScrollOrigins>,
    ) -> Option<HyperlinkResources> {
        let previous = previous.filter(|_| self.rows.len() == rows.len());
        if let Some(frame) = previous.filter(|frame| std::ptr::eq(frame.rows(), rows)) {
            return frame.shared_hyperlinks();
        }
        if let Some((previous, origins)) = previous.zip(scroll_origins) {
            self.relocated.resize_with(rows.len(), Vec::new);
            for (index, row) in rows.iter().enumerate() {
                if let Some(origin) = origins
                    .source(index, rows.len())
                    .filter(|&origin| Arc::ptr_eq(&previous.rows()[origin].cells, &row.cells))
                {
                    std::mem::swap(&mut self.rows[origin], &mut self.relocated[index]);
                } else {
                    capture_row_hyperlinks(&row.cells, &mut self.relocated[index]);
                }
            }
            std::mem::swap(&mut self.rows, &mut self.relocated);
            let before = previous.shared_hyperlinks();
            return table.snapshot_reusing(self.rows.iter().flatten().copied(), before.as_ref());
        }

        self.rows.resize_with(rows.len(), Vec::new);
        let mut links_changed = previous.is_none();
        for (index, (row, ids)) in rows.iter().zip(self.rows.iter_mut()).enumerate() {
            if previous.is_some_and(|frame| Arc::ptr_eq(&frame.rows()[index].cells, &row.cells)) {
                continue;
            }
            capture_row_hyperlinks(&row.cells, &mut self.scratch);
            if *ids != self.scratch {
                std::mem::swap(ids, &mut self.scratch);
                links_changed = true;
            }
        }
        if !links_changed {
            // IDs belong to this append-only table and keep their targets.
            return previous.and_then(CellFrame::shared_hyperlinks);
        }
        let before = previous.and_then(CellFrame::shared_hyperlinks);
        table.snapshot_reusing(self.rows.iter().flatten().copied(), before.as_ref())
    }
}

// Assemble long ASCII spans in blocks. Only the original character is
// relevant here, including the physical blank behind each wide glyph.
#[inline]
fn append_visible_cells(text: &mut String, cells: &[TerminalCell]) {
    let mut groups = cells.chunks_exact(32);
    for group in groups.by_ref() {
        let mut bytes = [0u8; 32];
        let mut union = 0;
        for (byte, cell) in bytes.iter_mut().zip(group) {
            *byte = cell.character as u8;
            union |= cell.character as u32;
        }
        if union < 128 {
            text.push_str(std::str::from_utf8(&bytes).expect("ASCII group"));
        } else {
            text.extend(group.iter().map(|cell| cell.character));
        }
    }
    text.extend(groups.remainder().iter().map(|cell| cell.character));
}

/// The row table owns independent wrap state and sidecars. Adjacent
/// captures can still share an equal immutable cell allocation.
fn capture_cells<'a>(
    grid: &'a TerminalGrid,
    candidates: u128,
    blank: &'a mut Option<Arc<[TerminalCell]>>,
) -> impl FnMut(usize) -> Arc<[TerminalCell]> + 'a {
    let adjacent = candidates & (candidates >> 1);
    let mut comparison = RowComparison::default();
    let mut misses = 0;
    let mut pending = None;
    move |i| {
        // A zero tracked content bound certifies the entire raw cell row
        // is default, not merely visually blank. Reuse one immutable
        // allocation even when blank rows are separated by changed text.
        // Wrap state, annotations, and synthetic copy padding are separate.
        if grid.visible_cell_end(i) == 0 {
            pending = None;
            debug_assert!(grid[i].iter().all(|cell| *cell == TerminalCell::default()));
            return Arc::clone(blank.get_or_insert_with(|| grid.capture_row_cells(i)));
        }
        let (cells, repeated) = match pending.take() {
            Some((next, cells)) if next == i => (cells, true),
            _ => (grid.capture_row_cells(i), false),
        };
        // After consecutive misses, sample less often. A skipped
        // comparison simply gives the next row its own allocation.
        if adjacent & (1u128 << i) != 0 && (misses < 4 || i % 8 == 0) {
            if grid.can_share_cells(i, i + 1, &mut comparison, repeated) {
                pending = Some((i + 1, Arc::clone(&cells)));
                misses = 0;
            } else {
                misses += 1;
            }
        }
        cells
    }
}

type UnderlineRow = Option<Arc<[UnderlineColorRun]>>;

/// Reuse scratch across the frame, including any spill from a many-color row.
/// Adjacent rows can share a run slice independently of their cells and wraps.
#[derive(Default)]
struct UnderlineCapture {
    runs: smallvec::SmallVec<[UnderlineColorRun; 4]>,
}

impl UnderlineCapture {
    fn row(
        &mut self,
        grid: &TerminalGrid,
        row: usize,
        table: Option<&[UnderlineRow]>,
    ) -> UnderlineRow {
        self.runs.clear();
        self.runs.extend(grid.underline_color_runs(row));
        if self.runs.is_empty() {
            return None;
        }
        if let Some(above) = table.and_then(|rows| rows[..row].last()?.as_ref()) {
            if above.as_ref() == self.runs.as_slice() {
                return Some(Arc::clone(above));
            }
        }
        Some(Arc::from(self.runs.as_slice()))
    }
}

#[inline(never)]
fn capture_scrolled_rows(
    grid: &TerminalGrid,
    previous: &CellFrame,
    origins: &ScrollOrigins,
    bounds: &FrameCellBounds,
    observed_revision: u64,
    capture_underlines: bool,
    blank_cells: &mut Option<Arc<[TerminalCell]>>,
) -> (Arc<[Row]>, Option<UnderlineRows>) {
    let mut underline_colors = None;
    let mut underlines = UnderlineCapture::default();
    let mut comparison = RowComparison::default();
    let mut capture = capture_cells(grid, u128::MAX >> (128 - grid.rows()), blank_cells);
    let rows = (0..grid.rows())
        .map(|row| {
            let retained = origins
                .source(row, grid.rows())
                .filter(|_| !grid.row_changed_after(row, observed_revision));
            let original = &previous.rows()[row];
            let cells = if let Some(source) = retained {
                let cells = &previous.rows()[source].cells;
                debug_assert_eq!(cells.as_ref(), &grid[row][..]);
                cells.clone()
            } else if bounds.matches(&original.cells, grid, row, &mut comparison) {
                original.cells.clone()
            } else {
                capture(row)
            };
            if capture_underlines {
                let value = if let Some(source) = retained {
                    let runs = previous.underline_row(source);
                    debug_assert!(grid
                        .underline_color_runs(row)
                        .eq(runs.map_or(&[][..], Arc::as_ref).iter().copied()));
                    runs.cloned()
                } else {
                    underlines.row(grid, row, underline_colors.as_deref())
                };
                if value.is_some() {
                    underline_colors.get_or_insert_with(|| vec![None; grid.rows()])[row] = value;
                }
            }
            Row {
                cells,
                wrapped: grid.row_wrapped[row],
            }
        })
        .collect();
    (rows, underline_colors.map(Arc::from))
}

#[derive(Default)]
pub struct WindowUpdates {
    pub title: Option<String>,
    pub bell: bool,
}

struct RemoteClipboard {
    allowed: bool,
    read_allowed: bool,
    reads: crate::clipboard::ReadQueries,
    is_visual_spoofing: fn(char) -> bool,
    pending: crate::clipboard::Osc52Clipboard,
}

#[derive(Default)]
struct WindowState {
    titles: TitleState,
    title_protocol: HostedTitleProtocol,
    title_changed: bool,
    bell: bool,
    directory_uri: Option<String>,
}

impl WindowState {
    fn handle(
        &mut self,
        event: &Event<'_>,
        osc: Option<crate::osc::OscPacket<'_>>,
    ) -> Option<Effects> {
        match event {
            Event::String {
                kind: StringKind::Osc,
                ..
            } => {
                use crate::osc::OscCode;

                let packet = osc?;
                let value = packet.value_bytes()?; // Window OSCs require a delimiter.
                match packet.code() {
                    OscCode::Directory => {
                        let value = packet.text()?;
                        // Keep the URI authority for local and remote panes to check.
                        let accepts_host = |host: &str| {
                            host.len() <= 255
                                && host.bytes().all(|byte| {
                                    byte.is_ascii_alphanumeric() || b".-_:[]".contains(&byte)
                                })
                        };
                        if value.starts_with("file://")
                            && crate::shell_markers::decode_osc7_cwd(value, accepts_host, |_| false)
                                .is_some()
                        {
                            self.directory_uri = Some(value.to_owned());
                        }
                    }
                    OscCode::Title(command) => {
                        self.title_changed |=
                            self.title_protocol
                                .set_title(&mut self.titles, command, value)?;
                    }
                    _ => return None,
                }
                Some(Effects::new())
            }
            Event::Csi {
                params,
                colon_flags,
                private_prefix: None,
                intermediates,
                final_byte: b't',
                ..
            } if intermediates.is_empty() && matches!(params.first(), Some(20..=23)) => {
                let mut effects = Effects::new();
                if colon_flags.iter().any(|colon| *colon) {
                    return Some(effects);
                }
                let target = params.get(1).copied().unwrap_or(0);
                let slot = params.get(2).copied().unwrap_or(0);
                match params[0] {
                    op @ 20..=21 => effects.push(Effect::Reply(
                        self.title_protocol.report_title(&self.titles, op),
                    )),
                    22 => self.title_protocol.save(&mut self.titles, target, slot),
                    23 => {
                        self.title_changed |=
                            self.title_protocol.restore(&mut self.titles, target, slot);
                    }
                    _ => unreachable!(),
                }
                Some(effects)
            }
            Event::Csi {
                params,
                raw_params,
                colon_flags,
                private_prefix: Some(b'>'),
                intermediates,
                final_byte: final_byte @ (b't' | b'T'),
            } if intermediates.is_empty() => {
                if colon_flags.iter().any(|colon| *colon) {
                    self.title_protocol.reset_modes();
                } else {
                    self.title_protocol
                        .change_modes(*final_byte == b't', raw_params, params);
                }
                Some(Effects::new())
            }
            Event::Csi {
                private_prefix: None,
                intermediates,
                colon_flags,
                final_byte: b'S',
                ..
            } if intermediates == b"#" && !colon_flags.iter().any(|colon| *colon) => {
                let mut effects = Effects::new();
                effects.push(Effect::Reply(self.title_protocol.report_position()));
                Some(effects)
            }
            _ => None,
        }
    }

    fn take_updates(&mut self) -> WindowUpdates {
        let title =
            std::mem::take(&mut self.title_changed).then(|| self.titles.window_title.clone());
        let bell = std::mem::take(&mut self.bell);
        WindowUpdates { title, bell }
    }
}

#[derive(Default)]
struct GraphemeInput {
    active: Option<GraphicPosition>,
    provisional: Option<ProvisionalPrint>,
    last_cluster: Option<RetainedGrapheme>,
    cache: Box<GraphemeCache>,
}

#[derive(Default)]
struct GraphemeCache {
    scalars: graphemes::ScalarCache,
    texts: [Option<Arc<str>>; 32],
    previous_texts: [Option<Arc<str>>; 32],
    emoji: [[Option<CompleteEmoji>; 2]; 16],
    replay: text_replay::Cache,
}

struct CompleteEmoji {
    text: ClusterText,
    // A repeated next scalar reuses its previously established boundary.
    following: Option<char>,
    simple_tail: bool,
    paint: CompleteEmojiPaint,
}

impl CompleteEmoji {
    #[inline]
    fn matches_cluster_bytes(&self, prefix: &[u8]) -> bool {
        let cached = self.text.as_bytes();
        // The two fixed-width reads cover the whole prefix, including any overlap.
        match cached.len() {
            4..=7 => {
                cached.first_chunk::<4>() == prefix.first_chunk::<4>()
                    && cached.last_chunk::<4>() == prefix.last_chunk::<4>()
            }
            8..=16 => {
                cached.first_chunk::<8>() == prefix.first_chunk::<8>()
                    && cached.last_chunk::<8>() == prefix.last_chunk::<8>()
            }
            _ => cached == prefix,
        }
    }

    // An exact match can end at an admitted terminal control without a
    // following graphic scalar.
    #[inline(never)]
    fn match_prefix(&self, text: &str, closed_tail: bool) -> Option<Option<char>> {
        let len = self.text.len();
        let (prefix, rest) = text.as_bytes().split_at_checked(len)?;
        if !self.matches_cluster_bytes(prefix) {
            return None;
        }
        if closed_tail && rest.is_empty() {
            return Some(None);
        }
        let following = text[len..].chars().next()?;
        self.breaks_before(text, following)
            .then_some(Some(following))
    }

    #[inline]
    fn breaks_before(&self, text: &str, following: char) -> bool {
        Some(following) == self.following
            || (self.simple_tail && graphemes::emoji_cache_simple_following(following))
            || GraphemeCursor::new(self.text.len(), text.len(), true)
                .is_boundary(text, 0)
                .expect("complete UTF-8 span")
    }

    #[inline]
    fn matches_space_separated_prefix(&self, text: &str) -> bool {
        let Some((prefix, [b' ', 0x80..=0xff, ..])) =
            text.as_bytes().split_at_checked(self.text.len())
        else {
            return false;
        };
        self.matches_cluster_bytes(prefix) && self.breaks_before(text, ' ')
    }
}

#[derive(Clone, Copy)]
struct CachedEmojiHit {
    base: char,
    bucket: u8,
    way: u8,
    len: u8,
}

#[derive(Clone, Copy)]
enum CompleteEmojiPaint {
    Wide,
    ProvisionalWide,
    Widened,
}

impl GraphemeCache {
    fn emoji_bucket(&self, base: char) -> usize {
        ((base as usize).wrapping_mul(21) ^ (base as usize >> 5)) % self.emoji.len()
    }

    fn share_text(&mut self, text: &str) -> Arc<str> {
        let bytes = text.as_bytes();
        let [first, second, .., last] = bytes else {
            return Arc::from(text);
        };
        let key = (usize::from(*first) * 3)
            ^ (usize::from(*second) * 5)
            ^ (usize::from(bytes[2]) * 7)
            ^ (usize::from(*last) * 11)
            ^ (bytes.len() * 13);
        let slot = key % self.texts.len();
        let entry = &mut self.texts[slot];
        // Grid annotations and REP share the same immutable text. The
        // bounded cache only owns an extra reference, and collisions replace
        // that reference after an exact comparison.
        if let Some(cached) = entry.as_ref().filter(|cached| cached.as_ref() == text) {
            return cached.clone();
        }
        let previous = &mut self.previous_texts[slot];
        if let Some(cached) = previous.as_ref().filter(|cached| cached.as_ref() == text) {
            let shared = cached.clone();
            std::mem::swap(entry, previous);
            return shared;
        }
        let shared = Arc::<str>::from(text);
        *previous = entry.replace(shared.clone());
        shared
    }
}

impl GraphemeInput {
    #[inline]
    fn clear_provisional(&mut self) {
        if self.provisional.is_some() {
            self.provisional = None;
        }
    }

    #[inline]
    fn clear_last_cluster(&mut self) {
        if self.last_cluster.is_some() {
            self.last_cluster = None;
        }
    }

    #[inline]
    fn active_cluster(&self) -> Option<&RetainedGrapheme> {
        self.last_cluster
            .as_ref()
            .filter(|cluster| cluster.attached)
    }

    fn extension<'a>(
        &mut self,
        grid: &TerminalGrid,
        anchor: GraphicPosition,
        base: char,
        next: char,
        buf: &'a mut [u8; MAX_CLUSTER_BYTES + 4],
    ) -> Option<&'a str> {
        let preceding = self.active_cluster().map(|cluster| cluster.text.as_ref());
        debug_assert_eq!(preceding, grid.cluster_text(anchor.row, anchor.col));
        match preceding {
            Some(preceding) => graphemes::extension(preceding, next, buf),
            None => self.cache.scalars.scalar_extension(base, next, buf),
        }
    }
}

struct ProvisionalPrint {
    row: usize,
    col: usize,
    footprint: PrintCheckpoint,
    departure: Option<WrapCheckpoint>,
}

#[derive(Clone, Copy)]
struct GraphicPosition {
    row: usize,
    col: usize,
    width: usize,
}

struct HostedConformance {
    dec: u8,
    ansi: u8,
}

impl Default for HostedConformance {
    fn default() -> Self {
        Self { dec: 65, ansi: 3 }
    }
}

#[derive(Clone)]
struct RetainedGrapheme {
    text: ClusterText,
    width: usize,
    // REP preserves its source even when the current cell cannot attach it.
    attached: bool,
}

const PALETTE_SPANS: usize = 16;

// All plans share a single feed slice. Store a checked offset instead of
// repeating the slice pointer and length in every line of the batch.
struct PaletteLine {
    input_start: u16,
    spans: [PaletteSpan; PALETTE_SPANS],
    count: u8,
    cells: u8,
    pen: PalettePen,
    last: char,
    erased: bool,
    bytes: u16,
}

const _: () = assert!(size_of::<PaletteLine>() <= 64);

impl PaletteLine {
    fn plain(input: &[u8], limit: usize, previous: &Self) -> Option<Self> {
        let len = crate::parser::printable_ascii_prefix(&input[..input.len().min(limit)]);
        if !input[len..].starts_with(b"\r\n") {
            return None;
        }
        let mut spans = [PaletteSpan::EMPTY; PALETTE_SPANS];
        let last = if let Some(&byte) = input[..len].last() {
            spans[0] = PaletteSpan::new(0, len, previous.pen)?;
            char::from(byte)
        } else {
            previous.last
        };
        Some(Self {
            input_start: 0,
            spans,
            cells: len as u8,
            count: u8::from(len > 0),
            pen: previous.pen,
            erased: false,
            last,
            bytes: (len + 2) as u16,
        })
    }
}

#[inline]
fn starts_palette_line(input: &[u8], bold: bool) -> bool {
    (bold && input.starts_with(b"  "))
        || matches!(
            input,
            [0x1b, b'[', b'3' | b'9', b'0'..=b'7', b'm', ..]
                | [0x1b, b'[', b'2', b'm', ..]
                | [0x1b, b'[', b'1', b';', b'3', b'9', b'm', ..]
        )
}

impl Terminal {
    /// Construct a standalone terminal. An attached session should pass its epoch.
    pub fn new(rows: usize, cols: usize) -> Result<Self, String> {
        Self::with_epoch(rows, cols, NonZeroU64::MIN)
    }

    pub fn with_epoch(rows: usize, cols: usize, epoch: NonZeroU64) -> Result<Self, String> {
        Self::with_grid_bound(rows, cols, epoch, MAX_COLS)
    }

    /// Keep the native host's existing width limit separate from wire limits.
    pub fn new_host_viewport(rows: usize, cols: usize) -> Result<Self, String> {
        Self::with_grid_bound(rows, cols, NonZeroU64::MIN, HOST_MAX_COLS)
    }

    fn with_grid_bound(
        rows: usize,
        cols: usize,
        epoch: NonZeroU64,
        max_cols: usize,
    ) -> Result<Self, String> {
        dimensions(rows, cols, max_cols)?;
        let revision = 1;
        let mut screen = ScreenState::new_hosted(rows, cols, max_cols);
        screen.enable_compact_archives();
        screen.grid.track_archive_content_ends(true, true);
        screen.alt_grid.track_archive_content_ends(true, true);
        screen.grid.begin_capture_revision(revision);
        screen.alt_grid.begin_capture_revision(revision);
        Ok(Self {
            mouse_report_generation: 1,
            epoch,
            lineage: capture_lineage(),
            max_cols,
            vt: crate::vt_state::VtState::adopt_hosted(
                screen,
                initial_protocol(),
                Parser::with_bounded_profile(
                    ParserLimits {
                        pending_bytes: 4096,
                        kitty_recovery_bytes: 4096,
                    },
                    ParserProfile::EmberV1,
                )?,
            ),
            underline_pen: None,
            inactive_saved_underline: None,
            hyperlinks: None,
            graphemes: None,
            vte_initial_history_end: None,
            window: None,
            codex_state: None,
            remote_clipboard: None,
            window_pixels: None,
            c1_width: C1Width::SevenBit,
            hosted_conformance: HostedConformance::default(),
            device_answers: false,
            legacy_device_identity: false,
            terminal_version_answer: None,
            colors: None,
            palette_stack: None,
            color_revision: 0,
            protected_display_wraps: false,
            revision,
            layout: 1,
            unsupported: 0,
            unsupported_events: Vec::new(),
            negative_query_replies: 0,
            history: RetainedHistory::default(),
            history_row_limit: MAX_HISTORY_ROWS,
            history_end: 0,
            row_sources: None,
            next_inline_image_id: 0,
            inline_media: None,
            inline_graphics: None,
            retained_layout: Mutex::default(),
            history_hints: Default::default(),
            primary_resize: PrimaryResize::Physical,
            command_blocks: None,
            capture_sync_end: false,
            completed_sync_frame: None,
            last_frame: Mutex::default(),
        })
    }

    /// Retain SGR 58/59 and expose explicit colors in immutable paint/history.
    /// A session that can render these colors opts in before its first feed.
    pub fn enable_underline_colors(&mut self) {
        self.underline_pen.get_or_insert_with(UnderlinePen::default);
    }

    /// Retain validated OSC 8 targets for this session before its first feed.
    /// The first installed policy remains active for the lifetime of the session.
    pub fn enable_hyperlinks(&mut self, policy: HyperlinkPolicy) {
        self.hyperlinks.get_or_insert_with(|| {
            (
                policy,
                HyperlinkTable::with_url_byte_limit(MAX_HYPERLINK_URL_BYTES),
            )
        });
    }

    /// Enable bounded direct Kitty graphics on this terminal's own parser.
    pub fn enable_inline_graphics(&mut self, cell_pixels: (u16, u16), decode_png: PngDecoder) {
        self.vt.parser.enable_inline_graphics_packets();
        self.inline_graphics
            .get_or_insert_with(|| InlineGraphics::new(cell_pixels))
            .enable_kitty(decode_png);
    }

    /// Enable DEC SIXEL DCS images and advertise DA1 feature 4 on the Hosted
    /// identity. Independent of Kitty, but both use the first supplied cell
    /// size as fallback, the same cursor placement and a shared 4 MiB budget.
    /// Unset pixels use the current default background unless P2 is 1.
    pub fn enable_sixel(&mut self, cell_pixels: (u16, u16)) {
        self.vt.parser.enable_sixel_packets();
        self.inline_graphics
            .get_or_insert_with(|| InlineGraphics::new(cell_pixels));
    }

    fn cancel_inline_upload(&mut self) {
        if let Some(graphics) = &mut self.inline_graphics {
            graphics.cancel();
        }
    }

    /// Enable grapheme clustering now and by default after RIS. Applications
    /// can still change it through DEC private mode 2027.
    pub fn enable_grapheme_clusters(&mut self) {
        self.vt.protocol.grapheme_cluster_mode = Some(GraphemeClusterMode {
            initial: true,
            enabled: true,
        });
        self.graphemes.get_or_insert_with(GraphemeInput::default);
    }

    /// Select VTE-style scalar widths and primary-screen ED2 scrollback.
    /// Call during session setup. RIS restores scalar widths, while DEC 2027
    /// can still opt into grapheme widths. ED3 discards archived rows only.
    /// To erase both the live screen and history, send ED2 before ED3.
    /// History limits here still count *offscreen* rows.
    pub fn enable_vte_compatibility(&mut self) {
        self.vt.protocol.grapheme_cluster_mode = Some(GraphemeClusterMode::default());
        self.set_grapheme_clustering(false);
        self.vte_initial_history_end.get_or_insert(self.history_end);
    }

    /// Admit DEC private mode 2027 without changing the current or reset default.
    pub fn enable_grapheme_cluster_negotiation(&mut self) {
        self.vt
            .protocol
            .grapheme_cluster_mode
            .get_or_insert_with(GraphemeClusterMode::default);
    }

    fn set_grapheme_clustering(&mut self, enabled: bool) {
        if let Some(mode) = &mut self.vt.protocol.grapheme_cluster_mode {
            mode.enabled = enabled;
            if enabled {
                self.graphemes.get_or_insert_with(GraphemeInput::default);
            } else {
                self.graphemes = None;
            }
        }
    }

    /// Enable bounded bell and title notifications and text-area size reports.
    pub fn enable_window_updates(&mut self) {
        self.window.get_or_insert_with(WindowState::default);
    }

    /// Admit DEC private mode 2048 when the host can deliver reports returned by
    /// [`Self::resize_with_window_report`] and [`Self::set_window_pixels_with_report`].
    pub fn enable_in_band_resize(&mut self) {
        self.vt.protocol.in_band_resize.get_or_insert(false);
    }

    /// Record the frontend's pixel measurement of the current text area.
    pub fn set_window_pixels(
        &mut self,
        rows: usize,
        cols: usize,
        pixels: NativeWindowPixels,
    ) -> Result<(), String> {
        self.set_window_pixels_with(rows, cols, pixels, || Ok(()))
    }

    /// Publish a measurement after the host applies it to the current PTY.
    pub fn set_window_pixels_with(
        &mut self,
        rows: usize,
        cols: usize,
        pixels: NativeWindowPixels,
        update_pty: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let grid = &self.vt.screen.grid;
        if (rows, cols) != (grid.rows(), grid.cols()) {
            return Err("pixel measurement is for a different grid".into());
        }
        pixels.validate()?;
        update_pty()?;
        self.commit_window_pixels(pixels);
        Ok(())
    }

    /// Update the measured pixel size and return a subscribed resize report.
    pub fn set_window_pixels_with_report(
        &mut self,
        rows: usize,
        cols: usize,
        pixels: NativeWindowPixels,
        update_pty: impl FnOnce() -> Result<(), String>,
    ) -> Result<Option<Vec<u8>>, String> {
        self.with_resize_report(|terminal| {
            terminal.set_window_pixels_with(rows, cols, pixels, update_pty)
        })
    }

    fn subscribed_text_area_size(&self) -> Option<TextAreaSize> {
        if self.vt.protocol.in_band_resize != Some(true) {
            return None;
        }
        let grid = &self.vt.screen.grid;
        let (height, width) = self
            .window_geometry()
            .map_or((0, 0), |size| size.text_pixels());
        Some(TextAreaSize {
            rows: grid.rows(),
            columns: grid.cols(),
            height,
            width,
        })
    }

    fn with_resize_report(
        &mut self,
        update: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<Option<Vec<u8>>, String> {
        let previous = self.subscribed_text_area_size();
        update(self)?;
        Ok(self
            .subscribed_text_area_size()
            .filter(|size| Some(size) != previous.as_ref())
            .map(|size| self.c1_width.reply_bytes(size.in_band_report())))
    }

    fn commit_window_pixels(&mut self, pixels: NativeWindowPixels) {
        let previous = self.mouse_pixel_extent();
        self.window_pixels = Some(pixels);
        if self.mouse_pixel_extent() != previous {
            self.retire_mouse_reports();
        }
    }

    pub fn window_geometry(&self) -> Option<NativeWindowGeometry> {
        let grid = &self.vt.screen.grid;
        Some(NativeWindowGeometry {
            rows: grid.rows(),
            columns: grid.cols(),
            pixels: self.window_pixels?,
        })
    }

    pub(crate) fn measured_cell_pixels(&self) -> Option<(u16, u16)> {
        let (height, width) = self.window_geometry()?.cell_pixels();
        let width = u16::try_from(width).ok()?;
        let height = u16::try_from(height).ok()?;
        (width != 0 && height != 0).then_some((width, height))
    }

    /// Enable terminal identification and size reports for interactive
    /// frontends that advertise the shared terminal in their PTY.
    pub fn enable_device_answers(&mut self) {
        self.device_answers = true;
        self.legacy_device_identity = true;
    }

    /// Enable interactive reports with the Hosted VT220/color identity.
    pub fn enable_hosted_device_answers(&mut self) {
        self.device_answers = true;
        self.legacy_device_identity = false;
    }

    /// Answer XTVERSION with the owning frontend's display name and version.
    /// This is independent of device attributes and survives terminal resets.
    pub fn set_terminal_version(&mut self, label: &str) -> Result<(), String> {
        if label.is_empty()
            || label.len() > 96
            || !label.bytes().all(|byte| (0x20..=0x7e).contains(&byte))
        {
            return Err("invalid terminal version label".into());
        }
        self.terminal_version_answer = Some(
            format!("\x1bP>|{label}\x1b\\")
                .into_bytes()
                .into_boxed_slice(),
        );
        Ok(())
    }

    /// Native key controllers supply the base key in the active layout and
    /// deliver committed IME text separately from physical key presses.
    pub fn enable_keyboard_disambiguation(&mut self) {
        self.configure_keyboard_reporting(u16::from(crate::input::KITTY_DISAMBIGUATE));
    }

    /// Enable all Kitty keyboard enhancements for a frontend that delivers
    /// physical key events and associates ordinary committed key text.
    pub fn enable_native_keyboard_reporting(&mut self) {
        use crate::input::{
            KITTY_DISAMBIGUATE, KITTY_REPORT_ALL_KEYS, KITTY_REPORT_ALTERNATE_KEYS,
            KITTY_REPORT_ASSOCIATED_TEXT, KITTY_REPORT_EVENT_TYPES,
        };
        self.configure_keyboard_reporting(
            u16::from(KITTY_DISAMBIGUATE)
                | KITTY_REPORT_EVENT_TYPES
                | KITTY_REPORT_ALTERNATE_KEYS
                | KITTY_REPORT_ALL_KEYS
                | KITTY_REPORT_ASSOCIATED_TEXT,
        );
    }

    /// Active flags and the generation that owns their physical key holds.
    pub fn keyboard_report_state(&self) -> (u16, u64) {
        (
            self.vt.protocol.keyboard_enhancement_flags(),
            self.vt.protocol.keyboard_report_generation(),
        )
    }

    fn configure_keyboard_reporting(&mut self, mask: u16) {
        let before = self.alternate_scroll_profile();
        self.vt.protocol.limit_keyboard_enhancements(mask);
        if self.alternate_scroll_profile() != before {
            self.retire_mouse_reports();
        }
    }

    /// Admit OSC52 reads with empty native replies and opt-in writes. The host supplies
    /// its existing invisible-character policy. Refreshing authorization retires any
    /// pending write and unfinished OSC52, even when the allowed value is unchanged.
    pub fn set_remote_clipboard_write(
        &mut self,
        allowed: bool,
        is_visual_spoofing: fn(char) -> bool,
    ) {
        let _ = self.set_remote_clipboard_access(false, allowed, is_visual_spoofing);
    }

    /// Explicit read authorization is independent from clipboard writes. The
    /// host must enqueue returned empty replies before servicing later queries.
    pub fn set_remote_clipboard_access(
        &mut self,
        read_allowed: bool,
        write_allowed: bool,
        is_visual_spoofing: fn(char) -> bool,
    ) -> Vec<&'static [u8]> {
        self.set_remote_clipboard_access_framed(read_allowed, write_allowed, is_visual_spoofing)
            .into_iter()
            .map(|frame| frame.requested_terminator())
            .collect()
    }

    pub fn set_remote_clipboard_access_framed(
        &mut self,
        read_allowed: bool,
        write_allowed: bool,
        is_visual_spoofing: fn(char) -> bool,
    ) -> Vec<crate::clipboard::ReadReplyFrame> {
        let denied = self.retire_remote_clipboard_read_frames();
        self.vt.parser.retire_pending_clipboard_osc();
        self.vt.parser.enable_clipboard_packets();
        let mut reads = crate::clipboard::ReadQueries::default();
        reads.retire();
        self.remote_clipboard = Some(RemoteClipboard {
            allowed: write_allowed,
            read_allowed,
            reads,
            is_visual_spoofing,
            pending: crate::clipboard::Osc52Clipboard::default(),
        });
        denied
    }
    pub fn retire_remote_clipboard_reads(&mut self) -> Vec<&'static [u8]> {
        self.retire_remote_clipboard_read_frames()
            .into_iter()
            .map(|frame| frame.requested_terminator())
            .collect()
    }

    pub fn retire_remote_clipboard_read_frames(&mut self) -> Vec<crate::clipboard::ReadReplyFrame> {
        self.remote_clipboard
            .as_mut()
            .map_or_else(Vec::new, |state| state.reads.retire())
    }
    pub fn remote_clipboard_read_generation(&self) -> u64 {
        self.remote_clipboard
            .as_ref()
            .map_or(0, |state| state.reads.generation())
    }
    pub fn take_remote_clipboard_query(&mut self) -> Option<crate::clipboard::ReadQuery> {
        self.remote_clipboard.as_mut()?.reads.take()
    }
    pub fn complete_remote_clipboard_query(&mut self, query: &crate::clipboard::ReadQuery) -> bool {
        self.remote_clipboard
            .as_mut()
            .is_some_and(|state| state.reads.complete(query))
    }

    /// A presentation boundary retires delayed effects and partial OSC52s without
    /// changing the host's explicit write policy.
    pub fn retire_remote_clipboard_writes(&mut self) {
        self.vt.parser.retire_pending_clipboard_osc();
        if let Some(state) = &mut self.remote_clipboard {
            state.pending = crate::clipboard::Osc52Clipboard::default();
            state.reads.retire();
            state.read_allowed = false;
        }
    }

    /// Latest bounded effect, including empty text to clear selection data.
    /// The authorized host performs desktop IO.
    pub fn take_remote_clipboard_write(&mut self) -> Option<String> {
        self.remote_clipboard.as_mut()?.pending.take_set()
    }

    fn clipboard_event(&mut self, packet: crate::osc::OscPacket<'_>) -> Option<Effects> {
        if packet.code() != crate::osc::OscCode::Clipboard {
            return None;
        }
        let state = self.remote_clipboard.as_mut()?;
        let mut effects = Effects::new();
        let Some(value) = packet.text() else {
            return Some(effects);
        };
        let Some((_, data)) = value.split_once(';') else {
            return Some(effects);
        };
        if data == "?" {
            if state.read_allowed {
                state.reads.admit(crate::clipboard::ReadReplyFrame::new(
                    packet.terminator(),
                    self.c1_width,
                ));
            } else {
                // Preserve the legacy denied response and selection alias.
                effects.push(Effect::Reply(b"\x1b]52;c;\x1b\\".to_vec()));
            }
        } else if state.allowed && data.is_empty() {
            state.pending.pending_set = Some(String::new());
        } else if state.allowed {
            state.pending.admit(
                value,
                packet.terminator(),
                |data| {
                    let bytes = crate::kitty_graphics::decode_base64(
                        data.as_bytes(),
                        crate::clipboard::MAX_CLIPBOARD_BYTES,
                    )
                    .ok()?;
                    String::from_utf8(bytes).ok()
                },
                state.is_visual_spoofing,
            );
        }
        Some(effects)
    }

    pub fn take_window_updates(&mut self) -> WindowUpdates {
        self.window
            .as_mut()
            .map_or_else(WindowUpdates::default, WindowState::take_updates)
    }

    /// Supply the native theme and admit OSC palette and default-color operations.
    /// PTY owners use [`Self::set_color_defaults_with_report`] to deliver notices.
    pub fn set_color_defaults(&mut self, defaults: TerminalDefaultColors) {
        self.set_color_defaults_with_report(defaults);
    }

    /// Apply a host theme change and return any subscribed PTY notification.
    pub fn set_color_defaults_with_report(
        &mut self,
        defaults: TerminalDefaultColors,
    ) -> Option<&'static [u8]> {
        let reversed = self.vt.protocol.modes().contains(&5);
        let defaults = if reversed {
            defaults.reversed_screen()
        } else {
            defaults
        };
        if self
            .colors
            .as_ref()
            .is_some_and(|colors| colors.default_colors == defaults)
        {
            return None;
        }
        let revision = self.revision.checked_add(1)?;
        let mut next = self.colors.as_deref().cloned().unwrap_or_else(|| {
            let mut next = ColorState::new(defaults);
            if reversed
                && defaults.cursor == defaults.background
                && defaults.cursor != defaults.foreground
            {
                next.dynamic_cursor_color = Some(defaults.foreground);
            }
            next
        });
        let report = next.set_theme_and_report(defaults, self.vt.protocol.modes().contains(&2031));
        self.begin_revision(revision);
        self.publish_colors(next);
        match report {
            Some(b"\x1b[?997;1n") if self.c1_width == C1Width::EightBit => Some(b"\x9b?997;1n"),
            Some(b"\x1b[?997;2n") if self.c1_width == C1Width::EightBit => Some(b"\x9b?997;2n"),
            _ => report,
        }
    }

    pub fn paint_colors(&self) -> Option<(u64, Arc<ColorState>)> {
        self.colors
            .as_ref()
            .map(|colors| (self.color_revision, Arc::clone(colors)))
    }

    fn publish_colors(&mut self, state: ColorState) {
        if self.colors.as_deref() != Some(&state) {
            self.colors = Some(Arc::new(state));
            self.color_revision = self.color_revision.wrapping_add(1);
        }
    }

    fn color_event(&mut self, packet: crate::osc::OscPacket<'_>) -> Option<Effects> {
        let colors = self.colors.as_deref()?;
        let crate::osc::OscCode::Color(command) = packet.code() else {
            return None;
        };
        let value = packet.text()?;
        if packet.payload_len() > 4096 {
            return Some(Effects::new());
        }
        if let Some(effects) = colors.query_ember_osc(command, value, packet.terminator()) {
            return Some(effects);
        }
        let mut next = colors.clone();
        let effects = next.apply_hosted_osc(command, value, packet.terminator());
        self.publish_colors(next);
        Some(effects)
    }

    fn palette_stack_event(&mut self, event: &Event<'_>, replies: &mut FeedReplies) -> bool {
        let Event::Csi {
            params,
            raw_params,
            colon_flags,
            private_prefix: None,
            intermediates,
            final_byte,
            ..
        } = event
        else {
            return false;
        };
        if intermediates != b"#"
            || !matches!(final_byte, b'P'..=b'R')
            || colon_flags.iter().any(|flag| *flag)
        {
            return false;
        }
        let Some(colors) = self.colors.as_deref() else {
            return false;
        };
        let parameters = raw_params
            .split(|&byte| byte == b';')
            .zip(params)
            .map(|(field, &value)| (!field.is_empty()).then_some(value));
        match final_byte {
            b'P' => {
                let stack = self.palette_stack.get_or_insert_with(Box::default);
                if params.is_empty() {
                    stack.push(colors, None);
                } else {
                    for parameter in parameters {
                        stack.push(colors, parameter);
                    }
                }
            }
            b'Q' => {
                if let Some(stack) = &mut self.palette_stack {
                    let mut next = colors.clone();
                    if params.is_empty() {
                        if let Some(restored) = stack.pop(&next, None) {
                            next = restored;
                        }
                    } else {
                        for parameter in parameters {
                            if let Some(restored) = stack.pop(&next, parameter) {
                                next = restored;
                            }
                        }
                    }
                    self.publish_colors(next);
                }
            }
            b'R' => {
                let reply = self.palette_stack.as_deref().map_or_else(
                    || b"\x1b[?0;0#Q".to_vec(),
                    crate::palette_stack::PaletteStack::report,
                );
                replies.push_owned_control(reply, self.c1_width, "reply limit");
            }
            _ => unreachable!(),
        }
        true
    }

    pub fn window_title(&self) -> Option<&str> {
        self.window
            .as_ref()
            .map(|window| window.titles.window_title.as_str())
    }

    /// The last terminal-reported directory URI. This is PTY output, so
    /// applications still need pane and host authority before using it.
    pub fn reported_directory_uri(&self) -> Option<&str> {
        self.window.as_ref()?.directory_uri.as_deref()
    }

    fn finish_grapheme(&mut self) {
        if let Some(input) = &mut self.graphemes {
            input.active = None;
            input.clear_provisional();
        }
    }

    /// Paint publication only; parsing, PTY draining and replies remain live.
    /// Repeated begin does not extend the first-begin 250ms safety deadline.
    pub fn publication_held(&self) -> bool {
        self.publication_held_at(Instant::now())
    }

    /// Evaluate the publish barrier using the session's monotonic clock.
    pub fn publication_held_at(&self, now: Instant) -> bool {
        self.vt.sync_output.publication_held_at(now)
    }

    /// Begin a batch of feeds, optionally retaining the first completed
    /// synchronized-output frame separately from the final live frame.
    pub fn begin_update(&mut self, capture_completed_sync: bool) {
        self.completed_sync_frame = None;
        self.capture_sync_end = capture_completed_sync;
    }

    pub fn take_completed_sync_frame(&mut self) -> Option<CellFrame> {
        self.completed_sync_frame.take()
    }
    /// Encode a logical key or one layout-resolved printable Unicode scalar.
    pub fn encode_key(
        &self,
        name: &str,
        shift: bool,
        alt: bool,
        ctrl: bool,
    ) -> Result<Vec<u8>, String> {
        self.encode_key_with_base(name, None, shift, alt, ctrl)
    }

    /// Encode the pressed key and its unshifted value in the same layout.
    pub fn encode_key_with_base(
        &self,
        name: &str,
        base: Option<char>,
        shift: bool,
        alt: bool,
        ctrl: bool,
    ) -> Result<Vec<u8>, String> {
        self.encode_key_input(
            name,
            base,
            crate::input::Modifiers {
                shift,
                alt,
                ctrl,
                super_key: false,
            },
            None,
        )
    }

    /// Encode a key whose physical keypad identity and Num Lock state are known.
    /// The logical name remains available to the normal keyboard protocols.
    pub fn encode_key_with_keypad(
        &self,
        name: &str,
        base: Option<char>,
        modifiers: crate::input::Modifiers,
        key: crate::input::KeypadKey,
        num_locked: bool,
    ) -> Result<Vec<u8>, String> {
        self.encode_key_input(name, base, modifiers, Some((key, num_locked)))
    }

    /// An unmodified keypad key that the application owns in legacy mode.
    /// Text-input adapters can check this before handing the key to the IME.
    pub fn encode_application_keypad(
        &self,
        key: crate::input::KeypadKey,
        modifiers: crate::input::Modifiers,
        num_locked: bool,
    ) -> Option<[u8; 3]> {
        use crate::input::{KITTY_DISAMBIGUATE, KITTY_REPORT_ALL_KEYS, KITTY_REPORT_EVENT_TYPES};
        let flags = self.vt.protocol.keyboard_enhancement_flags();
        let selects_keys = flags
            & (u16::from(KITTY_DISAMBIGUATE) | KITTY_REPORT_EVENT_TYPES | KITTY_REPORT_ALL_KEYS)
            != 0;
        if num_locked
            || selects_keys
            || (flags != 0 && self.vt.protocol.keyboard_enhancement_limit().is_none())
            || modifiers != crate::input::Modifiers::default()
            || !self.vt.protocol.modes().contains(&66)
        {
            return None;
        }
        key.application_sequence()
    }

    /// Preview a keypad sequence that needs the physical press before the
    /// toolkit delivers it to the text input method.
    pub fn encode_keypad_override(
        &self,
        name: &str,
        modifiers: crate::input::Modifiers,
        position: crate::input::KeypadKey,
        num_locked: bool,
    ) -> Option<Vec<u8>> {
        use crate::input::{
            encode_kitty_keypad_press, keypad_begin_sequence, kitty_modifier_value, Key, KeypadKey,
        };

        if let Some(sequence) = self.encode_application_keypad(position, modifiers, num_locked) {
            return Some(self.c1_width.key_bytes(&sequence));
        }
        let flags = self.vt.protocol.keyboard_enhancement_flags();
        if flags != 0 && self.vt.protocol.keyboard_enhancement_limit().is_none() {
            return None;
        }
        // Layout adapters distinguish these keypad operators from the same
        // printable keys in the main array and from keypad navigation aliases.
        if flags == 0
            && !num_locked
            && !modifiers.super_key
            && self.vt.protocol.modes().contains(&66)
            && matches!(
                position,
                KeypadKey::Divide
                    | KeypadKey::Multiply
                    | KeypadKey::Subtract
                    | KeypadKey::Add
                    | KeypadKey::Enter
            )
        {
            let mut packet = self.c1_width.ss3().to_vec();
            packet.push(b'0' + kitty_modifier_value(modifiers));
            packet.push(position.application_sequence()?[2]);
            return Some(packet);
        }
        let center = position == KeypadKey::Digit(5) && name == "Clear";
        if flags == 0 && !center {
            return None;
        }
        let logical = if center {
            Key::Unidentified
        } else {
            Self::key_from_name(name).ok()?
        };
        encode_kitty_keypad_press(position, logical, modifiers, num_locked, flags, None).or_else(
            || {
                center.then(|| {
                    let sequence = keypad_begin_sequence(modifiers);
                    if flags == 0 {
                        self.c1_width.key_bytes(sequence.as_bytes())
                    } else {
                        sequence.as_bytes().to_vec()
                    }
                })
            },
        )
    }

    // XTerm applies the ASCII control aliases and leaves the remaining
    // printable ASCII characters literal. Non-ASCII Ctrl policy stays separate.
    fn legacy_ctrl_ascii(character: char) -> Option<u8> {
        let character = character.to_ascii_uppercase();
        Some(match character {
            '@' | '`' | ' ' | '2' => 0,
            'A'..='Z' => (character as u8) - b'A' + 1,
            '[' | '{' | '3' => 27,
            '\\' | '|' | '4' => 28,
            ']' | '}' | '5' => 29,
            '^' | '~' | '6' => 30,
            '_' | '/' | '7' => 31,
            '?' | '8' => 127,
            _ if character.is_ascii_graphic() => character as u8,
            _ => return None,
        })
    }

    /// Interpret the logical key names used by terminal frontends.
    pub fn key_from_name(name: &str) -> Result<crate::input::Key, &'static str> {
        use crate::input::Key;
        Ok(match name {
            "ArrowUp" => Key::ArrowUp,
            "ArrowDown" => Key::ArrowDown,
            "ArrowLeft" => Key::ArrowLeft,
            "ArrowRight" => Key::ArrowRight,
            "Home" => Key::Home,
            "End" => Key::End,
            "Insert" => Key::Insert,
            "Delete" => Key::Delete,
            "PageUp" => Key::PageUp,
            "PageDown" => Key::PageDown,
            "F1" => Key::F1,
            "F2" => Key::F2,
            "F3" => Key::F3,
            "F4" => Key::F4,
            "F5" => Key::F5,
            "F6" => Key::F6,
            "F7" => Key::F7,
            "F8" => Key::F8,
            "F9" => Key::F9,
            "F10" => Key::F10,
            "F11" => Key::F11,
            "F12" => Key::F12,
            "Enter" => Key::Enter,
            "Escape" => Key::Escape,
            "Backspace" => Key::Backspace,
            "Tab" => Key::Tab,
            _ => {
                let mut chars = name.chars();
                let c = chars.next().ok_or("empty key")?;
                if chars.next().is_some() || c.is_control() {
                    return Err("unsupported key");
                }
                Key::Character(c)
            }
        })
    }

    fn encode_key_input(
        &self,
        name: &str,
        base: Option<char>,
        modifiers: crate::input::Modifiers,
        keypad: Option<(crate::input::KeypadKey, bool)>,
    ) -> Result<Vec<u8>, String> {
        use crate::input::{
            encode_kitty_disambiguated_key, encode_kitty_named_press, legacy_backspace_sequence,
            legacy_function_key_sequence, legacy_tab_sequence, xterm_encode_modify_other_keys, Key,
            KittyKey, Modifiers,
        };
        let flags = self.vt.protocol.keyboard_enhancement_flags();
        if flags != 0 && self.vt.protocol.keyboard_enhancement_limit().is_none() {
            return Err("Kitty keyboard flags are unsupported".into());
        }
        if let Some((key, num_locked)) = keypad {
            if let Some(sequence) = self.encode_keypad_override(name, modifiers, key, num_locked) {
                return Ok(sequence);
            }
        }
        let Modifiers {
            shift, alt, ctrl, ..
        } = modifiers;
        let key = Self::key_from_name(name)?;
        if flags != 0 {
            if let Some(bytes) = encode_kitty_named_press(key, modifiers, flags) {
                return Ok(bytes);
            }
            let kitty_key = match key {
                Key::Character(' ') => KittyKey::Space,
                Key::Character(ch) => KittyKey::Unicode(
                    base.filter(|ch| !ch.is_control())
                        .unwrap_or_else(|| ch.to_lowercase().next().unwrap_or(ch)),
                ),
                _ => KittyKey::Functional,
            };
            if let Some(bytes) = encode_kitty_disambiguated_key(kitty_key, modifiers, flags as u8) {
                return Ok(bytes);
            }
        }
        if let Some(sequence) =
            legacy_function_key_sequence(key, modifiers, self.vt.protocol.modes().contains(&1))
        {
            return Ok(self.c1_width.key_bytes(sequence.as_bytes()));
        }
        // Named controls have xterm-specific policies. Return includes Shift
        // at both levels; Tab keeps literal backtab except Ctrl+Shift at level 2.
        // Backspace keeps Ctrl-only byte toggling; Escape and shifted Backspace
        // report modifiers at level 2. Alt retains its existing policy below.
        let modify_other_keys = self.vt.protocol.hosted_modify_other_keys();
        let format_other_keys = u16::from(self.vt.protocol.xterm_format_other_keys() != 0);
        let named_control = match key {
            Key::Enter => Some('\r'),
            Key::Character(' ')
                if flags == 0
                    && shift
                    && !ctrl
                    && !alt
                    && !modifiers.super_key
                    && modify_other_keys >= 2 =>
            {
                Some(' ')
            }
            Key::Tab
                if !alt && !modifiers.super_key && ctrl && (!shift || modify_other_keys >= 2) =>
            {
                Some('\t')
            }
            Key::Escape if !alt && !modifiers.super_key && modify_other_keys >= 2 => Some('\x1b'),
            Key::Backspace if !alt && !modifiers.super_key && shift && modify_other_keys >= 2 => {
                legacy_backspace_sequence(self.vt.protocol.modes().contains(&67), ctrl)
                    .chars()
                    .next()
            }
            _ => None,
        };
        if modify_other_keys != 0 && named_control.is_some() {
            if let Some(sequence) = xterm_encode_modify_other_keys(
                key,
                modifiers,
                2,
                format_other_keys,
                false,
                named_control,
            ) {
                return Ok(self.c1_width.key_bytes(sequence.as_bytes()));
            }
        }
        // Frozen core helper includes Shift at level 2. This host receives
        // layout-resolved text, so follow Frost's committed-text policy: Shift
        // alone does not re-encode uppercase/punctuation. Ctrl/Alt retain Shift
        // in the modifier parameter. Function keys already used legacy CSI above.
        let legacy_named_control =
            !alt && !modifiers.super_key && matches!(key, Key::Backspace | Key::Escape);
        if (ctrl || alt) && !legacy_named_control {
            let text_character = match key {
                Key::Character(c) => Some(c),
                Key::Enter => Some('\r'),
                Key::Escape => Some('\x1b'),
                Key::Backspace => Some('\x7f'),
                Key::Tab => Some('\t'),
                _ => None,
            };
            // Level 1 reports otherwise-literal Ctrl combinations and '?';
            // the other control aliases retain their legacy sequences.
            let level = if modify_other_keys == 1
                && ctrl
                && matches!(key, Key::Character(c) if c == '?' || Self::legacy_ctrl_ascii(c).is_some_and(|byte| byte.is_ascii_graphic()))
            {
                2
            } else {
                modify_other_keys
            };
            if let Some(sequence) = xterm_encode_modify_other_keys(
                key,
                modifiers,
                level,
                format_other_keys,
                false,
                text_character,
            ) {
                return Ok(self.c1_width.key_bytes(sequence.as_bytes()));
            }
        }
        let mut bytes = match key {
            Key::Enter => {
                if self.vt.screen.line_feed_new_line {
                    b"\r\n".to_vec()
                } else {
                    vec![b'\r']
                }
            }
            Key::Escape if (!ctrl && !shift) || (!alt && !modifiers.super_key) => vec![0x1b],
            Key::Backspace if !shift || (!alt && !modifiers.super_key) => {
                legacy_backspace_sequence(self.vt.protocol.modes().contains(&67), ctrl)
                    .as_bytes()
                    .to_vec()
            }
            Key::Tab if !ctrl || (!alt && !modifiers.super_key) => {
                legacy_tab_sequence(shift).to_vec()
            }
            Key::Character(c) if ctrl => {
                vec![Self::legacy_ctrl_ascii(c).ok_or("unsupported Ctrl key")?]
            }
            Key::Character(c) => c.to_string().into_bytes(),
            _ => return Err("unsupported legacy modifier combination".into()),
        };
        if alt {
            bytes.insert(0, 0x1b);
        }
        Ok(bytes)
    }
    /// Encode the focus notification requested by DECSET 1004.
    pub fn encode_focus(&self, focused: bool) -> Option<&'static [u8]> {
        self.vt
            .protocol
            .modes()
            .contains(&1004)
            .then_some(match (self.c1_width, focused) {
                (C1Width::SevenBit, true) => b"\x1b[I",
                (C1Width::SevenBit, false) => b"\x1b[O",
                (C1Width::EightBit, true) => b"\x9bI",
                (C1Width::EightBit, false) => b"\x9bO",
            })
    }

    /// Effective pointer tracking and encoding from the current live modes.
    pub fn mouse_report_profile(&self) -> Option<crate::mouse::MouseReportProfile> {
        self.vt.protocol.modes().mouse_report_profile()
    }

    /// Let a frontend opt in before its first feed if it reports physical pixels.
    pub fn enable_pixel_mouse(&mut self) {
        self.vt.protocol.modes_mut().enable_pixel_mouse();
    }

    /// Physical width and height of the text area for the active pixel mode.
    pub fn mouse_pixel_extent(&self) -> Option<(u32, u32)> {
        let modes = self.vt.protocol.modes();
        if !modes.contains(&1016) || !modes.is_mouse_enabled() {
            return None;
        }
        let (height, width) = self.window_geometry()?.text_pixels();
        Some((width, height))
    }

    /// Wheel input is routed to unmodified cursor keys on the alternate
    /// screen only when tracking is off and the active keyboard encoder can
    /// admit those keys. Unsupported keyboard profiles never claim this route.
    pub fn alternate_scroll_active(&self) -> bool {
        self.vt.screen.use_alt_buffer
            && self.vt.protocol.modes().contains(&1007)
            && !self.vt.protocol.modes().is_mouse_enabled()
            && (self.vt.protocol.keyboard_enhancement_flags() == 0
                || self.vt.protocol.keyboard_enhancement_limit().is_some())
    }

    fn alternate_scroll_profile(&self) -> Option<(bool, u16)> {
        self.alternate_scroll_active().then(|| {
            (
                self.vt.protocol.modes().contains(&1),
                self.vt.protocol.keyboard_enhancement_flags(),
            )
        })
    }

    /// Identity of the current pointer negotiation and active screen.
    /// A round trip inside one output batch still retires old gestures.
    pub fn mouse_report_generation(&self) -> u64 {
        self.mouse_report_generation
    }

    fn retire_mouse_reports(&mut self) {
        self.mouse_report_generation = self.mouse_report_generation.saturating_add(1);
    }

    pub fn encode_mouse(
        &self,
        input: MouseInput,
        column: usize,
        row: usize,
        modifiers: u8,
    ) -> Option<Vec<u8>> {
        self.encode_mouse_at(input, MousePosition::Cell { column, row }, modifiers)
    }

    /// Encode a pointer report from zero-based cell and optional pixel positions.
    /// Pixel mode requires an actual position in the measured text area.
    #[inline]
    pub fn encode_mouse_with_pixels(
        &self,
        input: MouseInput,
        column: usize,
        row: usize,
        modifiers: u8,
        pixels: Option<(u32, u32)>,
    ) -> Option<Vec<u8>> {
        if column >= self.vt.screen.grid.cols() || row >= self.vt.screen.grid.rows() {
            return None;
        }
        let modes = self.vt.protocol.modes();
        let position = if modes.contains(&1016) && modes.is_mouse_enabled() {
            let (x, y) = pixels?;
            MousePosition::Pixel { x, y }
        } else {
            MousePosition::Cell { column, row }
        };
        self.encode_mouse_at(input, position, modifiers)
    }

    /// Encode an event in the active mouse protocol's coordinate space.
    #[inline]
    pub fn encode_mouse_at(
        &self,
        input: MouseInput,
        position: MousePosition,
        modifiers: u8,
    ) -> Option<Vec<u8>> {
        let modes = self.vt.protocol.modes();
        let (column, row) = match position {
            MousePosition::Cell { column, row } => {
                let grid = &self.vt.screen.grid;
                if (modes.contains(&1016) && modes.is_mouse_enabled())
                    || column >= grid.cols()
                    || row >= grid.rows()
                {
                    return None;
                }
                (column, row)
            }
            MousePosition::Pixel { x, y } => {
                let (width, height) = self.mouse_pixel_extent()?;
                if x >= width || y >= height {
                    return None;
                }
                (x as usize, y as usize)
            }
        };
        let modifiers = modifiers & 0x1c;
        let mut report = match input {
            MouseInput::Press(button) => {
                modes.get_mouse_report_with_c1(self.c1_width, button | modifiers, column, row)
            }
            MouseInput::Release(button) => modes.get_mouse_release_report_with_c1(
                self.c1_width,
                button | modifiers,
                column,
                row,
            ),
            MouseInput::Motion(button) => {
                let code = button.unwrap_or(3) | modifiers | 32;
                modes
                    .should_report_mouse_motion(button.is_some())
                    .then(|| modes.get_mouse_report_with_c1(self.c1_width, code, column, row))
                    .flatten()
            }
            MouseInput::WheelUp
            | MouseInput::WheelDown
            | MouseInput::WheelLeft
            | MouseInput::WheelRight => {
                let up = input == MouseInput::WheelUp;
                if matches!(input, MouseInput::WheelUp | MouseInput::WheelDown)
                    && self.alternate_scroll_active()
                {
                    return self
                        .encode_key(
                            if up { "ArrowUp" } else { "ArrowDown" },
                            false,
                            false,
                            false,
                        )
                        .ok();
                }
                modes.get_mouse_report_with_c1(
                    self.c1_width,
                    (match input {
                        MouseInput::WheelUp => 64,
                        MouseInput::WheelDown => 65,
                        MouseInput::WheelLeft => 66,
                        MouseInput::WheelRight => 67,
                        _ => unreachable!(),
                    }) | modifiers,
                    column,
                    row,
                )
            }
        }?;
        if (column >= 223 || row >= 223)
            && modes
                .mouse_report_profile()
                .is_some_and(|profile| profile.encoding == crate::mouse::MouseEncoding::Legacy)
        {
            // Classic xterm uses a NUL per unrepresentable axis, rather than
            // aliasing an outlying click to its last representable cell.
            let end = report.len();
            if column >= 223 {
                report[end - 2] = 0;
            }
            if row >= 223 {
                report[end - 1] = 0;
            }
        }
        Some(report)
    }

    /// Preserve a complete IME commit as UTF-8. The host pairs key and IME
    /// delivery so each committed string reaches the PTY exactly once.
    pub fn encode_text(&self, text: &str) -> Result<Vec<u8>, String> {
        if text.len() > MAX_INPUT_BYTES {
            return Err("committed text byte limit".into());
        }
        if text.chars().any(char::is_control) {
            return Err("committed text contains control characters".into());
        }
        if text.is_empty() {
            return Ok(Vec::new());
        }
        if self.vt.protocol.keyboard_enhancement_flags() != 0
            && self.vt.protocol.keyboard_enhancement_limit().is_none()
        {
            return Err("IME committed text with Kitty keyboard flags is unsupported".into());
        }
        Ok(text.as_bytes().to_vec())
    }
    /// Wire-size bound includes bracket markers. CRLF/CR/LF become CR. All
    /// other controls except TAB are rejected, including ESC and C1 controls.
    /// In unbracketed mode CR may execute shell lines: host must obtain paste intent.
    pub fn encode_paste(&self, text: &str) -> Result<Vec<u8>, String> {
        self.encode_paste_bounded(text, self.bracketed_paste_framing(), MAX_INPUT_BYTES)
    }

    pub fn bracketed_paste_active(&self) -> bool {
        self.vt.protocol.modes().contains(&2004)
    }

    /// Wire framing at admission. Keep it with a queued paste so a later
    /// control-width change cannot change repair of its partial markers.
    pub fn bracketed_paste_framing(&self) -> Option<BracketedPasteFraming> {
        self.bracketed_paste_active()
            .then_some(match self.c1_width {
                C1Width::SevenBit => BracketedPasteFraming::SevenBit,
                C1Width::EightBit => BracketedPasteFraming::EightBit,
            })
    }

    /// The native clipboard shortcut preserves an explicit Enter in a shell
    /// that does not request bracketed paste.
    pub fn encode_native_paste(&self, text: &str) -> Result<Vec<u8>, String> {
        if let Some(framing) = self.bracketed_paste_framing() {
            return self.encode_paste_bounded(text, Some(framing), MAX_STREAMED_PASTE_BYTES);
        }
        Self::encode_native_paste_first_line(text)
    }

    #[inline(never)]
    fn encode_native_paste_first_line(text: &str) -> Result<Vec<u8>, String> {
        if text.len() > MAX_INPUT_BYTES {
            return Err("paste byte limit".into());
        }
        let mut first_line_end = text.len();
        for (offset, character) in text.char_indices() {
            match character {
                '\r' | '\n' => first_line_end = first_line_end.min(offset),
                character if character != '\t' && character.is_control() => {
                    return Err("paste contains control characters".into());
                }
                _ => {}
            }
        }
        // The later lines still need validation but are never sent.
        Ok(text.as_bytes()[..first_line_end].to_vec())
    }

    #[inline(always)]
    fn encode_paste_bounded(
        &self,
        text: &str,
        framing: Option<BracketedPasteFraming>,
        byte_limit: usize,
    ) -> Result<Vec<u8>, String> {
        if text.len() > byte_limit {
            return Err("paste byte limit".into());
        }
        let overhead = framing.map_or(0, |markers| {
            markers.opening().len() + markers.closing().len()
        });
        let mut bytes = Vec::with_capacity(text.len() + overhead);
        if let Some(markers) = framing {
            bytes.extend_from_slice(markers.opening());
        }
        let input = text.as_bytes();
        let mut start = 0;
        for (position, character) in text.char_indices() {
            if matches!(character, '\r' | '\n') {
                bytes.extend_from_slice(&input[start..position]);
                if character == '\r' || position == 0 || input[position - 1] != b'\r' {
                    bytes.push(b'\r');
                }
                start = position + 1;
            } else if character != '\t' && character.is_control() {
                return Err("paste contains control characters".into());
            }
        }
        bytes.extend_from_slice(&input[start..]);
        if let Some(markers) = framing {
            bytes.extend_from_slice(markers.closing());
        }
        if bytes.len() > byte_limit {
            return Err("encoded paste byte limit".into());
        }
        Ok(bytes)
    }
    /// Number of explicit negative capability replies, not supported features.
    pub fn negative_query_replies(&self) -> u64 {
        self.negative_query_replies
    }
    pub fn unsupported_count(&self) -> u64 {
        self.unsupported
    }
    /// Up to 16 unique structural identifiers; never stores printable output,
    /// OSC/DCS payloads, clipboard content, or full raw escape sequences.
    pub fn unsupported_events(&self) -> &[String] {
        &self.unsupported_events
    }
    fn record_unsupported_event(&mut self, event: &Event<'_>) {
        if self.unsupported_events.len() >= 16 {
            return;
        }
        let label = match event {
            Event::Csi {
                private_prefix,
                intermediates,
                final_byte,
                params,
                ..
            } => format!(
                "CSI prefix={private_prefix:?} intermediate={:?} final={final_byte} params={:?}",
                &intermediates[..intermediates.len().min(2)],
                &params[..params.len().min(4)]
            ),
            Event::Escape {
                intermediates,
                final_byte,
            } => format!(
                "ESC intermediate={:?} final={final_byte}",
                &intermediates[..intermediates.len().min(2)]
            ),
            Event::Control(byte) => format!("control={byte}"),
            Event::String {
                kind: StringKind::Dcs,
                payload,
                ..
            } => {
                if payload.starts_with(b"+q") {
                    "DCS XTGETTCAP".into()
                } else if payload.starts_with(b"$q") {
                    "DCS DECRQSS".into()
                } else {
                    if payload.as_ref() == b"zz" {
                        "DCS Vim compatibility probe".into()
                    } else {
                        "DCS unknown".into()
                    }
                }
            }
            Event::String { kind, .. } => format!("string={kind:?}"),
            Event::RejectApc { .. } => "rejected APC".into(),
            Event::Print(_) => "zero-width scalar / grapheme composition unsupported".into(),
            _ => "other unsupported event".into(),
        };
        if !self.unsupported_events.contains(&label) {
            self.unsupported_events.push(label);
        }
    }
    fn unsupported(&mut self) {
        self.unsupported = self.unsupported.saturating_add(1);
    }
    fn capture_history(&mut self, effect: Option<RegionMutation>) {
        if let Some(effect) = effect {
            if !self.vt.screen.use_alt_buffer
                && effect.direction == RegionDirection::Up
                && effect.top == 0
            {
                for removed in effect.removed {
                    if let Some(line) = removed.captured {
                        self.append_history(line);
                    }
                }
            }
        }
    }

    fn append_history(&mut self, line: ScrollbackLine) {
        if self.history_row_limit == 0 {
            return;
        }
        if let Ok(cache) = self.retained_layout.get_mut() {
            cache.retire_for_output();
        }
        let row_id = line.raw_row_id();
        let retained = self
            .history
            .retain_latest_line(line, self.history_row_limit);
        if let Some(sources) = &mut self.row_sources {
            if retained {
                sources.appended(row_id, self.history_end);
            }
            sources.trim_to(self.history.len());
        }
        self.history_end = self
            .history_end
            .checked_add(1)
            .expect("terminal history row identity exhausted");
    }
    fn archive_vte_display(&mut self) {
        let Some(initial) = self.vte_initial_history_end else {
            return;
        };
        let screen = &self.vt.screen;
        if self.history_row_limit == 0 || screen.use_alt_buffer {
            return;
        }
        let grid = &screen.grid;
        // ED2 clears the entire primary display even with partial margins.
        let full_region = screen.scroll_region_top == 0
            && screen.scroll_region_bottom + 1 == grid.rows()
            && !screen.has_partial_horizontal_margins();
        // VTE materializes the first screen lazily. Once it scrolls or is
        // cleared, ED2 moves a full screen into the ring, including blanks.
        let rows = if self.history_end == initial && full_region {
            (1..grid.rows())
                .rev()
                .find(|&row| (0..grid.visible_cell_end(row)).any(|col| grid.cell_drawn(row, col)))
                .unwrap_or(0)
                + 1
        } else {
            grid.rows()
        };
        self.archive_top_rows(rows);
    }

    fn archive_top_rows(&mut self, count: usize) {
        if let Ok(cache) = self.retained_layout.get_mut() {
            cache.retire_for_output();
        }
        let start = self.history_end;
        self.history_end = start
            .checked_add(count as u64)
            .expect("terminal history row identity exhausted");
        for row in 0..count {
            let plain = if self.primary_resize == PrimaryResize::PhysicalWithHistoryBackfill {
                None
            } else {
                self.vt.screen.grid.plain_archive(row)
            };
            let retained = if let Some(plain) = plain {
                self.history.retain_plain(self.history_row_limit, plain)
            } else {
                let line = self.vt.screen.capture_archive_row(row, true);
                self.history
                    .retain_latest_line(line, self.history_row_limit)
            };
            if let Some(sources) = &mut self.row_sources {
                if retained {
                    sources.appended(self.vt.screen.grid.row_id(row), start + row as u64);
                }
                sources.trim_to(self.history.len());
            }
        }
    }

    fn history_admitted(&self) -> bool {
        // Inline TUIs can reserve bottom rows for their editor while committed
        // output scrolls off the top of the primary screen.
        self.history_row_limit != 0
            && !self.vt.screen.use_alt_buffer
            && self.vt.screen.scroll_region_top == 0
            && !self.vt.screen.has_partial_horizontal_margins()
    }
    fn motion(&mut self, m: VerticalMotion) {
        let capture = self.history_admitted();
        let captured = self
            .vt
            .screen
            .hosted_vertical_motion(m, capture, || RowSources::allocate(&mut self.row_sources));
        if let Some(line) = captured {
            self.append_history(line);
        }
    }

    fn scroll_rows(&mut self, direction: RegionDirection, count: usize) {
        let top = self.vt.screen.scroll_region_top;
        let bottom = self.vt.screen.scroll_region_bottom;
        let count = count.min(bottom - top + 1);
        let capture = direction == RegionDirection::Up
            && bottom + 1 == self.vt.screen.grid.rows()
            && self.history_admitted();
        let mut incoming = Vec::new();
        if direction == RegionDirection::Down
            && count > 1
            && self.row_sources.is_some()
            && !self.vt.screen.has_partial_horizontal_margins()
        {
            // Repeated downward motion inserts at the top. The first ID
            // allocated finishes at the bottom of the new rows.
            incoming.extend((0..count).map(|_| RowSources::allocate(&mut self.row_sources)));
        }
        let effect = self
            .vt
            .screen
            .scroll_rows(direction, top..=bottom, count, capture, || {
                incoming
                    .pop()
                    .unwrap_or_else(|| RowSources::allocate(&mut self.row_sources))
            });
        self.capture_history(effect);
    }
    pub fn history_rows(&self) -> usize {
        if self.vt.screen.use_alt_buffer {
            0
        } else {
            self.history.len()
        }
    }

    /// Apply the frontend's existing scrollback preference. Physical history
    /// remains constrained by the shared byte budget.
    pub fn set_history_row_limit(&mut self, rows: usize) {
        if self.history_row_limit == rows {
            return;
        }
        self.history_row_limit = rows;
        self.vt
            .screen
            .grid
            .track_archive_content_ends(rows != 0, false);
        self.vt
            .screen
            .alt_grid
            .track_archive_content_ends(rows != 0, false);
        self.trim_history();
        if self.history.capacity() > rows {
            self.history.shrink_to_fit();
        }
    }

    fn trim_history(&mut self) {
        if self.history.len() > self.history_row_limit {
            self.history_hints.clear();
            self.discard_history_viewport();
        }
        self.history.trim_oldest(self.history_row_limit);
        if let Some(sources) = &mut self.row_sources {
            sources.trim_to(self.history.len());
        }
    }

    fn discard_history_viewport(&mut self) {
        if let Ok(cache) = self.retained_layout.get_mut() {
            cache.release_retained();
        }
    }

    pub(crate) fn history_hints(&self) -> &crate::history_search::WindowHints {
        &self.history_hints
    }

    pub(crate) fn lineage(&self) -> Option<NonZeroU64> {
        self.lineage
    }

    fn clear_history(&mut self) {
        self.history_hints.clear();
        self.discard_history_viewport();
        self.history.clear();
        self.clear_transcript_archive();
    }

    /// Approximate bytes charged by retained primary history, including when
    /// the alternate screen is active. Immutable pages have their own bounds.
    pub fn history_retained_bytes(&self) -> usize {
        self.history.retained_bytes()
    }
    /// Absolute coordinates of retained physical history rows, oldest first.
    /// Appending advances the exclusive end. Eviction and explicit history
    /// erasure advance the start, so a saved primary-row anchor cannot name
    /// a different row. Opt-in history backfill also retires the old coordinates.
    /// Alternate screen exposes an empty range at the same end.
    pub fn history_extent(&self) -> std::ops::Range<u64> {
        self.history_end - self.history_rows() as u64..self.history_end
    }

    /// The revision a raw [`Self::history_page`] would carry, without decoding
    /// rows or building copy text. A theme or palette change can advance it
    /// even when the retained text stays the same.
    ///
    /// When reusing a painted page, also check the terminal instance, the
    /// [`Self::history_extent`], the requested range and the rendering options.
    /// Lowering the history limit can evict rows without changing this value.
    pub fn history_paint_revision(&self) -> u64 {
        self.revision
    }

    /// Bits identify live rows whose final physical cell was skipped when a
    /// wide glyph wrapped early. Read alongside the matching paint frame.
    pub fn live_margin_gaps(&self) -> u128 {
        self.live_wrap_provenance().synthetic_gaps
    }

    fn live_wrap_provenance(&self) -> WrapProvenance {
        let grid = &self.vt.screen.grid;
        let mut provenance = WrapProvenance::default();
        // Legacy wrap flags are public and can change independently of
        // paint revisions. Check the compact flag vector on every capture.
        if !grid.row_wrapped.contains(&true) {
            return provenance;
        }
        for (row, &wrapped) in grid.row_wrapped.iter().take(grid.rows()).enumerate() {
            if !wrapped {
                continue;
            }
            match grid.wrapped_boundary(row) {
                WrapMargin::SyntheticGap => provenance.synthetic_gaps |= 1 << row,
                WrapMargin::Resized => provenance.resized_boundaries |= 1 << row,
                WrapMargin::Unknown | WrapMargin::WrittenSpace => {}
            }
        }
        provenance
    }

    /// Newest-relative history pagination, oldest-to-newest within each page.
    /// Historical widths are retained across resize; there is no history reflow.
    /// Transferred primary rows retain their original width. The alternate
    /// screen exposes no history.
    pub fn history_page(&self, offset: usize, limit: usize) -> Result<HistoryPage, String> {
        self.read_history_page(offset, limit, None)
            .map(|page| page.expect("unbounded capture returns a page"))
    }

    /// Capture raw history within a caller's copy-text byte budget.
    /// An oversized page returns `None` so the caller can try fewer rows.
    pub fn history_page_with_text_limit(
        &self,
        offset: usize,
        limit: usize,
        text_limit: usize,
    ) -> Result<Option<HistoryPage>, String> {
        self.read_history_page(offset, limit, Some(text_limit))
    }

    fn read_history_page(
        &self,
        offset: usize,
        limit: usize,
        text_limit: Option<usize>,
    ) -> Result<Option<HistoryPage>, String> {
        let total_rows = self.history_rows();
        if limit == 0 || limit > MAX_ROWS || offset > self.history_row_limit {
            return Err("history page out of bounds".into());
        }
        let offset = offset.min(total_rows);
        let end = total_rows - offset;
        let start = end.saturating_sub(limit);
        // Hard lines have exactly the same trim rules as retained export.
        // Wrapped pages still need the selection path for cross-row padding
        // and a possible soft wrap at the final page boundary.
        let text = if self.history.range(start..end).any(|line| line.is_wrapped) {
            HistoryPageText::Include(text_limit)
        } else {
            let mut joined = String::new();
            let mut scratch = String::new();
            for (index, line) in self.history.range(start..end).enumerate() {
                let (body, _) = history_view::format_archive_row(line, &mut scratch);
                let len = joined.len() + usize::from(index != 0) + body.len();
                if len > MAX_COPY_BYTES {
                    return Err("selection byte limit".into());
                }
                if text_limit.is_some_and(|limit| len > limit) {
                    return Ok(None);
                }
                if index != 0 {
                    joined.push('\n');
                }
                joined.push_str(body);
            }
            HistoryPageText::Ready(joined)
        };
        let mut decoded = Vec::new();
        // Repeated output can share cells without sharing per-line text
        // metadata. Look ahead within this page only, retaining no cache.
        let mut repeated = None;
        let rows = (start..end)
            .map(|index| {
                let line = &self.history[index];
                let row = match repeated.take() {
                    Some(cells) => HistoryCopyRow::from_cells(line, cells),
                    None => HistoryCopyRow::from_line(line, &mut decoded),
                };
                if index + 1 < end && line.same_cell_payload(&self.history[index + 1]) {
                    repeated = Some(Arc::clone(&row.row.cells));
                }
                row
            })
            .collect();
        self.make_history_page::<true>(offset, total_rows, rows, false, text)
    }

    fn make_history_page<const RAW_ROWS: bool>(
        &self,
        offset: usize,
        total_rows: usize,
        rows: Arc<[HistoryCopyRow]>,
        cached_links: bool,
        text: HistoryPageText,
    ) -> Result<Option<HistoryPage>, String> {
        let (text, text_preassembled) = match text {
            HistoryPageText::Include(limit) => {
                let Some(text) = extract_selection_bounded::<true, true, RAW_ROWS>(
                    &rows,
                    (0, 0),
                    (rows.len(), 0),
                    false,
                    None,
                    limit,
                )?
                else {
                    return Ok(None);
                };
                (text, true)
            }
            HistoryPageText::Ready(text) => (text, true),
            HistoryPageText::Omit | HistoryPageText::Canvas => (String::new(), false),
        };
        let hyperlinks = self.hyperlinks.as_ref().and_then(|(_, table)| {
            if cached_links {
                table.snapshot(
                    rows.iter()
                        .filter_map(|row| row.hyperlink_ids.as_deref())
                        .flatten()
                        .copied(),
                )
            } else {
                table.snapshot(
                    rows.iter()
                        .flat_map(|row| row.row.cells.iter().map(|cell| cell.hyperlink_id)),
                )
            }
        });
        Ok(Some(HistoryPage {
            revision: self.revision,
            offset,
            total_rows,
            row_count: rows.len(),
            text,
            raw_rows: RAW_ROWS,
            text_preassembled,
            uncertain_reference_rows: u128::MAX,
            reference_start_complete: false,
            reverse_video: self.vt.protocol.modes().contains(&5),
            hyperlinks,
            paint_colors: self.colors.clone(),
            rows,
        }))
    }

    /// Opt in before launching a shell with compatible OSC 133 integration.
    pub fn observe_command_blocks(&mut self) {
        self.command_blocks
            .get_or_insert_with(CommandBlocks::default);
    }

    /// Completed records for this exact PTY incarnation. None means the
    /// shell was launched without observation.
    pub fn completed_command_blocks(&self) -> Option<&VecDeque<CommandBlock>> {
        self.command_blocks.as_ref().map(CommandBlocks::completed)
    }

    /// The integrated shell has reported its primary-screen input prompt.
    pub fn command_prompt_ready(&self) -> bool {
        !self.vt.screen.use_alt_buffer
            && self
                .command_blocks
                .as_ref()
                .is_some_and(CommandBlocks::prompt_ready)
    }

    /// Identifies a single ready prompt in this PTY incarnation. A submitted
    /// line, reset, or alternate screen invalidates the current generation.
    pub fn command_prompt_generation(&self) -> Option<u64> {
        if self.alternate_screen_active() {
            return None;
        }
        self.command_blocks.as_ref()?.prompt_generation()
    }

    /// A command with a usable start marker is still in progress.
    pub fn command_running(&self) -> bool {
        self.command_blocks
            .as_ref()
            .is_some_and(CommandBlocks::command_running)
    }

    /// Latest Codex activity hint for this specific alternate screen.
    pub fn codex_state(&self) -> Option<crate::osc::CodexState> {
        self.codex_state
    }

    pub fn alternate_screen_active(&self) -> bool {
        self.vt.screen.use_alt_buffer
    }

    /// A submitted line can start a foreground command before its PTY markers arrive.
    pub fn observe_prompt_input(&mut self, bytes: &[u8]) {
        if let Some(blocks) = &mut self.command_blocks {
            if bytes.iter().any(|b| matches!(b, 3 | 4 | 10 | 13 | 26)) {
                blocks.input_submitted();
            }
        }
    }

    fn extend_grapheme(&mut self, ch: char, translated: char) -> bool {
        let Some(input) = &mut self.graphemes else {
            return false;
        };
        let Some(mut anchor) = input.active else {
            return false;
        };
        let Some(base) = self.vt.screen.last_printed_char else {
            return false;
        };
        if base.is_ascii() && ch.is_ascii() {
            return false;
        }
        let mut buf = [0; MAX_CLUSTER_BYTES + 4];
        let extension = input.extension(&self.vt.screen.grid, anchor, base, translated, &mut buf);
        let Some(cluster) = extension else {
            return false;
        };
        if cluster.len() > MAX_CLUSTER_BYTES {
            // Keeping the old ZWJ as context would also swallow subsequent emoji.
            if graphemes::can_restart_cluster(translated) {
                return false;
            }
            self.unsupported();
            return true;
        }
        // A full row's annotation budget can block even a short join.
        // Decide before changing the provisional placement or wrap history.
        if self
            .vt
            .screen
            .grid
            .row_annotations(anchor.row)
            .is_some_and(|line| !line.can_store(anchor.col, cluster.len()))
            && graphemes::can_restart_cluster(translated)
        {
            return false;
        }
        let mut logical_width = input
            .last_cluster
            .as_ref()
            .map_or(anchor.width, |last| last.width);
        if anchor.width == 1 && graphemes::widens_cluster(cluster) {
            if input.provisional.is_some() {
                let Some(wide) = self.replace_provisional_print(anchor, base, 2, cluster.len())
                else {
                    self.unsupported();
                    return true;
                };
                anchor = wide;
            }
            logical_width = 2;
        } else if anchor.width == 2 && graphemes::has_narrow_text_presentation(cluster) {
            if let Some(narrow) = self.replace_provisional_print(anchor, base, 1, cluster.len()) {
                anchor = narrow;
                logical_width = 1;
            }
        }
        let input = self.graphemes.as_mut().expect("active grapheme");
        if let Some(stored) =
            self.vt
                .screen
                .grid
                .set_cluster_text_with(anchor.row, anchor.col, cluster.len(), || {
                    input.cache.share_text(cluster).into()
                })
        {
            input.last_cluster = Some(RetainedGrapheme {
                text: stored,
                width: logical_width,
                attached: true,
            });
        } else {
            self.unsupported();
        }
        true
    }

    fn replace_provisional_print(
        &mut self,
        anchor: GraphicPosition,
        graphic: char,
        width: usize,
        bytes: usize,
    ) -> Option<GraphicPosition> {
        let input = self.graphemes.as_mut()?;
        let checkpoint = input.provisional.as_ref()?;
        let columns = self.vt.screen.write_columns_for(checkpoint.col);
        let cols = columns.end;
        if width > columns.len() {
            return None;
        }
        let wrap = self.vt.protocol.modes().contains(&7);
        let (row, col, cleared) = if checkpoint.col + width <= cols {
            (checkpoint.row, checkpoint.col, false)
        } else if wrap {
            // A preflight wrap here is growth from a provisional narrow
            // print, so the live row is still the original departure row.
            debug_assert_eq!(self.vt.screen.cursor_row, checkpoint.row);
            let (row, cleared) = self.vt.screen.wrap_target();
            (row, self.vt.screen.horizontal_margins().start, cleared)
        } else {
            (checkpoint.row, cols - width, false)
        };
        if !cleared {
            let line = self.vt.screen.grid.row_annotations(row).map(Arc::as_ref);
            let displaced = if self.vt.screen.insert_mode {
                cols - width..cols
            } else {
                col..col + width
            };
            let can_store = if row == anchor.row {
                checkpoint
                    .footprint
                    .can_store_after_restoring(line, displaced, bytes)
            } else {
                line.is_none_or(|line| line.can_store_after_displacing(displaced, bytes))
            };
            if !can_store {
                return None;
            }
        }

        let checkpoint = input.provisional.take()?;
        self.vt
            .screen
            .grid
            .restore_print(anchor.row, checkpoint.footprint);
        if let Some(departure) = checkpoint.departure {
            self.vt.screen.grid.restore_wrap(departure);
        }
        self.vt.screen.cursor_row = checkpoint.row;
        self.vt.screen.cursor_col = checkpoint.col;
        self.vt.screen.pending_wrap = false;
        self.write_graphic_with_nonfit_policy(graphic, width, true);
        let placed = self.graphemes.as_ref()?.active?;
        debug_assert_eq!((placed.row, placed.col), (row, col));
        Some(placed)
    }

    // Report whether this scalar started a new graphic.
    fn print(&mut self, ch: char) -> bool {
        let translated = self.vt.screen.translate_graphic(ch);
        if self.extend_grapheme(ch, translated) {
            return false;
        }
        let width = ch.width().unwrap_or(0);
        if width == 0 && self.attach_codepoint_suffix(translated) {
            return false;
        }
        let printed = self.print_cell_at_width(ch, translated, width);
        self.vt.parser.set_repeat_source(printed);
        printed
    }

    fn print_ascii(&mut self, bytes: &[u8]) {
        if bytes.len() < 4 || self.vt.screen.insert_mode {
            if !bytes.is_empty()
                && !self.vt.screen.insert_mode
                && self.try_print_ascii_row::<false>(bytes)
            {
                return;
            }
            for &byte in bytes {
                self.print(char::from(byte));
            }
            return;
        }

        if self.try_print_ascii_row::<false>(bytes) {
            return;
        }

        if bytes.len() > self.vt.screen.grid.cols() && self.try_scroll_ascii_run(bytes) {
            return;
        }

        let (&first, tail) = bytes.split_first().expect("nonempty ASCII run");
        if !self.print(char::from(first)) {
            for &byte in tail {
                self.print(char::from(byte));
            }
            return;
        }

        // Supported printable-byte mappings produce separate single-column
        // graphics. The first scalar consumes a pending single shift, and
        // the last scalar owns any following grapheme extension.
        let (&last, mut middle) = tail.split_last().expect("ASCII run has a tail");
        let autowrap = self.vt.protocol.modes().contains(&7);
        let mapped = !self.vt.screen.ascii_graphics();
        while !middle.is_empty() {
            let step = if mapped {
                self.vt.screen.step_mapped_ascii_write(middle, autowrap)
            } else {
                self.vt.screen.step_ascii_write(middle, autowrap)
            };
            match step {
                AsciiWriteStep::NeedsWrap => {
                    self.motion(VerticalMotion::Wrap);
                    if !mapped && middle.len() >= 2 * self.vt.screen.grid.cols() {
                        let n = self.scroll_continuous_ascii(middle);
                        middle = &middle[n..];
                    }
                }
                AsciiWriteStep::Written { consumed, mutation } => {
                    self.apply_written_underline(mutation);
                    middle = &middle[consumed..];
                }
                AsciiWriteStep::Stopped => break,
            }
        }
        self.finish_grapheme();
        for &byte in middle {
            self.print(char::from(byte));
        }
        self.print(char::from(last));
    }

    #[inline(never)]
    fn try_print_ascii_repaint(&mut self, bytes: &[u8]) -> bool {
        self.try_print_ascii_row::<true>(bytes)
    }

    // Batch a single row when neither end of the run needs scalar handling.
    fn try_print_ascii_row<const REPAINT: bool>(&mut self, bytes: &[u8]) -> bool {
        let screen = &self.vt.screen;
        let limit = screen.write_column_limit();
        let start = screen.cursor_col;
        let end = start + bytes.len();
        if screen.pending_wrap
            || end > limit
            || !screen.ascii_graphics()
            || screen.single_shift_pending()
        {
            return false;
        }
        let last = *bytes.last().expect("nonempty ASCII run");
        if let Some(input) = &self.graphemes {
            if graphemes::ascii_may_grow(last)
                || (input.active.is_some()
                    && !screen.last_printed_char.is_some_and(|ch| ch.is_ascii())
                    && self.ascii_extends_active(bytes[0]))
            {
                return false;
            }
        }

        let screen = &mut self.vt.screen;
        let row = screen.cursor_row;
        screen.write_hosted_ascii_in_row::<REPAINT>(bytes, limit);
        screen.last_printed_char = Some(char::from(last));
        if let Some(input) = &mut self.graphemes {
            input.active = Some(GraphicPosition {
                row,
                col: end - 1,
                width: 1,
            });
            input.clear_provisional();
            input.clear_last_cluster();
        }
        self.apply_row_underline(row, start..end);
        self.vt.parser.set_repeat_source(true);
        true
    }

    #[cold]
    #[inline(never)]
    fn ascii_extends_active(&mut self, byte: u8) -> bool {
        let Some(base) = self.vt.screen.last_printed_char else {
            return true;
        };
        let input = self.graphemes.as_mut().expect("enabled grapheme mode");
        let anchor = input.active.expect("active grapheme");
        // An ASCII graphic can join a previous Prepend scalar. Keep the
        // complete left context when the preceding graphic has an annotation.
        let mut buf = [0; MAX_CLUSTER_BYTES + 4];
        input
            .extension(
                &self.vt.screen.grid,
                anchor,
                base,
                char::from(byte),
                &mut buf,
            )
            .is_some()
    }

    // When mode 2027 is available but reset, a zero-width codepoint
    // decorates an existing cell without changing its width or REP source.
    #[cold]
    #[inline(never)]
    fn attach_codepoint_suffix(&mut self, ch: char) -> bool {
        if self
            .vt
            .protocol
            .grapheme_cluster_mode
            .is_none_or(|mode| mode.enabled)
        {
            return false;
        }
        let screen = &self.vt.screen;
        let row = screen.cursor_row;
        let left = usize::from(!(screen.pending_wrap && self.vt.protocol.modes().contains(&7)));
        let Some(mut col) = screen.physical_cursor_column().checked_sub(left) else {
            return true;
        };
        if screen.grid.get(row, col).flags.wide_continuation() {
            let Some(lead) = col.checked_sub(1) else {
                return true;
            };
            col = lead;
        }
        let cell = screen.grid.get(row, col);
        if !screen.grid.cell_drawn(row, col)
            || cell.character == '\0'
            || (matches!(ch, '\u{fe0e}' | '\u{fe0f}')
                && !graphemes::is_emoji_pictograph(cell.character))
        {
            return true;
        }
        let mut base = [0; 4];
        let previous = screen
            .grid
            .cluster_text(row, col)
            .unwrap_or_else(|| cell.character.encode_utf8(&mut base));
        let len = previous.len() + ch.len_utf8();
        if len > MAX_CLUSTER_BYTES {
            self.unsupported();
            return true;
        }
        let mut buffer = [0; MAX_CLUSTER_BYTES];
        buffer[..previous.len()].copy_from_slice(previous.as_bytes());
        ch.encode_utf8(&mut buffer[previous.len()..len]);
        let text = std::str::from_utf8(&buffer[..len]).expect("existing cell text and scalar");
        if self
            .vt
            .screen
            .grid
            .set_cluster_text_with(row, col, len, || {
                ClusterText::short(text).unwrap_or_else(|| Arc::<str>::from(text).into())
            })
            .is_none()
        {
            self.unsupported();
        }
        true
    }

    fn print_cell(&mut self, ch: char, translated: char) -> bool {
        self.print_cell_at_width(ch, translated, ch.width().unwrap_or(0))
    }

    fn print_cell_at_width(&mut self, ch: char, translated: char, width: usize) -> bool {
        if width == 0 || width > 2 {
            self.finish_grapheme();
            self.record_unsupported_event(&Event::Print(ch));
            self.unsupported();
            return false;
        }
        self.write_graphic(translated, width);
        true
    }

    fn write_graphic(&mut self, translated: char, width: usize) {
        self.write_graphic_with_nonfit_policy(translated, width, false);
    }

    #[inline(never)]
    fn write_fixed_graphic(&mut self, ch: char, width: usize) {
        let screen = &mut self.vt.screen;
        let limit = screen.write_column_limit();
        if screen.pending_wrap || screen.cursor_col.saturating_add(width) > limit {
            self.write_graphic(ch, width);
        } else if screen.insert_mode {
            let wrap = self.vt.protocol.modes().contains(&7);
            screen.hosted_cir_column = None;
            self.commit_graphic(ch, width, wrap, None);
        } else {
            let (row, printed) = screen.write_hosted_fitting_graphic(ch, width, limit);
            self.remember_graphic(ch, width, row, printed, None);
        }
    }

    // Complete non-ASCII scalars from the Hosted UTF-8 span do not use GL
    // translation. A stable natural width needs no provisional checkpoint.
    fn print_new_utf8_graphic(&mut self, ch: char) -> bool {
        let (width, can_change) = self.graphemes.as_mut().map_or_else(
            || (ch.width().unwrap_or(0), false),
            |input| input.cache.scalars.natural_layout(ch),
        );
        let printed = if matches!(width, 1 | 2) && !can_change {
            self.write_fixed_graphic(ch, width);
            true
        } else if width == 0 && self.attach_codepoint_suffix(ch) {
            return false;
        } else {
            self.print_cell_at_width(ch, ch, width)
        };
        self.vt.parser.set_repeat_source(printed);
        printed
    }

    fn write_graphic_with_nonfit_policy(
        &mut self,
        translated: char,
        width: usize,
        provisional_rewrite: bool,
    ) {
        let wrap = self.vt.protocol.modes().contains(&7);
        let pending_wrap = self.vt.screen.take_pending_wrap(wrap);
        self.vt.screen.hosted_cir_column = None;
        if pending_wrap {
            self.motion(VerticalMotion::Wrap);
        }
        let width = if !wrap && self.vt.screen.has_partial_horizontal_margins() {
            width.min(
                self.vt
                    .screen
                    .write_columns_for(self.vt.screen.cursor_col)
                    .len(),
            )
        } else if self.primary_resize == PrimaryResize::Reflow && !self.vt.screen.use_alt_buffer {
            width.min(self.vt.screen.grid.cols())
        } else {
            width
        };
        let origin_row = self.vt.screen.cursor_row;
        let origin_col = self.vt.screen.cursor_col;
        let presentation_can_change = self.graphemes.as_mut().is_some_and(|input| {
            input
                .cache
                .scalars
                .presentation_can_change(translated, width)
                && self.vt.screen.write_columns_for(origin_col).len() >= 2
        });
        if !wrap && !provisional_rewrite && !presentation_can_change && width > 1 {
            let column = self.vt.screen.cursor_col;
            let columns = self.vt.screen.write_columns_for(column);
            if columns.len() > 1 && column.saturating_add(width) > columns.end {
                // Xterm consumes the attempted graphic and clears LCF without
                // shifting a non-fitting wide glyph into the preceding cells.
                self.finish_grapheme();
                if let Some(input) = &mut self.graphemes {
                    input.last_cluster = None;
                }
                self.vt.screen.last_printed_char = Some(translated);
                return;
            }
        }
        let early_wrap = self.vt.screen.prepare_character_width(width, wrap);
        let departure = (early_wrap && presentation_can_change && !self.vt.screen.wrap_target().1)
            .then(|| self.vt.screen.grid.checkpoint_wrap(origin_row));
        if early_wrap {
            let capture = self.history_admitted();
            let effect = self.vt.screen.vertical_early_wide_wrap(width, capture, || {
                RowSources::allocate(&mut self.row_sources)
            });
            self.capture_history(effect.region);
        }
        // A committed region scroll can displace retained content and advance
        // history. Only an in-row print or a non-scrolling wrap is reversible.
        let provisional =
            (presentation_can_change && (!early_wrap || departure.is_some())).then(|| {
                ProvisionalPrint {
                    row: origin_row,
                    col: origin_col,
                    footprint: self.vt.screen.grid.checkpoint_hosted_print(
                        self.vt.screen.cursor_row,
                        self.vt.screen.cursor_col,
                        width,
                        self.vt.screen.insert_mode,
                    ),
                    departure,
                }
            });
        self.commit_graphic(translated, width, wrap, provisional);
    }

    #[inline(always)]
    fn commit_graphic(
        &mut self,
        translated: char,
        width: usize,
        wrap: bool,
        provisional: Option<ProvisionalPrint>,
    ) {
        let (row, printed) = self
            .vt
            .screen
            .write_hosted_char_in_row(translated, width, wrap);
        self.remember_graphic(translated, width, row, printed, provisional);
    }

    #[inline(always)]
    fn remember_graphic(
        &mut self,
        translated: char,
        width: usize,
        row: usize,
        printed: std::ops::Range<usize>,
        provisional: Option<ProvisionalPrint>,
    ) {
        if let Some(input) = &mut self.graphemes {
            input.active = Some(GraphicPosition {
                row,
                col: printed.start,
                width,
            });
            if provisional.is_some() || input.provisional.is_some() {
                input.provisional = provisional;
            }
            input.clear_last_cluster();
        }
        self.apply_row_underline(row, printed);
        self.vt.screen.last_printed_char = Some(translated);
    }

    #[inline]
    fn apply_written_underline(&mut self, written: RowMutation) {
        if let Some(cols) = written.printed {
            self.apply_row_underline(written.row, cols);
        }
    }

    #[inline]
    fn apply_row_underline(&mut self, row: usize, cols: std::ops::Range<usize>) {
        if let Some(underline) = &self.underline_pen {
            self.vt
                .screen
                .grid
                .apply_painted_underline(row, cols, underline.current);
        }
    }

    fn repeat_print(&mut self, mut count: usize) {
        if !self.vt.parser.has_repeat_source() {
            return;
        }
        let Some(ch) = self.vt.screen.last_printed_char else {
            return;
        };
        let cluster = self
            .graphemes
            .as_ref()
            .and_then(|input| input.last_cluster.clone());
        if let Some(mut cluster) = cluster {
            let width = cluster.width.min(self.vt.screen.grid.cols());
            for _ in 0..count {
                // The retained text already includes the translated base.
                self.write_graphic(ch, width);
                let anchor = self.graphemes.as_ref().and_then(|input| input.active);
                cluster.attached = false;
                if let Some(anchor) = anchor {
                    cluster.attached = self
                        .vt
                        .screen
                        .grid
                        .set_cluster_text_with(anchor.row, anchor.col, cluster.text.len(), || {
                            cluster.text.clone()
                        })
                        .is_some();
                    if !cluster.attached {
                        self.unsupported();
                    }
                }
            }
            if let Some(input) = &mut self.graphemes {
                input.last_cluster = Some(cluster);
            }
        } else {
            let translated = self.vt.screen.translate_char(ch);
            if count >= 4 && ch.width() == Some(1) && !self.vt.screen.insert_mode {
                let autowrap = self.vt.protocol.modes().contains(&7);
                if !autowrap {
                    // Further writes at the right margin overwrite the same glyph.
                    let remaining = self
                        .vt
                        .screen
                        .write_column_limit()
                        .saturating_sub(self.vt.screen.cursor_col)
                        .max(1);
                    count = count.min(remaining);
                }
                // The last scalar can still receive a combining mark or widen.
                while count > 1 {
                    if self.vt.screen.take_pending_wrap(autowrap) {
                        self.motion(VerticalMotion::Wrap);
                    }
                    let Some((written, mutation)) = self.vt.screen.write_repeated_narrow_in_row(
                        translated,
                        count - 1,
                        autowrap,
                    ) else {
                        break;
                    };
                    self.apply_written_underline(mutation);
                    count -= written;
                }
            }
            for _ in 0..count {
                self.print_cell(ch, translated);
            }
        }
    }

    fn switch_hosted_cursor_save_slot(&mut self) {
        self.vt.screen.switch_hosted_cursor_save_slot();
        if let Some(underline) = &mut self.underline_pen {
            underline.switch_saved_cursor(&mut self.inactive_saved_underline);
        }
    }

    fn finish_hosted_alternate_exit(&mut self) {
        self.switch_hosted_cursor_save_slot();
        if self.vt.protocol.keyboard_enhancement_limit().is_some() {
            self.vt.protocol.reset_keyboard_enhancement();
        }
        self.vt.protocol.switch_screen();
    }

    fn leave_hosted_alternate_preserving_cursor(&mut self) {
        if !self.vt.screen.leave_hosted_alternate_preserving_cursor() {
            return;
        }
        self.cancel_inline_upload();
        self.finish_hosted_alternate_exit();
        self.vt.protocol.discard_saved_primary_cursor_blink();
        if let Some(underline) = &mut self.underline_pen {
            underline.primary = None;
        }
        self.retire_mouse_reports();
        self.vt.protocol.set_alternate_aliases(false);
    }

    fn alternate_control_preserves_primary_output(
        &self,
        params: &[u16],
        intermediates: &[u8],
        final_byte: u8,
    ) -> bool {
        match (intermediates, final_byte) {
            (b"$", b'p') => params.first() == Some(&1046),
            (b"", b's' | b'r') => params == [1046],
            (b"", b'h' | b'l') if !params.is_empty() => {
                let mut inhibited = self.vt.protocol.hosted_alternate_inhibited;
                params.iter().all(|mode| match *mode {
                    1046 => {
                        inhibited = final_byte == b'l';
                        true
                    }
                    47 | 1047..=1049 => inhibited,
                    _ => false,
                })
            }
            _ => false,
        }
    }

    fn apply_dec_private_mode(
        &mut self,
        mode: u16,
        set: bool,
        now: Instant,
        replies: &mut FeedReplies,
    ) {
        match mode {
            5 => {
                if self.vt.protocol.modes().contains(&5) == set {
                    return;
                }
                if let Some(colors) = self.colors.as_deref() {
                    let mut next = colors.clone();
                    next.reverse_screen();
                    self.publish_colors(next);
                } else {
                    self.color_revision = self.color_revision.wrapping_add(1);
                }
            }
            69 => {
                self.vt.screen.set_hosted_horizontal_margin_mode(set);
                return;
            }
            1046 => {
                self.vt.protocol.hosted_alternate_inhibited = !set;
                if !set {
                    self.leave_hosted_alternate_preserving_cursor();
                }
                return;
            }
            47 | 1047..=1049 if self.vt.protocol.hosted_alternate_inhibited => return,
            47 | 1047 if !set => {
                if mode == 1047 && self.vt.screen.use_alt_buffer {
                    self.vt.screen.clear_hosted_alternate_screen();
                    if let Some(graphics) = &mut self.inline_graphics {
                        graphics.forget_uploads(true);
                    }
                }
                self.leave_hosted_alternate_preserving_cursor();
                return;
            }
            47 | 1047 | 1049 => {
                let was_alternate = self.vt.screen.use_alt_buffer;
                if set != was_alternate {
                    self.cancel_inline_upload();
                }
                if set {
                    if mode == 1049 {
                        semantics::save_cursor_state(
                            &mut self.vt.screen,
                            &self.vt.protocol,
                            self.underline_pen.as_mut(),
                        );
                    }
                    let entry = self
                        .vt
                        .screen
                        .enter_alternate_screen_preserving_margins(mode == 1049, &self.vt.protocol);
                    if entry.is_some() {
                        self.switch_hosted_cursor_save_slot();
                        if mode == 1049 {
                            if let Some(underline) = &mut self.underline_pen {
                                underline.primary = Some(underline.current);
                            }
                        }
                        self.vt.protocol.save_primary_cursor_blink();
                        self.vt.protocol.switch_screen();
                    }
                    // XTerm clears on every 1049 set, including an already
                    // active alternate buffer, without replacing the primary save.
                    if mode == 1049 {
                        self.vt.screen.clear_hosted_alternate_screen();
                        if let Some(graphics) = &mut self.inline_graphics {
                            graphics.forget_uploads(true);
                        }
                    }
                } else {
                    let exit = self.vt.screen.leave_xterm_alternate_screen(1049);
                    if let Some(effect) = exit {
                        self.finish_hosted_alternate_exit();
                        self.vt.protocol.restore_primary_cursor_blink();
                        if let Some(underline) = &mut self.underline_pen {
                            underline.current = underline.primary.take().unwrap_or(Color::Default);
                        }
                        if let Some(wrap) = effect.restore_autowrap {
                            if wrap {
                                self.vt.protocol.modes_mut().insert(7);
                            } else {
                                self.vt.protocol.modes_mut().remove(&7);
                            }
                        }
                    }
                    semantics::restore_hosted_cursor_state(
                        &mut self.vt.screen,
                        &mut self.vt.protocol,
                        self.underline_pen.as_mut(),
                    );
                }
                // These DEC modes report the same active buffer.
                let alternate = self.vt.screen.use_alt_buffer;
                if alternate != was_alternate {
                    self.codex_state = None;
                    self.retire_mouse_reports();
                }
                self.vt.protocol.set_alternate_aliases(alternate);
                return;
            }
            1048 => {
                if set {
                    semantics::save_cursor_state(
                        &mut self.vt.screen,
                        &self.vt.protocol,
                        self.underline_pen.as_mut(),
                    );
                } else {
                    semantics::restore_hosted_cursor_state(
                        &mut self.vt.screen,
                        &mut self.vt.protocol,
                        self.underline_pen.as_mut(),
                    );
                }
                return;
            }
            6 => {
                self.vt.screen.origin_mode = set;
                self.vt.screen.set_cursor_position(1, 1);
            }
            7 => (),
            2026 => {
                if set {
                    self.vt.sync_output.begin_hosted(now);
                } else {
                    self.vt.sync_output.end_hosted();
                }
                return;
            }
            2027 if self.vt.protocol.grapheme_cluster_mode.is_some() => {
                self.set_grapheme_clustering(set);
                return;
            }
            2048 if self.vt.protocol.in_band_resize.is_some() => {
                self.vt.protocol.in_band_resize = Some(set);
                if let Some(size) = self.subscribed_text_area_size() {
                    // Repeat the current size on every enable, including a re-enable.
                    replies.push_owned_control(size.in_band_report(), self.c1_width, "reply limit");
                }
                return;
            }
            42 => self.vt.screen.national_replacement_mode = set,
            1 | 9 | 12 | 25 | 45 | 66 | 67 | 1000 | 1002..=1007 | 1015 | 1045 | 2004 => (),
            1016 if self.vt.protocol.modes().supports_pixel_mouse() => (),
            2031 if self.colors.is_some() => (),
            _ => {
                self.unsupported();
                return;
            }
        }
        let previous_mouse = matches!(mode, 9 | 1000 | 1002 | 1003 | 1005 | 1006 | 1015 | 1016)
            .then(|| self.mouse_report_profile());
        let previous_alternate_scroll = matches!(mode, 1 | 1007 | 9 | 1000 | 1002 | 1003)
            .then(|| self.alternate_scroll_profile());
        let modes = self.vt.protocol.modes_mut();
        if matches!(mode, 9 | 1000 | 1002 | 1003) {
            // Tracking is one selection. XTerm resets that selection even
            // when the reset names a different tracking mode.
            for tracking in [9, 1000, 1002, 1003] {
                modes.remove(&tracking);
            }
        }
        if set {
            if matches!(mode, 1005 | 1006 | 1015 | 1016) {
                // Coordinate encodings are exclusive. A reset below affects
                // only its matching selection, preserving any newer choice.
                for encoding in [1005, 1006, 1015, 1016] {
                    modes.remove(&encoding);
                }
            }
            modes.insert(mode);
        } else {
            modes.remove(&mode);
        }
        if previous_mouse.is_some_and(|old| self.mouse_report_profile() != old)
            || previous_alternate_scroll.is_some_and(|old| self.alternate_scroll_profile() != old)
        {
            self.retire_mouse_reports();
        }
    }

    fn line_feed(&mut self) {
        if !self.vt.screen.try_hosted_line_feed_without_scroll() {
            self.motion(VerticalMotion::LineFeed);
        }
        if self.vt.screen.line_feed_new_line {
            self.vt.screen.carriage_return();
        }
    }

    fn display_erase_wrap_policy(&self, mode: u16, selective: bool) -> DisplayEraseWrapPolicy {
        let screen = &self.vt.screen;
        let column = crate::cursor_report::hosted_cursor_column(screen);
        DisplayEraseWrapPolicy {
            mode,
            cursor: screen.cursor_row,
            full_display: mode == 2
                || (mode == 0 && screen.cursor_row == 0 && column == 0)
                || (mode == 1
                    && screen.cursor_row + 1 == screen.grid.rows()
                    && column + 1 == screen.grid.cols()),
            protected: selective && self.protected_display_wraps,
        }
    }

    // Apply profile-specific screen operations after shared local dispatch.
    fn reset_terminal(&mut self) {
        self.codex_state = None;
        self.c1_width = C1Width::SevenBit;
        self.vt.parser.set_hosted_c1(false);
        if let Some(window) = &mut self.window {
            window.title_protocol.reset_modes();
        }
        if let Some(state) = &mut self.remote_clipboard {
            state.pending = crate::clipboard::Osc52Clipboard::default();
            state.reads.retire();
        }
        self.inactive_saved_underline = None;
        self.protected_display_wraps = false;
        let was_reversed = self.vt.protocol.modes().contains(&5);
        self.retire_mouse_reports();
        if let Some(graphics) = &mut self.inline_graphics {
            graphics.forget_uploads(false);
        }
        let track_printed_spaces = self.vt.screen.grid.track_printed_spaces;
        self.vt.screen = ScreenState::new_hosted(
            self.vt.screen.grid.rows(),
            self.vt.screen.grid.cols(),
            self.max_cols,
        );
        self.vt.screen.enable_compact_archives();
        self.vt
            .screen
            .grid
            .track_archive_content_ends(self.history_row_limit != 0, true);
        self.vt
            .screen
            .alt_grid
            .track_archive_content_ends(self.history_row_limit != 0, true);
        if self.primary_resize == PrimaryResize::PhysicalWithHistoryBackfill {
            self.vt.screen.enable_revivable_archives(true);
        }
        if track_printed_spaces {
            self.track_printed_spaces();
        }
        self.begin_revision(self.revision);
        let keyboard_limit = self.vt.protocol.keyboard_enhancement_limit();
        let mut protocol = initial_protocol();
        protocol.retire_keyboard_reports_from(&self.vt.protocol);
        protocol.in_band_resize = self.vt.protocol.in_band_resize.map(|_| false);
        protocol.grapheme_cluster_mode = self.vt.protocol.grapheme_cluster_mode;
        protocol.hosted_alternate_inhibited = self.vt.protocol.hosted_alternate_inhibited;
        if self.vt.protocol.modes().supports_pixel_mouse() {
            protocol.modes_mut().enable_pixel_mouse();
        }
        protocol.take_rendition_stack_from(&mut self.vt.protocol);
        crate::mode_mutation::retain_hosted_mode_saves_after_ris(&self.vt.protocol, &mut protocol);
        self.vt.protocol = protocol;
        if let Some(limit) = keyboard_limit {
            self.vt.protocol.limit_keyboard_enhancements(limit);
        }
        if let Some(pen) = &mut self.underline_pen {
            *pen = UnderlinePen::default();
        }
        if let Some(mode) = self.vt.protocol.grapheme_cluster_mode {
            self.set_grapheme_clustering(mode.initial);
        }
        if let Some(graphemes) = &mut self.graphemes {
            graphemes.active = None;
            graphemes.provisional = None;
            graphemes.last_cluster = None;
        }
        if let Some(colors) = &self.colors {
            let defaults = if was_reversed {
                colors.defaults().reversed_screen()
            } else {
                colors.defaults()
            };
            self.publish_colors(ColorState::new(defaults));
        }
        self.clear_history();
        if let Some(initial) = &mut self.vte_initial_history_end {
            *initial = self.history_end;
        }
        self.renew_live_source_rows();
        self.vt.sync_output.end_hosted();
        if let Some(blocks) = &mut self.command_blocks {
            blocks.reset_live();
        }
    }

    fn select_c1_width(&mut self, width: C1Width) {
        self.c1_width = width;
        // Keep the default Hosted UTF-8 recovery contract until the
        // application explicitly asks for eight-bit controls.
        if width == C1Width::EightBit {
            self.vt.parser.set_hosted_c1(true);
        }
    }

    #[cold]
    #[inline(never)]
    fn set_hosted_conformance(&mut self, params: &[u16]) {
        let Some(dec) = params.first().copied() else {
            return;
        };
        if !(61..=65).contains(&dec) {
            return;
        }
        let alternate_keyboard = self.alternate_scroll_profile();
        semantics::reset_hosted_conformance(
            &mut self.vt.screen,
            &mut self.vt.protocol,
            self.underline_pen.as_mut(),
        );
        self.protected_display_wraps = false;
        self.vt.parser.reset();
        self.vt.screen.last_printed_char = None;
        if let Some(graphemes) = &mut self.graphemes {
            graphemes.last_cluster = None;
        }
        if let Some(colors) = &self.colors {
            let mut next = colors.as_ref().clone();
            next.reset_osc_palette("");
            self.publish_colors(next);
        }
        if alternate_keyboard != self.alternate_scroll_profile() {
            self.retire_mouse_reports();
        }
        self.hosted_conformance.dec = dec as u8;
        self.hosted_conformance.ansi = if dec > 61 { 3 } else { 1 };
        if dec > 61 {
            match params.get(1).copied().unwrap_or(0) {
                1 => self.select_c1_width(C1Width::SevenBit),
                0 | 2 => self.select_c1_width(C1Width::EightBit),
                _ => {}
            }
        } else {
            self.vt.parser.set_hosted_c1(false);
        }
    }

    fn apply_profile_event(
        &mut self,
        event: &Event<'_>,
        now: Instant,
        replies: &mut FeedReplies,
    ) -> bool {
        match event {
            Event::Escape {
                intermediates,
                final_byte,
            } if intermediates.is_empty() => match final_byte {
                b'D' => self.motion(VerticalMotion::LineFeed),
                b'E' => {
                    if self.vt.screen.horizontal_margin_mode() {
                        self.motion(VerticalMotion::LineFeed);
                        self.vt.screen.carriage_return();
                    } else {
                        self.vt.screen.begin_next_line();
                        self.motion(VerticalMotion::LineFeed);
                    }
                }
                b'6' | b'9' => {
                    if let Some(mut columns) = crate::column_edit::prepare_column_index(
                        &mut self.vt.screen,
                        *final_byte == b'6',
                        &self.vt.protocol,
                    ) {
                        while columns.step(&mut self.vt.screen).is_some() {}
                    }
                }
                b'M' => self.motion(VerticalMotion::ReverseIndex),
                b'c' => self.reset_terminal(),
                _ => return false,
            },
            Event::Escape {
                intermediates,
                final_byte: final_byte @ (b'F' | b'G'),
            } if intermediates == b" " => {
                if self.hosted_conformance.dec > 61 {
                    self.select_c1_width(if *final_byte == b'G' {
                        C1Width::EightBit
                    } else {
                        C1Width::SevenBit
                    });
                }
            }
            Event::Escape {
                intermediates,
                final_byte: final_byte @ (b'L'..=b'N'),
            } if intermediates == b" " => {
                if self.hosted_conformance.dec >= 63 {
                    self.hosted_conformance.ansi = *final_byte - b'K';
                }
            }
            Event::Csi {
                params,
                colon_flags,
                private_prefix: None,
                intermediates,
                final_byte: b'p',
                ..
            } if intermediates == b"\"" => {
                if !colon_flags.iter().any(|&colon| colon) {
                    self.set_hosted_conformance(params);
                }
            }
            Event::Escape {
                intermediates,
                final_byte: b'8',
            } if intermediates == b"#" => {
                // Hosted DECALN restores absolute addressing before homing.
                self.vt.screen.origin_mode = false;
                self.vt.protocol.modes_mut().remove(&6);
                let protected = self.vt.screen.current_flags.protected();
                self.vt.screen.current_flags = crate::StyleFlags::default();
                self.vt.screen.current_flags.set_protected(protected);
                self.vt.screen.screen_alignment_test();
                self.renew_active_source_rows();
            }
            Event::Csi {
                params,
                colon_flags,
                private_prefix: None,
                intermediates,
                final_byte: final_byte @ (b'r' | b't'),
                ..
            } if intermediates == b"$" && !colon_flags.iter().any(|flag| *flag) => {
                if let Some(mut rectangle) = crate::rectangular_edit::prepare_rectangular_attributes(
                    &self.vt.screen,
                    params,
                    *final_byte as char,
                    None,
                    intermediates,
                    self.vt.protocol.rectangular_attribute_extent(),
                ) {
                    while rectangle.step(&mut self.vt.screen).is_some() {}
                }
            }
            Event::Csi {
                params,
                colon_flags,
                private_prefix: None,
                intermediates,
                final_byte: final_byte @ (b'z' | b'{' | b'x' | b'v'),
                ..
            } if intermediates == b"$" && !colon_flags.iter().any(|flag| *flag) => {
                if let Some(mut rectangle) = crate::rectangular_edit::prepare_rectangular_edit(
                    &self.vt.screen,
                    params,
                    *final_byte as char,
                    None,
                    intermediates,
                ) {
                    if let Some(pen) = &self.underline_pen {
                        rectangle.set_fill_underline_color(pen.current);
                    }
                    while rectangle.step(&mut self.vt.screen).is_some() {}
                }
            }
            Event::Csi {
                params,
                colon_flags,
                private_prefix: None,
                intermediates,
                final_byte: final_byte @ (b'}' | b'~' | b'@' | b'A'),
                ..
            } if ((intermediates == b"'" && matches!(final_byte, b'}' | b'~'))
                || (intermediates == b" " && matches!(final_byte, b'@' | b'A')))
                && !colon_flags.iter().any(|flag| *flag) =>
            {
                if let Some(mut columns) = crate::column_edit::prepare_column_edit(
                    &self.vt.screen,
                    params,
                    *final_byte as char,
                    None,
                    intermediates,
                ) {
                    while columns.step(&mut self.vt.screen).is_some() {}
                }
            }
            Event::Csi {
                raw_params,
                params,
                colon_flags,
                private_prefix,
                intermediates,
                final_byte,
                ..
            } if intermediates.is_empty() => {
                let first = params.first().copied().unwrap_or(0);
                let count = usize::from(first.max(1));
                match (*private_prefix, *final_byte) {
                    (Some(b'?'), b'h' | b'l') => {
                        for &mode in params {
                            self.apply_dec_private_mode(mode, *final_byte == b'h', now, replies);
                        }
                    }
                    (Some(b'?'), b's') => {
                        crate::mode_mutation::save_dec_private_modes(
                            &self.vt.screen,
                            &mut self.vt.protocol,
                            crate::mode_mutation::SavedDecModeProfile::Hosted,
                            params,
                        );
                        if params.contains(&1048) {
                            self.apply_dec_private_mode(1048, true, now, replies);
                        }
                    }
                    (Some(b'?'), b'r') => {
                        let modes = crate::mode_mutation::restore_dec_private_modes(
                            &self.vt.protocol,
                            crate::mode_mutation::SavedDecModeProfile::Hosted,
                            params,
                        );
                        for (mode, enabled) in modes {
                            self.apply_dec_private_mode(mode, enabled, now, replies);
                        }
                    }
                    (None, b'h' | b'l') => {
                        for &mode in params.iter() {
                            if mode == 4 {
                                self.vt.screen.insert_mode = *final_byte == b'h';
                            } else if mode == 20 {
                                self.vt.screen.line_feed_new_line = *final_byte == b'h';
                            } else {
                                self.unsupported();
                            }
                        }
                    }
                    (None, b'J') if first == 2 => {
                        self.archive_vte_display();
                        self.vt.screen.erase_hosted_display();
                        self.renew_active_source_rows();
                        // Erased physical rows no longer continue the previous
                        // text in the standalone terminal's logical projection.
                        self.vt.screen.grid.reset_hosted_wraps();
                    }
                    (None | Some(b'?'), b'J') => {
                        let selective = *private_prefix == Some(b'?');
                        let rows = self.vt.screen.grid.rows();
                        let cols = self.vt.screen.grid.cols();
                        let cursor = self.vt.screen.cursor_row;
                        match first {
                            0..=2 => {
                                let column =
                                    crate::cursor_report::hosted_cursor_column(&self.vt.screen);
                                let wraps = self.display_erase_wrap_policy(first, selective);
                                let keep_cursor_wraps = first == 2 && wraps.protected;
                                if keep_cursor_wraps {
                                    self.vt.screen.grid.preserve_hosted_cursor_wraps(0..rows);
                                }
                                let mut fully_erased_display = wraps.full_display;
                                for row in 0..rows {
                                    let span = match first {
                                        0 if row > cursor => Some((0, cols)),
                                        0 if row == cursor => Some((column, cols)),
                                        1 if row < cursor => Some((0, cols)),
                                        1 if row == cursor => Some((0, column + 1)),
                                        2 => Some((0, cols)),
                                        _ => None,
                                    };
                                    if let Some((start, end)) = span {
                                        let erased =
                                            self.vt.screen.erase_span(row, start, end, selective);
                                        if first == 0 {
                                            if let Some(change) = erased.last() {
                                                self.vt.screen.grid.recertify_right_erased_suffix(
                                                    row,
                                                    change.changed.clone(),
                                                );
                                            }
                                        }
                                        let fully_erased = matches!(erased.as_slice(), [change] if change.changed == (0..cols));
                                        fully_erased_display &= fully_erased;
                                        if wraps.clear_row(row, fully_erased) {
                                            if keep_cursor_wraps {
                                                self.vt.screen.grid.row_wrapped[row] = false;
                                            } else {
                                                self.vt.screen.grid.break_hosted_wrap(row);
                                            }
                                        }
                                        // Erasing in place retains the physical source row.
                                    }
                                }
                                if !selective || first != 1 {
                                    self.vt.screen.materialize_hosted_cursor_column();
                                    self.vt.screen.pending_wrap = false;
                                }
                                if selective && fully_erased_display {
                                    self.protected_display_wraps = false;
                                }
                            }
                            // XTerm extends ED and DECSED with saved-line erasure.
                            // Alternate applications cannot erase primary history.
                            3 => {
                                if !self.vt.screen.use_alt_buffer {
                                    self.clear_history();
                                }
                            }
                            _ => self.unsupported(),
                        }
                    }
                    (None, b'L' | b'M') => {
                        let top = self.vt.screen.cursor_row;
                        let bottom = self.vt.screen.scroll_region_bottom;
                        if top >= self.vt.screen.scroll_region_top && top <= bottom {
                            let direction = if *final_byte == b'L' {
                                RegionDirection::Down
                            } else {
                                RegionDirection::Up
                            };
                            self.vt
                                .screen
                                .edit_hosted_lines(direction, top, bottom, count, || {
                                    RowSources::allocate(&mut self.row_sources)
                                });
                        }
                    }
                    // XTerm reserves explicit zero and multi-parameter CSI T
                    // for highlight tracking; unsupported tracking must not scroll.
                    (None, b'T')
                        if params.len() > 1
                            || (!raw_params.is_empty() && first == 0)
                            || colon_flags.iter().any(|colon| *colon) =>
                    {
                        return false;
                    }
                    (None, b'S' | b'T' | b'^') => {
                        let direction = if *final_byte == b'S' {
                            RegionDirection::Up
                        } else {
                            RegionDirection::Down
                        };
                        self.scroll_rows(direction, count);
                    }
                    (None, b'b') => {
                        // XTerm uses the default count for REP with subparameters.
                        let count = if colon_flags.iter().any(|flag| *flag) {
                            1
                        } else {
                            count
                        };
                        self.repeat_print(count);
                    }
                    _ => return false,
                }
            }
            _ => return false,
        }
        true
    }
    /// Feed bytes and return any ordered replies for the owning PTY.
    pub fn feed(&mut self, input: &[u8]) -> Result<Vec<u8>, String> {
        self.feed_at(input, Instant::now())
    }

    fn begin_revision(&mut self, revision: u64) {
        self.revision = revision;
        let frame_base = self
            .last_frame
            .get_mut()
            .map_or(0, |cache| cache.observed_revision);
        for grid in [&mut self.vt.screen.grid, &mut self.vt.screen.alt_grid] {
            grid.begin_capture_revision(revision);
            grid.set_frame_base_revision(frame_base);
        }
    }

    /// Apply bytes sampled at a monotonic instant supplied by the session.
    /// A reply-limit error still consumes the entire input span.
    pub fn feed_at(&mut self, input: &[u8], now: Instant) -> Result<Vec<u8>, String> {
        let replies = self.feed_bounded_at(input, now)?;
        match replies.limit_error {
            Some(error) => Err(error.into()),
            None => Ok(replies.bytes),
        }
    }

    /// Apply one bounded span and report reply pressure separately from parser
    /// failure. Once the reply budget is exhausted, keep the admitted prefix at
    /// whole-reply boundaries and continue processing output and effects.
    pub fn feed_bounded_at(&mut self, input: &[u8], now: Instant) -> Result<FeedReplies, String> {
        if input.len() > MAX_FEED_BYTES {
            return Err("feed byte limit".into());
        }
        self.begin_revision(self.revision.checked_add(1).ok_or("revision exhausted")?);
        use crate::feed::FeedError;
        let source_base = self
            .command_blocks
            .as_mut()
            .and_then(|blocks| blocks.begin_feed(input.len()));
        let mut replies = FeedReplies::default();
        let mut try_similar = true;
        crate::feed::drive_feed_with(
            self,
            input,
            crate::feed::FeedTail::InputConsumed,
            |terminal| &mut terminal.vt.parser,
            |terminal, remaining, offset| {
                if try_similar && terminal.vt.screen.cursor_col == 0 {
                    let bottom =
                        terminal.vt.screen.cursor_row == terminal.vt.screen.scroll_region_bottom;
                    if bottom || remaining.first().is_some_and(u8::is_ascii_digit) {
                        if similar_rows::candidate(remaining) {
                            let consumed =
                                terminal.try_similar_rows(remaining, offset, source_base);
                            if consumed != 0 {
                                // A complete screen refresh can end with the
                                // bottom row's text, omitting the last CRLF.
                                try_similar = remaining[consumed - 1] == b'\n'
                                    || (!bottom
                                        && terminal.vt.screen.cursor_row
                                            == terminal.vt.screen.scroll_region_bottom);
                                return consumed;
                            }
                        }
                        // A miss on a non-scrolling line means a different
                        // shape or plain text. Avoid probing each later row.
                        try_similar = bottom;
                    }
                }
                terminal.dispatch_hosted_text(remaining, offset, source_base)
            },
            |terminal, step| terminal.dispatch_feed_step(step, source_base, now, &mut replies),
        )
        .map_err(|error| match error {
            FeedError::NoProgress => "parser made no progress".into(),
            FeedError::Dispatch(error) => error,
        })?;
        Ok(replies)
    }

    #[inline]
    fn dispatch_hosted_text(
        &mut self,
        input: &[u8],
        offset: usize,
        source_base: Option<u64>,
    ) -> usize {
        self.dispatch_text_span::<true>(input, offset, source_base)
    }

    // A validated line body has no CRLF. Replaying or learning another
    // hard-line tail is impossible inside that bounded span.
    #[inline]
    fn dispatch_text_span<const LINE_END: bool>(
        &mut self,
        input: &[u8],
        offset: usize,
        source_base: Option<u64>,
    ) -> usize {
        if LINE_END
            && self.vt.screen.cursor_col == 0
            && starts_palette_line(input, self.vt.screen.current_flags.bold())
        {
            if let Some(consumed) = self.try_write_palette_line::<true>(input) {
                return consumed;
            }
        }
        let (text, line_end) = self.vt.parser.take_hosted_text(input);
        let consumed = text + line_end;
        if consumed == 0 {
            if let [0x1b, b'[', body @ ..] = input {
                if !LINE_END
                    || self.command_blocks.as_ref().is_none_or(|blocks| {
                        blocks.can_skip_sgr_observation(self.vt.screen.use_alt_buffer)
                    })
                {
                    if let Some(consumed) = self.vt.parser.take_hosted_sgr_reset(body) {
                        if LINE_END && self.vt.screen.cursor_col == 0 {
                            if let Some(line_bytes) =
                                self.try_write_palette_line::<false>(&input[consumed..])
                            {
                                return consumed + line_bytes;
                            }
                        }
                        self.finish_grapheme();
                        semantics::reset_hosted_sgr(
                            &mut self.vt.screen,
                            self.underline_pen.as_mut(),
                        );
                        self.vt.parser.set_repeat_source(false);
                        if (!LINE_END || !self.needs_text_observation())
                            && self.vt.parser.take_hosted_sgr_cell(&input[consumed..])
                        {
                            return consumed
                                + self.print_hosted_sgr_cells(&input[consumed..], &mut [0; 12]);
                        }
                        return consumed;
                    }
                    let mut params = [0; 12];
                    if let Some((raw, count)) = self.vt.parser.take_hosted_sgr(body, &mut params) {
                        let unobserved = !LINE_END || !self.needs_text_observation();
                        let mut consumed = raw.len() + 3;
                        let ascii_label = unobserved
                            && matches!(&input[consumed..], [b' '..=b'~', b' '..=b'~', ..]);
                        let can_replay = LINE_END
                            && count != 0
                            && (count != 1 || params[0] != 0)
                            && self.history_row_limit != 0
                            && self.vt.screen.cursor_row == self.vt.screen.scroll_region_bottom
                            && ascii_label;
                        let replay_start = if can_replay {
                            if let Some(total) = self.try_replay_utf8(input, consumed) {
                                return total;
                            }
                            self.prepare_sgr_tail_replay(input)
                        } else {
                            None
                        };
                        self.finish_grapheme();
                        semantics::apply_hosted_short_sgr(
                            &mut self.vt.screen,
                            &params[..count],
                            self.underline_pen.as_mut(),
                        );
                        self.vt.parser.set_repeat_source(false);
                        if LINE_END
                            && unobserved
                            && replay_start.is_none()
                            && self.history_row_limit != 0
                            && self.vt.screen.cursor_col == 0
                            && matches!(self.vt.screen.current_fg, Color::Rgb(..))
                        {
                            if let Some(extra) = self.try_rgb_text_line(&input[consumed..]) {
                                return consumed + extra;
                            }
                        }
                        // A template line maps Han byte offsets to columns
                        // from the text span following the SGR. Keep that
                        // span separate when learning a row for replay.
                        if LINE_END
                            && unobserved
                            && matches!(input.get(consumed), Some(0xe3..=0xed | 0xef..=0xf0))
                        {
                            if let Some(extra) = self.try_print_styled_wide(&input[consumed..]) {
                                return consumed + extra;
                            }
                        }
                        if ascii_label {
                            let palette = count == 1 && matches!(params[0], 30..=37 | 90..=97);
                            // Similar-row templates map varying ASCII bytes to columns.
                            // Preserve their separate text spans and existing palette path.
                            if LINE_END || palette {
                                consumed +=
                                    self.try_print_styled_ascii_reset(&input[consumed..], palette);
                            }
                        } else if unobserved
                            && self.vt.parser.take_hosted_sgr_cell(&input[consumed..])
                        {
                            consumed +=
                                self.print_hosted_sgr_cells(&input[consumed..], &mut params);
                        }
                        if let Some((start, end)) = replay_start {
                            if consumed <= end {
                                return self.capture_styled_utf8_replay(
                                    start, input, consumed, end, offset,
                                );
                            }
                        }
                        return consumed;
                    }
                }
                if LINE_END
                    && self.command_blocks.as_ref().is_none_or(|blocks| {
                        blocks.can_skip_edit_observation(self.vt.screen.use_alt_buffer)
                    })
                {
                    if let Some(first) = self.vt.parser.hosted_edit(body) {
                        return self.apply_edit_run(input, first);
                    }
                }
            }
            if matches!(input.first(), Some(0xc2..=0xf4)) {
                return self.dispatch_hosted_utf8_text(input, offset, source_base, LINE_END);
            }
            if let Some(fields) = input.strip_prefix(b"\x1b]8;") {
                return self.dispatch_hosted_hyperlink(fields);
            }
            return 0;
        }
        if !LINE_END {
            debug_assert_eq!(line_end, 0);
            self.print_ascii(&input[..text]);
            return consumed;
        }
        if line_end == 0
            && text != 0
            && input[0].is_ascii_digit()
            && self.vt.screen.cursor_col == 0
            && self.vt.screen.cursor_row == self.vt.screen.scroll_region_bottom
            && self.history_row_limit != 0
            && input[text..].starts_with(b"\x1b[")
        {
            if let Some(total) = self.replay_prefixed_line(input, text, offset) {
                return total;
            }
        }
        // A scroll batch needs another line starting with printable text.
        if text != 0
            && line_end == 2
            && self.vt.screen.cursor_row == self.vt.screen.scroll_region_bottom
            && matches!(input.get(consumed), Some(b' '..=b'~'))
        {
            if let Some(extra) = self.scroll_ascii_lines(input, text, offset, source_base) {
                return consumed + extra;
            }
        }
        if text != 0 {
            let bytes = &input[..text];
            self.observe_command_event(&Event::Ascii(bytes), offset + text, source_base);
            // Complete lines in history-free views can revisit the same row.
            let repaint = line_end != 0
                && bytes.len() >= 32
                && (self.history_row_limit == 0 || self.vt.screen.use_alt_buffer)
                && self.vt.screen.cursor_col == 0
                && !self.vt.screen.insert_mode
                && self.try_print_ascii_repaint(bytes);
            if !repaint {
                self.print_ascii(bytes);
            }
        }
        if line_end != 0 {
            self.finish_grapheme();
            self.vt.parser.clear_repeat_source_at_ground();
            if line_end == 2 {
                self.observe_command_event(&Event::Control(b'\r'), offset + text + 1, source_base);
                self.vt.screen.carriage_return();
            }
            self.observe_command_event(
                &Event::Control(b'\n'),
                offset + text + line_end,
                source_base,
            );
            self.line_feed();
            if line_end == 2
                && text >= 32
                && self.vt.screen.cursor_row < self.vt.screen.scroll_region_bottom
                && matches!(input.get(consumed), Some(b' '..=b'~'))
            {
                return consumed + self.repaint_ascii_lines(&input[consumed..]);
            }
        }
        consumed
    }

    /// A second complete cursor motion, EL or SGR closes the intervening ASCII run,
    /// even when its last digit could otherwise start a keycap grapheme.
    #[inline(never)]
    fn apply_edit_run(&mut self, input: &[u8], mut edit: HostedEdit) -> usize {
        self.finish_grapheme();
        self.vt.parser.set_repeat_source(false);
        let mut consumed = 0;
        loop {
            let HostedEdit {
                consumed: size,
                command: cmd,
                params,
            } = edit;
            let screen = &mut self.vt.screen;
            match cmd {
                b'K' => semantics::erase_hosted_line(screen, params[0]),
                b'm' => semantics::apply_hosted_short_sgr(
                    screen,
                    &params[..1],
                    self.underline_pen.as_mut(),
                ),
                _ => {
                    semantics::apply_plain_cursor(screen, &self.vt.protocol, cmd, &params);
                }
            }
            consumed += size;

            let tail = &input[consumed..];
            let len = match tail {
                [b' '..=b'~', 0x1b, ..] => 1,
                [b' '..=b'~', ..] => crate::parser::printable_ascii_prefix(tail),
                [0x1b, ..] => 0,
                _ => break,
            };
            let Some(body) = tail[len..].strip_prefix(b"\x1b[") else {
                break;
            };
            let limit = screen.write_column_limit();
            if len != 0
                && (screen.pending_wrap
                    || screen.insert_mode
                    || !screen.ascii_graphics()
                    || screen.single_shift_pending()
                    || screen.cursor_col + len > limit
                    || screen.grid.has_print_checkpoint_metadata(screen.cursor_row))
            {
                break;
            }
            let Some(next) = self.vt.parser.hosted_edit(body) else {
                break;
            };
            if len != 0 {
                let row = screen.cursor_row;
                let start = screen.cursor_col;
                let last = char::from(tail[len - 1]);
                if len == 1 {
                    screen.write_hosted_fitting_graphic(last, 1, limit);
                } else {
                    screen.write_hosted_ascii_in_row::<false>(&tail[..len], limit);
                }
                screen.last_printed_char = Some(last);
                if let Some(input) = &mut self.graphemes {
                    input.clear_last_cluster();
                }
                self.apply_row_underline(row, start..start + len);
                consumed += len;
            }
            edit = next;
        }
        self.vt.parser.consume_hosted_ground_text(consumed);
        consumed
    }

    #[inline(never)]
    fn try_rgb_text_line(&mut self, input: &[u8]) -> Option<usize> {
        let screen = &mut self.vt.screen;
        if screen.pending_wrap
            || screen.insert_mode
            || !screen.ascii_graphics()
            || screen.single_shift_pending()
            || screen.use_alt_buffer
            || screen.has_partial_horizontal_margins()
            || screen.hosted_cir_column.is_some()
            || screen.current_bg != Color::Default
            || screen.current_flags != Default::default()
            || !screen.current_hyperlink.is_none()
            || self
                .underline_pen
                .as_ref()
                .is_some_and(|pen| pen.current != Color::Default)
            || !self.vt.parser.admits_hosted_utf8_replay()
        {
            return None;
        }
        let (row, rows, cols) = (screen.cursor_row, screen.grid.rows(), screen.grid.cols());
        let tracked = screen.grid.track_printed_spaces;
        let first = crate::grid::RgbPaint::parse(input, screen.current_fg, cols, tracked)?;
        if !screen.grid.can_replay_utf8(row, 0) {
            return None;
        }
        let mut tail = &input[first.consumed..];
        const MAX: usize = TerminalGrid::MAX_PALETTE_SCROLL;
        let mut lines = smallvec::SmallVec::<[crate::grid::RgbPaint; MAX - 1]>::new();
        if row + 1 == rows
            && screen.scroll_region_top == 0
            && screen.scroll_region_bottom + 1 == rows
        {
            for _ in 1..(rows - 1).min(MAX) {
                let Some(rgb) = tail.strip_prefix(b"\x1b[38;2;") else {
                    break;
                };
                let mut params = [0; 5];
                let Some(end) = crate::parser::parse_hosted_rgb_channels(rgb, &mut params) else {
                    break;
                };
                let [_, _, r @ 0..=255, g @ 0..=255, b @ 0..=255] = params else {
                    break;
                };
                let next = &rgb[end + 1..];
                let Some(line) = crate::grid::RgbPaint::parse(
                    next,
                    Color::Rgb(r as u8, g as u8, b as u8),
                    cols,
                    tracked,
                ) else {
                    break;
                };
                tail = &next[line.consumed..];
                lines.push(line);
            }
        }
        let consumed = input.len() - tail.len();
        screen.grid.paint_rgb_line(row, &first);
        self.vt.parser.consume_hosted_ground_text(consumed);
        self.vt.parser.clear_repeat_source_at_ground();
        screen.last_printed_char = Some(lines.last().unwrap_or(&first).last);
        if let Some(input) = &mut self.graphemes {
            input.clear_last_cluster();
        }
        semantics::reset_hosted_sgr(screen, self.underline_pen.as_mut());
        screen.carriage_return();
        if lines.is_empty() {
            self.line_feed();
        } else {
            self.archive_top_rows(lines.len() + 1);
            self.vt
                .screen
                .grid
                .scroll_rgb_lines(&lines, || RowSources::allocate(&mut self.row_sources));
        }
        Some(consumed)
    }

    #[inline(never)]
    fn try_write_palette_line<const INHERITED: bool>(&mut self, input: &[u8]) -> Option<usize> {
        let screen = &self.vt.screen;
        debug_assert_eq!(screen.cursor_col, 0);
        if screen.pending_wrap
            || screen.insert_mode
            || !screen.ascii_graphics()
            || screen.single_shift_pending()
            || !screen.current_hyperlink.is_none()
            || screen.use_alt_buffer
            || screen.scroll_region_top != 0
            || screen.has_partial_horizontal_margins()
            || screen.hosted_cir_column.is_some()
            || self
                .command_blocks
                .as_ref()
                .is_some_and(|blocks| !blocks.can_skip_text_line())
            || !self.vt.parser.admits_hosted_utf8()
            || !screen.grid.admits_certified_palette_line(screen.cursor_row)
        {
            return None;
        }
        // A reset-led row starts after the parser consumed its reset.
        // Keep screen state untouched while checking the first complete line.
        let limit = screen.grid.cols().saturating_sub(1).min(128);
        let mut default_flags = crate::grid::StyleFlags::default();
        default_flags.set_protected(screen.current_flags.protected());
        let mut allowed = default_flags;
        allowed.set_bold(screen.current_flags.bold());
        if INHERITED
            && self
                .graphemes
                .as_ref()
                .is_some_and(|input| input.active.is_some() || input.provisional.is_some())
        {
            return None;
        }
        if INHERITED
            && (screen.current_fg != Color::Default
                || screen.current_bg != Color::Default
                || screen.current_flags != allowed
                || self
                    .underline_pen
                    .as_ref()
                    .is_some_and(|pen| pen.current != Color::Default))
        {
            return None;
        }
        let default_pen = PalettePen::from_flags(default_flags);
        let initial_pen = if INHERITED {
            PalettePen::from_flags(allowed)
        } else {
            default_pen
        };
        let line = Self::scan_palette_line::<INHERITED>(input, limit, default_pen, initial_pen)?;
        if !line.pen.colored() && screen.cursor_row + 1 == screen.grid.rows() {
            if let Some(consumed) =
                self.try_scroll_palette_lines::<INHERITED>(input, limit, default_pen, &line)
            {
                return Some(consumed);
            }
        }
        self.finish_grapheme();
        self.vt.screen.write_hosted_palette_line(
            self.history_row_limit != 0,
            input,
            &line.spans[..usize::from(line.count)],
            usize::from(line.cells),
            line.erased,
        );
        self.commit_palette_line(&line, usize::from(line.bytes));
        self.line_feed();
        Some(usize::from(line.bytes))
    }

    #[inline(always)]
    fn scan_palette_line<const INHERITED: bool>(
        input: &[u8],
        limit: usize,
        default_pen: PalettePen,
        mut pen: PalettePen,
    ) -> Option<PaletteLine> {
        let mut rest = input;
        let mut spans = [PaletteSpan::EMPTY; PALETTE_SPANS];
        let mut last = '\0';
        let mut count = 0;
        let mut cells = 0;
        let mut controls = 0;
        let mut colored = false;
        let mut last_erase_default = None;
        loop {
            match rest {
                [0x1b, b'[', body @ ..] => match body {
                    [b'3', color @ b'0'..=b'7', b'm', tail @ ..] => {
                        pen.set_color(color - b'0' + 1);
                        rest = tail;
                    }
                    [b'm', tail @ ..] | [b'0', b'm', tail @ ..] => {
                        pen = default_pen;
                        rest = tail;
                    }
                    [b'0', b';', b'3', color @ (b'0'..=b'7' | b'9'), b'm', tail @ ..]
                        if INHERITED =>
                    {
                        pen = default_pen;
                        pen.set_color(if *color == b'9' { 0 } else { color - b'0' + 1 });
                        rest = tail;
                    }
                    [b'1', b';', b'3', color @ (b'0'..=b'7' | b'9'), b'm', tail @ ..]
                    | [b'0', b'1', b';', b'3', color @ (b'0'..=b'7' | b'9'), b'm', tail @ ..]
                    | [b'3', color @ (b'0'..=b'7' | b'9'), b';', b'1', b'm', tail @ ..]
                        if INHERITED =>
                    {
                        pen.set_color(if *color == b'9' { 0 } else { color - b'0' + 1 });
                        pen.set_bold();
                        rest = tail;
                    }
                    [b'1', b'm', tail @ ..] => {
                        pen.set_bold();
                        rest = tail;
                    }
                    [b'2', b'm', tail @ ..] => {
                        pen.set_dim();
                        rest = tail;
                    }
                    [b'2', b'2', b'm', tail @ ..] => {
                        pen.clear_intensity();
                        rest = tail;
                    }
                    [b'3', b'9', b'm', tail @ ..] => {
                        pen.set_color(0);
                        rest = tail;
                    }
                    [b'9', color @ b'0'..=b'7', b'm', tail @ ..] => {
                        pen.set_color(color - b'0' + 9);
                        rest = tail;
                    }
                    _ => return None,
                },
                [b'\r', b'\n', ..] => break,
                [0xc3..=0xd9 | 0xe2 | 0xe4..=0xe9, ..] => {
                    if count == spans.len() {
                        return None;
                    }
                    let (length, width, ch) = graphemes::palette_run(rest, limit - cells)?;
                    cells += width;
                    last = ch;
                    spans[count] = PaletteSpan::new(input.len() - rest.len(), length, pen)?;
                    count += 1;
                    colored |= pen.colored();
                    rest = &rest[length..];
                    continue;
                }
                [b' '..=b'~', ..] => {
                    let length = crate::parser::printable_ascii_prefix(
                        &rest[..rest.len().min(limit - cells)],
                    );
                    if length == 0 || count == spans.len() {
                        return None;
                    }
                    spans[count] = PaletteSpan::new(input.len() - rest.len(), length, pen)?;
                    last = char::from(rest[length - 1]);
                    let tail = &rest[length..];
                    colored |= pen.colored();
                    count += 1;
                    cells += length;
                    rest = tail;
                    continue;
                }
                _ => return None,
            }
            controls += 1;
            if controls > 16 {
                return None;
            }
            // Monotone printing on an initially empty row covers everything
            // between two erases. Only the last EL0 can leave visible blanks.
            // Its foreground is observable after a later reverse-video edit.
            if let [0x1b, b'[', b'K', tail @ ..] | [0x1b, b'[', b'0', b'K', tail @ ..] = rest {
                last_erase_default = Some(!pen.colored());
                rest = tail;
            }
        }
        if count == 0 || (!colored && !INHERITED) || last_erase_default == Some(false) {
            return None;
        }
        Some(PaletteLine {
            input_start: 0,
            spans,
            count: count as u8,
            cells: cells as u8,
            pen,
            last,
            erased: last_erase_default.is_some(),
            bytes: u16::try_from(input.len() - rest.len() + 2).ok()?,
        })
    }

    #[inline(never)]
    fn try_scroll_palette_lines<const INHERITED: bool>(
        &mut self,
        input: &[u8],
        limit: usize,
        default_pen: PalettePen,
        first: &PaletteLine,
    ) -> Option<usize> {
        let screen = &self.vt.screen;
        let rows = screen.grid.rows();
        if screen.scroll_region_bottom + 1 != rows || rows < 3 {
            return None;
        }
        const MAX_BATCH: usize = crate::grid::TerminalGrid::MAX_PALETTE_SCROLL;
        let mut lines = smallvec::SmallVec::<[PaletteLine; MAX_BATCH - 1]>::new();
        let mut tail = &input[usize::from(first.bytes)..];
        for _ in 1..(rows - 1).min(MAX_BATCH) {
            let previous = lines.last().unwrap_or(first);
            let palette = if INHERITED {
                starts_palette_line(tail, previous.pen.bold()).then_some((tail, previous.pen))
            } else {
                match tail {
                    [0x1b, b'[', b'm', head @ ..] | [0x1b, b'[', b'0', b'm', head @ ..] => {
                        Some((head, default_pen))
                    }
                    _ => None,
                }
            };
            let (head, plan) = if let Some((head, pen)) = palette {
                (
                    head,
                    Self::scan_palette_line::<INHERITED>(head, limit, default_pen, pen),
                )
            } else {
                // A complete plain line or CRLF inherits the previous pen.
                // An empty line also preserves the last printed character.
                (tail, PaletteLine::plain(tail, limit, previous))
            };
            let Some(mut line) = plan else { break };
            if line.pen.colored() {
                break;
            }
            line.input_start = u16::try_from(input.len() - head.len()).ok()?;
            tail = &head[usize::from(line.bytes)..];
            lines.push(line);
        }
        let last = lines.last()?;
        let consumed = input.len() - tail.len();
        let count = 1 + lines.len();
        self.finish_grapheme();
        self.vt.screen.write_hosted_palette_line(
            self.history_row_limit != 0,
            input,
            &first.spans[..usize::from(first.count)],
            usize::from(first.cells),
            first.erased,
        );
        // The surviving bottom row was just painted. Each outgoing row is
        // already present before any of the later lines reaches the grid.
        if self.history_row_limit != 0 {
            self.archive_top_rows(count);
        }
        self.vt.screen.grid.scroll_certified_palette_rows(
            self.history_row_limit != 0,
            lines.iter().map(|line| {
                (
                    &input[usize::from(line.input_start)..],
                    &line.spans[..usize::from(line.count)],
                    usize::from(line.cells),
                    line.erased,
                )
            }),
            || RowSources::allocate(&mut self.row_sources),
        );
        self.commit_palette_line(last, consumed);
        Some(consumed)
    }

    fn commit_palette_line(&mut self, line: &PaletteLine, consumed: usize) {
        semantics::reset_hosted_sgr(&mut self.vt.screen, self.underline_pen.as_mut());
        let pen = line.pen.cell();
        self.vt.screen.current_fg = pen.foreground;
        self.vt.screen.current_flags = pen.flags;
        self.vt.screen.last_printed_char = Some(line.last);
        if let Some(input) = &mut self.graphemes {
            input.clear_last_cluster();
        }
        self.vt.parser.consume_hosted_ground_text(consumed);
        self.vt.parser.clear_repeat_source_at_ground();
        self.vt.screen.carriage_return();
    }

    // The preceding SGR closed the active grapheme. Validate and decode
    // each wide glyph once, keeping the write conditional on a full reset.
    #[inline(never)]
    fn try_print_styled_wide(&mut self, tail: &[u8]) -> Option<usize> {
        let screen = &self.vt.screen;
        if self.command_blocks.is_some()
            || screen.pending_wrap
            || screen.insert_mode
            || !screen.ascii_graphics()
            || screen.single_shift_pending()
            || screen.has_partial_horizontal_margins()
        {
            return None;
        }
        let mut glyphs = ['\0'; 16];
        let mut prefix = 0;
        let mut count = 0;
        for slot in &mut glyphs {
            let [a @ (0xe3..=0xed | 0xef..=0xf0), b @ 0x80..=0xbf, c @ 0x80..=0xbf, ..] =
                tail[prefix..]
            else {
                break;
            };
            // E3 or higher rules out overlong triples. Both continuation
            // bytes were checked above and from_u32 rejects surrogates.
            // Let the standard decoder check F0's tighter second-byte range.
            let ch = if a == 0xf0 {
                std::str::from_utf8(tail.get(prefix..prefix + 4)?)
                    .ok()?
                    .chars()
                    .next()?
            } else {
                char::from_u32(
                    (u32::from(a & 15) << 12) | (u32::from(b & 63) << 6) | u32::from(c & 63),
                )?
            };
            if !(graphemes::is_fixed_wide_cjk(ch)
                || (count == 0 && graphemes::is_fixed_wide_emoticon(ch)))
            {
                return None;
            }
            *slot = ch;
            prefix += ch.len_utf8();
            count += 1;
        }
        let rest = &tail[prefix..];
        let len = crate::parser::printable_ascii_prefix(
            &rest[..rest
                .len()
                .min(crate::parser::HOSTED_UTF8_LOOKAHEAD - prefix)],
        );
        let reset = self.vt.parser.hosted_sgr_reset_len(&rest[len..])?;
        let limit = screen.write_column_limit();
        if count == 0 {
            return None;
        }
        if len == 0 {
            // The fixed-width writer requires a pair. As with ASCII
            // suffixes, keep the right margin on the streaming path.
            if count < 2 || screen.cursor_col + 2 * count >= limit {
                return None;
            }
            self.place_fixed_run::<2, false>(&glyphs[..count], limit);
        } else if !self.place_wide_ascii(&glyphs[..count], &rest[..len], limit) {
            return None;
        }
        let consumed = prefix + len + reset;
        self.vt.parser.consume_hosted_ground_text(consumed);
        self.finish_grapheme();
        semantics::reset_hosted_sgr(&mut self.vt.screen, self.underline_pen.as_mut());
        self.vt.parser.set_repeat_source(false);
        Some(consumed)
    }

    // A complete reset closes the final graphic even when a digit or
    // punctuation could otherwise start a keycap in a later feed.
    #[inline(never)]
    fn try_print_styled_ascii_reset(&mut self, tail: &[u8], palette: bool) -> usize {
        let Some(graphemes) = self.graphemes.as_mut() else {
            return 0;
        };
        debug_assert!(graphemes.active.is_none() && graphemes.provisional.is_none());
        let screen = &self.vt.screen;
        let limit = screen.write_column_limit();
        if screen.pending_wrap
            || screen.insert_mode
            || !screen.ascii_graphics()
            || screen.single_shift_pending()
            || screen.grid.has_print_checkpoint_metadata(screen.cursor_row)
        {
            return 0;
        }
        let Some((len, total)) = self
            .vt
            .parser
            .take_hosted_ascii_reset_span(tail, limit - screen.cursor_col)
        else {
            return 0;
        };
        let (row, start) = (self.vt.screen.cursor_row, self.vt.screen.cursor_col);
        if palette {
            self.vt
                .screen
                .write_hosted_palette_ascii_in_row(&tail[..len], limit);
        } else {
            self.vt
                .screen
                .write_hosted_ascii_in_row::<false>(&tail[..len], limit);
        }
        graphemes.clear_last_cluster();
        self.apply_row_underline(row, start..start + len);
        self.vt.screen.last_printed_char = Some(char::from(tail[len - 1]));
        semantics::reset_hosted_sgr(&mut self.vt.screen, self.underline_pen.as_mut());
        self.vt.parser.set_repeat_source(false);
        total
    }

    #[inline(never)]
    fn print_hosted_sgr_cells(&mut self, mut tail: &[u8], params: &mut [u16]) -> usize {
        let mut consumed = 1;
        // A complete short SGR changes the pen, never the character set,
        // margins or insert mode. Keep this run on one physical row.
        let screen = &self.vt.screen;
        let limit = screen.write_column_limit();
        if !screen.insert_mode && screen.ascii_graphics() && !screen.single_shift_pending() {
            // Repairing a wide glyph can materialize copy padding.
            while !self.vt.screen.pending_wrap
                && self.vt.screen.cursor_col < limit
                && !self
                    .vt
                    .screen
                    .grid
                    .has_print_checkpoint_metadata(self.vt.screen.cursor_row)
            {
                let Some(extra) = self.try_print_before_short_sgr(tail, params, limit) else {
                    break;
                };
                consumed += extra;
                tail = &tail[1 + extra..];
                if !self.vt.parser.take_hosted_sgr_cell(tail) {
                    return consumed;
                }
                consumed += 1;
            }
        }
        if self.vt.screen.insert_mode || !self.try_print_ascii_row::<false>(&tail[..1]) {
            self.print(char::from(tail[0]));
        }
        consumed
    }

    #[inline]
    fn try_print_before_short_sgr(
        &mut self,
        tail: &[u8],
        params: &mut [u16],
        limit: usize,
    ) -> Option<usize> {
        let [byte @ b'!'..=b'~', 0x1b, b'[', body @ ..] = tail else {
            return None;
        };
        let graphemes = self.graphemes.as_mut()?;
        debug_assert!(graphemes.active.is_none() && graphemes.provisional.is_none());
        // Only a fully admitted rendition change proves that this graphic
        // cannot grow with later input. Paint using the preceding rendition.
        let (raw, count) = self.vt.parser.take_hosted_sgr(body, params)?;
        let ch = char::from(*byte);
        let (row, printed) = self.vt.screen.write_hosted_fitting_graphic(ch, 1, limit);
        graphemes.clear_last_cluster();
        self.apply_row_underline(row, printed);
        self.vt.screen.last_printed_char = Some(ch);
        semantics::apply_hosted_short_sgr(
            &mut self.vt.screen,
            &params[..count],
            self.underline_pen.as_mut(),
        );
        Some(raw.len() + 3)
    }

    #[inline(never)]
    fn dispatch_hosted_hyperlink(&mut self, fields: &[u8]) -> usize {
        if self.hyperlinks.is_none() || self.needs_text_observation() {
            return 0;
        }
        let Some((fields, consumed)) = self.vt.parser.take_hosted_osc8(fields) else {
            return 0;
        };
        self.finish_grapheme();
        if let Some((policy, table)) = &mut self.hyperlinks {
            self.vt.screen.current_hyperlink = std::str::from_utf8(fields)
                .map_or(HyperlinkId::NONE, |fields| {
                    table.apply_osc8(fields, *policy)
                });
        }
        self.vt.parser.set_repeat_source(false);
        consumed
    }

    #[inline(never)]
    fn try_print_han_prefix(
        &mut self,
        input: &[u8],
        offset: usize,
        source_base: Option<u64>,
    ) -> usize {
        const MIN_GLYPHS: usize = 4;
        let screen = &self.vt.screen;
        if !graphemes::CORE_HAN_HAS_FIXED_LAYOUT
            || screen.pending_wrap
            || screen.insert_mode
            || self
                .graphemes
                .as_ref()
                .is_some_and(|input| input.active.is_some())
            || !self.vt.parser.admits_hosted_utf8()
        {
            return 0;
        }
        let limit = screen.write_column_limit();
        let room = (limit - screen.cursor_col) / 2;
        if room < MIN_GLYPHS {
            return 0;
        }
        // The core Han block spans E4 B8 80 through E9 BF BF. Validate
        // each UTF-8 triple as it is decoded and leave the rest to the parser.
        let mut glyphs = ['\0'; crate::parser::HOSTED_UTF8_LOOKAHEAD / 3];
        let capacity = room.min(glyphs.len());
        let mut count = 0;
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("avx2") {
            // SAFETY: Runtime dispatch checks the required feature.
            count = unsafe { han_avx2::decode(input, &mut glyphs[..capacity]) };
        }
        for (slot, triple) in glyphs[count..capacity]
            .iter_mut()
            .zip(input[count * 3..].chunks_exact(3))
        {
            let [lead, middle, tail] = [triple[0], triple[1], triple[2]];
            if !(0xe4..=0xe9).contains(&lead)
                || !(0x80..=0xbf).contains(&middle)
                || !(0x80..=0xbf).contains(&tail)
                || lead == 0xe4 && middle < 0xb8
            {
                break;
            }
            let scalar = (u32::from(lead & 0x0f) << 12)
                | (u32::from(middle & 0x3f) << 6)
                | u32::from(tail & 0x3f);
            *slot = char::from_u32(scalar).expect("validated core Han scalar");
            count += 1;
        }
        if count < MIN_GLYPHS {
            return 0;
        }
        let consumed = count * 3;
        self.observe_command_event(&Event::Print(glyphs[0]), offset + 3, source_base);
        self.commit_fixed_run::<2>(&glyphs[..count], limit, offset + 3, source_base);
        self.vt.parser.consume_hosted_ground_text(consumed);
        self.vt.parser.set_repeat_source(true);
        consumed
    }

    // Each admitted glyph occupies two columns, but its UTF-8 encoding
    // can span three or four bytes. Return both counts separately.
    fn collect_cjk(dst: &mut [char], text: &str) -> (usize, usize) {
        let mut used = 0;
        let mut count = 0;
        for (slot, ch) in dst.iter_mut().zip(text.chars()) {
            if ch.is_ascii() || !graphemes::is_fixed_wide_cjk(ch) {
                break;
            }
            *slot = ch;
            used += ch.len_utf8();
            count += 1;
        }
        (count, used)
    }

    #[inline(never)]
    fn try_print_following_cjk(
        &mut self,
        first: char,
        rest: &str,
        first_end: usize,
        source_base: Option<u64>,
    ) -> usize {
        let screen = &self.vt.screen;
        if screen.pending_wrap || screen.insert_mode {
            return 0;
        }
        let limit = screen.write_column_limit();
        let start = screen.cursor_col;
        let room = (limit - start) / 2;
        if room < 2 {
            return 0;
        }
        // The parser bounds its UTF-8 span. Process at most one row per write.
        let mut glyphs = [first; 43];
        let (extra, consumed) = Self::collect_cjk(&mut glyphs[1..room.min(43)], rest);
        let count = 1 + extra;
        if count < 2 {
            return 0;
        }
        let tail = &rest.as_bytes()[consumed..];
        if matches!(tail.first(), Some(b' '..=b'~'))
            && !self.needs_text_observation()
            && screen.ascii_graphics()
            && !screen.single_shift_pending()
            && !screen.has_partial_horizontal_margins()
        {
            let mut len = crate::parser::printable_ascii_prefix(tail);
            if graphemes::ascii_may_grow(tail[len - 1]) {
                len -= 1;
            }
            if len != 0 && matches!(tail.get(len), Some(0xe3..=0xed | 0xef..=0xf0)) {
                let batch = self.try_print_cjk_ascii_batch(
                    &mut glyphs,
                    count,
                    &rest[consumed..],
                    len,
                    limit,
                );
                if batch != 0 {
                    return consumed + batch;
                }
            }
            if len != 0 && self.place_wide_ascii(&glyphs[..count], &tail[..len], limit) {
                return consumed + len;
            }
        }
        self.commit_fixed_run::<2>(&glyphs[..count], limit, first_end, source_base);
        consumed
    }

    // Reuse the first run's scratch space for subsequent CJK words.
    // An ASCII suffix always breaks before the next admitted glyph.
    #[inline(never)]
    fn try_print_cjk_ascii_batch(
        &mut self,
        glyphs: &mut [char],
        count: usize,
        rest: &str,
        len: usize,
        limit: usize,
    ) -> usize {
        const MAX_GROUPS: usize = 16;
        let (first, mut available) = glyphs.split_at_mut(count);
        let mut groups = smallvec::SmallVec::<[(&[char], &[u8]); MAX_GROUPS]>::new();
        groups.push((first, &rest.as_bytes()[..len]));
        let room = limit - self.vt.screen.cursor_col;
        let mut width = 2 * count + len;
        let mut at = len;
        while groups.len() < MAX_GROUPS && width + 3 < room {
            let (wide, consumed) = Self::collect_cjk(available, &rest[at..]);
            if wide == 0 {
                break;
            }
            let start = at + consumed;
            let tail = &rest.as_bytes()[start..];
            let mut n = crate::parser::printable_ascii_prefix(tail);
            if n != 0 && graphemes::ascii_may_grow(tail[n - 1]) {
                n -= 1;
            }
            if n == 0 || width + 2 * wide + n >= room {
                break;
            }
            let (head, vacant) = available.split_at_mut(wide);
            groups.push((head, &tail[..n]));
            available = vacant;
            at = start + n;
            width += 2 * wide + n;
        }
        if groups.len() < 2 {
            return 0;
        }
        if self.place_wide_ascii_runs(
            groups.iter().copied(),
            width,
            rest.as_bytes()[at - 1],
            limit,
        ) {
            at
        } else {
            0
        }
    }

    #[inline(never)]
    fn try_print_following_narrow(
        &mut self,
        first: char,
        rest: &str,
        first_end: usize,
        source_base: Option<u64>,
        mixed_ascii: bool,
    ) -> usize {
        let screen = &self.vt.screen;
        if screen.pending_wrap || screen.insert_mode {
            return 0;
        }
        let limit = screen.write_column_limit();
        let room = limit - screen.cursor_col;
        if room < 2 {
            return 0;
        }
        let mut glyphs = ['\0'; 64];
        glyphs[0] = first;
        let mut count = 1;
        let mut remaining = rest.as_bytes();
        for slot in &mut glyphs[1..room.min(64)] {
            match remaining {
                // ASCII keycap bases still need the streaming writer.
                [byte @ b' '..=b'~', rest @ ..]
                    if mixed_ascii && !graphemes::ascii_may_grow(*byte) =>
                {
                    *slot = char::from(*byte);
                    remaining = rest;
                }
                [lead @ 0xc3..=0xd9, tail, rest @ ..] => {
                    // The validated str supplies a full two-byte scalar.
                    let scalar = (u32::from(lead & 0x1f) << 6) | u32::from(tail & 0x3f);
                    let ch = char::from_u32(scalar).expect("two-byte scalar");
                    if !graphemes::is_fixed_narrow(ch) {
                        break;
                    }
                    *slot = ch;
                    remaining = rest;
                }
                _ => break,
            }
            count += 1;
        }
        let consumed = rest.len() - remaining.len();
        if count < 2 {
            return 0;
        }
        let glyphs = &glyphs[..count];
        if consumed == (count - 1) * 2 {
            self.commit_fixed_run::<1>(glyphs, limit, first_end, source_base);
        } else {
            self.place_fixed_run::<1, true>(glyphs, limit);
        }
        consumed
    }

    fn commit_fixed_run<const WIDTH: usize>(
        &mut self,
        glyphs: &[char],
        limit: usize,
        first_end: usize,
        source_base: Option<u64>,
    ) {
        if self.needs_text_observation() {
            let mut end = first_end;
            for &ch in &glyphs[1..] {
                end += ch.len_utf8();
                self.observe_command_event(&Event::Print(ch), end, source_base);
            }
        }
        self.place_fixed_run::<WIDTH, false>(glyphs, limit);
    }

    fn place_fixed_run<const WIDTH: usize, const MIXED_ASCII: bool>(
        &mut self,
        glyphs: &[char],
        limit: usize,
    ) {
        let row = self.vt.screen.cursor_row;
        let start = self.vt.screen.cursor_col;
        let end = start + glyphs.len() * WIDTH;
        self.vt
            .screen
            .write_hosted_fixed_run::<WIDTH, MIXED_ASCII>(glyphs, limit);
        if let Some(input) = &mut self.graphemes {
            input.active = Some(GraphicPosition {
                row,
                col: end - WIDTH,
                width: WIDTH,
            });
            input.clear_provisional();
            input.clear_last_cluster();
        }
        self.apply_row_underline(row, start..end);
        self.vt.screen.last_printed_char = glyphs.last().copied();
    }

    #[inline(never)]
    fn try_attach_combining_marks(&mut self, tail: &str, base: char, mixed_ascii: bool) -> usize {
        let bytes = tail.as_bytes();
        let Some(input) = &mut self.graphemes else {
            return 0;
        };
        let Some(anchor) = input.active else {
            return 0;
        };
        if anchor.width != 1 || input.last_cluster.is_some() || input.provisional.is_some() {
            return 0;
        }
        // Each pair in this range is a Unicode 17 Extend scalar after a
        // plain ASCII letter. Bound the committed result to one cluster.
        let end = bytes
            .chunks_exact(2)
            .take((MAX_CLUSTER_BYTES - 1) / 2)
            .take_while(|pair| matches!(pair, [0xcc, _] | [0xcd, 0x80..=0xaf]))
            .count()
            * 2;
        if end == 0 {
            return 0;
        }
        let mut buffer = [0; MAX_CLUSTER_BYTES];
        buffer[0] = base as u8;
        buffer[1..=end].copy_from_slice(&bytes[..end]);
        // The caller has validated the bytes and both slice ends are boundaries.
        let text = unsafe { std::str::from_utf8_unchecked(&buffer[..=end]) };
        let Some(stored) =
            self.vt
                .screen
                .grid
                .set_cluster_text_with(anchor.row, anchor.col, text.len(), || {
                    ClusterText::short(text).unwrap_or_else(|| input.cache.share_text(text).into())
                })
        else {
            // A shorter prefix could still fit the row budget.
            return 0;
        };
        input.last_cluster = Some(RetainedGrapheme {
            text: stored,
            width: 1,
            attached: true,
        });
        let rest = &bytes[end..];
        if !mixed_ascii || rest.len() < 6 || !rest[0].is_ascii() {
            return end;
        }
        if matches!(rest, [b'a'..=b'z' | b'A'..=b'Z', 0xcc | 0xcd, ..]) {
            end + self.try_print_marked_letters::<false>(&tail[end..])
        } else if rest.len() >= 16 && rest[..16].is_ascii() {
            end
        } else {
            end + self.try_print_marked_letters::<true>(&tail[end..])
        }
    }

    /// The preceding base and its combining marks were already committed.
    /// Group the following clusters only when each fits this row.
    #[inline(never)]
    fn try_print_marked_letters<const SPACED: bool>(&mut self, text: &str) -> usize {
        const MAX_RUN: usize = 32;
        let screen = &self.vt.screen;
        let (row, col) = (screen.cursor_row, screen.cursor_col);
        let limit = screen.write_column_limit();
        if screen.pending_wrap || screen.insert_mode || screen.has_partial_horizontal_margins() {
            return 0;
        }
        // Plain cells can separate marked letters when appending. Over
        // existing annotations, preserve the dense-only rule: deleting old
        // marks in a gap could change the peak capacity of scalar writes.
        if SPACED
            && screen
                .grid
                .row_annotations(row)
                .is_some_and(|line| line.end() > col)
        {
            return 0;
        }
        let mut letters = [0u8; MAX_RUN];
        let mut clusters = smallvec::SmallVec::<[&str; MAX_RUN]>::new();
        let mut offsets = [0u8; MAX_RUN];
        let mut at = 0;
        let mut consumed = 0;
        for (column, next) in letters
            .iter_mut()
            .take(limit.saturating_sub(col))
            .enumerate()
        {
            let Some(&base @ b' '..=b'~') = text.as_bytes().get(at) else {
                break;
            };
            *next = base;
            let mut end = at + 1;
            while end - at <= MAX_CLUSTER_BYTES
                && matches!(
                    &text.as_bytes()[end..],
                    [0xcc, _, ..] | [0xcd, 0x80..=0xaf, ..]
                )
            {
                end += 2;
            }
            if SPACED && end == at + 1 {
                at = end;
                continue;
            }
            if end == at + 1 || end - at > MAX_CLUSTER_BYTES || !base.is_ascii_alphabetic() {
                break;
            }
            if SPACED {
                offsets[clusters.len()] = column as u8;
                consumed = end;
            }
            clusters.push(&text[at..end]);
            at = end;
        }
        // Stop at the last marked head. The next ASCII run, including any
        // provisional keycap base at its end, remains with the normal writer.
        if clusters.len() < 2 {
            return 0;
        }
        let (count, consumed) = if SPACED {
            (usize::from(offsets[clusters.len() - 1]) + 1, consumed)
        } else {
            (clusters.len(), at)
        };
        let bytes = consumed - (count - clusters.len());
        let columns = col..col + count;
        if !screen
            .grid
            .can_write_marked_letters(row, columns.clone(), bytes)
            || !self.try_print_ascii_row::<false>(&letters[..count])
        {
            return 0;
        }
        let input = self.graphemes.as_mut().expect("admitted grapheme mode");
        let texts = clusters.iter().enumerate().map(|(i, text)| {
            (
                if SPACED { usize::from(offsets[i]) } else { i },
                ClusterText::short(text).unwrap_or_else(|| input.cache.share_text(text).into()),
            )
        });
        let last = self
            .vt
            .screen
            .grid
            .attach_marked_letters(row, columns, texts);
        input.last_cluster = Some(RetainedGrapheme {
            text: last,
            width: 1,
            attached: true,
        });
        consumed
    }

    #[inline(never)]
    fn try_print_complete_emoji<'a>(
        &mut self,
        text: &'a str,
        base: char,
        fuse_space: bool,
        closed_tail: bool,
    ) -> Option<(&'a str, bool)> {
        let screen = &self.vt.screen;
        let limit = screen.grid.cols();
        let (row, col) = (screen.cursor_row, screen.cursor_col);
        if screen.pending_wrap
            || screen.insert_mode
            || screen.has_partial_horizontal_margins()
            || col + 2 > limit
        {
            return None;
        }
        let annotations = screen.grid.row_annotations(row);
        if screen.grid.get(row, col).flags.wide_continuation() {
            return None;
        }
        let input = self.graphemes.as_mut()?;
        let index = input.cache.emoji_bucket(base);
        let hit = input.cache.emoji[index]
            .iter()
            .enumerate()
            .find_map(|(way, entry)| {
                let cached = entry.as_ref()?;
                let following = cached.match_prefix(text, closed_tail)?;
                Some((way, cached.text.len(), following, cached.paint))
            });
        let (cluster, following, paint) = if let Some((_, len, following, paint)) = hit {
            (&text[..len], following, paint)
        } else {
            let (cluster, following, second) =
                graphemes::complete_emoji_boundary(text, base, closed_tail)?;
            let (width, can_change) = if base.is_ascii() {
                (1, graphemes::ascii_may_grow(base as u8))
            } else {
                input.cache.scalars.natural_layout(base)
            };
            // A wide emoji changes width only on a text selector. A narrow
            // emoji is eligible once its first extension proves widening.
            let paint = match width {
                2 if second != '\u{fe0e}' && can_change => CompleteEmojiPaint::ProvisionalWide,
                2 if second != '\u{fe0e}' => CompleteEmojiPaint::Wide,
                1 if can_change
                    && graphemes::widens_cluster(
                        &cluster[..base.len_utf8() + second.len_utf8()],
                    ) =>
                {
                    CompleteEmojiPaint::Widened
                }
                _ => return None,
            };
            (cluster, following, paint)
        };
        if following.is_some_and(|ch| ch.is_ascii())
            && (!screen.ascii_graphics() || screen.single_shift_pending())
        {
            return None;
        }
        // Use the same nominal span as the width-change preflight. Every
        // prefix fits even when an adjacent wide partner frees more bytes.
        if annotations
            .is_some_and(|line| !line.can_store_after_displacing(col..col + 2, cluster.len()))
        {
            return None;
        }
        let may_replace = annotations.is_some_and(|line| line.end() >= col);
        let fuse_space = fuse_space
            && matches!(&text.as_bytes()[cluster.len()..], [b' ', 0x80..=0xff, ..])
            && self
                .underline_pen
                .as_ref()
                .is_none_or(|pen| pen.current == Color::Default);
        if fuse_space && col + 6 < limit {
            if let Some((way, ..)) = hit {
                if let Some(bytes) =
                    self.try_write_cached_emoji_batch(text, base, index, way, cluster.len())
                {
                    return Some((&text[..bytes - 1], true));
                }
            }
        }
        let screen = &self.vt.screen;
        let annotations = screen.grid.row_annotations(row);
        let input = self.graphemes.as_mut().expect("admitted grapheme mode");
        let saved_annotations = match paint {
            CompleteEmojiPaint::Wide => None,
            CompleteEmojiPaint::ProvisionalWide => {
                let span = screen.grid.expanded_wide_span(row, col..col + 2);
                let needed = annotations.is_some_and(|line| line.end() > span.start);
                if needed
                    && !self
                        .vt
                        .screen
                        .grid
                        .prepare_partial_annotations_copy(row, span)
                {
                    self.vt.screen.grid.row_annotations(row).cloned()
                } else {
                    None
                }
            }
            CompleteEmojiPaint::Widened => {
                // The narrow paint would have dropped the previous checkpoint
                // before restoring the row and writing the final wide glyph.
                input.clear_provisional();
                None
            }
        };
        // A completed in-place overwrite can use the cache's reference
        // directly. Only deferred inserts need another owned reference.
        let cache_text = hit.is_none().then(|| {
            ClusterText::short(cluster).unwrap_or_else(|| Arc::<str>::from(cluster).into())
        });
        let stored = if let Some((way, ..)) = hit {
            &input.cache.emoji[index][way].as_ref().unwrap().text
        } else {
            cache_text.as_ref().unwrap()
        };
        // A literal separator can share the row write when no command
        // observer needs its own event, and the annotation only appends.
        let consumed_space = fuse_space
            && !may_replace
            && self
                .vt
                .screen
                .try_write_hosted_emoji_spaces(std::iter::once(base), None, limit)
                != 0;
        let (row, printed, write) = if consumed_space {
            (row, col..col + 3, None)
        } else if may_replace {
            self.vt
                .screen
                .write_hosted_fitting_cluster(base, limit, stored)
        } else {
            let (row, printed) = self.vt.screen.write_hosted_fitting_graphic(base, 2, limit);
            (row, printed, None)
        };
        let pending = (!may_replace || write.is_some()).then(|| stored.clone());
        // The next scalar or a complete control proves the cluster is closed.
        // The row owns the cluster text. Keep no transient extension state.
        input.active = consumed_space.then_some(GraphicPosition {
            row,
            col: col + 2,
            width: 1,
        });
        input.clear_provisional();
        input.clear_last_cluster();
        self.apply_row_underline(row, printed);
        self.vt.screen.last_printed_char = Some(if consumed_space { ' ' } else { base });
        match (pending, write) {
            (Some(text), Some(write)) => self
                .vt
                .screen
                .grid
                .write_cluster_text(row, col, write, text),
            (Some(text), None) => self.vt.screen.grid.append_painted_cluster(row, col, text),
            _ => self.vt.screen.grid.retire_fresh_copy_origin(row),
        }
        let input = self.graphemes.as_mut().expect("admitted grapheme mode");
        // Keep the same row sharing through the annotation write as a
        // provisional wide glyph. This preserves the charged Vec capacity.
        drop(saved_annotations);
        let bucket = &mut input.cache.emoji[index];
        if let Some(text) = cache_text {
            bucket[1] = bucket[0].replace(CompleteEmoji {
                text,
                following,
                simple_tail: graphemes::emoji_cache_simple_tail(cluster),
                paint,
            });
        } else if let Some((1, ..)) = hit {
            bucket.swap(0, 1);
        }
        self.vt.parser.set_repeat_source(true);
        Some((cluster, consumed_space))
    }

    #[inline(never)]
    fn try_write_cached_emoji_batch(
        &mut self,
        text: &str,
        base: char,
        first_index: usize,
        first_way: usize,
        first_len: usize,
    ) -> Option<usize> {
        const MAX_BATCH: usize = 16;
        let screen = &self.vt.screen;
        let limit = screen.grid.cols();
        let (row, col) = (screen.cursor_row, screen.cursor_col);
        if col + 6 >= limit {
            return None;
        }
        let input = self.graphemes.as_ref().expect("admitted emoji write");
        let room = ((limit - col - 1) / 3).min(MAX_BATCH);
        let bytes_available = screen
            .grid
            .row_annotations(row)
            .map_or(usize::MAX, |annotations| annotations.available_text_bytes());
        let first = CachedEmojiHit {
            base,
            bucket: first_index as u8,
            way: first_way as u8,
            len: first_len as u8,
        };
        let mut hits = [first; MAX_BATCH];
        let mut count = 1;
        let mut text_bytes = first_len;
        let mut consumed = first_len + 1;
        while count < room {
            let Some(hit) = Self::cached_emoji_after_separator(&input.cache, &text[consumed..])
            else {
                break;
            };
            let len = usize::from(hit.len);
            if text_bytes + len > bytes_available {
                break;
            }
            hits[count] = hit;
            count += 1;
            text_bytes += len;
            consumed += len + 1;
        }
        if count < 2 {
            return None;
        }
        self.paint_cached_emoji_run(&hits[..count], limit)
    }

    #[inline]
    fn cached_emoji_after_separator(cache: &GraphemeCache, text: &str) -> Option<CachedEmojiHit> {
        let base = text.chars().next()?;
        // A regional indicator also breaks after a literal space, outside
        // an RI pair. Other possible extensions still use the scalar path.
        if !matches!(base, '\u{1f1e6}'..='\u{1f1ff}')
            && !graphemes::emoji_cache_simple_following(base)
        {
            return None;
        }
        let bucket = cache.emoji_bucket(base);
        cache.emoji[bucket]
            .iter()
            .enumerate()
            .find_map(|(way, entry)| {
                let cached = entry.as_ref()?;
                let len = cached.text.len();
                if !cached.matches_space_separated_prefix(text) {
                    return None;
                }
                Some(CachedEmojiHit {
                    base,
                    bucket: bucket as u8,
                    way: way as u8,
                    len: len as u8,
                })
            })
    }

    #[inline]
    fn paint_cached_emoji_run(&mut self, hits: &[CachedEmojiHit], limit: usize) -> Option<usize> {
        let (row, col) = (self.vt.screen.cursor_row, self.vt.screen.cursor_col);
        let replace = if let Some(old) = self
            .vt
            .screen
            .grid
            .row_annotations(row)
            .filter(|line| line.end() > col)
        {
            Some(old.emoji_run(col, hits.len())?)
        } else {
            None
        };
        let written = self.vt.screen.try_write_hosted_emoji_spaces(
            hits.iter().map(|hit| hit.base),
            replace,
            limit,
        );
        if written == 0 {
            return None;
        }
        let hits = &hits[..written];
        let input = self.graphemes.as_mut().expect("admitted emoji write");
        // Release the previous glyph's checkpoint before changing the row
        // annotations, as on the single-cluster paint path.
        input.clear_provisional();
        input.clear_last_cluster();
        let texts = hits.iter().map(|hit| {
            &input.cache.emoji[usize::from(hit.bucket)][usize::from(hit.way)]
                .as_ref()
                .expect("cache hit")
                .text
        });
        if let Some(plan) = replace {
            self.vt
                .screen
                .grid
                .replace_painted_clusters(row, col, plan, texts);
        } else {
            self.vt
                .screen
                .grid
                .append_painted_clusters(row, col, texts.cloned());
        }
        // The last hit in each bucket determines its final cache order.
        let mut seen = 0u32;
        for hit in hits.iter().rev() {
            let bit = 1 << hit.bucket;
            if seen & bit == 0 && hit.way != 0 {
                input.cache.emoji[usize::from(hit.bucket)].swap(0, usize::from(hit.way));
            }
            seen |= bit;
        }
        input.active = Some(GraphicPosition {
            row,
            col: col + 3 * written - 1,
            width: 1,
        });
        self.vt.screen.last_printed_char = Some(' ');
        self.vt.parser.set_repeat_source(true);
        Some(hits.iter().map(|hit| usize::from(hit.len) + 1).sum())
    }

    fn try_print_wide_ascii(&mut self, ch: char, rest: &str) -> usize {
        let screen = &self.vt.screen;
        if screen.pending_wrap || screen.insert_mode || screen.has_partial_horizontal_margins() {
            return 0;
        }
        let mut len = crate::parser::printable_ascii_prefix(rest.as_bytes());
        if len < 2 {
            return 0;
        }
        if graphemes::ascii_may_grow(rest.as_bytes()[len - 1]) {
            // Keep the final scalar on the streaming path. Its preceding
            // ASCII scalar has a known boundary, even if it is a keycap base.
            len -= 1;
            if len < 2 {
                return 0;
            }
        }
        let limit = screen.write_column_limit();
        if screen.cursor_col + 2 + len >= limit {
            return 0;
        }
        let stable = (graphemes::is_fixed_wide_cjk(ch) || graphemes::is_fixed_wide_emoticon(ch))
            || self.graphemes.as_mut().is_some_and(|input| {
                input.cache.scalars.natural_layout(ch) == (2, false)
                    && input
                        .cache
                        .scalars
                        .scalar_extension(
                            ch,
                            char::from(rest.as_bytes()[0]),
                            &mut [0; MAX_CLUSTER_BYTES + 4],
                        )
                        .is_none()
            });
        if !stable {
            return 0;
        }
        if matches!(rest.as_bytes().get(len), Some(0xe3..=0xed | 0xef..=0xf0)) {
            let batch = self.try_print_wide_ascii_batch(ch, rest, len, limit);
            if batch != 0 {
                return batch;
            }
        }
        if self.place_wide_ascii(&[ch], &rest.as_bytes()[..len], limit) {
            len
        } else {
            0
        }
    }

    // The first glyph and the printable suffix are already admitted.
    // Every additional wide head breaks from the preceding ASCII scalar.
    // Keep a possible trailing keycap base on the streaming path.
    #[inline(never)]
    fn try_print_wide_ascii_batch(
        &mut self,
        first: char,
        rest: &str,
        len: usize,
        limit: usize,
    ) -> usize {
        const MAX_GROUPS: usize = 16;
        let mut groups = smallvec::SmallVec::<[(char, &[u8]); MAX_GROUPS]>::new();
        groups.push((first, &rest.as_bytes()[..len]));
        let room = limit - self.vt.screen.cursor_col;
        let mut width = 2 + len;
        let mut at = len;
        while groups.len() < MAX_GROUPS {
            let Some(ch) = rest[at..].chars().next() else {
                break;
            };
            if !graphemes::is_fixed_wide_cjk(ch) && !graphemes::is_fixed_wide_emoticon(ch) {
                break;
            }
            let start = at + ch.len_utf8();
            let tail = &rest.as_bytes()[start..];
            let mut n = crate::parser::printable_ascii_prefix(tail);
            if n != 0 && graphemes::ascii_may_grow(tail[n - 1]) {
                n -= 1;
            }
            if n == 0 || width + 2 + n >= room {
                break;
            }
            groups.push((ch, &tail[..n]));
            at = start + n;
            width += 2 + n;
        }
        if groups.len() < 2 {
            return 0;
        }
        let runs = groups
            .iter()
            .map(|(ch, bytes)| (std::slice::from_ref(ch), *bytes));
        if self.place_wide_ascii_runs(runs, width, rest.as_bytes()[at - 1], limit) {
            at
        } else {
            0
        }
    }

    fn place_wide_ascii(&mut self, glyphs: &[char], bytes: &[u8], limit: usize) -> bool {
        self.place_wide_ascii_runs(
            std::iter::once((glyphs, bytes)),
            2 * glyphs.len() + bytes.len(),
            bytes[bytes.len() - 1],
            limit,
        )
    }

    fn place_wide_ascii_runs<'a>(
        &mut self,
        runs: impl ExactSizeIterator<Item = (&'a [char], &'a [u8])>,
        width: usize,
        last: u8,
        limit: usize,
    ) -> bool {
        let (row, col) = (self.vt.screen.cursor_row, self.vt.screen.cursor_col);
        if !self
            .vt
            .screen
            .try_write_hosted_wide_ascii(runs, width, limit)
        {
            return false;
        }
        let end = self.vt.screen.cursor_col;
        if let Some(input) = &mut self.graphemes {
            input.active = Some(GraphicPosition {
                row,
                col: end - 1,
                width: 1,
            });
            input.clear_provisional();
            input.clear_last_cluster();
        }
        self.apply_row_underline(row, col..end);
        self.vt.screen.last_printed_char = Some(char::from(last));
        self.vt.parser.set_repeat_source(true);
        true
    }

    #[inline(never)]
    fn dispatch_hosted_utf8_text(
        &mut self,
        input: &[u8],
        offset: usize,
        source_base: Option<u64>,
        allow_replay: bool,
    ) -> usize {
        // A dense run must supply at least four Han triples. Test the lead
        // bytes before calling its decoder on a mixed-text span.
        if matches!(
            input,
            [
                0xe4..=0xe9,
                _,
                _,
                0xe4..=0xe9,
                _,
                _,
                0xe4..=0xe9,
                _,
                _,
                0xe4..=0xe9,
                _,
                _,
                ..
            ]
        ) {
            let run = self.try_print_han_prefix(input, offset, source_base);
            if run != 0 {
                return run;
            }
        }
        // Probe only on a scrolling line, where the next CRLF exposes a new
        // blank row. Leave repaint and other short-fragment paths alone.
        let scrolling_line = allow_replay
            && self.history_row_limit != 0
            && self.vt.screen.cursor_row == self.vt.screen.scroll_region_bottom;
        if scrolling_line {
            if let Some(consumed) = self.try_replay_utf8(input, 0) {
                return consumed;
            }
        }
        let Some(text) = self.vt.parser.hosted_utf8_text(input) else {
            return 0;
        };
        let replay_start = scrolling_line
            .then(|| self.prepare_utf8_replay(input, text.len()))
            .flatten();
        let observing = self.needs_text_observation();
        // Merge text in the literal ASCII charset. Command observers keep
        // the existing separate ASCII and scalar events.
        let mixed_ascii =
            !observing && self.vt.screen.ascii_graphics() && !self.vt.screen.single_shift_pending();
        let mut at = 0;
        let mut preceding_fixed_width = 0;
        let mut known_break = false;
        while at < text.len() {
            let starts_grapheme = std::mem::take(&mut known_break);
            if text.as_bytes()[at].is_ascii() {
                let rest = &text.as_bytes()[at..];
                let len = crate::parser::printable_ascii_prefix(rest);
                let mut bytes = &rest[..len];
                at += len;
                preceding_fixed_width = 0;
                // After a keycap the separator and the next base can arrive
                // as one ASCII run. The growable tail rules out a row write,
                // so emit the same scalar space before checking that base.
                if mixed_ascii
                    && len == 2
                    && bytes[0] == b' '
                    && graphemes::ascii_may_grow(bytes[1])
                    && self.graphemes.is_some()
                    && text[at..].starts_with("\u{fe0f}\u{20e3} ")
                {
                    self.print(' ');
                    bytes = &bytes[1..];
                }
                // A mixed run leaves a possible keycap base at its end. Two
                // plain spaces prove both boundaries, so avoid painting the
                // provisional digit and then restoring it for VS16. Keep the
                // separator in this span so it owns subsequent marks and REP.
                if mixed_ascii
                    && bytes.len() == 1
                    && graphemes::ascii_may_grow(bytes[0])
                    && text[at..].starts_with("\u{fe0f}\u{20e3} ")
                    && matches!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0))
                    && matches!(unicode_width::UNICODE_VERSION, (18, 0, 0))
                    && self.vt.screen.last_printed_char == Some(' ')
                    && self
                        .graphemes
                        .as_ref()
                        .is_some_and(|g| g.last_cluster.is_none())
                    && self.vt.screen.cursor_col + 3 < self.vt.screen.grid.cols()
                {
                    if let Some((cluster, space)) = self.try_print_complete_emoji(
                        &text[at - 1..],
                        char::from(bytes[0]),
                        true,
                        false,
                    ) {
                        at += cluster.len() - 1 + usize::from(space);
                        continue;
                    }
                }
                if observing {
                    self.observe_command_event(&Event::Ascii(bytes), offset + at, source_base);
                }
                self.print_ascii(bytes);
            } else {
                let ch = text[at..].chars().next().expect("remaining UTF-8 scalar");
                let width = ch.len_utf8();
                at += width;
                if observing {
                    self.observe_command_event(&Event::Print(ch), offset + at, source_base);
                }
                let next = text.as_bytes().get(at);
                if matches!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0))
                    && matches!(ch, '\u{300}'..='\u{36f}')
                {
                    if let Some(base) = self
                        .vt
                        .screen
                        .last_printed_char
                        .filter(char::is_ascii_alphabetic)
                    {
                        let start = at - width;
                        let added =
                            self.try_attach_combining_marks(&text[start..], base, mixed_ascii);
                        if added != 0 {
                            let end = start + added;
                            if observing {
                                for (index, scalar) in text[at..end].char_indices() {
                                    self.observe_command_event(
                                        &Event::Print(scalar),
                                        offset + at + index + scalar.len_utf8(),
                                        source_base,
                                    );
                                }
                            }
                            at = end;
                            preceding_fixed_width = 0;
                            continue;
                        }
                    }
                }
                let following_narrow = || {
                    matches!(next, Some(0xc3..=0xd9))
                        || (mixed_ascii && matches!(next, Some(b' '..=b'~')))
                };
                let fixed_width =
                    if graphemes::is_fixed_wide_cjk(ch) || graphemes::is_fixed_wide_emoticon(ch) {
                        2
                    } else if width == 2
                        && (preceding_fixed_width == 1 || following_narrow())
                        && graphemes::is_fixed_narrow(ch)
                    {
                        1
                    } else {
                        0
                    };
                let same_run = fixed_width != 0 && preceding_fixed_width == fixed_width;
                // A single ASCII grapheme also breaks before the admitted fixed-width scalars.
                let fixed_boundary = fixed_width != 0
                    && (same_run
                        || starts_grapheme
                        || self.graphemes.as_ref().is_none_or(|input| {
                            input.active.is_none()
                                || (input.active_cluster().is_none()
                                    && self
                                        .vt
                                        .screen
                                        .last_printed_char
                                        .is_some_and(|ch| ch.is_ascii()))
                        }));
                let consumed = if fixed_boundary {
                    match (fixed_width, next) {
                        (1, _) if following_narrow() => self.try_print_following_narrow(
                            ch,
                            &text[at..],
                            offset + at,
                            source_base,
                            mixed_ascii,
                        ),
                        (2, Some(0xe3..=0xed | 0xef..=0xf0)) => {
                            self.try_print_following_cjk(ch, &text[at..], offset + at, source_base)
                        }
                        _ => 0,
                    }
                } else {
                    0
                };
                let ascii_follows =
                    mixed_ascii && matches!(&text.as_bytes()[at..], [0..=127, 0..=127, ..]);
                if consumed != 0 {
                    at += consumed;
                    preceding_fixed_width = fixed_width;
                    self.vt.parser.set_repeat_source(true);
                } else if fixed_boundary {
                    let fused = if ascii_follows && fixed_width == 2 {
                        self.try_print_wide_ascii(ch, &text[at..])
                    } else {
                        0
                    };
                    if fused != 0 {
                        at += fused;
                        preceding_fixed_width = 0;
                        continue;
                    }
                    self.write_fixed_graphic(ch, fixed_width);
                    self.vt.parser.set_repeat_source(true);
                } else if !starts_grapheme && self.extend_grapheme(ch, ch) {
                    preceding_fixed_width = 0;
                } else {
                    let fused = if ascii_follows {
                        self.try_print_wide_ascii(ch, &text[at..])
                    } else {
                        0
                    };
                    if fused != 0 {
                        at += fused;
                        preceding_fixed_width = 0;
                        continue;
                    }
                    if matches!(unicode_segmentation::UNICODE_VERSION, (17, 0, 0))
                        && matches!(unicode_width::UNICODE_VERSION, (18, 0, 0))
                        && matches!(ch, '\u{2300}'..='\u{27bf}' | '\u{1f000}'..='\u{1faff}')
                        && matches!(
                            &text.as_bytes()[at..],
                            [0xe2, 0x80, 0x8d, ..]
                                | [0xef, 0xb8, 0x8e..=0x8f, ..]
                                | [0xf0, 0x9f, 0x8f, 0xbb..=0xbf, ..]
                                | [0xf0, 0x9f, 0x87, 0xa6..=0xbf, ..]
                        )
                    {
                        let start = at - width;
                        let tail = &text[start..];
                        // Only these complete ground controls close the cluster and
                        // clear REP before any subsequent byte can refer to it.
                        let closed_tail = !observing
                            && tail.len() <= MAX_CLUSTER_BYTES
                            && matches!(
                                &input[text.len()..],
                                [b'\r', b'\n', ..]
                                    | [0x1b, b'[', b'm', ..]
                                    | [0x1b, b'[', b'0', b'm', ..]
                            );
                        if let Some((cluster, consumed_space)) =
                            self.try_print_complete_emoji(tail, ch, !observing, closed_tail)
                        {
                            let end = start + cluster.len();
                            if observing {
                                for (index, scalar) in text[at..end].char_indices() {
                                    self.observe_command_event(
                                        &Event::Print(scalar),
                                        offset + at + index + scalar.len_utf8(),
                                        source_base,
                                    );
                                }
                            }
                            at = end + usize::from(consumed_space);
                            preceding_fixed_width = 0;
                            // The cluster boundary does not extend through its separator.
                            known_break = !consumed_space;
                            continue;
                        }
                    }
                    let printed = self.print_new_utf8_graphic(ch);
                    preceding_fixed_width = if printed { fixed_width } else { 0 };
                }
            }
        }
        self.vt.parser.consume_hosted_ground_text(at);
        if let Some((start, end)) = replay_start {
            if at < end {
                return self.capture_styled_utf8_replay(start, input, at, end, offset);
            }
            self.capture_utf8_replay(start, false);
        }
        at
    }

    fn dispatch_feed_step(
        &mut self,
        step: crate::feed::FeedStep<'_>,
        source_base: Option<u64>,
        now: Instant,
        replies: &mut FeedReplies,
    ) -> Result<(), String> {
        if step.abandoned_apc {
            self.cancel_inline_upload();
        }
        if step.rejected_resource {
            self.vt.parser.set_repeat_source(false);
            if self.hyperlinks.is_some() {
                self.vt.screen.current_hyperlink = HyperlinkId::NONE;
            }
            self.finish_grapheme();
        }
        let Some(event) = step.event else {
            return Ok(());
        };
        if self.command_blocks.is_none() {
            // Unobserved text and line motion only update the grid and history.
            match &event {
                Event::Ascii(bytes) => {
                    self.print_ascii(bytes);
                    return Ok(());
                }
                Event::Print(ch) => {
                    self.print(*ch);
                    return Ok(());
                }
                Event::Control(byte @ 9..=13) => {
                    self.finish_grapheme();
                    self.vt.parser.clear_repeat_source_at_ground();
                    match byte {
                        9 => self.vt.screen.horizontal_tab(),
                        13 => self.vt.screen.carriage_return(),
                        _ => self.line_feed(),
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        let result = self.dispatch_event(&event, step.end_offset, source_base, now, replies);
        // REP consumes the input graphic even though it displays more copies.
        // Keep the displayed cell available to grapheme continuation.
        match event {
            Event::Print(_) | Event::Ascii(_) => {}
            Event::Control(_) | Event::Boundary => self.vt.parser.clear_repeat_source_at_ground(),
            _ => self.vt.parser.set_repeat_source(false),
        }
        self.vt.parser.recycle_csi(event);
        result
    }

    /// Ground text cannot contain lifecycle markers. An idle primary
    /// observer has already counted its bytes in begin_feed.
    #[inline]
    fn needs_text_observation(&self) -> bool {
        self.command_blocks
            .as_ref()
            .is_some_and(|blocks| self.vt.screen.use_alt_buffer || !blocks.can_skip_text_line())
    }

    #[inline]
    fn observe_command_event(
        &mut self,
        event: &Event<'_>,
        end_offset: usize,
        source_base: Option<u64>,
    ) -> bool {
        self.command_blocks.as_mut().is_some_and(|blocks| {
            let event_end = source_base.map(|base| base + end_offset as u64);
            let geometry = (self.vt.screen.grid.cols(), self.vt.screen.grid.rows());
            let style = crate::archived_text::ArchiveStyle::from_rendition(
                self.vt.screen.current_fg,
                self.vt.screen.current_bg,
                self.underline_pen
                    .as_ref()
                    .map_or(Color::Default, |pen| pen.current),
                self.vt.screen.current_flags,
            );
            let target = self
                .hyperlinks
                .as_ref()
                .and_then(|(_, table)| table.resolve(self.vt.screen.current_hyperlink));
            blocks.observe(
                event,
                self.vt.screen.use_alt_buffer,
                event_end,
                geometry,
                style,
                target,
            )
        })
    }

    #[inline(always)]
    fn dispatch_event(
        &mut self,
        event: &Event<'_>,
        end_offset: usize,
        source_base: Option<u64>,
        now: Instant,
        replies: &mut FeedReplies,
    ) -> Result<(), String> {
        let observe = if matches!(event, Event::Print(_) | Event::Ascii(_)) {
            true
        } else {
            // Hosted mode controls take scalar parameters. Reject subparameters
            // before observing command output or capturing a synchronized frame.
            if matches!(event, Event::Csi { private_prefix, intermediates, final_byte, colon_flags, .. }
                if matches!((*private_prefix, intermediates.as_slice(), *final_byte),
                    (None | Some(b'?'), b"", b'h' | b'l')
                        | (Some(b'?'), b"", b's' | b'r')
                        | (None | Some(b'?'), b"$", b'p'))
                    && colon_flags.iter().any(|flag| *flag))
            {
                return Ok(());
            }
            self.finish_grapheme();
            // Ignore inhibited alternate controls in the line archive. When
            // a real alternate excursion is active, a forced return remains
            // a screen operation because it keeps the live cursor and pen.
            !matches!(event, Event::Csi { params, private_prefix: Some(b'?'), intermediates, final_byte, .. }
                if self.command_blocks.is_some() && !self.vt.screen.use_alt_buffer
                    && self.alternate_control_preserves_primary_output(params, intermediates, *final_byte))
        };
        if let Event::String {
            kind: StringKind::Apc,
            payload,
            ..
        } = event
        {
            if kitty_graphics::is_graphics_payload(payload)
                && self
                    .inline_graphics
                    .as_ref()
                    .is_some_and(InlineGraphics::kitty_enabled)
            {
                if let Some(mut graphics) = self.inline_graphics.take() {
                    let cursor = (self.vt.screen.cursor_col, self.vt.screen.cursor_row);
                    let reply = graphics.apply(self, cursor, payload);
                    self.inline_graphics = Some(graphics);
                    if let Some(reply) = reply {
                        replies.push(reply.as_bytes(), "reply byte limit");
                    }
                    return Ok(());
                }
            }
        }
        if let Event::String {
            kind: StringKind::Osc,
            payload,
            ..
        } = event
        {
            if let Some(file) = payload.strip_prefix(inline_media::PREFIX) {
                if let Some(mut media) = self.inline_media.take() {
                    if media.display(self, file).is_none() {
                        self.unsupported();
                    }
                    self.inline_media = Some(media);
                    return Ok(());
                }
            }
        }
        if let Event::String {
            kind: StringKind::Dcs,
            payload,
            ..
        } = event
        {
            if self.vt.parser.sixel_enabled() && crate::sixel::is_sixel(payload) {
                if let Some(mut graphics) = self.inline_graphics.take() {
                    let cursor = (self.vt.screen.cursor_col, self.vt.screen.cursor_row);
                    let background = crate::colors::paint_color_state(
                        self.colors.as_deref(),
                        self.vt.protocol.modes().contains(&5),
                    )
                    .effective_background();
                    let result = graphics.display_sixel(self, cursor, payload, background);
                    self.inline_graphics = Some(graphics);
                    if result.is_err() {
                        self.unsupported();
                    }
                    return Ok(());
                }
            }
        }
        if observe && self.observe_command_event(event, end_offset, source_base) {
            return Ok(());
        }
        // Printable events still reach command-output observers first. They
        // cannot produce control replies, window events or mode changes.
        match event {
            Event::Print(ch) => {
                self.print(*ch);
                return Ok(());
            }
            Event::Ascii(bytes) => {
                self.print_ascii(bytes);
                return Ok(());
            }
            Event::Csi {
                params,
                private_prefix: None,
                intermediates,
                final_byte: final_byte @ (b'H' | b'f'),
                ..
            } if intermediates.is_empty() => {
                semantics::dispatch_cursor_csi(
                    &mut self.vt.screen,
                    &self.vt.protocol,
                    params,
                    *final_byte,
                    None,
                    intermediates,
                );
                return Ok(());
            }
            Event::Csi {
                raw_params,
                params,
                colon_flags,
                private_prefix: None,
                intermediates,
                final_byte: b'm',
            } if intermediates.is_empty() => {
                semantics::apply_hosted_sgr(
                    &mut self.vt.screen,
                    params,
                    colon_flags,
                    Some(raw_params),
                    self.underline_pen.as_mut(),
                );
                return Ok(());
            }
            _ => {}
        }
        self.dispatch_control_event(event, now, replies)
    }

    // Keep protocol replies and less frequent control effects out of the
    // text, cursor-addressing and short rendition dispatch above.
    #[inline(never)]
    fn dispatch_control_event(
        &mut self,
        event: &Event<'_>,
        now: Instant,
        replies: &mut FeedReplies,
    ) -> Result<(), String> {
        if let Event::Escape {
            intermediates,
            final_byte,
        } = event
        {
            if intermediates.is_empty()
                && match final_byte {
                    b'N' | b'O' => self.hosted_conformance.dec == 61,
                    b'n' | b'o' | b'~' | b'}' | b'|' => self.hosted_conformance.ansi < 3,
                    _ => false,
                }
            {
                return Ok(());
            }
        }
        let osc = match event {
            Event::String {
                kind: StringKind::Osc,
                payload,
                bel_terminated,
            } => Some(crate::osc::OscPacket::decode(payload, *bel_terminated)),
            _ => None,
        };
        if matches!(event, Event::Csi { intermediates, final_byte, .. }
            if intermediates == b"#" && matches!(final_byte, b'P'..=b'R'))
            && self.palette_stack_event(event, replies)
        {
            return Ok(());
        }
        if let Some(state) = osc.and_then(crate::osc::OscPacket::codex_state) {
            if self.alternate_screen_active() {
                self.codex_state = Some(state);
            }
            return Ok(());
        }
        if let (Some((policy, table)), Some(packet)) = (&mut self.hyperlinks, osc) {
            if packet.code() == crate::osc::OscCode::Hyperlink {
                // In this profile invalid UTF-8, or a command without fields,
                // closes the active link rather than leaving it on subsequent text.
                self.vt.screen.current_hyperlink =
                    packet.text().map_or(HyperlinkId::NONE, |fields| {
                        table.apply_osc8(fields, *policy)
                    });
                return Ok(());
            }
        }
        // Unsupported SCS designations leave the selected bank intact.
        // The legacy native profiles retain their own designation policy.
        if matches!(event, Event::Charset { designator, .. }
            if !matches!(designator, b'0' | b'A' | b'B'))
        {
            self.unsupported();
            self.record_unsupported_event(event);
            return Ok(());
        }
        // Read-only XTSMGRAPHICS. Current and maximum values coincide
        // because this profile has no mutable graphics geometry.
        if let Event::Csi {
            private_prefix: Some(b'?'),
            final_byte: b'S',
            raw_params,
            params,
            intermediates,
            ..
        } = event
        {
            if self.vt.parser.sixel_enabled()
                && intermediates.is_empty()
                && raw_params.iter().all(|b| b.is_ascii_digit() || *b == b';')
                && matches!(params.as_slice(), [1 | 2, 1 | 4, ..] if params.len() <= 4)
            {
                if params[0] == 1 {
                    replies.push_control(b"\x1b[?1;0;256S", self.c1_width, "reply limit");
                } else if let Some(graphics) = &self.inline_graphics {
                    let (cw, ch) = graphics.cell_pixels(self);
                    let grid = &self.vt.screen.grid;
                    let width = grid.cols() as u32 * u32::from(cw);
                    let height = grid.rows() as u32 * u32::from(ch);
                    let (h, w) = self
                        .window_geometry()
                        .map_or((height, width), |g| g.text_pixels());
                    // Fit the advertised rectangle in both the drawable
                    // grid and one full RGBA allocation, preserving width.
                    let width = width.min(w).min(crate::sixel::MAX_DIMENSION);
                    let height = height
                        .min(h)
                        .min(crate::sixel::MAX_DIMENSION)
                        .min(crate::sixel::MAX_RGBA_BYTES as u32 / 4 / width);
                    let reply = format!("\x1b[?2;0;{width};{height}S");
                    replies.push_owned_control(reply.into_bytes(), self.c1_width, "reply limit");
                }
                return Ok(());
            }
        }
        if self.device_answers || self.terminal_version_answer.is_some() {
            if let Some(reply) = device_answer(
                event,
                self.device_answers,
                self.legacy_device_identity,
                self.terminal_version_answer.as_deref(),
            ) {
                replies.push_control(reply, self.c1_width, "reply byte limit");
                return Ok(());
            }
        }
        if let Event::Csi {
            params,
            raw_params,
            private_prefix: None,
            intermediates,
            final_byte: b't',
            ..
        } = event
        {
            if (self.device_answers || self.window.is_some())
                && intermediates.is_empty()
                && raw_params.iter().all(u8::is_ascii_digit)
            {
                let grid = &self.vt.screen.grid;
                let mut reply = Vec::new();
                match (params.as_slice(), self.window_pixels) {
                    ([18], _) => native_window_ops::write_text_area_chars(
                        grid.rows(),
                        grid.cols(),
                        &mut reply,
                    ),
                    ([selector @ (14 | 16)], Some(pixels)) => {
                        let geometry = NativeWindowGeometry {
                            rows: grid.rows(),
                            columns: grid.cols(),
                            pixels,
                        };
                        if *selector == 14 {
                            native_window_ops::write_text_area_pixels(&geometry, &mut reply);
                        } else {
                            native_window_ops::write_cell_pixels(&geometry, &mut reply);
                        }
                    }
                    _ => {}
                }
                if !reply.is_empty() {
                    replies.push_owned_control(reply, self.c1_width, "reply byte limit");
                    return Ok(());
                }
            }
        }
        if let Event::String {
            kind: StringKind::Dcs,
            payload,
            ..
        } = event
        {
            if let Some(selector) = payload.strip_prefix(b"$q") {
                if let Some(reply) = self
                    .window
                    .as_ref()
                    .and_then(|window| window.title_protocol.report_modes(selector))
                {
                    replies.push_owned_control(reply, self.c1_width, "reply limit");
                    return Ok(());
                }
                if selector == b"\"p" {
                    if self.hosted_conformance.dec > 61 {
                        let mode = u8::from(self.c1_width == C1Width::SevenBit);
                        let reply =
                            format!("\x1bP1$r{};{mode}\"p\x1b\\", self.hosted_conformance.dec);
                        replies.push_owned_control(
                            reply.into_bytes(),
                            self.c1_width,
                            "reply limit",
                        );
                    }
                    return Ok(());
                }
                let reply = semantics::restorable_decrqss_reply(
                    &self.vt.screen,
                    &self.vt.protocol,
                    selector,
                    self.underline_pen.as_ref().map(|pen| pen.current),
                    true,
                );
                replies.push_owned_control(reply, self.c1_width, "reply limit");
                return Ok(());
            }
            if let Some(reply) = crate::termcap_query::hosted_termcap_query(
                payload,
                &self.vt.protocol,
                self.c1_width,
            ) {
                replies.push_control(&reply, self.c1_width, "reply limit");
                if reply.as_ref() == crate::termcap_query::NEGATIVE_TERMCAP_REPLY {
                    if replies.limit_error.is_none() {
                        self.negative_query_replies = self.negative_query_replies.saturating_add(1);
                    }
                    self.unsupported();
                    self.record_unsupported_event(event);
                }
                return Ok(());
            }
        }
        if matches!(event, Event::Escape { intermediates, final_byte: b'Z' } if intermediates.is_empty())
        {
            let reply = if self.legacy_device_identity {
                b"\x1b[?1;2c".as_slice()
            } else {
                semantics::hosted_primary_device_attributes(self.vt.parser.sixel_enabled())
            };
            replies.push_control(reply, self.c1_width, "reply limit");
            return Ok(());
        }
        // Device identity queries preserve drawing state and use the negotiated
        // control width. ESC c remains RIS.
        if let Event::Csi {
            raw_params,
            private_prefix,
            intermediates,
            final_byte: b'c',
            ..
        } = event
        {
            if let Some(reply) = semantics::hosted_device_attributes_reply(
                self.vt.parser.sixel_enabled(),
                *private_prefix,
                raw_params,
                intermediates,
            )
            .or_else(|| {
                semantics::tertiary_device_attributes_reply(
                    *private_prefix,
                    raw_params,
                    intermediates,
                )
            }) {
                replies.push_control(reply, self.c1_width, "reply limit");
            } else {
                let before = self.unsupported;
                self.unsupported();
                if self.unsupported != before {
                    self.record_unsupported_event(event);
                }
            }
            return Ok(());
        }
        // Vim sends 0%m as an unknown-sequence probe. This profile
        // preserves drawing state when SGR has a nonempty intermediate.
        if matches!(event, Event::Csi { intermediates, final_byte: b'm', .. } if !intermediates.is_empty())
        {
            self.unsupported();
            self.record_unsupported_event(event);
            return Ok(());
        }
        if let Event::Csi {
            params,
            raw_params,
            private_prefix: Some(b'?'),
            intermediates,
            final_byte,
            ..
        } = event
        {
            let reply: Option<&[u8]> =
                match (*final_byte, intermediates.as_slice(), params.as_slice()) {
                    (b'p', b"$", [1046, ..]) => {
                        // Report XTerm's inhibition flag, the inverse of DECSET.
                        if self.vt.protocol.hosted_alternate_inhibited {
                            Some(b"\x1b[?1046;1$y")
                        } else {
                            Some(b"\x1b[?1046;2$y")
                        }
                    }
                    // XTerm initializes a cursor save in each buffer, even
                    // when no application save has replaced the home position.
                    (b'p', b"$", [1048, ..]) => Some(b"\x1b[?1048;1$y"),
                    (b'p', b"$", [2031, ..]) if self.colors.is_none() => Some(b"\x1b[?2031;0$y"),
                    (b'p', b"$", [2027, ..]) => {
                        if params.len() != 1 {
                            return Ok(());
                        }
                        Some(match self.vt.protocol.grapheme_cluster_mode {
                            Some(mode) if mode.enabled => b"\x1b[?2027;1$y",
                            Some(_) => b"\x1b[?2027;2$y",
                            None => b"\x1b[?2027;0$y",
                        })
                    }
                    (b'p', b"$", [2048, ..]) => Some(match self.vt.protocol.in_band_resize {
                        Some(true) => b"\x1b[?2048;1$y",
                        Some(false) => b"\x1b[?2048;2$y",
                        None => b"\x1b[?2048;0$y",
                    }),
                    (b'n', b"", [996]) if raw_params.iter().all(u8::is_ascii_digit) => self
                        .colors
                        .as_deref()
                        .map(ColorState::color_scheme_wire_report),
                    _ => None,
                };
            if let Some(reply) = reply {
                replies.push_control(reply, self.c1_width, "reply limit");
                return Ok(());
            }
        }
        if matches!(event, Event::Csi { params, colon_flags, private_prefix: None, intermediates, final_byte: b'q', .. }
            if intermediates == b"\"" && params.len() <= 1
                && !colon_flags.iter().any(|colon| *colon)
                && matches!(params.first().copied().unwrap_or(0), 0..=2))
        {
            self.protected_display_wraps = true;
        } else if matches!(event, Event::Csi { private_prefix: None, intermediates, final_byte: b'p', .. }
            if intermediates == b"!")
        {
            self.protected_display_wraps = false;
        }
        // Reflect the effective hold only for the shared mode-query reducer;
        // do not sample the clock or touch the mode set on ordinary output.
        let sync_query = matches!(event, Event::Csi {
            params,
            private_prefix: Some(b'?'),
            intermediates,
            final_byte: b'p',
            ..
        } if intermediates == b"$" && params.first() == Some(&2026));
        if sync_query {
            self.vt
                .sync_output
                .reflect_query(&mut self.vt.protocol, now);
        }
        let capture_end = self.capture_sync_end
            && self.vt.sync_output.started.is_some()
            && matches!(event, Event::Csi { private_prefix: Some(b'?'), intermediates, final_byte: b'l', params, .. }
                if intermediates.is_empty() && params.contains(&2026));
        // Only admitted keyboard-stack edits and DECSTR can change the
        // alternate wheel route outside the ordered DEC mode executor.
        let watch_alternate_keyboard = matches!(event, Event::Csi { private_prefix: Some(b'=' | b'>' | b'<'), final_byte: b'u', intermediates, .. } if intermediates.is_empty())
            || matches!(event, Event::Csi { private_prefix: None, final_byte: b'p', intermediates, .. } if intermediates == b"!");
        let previous_alternate_keyboard =
            watch_alternate_keyboard.then(|| self.alternate_scroll_profile());
        let dispatch = self
            .window
            .as_mut()
            .and_then(|window| window.handle(event, osc))
            .or_else(|| self.clipboard_event(osc?))
            .or_else(|| self.color_event(osc?))
            .map_or_else(
                || {
                    semantics::dispatch_hosted(
                        &mut self.vt.screen,
                        &mut self.vt.protocol,
                        event,
                        self.underline_pen.as_mut(),
                    )
                },
                Dispatch::Handled,
            );
        if sync_query {
            self.vt.sync_output.finish_query(&mut self.vt.protocol);
        }
        match dispatch {
            Dispatch::Handled(effects) => {
                for effect in effects {
                    // ScreenState has already applied row edits. Aether
                    // captures paint rows from the resulting grid.
                    match effect {
                        Effect::Reply(bytes) => {
                            if matches!(
                                event,
                                Event::Csi {
                                    private_prefix: Some(b'?'),
                                    final_byte: b'u',
                                    ..
                                }
                            ) {
                                replies.push_owned(bytes, "reply limit");
                            } else {
                                replies.push_owned_control(bytes, self.c1_width, "reply limit");
                            }
                        }
                        Effect::CursorReposition { .. } => {
                            if let Event::String {
                                kind: StringKind::Dcs,
                                payload,
                                ..
                            } = event
                            {
                                if let Some(body) = payload.strip_prefix(b"1$t") {
                                    // This effect confirms the shared CIR restore succeeded.
                                    self.protected_display_wraps =
                                        body.split(|byte| *byte == b';').nth(4)
                                            == Some(b"A".as_slice());
                                }
                            }
                        }
                        Effect::Bell => {
                            if let Some(window) = &mut self.window {
                                window.bell = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Dispatch::Unhandled => match event {
                Event::Control(10..=12) => self.line_feed(),
                Event::Control(0) | Event::Boundary => (),
                _ => {
                    let before = self.unsupported;
                    if !self.apply_profile_event(event, now, replies) {
                        self.unsupported();
                    }
                    if self.unsupported != before {
                        self.record_unsupported_event(event);
                    }
                }
            },
        }
        if previous_alternate_keyboard.is_some_and(|old| self.alternate_scroll_profile() != old) {
            self.retire_mouse_reports();
        }
        if capture_end {
            // Exactly one bounded immutable frame per opted-in PTY poll.
            // Give any later screen mutations a separate revision.
            let next = self.revision.checked_add(1).ok_or("revision exhausted")?;
            self.completed_sync_frame = Some(self.frame()?);
            self.begin_revision(next);
            self.capture_sync_end = false;
        }
        Ok(())
    }

    pub fn resize(&mut self, rows: usize, cols: usize) -> Result<(), String> {
        self.resize_with(rows, cols, || Ok(()))
    }

    /// Select physical primary resizing with saved-line backfill on height growth.
    /// Call before output to preserve the full live rendition of archived rows.
    /// A backfill retires the old numeric history coordinates. Transcript row
    /// identities remain valid for rows whose contents survive the resize.
    pub fn enable_physical_resize_history_backfill(&mut self) {
        self.primary_resize = PrimaryResize::PhysicalWithHistoryBackfill;
        self.vt.screen.enable_revivable_archives(true);
    }

    /// Retain primary rows moved above the viewport by a height reduction,
    /// including while the alternate screen is visible.
    pub fn enable_history_preserving_resize(&mut self) {
        if self.primary_resize != PrimaryResize::Reflow {
            self.primary_resize = PrimaryResize::PreserveHistory;
            self.vt.screen.enable_revivable_archives(false);
        }
    }

    /// Preserve logical primary lines when an ordinary terminal changes width.
    /// Enable this before feeding output to distinguish written spaces from padding.
    pub fn enable_primary_reflow(&mut self) {
        self.primary_resize = PrimaryResize::Reflow;
        self.vt.screen.enable_revivable_archives(false);
        self.track_printed_spaces();
    }

    /// Validate geometry and any new frame counters before invoking the PTY
    /// resize. Commit screen geometry only after that operation succeeds.
    pub fn resize_with(
        &mut self,
        rows: usize,
        cols: usize,
        resize_pty: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        self.resize_with_window_pixels(rows, cols, None, resize_pty)
    }

    /// Commit a resize after the PTY accepts it and return any subscribed report.
    pub fn resize_with_window_report(
        &mut self,
        rows: usize,
        cols: usize,
        pixels: Option<NativeWindowPixels>,
        resize_pty: impl FnOnce() -> Result<(), String>,
    ) -> Result<Option<Vec<u8>>, String> {
        self.with_resize_report(|terminal| {
            terminal.resize_with_window_pixels(rows, cols, pixels, resize_pty)
        })
    }

    /// Commit the new text area and its pixels after the PTY accepts the resize.
    pub fn resize_with_window_pixels(
        &mut self,
        rows: usize,
        cols: usize,
        pixels: Option<NativeWindowPixels>,
        resize_pty: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        dimensions(rows, cols, self.max_cols)?;
        if let Some(pixels) = pixels {
            pixels.validate()?;
        }
        if (rows, cols) == (self.vt.screen.grid.rows(), self.vt.screen.grid.cols()) {
            // The PTY may still need notification, but the screen has no
            // geometry change to commit.
            resize_pty()?;
            if let Some(pixels) = pixels {
                self.commit_window_pixels(pixels);
            }
            return Ok(());
        }
        let layout = self.layout.checked_add(1).ok_or("layout exhausted")?;
        let revision = self.revision.checked_add(1).ok_or("revision exhausted")?;
        let old_rows = self.vt.screen.grid.rows();
        let backfill = if self.primary_resize == PrimaryResize::PhysicalWithHistoryBackfill
            && !self.vt.screen.use_alt_buffer
            && rows > old_rows
            && !self.history.is_empty()
        {
            let count = (rows - old_rows).min(self.history.len());
            // Retire every old numeric coordinate, including old live rows.
            // The resulting contiguous range cannot reuse a published anchor.
            let history_end = self
                .history_end
                .checked_add(old_rows as u64)
                .and_then(|first| first.checked_add((self.history.len() - count) as u64))
                .ok_or("history row index exhausted")?;
            Some((count, history_end))
        } else {
            None
        };
        resize_pty()?;
        self.window_pixels = pixels;
        if cols != self.vt.screen.grid.cols() || backfill.is_some() {
            self.discard_history_viewport();
        }
        self.finish_grapheme();
        if let Some(blocks) = &mut self.command_blocks {
            blocks.resized();
        }
        self.begin_revision(revision);
        if self.primary_resize == PrimaryResize::Reflow && self.reflow_primary(rows, cols) {
            self.layout = layout;
            self.retire_mouse_reports();
            return Ok(());
        }
        let primary_transfer =
            if self.primary_resize.preserves_history() && rows < self.vt.screen.grid.rows() {
                self.primary_rows_to_transfer_on_shrink(rows)
            } else {
                0
            };
        let physical_transfer = self
            .vt
            .screen
            .hosted_physical_rows_displaced_by_shrink(rows);
        let active_alternate = self.vt.screen.use_alt_buffer;
        let physical_primary = !active_alternate && !self.primary_resize.preserves_history();
        let active_transfer = if active_alternate {
            self.compact_hidden_primary_on_resize(primary_transfer, physical_transfer);
            physical_transfer
        } else if physical_primary {
            self.vt
                .screen
                .alt_grid
                .scroll_up_by(physical_transfer, crate::TerminalCell::default());
            physical_transfer
        } else {
            primary_transfer
        };
        self.invalidate_clipped_sources(cols, active_transfer);
        let allocate = || {
            if backfill.is_some() {
                RawRowId::UNTRACKED
            } else {
                RowSources::allocate(&mut self.row_sources)
            }
        };
        let change = if active_alternate && active_transfer != 0 {
            self.vt
                .screen
                .resize_alternate_discarding_top(rows, cols, active_transfer, allocate)
        } else if physical_primary {
            self.vt.screen.resize_hosted_primary_physically(
                rows,
                cols,
                active_transfer,
                self.history_row_limit != 0,
                allocate,
            )
        } else {
            self.vt
                .screen
                .resize_geometry(rows, cols, active_transfer, allocate)
        };
        if let Some(change) = change {
            for line in change.transferred {
                self.append_history(line);
            }
            if let Some((count, history_end)) = backfill {
                self.backfill_primary_history(count, history_end);
            }
        }
        self.layout = layout;
        self.retire_mouse_reports();
        Ok(())
    }

    fn backfill_primary_history(&mut self, count: usize, history_end: u64) {
        let restored = self.history.take_suffix(count);
        if let Some(sources) = &mut self.row_sources {
            let retired_end = self.history_end - count as u64;
            sources.rebase_after_backfill(count, history_end - retired_end);
        }
        self.history_end = history_end;
        let screen = &mut self.vt.screen;
        screen.make_room_for_backfilled_history(count);
        let mut scratch = Vec::new();
        for (row, line) in restored.iter().enumerate() {
            let intact = screen
                .grid
                .install_revived_archive_row(row, line, &mut scratch);
            if intact {
                screen.grid.row_ids_mut()[row] = line.raw_row_id();
            }
        }
        for id in screen
            .grid
            .row_ids_mut()
            .iter_mut()
            .chain(screen.alt_grid.row_ids_mut())
        {
            if !id.is_tracked() {
                *id = RowSources::allocate(&mut self.row_sources);
            }
        }
    }

    fn primary_rows_to_transfer_on_shrink(&self, rows: usize) -> usize {
        let screen = &self.vt.screen;
        let (grid, cursor_row) = if screen.use_alt_buffer {
            let row = screen
                .saved_primary_screen_state
                .as_ref()
                .map_or(screen.alt_cursor_row, |saved| saved.row);
            (&screen.alt_grid, row.min(screen.alt_grid.rows() - 1))
        } else {
            (&screen.grid, screen.cursor_row)
        };
        rows_to_archive_on_height_shrink(grid.rows(), rows, cursor_row, |row| {
            grid[row]
                .iter()
                .all(crate::TerminalCell::is_reflow_trimmable_blank)
                && grid.row_annotations(row).is_none()
                && grid.underline_color_runs(row).next().is_none()
        })
    }

    fn compact_hidden_primary_on_resize(
        &mut self,
        primary_transfer: usize,
        alternate_discard: usize,
    ) {
        // The physical buffers share gravity from the visible cursor. When
        // retaining the primary document, use its own viewport and cursor.
        let count = if self.primary_resize.preserves_history() {
            primary_transfer
        } else {
            alternate_discard
        };
        if count == 0 {
            return;
        }
        if self.primary_resize.preserves_history() {
            if self.history_row_limit != 0 {
                for row in 0..count {
                    let line = self.vt.screen.capture_hidden_primary_row(row);
                    self.append_history(line);
                }
            }
            self.vt.screen.move_hidden_primary_cursor_with_rows(count);
        }
        self.vt
            .screen
            .alt_grid
            .scroll_up_by(count, crate::TerminalCell::default());
    }

    pub fn frame(&self) -> Result<CellFrame, String> {
        let mut cache = self.last_frame.lock().map_err(|_| "frame cache poisoned")?;
        let FrameCache {
            frame: last,
            observed_revision,
            color_revision,
            history_extent,
            row_identity_revision,
            wrapped_rows,
            bounds,
            links,
            blank_cells,
        } = &mut *cache;
        if let Some(frame) = last
            .as_ref()
            .filter(|_| *observed_revision == self.revision)
        {
            return Ok(frame.clone());
        }
        let screen = if self.vt.screen.use_alt_buffer {
            Screen::Alternate
        } else {
            Screen::Primary
        };
        let grid = &self.vt.screen.grid;
        if blank_cells
            .as_ref()
            .is_some_and(|cells| cells.len() != grid.cols())
        {
            *blank_cells = None;
        }
        let wrap_provenance = self.live_wrap_provenance();
        // Raw cells and decorations carry the last mutation revision. Wrap
        // bits may be edited by legacy callers, so compare those independently.
        let previous = last.as_ref().filter(|frame| {
            let stamp = frame.stamp();
            stamp.layout == self.layout && stamp.screen == screen
        });
        let cursor = Cursor {
            row: self.vt.screen.cursor_row,
            col: self.vt.screen.cursor_col,
            pending_wrap: self.vt.screen.pending_wrap,
            visible: self.vt.protocol.modes().contains(&25),
            shape: self.vt.screen.cursor_shape,
        };
        let cursor_blink = self.vt.protocol.modes().contains(&12);
        let reverse_video = self.vt.protocol.modes().contains(&5);
        let extent = self.history_extent();
        let identity = grid.identity_revision();
        let last_observation = *observed_revision;
        let rows_moved = *row_identity_revision != identity;
        let same_wraps = wrapped_rows.as_slice() == grid.row_wrapped.as_slice();
        let unchanged_paint = previous.filter(|frame| {
            *history_extent == extent
                && !rows_moved
                && frame.cols() == grid.cols()
                && frame.rows().len() == grid.rows()
                && frame.rows().len() == grid.row_wrapped.len()
                && grid.captured_rows_unchanged_after(last_observation)
                && same_wraps
                && frame.wrap_provenance() == wrap_provenance
        });
        if let Some(previous) = unchanged_paint {
            // Padding writes/repairs invalidate row capture revisions; moves
            // and resize invalidate identity/layout, and wrap bits were checked
            // separately. Cursor-only captures can retain the old suffix Arc.
            debug_assert_eq!(previous.copy_suffixes(), grid.copy_suffixes().as_deref());
            debug_assert!(previous.rows().iter().enumerate().all(|(row, old)| {
                old.cells.as_ref() == &grid[row][..]
                    && grid
                        .underline_color_runs(row)
                        .eq(previous.underline_color_runs(row).iter().copied())
                    && grid.row_annotations(row) == previous.row_annotations(row)
            }));
            if previous.cursor() == cursor
                && previous.cursor_blink() == cursor_blink
                && previous.reverse_video() == reverse_video
                && *color_revision == self.color_revision
            {
                // Queries and parser carry do not advance the acknowledgement base.
                *observed_revision = self.revision;
                return Ok(previous.clone());
            }
            let frame = previous
                .recapture_cursor(self.revision, cursor, self.colors.clone())
                .map_err(|e| format!("{e:?}"))?
                .with_cursor_blink(cursor_blink)
                .with_reverse_video(reverse_video)
                .with_captured_rows(self.lineage, Some(previous), 0);
            *last = Some(frame.clone());
            *observed_revision = self.revision;
            *color_revision = self.color_revision;
            return Ok(frame);
        }
        // A hosted frame is at most 128 rows. Compute the candidate rows
        // once, then visit just those rows for cells and both metadata tables.
        const _: () = assert!(MAX_ROWS <= u128::BITS as usize);
        let all_rows = u128::MAX >> (u128::BITS as usize - grid.rows());
        let scroll_origins = previous
            .filter(|frame| {
                rows_moved && frame.cols() == grid.cols() && frame.rows().len() == grid.rows()
            })
            .and_then(|_| grid.scroll_origins(last_observation));
        let paint_rows = if previous.is_none() {
            all_rows
        } else if rows_moved {
            // A small region can use the sparse row and metadata updates.
            scroll_origins
                .and_then(|origins| origins.sparse_changes(grid, last_observation))
                .unwrap_or(all_rows)
        } else {
            grid.captured_row_changes_after(last_observation)
                .unwrap_or(all_rows)
        };
        #[cfg(debug_assertions)]
        if let Some(previous) = previous {
            for row in row_indices(all_rows & !paint_rows) {
                debug_assert_eq!(previous.rows()[row].cells.as_ref(), &grid[row][..]);
                debug_assert!(grid
                    .underline_color_runs(row)
                    .eq(previous.underline_color_runs(row).iter().copied()));
                debug_assert_eq!(grid.row_annotations(row), previous.row_annotations(row));
            }
        }
        // A sparse edit to another row need not rescan or allocate
        // the synthetic padding table of a widened screen. Recheck
        // touched rows even when the physical cells compare equal.
        let copy_suffixes = previous
            .filter(|_| same_wraps && paint_rows != all_rows)
            .and_then(CellFrame::shared_copy_suffixes)
            .filter(|before| {
                row_indices(paint_rows)
                    .all(|row| before[row] == grid.synthetic_copy_suffix_start(row))
            })
            .cloned()
            .or_else(|| grid.copy_suffixes());
        debug_assert_eq!(copy_suffixes.as_deref(), grid.copy_suffixes().as_deref());
        let mut comparison = RowComparison::default();
        let mut touched = paint_rows;
        let (rows, underline_colors) = if let Some((previous, origins)) = previous
            .zip(scroll_origins)
            .filter(|_| paint_rows == all_rows)
        {
            capture_scrolled_rows(
                grid,
                previous,
                origins,
                bounds,
                last_observation,
                self.underline_pen.is_some(),
                blank_cells,
            )
        } else {
            let mut capture = capture_cells(grid, paint_rows, blank_cells);
            let retained_row = |index| {
                let (frame, origins) = previous.zip(scroll_origins)?;
                let source = origins.source(index, grid.rows())?;
                (!grid.row_changed_after(index, last_observation)).then_some((frame, source))
            };
            let rows = if let Some(previous) = previous {
                // This legacy vector can change independently of the grid's
                // mutation revisions.
                let mut updated = paint_rows;
                if !same_wraps {
                    for (index, (row, wrapped)) in
                        previous.rows().iter().zip(&grid.row_wrapped).enumerate()
                    {
                        updated |= u128::from(row.wrapped != *wrapped) << index;
                    }
                }
                touched = updated;
                let single_row = updated.is_power_of_two();
                let changes = row_indices(updated).filter_map(|index| {
                    let row = &previous.rows()[index];
                    let wrapped = grid.row_wrapped[index];
                    if let Some((frame, source)) = retained_row(index) {
                        let cells = &frame.rows()[source].cells;
                        debug_assert_eq!(cells.as_ref(), &grid[index][..]);
                        if row.wrapped == wrapped && Arc::ptr_eq(cells, &row.cells) {
                            return None;
                        }
                        return Some((
                            index,
                            Row {
                                cells: cells.clone(),
                                wrapped,
                            },
                        ));
                    }
                    let cells_changed = (single_row
                        && comparison.differs_at(previous.probe_column, &row.cells, &grid[index]))
                        || !bounds.matches(&row.cells, grid, index, &mut comparison);
                    (row.wrapped != wrapped || cells_changed).then(|| {
                        let cells = if cells_changed {
                            capture(index)
                        } else {
                            row.cells.clone()
                        };
                        (index, Row { cells, wrapped })
                    })
                });
                previous.update_rows(changes, updated.count_ones() as usize)
            } else {
                (0..grid.rows())
                    .map(|index| Row {
                        cells: capture(index),
                        wrapped: grid.row_wrapped[index],
                    })
                    .collect()
            };
            let underline_colors = if self.underline_pen.is_some() {
                let mut changed = None;
                let mut underlines = UnderlineCapture::default();
                for row in row_indices(paint_rows) {
                    let retained = retained_row(row);
                    if let Some((frame, source)) = retained {
                        if frame.underline_row(source) == frame.underline_row(row) {
                            continue;
                        }
                    } else {
                        let before =
                            previous.map_or(&[][..], |frame| frame.underline_color_runs(row));
                        if grid.underline_color_runs(row).eq(before.iter().copied()) {
                            continue;
                        }
                    }
                    let table = changed.get_or_insert_with(|| {
                        previous
                            .and_then(CellFrame::shared_underline_rows)
                            .map_or_else(|| vec![None; grid.rows()], |colors| colors.to_vec())
                    });
                    table[row] = match retained {
                        Some((frame, source)) => frame.underline_row(source).cloned(),
                        None => underlines.row(grid, row, Some(table)),
                    };
                }
                match changed {
                    Some(colors) => colors.iter().any(Option::is_some).then(|| colors.into()),
                    None => previous.and_then(CellFrame::shared_underline_rows),
                }
            } else {
                None
            };
            (rows, underline_colors)
        };
        // Existing clusters remain in the grid after the application disables mode 2027.
        let project_annotations =
            self.vt.protocol.grapheme_cluster_mode.is_some() || self.next_inline_image_id != 0;
        let annotations = if project_annotations {
            let mut changed = None;
            for row in row_indices(paint_rows) {
                let current = grid.row_annotations(row);
                let before = previous.and_then(|frame| frame.row_annotations(row));
                if current != before {
                    let rows = changed.get_or_insert_with(|| {
                        previous
                            .and_then(CellFrame::shared_annotations)
                            .map_or_else(|| vec![None; grid.rows()], |rows| rows.to_vec())
                    });
                    rows[row] = current.cloned();
                }
            }
            match changed {
                Some(rows) => rows.iter().any(Option::is_some).then(|| rows.into()),
                None => previous.and_then(CellFrame::shared_annotations),
            }
        } else {
            None
        };
        let mut frame = CellFrame::new_with_underline_colors(
            Stamp {
                epoch: self.epoch.get(),
                revision: self.revision,
                layout: self.layout,
                screen,
            },
            grid.cols(),
            rows,
            cursor,
            Limits {
                max_rows: MAX_ROWS,
                max_cols: self.max_cols,
                max_cells: MAX_ROWS * self.max_cols,
            },
            underline_colors,
            previous,
        )
        .map_err(|e| format!("{e:?}"))?
        .with_annotations(annotations)
        .with_wrap_provenance(wrap_provenance)
        .with_copy_suffixes(copy_suffixes);
        frame.probe_column = comparison.column();
        let hyperlinks = self
            .hyperlinks
            .as_ref()
            .filter(|(_, table)| !table.is_empty())
            .and_then(|(_, table)| links.capture(table, previous, frame.rows(), scroll_origins));
        let frame = frame
            .with_hyperlinks(hyperlinks)
            .with_paint_colors(self.colors.clone())
            .with_cursor_blink(cursor_blink)
            .with_reverse_video(reverse_video)
            .with_captured_rows(self.lineage, previous, touched);
        bounds.record(grid);
        *last = Some(frame.clone());
        *observed_revision = self.revision;
        *color_revision = self.color_revision;
        *history_extent = extent;
        *row_identity_revision = identity;
        if !same_wraps {
            wrapped_rows.clear();
            wrapped_rows.extend_from_slice(&grid.row_wrapped);
        }
        Ok(frame)
    }
    /// Physical rows with their complete padding and cluster text. Selection
    /// and retained export apply separate logical-line and margin rules.
    pub fn visible_text(&self) -> String {
        const BLANKS: &str = match std::str::from_utf8(&[b' '; HOST_MAX_COLS]) {
            Ok(spaces) => spaces,
            Err(_) => unreachable!(),
        };
        let grid = &self.vt.screen.grid;
        let mut text = String::with_capacity(grid.rows() * (grid.cols() + 1));
        for row in 0..grid.rows() {
            if row != 0 {
                text.push('\n');
            }
            let mut start = 0;
            let mut end = grid.visible_cell_end(row);
            if let Some(annotations) = grid.row_annotations(row) {
                let cells = &grid[row];
                for (col, cluster) in annotations.texts() {
                    text.extend(cells[start..col].iter().map(|cell| cell.character));
                    text.push_str(cluster);
                    start = col + 1;
                }
            } else {
                let prefix = grid.visible_ascii_prefix(row);
                text.push_str(prefix);
                start = prefix.len();
            }
            end = end.max(start);
            if start < end {
                append_visible_cells(&mut text, &grid[row][start..end]);
            }
            text.push_str(&BLANKS[..grid.cols() - end]);
        }
        text
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod offset_specialization_tests {
    use super::*;
    use crate::grid::{TerminalCell, TerminalGrid};

    #[test]
    fn ascii_copy_prefix_exposes_only_copied_ascii_cells() {
        let cell = |character| TerminalCell {
            character,
            ..TerminalCell::default()
        };
        let mut literal_space = cell(' ');
        crate::grid::set_copy_space_flags_for_test(&mut literal_space.flags, 1);
        let mut continuation = cell('x');
        continuation.flags.set_wide_continuation(true);

        let mut text = String::from("pré");
        assert_eq!(append_ascii_copy_prefix(&mut text, &[cell('界')]), (0, 0));
        assert_eq!(text, "pré");
        for stop in [cell('é'), continuation] {
            assert_eq!(
                append_ascii_copy_prefix(&mut text, &[cell('a'), literal_space, cell('\0'), stop]),
                (3, 2),
            );
        }
        assert_eq!(text, "préa \0a \0");

        let long = vec![cell('Z'); crate::MAX_TERMINAL_COLS + 1];
        assert_eq!(
            append_ascii_copy_prefix(&mut text, &long),
            (crate::MAX_TERMINAL_COLS, 0),
        );
        assert_eq!(
            text,
            format!("préa \0a \0{}", "Z".repeat(crate::MAX_TERMINAL_COLS))
        );
    }

    #[test]
    fn history_page_copy_boundaries_preserve_zero_and_wide_source_columns() {
        let mut terminal = Terminal::new(3, 8).unwrap();
        terminal.feed(b"\n\n\n").unwrap();
        let cell = TerminalCell {
            character: 'x',
            ..TerminalCell::default()
        };
        for width in [1, HOST_MAX_COLS, usize::from(u16::MAX)] {
            for suffix in [0, width / 2, width] {
                let mut line = ScrollbackLine::compress(&vec![cell; width], true);
                line.set_synthetic_margin_gap(true);
                line.set_synthetic_copy_suffix_start(suffix);
                terminal.history.replace(0, line).unwrap();
                let page = terminal.history_page(0, 1).unwrap();
                assert_eq!(page.synthetic_margin_gap(0), Some(width - 1));
                assert_eq!(page.synthetic_copy_suffix_start(0), Some(suffix));
                let end = suffix.min(width - 1);
                assert_eq!(page.text, "x".repeat(end));
                assert_eq!(page.selection_text(0, 0, 1, 0).unwrap(), page.text);
                let offsets = page.copy_offsets_utf16().unwrap();
                assert_eq!(offsets, copy_page_offsets::<true>(&page.rows));
                assert!(offsets[0]
                    .iter()
                    .copied()
                    .eq((0..=width).map(|i| i.min(end) as u32)));
            }
        }
    }

    #[test]
    fn offset_only_matches_materialized_boundaries_across_copy_metadata() {
        for seed in 0..24 {
            let mut grid = TerminalGrid::new(4, 12);
            grid.track_printed_spaces = true;
            for row in 0..4 {
                for col in 0..12 {
                    let cell = grid.get_mut(row, col);
                    cell.character = ['a', ' ', '界', '🦀'][(seed + row + col) % 4];
                    cell.flags.set_wide(col == 4);
                    cell.flags.set_wide_continuation(col == 5);
                }
                grid.mark_tab_spaces(row, 0..12);
            }
            let rows: Vec<_> = (0..4)
                .map(|row| {
                    let mut annotations = RowAnnotations::default();
                    annotations.set(5, Arc::from("skipped"));
                    annotations.set(7, Arc::from("e\u{301}"));
                    annotations.set(11, Arc::from(["🧑‍💻  ", " ", ""][seed % 3]));
                    HistoryCopyRow {
                        row: Row {
                            cells: Arc::from(&grid[row][..]),
                            wrapped: (seed + row) % 2 == 0,
                        },
                        underline_colors: None,
                        annotations: Some(Arc::new(annotations)),
                        hyperlink_ids: None,
                        synthetic_gap: (row % 2 == 0).then_some(10),
                        synthetic_copy_suffix: None,
                    }
                })
                .collect();
            for require_literal in [false, true] {
                let mut expected = Vec::new();
                let mut actual = Vec::new();
                let materialized = extract_selection::<true, true>(
                    &rows,
                    (0, 0),
                    (4, 0),
                    require_literal,
                    Some(&mut expected),
                );
                let counted = extract_selection::<false, true>(
                    &rows,
                    (0, 0),
                    (4, 0),
                    require_literal,
                    Some(&mut actual),
                );
                assert_eq!(
                    materialized.as_ref().map(|_| ()),
                    counted.as_ref().map(|_| ())
                );
                assert_eq!(actual, expected);
                if !require_literal {
                    assert_eq!(copy_page_offsets::<false>(&rows), expected);
                    assert_eq!(copy_page_offsets::<true>(&rows), expected);
                }
            }
        }
    }

    #[test]
    fn offset_only_preserves_exact_copy_byte_limit() {
        for count in [MAX_COPY_BYTES / 4, MAX_COPY_BYTES / 4 + 1] {
            let rows = [HistoryCopyRow {
                row: Row {
                    cells: vec![
                        TerminalCell {
                            character: '🦀',
                            ..TerminalCell::default()
                        };
                        count
                    ]
                    .into(),
                    wrapped: true,
                },
                underline_colors: None,
                annotations: None,
                hyperlink_ids: None,
                synthetic_gap: None,
                synthetic_copy_suffix: None,
            }];
            let expected = extract_selection::<true, true>(&rows, (0, 0), (1, 0), false, None);
            let actual = extract_selection::<false, true>(&rows, (0, 0), (1, 0), false, None);
            assert_eq!(expected.as_ref().map(|_| ()), actual.as_ref().map(|_| ()));
            assert_eq!(actual.is_ok(), count == MAX_COPY_BYTES / 4);
        }
    }
}

#[cfg(test)]
mod frame_certificate_regressions {
    use super::*;
    use crate::Color;
    fn advance(terminal: &mut Terminal) {
        terminal.revision += 1;
        terminal
            .vt
            .screen
            .grid
            .begin_capture_revision(terminal.revision);
        terminal
            .vt
            .screen
            .alt_grid
            .begin_capture_revision(terminal.revision);
    }

    #[test]
    fn history_paint_revision_tracks_raw_pages_and_needs_the_extent() {
        let mut t = Terminal::new(2, 16).unwrap();
        let check = |t: &Terminal| {
            let revision = t.history_paint_revision();
            assert_eq!(t.history_page(0, 3).unwrap().revision, revision);
            revision
        };
        let initial = check(&t);
        t.feed(b"\x1b[31mred\r\ngreen\r\nblue\r\n").unwrap();
        let text = check(&t);
        assert!(text > initial);
        let extent = t.history_extent();
        t.set_color_defaults(TerminalDefaultColors::default());
        let theme = check(&t);
        assert!(theme > text);
        t.feed(b"\x1b]4;1;#102030\x07").unwrap();
        let palette = check(&t);
        assert!(palette > theme);
        t.resize(2, 20).unwrap();
        let resized = check(&t);
        assert!(resized > palette);
        assert_eq!(t.history_extent(), extent);
        t.set_history_row_limit(1);
        assert_eq!(check(&t), resized);
        assert_ne!(t.history_extent(), extent);
        t.feed(b"\x1b[3J").unwrap();
        assert!(check(&t) > resized);
        assert!(t.history_extent().is_empty());
    }

    #[test]
    fn exhausted_history_paint_revision_does_not_wrap_or_reuse_a_page() {
        let mut t = Terminal::new(2, 16).unwrap();
        t.feed(b"retained\r\n\r\n").unwrap();
        t.begin_revision(u64::MAX);
        let extent = t.history_extent();
        assert!(t.feed(b"more\r\n").is_err());
        assert!(t.resize(2, 20).is_err());
        t.set_color_defaults(TerminalDefaultColors::default());
        assert!(t.paint_colors().is_none());
        assert_eq!(t.history_paint_revision(), u64::MAX);
        assert_eq!(t.history_extent(), extent);
        let page = t.history_page(0, 1).unwrap();
        assert_eq!(page.revision, u64::MAX);
        assert_eq!(page.text, "retained");
    }

    #[test]
    fn frame_margins_follow_legacy_wrap_bits_and_metadata_only_changes() {
        let mut t = Terminal::new(128, 8).unwrap();
        t.track_printed_spaces();
        t.feed(b"\x1b[1;8H ").unwrap();
        let plain = t.frame().unwrap();
        assert_eq!(plain.wrap_margin(0), WrapMargin::Unknown);

        advance(&mut t);
        let grid = &mut t.vt.screen.grid;
        grid.row_wrapped[0] = true;
        for row in [64, 127] {
            grid.row_wrapped[row] = true;
            grid.record_wrap_margin(row, 7, true);
        }
        grid.mark_resized_wrap_boundary(64);
        let wrapped = t.frame().unwrap();
        assert_eq!(wrapped.wrap_margin(0), WrapMargin::WrittenSpace);
        assert_eq!(wrapped.wrap_margin(64), WrapMargin::Resized);
        assert_eq!(wrapped.wrap_margin(127), WrapMargin::SyntheticGap);
        assert_eq!(t.live_margin_gaps(), 1 << 127);
        for row in 0..128 {
            assert_eq!(wrapped.wrap_margin(row), t.vt.screen.grid.wrap_margin(row));
        }

        // No cell or wrap bit changes in this revision.
        advance(&mut t);
        t.vt.screen.grid.mark_resized_wrap_boundary(127);
        let resized = t.frame().unwrap();
        assert_eq!(resized.wrap_margin(127), WrapMargin::Resized);
        assert_eq!(resized.synthetic_wrap_gaps(), 0);
        assert_eq!(wrapped.wrap_margin(127), WrapMargin::SyntheticGap);
        assert_eq!(wrapped.changed_row_indices(&resized).unwrap(), [127]);

        advance(&mut t);
        t.vt.screen.grid.row_wrapped.fill(false);
        let unwrapped = t.frame().unwrap();
        assert_eq!(unwrapped.wrap_provenance(), WrapProvenance::default());
        assert_eq!(unwrapped.rows(), plain.rows());
    }

    #[test]
    fn legacy_wrap_row_flat_and_metadata_mutations_keep_exact_frames() {
        let mut t = Terminal::new(3, 8).unwrap();
        t.set_color_defaults(TerminalDefaultColors::default());
        t.enable_underline_colors();
        t.enable_grapheme_clusters();
        t.enable_hyperlinks(|_, _| true);
        t.feed(
            "\x1b]8;;https://example.test/a\x1b\\X\u{301}\x1b]8;;\x1b\\\x1b[3;1HX\x1b[1;1H"
                .as_bytes(),
        )
        .unwrap();
        let initial = t.frame().unwrap();
        t.feed(b"\x1b[2;2H").unwrap();
        let cursor = t.frame().unwrap();
        assert!(Arc::ptr_eq(&initial.shared_rows(), &cursor.shared_rows()));
        advance(&mut t);
        t.vt.screen.grid.row_wrapped[1] = true;
        assert!(t.frame().unwrap().rows()[1].wrapped);
        advance(&mut t);
        t.vt.screen.grid.get_mut(2, 0).character = 'Y';
        assert_eq!(t.frame().unwrap().rows()[2].cells[0].character, 'Y');
        advance(&mut t);
        t.vt.screen.grid[2][1].character = 'Z';
        assert_eq!(t.frame().unwrap().rows()[2].cells[1].character, 'Z');
        let before = t.frame().unwrap();
        advance(&mut t);
        t.vt.screen
            .grid
            .set_underline_color(2, 0..1, Color::Rgb(1, 2, 3));
        let underline = t.frame().unwrap();
        assert_eq!(before.rows(), underline.rows());
        assert_eq!(underline.underline_color(2, 0), Some(Color::Rgb(1, 2, 3)));
        advance(&mut t);
        let _ = t.vt.screen.grid.set_cluster_text(2, 0, "Y\u{302}");
        let annotated = t.frame().unwrap();
        assert_eq!(annotated.cluster_text(2, 0), Some("Y\u{302}"));
        let colors = TerminalDefaultColors {
            foreground: (11, 22, 33),
            ..TerminalDefaultColors::default()
        };
        t.set_color_defaults(colors);
        let recolored = t.frame().unwrap();
        assert!(Arc::ptr_eq(
            &annotated.shared_rows(),
            &recolored.shared_rows()
        ));
        assert_eq!(
            recolored.paint_colors().unwrap().effective_foreground(),
            (11, 22, 33)
        );
        assert_eq!(recolored.cluster_text(2, 0), Some("Y\u{302}"));
        assert_eq!(recolored.underline_color(2, 0), Some(Color::Rgb(1, 2, 3)));
        assert_eq!(
            recolored.hyperlink_target(HyperlinkId::from_raw(1)),
            Some("https://example.test/a")
        );
        advance(&mut t);
        t.vt.screen.grid.cells_mut()[7].character = 'W';
        let flat = t.frame().unwrap();
        assert_eq!(flat.rows()[0].cells[7].character, 'W');
        assert_eq!(flat.cluster_text(0, 0), None);
        assert_eq!(flat.cluster_text(2, 0), None);
        assert!(flat.underline_color_runs(2).is_empty());
        advance(&mut t);
        t.vt.screen.grid.row_wrapped[1] = false;
        assert!(!t.frame().unwrap().rows()[1].wrapped);
    }

    #[test]
    fn partial_scroll_reuses_unaffected_cell_and_decoration_tables() {
        let mut t = Terminal::new(128, 12).unwrap();
        t.enable_underline_colors();
        t.enable_grapheme_clusters();
        t.feed("\x1b[4;58;5;33mA\u{301}\x1b[0m\x1b[63;66r\x1b[66;1H".as_bytes())
            .unwrap();
        let before = t.frame().unwrap();
        t.feed(b"\n").unwrap();
        let after = t.frame().unwrap();
        assert!(Arc::ptr_eq(&before.shared_rows(), &after.shared_rows()));
        assert!(Arc::ptr_eq(
            &before.shared_underline_rows().unwrap(),
            &after.shared_underline_rows().unwrap()
        ));
        assert!(Arc::ptr_eq(
            &before.shared_annotations().unwrap(),
            &after.shared_annotations().unwrap()
        ));
        assert!(before.changed_row_indices(&after).unwrap().is_empty());
    }

    #[test]
    fn partial_scroll_keeps_moved_and_repainted_rows_across_word_boundaries() {
        let mut t = Terminal::new(128, 12).unwrap();
        t.enable_underline_colors();
        t.enable_grapheme_clusters();
        t.feed("\x1b[64;1HB\x1b[65;1H\x1b[4;58;5;33mC\u{301}\x1b[0m\x1b[66;1HD".as_bytes())
            .unwrap();
        let before = t.frame().unwrap();
        t.feed(b"\x1b[128;1HZ\x1b[64;66r\x1b[66;1H\nE\x1b[1;1HA")
            .unwrap();
        t.vt.screen.grid.row_wrapped[67] = true;
        let after = t.frame().unwrap();
        assert_eq!(
            before.changed_row_indices(&after).unwrap(),
            [0, 63, 64, 65, 67, 127]
        );
        assert!(Arc::ptr_eq(
            &before.rows()[64].cells,
            &after.rows()[63].cells
        ));
        assert_eq!(after.underline_color(63, 0), Some(Color::Indexed(33)));
        assert_eq!(after.cluster_text(63, 0), Some("C\u{301}"));
        assert_eq!(after.underline_color(64, 0), None);
        assert_eq!(after.cluster_text(64, 0), None);
        assert_eq!(after.rows()[65].cells[0].character, 'E');
        assert!(after.rows()[67].wrapped);
        assert_eq!(after.rows()[127].cells[0].character, 'Z');
        let delta = before.delta_to(&after).unwrap();
        assert_eq!(
            before
                .apply(
                    &delta,
                    Limits {
                        max_rows: 128,
                        max_cols: 12,
                        max_cells: 1536
                    }
                )
                .unwrap(),
            after
        );
    }

    #[test]
    fn sparse_frame_keeps_legacy_wraps_and_paint_in_the_high_rows() {
        let mut terminal = Terminal::new(MAX_ROWS, 8).unwrap();
        terminal.enable_underline_colors();
        terminal.enable_grapheme_clusters();
        terminal.feed(b"\x1b[65;1HX\x1b[128;1HZ").unwrap();
        let base = terminal.frame().unwrap();

        advance(&mut terminal);
        let grid = &mut terminal.vt.screen.grid;
        grid.row_wrapped[63] = true;
        grid.set_underline_color(64, 0..1, Color::Indexed(33));
        let _ = grid.set_cluster_text(64, 0, "X\u{301}");
        grid.get_mut(127, 0).character = 'Y';
        let updated = terminal.frame().unwrap();

        assert_eq!(base.changed_row_indices(&updated).unwrap(), [63, 64, 127]);
        assert!(updated.rows()[63].wrapped);
        assert!(Arc::ptr_eq(
            &base.rows()[63].cells,
            &updated.rows()[63].cells
        ));
        assert_eq!(updated.underline_color(64, 0), Some(Color::Indexed(33)));
        assert_eq!(updated.cluster_text(64, 0), Some("X\u{301}"));
        assert_eq!(updated.rows()[127].cells[0].character, 'Y');

        terminal.feed(b"\x1b[6n").unwrap();
        assert_eq!(terminal.frame().unwrap(), updated);
    }
}

#[cfg(test)]
mod compact_archive_owner_tests {
    use super::*;

    fn body() -> String {
        (0..80)
            .map(|col| char::from(b'a' + (col % 26) as u8))
            .collect()
    }

    fn assert_compact_history(terminal: &Terminal) {
        let line = terminal.history.iter().next().expect("captured styled row");
        let cells = line.decompress();
        let legacy = ScrollbackLine::compress(&cells, line.is_wrapped);
        assert_eq!(
            cells.iter().map(|c| c.character).collect::<String>(),
            body()
        );
        assert!(cells.iter().all(|cell| !cell.flags.blink()));
        assert!(line.search_encoded_bytes() < legacy.search_encoded_bytes());
    }

    #[test]
    fn every_hosted_constructor_and_ris_use_compact_vertical_capture() {
        let constructors: [fn() -> Terminal; 3] = [
            || Terminal::new(2, 80).unwrap(),
            || Terminal::new_host_viewport(2, 80).unwrap(),
            || Terminal::with_epoch(2, 80, NonZeroU64::new(9).unwrap()).unwrap(),
        ];
        for make in constructors {
            let mut terminal = make();
            for reset in [false, true] {
                if reset {
                    terminal.feed(b"\x1bc").unwrap();
                }
                terminal
                    .feed(format!("\x1b[31;5m{}\r\n\r\n", body()).as_bytes())
                    .unwrap();
                assert_compact_history(&terminal);
            }
        }
    }

    #[test]
    fn hosted_physical_height_transfer_uses_the_same_compact_capture_policy() {
        let mut terminal = Terminal::new(4, 80).unwrap();
        terminal.enable_history_preserving_resize();
        let row = body();
        terminal
            .feed(format!("\x1b[31;5m{row}\r\n{row}\r\n{row}\r\n{row}").as_bytes())
            .unwrap();
        terminal.resize(2, 80).unwrap();
        assert_eq!(terminal.history_rows(), 2);
        assert_compact_history(&terminal);
    }
    #[test]
    fn persistent_primary_reflow_rows_are_compact_without_changing_live_paint() {
        let mut terminal = Terminal::new(2, 80).unwrap();
        terminal.enable_primary_reflow();
        let row = body();
        terminal
            .feed(format!("\x1b[31;5m{row}\r\n{row}").as_bytes())
            .unwrap();
        terminal.resize(2, 40).unwrap();
        assert_eq!(terminal.history_rows(), 2);
        for (index, line) in terminal.history.iter().enumerate() {
            let cells = line.decompress();
            assert_eq!(
                cells.iter().map(|cell| cell.character).collect::<String>(),
                row[index * 40..(index + 1) * 40]
            );
            assert!(cells.iter().all(|cell| cell.flags.blink()));
            let legacy = ScrollbackLine::compress_preserving_blink(&cells, line.is_wrapped);
            assert!(line.search_encoded_bytes() < legacy.search_encoded_bytes());
        }
        let frame = terminal.frame().unwrap();
        assert_eq!(
            frame.rows()[0]
                .cells
                .iter()
                .map(|cell| cell.character)
                .collect::<String>(),
            row[..40]
        );
        assert_eq!(
            frame.rows()[1]
                .cells
                .iter()
                .map(|cell| cell.character)
                .collect::<String>(),
            row[40..]
        );
    }
}

#[cfg(test)]
mod suffix_recapture_tests {
    use super::*;
    #[test]
    fn unrelated_row_edits_reuse_suffixes_until_a_wrap_or_padding_change() {
        let mut t = Terminal::new(4, 8).unwrap();
        t.feed(b"\x1b[?1049habcdefghijklmnopq").unwrap();
        t.resize(4, 12).unwrap();
        let base = t.frame().unwrap();
        assert_eq!(
            base.copy_suffixes().unwrap(),
            &[Some(8), Some(8), None, None]
        );

        t.feed(b"\x1b[4;1Hstatus").unwrap();
        let text = t.frame().unwrap();
        assert!(Arc::ptr_eq(
            base.shared_copy_suffixes().unwrap(),
            text.shared_copy_suffixes().unwrap()
        ));
        assert_eq!(base.changed_row_indices(&text).unwrap(), [3]);

        // The legacy wrap flags are mutable without a cell revision.
        t.begin_revision(t.revision + 1);
        t.vt.screen.grid.row_wrapped[1] = false;
        let unwrapped = t.frame().unwrap();
        assert_eq!(unwrapped.synthetic_copy_suffix_start(1), None);
        assert_eq!(text.changed_row_indices(&unwrapped).unwrap(), [1]);
        assert_eq!(text.synthetic_copy_suffix_start(1), Some(8));

        t.begin_revision(t.revision + 1);
        t.vt.screen.grid.get_mut(0, 9).character = 'x';
        let overwritten = t.frame().unwrap();
        assert_eq!(overwritten.synthetic_copy_suffix_start(0), Some(10));
        assert_eq!(base.synthetic_copy_suffix_start(0), Some(8));
        let delta = base.delta_to(&overwritten).unwrap();
        assert_eq!(
            base.apply(
                &delta,
                Limits {
                    max_rows: 4,
                    max_cols: 12,
                    max_cells: 48
                }
            )
            .unwrap(),
            overwritten
        );
        t.feed(b"\x1b[S").unwrap();
        assert!(t.frame().unwrap().copy_suffixes().is_none());
    }

    #[test]
    fn sparse_deltas_check_all_cells_when_the_previous_difference_disappears() {
        let mut t = Terminal::new(3, 120).unwrap();
        t.enable_underline_colors();
        t.enable_grapheme_clusters();
        t.enable_hyperlinks(|_, _| true);
        t.feed(b"\x1b[2;112HX").unwrap();
        let original = t.frame().unwrap();
        let limits = Limits {
            max_rows: 3,
            max_cols: 120,
            max_cells: 360,
        };
        let mut previous = original.clone();
        let edits = [
            "\x1b[2;112HY",
            "\x1b[2;112HX",
            "\x1b[2;112H\x1b[31mX\x1b[m",
            "\x1b[2;60H界",
            "\x1b[2;60H漢",
            "\x1b[2;12H\x1b]8;;https://example.test/\x1b\\a\x1b]8;;\x1b\\",
            "\x1b[2;12Ha",
            "\x1b[2;12Ha\u{301}",
            "\x1b[2;12Ha\u{302}",
            "\x1b[2;12H\x1b[4;58;5;10ma",
            "\x1b[2;12H\x1b[58;5;11ma",
        ];
        for (i, edit) in edits.iter().enumerate() {
            t.feed(edit.as_bytes()).unwrap();
            let next = t.frame().unwrap();
            for base in [&previous, &original] {
                let expected = if i == 1 && base.stamp() == original.stamp() {
                    &[][..]
                } else {
                    &[1][..]
                };
                assert_eq!(base.changed_row_indices(&next).unwrap(), expected, "{i}");
                let delta = base.delta_to(&next).unwrap();
                assert_eq!(base.apply(&delta, limits).unwrap(), next, "{i}");
            }
            previous = next;
        }
    }

    #[test]
    fn cursor_recapture_retains_suffix_proof_but_identical_rewrite_refreshes_it() {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal.feed(b"\x1b[?1049habcdefghi").unwrap();
        terminal.resize(2, 10).unwrap();
        let before = terminal.frame().unwrap();
        assert_eq!(before.synthetic_copy_suffix_start(0), Some(8));
        terminal.feed(b"\x1b[2;3H").unwrap();
        let cursor = terminal.frame().unwrap();
        assert_ne!(before.stamp(), cursor.stamp());
        assert_eq!(cursor.cursor().col, 2);
        assert_eq!(
            cursor.copy_suffixes().unwrap().as_ptr(),
            before.copy_suffixes().unwrap().as_ptr()
        );
        terminal.begin_revision(terminal.revision + 1);
        // A row rewrite must update copy provenance even if it leaves the
        // physical blank cell and its soft-wrap state unchanged.
        let blank = *terminal.vt.screen.grid.get(0, 8);
        *terminal.vt.screen.grid.get_mut(0, 8) = blank;
        let rewritten = terminal.frame().unwrap();
        assert_eq!(cursor.rows()[0].cells, rewritten.rows()[0].cells);
        assert!(rewritten.rows()[0].wrapped);
        assert_eq!(rewritten.synthetic_copy_suffix_start(0), Some(9));
        assert_eq!(before.synthetic_copy_suffix_start(0), Some(8));
    }
}
