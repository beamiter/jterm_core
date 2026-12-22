use super::{
    history_view::{HistoryReader, ProtectedColumns},
    HistoryLayout, RowSources, ScrollbackLine, Terminal,
};
use crate::{
    graphemes,
    history_reflow::{source_columns, HistoryAnchor},
    TerminalCell, TerminalGrid,
};
use std::collections::VecDeque;
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Copy)]
struct Cursor {
    row: usize,
    column: usize,
    pending_wrap: bool,
    autowrap: bool,
}

impl Cursor {
    fn offset(self, columns: usize) -> usize {
        if self.pending_wrap {
            columns
        } else {
            self.column.min(columns - 1)
        }
    }

    fn project(self, raw: &VecDeque<ScrollbackLine>, layout: &HistoryLayout) -> (usize, usize) {
        let Some(line) = raw.get(self.row) else {
            return (layout.len() + self.row - raw.len(), self.column);
        };
        let mut column = self.offset(line.columns()).min(source_columns(line)) as u16;
        if layout.columns() == 1 && line.reflow_wide_continuations().contains(&column) {
            column -= 1;
        }
        let point = HistoryAnchor {
            row: self.row as u64,
            column,
        };
        let row = layout.row_at(point);
        let start = layout.anchor_at(row).expect("primary projection has a row");
        let mut visible_column = 0;
        for index in start.row..=point.row {
            let line = &raw[index as usize];
            let from = if index == start.row { start.column } else { 0 };
            let to = if index == point.row {
                point.column
            } else {
                source_columns(line) as u16
            };
            visible_column += usize::from(to.saturating_sub(from));
            if layout.columns() == 1 {
                visible_column -= line
                    .reflow_wide_continuations()
                    .iter()
                    .filter(|&&column| (from..to).contains(&column))
                    .count();
            }
        }
        (row, visible_column)
    }

    fn in_viewport(self, grid: &TerminalGrid, place: (usize, usize), archived: usize) -> Self {
        let (absolute_row, column) = place;
        let row = absolute_row.saturating_sub(archived).min(grid.rows() - 1);
        let columns = grid.cols();
        let pending_wrap = absolute_row >= archived
            && absolute_row - archived < grid.rows()
            && column == columns
            && self.autowrap;
        let column = if absolute_row < archived {
            0
        } else if pending_wrap && grid[row][columns - 1].flags.wide_continuation() {
            columns - 2
        } else {
            column.min(columns - 1)
        };
        Self {
            row,
            column,
            pending_wrap,
            ..self
        }
    }
}

impl Terminal {
    /// Project the primary scroll buffer with the same geometry used to read
    /// its archive. The alternate screen and restricted scrolling regions
    /// address physical cells and use their coordinate-preserving resize.
    pub(super) fn reflow_primary(&mut self, rows: usize, columns: usize) -> bool {
        let screen = &self.vt.screen;
        let hidden = screen.use_alt_buffer;
        let primary = if hidden {
            &screen.alt_grid
        } else {
            &screen.grid
        };
        if columns == primary.cols()
            || (!hidden
                && (screen.origin_mode
                    || screen.scroll_region_top != 0
                    || screen.scroll_region_bottom + 1 != primary.rows()))
        {
            return false;
        }

        let current = if hidden {
            screen.saved_primary_screen_state.as_ref().map_or(
                Cursor {
                    row: screen.alt_cursor_row,
                    column: screen.alt_cursor_col,
                    pending_wrap: false,
                    autowrap: false,
                },
                |saved| Cursor {
                    row: saved.row,
                    column: saved.col,
                    pending_wrap: saved.pending_wrap,
                    autowrap: saved.autowrap,
                },
            )
        } else {
            Cursor {
                row: screen.cursor_row,
                column: screen.cursor_col,
                pending_wrap: screen.pending_wrap,
                autowrap: self.vt.protocol.modes().contains(&7),
            }
        };
        let saved = screen.primary_hosted_cursor_save().map(|saved| Cursor {
            row: saved.row,
            column: saved.col,
            pending_wrap: saved.pending_wrap,
            autowrap: saved.autowrap,
        });
        let track_printed_spaces = primary.track_printed_spaces;
        let cursor_wraps = primary.separate_hosted_cursor_wraps().to_vec();
        let (raw, protection) = primary_rows(primary, current, saved, columns);
        let layout = HistoryLayout::new(&raw, 0..raw.len() as u64, columns);
        let archived = layout.len().saturating_sub(rows);
        let current_place = current.project(&raw, &layout);
        let saved_place = saved.map(|saved| (saved, saved.project(&raw, &layout)));
        let mut reader = HistoryReader::new(&raw, &layout).with_live_protection(&protection);
        let mut grid = TerminalGrid::new(rows, columns);
        grid.begin_capture_revision(self.revision);
        grid.track_printed_spaces = track_printed_spaces;

        // Earlier visual rows become history before we install the suffix.
        // Keep the prior history's coordinates even when new live rows leave
        // the viewport. A cursor that scrolled out is clamped to the top.
        let mut padded = Vec::new();
        for index in 0..layout.len() {
            let projected_row = layout
                .projected_row(index)
                .expect("bounded primary projection");
            if index < archived && self.history_row_limit == 0 {
                continue;
            }
            let wide_gap = projected_row.wrapped
                && usize::from(projected_row.cells) + 1 == columns
                && index + 1 < layout.len();
            let rendered = reader.project(projected_row);
            if index < archived {
                let cells = if rendered.cells.len() == columns {
                    rendered.cells
                } else {
                    padded.clear();
                    padded.reserve(columns);
                    padded.extend_from_slice(rendered.cells);
                    padded.resize(columns, TerminalCell::default());
                    &padded
                };
                let mut line =
                    ScrollbackLine::compress_hosted_preserving_blink(cells, projected_row.wrapped);
                line.set_synthetic_margin_gap(wide_gap);
                line.attach_decorations(rendered.underline, rendered.annotations);
                line.set_raw_row_id(RowSources::allocate(&mut self.row_sources));
                self.append_history(line);
            } else {
                grid.install_projected_row(
                    index - archived,
                    rendered.cells,
                    projected_row.wrapped,
                    wide_gap,
                    &rendered.underline,
                    rendered.annotations,
                );
                // A wrap inside horizontal margins survives on an unsplit
                // source row. Reflow already supplies the wrap for a split row.
                let origin = projected_row.anchor.row as usize;
                if !projected_row.wrapped
                    && projected_row.anchor.column == 0
                    && cursor_wraps.get(origin) == Some(&true)
                    && !raw[origin].is_wrapped
                {
                    grid.record_hosted_wrap(index - archived, false);
                }
            }
        }
        for id in grid.row_ids_mut() {
            *id = RowSources::allocate(&mut self.row_sources);
        }
        let current = current.in_viewport(&grid, current_place, archived);
        let saved = saved_place.map(|(saved, place)| saved.in_viewport(&grid, place, archived));

        // The visible alternate remains physical even while its hidden primary
        // document is reflowed. Retire rows above a clipped alternate cursor.
        let discard_top = if hidden {
            self.vt
                .screen
                .hosted_physical_rows_displaced_by_shrink(rows)
        } else {
            0
        };
        if hidden {
            self.invalidate_active_clipped_sources(columns, discard_top);
        }
        if discard_top != 0 {
            self.vt
                .screen
                .resize_alternate_discarding_top(rows, columns, discard_top, || {
                    RowSources::allocate(&mut self.row_sources)
                });
        } else {
            self.vt.screen.resize_geometry(rows, columns, 0, || {
                RowSources::allocate(&mut self.row_sources)
            });
        }
        if hidden {
            self.vt.screen.alt_grid = grid;
            self.vt.screen.alt_cursor_row = current.row;
            self.vt.screen.alt_cursor_col = current.column;
            if let Some(saved) = &mut self.vt.screen.saved_primary_screen_state {
                self.vt.screen.saved_cursor_row = current.row;
                self.vt.screen.saved_cursor_col = current.column;
                saved.row = current.row;
                saved.col = current.column;
                saved.pending_wrap = current.pending_wrap;
            }
        } else {
            self.vt.screen.grid = grid;
            self.vt.screen.cursor_row = current.row;
            self.vt.screen.cursor_col = current.column;
            self.vt.screen.pending_wrap = current.pending_wrap;
        }
        if let (Some(state), Some(saved)) = (self.vt.screen.primary_hosted_cursor_save_mut(), saved)
        {
            state.row = saved.row;
            state.col = saved.column;
            state.pending_wrap = saved.pending_wrap;
        }
        true
    }
}

