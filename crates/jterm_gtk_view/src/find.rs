use std::{
    ops::Range,
    rc::{Rc, Weak},
};

use jterm_engine::{
    frame::{CellFrame, RowText, Screen, Stamp},
    history_reflow::HistoryLayout,
    terminal::{Terminal, TranscriptAnchor},
};

use crate::{view::RowSource, viewport::ScrollTarget};

#[derive(Clone, Copy)]
pub enum FindRegion {
    /// The live primary or alternate grid, without retained history.
    Screen,
    /// The current command from its source boundary through the tail.
    CommandOutput(TranscriptAnchor),
    /// A completed command's input or output. Both source endpoints must
    /// still be present on the same primary screen.
    CommandSpan {
        start: TranscriptAnchor,
        end: TranscriptAnchor,
    },
    /// The continuous primary document, starting near the viewport.
    Transcript,
}

/// Identity and visual geometry of one immutable search snapshot.
#[derive(Clone, Debug)]
pub struct FindFrame(pub(crate) Rc<FindSource>);

#[derive(Debug)]
pub(crate) struct FindSource {
    pub(crate) owner: Weak<()>,
    pub(crate) stamp: Stamp,
    pub(crate) history_rows: usize,
    pub(crate) history_start: u64,
    pub(crate) history_end: u64,
}

