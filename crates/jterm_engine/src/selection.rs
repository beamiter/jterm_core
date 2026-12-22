//! Inclusive physical-row selection copying for native profiles.
//!
//! Hosts supply their authoritative history/grid rows. This keeps their row
//! decoding, projection admission and link replacement outside the byte rules.
use crate::{
    grid::StyleFlags,
    native_rich_text::{CopyError, NativeRichRow},
    TerminalCell,
};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoftWrapSpaces {
    Preserve,
    /// Trim only ASCII spaces at the end of intermediate soft-wrapped rows
    /// in a linear selection. Rectangles retain every selected space.
    Trim,
}

/// An inclusive native selection, limited to the rows currently available.
pub struct SelectionRange {
    first: (usize, usize),
    last: (usize, usize),
    row_end: usize,
    rectangular: bool,
}

impl SelectionRange {
    pub fn new(
        anchor: (usize, usize),
        active: (usize, usize),
        total_rows: usize,
        rectangular: bool,
    ) -> Self {
        let (first, last) = if anchor <= active {
            (anchor, active)
        } else {
            (active, anchor)
        };
        Self {
            first,
            last,
            row_end: last.0.saturating_add(1).min(total_rows),
            rectangular,
        }
    }

    fn rows(&self) -> Range<usize> {
        self.first.0..self.row_end
    }

    fn columns_at(&self, row: usize, right_edge: usize) -> (usize, usize) {
        if self.rectangular {
            (self.first.1.min(self.last.1), self.first.1.max(self.last.1))
        } else {
            (
                if row == self.first.0 { self.first.1 } else { 0 },
                if row == self.last.0 {
                    self.last.1
                } else {
                    right_edge
                },
            )
        }
    }

    /// Copy selected physical rows with their original grapheme bytes. The
    /// current width bounds intermediate linear rows, while each supplied row
    /// bounds the endpoints and rectangles to its own retained width.
    pub fn copy_native_rich<'a>(
        &self,
        columns: usize,
        spaces: SoftWrapSpaces,
        max_bytes: usize,
        mut row_at: impl FnMut(usize) -> Result<NativeRichRow<'a>, CopyError>,
    ) -> Result<String, CopyError> {
        let mut text = String::new();
        for row in self.rows() {
            let view = row_at(row)?;
            let (left, right) = self.columns_at(row, columns.saturating_sub(1));
            let text_start = text.len();
            view.append_columns(left..right.saturating_add(1), &mut text, max_bytes)?;
            // An endpoint past available storage still places these rows
            // before the requested end. Keep their original seam behavior.
            if row < self.last.0 {
                if self.rectangular || !view.wrapped() {
                    if text.len() == max_bytes {
                        return Err(CopyError::ByteBudget);
                    }
                    text.push('\n');
                } else if spaces == SoftWrapSpaces::Trim {
                    trim_soft_wrap_spaces(&mut text, text_start);
                }
            }
        }
        Ok(text)
    }
}

fn trim_soft_wrap_spaces(text: &mut String, row_start: usize) {
    let retained = text[row_start..].trim_end_matches(' ').len();
    text.truncate(row_start + retained);
}

/// Expand inclusive endpoints against the row or projection that supplied
/// the selected cells. Reject a leading continuation without its wide head.
pub fn wide_atomic_selection_columns(
    mut left: usize,
    mut right: usize,
    mut flags_at: impl FnMut(usize) -> Option<StyleFlags>,
) -> Option<(usize, usize)> {
    if left > right {
        return None;
    }
    if flags_at(left).is_some_and(|flags| flags.wide_continuation()) {
        let head = left.checked_sub(1)?;
        if !flags_at(head).is_some_and(|flags| flags.wide()) {
            return None;
        }
        left = head;
    }
    if flags_at(right).is_some_and(|flags| flags.wide()) {
        let tail = right.checked_add(1)?;
        if flags_at(tail).is_some_and(|flags| flags.wide_continuation()) {
            right = tail;
        }
    }
    Some((left, right))
}

/// Consume scalar rows in order. Endpoints remain inclusive when the width
/// of a retained row differs from the current grid.
pub struct SelectionCopy {
    range: SelectionRange,
    columns: usize,
    spaces: SoftWrapSpaces,
    text: String,
}

