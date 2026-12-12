use super::{RawRowId, Terminal};
use crate::history_reflow::HistoryAnchor;
use std::collections::{HashMap, VecDeque};

/// A column on one physical primary row. The row can move from the live
/// screen into retained history. Its identity is never recycled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TranscriptAnchor {
    pub row: RawRowId,
    pub column: u16,
}

/// IDs and physical history positions both increase by one. Positions
/// exclude the rebase applied when archived rows move back into the grid.
struct ConsecutiveRows {
    first_id: u64,
    positions: std::ops::Range<u64>,
}

#[derive(Default)]
pub(super) struct RowSources {
    next: u64,
    archive_offset: u64,
    archive_end: u64,
    sequences: Vec<ConsecutiveRows>,
    // Only rows outside the bounded sequence index need individual entries.
    archived: HashMap<RawRowId, u64>,
    order: VecDeque<RawRowId>,
}

impl RowSources {
    pub(super) fn allocate(sources: &mut Option<Self>) -> RawRowId {
        let Some(sources) = sources else {
            return RawRowId::UNTRACKED;
        };
        let Some(next) = sources.next.checked_add(1) else {
            return RawRowId::UNTRACKED;
        };
        sources.next = next;
        RawRowId::new(next)
    }

    /// Allocate a scroll's replacement identities in logical order. A copy
    /// of the iterator lets the archive see rows that already left the screen
    /// before the grid consumes the same IDs for the physical shift.
    pub(super) fn reserve_scroll(
        sources: &mut Option<Self>,
        count: usize,
    ) -> impl Iterator<Item = RawRowId> + Clone {
        // An unattached index behaves like an exhausted allocator.
        let before = sources.as_mut().map_or(u64::MAX, |sources| {
            let before = sources.next;
            sources.next = before.saturating_add(count as u64);
            before
        });
        (0..count).map(move |i| {
            before
                .checked_add(i as u64 + 1)
                .map_or(RawRowId::UNTRACKED, RawRowId::new)
        })
    }

    pub(super) fn appended(&mut self, row: RawRowId, position: u64) {
        let position = position - self.archive_offset;
        self.archive_end = position + 1;
        let Some(id) = row.get() else {
            return;
        };
        if let Some(last) = self.sequences.last_mut() {
            if last.positions.end == position
                && id.checked_sub(last.first_id) == Some(position - last.positions.start)
            {
                last.positions.end += 1;
                return;
            }
        }
        // The primary and alternate screens each reserve an initial ID range.
        // Allow a few more discontinuities before indexing isolated rows.
        if self.sequences.len() < 4 {
            self.sequences.push(ConsecutiveRows {
                first_id: id,
                positions: position..position + 1,
            });
        } else {
            self.archived.insert(row, position);
            self.order.push_back(row);
        }
    }

    fn archived_position(&self, row: RawRowId) -> Option<u64> {
        let id = row.get()?;
        let offset = self
            .sequences
            .iter()
            .find_map(|span| {
                let delta = id.checked_sub(span.first_id)?;
                (delta < span.positions.end - span.positions.start)
                    .then(|| span.positions.start + delta)
            })
            .or_else(|| self.archived.get(&row).copied())?;
        Some(offset + self.archive_offset)
    }

    pub(super) fn rebase_after_backfill(&mut self, moved: usize, offset: u64) {
        self.archive_end -= moved as u64;
        while self
            .sequences
            .last()
            .is_some_and(|run| run.positions.start >= self.archive_end)
        {
            self.sequences.pop();
        }
        if let Some(run) = self.sequences.last_mut() {
            run.positions.end = run.positions.end.min(self.archive_end);
        }
        while self
            .order
            .back()
            .is_some_and(|row| self.archived[row] >= self.archive_end)
        {
            self.archived.remove(&self.order.pop_back().unwrap());
        }
        self.archive_offset += offset;
    }

    pub(super) fn trim_to(&mut self, retained: usize) {
        // Retention is always a contiguous suffix, including any preexisting
        // untracked rows. No index storage is needed for those rows.
        let start = self.archive_end - retained as u64;
        while self
            .sequences
            .first()
            .is_some_and(|run| run.positions.end <= start)
        {
            self.sequences.remove(0);
        }
        if let Some(run) = self.sequences.first_mut() {
            let expired = start.saturating_sub(run.positions.start);
            run.first_id += expired;
            run.positions.start += expired;
        }
        while self
            .order
            .front()
            .is_some_and(|row| self.archived[row] < start)
        {
            self.archived.remove(&self.order.pop_front().unwrap());
        }
    }
}