impl FindFrame {
    pub(crate) fn same_snapshot(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct FindPoint {
    pub(crate) row: usize,
    pub(crate) offset: i32,
}

#[derive(Clone, Debug)]
pub struct FindMatch {
    pub(crate) frame: FindFrame,
    pub(crate) start: FindPoint,
    pub(crate) end: FindPoint,
}

impl FindMatch {
    /// Prove an exact historical match survived into a later snapshot. The
    /// trailing projected row can still be extended by a soft-wrapped line.
    pub fn same_retained_occurrence(&self, later: &Self) -> bool {
        let old = &self.frame.0;
        let new = &later.frame.0;
        old.owner.strong_count() > 0
            && old.owner.ptr_eq(&new.owner)
            && old.stamp.screen == Screen::Primary
            && new.stamp.screen == old.stamp.screen
            && new.stamp.epoch == old.stamp.epoch
            && new.stamp.layout == old.stamp.layout
            && new.stamp.revision >= old.stamp.revision
            && new.history_start == old.history_start
            && new.history_end >= old.history_end
            && self.end.row < old.history_rows.min(new.history_rows).saturating_sub(1)
            && self.start == later.start
            && self.end == later.end
    }
}

pub struct FindSnapshot {
    pub frame: FindFrame,
    pub windows: Vec<FindWindow>,
    pub incomplete: bool,
}

#[derive(Clone)]
pub(crate) struct FindHighlights {
    pub(crate) frame: FindFrame,
    pub(crate) hits: Rc<[FindMatch]>,
    pub(crate) current: Option<usize>,
}

/// A contiguous logical text range. The index resolves UTF-8 matches to
/// characters of the same rows the GTK presentation paints.
pub struct FindWindow {
    frame: FindFrame,
    text: String,
    rows: Vec<FindRow>,
}

struct FindRow {
    visual_row: usize,
    start: usize,
    end: usize,
    offset: i32,
    gap: Option<i32>,
    wrapped: bool,
}

impl FindRow {
    fn point(&self, logical: i32, exclusive: bool) -> FindPoint {
        let crossed_gap = self
            .gap
            .is_some_and(|gap| logical > gap || logical == gap && !exclusive);
        FindPoint {
            row: self.visual_row,
            offset: self.offset + logical + i32::from(crossed_gap),
        }
    }
}

impl FindWindow {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn match_at(&self, bytes: Range<usize>) -> Option<FindMatch> {
        self.match_mapper().match_at(bytes)
    }

    pub(crate) fn match_mapper(&self) -> FindMatchMapper<'_> {
        FindMatchMapper {
            window: self,
            position: None,
        }
    }

    fn push_row(
        &mut self,
        visual_row: usize,
        mut row: RowText<'_>,
        first_column: usize,
        last_column: Option<usize>,
        byte_limit: usize,
    ) -> bool {
        if first_column > row.cells.len()
            || row
                .cells
                .get(first_column)
                .is_some_and(|cell| cell.flags.wide_continuation())
        {
            return false;
        }
        if let Some(end) = last_column {
            if end < first_column
                || end > row.cells.len()
                || row
                    .cells
                    .get(end)
                    .is_some_and(|cell| cell.flags.wide_continuation())
            {
                return false;
            }
            // A prompt can immediately follow a command on the same row.
            // Never admit the next source's cells into a bounded search.
            row.cells = &row.cells[..end];
            row.synthetic_gap = row.synthetic_gap.filter(|column| *column < end);
            row.synthetic_copy_suffix = row.synthetic_copy_suffix.filter(|column| *column < end);
            row.wrapped = false;
        }
        let before = self.text.len();
        if self.rows.last().is_some_and(|row| !row.wrapped) {
            self.text.push('\n');
        }
        let start = self.text.len();
        let mut cluster = row.clusters.next();
        let (offset, gap) = if first_column == 0
            && row.synthetic_gap.is_none()
            && row.synthetic_copy_suffix.is_none()
        {
            if cluster.is_some() {
                append_annotated_row(&mut self.text, &mut row, cluster);
            } else {
                append_ordinary_row(&mut self.text, row.cells, row.wrapped);
            }
            (0, None)
        } else {
            let mut offset = 0;
            let mut gap = None;
            let mut content_end = start;
            let end = row.synthetic_copy_suffix.unwrap_or(row.cells.len());
            let cells = &row.cells[..end.min(row.cells.len())];
            for (column, cell) in cells.iter().enumerate() {
                if cell.flags.wide_continuation() {
                    continue;
                }
                while cluster.is_some_and(|(position, _)| position < column) {
                    cluster = row.clusters.next();
                }
                let text = cluster
                    .filter(|(position, _)| *position == column)
                    .map(|(_, text)| text);
                if text.is_some() {
                    cluster = row.clusters.next();
                }
                if column < first_column {
                    offset += text.map_or(1, |text| text.chars().count() as i32);
                } else if row.synthetic_gap == Some(column) {
                    gap = Some(self.text[start..].chars().count() as i32);
                } else {
                    if let Some(text) = text {
                        self.text.push_str(text);
                    } else {
                        self.text.push(cell.character);
                    }
                    if !cell.is_reflow_trimmable_blank() {
                        content_end = self.text.len();
                    }
                }
            }
            if !row.wrapped {
                let end = start + self.text[start..].trim_end_matches(' ').len();
                self.text.truncate(end.max(content_end));
            }
            (offset, gap)
        };
        if self.text.len() > byte_limit {
            self.text.truncate(before);
            return false;
        }
        self.rows.push(FindRow {
            visual_row,
            start,
            end: self.text.len(),
            offset,
            gap,
            wrapped: row.wrapped,
        });
        true
    }
}

fn append_ordinary_row(text: &mut String, cells: &[jterm_engine::TerminalCell], wrapped: bool) {
    // Ordinary hard rows can omit trailing cell padding before encoding.
    let cells = if wrapped {
        cells
    } else {
        &cells[..hard_row_end(cells)]
    };
    append_cells(text, cells);
}

fn hard_row_end(cells: &[jterm_engine::TerminalCell]) -> usize {
    cells
        .iter()
        .rposition(|cell| !cell.flags.wide_continuation() && !cell.is_reflow_trimmable_blank())
        .map_or(0, |column| column + 1)
}

fn append_cells(text: &mut String, cells: &[jterm_engine::TerminalCell]) {
    text.extend(
        cells
            .iter()
            .filter(|cell| !cell.flags.wide_continuation())
            .map(|cell| cell.character),
    );
}

fn append_annotated_row<'a>(
    text: &mut String,
    row: &mut RowText<'a>,
    mut cluster: Option<(usize, &'a str)>,
) {
    let cells = row.cells;
    let prefix = if row.wrapped {
        cells.len()
    } else {
        hard_row_end(cells)
    };
    let mut column = 0;
    let mut append = |text: &mut String, end, trailing_cells| {
        while let Some((position, replacement)) = cluster.filter(|(position, _)| *position < end) {
            if position >= column {
                append_cells(text, &cells[column..position]);
                if !cells[position].flags.wide_continuation() {
                    text.push_str(replacement);
                }
                column = position + 1;
            }
            cluster = row.clusters.next();
        }
        if trailing_cells {
            append_cells(text, &cells[column..end]);
        }
        column = end;
    };
    append(text, prefix, true);
    if prefix < cells.len() {
        let start = text.len();
        // Cells after the last significant cell are blank padding or wide
        // continuations. Only trailing annotations can extend the text.
        append(text, cells.len(), false);
        text.truncate(start + text[start..].trim_end_matches(' ').len());
    }
}

#[derive(Clone, Copy)]
struct FindPosition {
    row: usize,
    byte: usize,
    logical: i32,
}

/// Resolve consecutive byte ranges without rescanning each row prefix.
pub(crate) struct FindMatchMapper<'a> {
    window: &'a FindWindow,
    position: Option<FindPosition>,
}