impl SelectionCopy {
    pub fn new(
        anchor: (usize, usize),
        active: (usize, usize),
        columns: usize,
        total_rows: usize,
        rectangular: bool,
        spaces: SoftWrapSpaces,
    ) -> Self {
        Self {
            range: SelectionRange::new(anchor, active, total_rows, rectangular),
            columns,
            spaces,
            text: String::new(),
        }
    }

    pub fn rows(&self) -> Range<usize> {
        self.range.rows()
    }

    /// Append one selected row from the host, without acquiring or mutating
    /// its storage. Short/empty history rows retain their original clipping.
    pub fn push_row(&mut self, row: usize, cells: &[TerminalCell], wrapped: bool) {
        self.push_row_with_text(row, cells, wrapped, |_| None);
    }

    /// Optional original UTF-8 at selected heads; geometry/newlines retain the
    /// same scalar selection rules. Annotation lifetime is bounded by caller.
    pub fn push_row_with_text<'a>(
        &mut self,
        row: usize,
        cells: &[TerminalCell],
        wrapped: bool,
        text_at: impl FnMut(usize) -> Option<&'a str>,
    ) {
        let right_edge = self.columns.saturating_sub(1);
        let (start, end) = self.range.columns_at(row, right_edge);
        let text_start = self.text.len();
        self.append_cells_with_text(cells, start..end.min(right_edge).saturating_add(1), text_at);
        if self.spaces == SoftWrapSpaces::Trim
            && !self.range.rectangular
            && wrapped
            && row < self.range.row_end.saturating_sub(1)
        {
            trim_soft_wrap_spaces(&mut self.text, text_start);
        }
        if row < self.range.row_end.saturating_sub(1) && (self.range.rectangular || !wrapped) {
            self.text.push('\n');
        }
    }

    /// Copy a hard viewport row whose trailing erase boundary is known to
    /// the host. Positions are inclusive; the certified extent is exclusive.
    /// This opt-in is for linear copy only, not projected, history or block
    /// selection. The host must establish provenance; do not infer it from
    /// text characters or colors.
    ///
    /// If the selection enters the erased suffix from authored content, the
    /// suffix is clipped and a single hard break is retained, including on
    /// the terminal row of the selection. Other selections use legacy copy.
    pub fn push_certified_erased_hard_row_with_text<'a>(
        &mut self,
        row: usize,
        cells: &[TerminalCell],
        extent: usize,
        text_at: impl FnMut(usize) -> Option<&'a str>,
    ) {
        let right_edge = self.columns.saturating_sub(1);
        let (start, end) = self.range.columns_at(row, right_edge);
        let selected_right = end.min(right_edge);
        if self.range.rectangular
            || start >= extent
            || selected_right < extent
            || extent >= cells.len()
            || cells[extent].flags.wide_continuation()
        {
            self.push_row_with_text(row, cells, false, text_at);
            return;
        }
        self.append_cells_with_text(cells, start..extent, text_at);
        self.text.push('\n');
    }

    /// Append a rectangular row, including complete wide glyphs at its edges.
    /// The supplied row bounds expansion and provides the optional text heads.
    pub fn push_wide_rectangle_row_with_text<'a>(
        &mut self,
        row: usize,
        cells: &[TerminalCell],
        text_at: impl FnMut(usize) -> Option<&'a str>,
    ) -> Option<()> {
        debug_assert!(self.range.rectangular);
        let right_edge = self.columns.saturating_sub(1);
        let (left, right) = self.range.columns_at(row, right_edge);
        let right = right.min(right_edge).min(cells.len().saturating_sub(1));
        if left <= right && left < cells.len() {
            let (left, right) = wide_atomic_selection_columns(left, right, |column| {
                cells.get(column).map(|cell| cell.flags)
            })?;
            self.append_cells_with_text(cells, left..right.saturating_add(1), text_at);
        }
        if row < self.range.row_end.saturating_sub(1) {
            self.text.push('\n');
        }
        Some(())
    }

    fn append_cells_with_text<'a>(
        &mut self,
        cells: &[TerminalCell],
        columns: Range<usize>,
        mut text_at: impl FnMut(usize) -> Option<&'a str>,
    ) {
        for (column, cell) in cells
            .iter()
            .enumerate()
            .take(columns.end)
            .skip(columns.start)
        {
            if cell.flags.wide_continuation() {
                continue;
            }
            if let Some(text) = text_at(column) {
                self.text.push_str(text);
            } else {
                self.text.push(cell.character);
            }
        }
    }

    pub fn finish(self) -> String {
        self.text
    }
}