fn primary_rows(
    grid: &TerminalGrid,
    current: Cursor,
    saved: Option<Cursor>,
    columns: usize,
) -> (VecDeque<ScrollbackLine>, Vec<ProtectedColumns>) {
    let last = (current.row.min(grid.rows() - 1)..grid.rows())
        .rev()
        .find(|&row| {
            row == current.row
                || grid[row]
                    .iter()
                    .any(|cell| cell.flags.protected() || !cell.is_reflow_trimmable_blank())
                || grid.row_annotations(row).is_some()
                || grid.underline_color_runs(row).next().is_some()
        })
        .unwrap_or(grid.rows() - 1);
    let mut protection = Vec::new();
    let raw = (0..=last)
        .map(|row| {
            let minimum = [Some(current), saved]
                .into_iter()
                .flatten()
                .filter(|cursor| cursor.row == row)
                .map(|cursor| cursor.offset(grid.cols()))
                .max()
                .unwrap_or(0);
            let restored = restore_wide_glyph(grid, row, columns);
            let cells = restored.as_ref().map_or(&grid[row], |pair| &pair[..]);
            let mut underline: Vec<_> = grid.underline_color_runs(row).collect();
            let minimum = if restored.is_some() && minimum == 1 {
                2
            } else {
                minimum
            };
            if restored.is_some() {
                for run in &mut underline {
                    run.end = 2;
                }
            }
            let mut line = ScrollbackLine::compress_preserving_blink(cells, grid.row_wrapped[row]);
            // The scrollback codec deliberately omits DECSCA. Keep protection
            // alongside the temporary rows so the shared layout reader moves
            // it with the live cells without changing persistent history.
            let protected: ProtectedColumns = cells
                .iter()
                .enumerate()
                .filter_map(|(column, cell)| {
                    let collapsed_wide = columns == 1
                        && cell.flags.wide()
                        && cells.get(column + 1).is_some_and(|tail| {
                            tail.flags.wide_continuation() && tail.flags.protected()
                        });
                    (cell.flags.protected() || collapsed_wide).then_some(column as u16)
                })
                .collect();
            if let Some(last) = protected.last() {
                line.include_reflow_columns(usize::from(*last) + 1);
                protection.resize_with(row, ProtectedColumns::new);
                protection.push(protected);
            }
            line.set_synthetic_margin_gap(grid.synthetic_margin_gap(row).is_some());
            line.attach_decorations(underline, grid.row_annotations(row).cloned());
            line.include_reflow_columns(minimum);
            line
        })
        .collect();
    (raw, protection)
}

// At width one the glyph is painted in one slot. Restore its natural pair
// when there is room, using the same Unicode presentation rules as printing.
fn restore_wide_glyph(
    grid: &TerminalGrid,
    row: usize,
    columns: usize,
) -> Option<[TerminalCell; 2]> {
    if grid.cols() != 1 || columns == 1 {
        return None;
    }
    let mut lead = grid[row][0];
    let cluster = grid.cluster_text(row, 0);
    let wide = if lead.character.width() == Some(2) {
        !cluster.is_some_and(graphemes::has_narrow_text_presentation)
    } else {
        cluster.is_some_and(graphemes::widens_cluster)
    };
    if !wide {
        return None;
    }
    lead.flags.set_wide(true);
    let mut continuation = TerminalCell {
        background: lead.background,
        hyperlink_id: lead.hyperlink_id,
        ..TerminalCell::default()
    };
    continuation.flags.set_wide_continuation(true);
    continuation.flags.set_protected(lead.flags.protected());
    Some([lead, continuation])
}