impl Terminal {
    /// Start indexing live primary rows for a continuous transcript.
    /// History that predates attachment has no transcript source identities.
    pub fn track_transcript_rows(&mut self) {
        if self.row_sources.is_none() {
            self.row_sources = Some(RowSources {
                archive_end: self.history_end,
                ..RowSources::default()
            });
            self.renew_live_source_rows();
        }
    }

    /// The primary cursor, including the exclusive column on pending wrap.
    pub fn transcript_cursor(&self) -> Option<TranscriptAnchor> {
        self.transcript_source_at(self.primary_cursor_anchor()?)
    }

    /// Find the source identity at a retained physical coordinate.
    pub fn transcript_source_at(&self, point: HistoryAnchor) -> Option<TranscriptAnchor> {
        if self.row_sources.is_none() || self.alternate_screen_active() {
            return None;
        }
        let history = self.history_extent();
        if point.row < history.start {
            return None;
        }
        let (row, columns) = if point.row < history.end {
            let line = &self.history[(point.row - history.start) as usize];
            (line.raw_row_id(), line.columns())
        } else {
            let index: usize = (point.row - history.end).try_into().ok()?;
            (
                self.vt.screen.grid.row_id(index),
                self.vt.screen.grid.cols(),
            )
        };
        (row.is_tracked() && usize::from(point.column) <= columns).then_some(TranscriptAnchor {
            row,
            column: point.column,
        })
    }

    /// Resolve exactly in the current primary screen or archive. Removed rows
    /// and invalid columns fail without moving the reader to a nearby row.
    pub fn locate_transcript_source(&self, anchor: TranscriptAnchor) -> Option<HistoryAnchor> {
        let sources = self.row_sources.as_ref()?;
        if self.alternate_screen_active() || !anchor.row.is_tracked() {
            return None;
        }
        let row = if let Some(position) = sources.archived_position(anchor.row) {
            position
        } else {
            let index = self
                .vt
                .screen
                .grid
                .row_ids()
                .iter()
                .position(|&source| source == anchor.row)?;
            self.history_end.checked_add(index as u64)?
        };
        let point = HistoryAnchor {
            row,
            column: anchor.column,
        };
        (self.transcript_source_at(point) == Some(anchor)).then_some(point)
    }

    pub(super) fn renew_live_source_rows(&mut self) {
        if self.row_sources.is_some() {
            let sources = &mut self.row_sources;
            for id in self
                .vt
                .screen
                .grid
                .row_ids_mut()
                .iter_mut()
                .chain(self.vt.screen.alt_grid.row_ids_mut())
            {
                *id = RowSources::allocate(sources);
            }
        }
    }

    pub(super) fn invalidate_clipped_sources(&mut self, columns: usize, transfer: usize) {
        self.invalidate_resize_sources(columns, transfer, true);
    }

    pub(super) fn invalidate_active_clipped_sources(&mut self, columns: usize, transfer: usize) {
        self.invalidate_resize_sources(columns, transfer, false);
    }

    fn invalidate_resize_sources(&mut self, columns: usize, transfer: usize, include_hidden: bool) {
        let sources = &mut self.row_sources;
        if sources.is_none() || columns >= self.vt.screen.grid.cols() {
            return;
        }
        let retain_occupancy =
            self.primary_resize == super::PrimaryResize::PhysicalWithHistoryBackfill;
        let primary_active = !self.vt.screen.use_alt_buffer;
        for (grid, start, primary) in [
            (&mut self.vt.screen.grid, transfer, primary_active),
            (&mut self.vt.screen.alt_grid, 0, !primary_active),
        ]
        .into_iter()
        .take(if include_hidden { 2 } else { 1 })
        {
            let preserve_occupancy = primary && retain_occupancy;
            for row in start..grid.rows() {
                let clipped = grid[row][columns..]
                    .iter()
                    .any(|cell| cell.is_resize_source_content(preserve_occupancy))
                    || grid
                        .row_annotations(row)
                        .is_some_and(|clusters| clusters.end() > columns)
                    || grid
                        .underline_color_runs(row)
                        .any(|run| usize::from(run.end) > columns);
                // An unchanged source row keeps its address when shrinking
                // only erases padding. Full outgoing rows archive at their
                // original width and keep their identities too.
                if clipped {
                    grid.row_ids_mut()[row] = RowSources::allocate(sources);
                }
            }
        }
    }

    pub(super) fn renew_active_source_rows(&mut self) {
        if self.row_sources.is_some() {
            for id in self.vt.screen.grid.row_ids_mut() {
                *id = RowSources::allocate(&mut self.row_sources);
            }
        }
    }

