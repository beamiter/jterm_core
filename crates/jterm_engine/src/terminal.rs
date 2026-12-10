//! Bounded terminal owner for standalone sessions.

use crate::{
    colors::{ColorState, TerminalDefaultColors},
    command_blocks::{CommandBlock, CommandBlocks},
    frame::{
        underline_color_at, CellFrame, Cursor, Limits, Row, Screen, Stamp, UnderlineRows,
        WrapProvenance,
    },
    graphemes::{self, MAX_CLUSTER_BYTES},
    grid::{PrintCheckpoint, TerminalGrid, WrapCheckpoint},
    history_reflow::{
        history_rows_retained_bytes, HistoryCopyRow, HistoryLayout, HistoryLayoutCache,
    },
    hyperlink::{
        capture_row_hyperlinks, resolve_resource, HyperlinkPolicy, HyperlinkResources,
        HyperlinkTable,
    },
    kitty_graphics::{self, inline::InlineGraphics},
    mouse::{MouseInput, MousePosition},
    native_window_ops::{self, NativeWindowGeometry, NativeWindowPixels},
    parser::{Event, Parser, ParserLimits, ParserProfile, StringKind},
    protocol_state::ProtocolState,
    retained_history::RetainedHistory,
    row_annotations::RowAnnotations,
    screen::{
        rows_to_archive_on_height_shrink, AsciiWriteStep, RegionDirection, RegionMutation,
        RowMutation, ScreenState, VerticalMotion,
    },
    semantics::{self, Dispatch, Effect, Effects, UnderlinePen},
    titles::TitleState,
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
use unicode_width::UnicodeWidthChar;

mod history_view;
mod inline_image;
pub(crate) use inline_image::ImageAnnotation;
pub use inline_image::{
    InlineImage, InlineImageId, InlineImageRow, InlineRaster, PlacedInlineImage,
    PreparedInlineImage,
};
pub use kitty_graphics::inline::PngDecoder;
mod primary_reflow;
mod row_sources;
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
        if self.limit_error.is_some() || reply.len() > MAX_FEED_BYTES - self.bytes.len() {
            self.limit_error.get_or_insert(error);
            self.refused_bytes = self.refused_bytes.saturating_add(reply.len());
        } else {
            self.bytes.extend_from_slice(reply);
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
        (None, b'c', [] | [0]) if enabled => Some(b"\x1b[?1;2c"),
        (Some(b'>'), b'c', [] | [0]) if enabled => Some(b"\x1b[>0;0;0c"),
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
/// Owned immutable primary-history snapshot. Coordinates address original
/// physical columns, not UTF-8 byte indices. It remains valid after live output.
pub struct HistoryPage {
    pub revision: u64,
    pub offset: usize,
    pub total_rows: usize,
    pub row_count: usize,
    pub text: String,
    rows: Arc<[HistoryCopyRow]>,
    raw_rows: bool,
    uncertain_reference_rows: u128,
    reference_start_complete: bool,
    paint_colors: Option<Arc<ColorState>>,
    hyperlinks: Option<HyperlinkResources>,
}
impl HistoryPage {
    /// Current colors captured when this history page was requested.
    pub fn paint_colors(&self) -> Option<&ColorState> {
        self.paint_colors.as_deref()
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
        self.rows.get(index)?.synthetic_gap
    }

    /// Exclusive physical copy endpoint of a certified synthetic blank suffix.
    pub fn synthetic_copy_suffix_start(&self, row: usize) -> Option<usize> {
        let source = self.rows.get(row)?;
        source
            .row
            .wrapped
            .then_some(source.synthetic_copy_suffix)
            .flatten()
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
        // Page construction already checks the text byte limit. Release
        // delivery needs only UTF-16 lengths and trimming boundaries.
        // Debug builds also materialize text for the consistency check.
        let text = extract_selection_bounded::<{ cfg!(debug_assertions) }, false, TRIM_PADDING>(
            &self.rows,
            (0, 0),
            (self.row_count, 0),
            false,
            Some(&mut offsets),
            None,
        )?
        .expect("unbounded copy returns text");
        debug_assert_eq!(text, self.text);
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
        selection_text(
            &self.rows,
            (start_row, start_col),
            (end_row, end_col),
            false,
        )
    }
}

#[inline(never)]
fn copy_page_offsets<const TRIM_PADDING: bool>(rows: &[HistoryCopyRow]) -> Vec<Vec<u32>> {
    let mut offsets = Vec::with_capacity(rows.len());
    let mut units = 0u32;
    let mut committed_units = 0u32;
    for (index, source) in rows.iter().enumerate() {
        let cells = &source.row.cells;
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
                || source.synthetic_gap == Some(column)
                || source
                    .synthetic_copy_suffix
                    .is_some_and(|end| column >= end)
            {
                continue;
            }
            if let Some(cluster) = cluster {
                units += cluster.encode_utf16().count() as u32;
                let content_bytes = cluster.trim_end_matches(' ').len();
                if copy_preserves_space(cell) {
                    committed_units = units;
                } else if content_bytes > 0 {
                    committed_units = units - (cluster.len() - content_bytes) as u32;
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

fn copy_preserves_space(cell: &crate::TerminalCell) -> bool {
    cell.flags.printed_space() || cell.is_written_space()
}

fn copy_content_end(cells: &[crate::TerminalCell], first: usize) -> usize {
    cells[first..]
        .iter()
        .rposition(|cell| cell.character != ' ' || copy_preserves_space(cell))
        .map_or(first, |column| first + column + 1)
}

fn selection_text(
    rows: &[HistoryCopyRow],
    start: (usize, usize),
    end: (usize, usize),
    require_literal: bool,
) -> Result<String, String> {
    extract_selection::<true, true>(rows, start, end, require_literal, None)
}

fn append_copy_cell(
    text: &mut String,
    cell: &crate::TerminalCell,
    annotations: Option<&RowAnnotations>,
    col: usize,
) {
    if let Some(cluster) = annotations.and_then(|row| row.text(col)) {
        text.push_str(cluster);
    } else {
        text.push(cell.character);
    }
}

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
fn append_ascii_copy_prefix(text: &mut String, cells: &[crate::TerminalCell]) -> (usize, usize) {
    let mut bytes = [0u8; crate::MAX_TERMINAL_COLS];
    let mut count = 0;
    let mut printed = 0;
    for (byte, cell) in bytes.iter_mut().zip(cells) {
        if !cell.character.is_ascii() || cell.flags.wide_continuation() {
            break;
        }
        *byte = cell.character as u8;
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
    text.push_str(std::str::from_utf8(&bytes[..count]).expect("ASCII copy text"));
    (count, printed)
}

fn append_materialized_copy_row(
    text: &mut String,
    source: &HistoryCopyRow,
    first_col: usize,
    last_col: usize,
) -> Option<usize> {
    let last_col = source
        .synthetic_copy_suffix
        .map_or(last_col, |end| last_col.min(end).max(first_col));
    let cells = &source.row.cells[first_col..last_col];
    let gap = source.synthetic_gap;
    let mut printed_end = None;
    if let Some(row) = source.annotations.as_deref() {
        // Visit each annotation once in physical column order.
        let mut clusters = row.texts().skip_while(|&(column, _)| column < first_col);
        let mut next = clusters.next().unwrap_or((usize::MAX, ""));
        for (index, cell) in cells.iter().enumerate() {
            let column = first_col + index;
            let cluster = if column == next.0 {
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
    rows: &[HistoryCopyRow],
    start: (usize, usize),
    end: (usize, usize),
    require_literal: bool,
    mut offsets: Option<&mut Vec<Vec<u32>>>,
    text_limit: Option<usize>,
) -> Result<Option<String>, String> {
    debug_assert!(MATERIALIZE || text_limit.is_none());
    let valid = |(row, col): (usize, usize)| {
        rows.get(row).is_some_and(|row| col <= row.row.cells.len()) || row == rows.len() && col == 0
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
    for (index, source) in rows
        .iter()
        .enumerate()
        .skip(start.0)
        .take(end.0 - start.0 + 1)
    {
        let cells = &source.row.cells;
        let first_col = if index == start.0 { start.1 } else { 0 };
        let last_col = if index == end.0 { end.1 } else { cells.len() };
        let copy_end = if TRIM_PADDING && index < end.0 && !source.row.wrapped && !require_literal {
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
        if MATERIALIZE && !require_literal && boundaries.is_none() {
            if let Some(printed) =
                append_materialized_copy_row(&mut text, source, first_col, copy_end)
            {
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
        let hard_line_end = index < end.0 && !source.row.wrapped;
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
            if index + 1 < rows.len() {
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
    Ok((!text_limit.is_some_and(|limit| text.len() > limit)).then_some(text))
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

/// Single owner of an incremental parser, screen, modes, history and frame revisions.
///
/// This initial profile preserves the Aether standalone terminal contract. It
/// accepts bounded control strings, applies ordered local effects, and returns
/// reply bytes to the caller. PTY I/O and effects with external side effects
/// belong to the owning session.
pub struct Terminal {
    mouse_report_generation: u64,
    epoch: NonZeroU64,
    max_cols: usize,
    vt: crate::vt_state::VtState,
    underline_pen: Option<UnderlinePen>,
    inactive_saved_underline: Option<Color>,
    hyperlinks: Option<(HyperlinkPolicy, HyperlinkTable)>,
    graphemes: Option<GraphemeInput>,
    window: Option<WindowState>,
    remote_clipboard: Option<RemoteClipboard>,
    window_pixels: Option<NativeWindowPixels>,
    device_answers: bool,
    terminal_version_answer: Option<Box<[u8]>>,
    colors: Option<Arc<ColorState>>,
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
    inline_graphics: Option<InlineGraphics>,
    retained_layout: Mutex<HistoryLayoutCache>,
    preserve_primary_on_resize: bool,
    reflow_primary_on_resize: bool,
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
    links: FrameLinks,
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
        scroll_origins: Option<&[Option<usize>]>,
    ) -> Option<HyperlinkResources> {
        let previous = previous.filter(|_| self.rows.len() == rows.len());
        if let Some(frame) = previous.filter(|frame| std::ptr::eq(frame.rows(), rows)) {
            return frame.shared_hyperlinks();
        }
        if let Some((previous, origins)) = previous.zip(scroll_origins) {
            self.relocated.resize_with(rows.len(), Vec::new);
            for (index, row) in rows.iter().enumerate() {
                if let Some(origin) = origins[index]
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

#[inline(never)]
fn capture_scrolled_rows(
    grid: &TerminalGrid,
    previous: &CellFrame,
    origins: &[Option<usize>],
    observed_revision: u64,
    capture_underlines: bool,
) -> (Arc<[Row]>, Option<UnderlineRows>) {
    let mut underline_colors = None;
    let rows = (0..grid.rows())
        .map(|row| {
            let retained = origins[row].filter(|_| !grid.row_changed_after(row, observed_revision));
            let original = &previous.rows()[row];
            let cells = if let Some(source) = retained {
                let cells = &previous.rows()[source].cells;
                debug_assert_eq!(cells.as_ref(), &grid[row][..]);
                cells.clone()
            } else if original.cells.as_ref() == &grid[row][..] {
                original.cells.clone()
            } else {
                Arc::from(&grid[row][..])
            };
            if capture_underlines {
                let value = if let Some(source) = retained {
                    let runs = previous.underline_row(source);
                    debug_assert!(grid
                        .underline_color_runs(row)
                        .eq(runs.map_or(&[][..], Arc::as_ref).iter().copied()));
                    runs.cloned()
                } else {
                    let runs: Vec<_> = grid.underline_color_runs(row).collect();
                    (!runs.is_empty()).then(|| runs.into())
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
                packet.value_bytes()?; // Window OSCs require a delimiter.
                let value = packet.text()?;
                match packet.code() {
                    OscCode::Directory => {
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
                        let title = TitleState::reportable_title(value);
                        self.title_changed |= command != "1" && title != self.titles.window_title;
                        self.titles.set_osc(command, &title);
                    }
                    _ => return None,
                }
                Some(Effects::new())
            }
            Event::Csi {
                params,
                private_prefix: None,
                intermediates,
                final_byte: b't',
                ..
            } if intermediates.is_empty() && matches!(params.first(), Some(20..=23)) => {
                let previous = self.titles.window_title.clone();
                let effects = self.titles.apply_hosted_window_op(params);
                self.title_changed |= previous != self.titles.window_title;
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
    scalars: Box<graphemes::ScalarCache>,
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

#[derive(Clone)]
struct RetainedGrapheme {
    text: Arc<str>,
    width: usize,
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
        screen.grid.begin_capture_revision(revision);
        screen.alt_grid.begin_capture_revision(revision);
        Ok(Self {
            mouse_report_generation: 1,
            epoch,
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
            window: None,
            remote_clipboard: None,
            window_pixels: None,
            device_answers: false,
            terminal_version_answer: None,
            colors: None,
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
            inline_graphics: None,
            retained_layout: Mutex::default(),
            preserve_primary_on_resize: false,
            reflow_primary_on_resize: false,
            command_blocks: None,
            capture_sync_end: false,
            completed_sync_frame: None,
            last_frame: Mutex::new(FrameCache::default()),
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
            .get_or_insert_with(|| InlineGraphics::new(cell_pixels, decode_png));
    }

    fn cancel_inline_upload(&mut self) {
        if let Some(graphics) = &mut self.inline_graphics {
            graphics.cancel();
        }
    }

    /// Preserve streaming grapheme continuations in paint and history.
    /// Opt in before feeding output. Presentation selectors can resize a
    /// provisional glyph while keeping committed scrolling effects.
    pub fn enable_grapheme_clusters(&mut self) {
        self.graphemes.get_or_insert_with(GraphemeInput::default);
    }

    /// Enable bounded bell and title notifications and text-area size reports.
    pub fn enable_window_updates(&mut self) {
        self.window.get_or_insert_with(WindowState::default);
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
        let denied = self.retire_remote_clipboard_reads();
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

    /// One latest bounded effect; never performs desktop IO.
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
                state.reads.admit(packet.terminator());
            } else {
                // Preserve the legacy denied response and selection alias.
                effects.push(Effect::Reply(b"\x1b]52;c;\x1b\\".to_vec()));
            }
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
    pub fn set_color_defaults(&mut self, defaults: TerminalDefaultColors) {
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
            return;
        }
        let Some(revision) = self.revision.checked_add(1) else {
            return;
        };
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
        next.default_colors = defaults;
        self.begin_revision(revision);
        self.publish_colors(next);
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
        let effects = next.apply_ember_osc(command, value, packet.terminator());
        self.publish_colors(next);
        Some(effects)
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
            input.provisional = None;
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
        use crate::input::{encode_kitty_keypad_press, keypad_begin_sequence, Key, KeypadKey};

        if let Some(sequence) = self.encode_application_keypad(position, modifiers, num_locked) {
            return Some(sequence.to_vec());
        }
        let flags = self.vt.protocol.keyboard_enhancement_flags();
        if flags != 0 && self.vt.protocol.keyboard_enhancement_limit().is_none() {
            return None;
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
        encode_kitty_keypad_press(position, logical, modifiers, num_locked, flags, None)
            .or_else(|| center.then(|| keypad_begin_sequence(modifiers).as_bytes().to_vec()))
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
            return Ok(sequence.as_bytes().to_vec());
        }
        // Named controls have xterm-specific policies. Return includes Shift
        // at both levels; Tab keeps literal backtab except Ctrl+Shift at level 2.
        // Backspace keeps Ctrl-only byte toggling; Escape and shifted Backspace
        // report modifiers at level 2. Alt retains its existing policy below.
        let modify_other_keys = self.vt.protocol.hosted_modify_other_keys();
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
                self.vt.protocol.xterm_format_other_keys(),
                false,
                named_control,
            ) {
                return Ok(sequence.into_bytes());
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
                self.vt.protocol.xterm_format_other_keys(),
                false,
                text_character,
            ) {
                return Ok(sequence.into_bytes());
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
            .then_some(if focused { b"\x1b[I" } else { b"\x1b[O" })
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
            MouseInput::Press(button) => modes.get_mouse_report(button | modifiers, column, row),
            MouseInput::Release(button) => {
                modes.get_mouse_release_report(button | modifiers, column, row)
            }
            MouseInput::Motion(button) => {
                let code = button.unwrap_or(3) | modifiers | 32;
                modes
                    .should_report_mouse_motion(button.is_some())
                    .then(|| modes.get_mouse_report(code, column, row))
                    .flatten()
            }
            MouseInput::WheelUp | MouseInput::WheelDown => {
                let up = input == MouseInput::WheelUp;
                if self.alternate_scroll_active() {
                    return self
                        .encode_key(
                            if up { "ArrowUp" } else { "ArrowDown" },
                            false,
                            false,
                            false,
                        )
                        .ok();
                }
                modes.get_mouse_report((if up { 64 } else { 65 }) | modifiers, column, row)
            }
        }?;
        if (column >= 223 || row >= 223)
            && modes
                .mouse_report_profile()
                .is_some_and(|profile| profile.encoding == crate::mouse::MouseEncoding::Legacy)
        {
            // Classic xterm uses a NUL per unrepresentable axis, rather than
            // aliasing an outlying click to its last representable cell.
            if column >= 223 {
                report[4] = 0;
            }
            if row >= 223 {
                report[5] = 0;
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
        self.encode_paste_bounded(text, self.bracketed_paste_active(), MAX_INPUT_BYTES)
    }

    pub fn bracketed_paste_active(&self) -> bool {
        self.vt.protocol.modes().contains(&2004)
    }

    /// The native clipboard shortcut preserves an explicit Enter in a shell
    /// that does not request bracketed paste.
    pub fn encode_native_paste(&self, text: &str) -> Result<Vec<u8>, String> {
        if self.bracketed_paste_active() {
            return self.encode_paste_bounded(text, true, MAX_STREAMED_PASTE_BYTES);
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
        bracketed: bool,
        byte_limit: usize,
    ) -> Result<Vec<u8>, String> {
        if text.len() > byte_limit {
            return Err("paste byte limit".into());
        }
        let mut bytes = Vec::with_capacity(text.len() + if bracketed { 12 } else { 0 });
        if bracketed {
            bytes.extend_from_slice(b"\x1b[200~");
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
        if bracketed {
            bytes.extend_from_slice(b"\x1b[201~");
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
        let effect = self
            .vt
            .screen
            .vertical_motion(m, capture, || RowSources::allocate(&mut self.row_sources));
        self.capture_history(effect.region);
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
        self.trim_history();
        if self.history.capacity() > rows {
            self.history.shrink_to_fit();
        }
    }

    fn trim_history(&mut self) {
        if self.history.len() > self.history_row_limit {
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

    fn clear_history(&mut self) {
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
    /// a different row. Alternate screen exposes an empty range at the same end.
    pub fn history_extent(&self) -> std::ops::Range<u64> {
        self.history_end - self.history_rows() as u64..self.history_end
    }

    /// Bits identify live rows whose final physical cell was skipped when a
    /// wide glyph wrapped early. Read alongside the matching paint frame.
    pub fn live_margin_gaps(&self) -> u128 {
        self.live_wrap_provenance().synthetic_gaps
    }

    fn live_wrap_provenance(&self) -> WrapProvenance {
        let grid = &self.vt.screen.grid;
        let mut provenance = WrapProvenance::default();
        for row in 0..grid.rows() {
            match grid.wrap_margin(row) {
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
        let mut decoded = Vec::new();
        let rows = self
            .history
            .iter()
            .skip(start)
            .take(end - start)
            .map(|line| HistoryCopyRow::from_line(line, &mut decoded))
            .collect();
        self.make_history_page::<true>(offset, total_rows, rows, false, text_limit)
    }

    fn make_history_page<const RAW_ROWS: bool>(
        &self,
        offset: usize,
        total_rows: usize,
        rows: Arc<[HistoryCopyRow]>,
        cached_links: bool,
        text_limit: Option<usize>,
    ) -> Result<Option<HistoryPage>, String> {
        let Some(text) = extract_selection_bounded::<true, true, RAW_ROWS>(
            &rows,
            (0, 0),
            (rows.len(), 0),
            false,
            None,
            text_limit,
        )?
        else {
            return Ok(None);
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
            uncertain_reference_rows: u128::MAX,
            reference_start_complete: false,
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
        let extension = match self.vt.screen.grid.cluster_text(anchor.row, anchor.col) {
            Some(preceding) => graphemes::extension(preceding, translated, &mut buf),
            None => input.scalars.scalar_extension(base, translated, &mut buf),
        };
        let Some(cluster) = extension else {
            return false;
        };
        if cluster.len() > MAX_CLUSTER_BYTES {
            self.unsupported();
            return true;
        }
        let mut logical_width = input
            .last_cluster
            .as_ref()
            .map_or(anchor.width, |last| last.width);
        if anchor.width == 1 && graphemes::has_wide_emoji_presentation(cluster) {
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
        if let Some(stored) = self
            .vt
            .screen
            .grid
            .set_cluster_text(anchor.row, anchor.col, cluster)
        {
            if let Some(input) = &mut self.graphemes {
                input.last_cluster = Some(RetainedGrapheme {
                    text: stored,
                    width: logical_width,
                });
            }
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
            let line = if row == anchor.row {
                checkpoint.footprint.row_annotations()
            } else {
                self.vt.screen.grid.row_annotations(row).map(Arc::as_ref)
            };
            let displaced = if self.vt.screen.insert_mode {
                cols - width..cols
            } else {
                col..col + width
            };
            if line.is_some_and(|line| !line.can_store_after_displacing(displaced, bytes)) {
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
        let printed = self.print_cell(ch, translated);
        self.vt.parser.set_repeat_source(printed);
        printed
    }

    fn print_ascii(&mut self, bytes: &[u8]) {
        // Deliver single-byte PTY chunks without evaluating batch or insert
        // eligibility. Use the same scalar path and repeat bookkeeping.
        if let [byte] = bytes {
            self.print(char::from(*byte));
            return;
        }
        if bytes.len() < 4 || self.vt.screen.insert_mode {
            // A two- or three-cell burst between rendition changes can still
            // use the guarded in-row path; insert-mode semantics stay scalar.
            if bytes.len() >= 2 && !self.vt.screen.insert_mode && self.try_print_ascii_row(bytes) {
                return;
            }
            for &byte in bytes {
                self.print(char::from(byte));
            }
            return;
        }

        if self.try_print_ascii_row(bytes) {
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
                AsciiWriteStep::NeedsWrap => self.motion(VerticalMotion::Wrap),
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

    // Batch a single row when neither end of the run needs scalar handling.
    fn try_print_ascii_row(&mut self, bytes: &[u8]) -> bool {
        let screen = &self.vt.screen;
        if screen.pending_wrap
            || bytes.len()
                > screen
                    .write_column_limit()
                    .saturating_sub(screen.cursor_col)
            || !screen.ascii_graphics()
            || screen.single_shift_pending()
        {
            return false;
        }
        let last = char::from(*bytes.last().expect("nonempty ASCII run"));
        if self.graphemes.as_ref().is_some_and(|input| {
            graphemes::may_grow(last)
                || (input.active.is_some()
                    && !screen.last_printed_char.is_some_and(|ch| ch.is_ascii()))
        }) {
            return false;
        }

        let autowrap = self.vt.protocol.modes().contains(&7);
        let screen = &mut self.vt.screen;
        screen.hosted_cir_column = None;
        let (_, written) = screen
            .write_ascii_in_row(bytes, autowrap)
            .expect("nonempty ASCII run fits the current row");
        if let Some(input) = &mut self.graphemes {
            input.active = written.printed.as_ref().map(|columns| GraphicPosition {
                row: written.row,
                col: columns.end - 1,
                width: 1,
            });
            input.provisional = None;
            input.last_cluster = None;
        }
        self.apply_written_underline(written);
        self.vt.parser.set_repeat_source(true);
        true
    }

    fn print_cell(&mut self, ch: char, translated: char) -> bool {
        let width = ch.width().unwrap_or(0);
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
        } else if self.reflow_primary_on_resize && !self.vt.screen.use_alt_buffer {
            width.min(self.vt.screen.grid.cols())
        } else {
            width
        };
        let origin_row = self.vt.screen.cursor_row;
        let origin_col = self.vt.screen.cursor_col;
        let presentation_can_change = self.graphemes.as_mut().is_some_and(|input| {
            input.scalars.presentation_can_change(translated, width)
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
                    footprint: self.vt.screen.grid.checkpoint_print(
                        self.vt.screen.cursor_row,
                        self.vt.screen.cursor_col,
                        width,
                        self.vt.screen.insert_mode,
                    ),
                    departure,
                }
            });
        let written = self
            .vt
            .screen
            .write_hosted_char_in_row(translated, width, wrap);
        if let Some(input) = &mut self.graphemes {
            input.active = written.printed.as_ref().map(|cols| GraphicPosition {
                row: written.row,
                col: cols.start,
                width,
            });
            input.provisional = provisional;
            input.last_cluster = None;
        }
        self.apply_written_underline(written);
        self.vt.screen.last_printed_char = Some(translated);
    }

    #[inline]
    fn apply_written_underline(&mut self, written: RowMutation) {
        if let (Some(underline), Some(cols)) = (&self.underline_pen, written.printed) {
            self.vt
                .screen
                .grid
                .set_underline_color(written.row, cols, underline.current);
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
        if let Some(cluster) = cluster {
            let width = cluster.width.min(self.vt.screen.grid.cols());
            for _ in 0..count {
                // The retained text already includes the translated base.
                self.write_graphic(ch, width);
                let anchor = self.graphemes.as_ref().and_then(|input| input.active);
                if let Some(anchor) = anchor {
                    if self
                        .vt
                        .screen
                        .grid
                        .set_cluster_text(anchor.row, anchor.col, &cluster.text)
                        .is_none()
                    {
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

    fn apply_dec_private_mode(&mut self, mode: u16, set: bool, now: Instant) {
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
                        .enter_xterm_alternate_screen(mode, &self.vt.protocol);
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
                    if mode == 1047 {
                        self.vt.screen.clear_hosted_alternate_screen();
                        if let Some(graphics) = &mut self.inline_graphics {
                            graphics.forget_uploads(true);
                        }
                    }
                    let exit = self.vt.screen.leave_xterm_alternate_screen(mode);
                    if let Some(effect) = exit {
                        self.switch_hosted_cursor_save_slot();
                        if self.vt.protocol.keyboard_enhancement_limit().is_some() {
                            self.vt.protocol.reset_keyboard_enhancement();
                        }
                        self.vt.protocol.switch_screen();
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
                }
                if !set && mode == 1049 {
                    semantics::restore_hosted_cursor_state(
                        &mut self.vt.screen,
                        &mut self.vt.protocol,
                        self.underline_pen.as_mut(),
                    );
                }
                // These DEC modes report the same active buffer.
                let alternate = self.vt.screen.use_alt_buffer;
                if alternate != was_alternate {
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
            42 => self.vt.screen.national_replacement_mode = set,
            1 | 9 | 12 | 25 | 45 | 66 | 67 | 1000 | 1002..=1007 | 1015 | 1045 | 2004 => (),
            1016 if self.vt.protocol.modes().supports_pixel_mouse() => (),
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
        self.motion(VerticalMotion::LineFeed);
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
        if track_printed_spaces {
            self.track_printed_spaces();
        }
        self.begin_revision(self.revision);
        let keyboard_limit = self.vt.protocol.keyboard_enhancement_limit();
        let mut protocol = initial_protocol();
        protocol.retire_keyboard_reports_from(&self.vt.protocol);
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
        self.renew_live_source_rows();
        self.vt.sync_output.end_hosted();
        if let Some(blocks) = &mut self.command_blocks {
            blocks.reset_live();
        }
    }

    fn apply_profile_event(&mut self, event: &Event<'_>, now: Instant) -> bool {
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
                        for &mode in params.iter() {
                            self.apply_dec_private_mode(mode, *final_byte == b'h', now);
                        }
                    }
                    (Some(b'?'), b's') if !colon_flags.iter().any(|flag| *flag) => {
                        crate::mode_mutation::save_dec_private_modes(
                            &self.vt.screen,
                            &mut self.vt.protocol,
                            crate::mode_mutation::SavedDecModeProfile::Hosted,
                            params,
                        );
                    }
                    (Some(b'?'), b'r') if !colon_flags.iter().any(|flag| *flag) => {
                        let modes = crate::mode_mutation::restore_dec_private_modes(
                            &self.vt.protocol,
                            crate::mode_mutation::SavedDecModeProfile::Hosted,
                            params,
                        );
                        for (mode, enabled) in modes {
                            self.apply_dec_private_mode(mode, enabled, now);
                        }
                    }
                    (None, b'h' | b'l') => {
                        for &mode in params.iter() {
                            if mode == 4 {
                                self.vt.screen.insert_mode = *final_byte == b'h';
                            } else if mode == 20 && !colon_flags.iter().any(|flag| *flag) {
                                self.vt.screen.line_feed_new_line = *final_byte == b'h';
                            } else {
                                self.unsupported();
                            }
                        }
                    }
                    (None, b'J') if first == 2 => {
                        self.vt.screen.erase_hosted_display();
                        self.renew_active_source_rows();
                        // Erased physical rows no longer continue the previous
                        // text in the standalone terminal's logical projection.
                        self.vt.screen.grid.row_wrapped.fill(false);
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
                                            self.vt.screen.grid.row_wrapped[row] = false;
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
        crate::vt_state::VtState::drive(
            self,
            input,
            |terminal| &mut terminal.vt,
            |terminal, step| terminal.dispatch_feed_step(step, source_base, now, &mut replies),
        )
        .map_err(|error| match error {
            FeedError::NoProgress => "parser made no progress".into(),
            FeedError::Dispatch(error) => error,
        })?;
        Ok(replies)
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

    #[inline(always)]
    fn dispatch_event(
        &mut self,
        event: &Event<'_>,
        end_offset: usize,
        source_base: Option<u64>,
        now: Instant,
        replies: &mut FeedReplies,
    ) -> Result<(), String> {
        if !matches!(event, Event::Print(_) | Event::Ascii(_)) {
            self.finish_grapheme();
        }
        if let Event::String {
            kind: StringKind::Apc,
            payload,
            ..
        } = event
        {
            if kitty_graphics::is_graphics_payload(payload) {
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
        if self.command_blocks.as_mut().is_some_and(|blocks| {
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
        }) {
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
                    raw_params,
                    self.underline_pen.as_mut(),
                );
                return Ok(());
            }
            _ => {}
        }
        let osc = match event {
            Event::String {
                kind: StringKind::Osc,
                payload,
                bel_terminated,
            } => Some(crate::osc::OscPacket::decode(payload, *bel_terminated)),
            _ => None,
        };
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
        if self.device_answers || self.terminal_version_answer.is_some() {
            if let Some(reply) = device_answer(
                event,
                self.device_answers,
                self.terminal_version_answer.as_deref(),
            ) {
                replies.push(reply, "reply byte limit");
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
                    replies.push_owned(reply, "reply byte limit");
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
                if selector == b"s" {
                    let columns = self.vt.screen.horizontal_margins();
                    let reply = format!("\x1bP1$r{};{}s\x1b\\", columns.start + 1, columns.end);
                    replies.push_owned(reply.into_bytes(), "reply limit");
                    return Ok(());
                }
                let reply = semantics::restorable_decrqss_reply(
                    &self.vt.screen,
                    &self.vt.protocol,
                    selector,
                    self.underline_pen.as_ref().map(|pen| pen.current),
                );
                replies.push_owned(reply, "reply limit");
                return Ok(());
            }
            if let Some(reply) =
                crate::termcap_query::hosted_termcap_query(payload, &self.vt.protocol)
            {
                replies.push(&reply, "reply limit");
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
        // DA3 defines an anonymous unit ID. Hosted DA1/DA2 have no identity
        // contract. Keep unsupported CSI c distinct from ESC c (RIS).
        if let Event::Csi {
            raw_params,
            private_prefix,
            intermediates,
            final_byte: b'c',
            ..
        } = event
        {
            if let Some(reply) = semantics::tertiary_device_attributes_reply(
                *private_prefix,
                raw_params,
                intermediates,
            ) {
                replies.push(reply, "reply limit");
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
        if matches!(event, Event::Csi {
            params,
            private_prefix: Some(b'?'),
            intermediates,
            final_byte: b'p',
            ..
        } if intermediates == b"$" && params.first() == Some(&1048))
        {
            // DECSC/DECRC share a retained slot across all save aliases.
            let reply = if self.vt.screen.saved_state.is_some() {
                b"\x1b[?1048;1$y"
            } else {
                b"\x1b[?1048;2$y"
            };
            replies.push(reply, "reply limit");
            return Ok(());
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
                            replies.push_owned(bytes, "reply limit");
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
                    if !self.apply_profile_event(event, now) {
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

    /// Retain primary rows moved above the viewport by a height reduction.
    pub fn enable_history_preserving_resize(&mut self) {
        self.preserve_primary_on_resize = true;
    }

    /// Preserve logical primary lines when an ordinary terminal changes width.
    /// Enable this before feeding output to distinguish written spaces from padding.
    pub fn enable_primary_reflow(&mut self) {
        self.reflow_primary_on_resize = true;
        self.enable_history_preserving_resize();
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
        resize_pty()?;
        self.window_pixels = pixels;
        if cols != self.vt.screen.grid.cols() {
            self.discard_history_viewport();
        }
        self.finish_grapheme();
        if let Some(blocks) = &mut self.command_blocks {
            blocks.resized();
        }
        self.begin_revision(revision);
        if self.reflow_primary_on_resize && self.reflow_primary(rows, cols) {
            self.layout = layout;
            self.retire_mouse_reports();
            return Ok(());
        }
        let transferred = if self.preserve_primary_on_resize && !self.vt.screen.use_alt_buffer {
            let grid = &self.vt.screen.grid;
            rows_to_archive_on_height_shrink(grid.rows(), rows, self.vt.screen.cursor_row, |row| {
                grid[row]
                    .iter()
                    .all(crate::TerminalCell::is_reflow_trimmable_blank)
                    && grid.row_annotations(row).is_none()
                    && grid.underline_color_runs(row).next().is_none()
            })
        } else {
            0
        };
        let discard_alternate_top = self.vt.screen.alternate_discard_top_for_resize(rows, cols);
        self.invalidate_clipped_sources(cols, transferred + discard_alternate_top);
        let change = if discard_alternate_top != 0 {
            self.vt.screen.resize_alternate_discarding_top(
                rows,
                cols,
                discard_alternate_top,
                || RowSources::allocate(&mut self.row_sources),
            )
        } else {
            self.vt.screen.resize_geometry(rows, cols, transferred, || {
                RowSources::allocate(&mut self.row_sources)
            })
        };
        if let Some(change) = change {
            for line in change.transferred {
                self.append_history(line);
            }
        }
        self.layout = layout;
        self.retire_mouse_reports();
        Ok(())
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
            links,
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
        let wrap_provenance = self.live_wrap_provenance();
        let capture_row = |index| Row {
            cells: Arc::from(&grid[index][..]),
            wrapped: grid.row_wrapped[index],
        };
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
                .with_reverse_video(reverse_video);
            *last = Some(frame.clone());
            *observed_revision = self.revision;
            *color_revision = self.color_revision;
            return Ok(frame);
        }
        let copy_suffixes = grid.copy_suffixes();
        // A hosted frame is at most 128 rows. Compute the candidate rows
        // once, then visit just those rows for cells and both metadata tables.
        const _: () = assert!(MAX_ROWS <= u128::BITS as usize);
        let all_rows = u128::MAX >> (u128::BITS as usize - grid.rows());
        let paint_rows = if previous.is_none() || rows_moved {
            all_rows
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
        let scroll_origins = previous
            .filter(|frame| {
                rows_moved && frame.cols() == grid.cols() && frame.rows().len() == grid.rows()
            })
            .and_then(|_| grid.scroll_origins(last_observation));
        let (rows, underline_colors) = if let Some((previous, origins)) =
            previous.zip(scroll_origins)
        {
            capture_scrolled_rows(
                grid,
                previous,
                origins,
                last_observation,
                self.underline_pen.is_some(),
            )
        } else {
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
                let changes = row_indices(updated).filter_map(|index| {
                    let row = &previous.rows()[index];
                    let cells_changed = row.cells.as_ref() != &grid[index][..];
                    let wrapped = grid.row_wrapped[index];
                    (row.wrapped != wrapped || cells_changed).then(|| {
                        let cells = if cells_changed {
                            Arc::from(&grid[index][..])
                        } else {
                            row.cells.clone()
                        };
                        (index, Row { cells, wrapped })
                    })
                });
                previous.update_rows(changes, updated.count_ones() as usize)
            } else {
                (0..grid.rows()).map(capture_row).collect()
            };
            let underline_colors = if self.underline_pen.is_some() {
                let mut changed = None;
                for row in row_indices(paint_rows) {
                    let before = previous.map_or(&[][..], |frame| frame.underline_color_runs(row));
                    if grid.underline_color_runs(row).eq(before.iter().copied()) {
                        continue;
                    }
                    let table = changed.get_or_insert_with(|| {
                        previous
                            .and_then(CellFrame::shared_underline_rows)
                            .map_or_else(|| vec![None; grid.rows()], |colors| colors.to_vec())
                    });
                    let runs: Vec<_> = grid.underline_color_runs(row).collect();
                    table[row] = (!runs.is_empty()).then(|| runs.into());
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
        let annotations = if self.graphemes.is_some() || self.next_inline_image_id != 0 {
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
        let frame = CellFrame::new_with_underline_colors(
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
        let hyperlinks = self
            .hyperlinks
            .as_ref()
            .filter(|(_, table)| !table.is_empty())
            .and_then(|(_, table)| links.capture(table, previous, frame.rows(), scroll_origins));
        let frame = frame
            .with_hyperlinks(hyperlinks)
            .with_paint_colors(self.colors.clone())
            .with_cursor_blink(cursor_blink)
            .with_reverse_video(reverse_video);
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
    pub fn visible_text(&self) -> String {
        (0..self.vt.screen.grid.rows())
            .map(|r| {
                self.vt.screen.grid[r].iter().enumerate().fold(
                    String::new(),
                    |mut line, (col, cell)| {
                        if let Some(cluster) = self.vt.screen.grid.cluster_text(r, col) {
                            line.push_str(cluster);
                        } else {
                            line.push(cell.character);
                        }
                        line
                    },
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod offset_specialization_tests {
    use super::*;
    use crate::grid::{TerminalCell, TerminalGrid};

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