#[cfg(test)]
pub(super) struct WidthArchiveTicket {
    start: u64,
    end: u64,
    original_cols: usize,
    narrow_cols: usize,
    rows: usize,
    revision: u64,
    cursor: (usize, usize),
}

#[cfg(test)]
pub(super) struct PreparedWidthArchive {
    frame: TerminalGrid,
    cursor: (usize, usize),
    history_end: u64,
    take: usize,
}

#[cfg(test)]
impl Terminal {

    pub(super) fn width_archive_before_shrink(
        &self, rows: usize, cols: usize,
    ) -> Option<(usize, u64)> {
        use super::PrimaryResize;
        let screen = &self.vt.screen;
        let grid = &screen.grid;
        if !self.experimental_width_archive || self.primary_resize != PrimaryResize::Reflow
            || self.row_sources.is_some() || self.command_blocks.is_some()
            || self.inline_graphics.is_some() || screen.use_alt_buffer || screen.origin_mode
            || screen.scroll_region_top != 0 || screen.scroll_region_bottom + 1 != rows
            || screen.primary_hosted_cursor_save().is_some() || screen.pending_wrap
            || !self.vt.protocol.modes().contains(&7)
            || rows != grid.rows() || rows > 128 || cols >= grid.cols()
            || grid.cols() > 256 || self.history_row_limit == 0
            || grid.separate_hosted_cursor_wraps().iter().any(|&wrapped| wrapped)
            || (0..rows).any(|row| grid.row_wrapped[row]
                || grid.synthetic_margin_gap(row).is_some()
                || grid[row].iter().any(|cell| cell.flags.protected()))
        {
            return None;
        }
        Some((grid.cols(), self.history_extent().end))
    }

    pub(super) fn record_width_archive_after_shrink(&mut self, original_cols: usize, start: u64) {
        let extent = self.history_extent();
        if start < extent.start || !(1..=128).contains(&extent.end.saturating_sub(start)) {
            return;
        }
        let s = &self.vt.screen;
        self.width_archive_ticket = Some(WidthArchiveTicket {
            start, end: extent.end, original_cols, narrow_cols: s.grid.cols(), rows: s.grid.rows(),
            revision: self.revision, cursor: (s.cursor_row, s.cursor_col),
        });
    }

    // This remains a private, test-only experiment.
    pub(super) fn prepare_width_archive_backfill(
        &self, rows: usize, cols: usize, revision: u64,
    ) -> Option<PreparedWidthArchive> {
        use super::PrimaryResize;
        let ticket = self.width_archive_ticket.as_ref()?;
        let screen = &self.vt.screen;
        let grid = &screen.grid;
        let extent = self.history_extent();
        let take = usize::try_from(ticket.end.checked_sub(ticket.start)?).ok()?;
        if self.primary_resize != PrimaryResize::Reflow
            || self.row_sources.is_some() || self.command_blocks.is_some()
            || self.inline_graphics.is_some() || screen.use_alt_buffer || screen.origin_mode
            || screen.scroll_region_top != 0 || screen.scroll_region_bottom + 1 != rows
            || screen.primary_hosted_cursor_save().is_some() || screen.pending_wrap
            || !self.vt.protocol.modes().contains(&7)
            || (screen.cursor_row, screen.cursor_col) != ticket.cursor
            || (rows, cols) != (ticket.rows, ticket.original_cols)
            || (grid.rows(), grid.cols()) != (ticket.rows, ticket.narrow_cols)
            || cols <= grid.cols() || cols > 256 || rows > 128
            || !(1..=128).contains(&take) || extent.end != ticket.end
            || ticket.start < extent.start || take > self.history.len()
            || !grid.captured_rows_unchanged_after(ticket.revision)
            || grid.separate_hosted_cursor_wraps().iter().any(|&wrapped| wrapped)
        {
            return None;
        }
        let retained = self.history.len().checked_sub(take)?;
        // Reserve coordinates beyond every old archive and live coordinate,
        // not just beyond the rows this experiment removes.
        let history_end = extent.end.checked_add(rows as u64)?.checked_add(retained as u64)?;
        if (retained != 0 && self.history[retained - 1].is_wrapped)
            || self.history[self.history.len() - 1].is_wrapped
        {
            return None;
        }
        let mut raw: VecDeque<_> = self.history.range(retained..self.history.len()).cloned().collect();
        if raw.iter().any(|line| line.columns() != ticket.narrow_cols) {
            return None;
        }
        let cursor = Cursor { row: ticket.cursor.0, column: ticket.cursor.1, pending_wrap: false, autowrap: true };
        let (live, protected) = primary_rows(grid, cursor, None, cols);
        if !protected.is_empty() {
            return None;
        }
        raw.extend(live);
        let layout = HistoryLayout::new(&raw, 0..raw.len() as u64, cols);
        if layout.len() != rows {
            return None;
        }
        let cursor = Cursor { row: cursor.row.checked_add(take)?, ..cursor };
        let position = cursor.project(&raw, &layout);
        if position.0 >= rows || position.1 >= cols {
            return None;
        }
        let mut frame = TerminalGrid::new(rows, cols);
        frame.begin_capture_revision(revision);
        frame.track_printed_spaces = grid.track_printed_spaces;
        let mut reader = HistoryReader::new(&raw, &layout);
        for index in 0..rows {
            let projected = layout.projected_row(index)?;
            let row = reader.project(projected);
            // Reject any projected soft wrap or one-cell synthetic margins
            // in this first complete-hard-line-only trial.
            if projected.wrapped {
                return None;
            }
            frame.install_projected_row(
                index, row.cells, false, false, &row.underline, row.annotations,
            );
        }
        Some(PreparedWidthArchive { frame, cursor: position, history_end, take })
    }

