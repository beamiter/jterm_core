use super::{
    append_materialized_copy_row, extract_selection_from, underline_color_at, Arc, HistoryCopyRow,
    HistoryLayout, HistoryPage, HistoryPageText, Row, RowAnnotations, ScrollbackLine, SelectionRow,
    SelectionRows, Terminal, UnderlineColorRun, MAX_ROWS,
};
use crate::{
    frame::RowText,
    grid::ScrollbackContent,
    history_reflow::{
        process_history_viewport_budget, source_columns, HistoryAnchor, ProjectedHistoryRow,
    },
    retained_bytes::RetainedBytesBudget,
    RowClusters, TerminalCell,
};
use smallvec::SmallVec;
use std::{collections::VecDeque, io, ops::Range};

// Keep cell streaming out of the plain-text export path.
#[inline(never)]
fn format_streamed_archive_row<'a>(
    line: &ScrollbackLine,
    text: &mut String,
    mut annotations: impl Iterator<Item = (usize, &'a str)>,
) -> (usize, usize) {
    text.clear();
    let mut physical_end = 0;
    let mut written_space_end = 0;
    let gap = line.synthetic_margin_gap();
    let copy_end = line.synthetic_copy_suffix_start().unwrap_or(line.columns());
    let drawn_column = line
        .drawn_space_end()
        .checked_sub(1)
        .filter(|&column| column < copy_end && gap != Some(column));
    let mut next_cluster = annotations.next();
    line.visit_text_runs(|run| {
        // Compact codecs visit individual physical cells.
        if run.count == 1 && run.column < copy_end {
            let column = run.column;
            physical_end = column + 1;
            let cluster = next_cluster.filter(|&(at, _)| at == column);
            if cluster.is_some() {
                next_cluster = annotations.next();
            }
            if !run.wide_continuation && gap != Some(column) {
                if let Some((_, cluster)) = cluster {
                    text.push_str(cluster);
                } else {
                    text.push(run.character);
                }
                if run.printed_space || drawn_column == Some(column) {
                    written_space_end = text.len();
                }
            }
            return;
        }
        let columns = run.column.min(copy_end)..(run.column + run.count).min(copy_end);
        physical_end = columns.end;
        if next_cluster.is_none_or(|(column, _)| column >= columns.end) {
            let count =
                columns.len() - usize::from(gap.is_some_and(|column| columns.contains(&column)));
            if !run.wide_continuation && count > 0 {
                if count == 1 {
                    text.push(run.character);
                } else {
                    text.extend(std::iter::repeat_n(run.character, count));
                }
                if run.printed_space {
                    written_space_end = text.len();
                } else if let Some(column) = drawn_column.filter(|column| columns.contains(column))
                {
                    let remaining = column + 1..columns.end;
                    let skip = usize::from(gap.is_some_and(|column| remaining.contains(&column)));
                    written_space_end = text.len() - (remaining.len() - skip);
                }
            }
        } else {
            for column in columns {
                let cluster = next_cluster.filter(|&(at, _)| at == column);
                if cluster.is_some() {
                    next_cluster = annotations.next();
                }
                if run.wide_continuation || gap == Some(column) {
                    continue;
                }
                if let Some((_, cluster)) = cluster {
                    text.push_str(cluster);
                } else {
                    text.push(run.character);
                }
                if run.printed_space || drawn_column == Some(column) {
                    written_space_end = text.len();
                }
            }
        }
    });
    let content_columns = copy_end - usize::from(gap.is_some_and(|gap| gap < copy_end));
    // Compression may omit a trailing blank cell with a combining mark.
    for (column, cluster) in next_cluster
        .into_iter()
        .chain(annotations)
        .take_while(|&(at, _)| at < content_columns)
    {
        if let Some(drawn) = drawn_column.filter(|drawn| (physical_end..column).contains(drawn)) {
            written_space_end = text.len() + drawn + 1 - physical_end;
        }
        text.extend(std::iter::repeat_n(' ', column - physical_end));
        text.push_str(cluster);
        if drawn_column == Some(column) {
            written_space_end = text.len();
        }
        physical_end = column + 1;
    }
    if let Some(column) = drawn_column.filter(|&column| column >= physical_end) {
        let after_gap = usize::from(gap.is_some_and(|gap| (physical_end..column).contains(&gap)));
        text.extend(std::iter::repeat_n(
            ' ',
            column + 1 - physical_end - after_gap,
        ));
        written_space_end = text.len();
        physical_end = column + 1;
    }
    let end = text.trim_end_matches(' ').len().max(written_space_end);
    let implicit_padding = content_columns.saturating_sub(physical_end);
    (end, text.len() - end + implicit_padding)
}

pub(super) fn format_archive_row<'a>(
    line: &'a ScrollbackLine,
    text: &'a mut String,
) -> (&'a str, usize) {
    let annotations = line.row_annotations().filter(|row| row.has_text());
    match (line.content(), annotations) {
        (ScrollbackContent::Plain(text, trailing), None)
            if line.synthetic_margin_gap().is_none()
                && line.synthetic_copy_suffix_start().is_none()
                && line.drawn_space_end() <= line.columns() - usize::from(trailing) =>
        {
            // Plain compression puts unprinted terminal padding in trailing.
            return (text, usize::from(trailing));
        }
        (ScrollbackContent::Encoded(bytes), None)
            if line.synthetic_margin_gap().is_none()
                && line.synthetic_copy_suffix_start().is_none() =>
        {
            if let Some(copy) = line.compact_copy_text(bytes) {
                return copy;
            }
        }
        _ => {}
    }
    // Copy and search can both splice sparse wide cells and grapheme
    // replacements into the checked UTF-8 payload without visiting each pen.
    let (end, trailing) =
        if let Some(bounds) = format_wide_text(line, text, annotations.map(Arc::as_ref)) {
            bounds
        } else if let Some(row) = annotations {
            format_streamed_archive_row(line, text, row.texts())
        } else {
            format_streamed_archive_row(line, text, std::iter::empty())
        };
    (&text[..end], trailing)
}

// Dense wide pairs can store one three-byte scalar and a one-byte continuation
// cell. Check both the saved continuation columns and the UTF-8 boundaries.
#[inline(never)]
fn append_three_byte_wide_pairs(
    payload: &str,
    columns: usize,
    continuations: &[u16],
    text: &mut String,
) -> bool {
    let pairs = continuations.len();
    if pairs < 8 || payload.len() != columns + pairs * 2 {
        return false;
    }
    // A log label or trailing ASCII punctuation may flank a dense CJK run.
    // The endpoints and every stored continuation must describe that run.
    let Some(start) = usize::from(continuations[0]).checked_sub(1) else {
        return false;
    };
    let end = start + pairs * 2;
    if end > columns
        || usize::from(continuations[pairs - 1]) + 1 != end
        || !payload.as_bytes()[..start].is_ascii()
        || !continuations
            .iter()
            .enumerate()
            .all(|(index, &column)| usize::from(column) == start + 2 * index + 1)
    {
        return false;
    }
    let after = start + pairs * 4;
    let Some(suffix) = payload.get(after..) else {
        return false;
    };
    if !suffix.is_ascii() || suffix.ends_with(' ') {
        // Preserve explicit vs implicit spaces in the general copy path.
        return false;
    }
    text.clear();
    text.reserve(payload.len() - pairs);
    text.push_str(&payload[..start]);
    let mut blocks = payload.as_bytes()[start..after].chunks_exact(16);
    for block in &mut blocks {
        let word = u128::from_le_bytes(block.try_into().unwrap());
        // Each little-endian four-byte lane starts with a three-byte
        // UTF-8 lead and ends with an ASCII continuation cell.
        if word & 0x8000_00f0_8000_00f0_8000_00f0_8000_00f0
            != 0x0000_00e0_0000_00e0_0000_00e0_0000_00e0
        {
            return false;
        }
        const SCALAR: u128 = 0x00ff_ffff;
        let packed = ((word >> 24) & (SCALAR << 72))
            | ((word >> 16) & (SCALAR << 48))
            | ((word >> 8) & (SCALAR << 24))
            | (word & SCALAR);
        let packed = packed.to_le_bytes();
        // SAFETY: The input was valid UTF-8 and only ASCII padding
        // bytes following complete three-byte scalars were removed.
        text.push_str(unsafe { std::str::from_utf8_unchecked(&packed[..12]) });
    }
    for pair in blocks.remainder().chunks_exact(4) {
        if !matches!(pair[0], 0xe0..=0xef) || !pair[3].is_ascii() {
            return false;
        }
        // SAFETY: This is the complete first scalar of a checked lane.
        text.push_str(unsafe { std::str::from_utf8_unchecked(&pair[..3]) });
    }
    text.push_str(suffix);
    true
}

// The validated payload contains one scalar per stored physical column.
// Given a scalar boundary, advance to the boundary after those columns.
#[inline]
fn advance_wide_text_offset(payload: &[u8], mut offset: usize, columns: usize) -> Option<usize> {
    if columns >= 8 && payload.get(offset..offset + columns)?.is_ascii() {
        return Some(offset + columns);
    }
    const LENGTH: [u8; 16] = [1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 2, 2, 3, 4];
    for _ in 0..columns {
        let width = LENGTH[usize::from(*payload.get(offset)? >> 4)];
        debug_assert_ne!(width, 0);
        offset += usize::from(width);
    }
    Some(offset)
}

// Use wide palette text spans for rows with ordinary copy boundaries.
#[cfg(test)]
fn format_wide_archive_row(line: &ScrollbackLine, text: &mut String) -> Option<(usize, usize)> {
    format_wide_text(
        line,
        text,
        line.row_annotations()
            .filter(|row| row.has_text())
            .map(Arc::as_ref),
    )
}