fn is_extended_token_separator(c: char) -> bool {
    matches!(
        c,
        '/' | '\\' | '.' | ':' | '-' | '~' | '?' | '&' | '=' | '#' | '%' | '+' | '@'
    )
}

/// Character admission for native URL/path token selection, including the
/// adapters that gather a logical token across soft-wrapped rows.
fn is_extended_token_char(c: char) -> bool {
    is_selection_word_char(c) || is_extended_token_separator(c)
}

/// Resolve either physical half of a wide glyph to its head. A detached
/// continuation has no selectable source character.
fn selection_head(line: &[TerminalCell], column: usize) -> Option<usize> {
    let cell = line.get(column)?;
    if cell.flags.wide_continuation() {
        let head = column.checked_sub(1)?;
        line[head].flags.wide().then_some(head)
    } else {
        Some(column)
    }
}

fn selection_tail(line: &[TerminalCell], head: usize) -> usize {
    if line[head].flags.wide()
        && line
            .get(head + 1)
            .is_some_and(|cell| cell.flags.wide_continuation())
    {
        head + 1
    } else {
        head
    }
}

trait WordRow {
    fn len(&self) -> usize;
    fn character(&self, column: usize) -> char;
    fn head(&self, column: usize) -> Option<usize>;
    fn tail(&self, head: usize) -> usize;
    fn continuation(&self, column: usize) -> bool;
}

impl WordRow for [TerminalCell] {
    fn len(&self) -> usize {
        self.len()
    }
    fn character(&self, column: usize) -> char {
        self[column].character
    }
    fn head(&self, column: usize) -> Option<usize> {
        selection_head(self, column)
    }
    fn tail(&self, head: usize) -> usize {
        selection_tail(self, head)
    }
    fn continuation(&self, column: usize) -> bool {
        self[column].flags.wide_continuation()
    }
}

impl WordRow for [char] {
    fn len(&self) -> usize {
        self.len()
    }
    fn character(&self, column: usize) -> char {
        self[column]
    }
    fn head(&self, column: usize) -> Option<usize> {
        (column < self.len()).then_some(column)
    }
    fn tail(&self, head: usize) -> usize {
        head
    }
    fn continuation(&self, _column: usize) -> bool {
        false
    }
}

// UTF-8 text views already have byte offsets. Traverse the original string
// directly, treating continuation bytes as the rest of the same character.
impl WordRow for str {
    fn len(&self) -> usize {
        self.len()
    }

    fn character(&self, column: usize) -> char {
        let first = self.head(column).expect("column inside word");
        self[first..].chars().next().expect("valid UTF-8 head")
    }

    fn head(&self, mut column: usize) -> Option<usize> {
        if column >= self.len() {
            return None;
        }
        while !self.is_char_boundary(column) {
            column -= 1;
        }
        Some(column)
    }

    fn tail(&self, head: usize) -> usize {
        head + self.character(head).len_utf8() - 1
    }

    fn continuation(&self, column: usize) -> bool {
        !self.is_char_boundary(column)
    }
}

fn is_selection_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || unicode_normalization::char::is_combining_mark(c)
}

fn matching_span<R: WordRow + ?Sized>(
    line: &R,
    head: usize,
    matches: impl Fn(char) -> bool,
) -> (usize, usize) {
    let mut left = head;
    while let Some(previous) = left.checked_sub(1).and_then(|col| line.head(col)) {
        if !matches(line.character(previous)) {
            break;
        }
        left = previous;
    }
    let mut right = head;
    while let Some(next) = line
        .tail(right)
        .checked_add(1)
        .filter(|col| *col < line.len())
    {
        // Do not traverse malformed orphan continuation cells.
        if line.continuation(next) || !matches(line.character(next)) {
            break;
        }
        right = next;
    }
    (left, line.tail(right))
}