    pub(super) fn commit_width_archive_backfill(&mut self, plan: PreparedWidthArchive) {
        let PreparedWidthArchive { frame, cursor: (row, col), history_end, take } = plan;
        let rows = frame.rows();
        let cols = frame.cols();
        drop(self.history.take_suffix(take));
        self.history_end = history_end;
        self.history_hints.clear();
        self.discard_history_viewport();
        self.vt.screen.resize_geometry(rows, cols, 0, || RowSources::allocate(&mut self.row_sources));
        self.vt.screen.grid = frame;
        self.vt.screen.cursor_row = row;
        self.vt.screen.cursor_col = col;
        self.vt.screen.pending_wrap = false;
    }
}

#[cfg(test)]
mod diagnostic_displacement_seam {
    use super::*;


    #[test]
    fn diagnostic_width_archive_resize_commits_only_on_pty_acceptance() {
        for case in ["accept", "rich", "edited", "trimmed", "tracked"] {
            let mut t = Terminal::new(4, 40).unwrap();
            t.enable_primary_reflow();
            t.set_history_row_limit(16);
            t.experimental_width_archive = true;
            if case == "rich" {
                t.enable_grapheme_clusters();
                t.enable_underline_colors();
                t.enable_hyperlinks(|_, uri| uri == "https://example.invalid/fixture");
            }
            t.feed(b"\x1b[1;1HOLDER-HISTORY\x1b[4;1H\r\n").unwrap();
            let start = t.history_extent().end;
            for (row, glyph) in ["A", "B", "C", "D"].into_iter().enumerate() {
                if case == "rich" {
                    let payload = format!(
                        "\x1b[{};1H\x1b[1;31;4m\x1b[58;5;34m\x1b]8;;https://example.invalid/fixture\x1b\\{glyph}界e\u{301}\x1b]8;;\x1b\\\x1b[0m{}",
                        row + 1, glyph.repeat(26)
                    );
                    t.feed(payload.as_bytes()).unwrap();
                } else {
                    t.feed(format!("\x1b[{};1H{}", row + 1, glyph.repeat(30)).as_bytes()).unwrap();
                }
            }
            t.feed(b"\x1b[4;7H").unwrap();
            let owned = |t: &Terminal| {
                let grid = &t.vt.screen.grid;
                (0..grid.rows()).map(|row| {
                    (grid[row].to_vec(), grid.underline_colors(row).to_vec(), grid.row_annotations(row).cloned())
                }).collect::<Vec<_>>()
            };
            let expected = t.visible_text();
            let exact = owned(&t);
            t.resize(4, 20).unwrap();
            let narrow = t.history_extent();
            let before = t.visible_text();
            let old = t.history_page(t.history_rows() - 1, 1).unwrap().text;
            let cursor = (t.vt.screen.cursor_row, t.vt.screen.cursor_col);
            assert_eq!(narrow.end - start, 4);
            let automatic = t.width_archive_ticket.as_ref().expect("narrowing captured a witness");
            assert_eq!((automatic.start, automatic.end), (start, narrow.end));
            if case == "tracked" {
                t.track_transcript_rows();
            }
            if case == "edited" {
                t.feed(format!("\x1b[1;1HZ\x1b[{};{}H", cursor.0 + 1, cursor.1 + 1).as_bytes()).unwrap();
            } else if case == "trimmed" {
                t.set_history_row_limit(3);
            }
            let extent = t.history_extent();
            if case == "accept" {
                let mut attempts = 0;
                let denied = t.resize_with(4, 40, || {
                    attempts += 1;
                    Err("test PTY refusal".to_owned())
                });
                assert!(denied.is_err());
                assert_eq!(attempts, 1);
                assert_eq!(t.history_extent(), narrow);
                assert_eq!(t.visible_text(), before);
                assert!(t.width_archive_ticket.is_some());
            }
            t.resize(4, 40).unwrap();
            assert!(t.width_archive_ticket.is_none());
            let restored = matches!(case, "accept" | "rich");
            if restored {
                assert_eq!(t.visible_text(), expected);
                assert_eq!(owned(&t), exact, "actual resize preserves cells and decorations");
                assert_eq!((t.vt.screen.cursor_row, t.vt.screen.cursor_col), (3, 6));
                assert_eq!(t.history_rows(), 1);
                assert!(t.history_extent().start >= narrow.end + 4);
                assert_eq!(t.history_page(0, 1).unwrap().text, old);
            } else {
                assert_eq!(t.history_extent(), extent);
                assert_ne!(t.visible_text(), expected);
                if case == "edited" {
                    assert!(t.visible_text().contains('Z'));
                }
            }
            println!("TRIAL_WIDTH_RESIZE_PIPELINE case={case} committed={restored} automatic_ticket=true");
        }
    }


    #[test]
    #[ignore = "opt-in same-process release benchmark; not a GUI measurement"]
    fn diagnostic_width_resize_benchmark_paired() {
        use std::time::Instant;
        fn replay(target: usize, active: bool) -> (u128, u128) {
            let mut t = Terminal::new(29, 120).unwrap();
            t.enable_primary_reflow();
            t.set_history_row_limit(target + 128);
            t.experimental_width_archive = active;
            let line = b"OLDER archived diagnostic line\r\n";
            let chunk = line.repeat(200);
            for _ in 0..(target / 200) {
                t.feed(&chunk).unwrap();
            }
            for _ in 0..28 {
                t.feed(line).unwrap();
            }
            assert_eq!(t.history_rows(), target);
            for row in 0..29 {
                let suffix = if row < 20 { 87 } else { 32 };
                t.feed(format!("\x1b[{};1HW{:02}{}", row + 1, row, "w".repeat(suffix)).as_bytes()).unwrap();
            }
            t.feed(b"\x1b[29;7H").unwrap();
            let before = t.history_extent();
            let expected = t.visible_text();
            let shrink = Instant::now();
            t.resize(29, 80).unwrap();
            let shrink_ns = shrink.elapsed().as_nanos();
            assert_eq!(t.history_extent().end - before.end, 20);
            assert_eq!(t.width_archive_ticket.is_some(), active);
            let wide = Instant::now();
            t.resize(29, 120).unwrap();
            let wide_ns = wide.elapsed().as_nanos();
            if active {
                assert_eq!(t.visible_text(), expected);
                assert_eq!(t.history_rows(), target);
                assert_eq!((t.vt.screen.cursor_row, t.vt.screen.cursor_col), (28, 6));
            } else {
                assert_eq!(t.history_rows(), target + 20);
                assert!(!t.visible_text().contains("W00"));
            }
            assert!(t.history_page(t.history_rows()-1, 1).unwrap().text.starts_with("OLDER"));
            std::hint::black_box(&t);
            (shrink_ns, wide_ns)
        }
        for target in [400, 20_000] {
            for active in [false, true] {
                let _ = replay(target, active);
            }
            for trial in 0..32 {
                let mut runs = [(0, 0); 2];
                for active in [trial % 2 != 0, trial % 2 == 0] {
                    runs[usize::from(active)] = replay(target, active);
                }
                println!(
                    "WIDTH_BENCH rows={target} trial={trial} baseline_shrink_ns={} candidate_shrink_ns={} baseline_wide_ns={} candidate_wide_ns={}",
                    runs[0].0, runs[1].0, runs[0].1, runs[1].1,
                );
            }
        }
    }