#[inline(never)]
fn format_wide_text(
    line: &ScrollbackLine,
    text: &mut String,
    annotations: Option<&RowAnnotations>,
) -> Option<(usize, usize)> {
    let wide = line.wide_search_text()?;
    if line.synthetic_margin_gap().is_some() || line.synthetic_copy_suffix_start().is_some() {
        return None;
    }
    let drawn_end = line.drawn_space_end();
    let columns = wide.columns();
    if drawn_end > columns || annotations.is_some_and(|row| row.end() > columns) {
        return None;
    }
    let mut clusters = annotations.into_iter().flat_map(|row| row.texts());
    let mut next_cluster = clusters.next();
    let mut span_start = 0;
    let payload = wide.text();
    if annotations.is_none()
        && line.reflow_wide_continuations().len() >= 8
        && append_three_byte_wide_pairs(payload, columns, line.reflow_wide_continuations(), text)
    {
        return Some((text.len(), line.columns() - columns));
    }
    // The archive records every continuation in its reflow geometry.
    // Before the first replaced column, ASCII columns match byte offsets.
    let prefix = if payload.as_bytes()[0].is_ascii() {
        let first_continuation = line
            .reflow_wide_continuations()
            .first()
            .map_or(columns, |&column| usize::from(column));
        let first_annotation = next_cluster.map_or(columns, |(column, _)| column);
        let limit = columns.min(first_annotation).min(first_continuation);
        crate::parser::printable_ascii_prefix(&payload.as_bytes()[..limit])
    } else {
        0
    };
    text.clear();
    // Allow for every archived span before writing fragments into the reused buffer.
    text.reserve(payload.len());
    // A continuation is never trimmed from the stored geometry. Both
    // iterators are sorted and name only cells that omit or replace text.
    let mut continuations = line.reflow_wide_continuations().iter().copied();
    let mut next_continuation = continuations.next().map(usize::from);
    let mut column = prefix;
    let mut offset = prefix;
    loop {
        let continuation = next_continuation.unwrap_or(columns);
        let annotation = next_cluster.map_or(columns, |(column, _)| column);
        let changed = continuation.min(annotation);
        if changed == columns {
            break;
        }
        let start = advance_wide_text_offset(payload.as_bytes(), offset, changed - column)?;
        if span_start < start {
            text.push_str(&payload[span_start..start]);
        }
        if continuation == changed {
            next_continuation = continuations.next().map(usize::from);
        }
        if annotation == changed {
            if continuation != changed {
                text.push_str(next_cluster?.1);
            }
            next_cluster = clusters.next();
        }
        offset = advance_wide_text_offset(payload.as_bytes(), start, 1)?;
        span_start = offset;
        column = changed + 1;
    }
    text.push_str(&payload[span_start..]);
    let mut end = text.trim_end_matches(' ').len();
    if end < text.len() && (drawn_end != 0 || line.has_printed_spaces()) {
        let mut suffix_end = text.len();
        for (column, character, continuation, printed_space) in wide.trailing_text_cells() {
            if continuation {
                continue;
            }
            if printed_space || drawn_end == column + 1 {
                end = suffix_end;
                break;
            }
            let bytes = annotations
                .and_then(|row| row.text(column))
                .map_or(character.len_utf8(), str::len);
            suffix_end -= bytes;
            if suffix_end <= end {
                break;
            }
        }
    }
    Some((end, text.len() - end + line.columns() - columns))
}

impl Terminal {
    /// Distinguish spaces written into the live grid from erase padding. Enable
    /// before feeding text when later reads must prove an empty editor suffix.
    pub fn track_printed_spaces(&mut self) {
        self.vt.screen.grid.track_printed_spaces = true;
        self.vt.screen.alt_grid.track_printed_spaces = true;
    }

    fn primary_cursor_column(&self) -> usize {
        if self.vt.screen.pending_wrap {
            self.vt.screen.grid.cols()
        } else {
            self.vt.screen.cursor_col
        }
    }

    /// Empty primary-grid cells after the cursor, including subsequent rows.
    /// A literal space or tab written by the shell keeps the suffix nonempty.
    pub fn primary_suffix_is_empty(&self) -> Option<bool> {
        let grid = &self.vt.screen.grid;
        if self.alternate_screen_active() || !grid.track_printed_spaces {
            return None;
        }
        let row = self.vt.screen.cursor_row;
        let col = self.primary_cursor_column();
        Some((row..grid.rows()).all(|index| {
            let start = if index == row { col } else { 0 };
            grid[index][start..].iter().all(|cell| {
                cell.character == ' '
                    && !cell.flags.printed_space()
                    && !cell.flags.wide_continuation()
            })
        }))
    }

    /// Absolute primary-screen cursor in the same physical coordinate space
    /// as retained history. A pending wrap puts it after the last column.
    /// Callers should discard live anchors on a reset or geometry change.
    pub fn primary_cursor_anchor(&self) -> Option<HistoryAnchor> {
        if self.alternate_screen_active() {
            return None;
        }
        Some(HistoryAnchor {
            row: self
                .history_end
                .checked_add(self.vt.screen.cursor_row as u64)?,
            column: self.primary_cursor_column() as u16,
        })
    }

    /// Copy an exact half-open range over retained primary rows and the live
    /// grid, using their original cells. Reject tab expansions, whose cells
    /// cannot prove literal command text. At most one grid of rows is copied.
    pub fn primary_text_range(
        &self,
        start: HistoryAnchor,
        end: HistoryAnchor,
    ) -> Result<String, String> {
        let history = self.history_extent();
        let grid = &self.vt.screen.grid;
        let last = history
            .end
            .checked_add(grid.rows() as u64)
            .ok_or("row index exhausted")?;
        if self.alternate_screen_active()
            || start.row < history.start
            || start.row > end.row
            || end.row > last
        {
            return Err("primary text range out of bounds".into());
        }
        let stop = end.row.saturating_add(1).min(last);
        if stop - start.row > MAX_ROWS as u64 {
            return Err("primary text range row limit".into());
        }
        let mut rows = PrimarySelectionRows {
            terminal: self,
            range: start.row..stop,
            history,
            decoded: Vec::new(),
        };
        extract_selection_from::<true, true, false>(
            &mut rows,
            (0, usize::from(start.column)),
            ((end.row - start.row) as usize, usize::from(end.column)),
            true,
            None,
            None,
        )
        .map(|text| text.expect("unbounded copy returns text"))
    }

    /// Export the current screen and its retained text in document order.
    /// The sink can stop the scan on a byte or time limit without buffering
    /// the scrollback. A soft wrap joins rows, including at the archive edge.
    pub fn write_retained_text(&self, output: &mut impl io::Write) -> io::Result<()> {
        const SPACES: &[u8] = &[b' '; 256];
        let grid = &self.vt.screen.grid;
        let mut row_text = String::new();
        let mut padding = 0;
        let mut separate = false;
        let mut finish_row = |text: &str, trailing: usize, wrapped: bool| {
            if separate {
                output.write_all(b"\n")?;
            }
            if !text.is_empty() {
                // Padding at an earlier wrap is internal when this row
                // contains text. Only padding at a hard line end is dropped.
                while padding > 0 {
                    let count = padding.min(SPACES.len());
                    output.write_all(&SPACES[..count])?;
                    padding -= count;
                }
                output.write_all(text.as_bytes())?;
            }
            padding = if wrapped { padding + trailing } else { 0 };
            separate = !wrapped;
            Ok::<(), io::Error>(())
        };
        if !self.alternate_screen_active() {
            for line in self.history.iter() {
                let (text, trailing) = format_archive_row(line, &mut row_text);
                finish_row(text, trailing, line.is_wrapped)?;
            }
        }
        let last_drawn = (self.vt.screen.cursor_row..grid.rows())
            .rfind(|&row| {
                grid[row]
                    .iter()
                    .any(|cell| !cell.is_reflow_trimmable_blank())
                    || grid
                        .row_annotations(row)
                        .is_some_and(|line| line.has_text())
            })
            .unwrap_or(self.vt.screen.cursor_row);
        for row in 0..=last_drawn {
            if let Some(plain) = grid.plain_archive(row) {
                if grid.synthetic_margin_gap(row).is_none()
                    && grid.synthetic_copy_suffix_start(row).is_none()
                {
                    let text = plain.written_text();
                    finish_row(text, grid.cols() - text.len(), grid.row_wrapped[row])?;
                    continue;
                }
            }
            let source = SelectionRow {
                cells: &grid[row],
                wrapped: grid.row_wrapped[row],
                annotations: grid.row_annotations(row).map(Arc::as_ref),
                synthetic_gap: grid.synthetic_margin_gap(row),
                synthetic_copy_suffix: grid.synthetic_copy_suffix_start(row),
            };
            let copy_end = source.synthetic_copy_suffix.unwrap_or(source.cells.len());
            row_text.clear();
            let written =
                append_materialized_copy_row(&mut row_text, &source, 0..copy_end).unwrap_or(0);
            let end = row_text.trim_end_matches(' ').len().max(written);
            finish_row(&row_text[..end], row_text.len() - end, source.wrapped)?;
        }
        Ok(())
    }

    /// Read an archive window without decoding its paint resources. Preserve
    /// the boundary to a following row when search will append a newer prefix.
    pub(crate) fn history_search_text_into(
        &self,
        rows: Range<usize>,
        following_row: bool,
        max_bytes: usize,
        text: &mut String,
        row_text: &mut String,
    ) -> Option<u64> {
        self.format_search_window::<false>(
            rows,
            following_row,
            max_bytes,
            text,
            row_text,
            &mut Default::default(),
        )
    }

    pub(crate) fn format_search_window<const PREFIX: bool>(
        &self,
        rows: Range<usize>,
        following_row: bool,
        limit: usize,
        text: &mut String,
        row_text: &mut String,
        widths: &mut crate::history_search::RowWidths,
    ) -> Option<u64> {
        let max_bytes = if PREFIX { usize::MAX } else { limit };
        debug_assert!(rows.end <= self.history_rows());
        let row_count = rows.len();
        text.clear();
        let mut padding = 0;
        // First touch the independent payloads, then the separately allocated
        // grapheme tables. Prefix reads normally stop within one or two rows.
        #[cfg(target_arch = "x86_64")]
        if !PREFIX && row_count >= 16 && !self.history[rows.start].inline_archive() {
            let mut clusters = false;
            for line in self.history.range(rows.clone()) {
                clusters |= line.prefetch_search_text();
            }
            if clusters {
                for line in self.history.range(rows.clone()) {
                    if let Some(row) = line.row_annotations() {
                        row.prefetch_clusters();
                    }
                }
            }
        }
        for (index, line) in self.history.range(rows).enumerate() {
            let before = text.len();
            let (row, trailing) = line
                .plain_search_row()
                .unwrap_or_else(|| format_archive_row(line, row_text));
            if !row.is_empty() {
                if text.len() + padding + row.len() > max_bytes {
                    return None;
                }
                if padding != 0 {
                    text.extend(std::iter::repeat_n(' ', padding));
                    padding = 0;
                }
                text.push_str(row);
            }
            if line.is_wrapped {
                padding += trailing;
            } else {
                padding = 0;
                if following_row || index + 1 < row_count {
                    if text.len() == max_bytes {
                        return None;
                    }
                    text.push('\n');
                }
            }
            if !PREFIX && row_count == crate::history_search::SEARCH_ROWS {
                widths.record(index, text.len() - before, padding);
            }
            if PREFIX && text.len() >= limit {
                return Some(self.revision);
            }
        }
        if text.len() + padding > max_bytes {
            return None;
        }
        text.extend(std::iter::repeat_n(' ', padding));
        Some(self.revision)
    }

    #[cfg(test)]
    pub(crate) fn history_search_text(
        &self,
        rows: Range<usize>,
        following_row: bool,
        max_bytes: usize,
    ) -> Option<(u64, String)> {
        let mut text = String::new();
        let revision = self.history_search_text_into(
            rows,
            following_row,
            max_bytes,
            &mut text,
            &mut String::new(),
        )?;
        Some((revision, text))
    }

    /// Index the retained archive at the current width. The caller owns the
    /// index while reading history, and repeated captures can reuse it.
    pub fn history_layout(&self) -> Result<Arc<HistoryLayout>, String> {
        self.read_history_layout(None)
    }

    /// Use the process viewport budget to keep the index and its decoded
    /// window available between independent reads for this terminal.
    pub fn history_layout_for_viewport(&self) -> Result<Arc<HistoryLayout>, String> {
        self.read_history_layout(Some(process_history_viewport_budget()))
    }

    fn read_history_layout(
        &self,
        retention: Option<&Arc<RetainedBytesBudget>>,
    ) -> Result<Arc<HistoryLayout>, String> {
        let mut cache = self
            .retained_layout
            .lock()
            .map_err(|_| "history layout cache poisoned")?;
        Ok(cache.read(
            &self.history,
            self.history_extent(),
            self.vt.screen.grid.cols(),
            retention,
        ))
    }