/// Inclusive physical-cell span for a URL/path-like token. Both halves of a
/// wide glyph select the same span. Wrapping punctuation and sentence suffixes
/// stay outside, while query strings, dotfiles, flags and path locations retain
/// their internal punctuation. Hosts supply the logical row across soft wraps.
pub fn extended_token_span(line: &[TerminalCell], start_col: usize) -> Option<(usize, usize)> {
    extended_token_span_in(line, start_col)
}

fn extended_token_span_in<R: WordRow + ?Sized>(
    line: &R,
    start_col: usize,
) -> Option<(usize, usize)> {
    let head = line.head(start_col)?;
    if !is_extended_token_char(line.character(head)) {
        return None;
    }
    let (left, mut right) = matching_span(line, head, is_extended_token_char);
    // A bare Windows drive remains useful. Other trailing sentence marks do
    // not become part of a token merely because they are valid internally.
    let drive = right == left + 1
        && line.character(left).is_ascii_alphabetic()
        && line.character(right) == ':';
    if !drive {
        while right >= left && matches!(line.character(right), '.' | ':' | '?') {
            right = right.checked_sub(1)?;
        }
    }
    if start_col > right {
        return None;
    }
    let mut has_alnum = false;
    let mut has_separator = false;
    for column in left..=right {
        if !line.continuation(column) {
            has_alnum |= line.character(column).is_alphanumeric();
            has_separator |= is_extended_token_separator(line.character(column));
        }
    }
    (has_alnum && has_separator).then_some((left, right))
}

/// Inclusive physical-cell span for a double-click. Tokens get their complete
/// path/URL shape. Other text selects an alphanumeric/underscore run, Unicode
/// whitespace, or repeated copies of the clicked symbol. A neighboring wide
/// glyph is admitted only when its head belongs to the selected character class.
pub fn word_span(line: &[TerminalCell], column: usize) -> Option<(usize, usize)> {
    word_span_in(line, column)
}

/// Double-click range in UTF-8 bytes with an exclusive end. Accept only
/// character starts and keep the full grapheme at either edge of the word.
pub fn word_byte_range(text: &str, byte: usize) -> Option<Range<usize>> {
    use unicode_segmentation::UnicodeSegmentation;
    if !text.is_char_boundary(byte) {
        return None;
    }
    let (mut left, right) = word_span_in(text, byte)?;
    if text.is_ascii() {
        return Some(left..right + 1);
    }
    for (start, cluster) in text.grapheme_indices(true) {
        let end = start + cluster.len();
        if start <= left && left < end {
            left = start;
        }
        if right < end {
            return Some(left..end);
        }
    }
    None
}

/// The same double-click rules in Unicode scalar offsets for native text
/// widgets. Expand the final bounds to complete graphemes, preserving combining
/// accents, emoji modifiers, flags and zero-width-joiner sequences.
pub fn word_span_chars(line: &[char], column: usize) -> Option<(usize, usize)> {
    use unicode_segmentation::UnicodeSegmentation;
    let (mut left, mut right) = word_span_in(line, column)?;
    let text: String = line.iter().collect();
    let mut offset = 0;
    for grapheme in text.graphemes(true) {
        let end = offset + grapheme.chars().count();
        if offset <= left && left < end {
            left = offset;
        }
        if offset <= right && right < end {
            right = end - 1;
        }
        offset = end;
    }
    Some((left, right))
}