    #[test]
    fn diagnostic_full_logical_line_seam_is_not_just_a_projected_row_boundary() {
        for (lengths, widened_cols, expected, protected) in [
            ([30, 30, 30, 30], 40, Some(2_usize), false),
            ([30, 10, 10, 10], 40, None, false),
            ([30, 30, 30, 30], 25, None, false),
            ([10, 10, 10, 10], 40, None, false),
            ([30, 30, 30, 30], 40, None, true),
        ] {
            let mut t = Terminal::new(4, 40).unwrap();
            t.enable_primary_reflow();
            for (i, len) in lengths.into_iter().enumerate() {
                let text = "x".repeat(len);
                let text = if protected && i == 0 {
                    format!("\x1b[1\"q{text}\x1b[0\"q")
                } else {
                    text
                };
                t.feed(format!("\x1b[{};1H{text}", i + 1).as_bytes()).unwrap();
            }
            t.feed(b"\x1b[4;2H").unwrap();
            let cursor = Cursor { row: 3, column: 1, pending_wrap: false, autowrap: true };
            let (raw, protection) = primary_rows(&t.vt.screen.grid, cursor, None, 20);
            let range = 0..raw.len() as u64;
            let narrow = HistoryLayout::new(&raw, range.clone(), 20);
            let wide = HistoryLayout::new(&raw, range, widened_cols);
            let viewport_rows = 4;
            let displaced = narrow.len().saturating_sub(viewport_rows);
            let eligible = (|| {
                if displaced == 0 || wide.len() > viewport_rows {
                    return None;
                }
                let previous = narrow.projected_row(displaced - 1)?;
                let first_live = narrow.projected_row(displaced)?;
                let first_origin = usize::try_from(first_live.anchor.row).ok()?;
                if previous.wrapped || first_live.anchor.column != 0 || first_origin == 0 {
                    return None;
                }
                if protection.iter().take(first_origin).any(|columns| !columns.is_empty()) {
                    return None;
                }
                Some(first_origin)
            })();
            println!("DISPLACEMENT_SEAM lengths={lengths:?} width={widened_cols} protected={protected} displaced={displaced} candidate={eligible:?}");
            assert_eq!(eligible, expected);
        }
    }