    fn is_current_history_layout(&self, layout: &HistoryLayout) -> Result<bool, String> {
        let cache = self
            .retained_layout
            .lock()
            .map_err(|_| "history layout cache poisoned")?;
        Ok(cache.is_current(layout))
    }

    /// Release the terminal's retained viewport when the reader leaves.
    pub fn release_history_viewport(&self) {
        if let Ok(mut cache) = self.retained_layout.lock() {
            cache.release_retained();
        }
    }

    /// Validate a stable physical cell before resolving it in any history layout.
    pub fn retains_history_anchor(&self, anchor: HistoryAnchor) -> bool {
        let extent = self.history_extent();
        extent.contains(&anchor.row)
            && usize::from(anchor.column)
                < self.history[(anchor.row - extent.start) as usize].columns()
    }

    /// Return the original cell behind one rendered history coordinate. The
    /// layout and source geometry are the same ones used to paint the page.
    pub fn projected_history_source(
        &self,
        layout: &HistoryLayout,
        row: usize,
        column: usize,
    ) -> Option<HistoryAnchor> {
        if layout.extent != self.history_extent()
            || layout.columns != self.vt.screen.grid.cols()
            || !self.is_current_history_layout(layout).ok()?
        {
            return None;
        }
        let Some(projected) = layout.projected_row(row) else {
            let start = layout.anchor_at(row)?;
            let line = &self.history[(start.row - layout.extent.start) as usize];
            return (column < line.columns()).then_some(HistoryAnchor {
                row: start.row,
                column: column as u16,
            });
        };
        if column >= usize::from(projected.cells) {
            return None;
        }
        let start = projected.anchor;
        let mut remaining = column;
        let mut raw_column = usize::from(start.column);
        for raw_row in start.row..layout.extent.end {
            let line = &self.history[(raw_row - layout.extent.start) as usize];
            let end = source_columns(line);
            if layout.columns != 1 {
                let span = end.saturating_sub(raw_column);
                if remaining < span {
                    return Some(HistoryAnchor {
                        row: raw_row,
                        column: (raw_column + remaining) as u16,
                    });
                }
                remaining -= span;
            } else {
                for cell in raw_column..end {
                    if line
                        .reflow_wide_continuations()
                        .binary_search(&(cell as u16))
                        .is_ok()
                    {
                        continue;
                    }
                    if remaining == 0 {
                        return Some(HistoryAnchor {
                            row: raw_row,
                            column: cell as u16,
                        });
                    }
                    remaining -= 1;
                }
            }
            raw_column = 0;
            if !line.is_wrapped {
                break;
            }
        }
        None
    }

    /// Materialize only the requested rows. The raw archive and its row
    /// identities are retained for subsequent widths and existing readers.
    pub fn projected_history_page(
        &self,
        layout: &HistoryLayout,
        first: usize,
        limit: usize,
    ) -> Result<HistoryPage, String> {
        self.read_projected_history_page(
            layout,
            first,
            limit,
            false,
            HistoryPageText::Include(None),
        )
        .map(|page| page.expect("unbounded capture returns a page"))
    }

    /// Capture a scrolling viewport, sharing decoded rows with the previous
    /// viewport from the same layout when the cache has room.
    pub fn projected_history_viewport_page(
        &self,
        layout: &HistoryLayout,
        first: usize,
        limit: usize,
    ) -> Result<HistoryPage, String> {
        self.read_projected_history_page(layout, first, limit, true, HistoryPageText::Include(None))
            .map(|page| page.expect("unbounded capture returns a page"))
    }

    /// Capture rows and paint resources for a scrolling viewport. The page's
    /// preassembled [copy text](HistoryPage::text) is empty. Row-based
    /// selection and text access remain available through the page.
    pub fn projected_history_viewport_rows(
        &self,
        layout: &HistoryLayout,
        first: usize,
        limit: usize,
    ) -> Result<HistoryPage, String> {
        self.read_projected_history_page(layout, first, limit, true, HistoryPageText::Omit)
            .map(|page| page.expect("row capture returns a page"))
    }

    /// Paint one grid plus the bottom edge revealed by fractional scrolling.
    /// Only this presentation path may read one row past the grid limit. The
    /// underlying PTY, clipboard pages and reference mask retain their bounds.
    pub fn projected_history_canvas_rows(
        &self,
        layout: &HistoryLayout,
        first: usize,
        limit: usize,
    ) -> Result<HistoryPage, String> {
        self.read_projected_history_page(layout, first, limit, true, HistoryPageText::Canvas)
            .map(|page| page.expect("row capture returns a page"))
    }

    /// Reuse viewport rows while honoring a caller's copy-text byte budget.
    /// An oversized page returns `None` without assembling its remaining text.
    pub fn projected_history_viewport_page_with_text_limit(
        &self,
        layout: &HistoryLayout,
        first: usize,
        limit: usize,
        text_limit: usize,
    ) -> Result<Option<HistoryPage>, String> {
        self.read_projected_history_page(
            layout,
            first,
            limit,
            true,
            HistoryPageText::Include(Some(text_limit)),
        )
    }

    /// Visit the text coordinates of a projected history page without building
    /// clipboard text or resolving hyperlinks. Return `false` from the
    /// visitor to stop the scan at a row.
    pub fn visit_projected_history_text_rows(
        &self,
        layout: &HistoryLayout,
        first: usize,
        limit: usize,
        mut visit: impl FnMut(RowText<'_>) -> bool,
    ) -> Result<bool, String> {
        let end = self.projected_history_page_end(layout, first, limit)?;
        let mut reader = HistoryReader::new(&self.history, layout);
        for index in first..end {
            let complete = if let Some(row) = layout.projected_row(index) {
                reader.visit_visible_text(row, &mut visit)
            } else {
                let line = &self.history[index];
                line.decompress_into(&mut reader.decoded);
                visit(RowText {
                    cells: &reader.decoded,
                    wrapped: line.is_wrapped,
                    clusters: line
                        .row_annotations()
                        .map_or_else(RowClusters::default, |row| row.texts()),
                    synthetic_gap: line.synthetic_margin_gap(),
                    synthetic_copy_suffix: line
                        .is_wrapped
                        .then(|| line.synthetic_copy_suffix_start())
                        .flatten(),
                })
            };
            if !complete {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn projected_history_page_end(
        &self,
        layout: &HistoryLayout,
        first: usize,
        limit: usize,
    ) -> Result<usize, String> {
        if limit == 0 || limit > MAX_ROWS || first > layout.len() {
            return Err("history page out of bounds".into());
        }
        if layout.extent != self.history_extent()
            || layout.columns != self.vt.screen.grid.cols()
            || !self.is_current_history_layout(layout)?
        {
            return Err("history layout is stale".into());
        }
        Ok((first + limit).min(layout.len()))
    }

    fn read_projected_history_page(
        &self,
        layout: &HistoryLayout,
        first: usize,
        limit: usize,
        use_cache: bool,
        text: HistoryPageText,
    ) -> Result<Option<HistoryPage>, String> {
        let edge = usize::from(matches!(text, HistoryPageText::Canvas) && limit == MAX_ROWS + 1);
        let end = self.projected_history_page_end(layout, first, limit - edge)?;
        let end = (end + edge).min(layout.len());
        // HistoryPage::has_uncertain_reference_boundary conservatively rejects
        // the overscan row beyond the mask, even on a fully wrapped line.
        let uncertain_reference_rows = (first..end)
            .take(u128::BITS as usize)
            .enumerate()
            .filter(|&(_, index)| {
                layout
                    .has_uncertain_reference_boundary(index)
                    .unwrap_or_else(|| self.history[index].has_uncertain_reference_boundary())
            })
            .fold(0, |rows, (offset, _)| rows | (1 << offset));
        let reference_start_complete =
            first
                .checked_sub(1)
                .map_or(layout.extent.start == 0, |previous| {
                    !layout
                        .projected_row(previous)
                        .map_or_else(|| self.history[previous].is_wrapped, |row| row.wrapped)
                });
        let mut reader = HistoryReader::new(&self.history, layout);
        let materialize = |index: usize| match layout.projected_row(index) {
            Some(projected) => reader.read_visible(projected),
            None => HistoryCopyRow::from_line(&self.history[index], &mut reader.decoded),
        };
        let cache = use_cache.then(|| layout.viewport.lock().ok()).flatten();
        let (rows, cached_links) = if let Some(mut cache) = cache {
            let collect_links = self
                .hyperlinks
                .as_ref()
                .is_some_and(|(_, table)| !table.is_empty());
            cache.read(
                first..end,
                materialize,
                collect_links,
                process_history_viewport_budget(),
            )
        } else {
            ((first..end).map(materialize).collect(), false)
        };
        let mut page = self.make_history_page::<false>(
            layout.len() - end,
            layout.len(),
            rows,
            cached_links,
            text,
        )?;
        if let Some(page) = &mut page {
            page.uncertain_reference_rows = uncertain_reference_rows;
            page.reference_start_complete = reference_start_complete;
        }
        Ok(page)
    }
}

fn empty_projected_cells() -> Arc<[TerminalCell]> {
    static EMPTY: std::sync::LazyLock<Arc<[TerminalCell]>> =
        std::sync::LazyLock::new(|| Arc::from([]));
    Arc::clone(&EMPTY)
}

pub(super) type ProtectedColumns = SmallVec<[u16; 4]>;

struct PrimarySelectionRows<'a> {
    terminal: &'a Terminal,
    range: Range<u64>,
    history: Range<u64>,
    // Exact copies are synchronous, so no caller can retain these decoded cells.
    decoded: Vec<TerminalCell>,
}

impl SelectionRows for PrimarySelectionRows<'_> {
    fn len(&self) -> usize {
        (self.range.end - self.range.start) as usize
    }

    fn columns(&self, index: usize) -> Option<usize> {
        let row = self.range.start + index as u64;
        if row >= self.range.end {
            return None;
        }
        Some(if row < self.history.end {
            self.terminal.history[(row - self.history.start) as usize].columns()
        } else {
            self.terminal.vt.screen.grid.cols()
        })
    }

    fn row(&mut self, index: usize) -> SelectionRow<'_> {
        let row = self.range.start + index as u64;
        if row < self.history.end {
            let line = &self.terminal.history[(row - self.history.start) as usize];
            line.decompress_into(&mut self.decoded);
            SelectionRow {
                cells: &self.decoded,
                wrapped: line.is_wrapped,
                annotations: line.row_annotations().map(Arc::as_ref),
                synthetic_gap: line.synthetic_margin_gap(),
                synthetic_copy_suffix: line.synthetic_copy_suffix_start(),
            }
        } else {
            let grid = &self.terminal.vt.screen.grid;
            let row = (row - self.history.end) as usize;
            SelectionRow {
                cells: &grid[row],
                wrapped: grid.row_wrapped[row],
                annotations: grid.row_annotations(row).map(Arc::as_ref),
                synthetic_gap: grid.synthetic_margin_gap(row),
                synthetic_copy_suffix: grid.synthetic_copy_suffix_start(row),
            }
        }
    }
}

/// Reflow and text visitors consume cells before the reader advances.
/// Only a retained page needs an immutable copy of the projected slice.
#[derive(Default)]
pub(super) struct ProjectedCells<'a> {
    pub(super) cells: &'a [TerminalCell],
    pub(super) underline: Vec<UnderlineColorRun>,
    pub(super) annotations: Option<Arc<RowAnnotations>>,
}