fn word_span_in<R: WordRow + ?Sized>(line: &R, column: usize) -> Option<(usize, usize)> {
    let head = line.head(column)?;
    if let Some(span) = extended_token_span_in(line, column) {
        return Some(span);
    }
    let clicked = line.character(head);
    let word = is_selection_word_char;
    let whitespace = |c: char| c.is_whitespace() || c == '\0';
    Some(matching_span(line, head, |c| {
        if word(clicked) {
            word(c)
        } else if whitespace(clicked) {
            whitespace(c)
        } else {
            c == clicked
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ScrollbackLine, TerminalGrid};

    fn cells(text: &str) -> Vec<TerminalCell> {
        text.chars()
            .map(|character| TerminalCell {
                character,
                ..TerminalCell::default()
            })
            .collect()
    }
    #[test]
    fn soft_spaces_are_profiled_and_hard_breaks_remain_literal() {
        for (spaces, expected) in [
            (SoftWrapSpaces::Preserve, "ab  cd  \nEFGH"),
            (SoftWrapSpaces::Trim, "abcd  \nEFGH"),
        ] {
            let mut copy = SelectionCopy::new((0, 0), (2, 3), 4, 3, false, spaces);
            copy.push_row(0, &cells("ab  "), true);
            copy.push_row(1, &cells("cd  "), false);
            copy.push_row(2, &cells("EFGH"), false);
            assert_eq!(copy.finish(), expected);
        }
    }
    #[test]
    fn certified_hard_row_clips_only_selected_erased_suffix() {
        let row = cells("A  B        ");
        for (end, expected) in [(3, "A  B"), (4, "A  B\n"), (8, "A  B\n"), (11, "A  B\n")] {
            let mut copy = SelectionCopy::new((0, 0), (0, end), 12, 1, false, SoftWrapSpaces::Preserve);
            copy.push_certified_erased_hard_row_with_text(0, &row, 4, |_| None);
            assert_eq!(copy.finish(), expected);
        }
        let mut copy = SelectionCopy::new((1, 0), (0, 0), 12, 2, false, SoftWrapSpaces::Preserve);
        copy.push_certified_erased_hard_row_with_text(0, &row, 4, |_| None);
        copy.push_row(1, &cells("I"), false);
        assert_eq!(copy.finish(), "A  B\nI");
    }

    #[test]
    fn certified_hard_row_preserves_rewritten_spaces_and_atomic_wide_heads() {
        let reused = cells("A  B        ");
        let mut copy = SelectionCopy::new((0, 0), (0, 8), 12, 1, false, SoftWrapSpaces::Preserve);
        copy.push_certified_erased_hard_row_with_text(0, &reused, 7, |_| None);
        assert_eq!(copy.finish(), "A  B   \n");

        let mut row = cells("A界          ");
        row[1].flags.set_wide(true);
        row[2].flags.set_wide_continuation(true);
        let mut copy = SelectionCopy::new((0, 0), (0, 8), 12, 1, false, SoftWrapSpaces::Preserve);
        copy.push_certified_erased_hard_row_with_text(0, &row, 3, |column| {
            (column == 1).then_some("界\u{fe00}")
        });
        assert_eq!(copy.finish(), "A界\u{fe00}\n");
    }

    #[test]
    fn certified_hard_row_does_not_change_nonintersecting_or_rectangular_selections() {
        let row = cells("A  B        ");
        let mut copy = SelectionCopy::new((0, 5), (0, 8), 12, 1, false, SoftWrapSpaces::Preserve);
        copy.push_certified_erased_hard_row_with_text(0, &row, 4, |_| None);
        assert_eq!(copy.finish(), "    ");
        let mut copy = SelectionCopy::new((0, 0), (0, 8), 12, 1, true, SoftWrapSpaces::Preserve);
        copy.push_certified_erased_hard_row_with_text(0, &row, 4, |_| None);
        assert_eq!(copy.finish(), "A  B     ");
    }

    #[test]
    fn reversed_rectangles_keep_spaces_and_separate_wrapped_rows() {
        let mut copy = SelectionCopy::new((2, 2), (0, 1), 4, 3, true, SoftWrapSpaces::Trim);
        copy.push_row(0, &cells("ab  "), true);
        copy.push_row(1, &cells("cd  "), false);
        copy.push_row(2, &cells("EFGH"), false);
        assert_eq!(copy.finish(), "b \nd \nFG");
    }
    #[test]
    fn wide_rectangle_clips_old_rows_and_only_visits_selected_heads() {
        let mut wide = cells("x界 y");
        wide[1].flags.set_wide(true);
        wide[2].flags.set_wide_continuation(true);
        let rows = [wide, cells("x"), cells(" ab")];
        let mut copied = SelectionCopy::new(
            (8, 2),
            (0, 2),
            4,
            rows.len(),
            true,
            SoftWrapSpaces::Preserve,
        );
        let mut visited = Vec::new();
        for row in copied.rows() {
            copied
                .push_wide_rectangle_row_with_text(row, &rows[row], |column| {
                    visited.push((row, column));
                    (row == 0).then_some("界\u{fe00}")
                })
                .unwrap();
        }
        assert_eq!(copied.finish(), "界\u{fe00}\n\nb");
        assert_eq!(visited, [(0, 1), (2, 2)]);

        let mut orphan = cells(" x");
        orphan[0].flags.set_wide_continuation(true);
        let mut copied = SelectionCopy::new((0, 0), (0, 0), 4, 1, true, SoftWrapSpaces::Preserve);
        assert_eq!(
            copied.push_wide_rectangle_row_with_text(0, &orphan, |_| panic!(
                "orphan has no selected head"
            )),
            None
        );
    }

    #[test]
    fn inclusive_ranges_clip_old_widths_without_selecting_continuation_text() {
        let mut row = cells("a界 z");
        row[1].flags.set_wide(true);
        row[2].flags.set_wide_continuation(true);
        let mut copy = SelectionCopy::new((0, 1), (0, 2), 4, 1, false, SoftWrapSpaces::Preserve);
        copy.push_row(0, &row, true);
        assert_eq!(copy.finish(), "界");
        let mut copy = SelectionCopy::new((0, 2), (0, 2), 4, 1, false, SoftWrapSpaces::Preserve);
        copy.push_row(0, &row, true);
        assert_eq!(copy.finish(), "");
        let mut copy = SelectionCopy::new((0, 0), (9, 3), 4, 2, false, SoftWrapSpaces::Preserve);
        assert_eq!(copy.rows(), 0..2);
        copy.push_row(0, &cells("abcdef"), true);
        copy.push_row(1, &[], false);
        assert_eq!(copy.finish(), "abcd");
        let empty = SelectionCopy::new((0, 0), (9, 3), 4, 0, false, SoftWrapSpaces::Preserve);
        assert!(empty.rows().is_empty());
        assert_eq!(empty.finish(), "");
        assert!(
            SelectionCopy::new((9, 0), (10, 0), 4, 2, false, SoftWrapSpaces::Trim)
                .rows()
                .is_empty()
        );
    }

    #[test]
    fn rich_copy_preserves_retained_endpoints_and_live_row_geometry() {
        let retained = ScrollbackLine::compress(&cells("a   XY"), true);
        let mut live = TerminalGrid::new(1, 4);
        live[0].copy_from_slice(&cells("Z界 x"));
        live[0][1].flags.set_wide(true);
        live[0][2].flags.set_wide_continuation(true);
        let row_at = |row| match row {
            0 => NativeRichRow::retained(&retained, 6),
            _ => NativeRichRow::live(&live, 0, 6),
        };

        let reversed = SelectionRange::new((1, 3), (0, 0), 2, false);
        assert_eq!(
            reversed.copy_native_rich(4, SoftWrapSpaces::Trim, 10, row_at),
            Ok("aZ界x".to_owned())
        );
        assert_eq!(
            reversed.copy_native_rich(4, SoftWrapSpaces::Preserve, 10, row_at),
            Ok("a   Z界x".to_owned())
        );
        assert_eq!(
            SelectionRange::new((0, 1), (0, 5), 2, false).copy_native_rich(
                4,
                SoftWrapSpaces::Trim,
                5,
                row_at
            ),
            Ok("   XY".to_owned())
        );
        assert_eq!(
            SelectionRange::new((1, 2), (1, 2), 2, false).copy_native_rich(
                4,
                SoftWrapSpaces::Trim,
                0,
                row_at
            ),
            Ok(String::new())
        );
    }

    #[test]
    fn rich_copy_checks_bytes_before_trim_and_keeps_requested_seams() {
        let retained = ScrollbackLine::compress(&cells("a   XY"), true);
        let hard = ScrollbackLine::compress(&cells("b   XY"), false);
        let row_at = |row| NativeRichRow::retained(if row == 0 { &retained } else { &hard }, 6);
        let clipped = SelectionRange::new((0, 0), (8, 0), 2, false);
        assert_eq!(
            clipped.copy_native_rich(4, SoftWrapSpaces::Trim, 5, row_at),
            Err(CopyError::ByteBudget)
        );
        assert_eq!(
            clipped.copy_native_rich(4, SoftWrapSpaces::Trim, 6, row_at),
            Ok("ab   \n".to_owned())
        );
        let wrapped_only = SelectionRange::new((0, 0), (8, 0), 1, false);
        assert_eq!(
            wrapped_only.copy_native_rich(4, SoftWrapSpaces::Trim, 3, row_at),
            Err(CopyError::ByteBudget)
        );
        assert_eq!(
            wrapped_only.copy_native_rich(4, SoftWrapSpaces::Trim, 4, row_at),
            Ok("a".to_owned())
        );

        let rectangle = SelectionRange::new((1, 5), (0, 4), 2, true);
        assert_eq!(
            rectangle.copy_native_rich(4, SoftWrapSpaces::Trim, 5, row_at),
            Ok("XY\nXY".to_owned())
        );
    }
}

#[cfg(test)]
mod token_tests {
    use super::*;

    fn cells(text: &str) -> Vec<TerminalCell> {
        text.chars()
            .map(|character| TerminalCell {
                character,
                ..TerminalCell::default()
            })
            .collect()
    }

    #[test]
    fn token_span_keeps_native_url_path_and_punctuation_rules() {
        for text in [
            "https://example.test/path",
            "/tmp/file.rs:42:7",
            r"C:\Users\name\file.txt",
            "目录/文件.rs",
        ] {
            let row = cells(text);
            for cursor in 0..row.len() {
                assert_eq!(
                    extended_token_span(&row, cursor),
                    Some((0, row.len() - 1)),
                    "{text:?} at {cursor}"
                );
            }
        }
        let row = cells("(foo/bar),");
        assert_eq!(extended_token_span(&row, 2), Some((1, 7)));
        for text in ["plain_word", "/", "--", "_."] {
            assert_eq!(extended_token_span(&cells(text), 0), None);
        }
        assert_eq!(extended_token_span(&[], 0), None);
    }

    #[test]
    fn token_span_uses_physical_wide_cells_and_rejects_outside_cursor() {
        let mut row = cells("界 /x");
        row[0].flags.set_wide(true);
        row[1].flags.set_wide_continuation(true);
        assert_eq!(extended_token_span(&row, 0), Some((0, 3)));
        assert_eq!(extended_token_span(&row, 1), Some((0, 3)));
        assert_eq!(extended_token_span(&row, row.len()), None);
        assert_eq!(extended_token_span(&row, usize::MAX), None);
    }

    fn physical_cells(text: &str) -> Vec<TerminalCell> {
        use unicode_width::UnicodeWidthChar;
        let mut row = Vec::new();
        for character in text.chars() {
            let mut cell = TerminalCell {
                character,
                ..TerminalCell::default()
            };
            if character.width() == Some(2) {
                cell.flags.set_wide(true);
                row.push(cell);
                let mut tail = TerminalCell::default();
                tail.flags.set_wide_continuation(true);
                row.push(tail);
            } else {
                row.push(cell);
            }
        }
        row
    }

    #[test]
    fn double_click_tokens_exclude_sentence_marks_and_keep_shell_punctuation() {
        for (source, token) in [
            (
                "(https://example.test/a?q=one&lang=zh#part).",
                "https://example.test/a?q=one&lang=zh#part",
            ),
            ("src/main.rs:42:7:", "src/main.rs:42:7"),
            ("/tmp/report.txt.", "/tmp/report.txt"),
            ("--color=auto", "--color=auto"),
            ("--output=", "--output="),
            (".gitignore", ".gitignore"),
            ("../src/", "../src/"),
            ("C:", "C:"),
            ("name@example.test,", "name@example.test"),
        ] {
            let row = physical_cells(source);
            let start = source.find(token).unwrap();
            let left = source[..start].chars().count();
            let right = left + token.chars().count() - 1;
            for column in left..=right {
                assert_eq!(
                    extended_token_span(&row, column),
                    Some((left, right)),
                    "{source:?} at {column}"
                );
                assert_eq!(
                    word_span(&row, column),
                    Some((left, right)),
                    "{source:?} at {column}"
                );
            }
        }
        let row = physical_cells("(src/main.rs:42),");
        assert_eq!(word_span(&row, 0), Some((0, 0)));
        assert_eq!(word_span(&row, 15), Some((15, 15)));
        assert_eq!(word_span(&row, 16), Some((16, 16)));
    }

    #[test]
    fn double_click_never_selects_half_of_a_neighboring_wide_glyph() {
        for (source, left, right) in [("😀abc/path🧪", 2, 9), ("😀abc🧪", 2, 4)] {
            let row = physical_cells(source);
            for column in left..=right {
                assert_eq!(
                    word_span(&row, column),
                    Some((left, right)),
                    "{source:?} at {column}"
                );
            }
            assert_eq!(word_span(&row, 0), Some((0, 1)));
            assert_eq!(word_span(&row, 1), Some((0, 1)));
            assert_eq!(word_span(&row, right + 1), Some((right + 1, right + 2)));
            assert_eq!(word_span(&row, right + 2), Some((right + 1, right + 2)));
        }
        let row = physical_cells("目录/文件.rs");
        for column in 0..row.len() {
            assert_eq!(word_span(&row, column), Some((0, row.len() - 1)));
        }
        let row = physical_cells("中文");
        for column in 0..row.len() {
            assert_eq!(word_span(&row, column), Some((0, row.len() - 1)));
        }
    }

    #[test]
    fn utf8_word_ranges_match_scalar_selection_at_every_boundary() {
        for text in [
            "z --flag=src/path.rs:42. test… 文档/进度.json...",
            "e\u{301}cho 🧑🏾‍💻 🇨🇳 👨‍👩‍👧‍👦",
            "C:\\temp\\a.txt https://例子.测试/路径?a=b#ok? ...",
            "👩🏽\u{200d}💻src/main.rs:42🧪\t\u{2003}中文。",
        ] {
            let chars: Vec<_> = text.chars().collect();
            for (col, (byte, ch)) in text.char_indices().enumerate() {
                let (lo, hi) = word_span_chars(&chars, col).unwrap();
                let expected = chars[lo..=hi].iter().collect::<String>();
                let span = word_byte_range(text, byte).unwrap();
                assert_eq!(&text[span], expected, "{text:?} at {byte}");
                for continuation in byte + 1..byte + ch.len_utf8() {
                    assert_eq!(word_byte_range(text, continuation), None);
                }
            }
            assert_eq!(word_byte_range(text, text.len()), None);
            assert_eq!(word_byte_range(text, usize::MAX), None);
        }
        assert_eq!(word_byte_range("", 0), None);
    }

    #[test]
    fn double_click_fallback_keeps_words_whitespace_and_punctuation_separate() {
        for (source, column, expected) in [
            ("plain_word", 4, (0, 9)),
            ("a \t\u{2003}b", 2, (1, 3)),
            ("foo),bar", 3, (3, 3)),
            ("foo),bar", 4, (4, 4)),
            ("..", 1, (0, 1)),
            ("/", 0, (0, 0)),
            ("--", 1, (0, 1)),
            ("foo...", 4, (3, 5)),
        ] {
            assert_eq!(
                word_span(&cells(source), column),
                Some(expected),
                "{source:?}"
            );
        }
        let mut orphan = cells(" ab");
        orphan[0].flags.set_wide_continuation(true);
        assert_eq!(word_span(&orphan, 0), None);
        assert_eq!(word_span(&orphan, 1), Some((1, 2)));
        assert_eq!(word_span(&[], 0), None);
        assert_eq!(word_span(&cells("a"), usize::MAX), None);
    }

    #[test]
    fn character_offsets_keep_the_same_tokens_and_complete_unicode_graphemes() {
        for (source, token) in [
            ("(src/main.rs:42),", "src/main.rs:42"),
            ("目录/文件.rs", "目录/文件.rs"),
            ("😀cafe\u{301}🧪", "cafe\u{301}"),
            ("x 👩\u{200d}💻 y", "👩\u{200d}💻"),
            ("x 👍🏽 y", "👍🏽"),
            ("x 🇨🇳 y", "🇨🇳"),
        ] {
            let row: Vec<char> = source.chars().collect();
            let left = source[..source.find(token).unwrap()].chars().count();
            let right = left + token.chars().count() - 1;
            for column in left..=right {
                assert_eq!(
                    word_span_chars(&row, column),
                    Some((left, right)),
                    "{source:?} at {column}"
                );
            }
        }
        assert_eq!(word_span_chars(&[], 0), None);
        assert_eq!(word_span_chars(&['x'], usize::MAX), None);
    }
}