    // Trial only. Compose a projected frame without changing Terminal archives,
    // transcript identifiers, published anchors, cursor state or user behavior.
    #[test]
    fn diagnostic_project_complete_prefix_before_untouched_live_suffix() {
        let mut t = Terminal::new(4, 40).unwrap();
        t.enable_primary_reflow();
        t.track_transcript_rows();
        t.set_history_row_limit(16);
        t.feed(b"\x1b[1;1HOLDER-HISTORY\x1b[4;1H\r\n").unwrap();
        for (row, byte) in ["A", "B", "C", "D"].into_iter().enumerate() {
            let text = byte.repeat(30);
            t.feed(format!("\x1b[{};1H{text}", row + 1).as_bytes()).unwrap();
        }
        t.feed(b"\x1b[4;7H").unwrap();
        let characters = |grid: &TerminalGrid| -> Vec<String> {
            (0..4)
                .map(|idx| grid[idx].iter().map(|cell| cell.character).collect())
                .collect()
        };
        let original = characters(&t.vt.screen.grid);
        let original_cursor = Cursor { row: 3, column: 6, pending_wrap: false, autowrap: true };
        let (mut orig_rows, protection) = primary_rows(&t.vt.screen.grid, original_cursor, None, 20);
        assert!(protection.is_empty());
        assert_eq!(orig_rows.len(), 4);
        orig_rows.truncate(2);
        t.resize(4, 20).unwrap();
        t.set_window_pixels(4, 20, crate::native_window_ops::NativeWindowPixels::Viewport { width: 180, height: 68 }).unwrap();
        assert_eq!(t.history_rows(), 5);
        let history = t.history_extent();
        let oldest_point = HistoryAnchor { row: history.start, column: 0 };
        let oldest_id = t.transcript_source_at(oldest_point).unwrap();
        // history_page offsets count from the newest retained row.
        let oldest_text = t.history_page(t.history_rows() - 1, 1).unwrap().text;
        assert!(oldest_text.contains("OLDER-HISTORY"));
        let displaced: Vec<_> = (history.end - 4..history.end)
            .map(|row| {
                let point = HistoryAnchor { row, column: 0 };
                (point, t.transcript_source_at(point).unwrap())
            })
            .collect();
        let narrow_revision = t.revision;
        let wrap_bits = t.vt.screen.grid.row_wrapped.clone();
        let hosted_wrap = t.vt.screen.grid.separate_hosted_cursor_wraps().to_vec();
        let cursor_state = (t.vt.screen.cursor_row, t.vt.screen.cursor_col, t.vt.screen.pending_wrap);
        let autowrap = t.vt.protocol.modes().contains(&7);
        let trial_ready = |t: &Terminal| {
            let s = &t.vt.screen;
            t.history_extent() == history
                && displaced.iter().all(|&(point, id)| {
                    t.locate_transcript_source(id) == Some(point)
                        && t.transcript_source_at(point) == Some(id)
                })
                && s.grid.captured_rows_unchanged_after(narrow_revision)
                && s.grid.row_wrapped == wrap_bits
                && s.grid.separate_hosted_cursor_wraps() == hosted_wrap.as_slice()
                && (s.cursor_row, s.cursor_col, s.pending_wrap) == cursor_state
                && t.vt.protocol.modes().contains(&7) == autowrap
                && !s.use_alt_buffer
                && !s.origin_mode
                && s.scroll_region_top == 0
                && s.scroll_region_bottom + 1 == s.grid.rows()
                && s.primary_hosted_cursor_save().is_none()
        };
        assert!(trial_ready(&t));
        let answer = t.feed(b"\x1b[6n").unwrap();
        assert!(answer.starts_with(b"\x1b[") && answer.ends_with(b"R"));
        assert!(trial_ready(&t), "non-painting query preserved all trial inputs");
        let before_rejection = (
            t.layout,
            t.revision,
            t.history_extent(),
            t.vt.screen.cursor_row,
            t.vt.screen.cursor_col,
            t.vt.screen.pending_wrap,
            characters(&t.vt.screen.grid),
            t.history_page(0, 5).unwrap().text,
        );
        let requested = crate::native_window_ops::NativeWindowPixels::Viewport { width: 400, height: 72 };
        assert_eq!(t.window_geometry().unwrap().text_pixels(), (68, 180));
        let invalid = crate::native_window_ops::NativeWindowPixels::Viewport { width: 0, height: 72 };
        let mut invalid_callbacks = 0;
        assert!(t.resize_with_window_pixels(4, 40, Some(invalid), || {
            invalid_callbacks += 1;
            Ok(())
        }).is_err());
        assert_eq!(invalid_callbacks, 0);
        assert_eq!(t.window_geometry().unwrap().text_pixels(), (68, 180));
        let mut callbacks = 0;
        let rejected = t.resize_with_window_pixels(4, 40, Some(requested), || {
            callbacks += 1;
            Err("synthetic PTY resize refused".into())
        });
        assert_eq!(callbacks, 1);
        assert_eq!(rejected.unwrap_err(), "synthetic PTY resize refused");
        assert_eq!(t.vt.screen.grid.cols(), 20);
        assert_eq!(t.window_geometry().unwrap().text_pixels(), (68, 180));
        assert_eq!(
            (
                t.layout,
                t.revision,
                t.history_extent(),
                t.vt.screen.cursor_row,
                t.vt.screen.cursor_col,
                t.vt.screen.pending_wrap,
                characters(&t.vt.screen.grid),
                t.history_page(0, 5).unwrap().text,
            ),
            before_rejection
        );
        println!("TRIAL_PTY_REFUSAL archive_and_cursor_unchanged=true live_columns=20");
        // Only compose the disposable frame after a successful host resize.
        assert!(trial_ready(&t), "refused PTY callback must preserve the guarded state");
        let mut accepted_callbacks = 0;
        t.resize_with_window_pixels(4, 40, Some(requested), || {
            accepted_callbacks += 1;
            Ok(())
        }).unwrap();
        assert_eq!(accepted_callbacks, 1);
        assert_eq!(t.window_geometry().unwrap().text_pixels(), (72, 400));
        println!("TRIAL_PTY_PIXELS invalid_no_callback=true refusal_preserves_old=true accepted_once=true");
        println!("TRIAL_PREFLIGHT source_ids=4 query_safe=true accepted_callback_once=true");
        let stock = t.visible_text();
        assert!(!stock.contains("AAAA"));
        assert!(!stock.contains("BBBB"));
        let live_cursor = Cursor {
            row: t.vt.screen.cursor_row,
            column: t.vt.screen.cursor_col,
            pending_wrap: t.vt.screen.pending_wrap,
            autowrap: true,
        };
        assert_eq!(live_cursor.row, 1);
        let (suffix, live_protection) = primary_rows(&t.vt.screen.grid, live_cursor, None, 40);
        assert!(live_protection.is_empty());
        assert_eq!(suffix.len(), 2);
        orig_rows.extend(suffix);
        let layout = HistoryLayout::new(&orig_rows, 0..orig_rows.len() as u64, 40);
        let mut reader = HistoryReader::new(&orig_rows, &layout);
        assert_eq!(layout.len(), 4);
        let mapped_cursor = Cursor { row: live_cursor.row + 2, ..live_cursor };
        assert_eq!(mapped_cursor.project(&orig_rows, &layout), (3, 6));
        let mut frame = TerminalGrid::new(4, 40);
        for idx in 0..layout.len() {
            let source = layout.projected_row(idx).unwrap();
            let row = reader.project(source);
            frame.install_projected_row(
                idx, row.cells, source.wrapped, false, &row.underline, row.annotations,
            );
        }
        let projected = characters(&frame);
        assert_eq!(projected, original, "compare all cells including right padding");
        assert!(projected.iter().all(|row| !row.contains("OLDER-HISTORY")));
        assert_eq!(t.history_rows(), 5, "trial must not mutate scrollback");
        assert_eq!(t.visible_text(), stock, "trial must not mutate the live frame");
        println!("TRIAL_FRAME prefix_rows=2 suffix_rows=2 restored_cursor=(3,6) stock_history_unchanged=true");

        // Independently exercise a conservative identity policy on this
        // disposable engine, not in resize() or a production front end.
        //
        // The four fragments enter two physical rows, so no old fragment ID
        // may alias a new row (one-to-one is part of TranscriptAnchor today).
        // Preserve the unrelated older row ID and rebase numerical positions.
        let retained = t.history.len() - displaced.len();
        assert_eq!(retained, 1);
        let old_end = history.end;
        let old_live_end = old_end.checked_add(4).unwrap();
        let next_end = old_live_end.checked_add(retained as u64).unwrap();
        assert_eq!(t.history.take_suffix(displaced.len()).len(), 4);
        t.row_sources
            .as_mut()
            .unwrap()
            .rebase_after_backfill(displaced.len(), next_end - (old_end - displaced.len() as u64));
        t.history_end = next_end;
        t.history_hints.clear();
        t.discard_history_viewport();
        t.vt.screen.grid = frame;
        t.vt.screen.cursor_row = 3;
        t.vt.screen.cursor_col = 6;
        t.vt.screen.pending_wrap = false;
        t.renew_live_source_rows();

        assert_eq!(t.history_rows(), 1);
        assert_eq!(t.history_page(0, 1).unwrap().text, oldest_text);
        assert_eq!(
            t.locate_transcript_source(oldest_id),
            Some(HistoryAnchor { row: old_live_end, column: 0 }),
        );
        for row in history.start..old_live_end {
            assert!(t.transcript_source_at(HistoryAnchor { row, column: 0 }).is_none());
        }
        for &(_, retired) in &displaced {
            assert!(t.locate_transcript_source(retired).is_none());
        }
        assert_eq!(characters(&t.vt.screen.grid), original);
        assert_eq!((t.vt.screen.cursor_row, t.vt.screen.cursor_col), (3, 6));
        println!("TRIAL_TRANSFER historical_rows=1 retired_fragments=4 unrelated_id_preserved=true old_coordinates_fail=true visible_bytes_exact=true");
    }