pub(super) struct HistoryReader<'a> {
    raw: &'a VecDeque<ScrollbackLine>,
    cached: Option<usize>,
    decoded: Vec<TerminalCell>,
    projected: Vec<TerminalCell>,
    first: u64,
    single_column: bool,
    live_protection: &'a [ProtectedColumns],
}

impl<'a> HistoryReader<'a> {
    pub(super) fn new(raw: &'a VecDeque<ScrollbackLine>, layout: &HistoryLayout) -> Self {
        Self {
            raw,
            cached: None,
            decoded: Vec::new(),
            projected: Vec::new(),
            first: layout.extent.start,
            single_column: layout.columns == 1,
            live_protection: &[],
        }
    }

    pub(super) fn with_live_protection(mut self, protection: &'a [ProtectedColumns]) -> Self {
        self.live_protection = protection;
        self
    }

    // Text and paint can alternate on one source. Apply the live screen
    // protection overlay when either consumer populates the shared prefix.
    fn decode_prefix(
        line: &ScrollbackLine,
        end: usize,
        protection: Option<&ProtectedColumns>,
        decoded: &mut Vec<TerminalCell>,
    ) {
        line.decompress_prefix_into(end, decoded);
        if let Some(columns) = protection {
            for &column in columns {
                if let Some(cell) = decoded.get_mut(usize::from(column)) {
                    cell.flags.set_protected(true);
                }
            }
        }
    }

    fn visit_visible_text(
        &mut self,
        row: ProjectedHistoryRow,
        visit: &mut impl FnMut(RowText<'_>) -> bool,
    ) -> bool {
        let index = (row.anchor.row - self.first) as usize;
        let start = usize::from(row.anchor.column);
        let width = usize::from(row.cells);
        let columns = start..start + width;
        let line = &self.raw[index];
        let annotations = line.row_annotations();
        let source_end = source_columns(line);
        // A text visitor consumes the slice synchronously. Decode each
        // source once, including compact rows split across several visits.
        // A slice of one source preserves physical columns. Joined rows and
        // width-one normalization still use the general projector.
        if width != 0 && !self.single_column && columns.end <= source_end {
            if self.cached != Some(index) {
                Self::decode_prefix(
                    line,
                    source_end,
                    self.live_protection.get(index),
                    &mut self.decoded,
                );
                self.cached = Some(index);
            }
            if let Some(cells) = self.decoded.get(columns.clone()) {
                return visit(RowText {
                    cells,
                    wrapped: row.wrapped,
                    clusters: annotations
                        .map_or_else(RowClusters::default, |row| row.texts_in(columns)),
                    synthetic_gap: None,
                    synthetic_copy_suffix: None,
                });
            }
        }
        let source = self.project(row);
        visit(RowText {
            cells: source.cells,
            wrapped: row.wrapped,
            clusters: source
                .annotations
                .as_deref()
                .map_or_else(RowClusters::default, RowAnnotations::texts),
            synthetic_gap: None,
            synthetic_copy_suffix: None,
        })
    }

    // Paint publishes immutable cells.
    fn direct_cells(
        &self,
        line: &ScrollbackLine,
        index: usize,
        columns: Range<usize>,
    ) -> Option<Arc<[TerminalCell]>> {
        if !columns.is_empty()
            && !self.single_column
            && self.cached != Some(index)
            && self
                .live_protection
                .get(index)
                .is_none_or(|columns| columns.is_empty())
            && line.underline_color_runs().is_empty()
            && columns.end <= source_columns(line)
        {
            if columns.start == 0 && columns.end == source_columns(line) {
                return line.paint_cells_in(columns);
            }
            return line.ascii_cells_in(columns);
        }
        None
    }

    // Page materialization is cold relative to retained viewport cache hits.
    // Keep its optional direct decoder out of the shared full-reader hot path.
    #[inline(never)]
    fn read_visible(&mut self, row: ProjectedHistoryRow) -> HistoryCopyRow {
        let index = (row.anchor.row - self.first) as usize;
        let column = usize::from(row.anchor.column);
        let line = &self.raw[index];
        if line.row_annotations().is_none() {
            if let Some(cells) =
                self.direct_cells(line, index, column..column + usize::from(row.cells))
            {
                return HistoryCopyRow {
                    row: Row {
                        cells,
                        wrapped: row.wrapped,
                    },
                    underline_colors: None,
                    annotations: None,
                    hyperlink_ids: None,
                    synthetic_gap: None,
                    synthetic_copy_suffix: None,
                };
            }
        }
        self.read(row)
    }

    fn read(&mut self, row: ProjectedHistoryRow) -> HistoryCopyRow {
        let source = self.project(row);
        HistoryCopyRow {
            row: Row {
                cells: if source.cells.is_empty() {
                    empty_projected_cells()
                } else {
                    Arc::from(source.cells)
                },
                wrapped: row.wrapped,
            },
            underline_colors: (!source.underline.is_empty()).then(|| source.underline.into()),
            annotations: source.annotations,
            hyperlink_ids: None,
            synthetic_gap: None,
            synthetic_copy_suffix: None,
        }
    }

    pub(super) fn project(&mut self, row: ProjectedHistoryRow) -> ProjectedCells<'_> {
        let width = usize::from(row.cells);
        if width == 0 {
            return ProjectedCells::default();
        }
        let cells = &mut self.projected;
        cells.clear();
        let mut direct_cells = None;
        let mut underline: Vec<UnderlineColorRun> = Vec::new();
        let mut annotations = RowAnnotations::default();
        let mut index = (row.anchor.row - self.first) as usize;
        let mut column = usize::from(row.anchor.column);
        while cells.len() < width {
            let line = &self.raw[index];
            if self.cached != Some(index) {
                Self::decode_prefix(
                    line,
                    source_columns(line),
                    self.live_protection.get(index),
                    &mut self.decoded,
                );
                self.cached = Some(index);
            }
            let source = &self.decoded;
            let source_end = source.len();
            let source_start = column.min(source_end);
            let source_annotations = line.row_annotations();
            let source_underline = line.underline_color_runs();
            if !self.single_column {
                let count = (width - cells.len()).min(source_end - source_start);
                let target_start = cells.len();
                let end = source_start + count;
                let one_source = target_start == 0 && count == width;
                if one_source {
                    direct_cells = Some(source_start..end);
                } else {
                    if target_start == 0 {
                        cells.reserve(width);
                    }
                    cells.extend_from_slice(&source[source_start..end]);
                }
                if let Some(source) = source_annotations {
                    annotations.append_columns_from(source, source_start..end, target_start);
                }
                let first =
                    source_underline.partition_point(|run| usize::from(run.end) <= source_start);
                for run in source_underline[first..]
                    .iter()
                    .take_while(|run| usize::from(run.start) < end)
                {
                    let start =
                        target_start + usize::from(run.start).max(source_start) - source_start;
                    let end = target_start + usize::from(run.end).min(end) - source_start;
                    if let Some(previous) = underline.last_mut().filter(|previous| {
                        usize::from(previous.end) == start && previous.color == run.color
                    }) {
                        previous.end = end as u16;
                    } else {
                        underline.push(UnderlineColorRun {
                            start: start as u16,
                            end: end as u16,
                            color: run.color,
                        });
                    }
                }
                if one_source {
                    break;
                }
                column = 0;
                index += 1;
                continue;
            }
            cells.reserve(width - cells.len());
            for (raw_column, &cell) in source
                .iter()
                .enumerate()
                .take(source_end)
                .skip(source_start)
            {
                let mut cell = cell;
                if self.single_column && cell.flags.wide_continuation() {
                    continue;
                }
                if self.single_column {
                    cell.flags.set_wide(false);
                }
                let column = cells.len();
                if let Some(source) = source_annotations {
                    if let Some(text) = source.cluster_text(raw_column) {
                        annotations.set(column, text.clone());
                    }
                    if let Some(slice) = source.image_at(raw_column) {
                        annotations.set_image(column, slice.clone());
                    }
                }
                if let Some(color) = underline_color_at(source_underline, raw_column) {
                    let column = column as u16;
                    if let Some(run) = underline
                        .last_mut()
                        .filter(|run| run.end == column && run.color == color)
                    {
                        run.end += 1;
                    } else {
                        underline.push(UnderlineColorRun {
                            start: column,
                            end: column + 1,
                            color,
                        });
                    }
                }
                cells.push(cell);
                if cells.len() == width {
                    break;
                }
            }
            column = 0;
            index += 1;
        }
        ProjectedCells {
            cells: direct_cells.map_or(cells.as_slice(), |range| &self.decoded[range]),
            underline,
            annotations: (!annotations.is_empty()).then(|| Arc::new(annotations)),
        }
    }
}

#[cfg(test)]
mod underline_projection_tests {
    use super::*;
    use crate::{Color, TerminalCell};

    #[test]
    fn borrowed_plain_copy_preserves_printed_spaces_and_implicit_padding() {
        for sample in [
            "a b ",
            "é l ",
            "long plain text stored outside the inline row ",
        ] {
            for marked in [0, 1, 2] {
                let mut grid = crate::grid::TerminalGrid::new(1, 64);
                for (cell, character) in grid[0].iter_mut().zip(sample.chars()) {
                    cell.character = character;
                    if character == ' ' {
                        crate::grid::set_copy_space_flags_for_test(&mut cell.flags, marked);
                    }
                }
                let line = grid.archive_row_compact(0, false, &mut Vec::new());
                let ScrollbackContent::Plain(text, trailing) = line.content() else {
                    panic!("plain row");
                };
                let expected = if marked == 1 {
                    sample
                } else {
                    sample.trim_end_matches(' ')
                };
                assert_eq!(text, expected);
                assert_eq!(usize::from(trailing), 64 - expected.chars().count());

                let mut scratch = String::new();
                let (copy, padding) = format_archive_row(&line, &mut scratch);
                if marked == 2 {
                    // The plain storage omits this suffix but the draw bitmap
                    // proves the last space was explicitly printed.
                    assert_eq!(copy, sample);
                    assert_eq!(padding, 64 - sample.chars().count());
                } else {
                    assert_eq!((copy, padding), (text, usize::from(trailing)));
                    assert_eq!(copy.as_ptr(), text.as_ptr());
                    assert_eq!(scratch.capacity(), 0);
                }
            }
        }
    }