impl FindMatchMapper<'_> {
    pub(crate) fn match_at(&mut self, bytes: Range<usize>) -> Option<FindMatch> {
        let matched = self.window.text.get(bytes.clone())?;
        if matched.is_empty() {
            return None;
        }
        let same_row = self.position.filter(|position| {
            position.byte <= bytes.start && bytes.end < self.window.rows[position.row].end
        });
        let (start, end) = if let Some(position) = same_row {
            let row = &self.window.rows[position.row];
            let prefix = self.window.text.get(position.byte..bytes.start)?;
            let start = position.logical + prefix.chars().count() as i32;
            let end = start + matched.chars().count() as i32;
            self.position = Some(FindPosition {
                byte: bytes.end,
                logical: end,
                ..position
            });
            (row.point(start, false), row.point(end, true))
        } else {
            (
                self.point(bytes.start, false)?,
                self.point(bytes.end, true)?,
            )
        };
        (start < end).then(|| FindMatch {
            frame: self.window.frame.clone(),
            start,
            end,
        })
    }

    fn point(&mut self, byte: usize, exclusive: bool) -> Option<FindPoint> {
        let rows = &self.window.rows;
        let index = self
            .position
            .and_then(|position| {
                [position.row, position.row + 1].into_iter().find(|&row| {
                    rows.get(row).is_some_and(|r| r.start <= byte)
                        && rows.get(row + 1).is_none_or(|r| r.start > byte)
                })
            })
            .or_else(|| rows.partition_point(|row| row.start <= byte).checked_sub(1))?;
        let index =
            if exclusive && rows[index].start == byte && index > 0 && rows[index - 1].end == byte {
                index - 1
            } else {
                index
            };
        let row = &rows[index];
        let byte = byte.min(row.end);
        let (previous, logical) = self
            .position
            .filter(|position| position.row == index && position.byte <= byte)
            .map_or((row.start, 0), |position| (position.byte, position.logical));
        let logical = logical + self.window.text.get(previous..byte)?.chars().count() as i32;
        self.position = Some(FindPosition {
            row: index,
            byte,
            logical,
        });
        Some(row.point(logical, exclusive))
    }
}