    pub(super) fn clear_transcript_archive(&mut self) {
        if let Some(sources) = &mut self.row_sources {
            sources.trim_to(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservation_matches_single_allocations_including_id_exhaustion() {
        for next in [None, Some(0), Some(900), Some(u64::MAX - 3), Some(u64::MAX)] {
            let setup = || {
                next.map(|next| RowSources {
                    next,
                    ..Default::default()
                })
            };
            let mut fast = setup();
            let mut scalar = setup();
            for count in [0, 1, 2, 64, 40, 1] {
                let ids = RowSources::reserve_scroll(&mut fast, count);
                let expected: Vec<_> = (0..count)
                    .map(|_| RowSources::allocate(&mut scalar))
                    .collect();
                assert_eq!(ids.clone().take(count).collect::<Vec<_>>(), expected);
                assert_eq!(ids.take(count).collect::<Vec<_>>(), expected);
                assert_eq!(
                    fast.as_ref().map(|s| s.next),
                    scalar.as_ref().map(|s| s.next)
                );
            }
        }
    }

    #[test]
    fn contiguous_history_needs_no_per_row_index_entries() {
        let mut sources = RowSources::default();
        for position in 0..100_000u64 {
            sources.appended(RawRowId::new(position + 1), position);
            sources.trim_to((position as usize + 1).min(8192));
        }
        assert_eq!(sources.sequences.len(), 1);
        assert_eq!(sources.archived.capacity(), 0);
        assert_eq!(sources.order.capacity(), 0);
        assert_eq!(sources.archived_position(RawRowId::new(91_808)), None);
        assert_eq!(
            sources.archived_position(RawRowId::new(91_809)),
            Some(91_808)
        );
        assert_eq!(
            sources.archived_position(RawRowId::new(100_000)),
            Some(99_999)
        );
    }

    #[test]
    fn source_sequences_and_individual_rows_match_physical_history() {
        let mut end = 71;
        let mut sources = RowSources {
            archive_end: end,
            ..Default::default()
        };
        let mut rows = VecDeque::from([RawRowId::UNTRACKED; 11]);
        let mut old = Vec::new();
        let mut random = 19437u32;
        let mut sparse = false;
        for index in 0..2500u64 {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            if random % 13 == 0 {
                let moved = (random as usize >> 8) % (rows.len() + 1);
                let offset = moved as u64 + 37;
                old.extend(rows.drain(rows.len() - moved..));
                sources.rebase_after_backfill(moved, offset);
                end = end - moved as u64 + offset;
            } else {
                // Alternate ascending runs, out-of-order inserts and empty IDs.
                let id = match index % 37 {
                    0 => RawRowId::UNTRACKED,
                    1..=20 => RawRowId::new(10_000 + index),
                    _ => RawRowId::new(u64::MAX - index),
                };
                rows.push_back(id);
                sources.appended(id, end);
                end += 1;
            }
            let keep = if random % 61 == 0 {
                0
            } else {
                (random as usize % 37) + 15
            };
            old.extend(rows.drain(..rows.len().saturating_sub(keep)));
            sources.trim_to(rows.len());
            sparse |= !sources.archived.is_empty();
            assert_eq!(sources.archived.len(), sources.order.len());
            for (n, &row) in rows.iter().enumerate() {
                let expected = row
                    .is_tracked()
                    .then_some(end - rows.len() as u64 + n as u64);
                assert_eq!(sources.archived_position(row), expected);
            }
            for &retired in old.iter().rev().take(30) {
                assert_eq!(sources.archived_position(retired), None);
            }
        }
        assert!(sparse);
    }

    #[test]
    fn primary_source_follows_scroll_and_never_rebinds_after_eviction() {
        let mut terminal = Terminal::new(3, 8).unwrap();
        terminal.track_transcript_rows();
        terminal.feed(b"first").unwrap();
        let first = terminal.transcript_cursor().unwrap();
        assert_eq!(first.column, 5);
        terminal.feed(b"\r\nsecond\r\nthird\r\nlast").unwrap();
        let point = terminal.locate_transcript_source(first).unwrap();
        assert!(point.row < terminal.history_extent().end);
        assert_eq!(terminal.transcript_source_at(point), Some(first));

        let live = terminal.transcript_cursor().unwrap();
        terminal.feed(b"\x1b[?1049happ").unwrap();
        assert!(terminal.transcript_cursor().is_none());
        assert!(terminal.locate_transcript_source(first).is_none());
        terminal.feed(b"\x1b[?1049l").unwrap();
        assert_eq!(terminal.transcript_cursor(), Some(live));
        terminal.set_history_row_limit(0);
        assert!(terminal.locate_transcript_source(first).is_none());
        assert_eq!(terminal.transcript_cursor(), Some(live));
        terminal.feed(b"\x1b[2J").unwrap();
        assert!(terminal.locate_transcript_source(live).is_none());
    }

    #[test]
    fn shell_prompt_redraw_preserves_rows_that_were_erased_in_place() {
        let mut terminal = Terminal::new(4, 24).unwrap();
        terminal.track_transcript_rows();
        let prompt = terminal.transcript_cursor().unwrap();
        terminal.feed(b"context\r\nprompt> ").unwrap();
        let input = terminal.transcript_cursor().unwrap();

        terminal
            .feed(b"\x1b[1G\x1b[1A\x1b[Jcontext\r\nprompt> command")
            .unwrap();

        let start = terminal.locate_transcript_source(input).unwrap();
        let end = terminal.primary_cursor_anchor().unwrap();
        assert_eq!(terminal.primary_text_range(start, end).unwrap(), "command");
        assert_eq!(terminal.locate_transcript_source(prompt).unwrap().row, 0);
        terminal.feed(b"\x1b[2J").unwrap();
        assert!(terminal.locate_transcript_source(prompt).is_none());
    }

    #[test]
    fn height_resize_archives_departing_sources_and_preserves_survivors() {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.enable_history_preserving_resize();
        terminal.track_transcript_rows();
        terminal.feed(b"first").unwrap();
        let first = terminal.transcript_cursor().unwrap();
        terminal.feed(b"\r\nsecond\r\nthird\r\nfourth").unwrap();
        let live = terminal.transcript_cursor().unwrap();
        terminal.resize(2, 8).unwrap();

        let moved = terminal.locate_transcript_source(first).unwrap();
        assert!(terminal.history_extent().contains(&moved.row));
        assert_eq!(terminal.transcript_cursor(), Some(live));
        terminal.resize(5, 8).unwrap();
        assert_eq!(terminal.locate_transcript_source(first), Some(moved));
        assert_eq!(terminal.transcript_cursor(), Some(live));
        terminal.feed(b"\x1b[3J").unwrap();
        assert!(terminal.locate_transcript_source(first).is_none());
        assert_eq!(terminal.transcript_cursor(), Some(live));
    }

    #[test]
    fn width_resize_keeps_unclipped_rows_and_retires_clipped_ones() {
        let mut terminal = Terminal::new(3, 16).unwrap();
        terminal.track_transcript_rows();
        terminal.feed(b"short").unwrap();
        let safe = terminal.transcript_cursor().unwrap();
        terminal.feed(b"\r\nprinted trail").unwrap();
        let lost = terminal.transcript_cursor().unwrap();
        terminal.resize(3, 8).unwrap();
        assert_eq!(terminal.locate_transcript_source(safe).unwrap().column, 5);
        assert!(terminal.locate_transcript_source(lost).is_none());
        terminal.resize(3, 16).unwrap();
        assert!(terminal.locate_transcript_source(lost).is_none());
        assert!(terminal.locate_transcript_source(safe).is_some());
    }

    #[test]
    fn archive_reflow_hits_original_cells_after_live_width_changes() {
        let mut terminal = Terminal::new(2, 4).unwrap();
        terminal.track_transcript_rows();
        let first = terminal.transcript_cursor().unwrap();
        terminal
            .feed("a界bcdef\r\nmore\r\nend!".as_bytes())
            .unwrap();
        let live = terminal.transcript_cursor().unwrap();
        terminal.resize(2, 3).unwrap();

        assert!(terminal.locate_transcript_source(live).is_none());
        let point = terminal.locate_transcript_source(first).unwrap();
        let layout = terminal.history_layout().unwrap();
        assert_eq!(
            terminal.projected_history_source(&layout, 0, 0),
            Some(point)
        );
        assert_eq!(
            terminal.projected_history_source(&layout, 1, 0),
            Some(HistoryAnchor {
                row: point.row,
                column: 3
            })
        );
        assert_eq!(
            terminal.projected_history_source(&layout, 1, 1),
            Some(HistoryAnchor {
                row: point.row + 1,
                column: 0
            })
        );
        terminal.resize(2, 1).unwrap();
        let layout = terminal.history_layout().unwrap();
        assert_eq!(
            terminal.projected_history_source(&layout, 2, 0),
            Some(HistoryAnchor {
                row: point.row,
                column: 3
            })
        );

        terminal.feed(b"\x1bc").unwrap();
        assert!(terminal.locate_transcript_source(first).is_none());
        assert_ne!(terminal.transcript_cursor().unwrap().row, first.row);
    }
}