    #[test]
    fn borrowed_compact_copy_matches_streamed_spaces_and_fallbacks() {
        for wrapped in [false, true] {
            for marked in 0..4 {
                let mut grid = crate::grid::TerminalGrid::new(1, 100);
                let text = "colored copy text with spaces ".repeat(2);
                for (cell, character) in grid[0].iter_mut().zip(text.chars()) {
                    cell.character = character;
                    cell.foreground = Color::Red;
                    cell.background = Color::Blue;
                    cell.flags.set_overline(true);
                    cell.hyperlink_id = crate::HyperlinkId::from_raw(3);
                    if character == ' ' {
                        crate::grid::set_copy_space_flags_for_test(&mut cell.flags, marked);
                    }
                }
                grid.row_wrapped[0] = wrapped;
                let line = grid.archive_row_compact(0, false, &mut Vec::new());
                let mut streamed = String::new();
                let (end, trailing) =
                    format_streamed_archive_row(&line, &mut streamed, std::iter::empty());
                let mut scratch = String::new();
                let (actual, padding) = format_archive_row(&line, &mut scratch);
                assert_eq!((actual, padding), (&streamed[..end], trailing));
                let ScrollbackContent::Encoded(bytes) = line.content() else {
                    panic!("compact row")
                };
                if let Some((borrowed, _)) = line.compact_copy_text(bytes) {
                    assert_eq!(actual.as_ptr(), borrowed.as_ptr());
                    assert_eq!(scratch.capacity(), 0);
                }

                let mut gap = line.clone();
                gap.is_wrapped = true;
                gap.set_synthetic_margin_gap(true);
                let mut gap_stream = String::new();
                let (end, trailing) =
                    format_streamed_archive_row(&gap, &mut gap_stream, std::iter::empty());
                assert_eq!(
                    format_archive_row(&gap, &mut scratch),
                    (&gap_stream[..end], trailing)
                );
                assert!(!scratch.is_empty());
                let mut annotated = line.clone();
                let mut annotations = RowAnnotations::default();
                annotations.set(1, Arc::from("o\u{301}"));
                annotated.attach_decorations(Vec::new(), Some(Arc::new(annotations)));
                let mut expected = String::new();
                let (end, trailing) = format_streamed_archive_row(
                    &annotated,
                    &mut expected,
                    annotated.row_annotations().unwrap().texts(),
                );
                assert_eq!(
                    format_archive_row(&annotated, &mut scratch),
                    (&expected[..end], trailing)
                );
            }
        }
    }

    #[test]
    fn retained_export_streams_wide_archive_and_live_text_to_bounded_sink() {
        let mut terminal = Terminal::new(2, 12).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.track_printed_spaces();
        let archived = "0123456789界e\u{301}  👩\u{200d}💻END  ";
        terminal.feed(archived.as_bytes()).unwrap();
        terminal.feed(b"\r\nnext\r\nlive").unwrap();
        assert!(terminal
            .history
            .iter()
            .any(|line| line.wide_search_text().is_some()));

        let expected = format!("{archived}\nnext\nlive");
        let mut output = Vec::new();
        terminal.write_retained_text(&mut output).unwrap();
        assert_eq!(output, expected.as_bytes());

        let cut = expected.find('👩').unwrap() + 2;
        let mut limited = vec![0; cut];
        let failure = terminal
            .write_retained_text(&mut &mut limited[..])
            .unwrap_err();
        assert_eq!(failure.kind(), io::ErrorKind::WriteZero);
        assert_eq!(limited, expected.as_bytes()[..cut]);
    }

    #[test]
    fn retained_export_streams_dense_wide_pairs_across_an_archived_wrap() {
        let mut terminal = Terminal::new(2, 120).unwrap();
        let archived = "界语字行列端机核".repeat(9);
        terminal
            .feed(format!("\x1b[38;5;52m{archived}\x1b[m\r\nnext\r\nlive").as_bytes())
            .unwrap();
        assert_eq!(terminal.history.len(), 2);
        assert!(terminal.history[0].is_wrapped);
        for line in terminal.history.iter() {
            let compact = line.wide_search_text().expect("compact wide archive");
            assert_eq!(
                line.reflow_wide_continuations().len() * 2,
                compact.columns()
            );
        }

        let expected = format!("{archived}\nnext\nlive");
        let mut output = Vec::new();
        terminal.write_retained_text(&mut output).unwrap();
        assert_eq!(output, expected.as_bytes());
        let mut prefix = [0; 182];
        assert_eq!(
            terminal
                .write_retained_text(&mut &mut prefix[..])
                .unwrap_err()
                .kind(),
            io::ErrorKind::WriteZero
        );
        assert_eq!(prefix, expected.as_bytes()[..prefix.len()]);
    }