pub(crate) fn capture(
    terminal: &Terminal,
    owner: Weak<()>,
    region: FindRegion,
    top: Option<ScrollTarget>,
    mut byte_limit: usize,
    expired: &mut dyn FnMut() -> bool,
) -> Option<FindSnapshot> {
    if terminal.publication_held() {
        return None;
    }
    let cells = terminal.frame().ok()?;
    let history = terminal.history_extent();
    let layout = if cells.stamp().screen == Screen::Primary {
        Some(terminal.history_layout().ok()?)
    } else {
        None
    };
    let history_rows = layout.as_deref().map_or(0, HistoryLayout::len);
    let frame = FindFrame(Rc::new(FindSource {
        owner,
        stamp: cells.stamp(),
        history_rows,
        history_start: history.start,
        history_end: history.end,
    }));
    let mut snapshot = FindSnapshot {
        frame,
        windows: Vec::new(),
        incomplete: false,
    };
    let mut bottom = history_rows + cells.rows().len();
    let mut last_column = None;
    let mut position = |source: crate::HistoryAnchor| {
        if source.row < history.end {
            let layout = layout.as_deref()?;
            let row = layout.row_at(source);
            let page = terminal.projected_history_page(layout, row, 1).ok()?;
            let columns = page.row(0)?.cells.len();
            let mut column = 0;
            while column < columns {
                if matches!(region, FindRegion::CommandSpan { .. })
                    && column.is_multiple_of(64)
                    && expired()
                {
                    return None;
                }
                if terminal
                    .projected_history_source(layout, row, column)
                    .is_some_and(|point| point >= source)
                {
                    break;
                }
                column += 1;
            }
            Some((row, column))
        } else {
            Some((
                history_rows + (source.row - history.end) as usize,
                usize::from(source.column),
            ))
        }
    };
    let (first, column) = match region {
        FindRegion::Screen => (history_rows, 0),
        FindRegion::Transcript => (
            top.zip(layout.as_deref())
                .map_or(history_rows, |(top, layout)| top.row(layout)),
            0,
        ),
        FindRegion::CommandOutput(anchor) => {
            let Some(source) = terminal.locate_transcript_source(anchor) else {
                snapshot.incomplete = true;
                return Some(snapshot);
            };
            position(source)?
        }
        FindRegion::CommandSpan { start, end } => {
            let start = terminal.locate_transcript_source(start)?;
            let end = terminal.locate_transcript_source(end)?;
            if start >= end || layout.is_none() {
                return None;
            }
            let first = position(start)?;
            let last = position(end)?;
            let after = last.0 + usize::from(last.1 != 0);
            // Very short or blank rows need their own bound because they add
            // few bytes while still allocating visual positions.
            const MAX_ZONE_ROWS: usize = 4096;
            if first >= last || after > bottom || after.saturating_sub(first.0) > MAX_ZONE_ROWS {
                return None;
            }
            bottom = after;
            last_column = (last.1 != 0).then_some(last.1);
            first
        }
    };
    let sources = FindRows {
        terminal,
        layout: layout.as_deref(),
        cells: &cells,
        history_rows,
        frame: &snapshot.frame,
    };
    let first = if matches!(region, FindRegion::Transcript) {
        let (row, complete) = sources.line_start(first, expired)?;
        snapshot.incomplete = !complete;
        row
    } else {
        first
    };
    let windows = [
        first..bottom,
        0..if matches!(region, FindRegion::Transcript) {
            first
        } else {
            0
        },
    ];
    for (index, rows) in windows
        .into_iter()
        .enumerate()
        .filter(|(_, rows)| !rows.is_empty())
    {
        let (window, complete) = sources.window(
            rows,
            if index == 0 { column } else { 0 },
            last_column,
            byte_limit,
            expired,
        )?;
        byte_limit -= window.text.len();
        snapshot.windows.push(window);
        if !complete {
            snapshot.incomplete = true;
            break;
        }
    }
    Some(snapshot)
}

struct FindRows<'a> {
    terminal: &'a Terminal,
    layout: Option<&'a HistoryLayout>,
    cells: &'a CellFrame,
    history_rows: usize,
    frame: &'a FindFrame,
}

impl FindRows<'_> {
    fn line_start(
        &self,
        mut row: usize,
        expired: &mut dyn FnMut() -> bool,
    ) -> Option<(usize, bool)> {
        while row > self.history_rows {
            if !self.cells.rows()[row - self.history_rows - 1].wrapped {
                return Some((row, true));
            }
            row -= 1;
        }
        while row > 0 {
            if expired() {
                return Some((row, false));
            }
            let first = row.saturating_sub(16);
            let page = self
                .terminal
                .projected_history_page(self.layout?, first, row - first)
                .ok()?;
            for index in (0..row - first).rev() {
                if !page.row(index)?.wrapped {
                    return Some((first + index + 1, true));
                }
            }
            row = first;
        }
        Some((0, true))
    }

    fn window(
        &self,
        rows: Range<usize>,
        first_column: usize,
        last_column: Option<usize>,
        byte_limit: usize,
        expired: &mut dyn FnMut() -> bool,
    ) -> Option<(FindWindow, bool)> {
        let end_column = |row: usize| {
            if row + 1 == rows.end {
                last_column
            } else {
                None
            }
        };
        let mut window = FindWindow {
            frame: self.frame.clone(),
            text: String::new(),
            rows: Vec::new(),
        };
        let historical_end = rows.end.min(self.history_rows);
        let mut row = rows.start;
        while row < historical_end {
            if expired() || window.text.len() == byte_limit {
                return Some((window, false));
            }
            let end = (row + 128).min(historical_end);
            let mut next_check = row + 16;
            let complete = self
                .terminal
                .visit_projected_history_text_rows(self.layout?, row, end - row, |source| {
                    let column = if row == rows.start { first_column } else { 0 };
                    if expired()
                        || !window.push_row(row, source, column, end_column(row), byte_limit)
                    {
                        return false;
                    }
                    row += 1;
                    // Keep expiry and exact-byte-limit checks at the previous
                    // page boundaries while borrowing the reader longer.
                    if row == next_check && row < end {
                        next_check += 16;
                        if expired() || window.text.len() == byte_limit {
                            return false;
                        }
                    }
                    true
                })
                .ok()?;
            if !complete {
                return Some((window, false));
            }
        }
        let gaps = self.cells.synthetic_wrap_gaps();
        for row in row..rows.end {
            let column = if row == rows.start { first_column } else { 0 };
            if expired() {
                return Some((window, false));
            }
            let source = RowSource::Live(self.cells, row - self.history_rows, gaps);
            let physical = source.row()?;
            let source = RowText {
                cells: &physical.cells,
                wrapped: physical.wrapped,
                clusters: source.clusters(),
                synthetic_gap: source.margin_gap(),
                synthetic_copy_suffix: source.synthetic_copy_suffix_start(),
            };
            if !window.push_row(row, source, column, end_column(row), byte_limit) {
                return Some((window, false));
            }
        }
        Some((window, true))
    }
}