    #[test]
    fn diagnostic_displaced_frame_requires_every_transcript_source() {
        use crate::history_reflow::HistoryAnchor;

        for (trim, edit) in [(false, false), (true, false), (false, true)] {
            let mut t = Terminal::new(4, 40).unwrap();
            t.enable_primary_reflow();
            t.track_transcript_rows();
            t.set_history_row_limit(16);
            t.feed(b"\x1b[1;1HOLDER-HISTORY\x1b[4;1H\r\n").unwrap();
            let before = t.history_extent();
            for (row, byte) in ["A", "B", "C", "D"].into_iter().enumerate() {
                let text = byte.repeat(30);
                t.feed(format!("\x1b[{};1H{text}", row + 1).as_bytes()).unwrap();
            }
            t.feed(b"\x1b[4;7H").unwrap();
            t.resize(4, 20).unwrap();
            let narrowed = t.history_extent();
            assert_eq!(narrowed.end - before.end, 4);
            let displaced: Vec<_> = (before.end..narrowed.end)
                .map(|row| {
                    let point = HistoryAnchor { row, column: 0 };
                    (point, t.transcript_source_at(point).unwrap())
                })
                .collect();

            let before_live = t.visible_text();
            let old_cursor = (t.vt.screen.cursor_row, t.vt.screen.cursor_col);
            if trim {
                t.set_history_row_limit(3);
            }
            if edit {
                // Edit one visible cell without scrolling, then return the cursor
                // to its original coordinates. Archive identity alone still agrees.
                t.feed(format!("\x1b[1;1HZ\x1b[{};{}H", old_cursor.0 + 1, old_cursor.1 + 1).as_bytes()).unwrap();
                assert_eq!((t.vt.screen.cursor_row, t.vt.screen.cursor_col), old_cursor);
                assert!(t.visible_text().contains('Z'));
            }
            let extent = t.history_extent();
            assert_eq!(extent.end, narrowed.end, "unchanged end does not prove retention");
            let surviving = displaced.iter().filter(|&&(point, id)| {
                t.locate_transcript_source(id) == Some(point)
                    && t.transcript_source_at(point) == Some(id)
            }).count();
            assert_eq!(surviving, if trim { 3 } else { 4 });
            if trim {
                assert_eq!(t.locate_transcript_source(displaced[0].1), None);
            }
            let same_live_bytes = t.visible_text() == before_live;
            assert_eq!(same_live_bytes, !edit);
            let trial_eligible = surviving == displaced.len() && same_live_bytes;
            assert_eq!(trial_eligible, !(trim || edit));
            println!("TRIAL_RETENTION trim={trim} edit={edit} retained={surviving} same_live_bytes={same_live_bytes} eligible={trial_eligible}");
        }
    }

    // Diagnostic only: visible_text equality alone misses same-glyph paint changes.
    #[test]
    fn diagnostic_same_text_style_edit_invalidates_trial() {
        for style_edit in [false, true] {
            let mut t = Terminal::new(4, 40).unwrap();
            t.enable_primary_reflow();
            t.set_history_row_limit(16);
            for (row, byte) in ["A", "B", "C", "D"].into_iter().enumerate() {
                let text = byte.repeat(30);
                t.feed(format!("\x1b[{};1H{text}", row + 1).as_bytes()).unwrap();
            }
            t.feed(b"\x1b[4;7H").unwrap();
            t.resize(4, 20).unwrap();
            assert_eq!(t.history_rows(), 4);
            let visual_revision = t.revision;
            let original = t.vt.screen.grid[0][0];
            assert_eq!(original.character, 'C');
            let live = t.visible_text();
            let history = t.history_extent();
            let cursor = (t.vt.screen.cursor_row, t.vt.screen.cursor_col, t.vt.screen.pending_wrap);
            if style_edit {
                t.feed(
                    format!("\x1b[1;1H\x1b[31mC\x1b[0m\x1b[{};{}H", cursor.0 + 1, cursor.1 + 1)
                        .as_bytes(),
                ).unwrap();
            } else {
                // Cursor Position Report yields a real reply, but should not paint.
                let answer = t.feed(b"\x1b[6n").unwrap();
                assert!(answer.starts_with(b"\x1b[") && answer.ends_with(b"R"));
            }
            assert!(t.revision > visual_revision);
            assert_eq!(t.visible_text(), live);
            assert_eq!(t.history_extent(), history);
            assert_eq!((t.vt.screen.cursor_row, t.vt.screen.cursor_col, t.vt.screen.pending_wrap), cursor);
            let current = t.vt.screen.grid[0][0];
            assert_eq!(current.character, original.character);
            assert_eq!(current.foreground != original.foreground, style_edit);
            let unchanged_paint = t.vt.screen.grid.captured_rows_unchanged_after(visual_revision);
            assert_eq!(unchanged_paint, !style_edit);
            println!("TRIAL_PAINT style_edit={style_edit} same_text=true same_cursor=true unchanged_paint={unchanged_paint} terminal_revision_advanced=true");
        }
    }