    // Keep an independent copy oracle when search and export share the same fast path.
    fn streamed_copy<'a>(line: &ScrollbackLine, out: &'a mut String) -> (&'a str, usize) {
        let clusters = line
            .row_annotations()
            .into_iter()
            .flat_map(|row| row.texts());
        let (end, padding) = format_streamed_archive_row(line, out, clusters);
        (&out[..end], padding)
    }

    #[test]
    fn copied_history_matches_streaming_for_drawn_tails_and_replaced_glyphs() {
        let lines = [
            "\x1b[32mcolored text with two drawn spaces  \x1b[m\r\n",
            "\x1b[2m│──\x1b[m \x1b[32mcolored text with a suffix  \x1b[m\r\n",
            "\x1b[32mcolored e\u{301} text with 👩‍💻 and a tail  \x1b[m\r\n",
            "\x1b[2m│──\x1b[m \x1b[32me\u{301} with 界 and 👩‍💻\x1b[m\r\n",
            "\x1b[31mshort text\x1b[m                 \r\n",
            "\x1b[32mtext \x1b[m#\x1b[31mnew text\x1b[m          \r\n",
            "\x1b[4:3;58:2:19:31:47m e\u{301} text\x1b[m \x1b[32mtail\x1b[m\r\n",
        ];
        for tracked in [false, true] {
            let mut terminal = Terminal::new(9, 120).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.enable_underline_colors();
            if tracked {
                terminal.enable_primary_reflow();
            }
            terminal.set_history_row_limit(64);
            terminal.feed(lines.concat().repeat(16).as_bytes()).unwrap();
            assert_eq!(terminal.history_rows(), 64);
            let mut scratch = String::new();
            let mut oracle = String::new();
            for row in terminal.history.iter() {
                assert_eq!(
                    format_archive_row(row, &mut scratch),
                    streamed_copy(row, &mut oracle)
                );
            }
        }
    }

    #[test]
    fn wide_search_formats_exact_text_and_padding_at_common_boundaries() {
        for wrapped in [false, true] {
            for space in [0, 1, 2] {
                let mut grid = crate::grid::TerminalGrid::new(1, 48);
                for (column, token) in "wide界 體 e   abcdefghijklmnopqrst".chars().enumerate() {
                    let cell = grid.get_mut(0, column);
                    cell.character = token;
                    cell.foreground = Color::Rgb(138, 92, 63);
                    cell.flags.set_wide(matches!(token, '界' | '體'));
                    cell.flags.set_wide_continuation(matches!(column, 5 | 7));
                    if token == ' ' && !cell.flags.wide_continuation() {
                        crate::grid::set_copy_space_flags_for_test(&mut cell.flags, space);
                    }
                }
                let drawn = grid.get_mut(0, 44);
                crate::grid::set_copy_space_flags_for_test(&mut drawn.flags, space);
                grid[0][47].character = 'z';
                grid[0][5].character = '𐍈';
                grid.set_cluster_text(0, 5, "𐍈\u{301}").unwrap();
                grid.set_cluster_text(0, 8, "e\u{301}").unwrap();
                grid.set_cluster_text(0, 43, " \u{301}").unwrap();
                grid.row_wrapped[0] = wrapped;
                let line = grid.archive_row_compact(0, false, &mut Vec::new());
                assert!(line.wide_search_text().is_some());
                let mut copy = String::new();
                let mut search = String::new();
                for (gap, suffix) in [
                    (false, None),
                    (true, None),
                    (true, Some(45)),
                    (false, Some(7)),
                ] {
                    if !wrapped && (gap || suffix.is_some()) {
                        continue;
                    }
                    let mut line = line.clone();
                    line.set_synthetic_margin_gap(gap);
                    if let Some(suffix) = suffix {
                        line.set_synthetic_copy_suffix_start(suffix);
                    }
                    let actual = format_wide_archive_row(&line, &mut search);
                    if gap || suffix.is_some() {
                        assert!(actual.is_none());
                    } else {
                        let (end, padding) = actual.unwrap();
                        assert!(!search[..end].contains('𐍈'));
                        assert_eq!(
                            (&search[..end], padding),
                            streamed_copy(&line, &mut copy),
                            "wrapped {wrapped}, space {space}",
                        );
                    }
                }
                grid[0][44] = TerminalCell::default();
                grid[0][47] = TerminalCell::default();
                grid.set_cluster_text(0, 43, " \u{301}").unwrap();
                let outside_payload = grid.archive_row_compact(0, false, &mut Vec::new());
                assert!(outside_payload.wide_search_text().is_some());
                assert!(format_wide_archive_row(&outside_payload, &mut search).is_none());
            }
        }
    }

    #[test]
    fn dense_wide_copy_preserves_ascii_labels_and_validates_both_edges() {
        let mut search = String::new();
        let mut streamed = String::new();
        for prefix in ["", "Q", "ts=1234 ", "request=0023012|"] {
            for suffix in ["", "!", " done", "    "] {
                for count in [8, 9, 10, 11, 12, 30] {
                    let start = prefix.len();
                    let end = start + 2 * count;
                    let payload = format!("{prefix}{}{suffix}", "界 ".repeat(count));
                    let columns = payload.chars().count();
                    let mut grid = crate::grid::TerminalGrid::new(1, columns + 4);
                    for (column, ch) in payload.chars().enumerate() {
                        let cell = grid.get_mut(0, column);
                        cell.character = ch;
                        if (start..end).contains(&column) {
                            cell.flags.set_wide((column - start) % 2 == 0);
                            cell.flags.set_wide_continuation((column - start) % 2 == 1);
                        } else if ch == ' ' {
                            crate::grid::set_copy_space_flags_for_test(&mut cell.flags, 1);
                        }
                    }
                    let line = grid.archive_row_compact(0, false, &mut Vec::new());
                    let tails = line.reflow_wide_continuations();
                    assert_eq!(
                        append_three_byte_wide_pairs(&payload, columns, tails, &mut search),
                        !suffix.ends_with(' ')
                    );
                    if !suffix.ends_with(' ') {
                        assert_eq!(search, format!("{prefix}{}{suffix}", "界".repeat(count)));
                    }
                    let mut broken = tails.to_vec();
                    broken[count / 2] -= 1;
                    assert!(!append_three_byte_wide_pairs(
                        &payload,
                        columns,
                        &broken,
                        &mut search
                    ));
                    broken[0] = 0;
                    assert!(!append_three_byte_wide_pairs(
                        &payload,
                        columns,
                        &broken,
                        &mut search
                    ));
                    assert_eq!(
                        format_archive_row(&line, &mut search),
                        streamed_copy(&line, &mut streamed)
                    );
                }
            }
        }
    }

    #[test]
    fn dense_wide_search_preserves_copy_text_and_checks_pair_shape() {
        let pairs = "界 语 字 行 列 端 机 核 ";
        let mut grid = crate::grid::TerminalGrid::new(1, 24);
        for (column, character) in pairs.chars().enumerate() {
            let cell = grid.get_mut(0, column);
            cell.character = character;
            cell.flags.set_wide(column % 2 == 0);
            cell.flags.set_wide_continuation(column % 2 == 1);
        }
        let mut search = String::new();
        let mut exact = String::new();
        let line = grid.archive_row_compact(0, false, &mut Vec::new());
        assert!(append_three_byte_wide_pairs(
            pairs,
            16,
            line.reflow_wide_continuations(),
            &mut search,
        ));
        assert_eq!(&search, "界语字行列端机核");
        assert_eq!(format_wide_archive_row(&line, &mut search), Some((24, 8)));
        let mut streamed = String::new();
        let (end, padding) = format_streamed_archive_row(&line, &mut streamed, std::iter::empty());
        assert_eq!((&streamed[..end], padding), (&*search, 8));
        assert_eq!(format_archive_row(&line, &mut exact), (&*search, 8));

        for added in ["倉", "倉庫", "倉庫廣"] {
            let mut payload = pairs.to_owned();
            payload.extend(added.chars().flat_map(|glyph| [glyph, ' ']));
            let columns = payload.chars().count();
            let tails: Vec<_> = (1..columns as u16).step_by(2).collect();
            assert!(append_three_byte_wide_pairs(
                &payload,
                columns,
                &tails,
                &mut search,
            ));
            assert_eq!(search, format!("界语字行列端机核{added}"));
            payload.truncate(payload.len() - 4);
            payload.push_str("é¢");
            assert!(!append_three_byte_wide_pairs(
                &payload,
                columns,
                &tails,
                &mut search,
            ));
        }

        // A two-byte scalar and two-byte continuation also occupy four bytes.
        grid[0][2].character = 'é';
        grid[0][3].character = '¢';
        let mixed = grid.archive_row_compact(0, false, &mut Vec::new());
        let wide = mixed.wide_search_text().unwrap();
        assert!(!append_three_byte_wide_pairs(
            wide.text(),
            wide.columns(),
            mixed.reflow_wide_continuations(),
            &mut search,
        ));
        let (end, trailing) = format_wide_archive_row(&mixed, &mut search).unwrap();
        assert_eq!(
            (&search[..end], trailing),
            streamed_copy(&mixed, &mut exact)
        );
    }

    #[test]
    fn wide_search_prefix_stops_before_an_annotation_or_wide_cell() {
        for (text, annotation) in [
            ("row=0123456789abcdefghijklmnop界 tail", None),
            ("row=0123456789abcdefghijklmnop界 tail", Some(17)),
            ("row=0123456789abcédefghijklmnop界 tail", None),
            ("érow=0123456789abcdefghijklmno界 tail", None),
        ] {
            let mut grid = crate::grid::TerminalGrid::new(1, 64);
            let characters: Vec<_> = text.chars().collect();
            for (column, &character) in characters.iter().enumerate() {
                let cell = grid.get_mut(0, column);
                cell.character = character;
                cell.flags.set_wide(character == '界');
                if column > 0 && characters[column - 1] == '界' {
                    cell.flags.set_wide_continuation(true);
                }
            }
            if let Some(column) = annotation {
                grid.set_cluster_text(0, column, "d\u{301}").unwrap();
            }
            let line = grid.archive_row_compact(0, false, &mut Vec::new());
            assert!(line.wide_search_text().is_some());
            let mut exact = String::new();
            let mut search = String::new();
            let (end, padding) = format_wide_archive_row(&line, &mut search).unwrap();
            assert_eq!((&search[..end], padding), streamed_copy(&line, &mut exact));
        }
    }

    #[test]
    fn wide_search_preserves_written_spaces_before_styled_padding() {
        for marker in [1, 2] {
            for cluster in ["  ", "e\u{301} "] {
                let mut grid = crate::grid::TerminalGrid::new(1, 48);
                for (column, character) in "wide界  0123456789abcdef".chars().enumerate() {
                    let cell = grid.get_mut(0, column);
                    cell.character = character;
                    cell.foreground = Color::Rgb(138, 92, 63);
                    cell.flags.set_wide(column == 4);
                    cell.flags.set_wide_continuation(column == 5);
                }
                crate::grid::set_copy_space_flags_for_test(&mut grid[0][38].flags, marker);
                grid[0][47].foreground = Color::Rgb(138, 92, 63);
                grid.set_cluster_text(0, 40, cluster).unwrap();
                let line = grid.archive_row_compact(0, false, &mut Vec::new());
                let mut search = String::new();
                let mut copy = String::new();
                let (end, padding) = format_wide_archive_row(&line, &mut search).unwrap();
                assert!(end < search.len());
                assert_eq!((&search[..end], padding), streamed_copy(&line, &mut copy));
                let last = if cluster.starts_with(' ') {
                    ' '
                } else {
                    '\u{301}'
                };
                assert!(search[..end].ends_with(last));
            }
        }
    }

    fn history() -> VecDeque<ScrollbackLine> {
        ["ABCD", "EFGH"]
            .into_iter()
            .enumerate()
            .map(|(index, text)| {
                let cells: Vec<_> = text
                    .chars()
                    .map(|character| TerminalCell {
                        character,
                        ..TerminalCell::default()
                    })
                    .collect();
                let mut line = ScrollbackLine::compress(&cells, index == 0);
                let colors = if index == 0 {
                    vec![UnderlineColorRun {
                        start: 1,
                        end: 4,
                        color: Color::Red,
                    }]
                } else {
                    vec![
                        UnderlineColorRun {
                            start: 0,
                            end: 2,
                            color: Color::Red,
                        },
                        UnderlineColorRun {
                            start: 2,
                            end: 4,
                            color: Color::Blue,
                        },
                    ]
                };
                let mut annotations = RowAnnotations::default();
                if index == 0 {
                    annotations.set(2, Arc::from("C\u{301}"));
                } else {
                    annotations.set(1, Arc::from("F\u{301}"));
                }
                line.attach_decorations(colors, Some(Arc::new(annotations)));
                line
            })
            .collect()
    }

    #[test]
    fn compact_source_projection_skips_full_physical_decode() {
        let text = "direct ASCII source text with spaces";
        let mut cells: Vec<_> = text
            .chars()
            .map(|character| {
                let mut cell = TerminalCell {
                    character,
                    foreground: Color::Red,
                    ..TerminalCell::default()
                };
                if character == ' ' {
                    crate::grid::set_copy_space_flags_for_test(&mut cell.flags, 2);
                }
                cell
            })
            .collect();
        cells.resize(
            200,
            TerminalCell {
                foreground: Color::Red,
                ..TerminalCell::default()
            },
        );
        let line = ScrollbackLine::compress_hosted_preserving_blink(&cells, false);
        let raw = VecDeque::from([line]);
        let layout = HistoryLayout::new(&raw, 10..11, 120);
        let mut reader = HistoryReader::new(&raw, &layout);
        let projected = reader.read_visible(ProjectedHistoryRow {
            anchor: HistoryAnchor { row: 10, column: 3 },
            cells: 12,
            wrapped: false,
        });
        assert_eq!(projected.row.cells.as_ref(), &cells[3..15]);
        assert_eq!(reader.decoded.capacity(), 0);
        assert_eq!(reader.projected.capacity(), 0);
        assert_eq!(reader.cached, None);
        assert!(projected.annotations.is_none());
        assert!(projected.underline_colors.is_none());
        assert!(projected.synthetic_gap.is_none());
    }

    #[test]
    fn projected_text_borrows_one_compact_decode_across_wrapped_slices() {
        let mut terminal = Terminal::new(2, 120).unwrap();
        terminal
            .feed(b"\x1b[33mwarning: \x1b[0mbuild pending\r\nnext\r\n")
            .unwrap();
        let raw = &terminal.history;
        let end = source_columns(&raw[0]);
        assert!(end < raw[0].columns());
        assert!(raw[0].ascii_cells_in(0..end).is_some());
        let layout = HistoryLayout::new(raw, 0..1, 7);
        let mut reader = HistoryReader::new(raw, &layout);
        let mut full = HistoryReader::new(raw, &layout);
        let decoded = raw[0].decompress();
        let mut buffer = None;
        for index in 0..layout.len() {
            let row = layout.projected_row(index).unwrap();
            let start = usize::from(row.anchor.column);
            let mut address = None;
            assert!(reader.visit_visible_text(row, &mut |text| {
                assert_eq!(text.cells, &decoded[start..start + usize::from(row.cells)]);
                address = Some(text.cells.as_ptr());
                true
            }));
            assert_eq!(reader.cached, Some(0));
            assert_eq!(reader.decoded.len(), end);
            assert_eq!(address, Some(reader.decoded[start..].as_ptr()));
            let base = reader.decoded.as_ptr();
            assert_eq!(*buffer.get_or_insert(base), base);

            // Alternate text and paint consumers on the same decoded prefix.
            let expected = full.read(row);
            assert_eq!(full.decoded.len(), end);
            assert_eq!(reader.read_visible(row).row, expected.row);
            assert!(full.visit_visible_text(row, &mut |text| {
                assert_eq!(text.cells, expected.row.cells.as_ref());
                true
            }));
        }
    }

    #[test]
    fn projected_prefix_matches_full_decode_across_codecs_and_padding() {
        let mut terminal = Terminal::new(2, 72).unwrap();
        terminal.enable_grapheme_clusters();
        let mut scratch = Vec::new();
        for line in [
            "a b c   ",
            "\x1b[32mgreen   ",
            "\x1b[31merror: \x1b[0mfile not found",
            "\x1b[38;2;1;2;3mred\x1b[48;5;22m green",
            "x\ty  ",
            "界e\u{301}🧭中文",
            "█ └── café",
        ] {
            terminal
                .feed(format!("{line}\x1b[0m\r\n").as_bytes())
                .unwrap();
        }
        terminal.feed(b"tail\r\n").unwrap();
        assert!(terminal
            .history
            .iter()
            .any(|line| line.drawn_space_end() > 0));
        for line in &terminal.history {
            let decoded = line.decompress();
            for end in 0..=decoded.len() + 1 {
                line.decompress_prefix_into(end, &mut scratch);
                assert_eq!(scratch, decoded[..end.min(decoded.len())]);
            }
        }
    }

    #[test]
    fn packed_source_projection_matches_staged_cells_across_reflow_and_decorations() {
        let mut cells: Vec<_> = "├── café Ω telemetry status 123 queued"
            .chars()
            .enumerate()
            .map(|(column, character)| TerminalCell {
                character,
                foreground: if column < 12 {
                    Color::Cyan
                } else {
                    Color::Default
                },
                ..TerminalCell::default()
            })
            .collect();
        cells.resize(96, TerminalCell::default());
        crate::grid::set_copy_space_flags_for_test(&mut cells[73].flags, 2);
        let line = ScrollbackLine::compress_hosted_preserving_blink(&cells, false);
        assert!(line.ascii_cells_in(0..74).is_none());
        assert_eq!(line.paint_cells_in(0..74).unwrap().as_ref(), &cells[..74]);

        let mut decorated = line.clone();
        let mut annotations = RowAnnotations::default();
        annotations.set(1, Arc::from("─\u{301}"));
        decorated.attach_decorations(
            vec![UnderlineColorRun {
                start: 1,
                end: 4,
                color: Color::Red,
            }],
            Some(Arc::new(annotations)),
        );
        let mut wrapped = line.clone();
        wrapped.is_wrapped = true;
        wrapped.set_synthetic_copy_suffix_start(90);
        let raw = VecDeque::from([line.clone(), decorated, wrapped, line]);
        for width in [96, 19, 1] {
            let layout = HistoryLayout::new(&raw, 10..14, width);
            let mut direct = HistoryReader::new(&raw, &layout);
            let mut staged = HistoryReader::new(&raw, &layout);
            for index in 0..layout.len() {
                let row = layout.projected_row(index).unwrap();
                let actual = direct.read_visible(row);
                let expected = staged.read(row);
                assert_eq!(actual.row, expected.row);
                assert_eq!(actual.annotations, expected.annotations);
                assert_eq!(actual.underline_colors, expected.underline_colors);
                assert_eq!(actual.synthetic_gap, expected.synthetic_gap);
                assert_eq!(actual.synthetic_copy_suffix, expected.synthetic_copy_suffix);
                if width == 96 && index == 0 {
                    assert!(direct.decoded.is_empty());
                    assert_eq!(direct.cached, None);
                }
            }
        }
    }

    #[test]
    fn single_source_projection_keeps_cells_without_staging_a_copy() {
        let cells: Vec<_> = "ABCDE"
            .chars()
            .map(|character| TerminalCell {
                character,
                hyperlink_id: crate::HyperlinkId::from_raw(7),
                ..TerminalCell::default()
            })
            .collect();
        let raw = VecDeque::from([ScrollbackLine::compress(&cells, false)]);
        let layout = HistoryLayout::new(&raw, 10..11, 3);
        let mut reader = HistoryReader::new(&raw, &layout);
        let first = reader.read(ProjectedHistoryRow {
            anchor: HistoryAnchor { row: 10, column: 1 },
            cells: 3,
            wrapped: true,
        });
        assert_eq!(first.row.cells.as_ref(), &cells[1..4]);
        assert!(first.row.wrapped);
        assert!(first.annotations.is_none());
        assert!(first.underline_colors.is_none());
        assert!(first.synthetic_gap.is_none());
        assert_eq!(reader.projected.capacity(), 0);
        reader.decoded.fill(TerminalCell::default());
        assert_eq!(first.row.cells.as_ref(), &cells[1..4]);
    }

    #[test]
    fn text_first_projection_keeps_protection_inside_the_decoded_prefix() {
        let mut t = Terminal::new(2, 120).unwrap();
        t.feed(b"short text\r\nsecond\r\n").unwrap();
        let raw = &t.history;
        let layout = HistoryLayout::new(raw, 0..1, 7);
        let protection = [ProtectedColumns::from_slice(&[0, 9, 99])];
        let mut reader = HistoryReader::new(raw, &layout).with_live_protection(&protection);
        let first = layout.projected_row(0).unwrap();
        let second = layout.projected_row(1).unwrap();
        assert!(reader.visit_visible_text(first, &mut |_| true));
        assert!(reader.project(first).cells[0].flags.protected());
        assert!(reader.project(second).cells[2].flags.protected());
        assert_eq!(reader.decoded.len(), 10);
        let mut cold = HistoryReader::new(raw, &layout).with_live_protection(&protection);
        assert_eq!(cold.read_visible(first).row, reader.read_visible(first).row);
    }

    #[test]
    fn synchronous_reflow_borrows_decoded_and_joined_cells_with_live_protection() {
        let raw = history();
        let layout = HistoryLayout::new(&raw, 0..2, 3);
        let protection = [
            ProtectedColumns::from_slice(&[3]),
            ProtectedColumns::from_slice(&[1]),
        ];
        let mut reader = HistoryReader::new(&raw, &layout).with_live_protection(&protection);

        let first = reader.project(layout.projected_row(0).unwrap());
        assert_eq!(first.annotations.unwrap().text(2), Some("C\u{301}"));
        let start = first.cells.as_ptr();
        assert_eq!(start, reader.decoded.as_ptr());
        assert_eq!(reader.projected.capacity(), 0);

        let joined = reader.project(layout.projected_row(1).unwrap());
        assert_eq!(
            joined
                .cells
                .iter()
                .map(|cell| cell.character)
                .collect::<String>(),
            "DEF"
        );
        assert_eq!(
            joined
                .cells
                .iter()
                .map(|cell| cell.flags.protected())
                .collect::<Vec<_>>(),
            [true, false, true]
        );
        assert_eq!(joined.annotations.unwrap().text(2), Some("F\u{301}"));
        assert_eq!(
            joined.underline,
            [UnderlineColorRun {
                start: 0,
                end: 3,
                color: Color::Red
            }]
        );
        let start = joined.cells.as_ptr();
        assert_eq!(start, reader.projected.as_ptr());

        let last = reader.project(layout.projected_row(2).unwrap());
        assert!(last.annotations.is_none());
        let start = last.cells.as_ptr();
        assert_eq!(start, reader.decoded[2..].as_ptr());
    }

    #[test]
    fn projected_rows_remain_immutable_when_the_reader_reuses_its_cell_buffer() {
        let raw = history();
        let layout = HistoryLayout::new(&raw, 0..2, 3);

        let mut reader = HistoryReader::new(&raw, &layout);
        let first = reader.read(layout.projected_row(0).unwrap());
        let original = first.row.cells.to_vec();
        let original_underline = first.underline_colors.clone();
        let second = reader.read(layout.projected_row(1).unwrap());
        let third = reader.read(layout.projected_row(2).unwrap());
        let text = |row: &HistoryCopyRow| {
            row.row
                .cells
                .iter()
                .map(|cell| cell.character)
                .collect::<String>()
        };
        assert_eq!(text(&first), "ABC");
        assert_eq!(text(&second), "DEF");
        assert_eq!(text(&third), "GH");
        assert_eq!(first.row.cells.as_ref(), original.as_slice());
        assert_eq!(first.underline_colors, original_underline);
    }

    #[test]
    fn bulk_projection_clips_and_joins_like_scalar_projection() {
        let raw = history();
        let layout = HistoryLayout::new(&raw, 0..2, 5);
        let mut bulk_reader = HistoryReader::new(&raw, &layout);
        let mut scalar_reader = HistoryReader::new(&raw, &layout);
        // With no wide cells, both paths preserve the same physical columns.
        scalar_reader.single_column = true;
        for (anchor, cells) in [
            (HistoryAnchor { row: 0, column: 2 }, 5),
            (HistoryAnchor { row: 1, column: 1 }, 3),
        ] {
            let row = ProjectedHistoryRow {
                anchor,
                cells,
                wrapped: false,
            };
            let actual = bulk_reader.read(row);
            let expected = scalar_reader.read(row);
            assert_eq!(actual.row, expected.row);
            assert_eq!(actual.underline_colors, expected.underline_colors);
            assert_eq!(actual.annotations, expected.annotations);
        }
        let combined = bulk_reader.read(ProjectedHistoryRow {
            anchor: HistoryAnchor { row: 0, column: 2 },
            cells: 5,
            wrapped: false,
        });
        assert_eq!(
            combined.underline_colors.as_deref(),
            Some(
                &[
                    UnderlineColorRun {
                        start: 0,
                        end: 4,
                        color: Color::Red
                    },
                    UnderlineColorRun {
                        start: 4,
                        end: 5,
                        color: Color::Blue
                    },
                ][..]
            )
        );
    }
}