#[cfg(test)]
#[test]
fn historical_find_identity_requires_the_same_retained_coordinates() {
    let owner = Rc::new(());
    let mut terminal = Terminal::new(2, 20).unwrap();
    terminal
        .feed(b"target\r\nother\r\ntarget\r\ngap\r\nend")
        .unwrap();
    let hits = |terminal: &Terminal, owner: &Rc<()>| {
        capture(
            terminal,
            Rc::downgrade(owner),
            FindRegion::Transcript,
            None,
            4096,
            &mut || false,
        )
        .unwrap()
        .windows
        .into_iter()
        .flat_map(|window| {
            window
                .text()
                .match_indices("target")
                .map(|(offset, text)| window.match_at(offset..offset + text.len()).unwrap())
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
    };
    let before = hits(&terminal, &owner);
    assert!(before[0].same_retained_occurrence(&before[0]));
    assert!(!before[1].same_retained_occurrence(&before[1]));
    terminal.feed(b"\r\nmore\r\noutput").unwrap();
    let after = hits(&terminal, &owner);
    assert!(before[0].same_retained_occurrence(&after[0]));
    assert!(!before[0].same_retained_occurrence(&after[1]));
    assert!(!before[0].same_retained_occurrence(&hits(&terminal, &Rc::new(()))[0]));
    terminal.set_history_row_limit(3);
    assert!(!before[0].same_retained_occurrence(&hits(&terminal, &owner)[0]));
}

#[cfg(test)]
#[test]
fn find_keeps_a_command_boundary_when_its_row_archives() {
    let mut terminal = Terminal::new(3, 12).unwrap();
    terminal.track_transcript_rows();
    terminal.feed(b"older word\r\npre: ").unwrap();
    let start = terminal.transcript_cursor().unwrap();
    terminal.feed(b"word-new\r\n1\r\n2\r\n3\r\n4").unwrap();
    let region = FindRegion::CommandOutput(start);
    let scan = capture(&terminal, Weak::new(), region, None, 4096, &mut || false).unwrap();
    assert!(!scan.incomplete);
    assert_eq!(scan.windows[0].text(), "word-new\n1\n2\n3\n4");
    let focus = scan.windows[0].match_at(0..8).unwrap();
    assert_eq!(focus.start, FindPoint { row: 1, offset: 5 });
    assert_eq!(focus.end, FindPoint { row: 2, offset: 1 });

    let limited = capture(&terminal, Weak::new(), region, None, 8, &mut || false).unwrap();
    assert!(limited.incomplete);
    terminal.set_history_row_limit(0);
    let evicted = capture(&terminal, Weak::new(), region, None, 4096, &mut || false).unwrap();
    assert!(evicted.incomplete);
    assert!(evicted.windows.is_empty());
}

#[cfg(test)]
#[test]
fn transcript_find_keeps_a_wrapped_match_across_the_viewport_boundary() {
    let mut terminal = Terminal::new(2, 5).unwrap();
    terminal
        .feed(b"head\r\nabcdefgh\r\nthird\r\nfourth\r\nfifth")
        .unwrap();
    let top =
        ScrollTarget::Source(jterm_engine::history_reflow::HistoryAnchor { row: 2, column: 0 });
    let scan = capture(
        &terminal,
        Weak::new(),
        FindRegion::Transcript,
        Some(top),
        4096,
        &mut || false,
    )
    .unwrap();
    assert!(!scan.incomplete);
    assert!(
        scan.windows[0].text().contains("abcdefgh"),
        "{:?}",
        scan.windows[0].text()
    );
    assert!(scan.windows[1].text().contains("head"));
    assert_eq!(
        scan.windows
            .iter()
            .map(|window| window.text().matches("abcdefgh").count())
            .sum::<usize>(),
        1
    );
}

#[cfg(test)]
#[test]
fn screen_find_omits_known_resize_padding_and_keeps_visual_offsets() {
    let mut terminal = Terminal::new(2, 5).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.feed("\x1b[?1049h中abc".as_bytes()).unwrap();
    terminal.resize(2, 10).unwrap();
    terminal.feed(b"de").unwrap();
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.synthetic_copy_suffix_start(0), Some(5));
    let snapshot = capture(
        &terminal,
        Weak::new(),
        FindRegion::Screen,
        None,
        4096,
        &mut || false,
    )
    .unwrap();
    let window = &snapshot.windows[0];
    assert!(window.text().starts_with("中abcde"));
    let prefix = window.match_at(0.."中abc".len()).unwrap();
    assert_eq!(prefix.start, FindPoint { row: 0, offset: 0 });
    assert_eq!(prefix.end, FindPoint { row: 0, offset: 4 });
    let joined = window.match_at(0.."中abcde".len()).unwrap();
    assert_eq!(joined.end, FindPoint { row: 1, offset: 2 });

    let mut mapper = window.match_mapper();
    let first = mapper.match_at(0.."中".len()).unwrap();
    assert_eq!(first.end, FindPoint { row: 0, offset: 1 });
    let seam = mapper.match_at("中".len().."中abc".len()).unwrap();
    assert_eq!(seam.end, FindPoint { row: 0, offset: 4 });
    let next = mapper.match_at("中abc".len().."中abcd".len()).unwrap();
    assert_eq!(next.start, FindPoint { row: 1, offset: 0 });
    assert_eq!(next.end, FindPoint { row: 1, offset: 1 });
    assert!(mapper.match_at(0..1).is_none());
    let earlier = mapper.match_at(0.."中abc".len()).unwrap();
    assert_eq!((earlier.start, earlier.end), (prefix.start, prefix.end));
}

#[cfg(test)]
#[test]
fn ordinary_find_rows_keep_written_and_painted_suffix_spaces() {
    let mut terminal = Terminal::new(2, 10).unwrap();
    terminal.track_printed_spaces();
    terminal
        .feed("界a \x1b[41m\x1b[X\x1b[0m\r\nx".as_bytes())
        .unwrap();
    let capture_with_limit = |limit| {
        capture(
            &terminal,
            Weak::new(),
            FindRegion::Screen,
            None,
            limit,
            &mut || false,
        )
        .unwrap()
    };

    let snapshot = capture_with_limit(8);
    assert!(!snapshot.incomplete);
    let window = &snapshot.windows[0];
    assert_eq!(window.text(), "界a  \nx");
    let spaces = window.match_at("界a".len().."界a  ".len()).unwrap();
    assert_eq!(spaces.start, FindPoint { row: 0, offset: 2 });
    assert_eq!(spaces.end, FindPoint { row: 0, offset: 4 });

    let limited = capture_with_limit(7);
    assert!(limited.incomplete);
    assert_eq!(limited.windows[0].text(), "界a  ");
}

#[cfg(test)]
#[test]
fn find_keeps_annotations_on_trailing_padding_cells() {
    let mut terminal = Terminal::new(2, 10).unwrap();
    terminal.enable_grapheme_clusters();
    terminal
        .feed("a  \u{301}\x1b[8G \u{308}\r\nz".as_bytes())
        .unwrap();
    let frame = terminal.frame().unwrap();
    assert!(frame.rows()[0].cells[2..]
        .iter()
        .all(jterm_engine::TerminalCell::is_reflow_trimmable_blank));
    assert_eq!(
        frame.row_clusters(0).collect::<Vec<_>>(),
        [(2, " \u{301}"), (7, " \u{308}")]
    );

    let snapshot = capture(
        &terminal,
        Weak::new(),
        FindRegion::Screen,
        None,
        4096,
        &mut || false,
    )
    .unwrap();
    let window = &snapshot.windows[0];
    let first = "a  \u{301}     ";
    assert_eq!(window.text(), format!("{first}\u{308}\nz"));
    let hit = window
        .match_at(first.len()..first.len() + '\u{308}'.len_utf8())
        .unwrap();
    assert_eq!(hit.start, FindPoint { row: 0, offset: 9 });
    assert_eq!(hit.end, FindPoint { row: 0, offset: 10 });
}

#[cfg(test)]
#[test]
fn transcript_find_keeps_the_history_expiry_checkpoints() {
    let mut terminal = Terminal::new(2, 10).unwrap();
    terminal.feed("x\r\n".repeat(160).as_bytes()).unwrap();
    let layout = terminal.history_layout().unwrap();
    assert!(layout.len() > 128);
    let oldest = ScrollTarget::Source(layout.anchor_at(0).unwrap());
    let mut polls = 0;
    let snapshot = capture(
        &terminal,
        Weak::new(),
        FindRegion::Transcript,
        Some(oldest),
        4096,
        &mut || {
            polls += 1;
            polls == 18
        },
    )
    .unwrap();
    assert!(snapshot.incomplete);
    assert_eq!(snapshot.windows[0].rows.len(), 16);
    assert_eq!(snapshot.windows[0].text(), ["x"; 16].join("\n"));
}

#[cfg(test)]
#[test]
fn find_match_mapper_keeps_utf8_offsets_across_cached_rows() {
    let mut terminal = Terminal::new(2, 12).unwrap();
    terminal.feed("abé中cd\r\nx".as_bytes()).unwrap();
    let snapshot = capture(
        &terminal,
        Weak::new(),
        FindRegion::Screen,
        None,
        4096,
        &mut || false,
    )
    .unwrap();
    let window = &snapshot.windows[0];
    assert_eq!(window.text(), "abé中cd\nx");

    let mut mapper = window.match_mapper();
    let first = mapper.match_at(1..4).unwrap();
    assert_eq!(first.start, FindPoint { row: 0, offset: 1 });
    assert_eq!(first.end, FindPoint { row: 0, offset: 3 });
    assert!(mapper.match_at(3..7).is_none());
    let next = mapper.match_at(4..8).unwrap();
    assert_eq!(next.start, FindPoint { row: 0, offset: 3 });
    assert_eq!(next.end, FindPoint { row: 0, offset: 5 });
    let continued = mapper.match_at(8..11).unwrap();
    assert_eq!(continued.start, FindPoint { row: 0, offset: 5 });
    assert_eq!(continued.end, FindPoint { row: 1, offset: 1 });
    let earlier = mapper.match_at(2..4).unwrap();
    assert_eq!(earlier.start, FindPoint { row: 0, offset: 2 });
    assert_eq!(earlier.end, FindPoint { row: 0, offset: 3 });
}

#[cfg(test)]
#[test]
fn zone_match_never_crosses_boundaries_even_on_a_shared_row() {
    let mut terminal = Terminal::new(4, 80).unwrap();
    terminal.track_transcript_rows();
    terminal.enable_grapheme_clusters();
    terminal.set_history_row_limit(5000);
    terminal.feed("needle> ".as_bytes()).unwrap();
    let input = terminal.transcript_cursor().unwrap();
    terminal.feed("echo 项目 needle".as_bytes()).unwrap();
    let output = terminal.transcript_cursor().unwrap();
    terminal.feed("我 e\u{301} needle".as_bytes()).unwrap();
    let end = terminal.transcript_cursor().unwrap();
    terminal.feed("needle> 后续 e\u{301}".as_bytes()).unwrap();
    let field = |terminal: &Terminal, start, end| {
        let span = FindRegion::CommandSpan { start, end };
        let snapshot = capture(terminal, Weak::new(), span, None, 4096, &mut || false).unwrap();
        assert!(!snapshot.incomplete);
        assert_eq!(snapshot.windows.len(), 1);
        snapshot.windows.into_iter().next().unwrap()
    };
    for pass in 0..2 {
        let command = field(&terminal, input, output);
        let text = field(&terminal, output, end);
        assert_eq!(command.text(), "echo 项目 needle");
        assert_eq!(text.text(), "我 e\u{301} needle");
        let start = text.text().find("needle").unwrap();
        let hit = text.match_at(start..start + 6).unwrap();
        if pass == 0 {
            assert_eq!(
                hit.start,
                FindPoint {
                    row: 0,
                    offset: "needle> echo 项目 needle我 e\u{301} ".chars().count() as i32
                }
            );
            assert_eq!(hit.end.offset, hit.start.offset + 6);
            terminal.feed(b"\r\n1\r\n2\r\n3\r\n4\r\n5").unwrap();
            terminal.resize(4, 13).unwrap();
        }
    }
}

#[cfg(test)]
#[test]
fn zone_match_keeps_the_selected_repeat_across_history_and_live_text() {
    let mut terminal = Terminal::new(5, 14).unwrap();
    terminal.track_transcript_rows();
    terminal.enable_grapheme_clusters();
    terminal.set_history_row_limit(5000);
    terminal.feed(b"needle> cmd\r\n").unwrap();
    let start = terminal.transcript_cursor().unwrap();
    let line = "needle 项目 e\u{301} and needle";
    for _ in 0..850 {
        terminal.feed(line.as_bytes()).unwrap();
        terminal.feed(b"\r\n").unwrap();
    }
    let end = terminal.transcript_cursor().unwrap();
    terminal.feed(b"needle> ").unwrap();
    let span = FindRegion::CommandSpan { start, end };
    let snapshot = capture(&terminal, Weak::new(), span, None, 64 * 1024, &mut || false).unwrap();
    assert!(!snapshot.incomplete);
    let text = &snapshot.windows[0];
    assert_eq!(text.text(), vec![line; 850].join("\n"));
    let byte = (line.len() + 1) * 499;
    let hit = text.match_at(byte..byte + 6).unwrap();
    assert_eq!(
        hit.start,
        FindPoint {
            row: 999,
            offset: 0
        }
    );
    assert_eq!(
        hit.end,
        FindPoint {
            row: 999,
            offset: 6
        }
    );
    assert!(
        capture(&terminal, Weak::new(), span, None, 100, &mut || false)
            .unwrap()
            .incomplete
    );
    assert!(
        capture(&terminal, Weak::new(), span, None, 64 * 1024, &mut || true)
            .is_none_or(|snapshot| snapshot.incomplete)
    );
    terminal.set_history_row_limit(0);
    assert!(capture(&terminal, Weak::new(), span, None, 64 * 1024, &mut || false).is_none());
}

#[cfg(test)]
#[test]
fn zone_match_rejects_empty_reversed_and_excessive_spans() {
    let mut terminal = Terminal::new(3, 10).unwrap();
    terminal.set_history_row_limit(5000);
    terminal.track_transcript_rows();
    let start = terminal.transcript_cursor().unwrap();
    terminal.feed(&b"\r\n".repeat(4097)).unwrap();
    let end = terminal.transcript_cursor().unwrap();
    assert!(terminal.locate_transcript_source(start).is_some());
    for (start, end) in [(start, start), (end, start), (start, end)] {
        let span = FindRegion::CommandSpan { start, end };
        assert!(capture(&terminal, Weak::new(), span, None, 64 * 1024, &mut || false).is_none());
    }
}

#[cfg(test)]
#[test]
fn zone_match_never_splits_a_wide_cell_or_searches_the_alternate_screen() {
    let mut terminal = Terminal::new(4, 24).unwrap();
    terminal.track_transcript_rows();
    let start = terminal.transcript_cursor().unwrap();
    terminal.feed("项needle".as_bytes()).unwrap();
    let end = terminal.transcript_cursor().unwrap();
    terminal.feed(b"\r\x1b[C").unwrap();
    let middle = terminal.transcript_cursor().unwrap();
    for (start, end) in [(start, middle), (middle, end)] {
        let span = FindRegion::CommandSpan { start, end };
        assert!(
            capture(&terminal, Weak::new(), span, None, 512, &mut || false)
                .is_none_or(|snapshot| snapshot.incomplete)
        );
    }
    let span = FindRegion::CommandSpan { start, end };
    terminal.feed(b"\x1b[?1049hneedle").unwrap();
    assert!(capture(&terminal, Weak::new(), span, None, 512, &mut || false).is_none());
}