    #[test]
    fn diagnostic_composed_rich_frame_matches_cells_and_owned_annotations() {
        for tracked in [false, true] {
            let mut t = Terminal::new(4, 40).unwrap();
            t.enable_primary_reflow();
            t.enable_grapheme_clusters();
            t.enable_underline_colors();
            t.enable_hyperlinks(|_, uri| uri == "https://example.invalid/fixture");
            t.set_history_row_limit(16);
            if tracked {
                t.track_transcript_rows();
            }
            t.feed(b"\x1b[1;1HOLDER-HISTORY\x1b[4;1H\r\n").unwrap();
            for (row, byte) in ["A", "B", "C", "D"].into_iter().enumerate() {
                let tail = byte.repeat(26);
                let target = format!(
                    "\x1b[{};1H\x1b[1;31;4m\x1b[58;5;34m\x1b]8;;https://example.invalid/fixture\x1b\\{byte}界e\u{301}\x1b]8;;\x1b\\\x1b[0m{tail}",
                    row + 1,
                );
                t.feed(target.as_bytes()).unwrap();
            }
            t.feed(b"\x1b[4;7H").unwrap();

            let owned_frame = |grid: &TerminalGrid| {
                (0..grid.rows())
                    .map(|row| {
                        (
                            grid[row].to_vec(),
                            grid.underline_colors(row).to_vec(),
                            grid.row_annotations(row).cloned(),
                            grid.row_wrapped[row],
                        )
                    })
                    .collect::<Vec<_>>()
            };
            let pristine = owned_frame(&t.vt.screen.grid);
            assert!(pristine.iter().all(|row| row.2.is_some()));
            assert!(pristine.iter().all(|row| !row.1.is_empty()));
            assert!(pristine.iter().all(|row| !row.0[0].hyperlink_id.is_none()));
            assert!(pristine.iter().all(|row| row.0[2].flags.wide_continuation()));
            t.resize(4, 20).unwrap();
            assert_eq!(t.history_rows(), 5);
            let previous = t.history_extent();
            let oldest = t.history_page(t.history_rows() - 1, 1).unwrap().text;
            let saved = (previous.start..previous.end)
                .map(|row| {
                    let point = HistoryAnchor { row, column: 0 };
                    (point, t.transcript_source_at(point))
                })
                .collect::<Vec<_>>();
            // First bounded experiment does not retire published transcript IDs.
            let admitted = t.row_sources.is_none();
            assert_eq!(admitted, !tracked);
            if !admitted {
                t.resize(4, 40).unwrap();
                assert_eq!(t.history_extent(), previous);
                assert_eq!(t.history_page(t.history_rows() - 1, 1).unwrap().text, oldest);
                for (before, id) in saved {
                    assert_eq!(t.locate_transcript_source(id.unwrap()), Some(before));
                }
                println!("TRIAL_TRACKED_FALLBACK retained_source_ids=5 unchanged_archive=true");
                continue;
            }
            let cursor = Cursor {
                row: t.vt.screen.cursor_row,
                column: t.vt.screen.cursor_col,
                pending_wrap: t.vt.screen.pending_wrap,
                autowrap: true,
            };
            let (live, protected) = primary_rows(&t.vt.screen.grid, cursor, None, 40);
            assert!(protected.is_empty());
            assert_eq!(live.len(), 4);
            // Prepare solely from the current retained archive and live grid.
            // The pre-shrink frame is only the independent equality oracle.
            let take = 4;
            let seam = t.history.len() - take;
            assert!(!t.history[seam - 1].is_wrapped);
            assert!(!t.history[t.history.len() - 1].is_wrapped);
            let mut archive_probe: VecDeque<_> =
                t.history.range(seam..t.history.len()).cloned().collect();
            archive_probe.extend(live);
            let layout = HistoryLayout::new(&archive_probe, 0..archive_probe.len() as u64, 40);
            let mut reader = HistoryReader::new(&archive_probe, &layout);
            let cursor = Cursor { row: cursor.row + take, ..cursor };
            assert_eq!(cursor.project(&archive_probe, &layout), (3, 6));
            let mut frame = TerminalGrid::new(4, 40);
            assert_eq!(layout.len(), 4);
            for index in 0..layout.len() {
                let projected = layout.projected_row(index).unwrap();
                let row = reader.project(projected);
                frame.install_projected_row(index, row.cells, projected.wrapped, false, &row.underline, row.annotations);
            }
            assert_eq!(owned_frame(&frame), pristine);
            assert!(saved.iter().all(|(_, id)| id.is_none()));
            assert_eq!(t.history_extent(), previous);
            assert_eq!(t.vt.screen.grid.cols(), 20);
            let mut callbacks = 0;
            t.resize_with(4, 40, || {
                callbacks += 1;
                Ok(())
            }).unwrap();
            assert_eq!(callbacks, 1);
            assert_eq!(t.history_extent(), previous);
            assert_eq!(t.history.take_suffix(take).len(), take);
            // Retire numerical coordinates even in the no-source variant.
            t.history_end = previous.end.checked_add(4 + t.history.len() as u64).unwrap();
            t.history_hints.clear();
            t.discard_history_viewport();
            t.vt.screen.grid = frame;
            t.vt.screen.cursor_row = 3;
            t.vt.screen.cursor_col = 6;
            t.vt.screen.pending_wrap = false;
            assert_eq!(owned_frame(&t.vt.screen.grid), pristine);
            assert_eq!(t.history_rows(), 1);
            assert_eq!(t.history_page(0, 1).unwrap().text, oldest);
            println!("TRIAL_RICH_FRAME complete_cells=true wide=true underline=true row_annotations=true untracked_transfer=true actual_archive_before_callback=true");
        }
    }
}