#[cfg(test)]
#[test]
fn empty_projected_history_rows_share_cells_without_losing_copy_boundaries() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.feed(b"\n\n\n\n\n\n").unwrap();
    let layout = terminal.history_layout().unwrap();
    assert_eq!(layout.len(), 4);
    let first = terminal.projected_history_page(&layout, 0, 4).unwrap();
    let second = terminal.projected_history_page(&layout, 1, 3).unwrap();
    assert_eq!(first.text, "\n\n\n");
    assert_eq!(second.text, "\n\n");
    assert_eq!(
        first.copy_offsets_utf16().unwrap(),
        [vec![0], vec![1], vec![2], vec![3]]
    );
    let first_cells = &first.row(0).unwrap().cells;
    for row in 0..first.row_count {
        assert!(Arc::ptr_eq(first_cells, &first.row(row).unwrap().cells));
        assert!(!first.row(row).unwrap().wrapped);
    }
    for row in 0..second.row_count {
        assert!(Arc::ptr_eq(first_cells, &second.row(row).unwrap().cells));
    }
}

#[cfg(test)]
#[test]
fn projected_text_rows_match_native_page_metadata_and_can_stop() {
    for columns in [8, 4, 1, 13] {
        let mut terminal = Terminal::new(3, 8).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_primary_reflow();
        terminal
            .feed("1234567界e\u{301}XY\r\nA👩‍💻b \r\nlate\r\ntail\r\nend".as_bytes())
            .unwrap();
        terminal.resize(3, columns).unwrap();
        let layout = terminal.history_layout().unwrap();
        let page = terminal.projected_history_page(&layout, 0, 16).unwrap();
        assert!(page.row_count >= 2);
        let mut index = 0;
        let complete = terminal
            .visit_projected_history_text_rows(&layout, 0, 16, |text| {
                let expected = page.row(index).unwrap();
                assert_eq!(text.cells, expected.cells.as_ref());
                assert_eq!(text.wrapped, expected.wrapped);
                assert_eq!(
                    text.clusters.collect::<Vec<_>>(),
                    page.row_clusters(index).collect::<Vec<_>>()
                );
                assert_eq!(text.synthetic_gap, page.synthetic_margin_gap(index));
                assert_eq!(
                    text.synthetic_copy_suffix,
                    page.synthetic_copy_suffix_start(index)
                );
                index += 1;
                true
            })
            .unwrap();
        assert!(complete);
        assert_eq!(index, page.row_count);
        let mut visited = 0;
        let stopped = terminal
            .visit_projected_history_text_rows(&layout, 0, 16, |_| {
                visited += 1;
                false
            })
            .unwrap();
        assert!(!stopped);
        assert_eq!(visited, 1);
        assert!(terminal
            .visit_projected_history_text_rows(&layout, 0, 0, |_| true)
            .is_err());
        terminal.resize(3, columns + 1).unwrap();
        assert!(terminal
            .visit_projected_history_text_rows(&layout, 0, 16, |_| true)
            .is_err());
    }
}

#[cfg(test)]
#[test]
fn projected_text_borrow_matches_native_page_at_branch_boundaries() {
    for columns in [1, 6, 16, 23] {
        let mut terminal = Terminal::new(3, 16).unwrap();
        terminal.enable_primary_reflow();
        terminal.enable_grapheme_clusters();
        let annotated = "e\u{301}👩‍💻".repeat(12);
        let bytes =
            format!("\x1b[44;4m{annotated}\x1b[0m\r\n中文\r\nplain\r\n\r\nend\r\nlast\r\nlive");
        terminal.feed(bytes.as_bytes()).unwrap();
        terminal.resize(3, columns).unwrap();
        let layout = terminal.history_layout().unwrap();
        let mut rebased = 0;
        let mut joined = 0;
        let mut normalized = 0;
        let mut empty = 0;
        let mut plain = 0;
        let mut unannotated_wide = 0;
        for first in (0..layout.len()).step_by(16) {
            let page = terminal.projected_history_page(&layout, first, 16).unwrap();
            let mut index = 0;
            terminal
                .visit_projected_history_text_rows(&layout, first, 16, |text| {
                    let projected = layout.projected_row(first + index).expect("projected row");
                    let expected = page.row(index).expect("materialized row");
                    let source =
                        &terminal.history[(projected.anchor.row - layout.extent.start) as usize];
                    let start = usize::from(projected.anchor.column);
                    let width = usize::from(projected.cells);
                    let clusters: Vec<_> = text.clusters.collect();
                    assert_eq!(clusters, page.row_clusters(index).collect::<Vec<_>>());
                    assert_eq!(text.cells, expected.cells.as_ref());
                    assert_eq!(text.wrapped, expected.wrapped);
                    assert_eq!(text.synthetic_gap, page.synthetic_margin_gap(index));
                    assert_eq!(
                        text.synthetic_copy_suffix,
                        page.synthetic_copy_suffix_start(index)
                    );
                    if columns > 1
                        && start > 0
                        && start + width <= source_columns(source)
                        && clusters.len() >= 2
                    {
                        rebased += 1;
                    }
                    if columns > 1 && start + width > source_columns(source) && !clusters.is_empty()
                    {
                        joined += 1;
                    }
                    if columns == 1 && clusters.first() == Some(&(0, "👩‍💻")) {
                        assert_eq!(width, 1);
                        assert!(!text.cells[0].flags.wide());
                        assert!(!text.cells[0].flags.wide_continuation());
                        normalized += 1;
                    }
                    if text.cells.is_empty() {
                        empty += 1;
                    }
                    if clusters.is_empty()
                        && text.cells.first().is_some_and(|cell| cell.character == 'p')
                    {
                        plain += 1;
                    }
                    if clusters.is_empty()
                        && text
                            .cells
                            .first()
                            .is_some_and(|cell| cell.character == '中')
                    {
                        unannotated_wide += 1;
                    }
                    index += 1;
                    true
                })
                .unwrap();
            assert_eq!(index, page.row_count);
        }
        assert!(empty > 0 && plain > 0 && unannotated_wide > 0);
        match columns {
            1 => assert!(normalized >= 12),
            6 => assert!(rebased >= 2),
            23 => assert!(joined > 0),
            _ => {}
        }
    }
}

#[cfg(test)]
mod diag_batched_provenance {
    use super::*;
    use std::{hint::black_box, time::Instant};

    // Proof-only prototype: visit each raw source span once after checking the
    // retained layout once. None is preserved for unbacked/padded cells.
    fn batch(
        t: &Terminal,
        layout: &HistoryLayout,
        first: usize,
        rows: usize,
        columns: usize,
    ) -> Option<Vec<Option<HistoryAnchor>>> {
        let cells = rows.checked_mul(columns)?;
        let last = first.checked_add(rows)?;
        if rows == 0
            || rows > 32
            || cells > 4096
            || last > layout.len()
            || layout.extent != t.history_extent()
            || layout.columns != t.vt.screen.grid.cols()
            || !t.is_current_history_layout(layout).ok()?
        {
            return None;
        }
        let mut result = vec![None; cells];
        for r in first..last {
            let out = &mut result[(r - first) * columns..(r - first + 1) * columns];
            let Some(projected) = layout.projected_row(r) else {
                let start = layout.anchor_at(r)?;
                let line = &t.history[(start.row - layout.extent.start) as usize];
                for (i, slot) in out.iter_mut().take(line.columns()).enumerate() {
                    *slot = Some(HistoryAnchor { row: start.row, column: i as u16 });
                }
                continue;
            };
            let limit = columns.min(usize::from(projected.cells));
            let start = projected.anchor;
            let mut slots = out.iter_mut().take(limit);
            let mut raw_column = usize::from(start.column);
            'source: for raw_row in start.row..layout.extent.end {
                let line = &t.history[(raw_row - layout.extent.start) as usize];
                for col in raw_column..source_columns(line) {
                    if layout.columns == 1
                        && line.reflow_wide_continuations().binary_search(&(col as u16)).is_ok()
                    {
                        continue;
                    }
                    let Some(slot) = slots.next() else { break 'source };
                    *slot = Some(HistoryAnchor { row: raw_row, column: col as u16 });
                }
                raw_column = 0;
                if !line.is_wrapped { break; }
            }
        }
        Some(result)
    }

    fn scalar(
        t: &Terminal,
        layout: &HistoryLayout,
        first: usize,
        rows: usize,
        columns: usize,
    ) -> Vec<Option<HistoryAnchor>> {
        let mut result = Vec::with_capacity(rows * columns);
        for row in first..first + rows {
            for col in 0..columns {
                result.push(t.projected_history_source(layout, row, col));
            }
        }
        result
    }

    fn terminal(reflow: bool) -> Terminal {
        terminal_with_prefix(reflow, 0)
    }

    fn terminal_with_prefix(reflow: bool, prefix: usize) -> Terminal {
        let mut t = Terminal::new(40, 120).unwrap();
        if reflow { t.enable_primary_reflow(); }
        t.enable_grapheme_clusters();
        t.set_history_row_limit(prefix + 1024);
        let chunk = "prefill history only\r\n".repeat(100);
        for _ in 0..prefix / 100 { t.feed(chunk.as_bytes()).unwrap(); }
        let mut input = String::new();
        for i in 0..48 {
            let width = if i % 2 == 0 { 103 } else { 45 };
            if i == 12 {
                input.push_str(&format!("{i:05}|{}界e\u{301}{}\r\n", "x".repeat(73), "z".repeat(21)));
            } else {
                input.push_str(&format!("\x1b[1;38;2;18;91;143m{i:05}|{}  \x1b[0m\r\n", "x".repeat(width - 8)));
            }
        }
        t.feed(input.as_bytes()).unwrap();
        t
    }

    #[test]
    fn projected_cells_match_scalar_at_four_widths_and_reject_stale_layout() {
        let mut t = terminal(true);
        let mut compared = 0;
        let mut mapped = 0;
        let mut padding = 0;
        for width in [80, 120, 1, 23] {
            let stale = t.history_layout().unwrap();
            t.resize(40, width).unwrap();
            assert!(batch(&t, &stale, 0, 1, width).is_none());
            let layout = t.history_layout().unwrap();
            let rows = layout.len().min(32);
            assert!(rows > 0);
            let cols = width + 1; // Include at least one unbacked column per row.
            let first = layout.len() - rows;
            let got = batch(&t, &layout, first, rows, cols).unwrap();
            let expected = scalar(&t, &layout, first, rows, cols);
            assert_eq!(expected, got, "reflow width {width}");
            compared += got.len();
            mapped += got.iter().flatten().count();
            padding += got.iter().filter(|entry| entry.is_none()).count();
        }
        let t = terminal(false);
        let layout = t.history_layout().unwrap();
        let rows = layout.len().min(32);
        assert!(rows > 0);
        let got = batch(&t, &layout, 0, rows, 121).unwrap();
        assert_eq!(scalar(&t, &layout, 0, rows, 121), got);
        assert!(batch(&t, &layout, 0, 33, 1).is_none());
        assert!(batch(&t, &layout, 0, 1, 4097).is_none());
        assert!(mapped > 0 && padding > 0);
        println!("source parity: reflow cases checked {compared} positions, mapped={mapped}, missing={padding}; physical rows and stale or oversized inputs checked");
    }

    #[test]
    fn compare_scalar_and_batch_stage_on_the_same_archived_suffix() {
        let mut t = terminal(true);
        t.resize(40, 80).unwrap();
        t.resize(40, 120).unwrap();
        let layout = t.history_layout().unwrap();
        let first = layout.len() - 13;
        let reference = scalar(&t, &layout, first, 13, 120);
        assert!(reference.iter().flatten().count() >= 13 * 45);
        let mut small = Vec::new();
        let mut per_cell = Vec::new();
        for iteration in 0..112 {
            let run = |batched| {
                let start = Instant::now();
                let result = if batched {
                    batch(black_box(&t), &layout, first, 13, 120).unwrap()
                } else {
                    scalar(black_box(&t), &layout, first, 13, 120)
                };
                let ns = start.elapsed().as_nanos();
                assert_eq!(reference, black_box(result));
                ns
            };
            let (a, b) = if iteration % 2 == 0 {
                let a = run(true);
                (a, run(false))
            } else {
                let b = run(false);
                (run(true), b)
            };
            if iteration >= 16 {
                small.push(a);
                per_cell.push(b);
            }
        }
        let percentiles = |mut v: Vec<u128>| {
            v.sort_unstable();
            (v[47], v[91])
        };
        println!("same-suffix source map only N=96 ns P50/P95 scalar={:?} batch={:?}; byte-for-byte coordinate parity each pair", percentiles(per_cell), percentiles(small));
    }


    fn contiguous_proof(
        layout: &HistoryLayout,
        first: usize,
        sources: &[Option<HistoryAnchor>],
    ) -> Option<(u64, u64, usize)> {
        let mut seen: Option<HistoryAnchor> = None;
        let start = layout.anchor_at(first)?;
        if start.column != 0 { return None; }
        let mut n = 0;
        for current in sources.iter().flatten().copied() {
            match seen {
                None if current != start => return None,
                Some(last) if (current.row, current.column) <= (last.row, last.column)
                    || current.row.saturating_sub(last.row) > 1 => return None,
                _ => {}
            }
            seen = Some(current);
            n += 1;
        }
        let end = seen?.row.checked_add(1)?;
        (end == layout.extent.end).then_some((start.row, end, n))
    }

    #[test]
    fn full_view_proof_parity_and_cost_with_long_history() {
        let mut t = terminal_with_prefix(true, 100_000);
        t.resize(40, 80).unwrap();
        t.resize(40, 120).unwrap();
        assert!(t.history_extent().end - t.history_extent().start >= 100_000);
        let layout = t.history_layout().unwrap();
        let first = layout.len() - 13;
        let reference = scalar(&t, &layout, first, 13, 120);
        let expected = contiguous_proof(&layout, first, &reference).unwrap();
        let widths: Vec<_> = (first..first + 13)
            .map(|index| {
                layout.projected_row(index).map_or_else(
                    || {
                        let anchor = layout.anchor_at(index).unwrap();
                        t.history[(anchor.row - layout.extent.start) as usize].columns()
                    },
                    |projected| usize::from(projected.cells),
                )
            })
            .collect();
        assert!(expected.2 >= 13 * 45);
        let mut a = Vec::new();
        let mut b = Vec::new();
        for iteration in 0..112 {
            let run = |batched| {
                let start = Instant::now();
                let page = black_box(t.projected_history_page(&layout, first, 13).unwrap());
                let sources = if batched {
                    batch(black_box(&t), &layout, first, 13, 120).unwrap()
                } else {
                    scalar(black_box(&t), &layout, first, 13, 120)
                };
                let proof = black_box(contiguous_proof(&layout, first, &sources));
                let ns = start.elapsed().as_nanos();
                assert_eq!(Some(expected), proof);
                assert_eq!(reference, sources);
                for (row, &width) in widths.iter().enumerate() {
                    assert_eq!(page.row(row).unwrap().cells.len(), width, "materialized row {row}");
                }
                assert!(page.row(13).is_none());
                ns
            };
            let (fast, slow) = if iteration % 2 == 0 {
                let a = run(true);
                (a, run(false))
            } else {
                let b = run(false);
                (run(true), b)
            };
            if iteration >= 16 {
                a.push(fast);
                b.push(slow);
            }
        }
        let summary = |mut v: Vec<u128>| {
            v.sort_unstable();
            (v[47], v[91])
        };
        println!(
            "100K history warm-layout uncached-page materialization + contiguous coordinate proof N=96 ns P50/P95 scalar={:?} batch={:?}; archived={}, checked={expected:?}",
            summary(b),
            summary(a),
            layout.extent.end - layout.extent.start
        );
    }
}
