//! Project link matches onto terminal text and resolve visible overlaps.

use jterm_engine::{TerminalCell, WrapMargin};
use std::collections::HashSet;
use std::ops::Range;

/// Convert an ordered run of UTF-8 byte offsets into Unicode scalar indices.
///
/// Use one cursor per regex pass over the same logical line. A frontend can
/// then map those indices to physical cells, including wide continuations.
/// Each byte of the input is visited at most once per pass.
#[derive(Clone, Debug)]
pub struct LinkColumns<'a> {
    line: &'a str,
    byte: usize,
    column: usize,
}

impl<'a> LinkColumns<'a> {
    pub fn new(line: &'a str) -> Self {
        Self {
            line,
            byte: 0,
            column: 0,
        }
    }

    /// Return the scalar index at `byte`. Backwards, out-of-bounds and
    /// partial UTF-8 offsets leave the cursor in place and return `None`.
    pub fn advance(&mut self, byte: usize) -> Option<usize> {
        let gap = self.line.get(self.byte..byte)?;
        self.column += gap.chars().count();
        self.byte = byte;
        Some(self.column)
    }

    /// Length of the prefix consumed by successful calls to [Self::advance].
    pub fn bytes_consumed(&self) -> usize {
        self.byte
    }
}

/// One physical fragment of a visible link, in zero-based screen coordinates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkSpan {
    pub line: usize,
    /// Half-open cell range, including any wide-character continuations.
    pub columns: Range<usize>,
    /// The first cell of a multi-fragment reference. Independent links use `None`.
    pub group: Option<(usize, usize)>,
}

/// One logical line for bare URL, IP address and file detection.
///
/// The scanner sees one Unicode scalar per lead cell. Only [Self::fragments]
/// translates the match back to physical coordinates.
#[derive(Default)]
pub struct LinkLine {
    text: String,
    columns: Vec<Range<usize>>,
    rows: Vec<(usize, Range<usize>)>,
    resized_seams: Vec<Range<usize>>,
}

impl LinkLine {
    pub fn text(&self) -> &str {
        &self.text
    }

    fn row_index(&self, column: usize) -> usize {
        self.rows.partition_point(|(_, range)| range.end <= column)
    }

    /// Omit a file match touching a token split by a resize, or crossing an
    /// uncertain boundary inside a projected row. Boundaries are sorted
    /// physical (row, column) pairs. The endpoints themselves are allowed.
    pub fn allows_file(&self, columns: &Range<usize>, boundaries: &[(usize, usize)]) -> bool {
        if columns.start >= columns.end || columns.end > self.columns.len() {
            return false;
        }
        let next = self
            .resized_seams
            .partition_point(|seam| seam.end <= columns.start);
        if self
            .resized_seams
            .get(next)
            .is_some_and(|seam| seam.start < columns.end)
        {
            return false;
        }
        if boundaries.is_empty() {
            return true;
        }
        let start = (
            self.rows[self.row_index(columns.start)].0,
            self.columns[columns.start].start,
        );
        let last = columns.end - 1;
        let end = (self.rows[self.row_index(last)].0, self.columns[last].end);
        let first = boundaries.partition_point(|point| *point <= start);
        boundaries.get(first).is_none_or(|point| *point >= end)
    }

    /// Physical fragments of a half-open scalar range within this line.
    /// Invalid or empty ranges produce no fragments.
    pub fn fragments(&self, columns: Range<usize>) -> impl Iterator<Item = LinkSpan> + '_ {
        let first = self.row_index(columns.start);
        let rows = &self.rows[first..];
        let valid = columns.start < columns.end && columns.end <= self.columns.len();
        let group = rows.first().and_then(|(row, range)| {
            (valid && columns.end > range.end).then(|| (*row, self.columns[columns.start].start))
        });
        rows.iter()
            .take_while(move |(_, range)| valid && range.start < columns.end)
            .filter_map(move |(line, range)| {
                let start = range.start.max(columns.start);
                let end = range.end.min(columns.end);
                (start < end).then(|| LinkSpan {
                    line: *line,
                    columns: self.columns[start].start..self.columns[end - 1].end,
                    group,
                })
            })
    }
}

/// Visit logical lines containing a slash or dot, reusing one line buffer.
/// Returns whether any such marker occurred in the viewport. An absent marker
/// also rules out delimited paths and URLs. OSC 8 metadata is independent.
///
/// Supply the validated wrap margins of the displayed rows. Missing or
/// mismatched wrap flags keep physical rows separate. Only unquoted
/// detection uses these lines. Quoted destinations need the original cells.
pub fn visit_link_lines<'a>(
    row_count: usize,
    row_at: impl Fn(usize) -> &'a [TerminalCell],
    soft_wraps: &[bool],
    margins: &[WrapMargin],
    mut visit: impl FnMut(&LinkLine),
) -> bool {
    let wraps_valid = soft_wraps.len() == row_count;
    let margins = if wraps_valid && margins.len() == row_count {
        margins
    } else {
        &[]
    };
    let mut line = LinkLine::default();
    let mut first = 0;
    let mut found = false;
    for last in 0..row_count {
        if wraps_valid && soft_wraps.get(last) == Some(&true) && last + 1 < row_count {
            continue;
        }
        let rows = first..=last;
        first = last + 1;
        if !rows.clone().any(|row| {
            row_at(row)
                .iter()
                .any(|cell| matches!(cell.character, '/' | '.'))
        }) {
            continue;
        }
        found = true;
        for row in rows {
            let cells = row_at(row);
            let cells = match margins.get(row) {
                Some(WrapMargin::SyntheticGap) => &cells[..cells.len().saturating_sub(1)],
                Some(WrapMargin::Resized) => cells,
                // Only trim the end of the logical line. Blanks inside a
                // soft wrap can separate two different file names.
                _ if row == last => {
                    let len = cells
                        .iter()
                        .rposition(|cell| cell.character != ' ' || cell.flags.wide_continuation())
                        .map_or(0, |col| col + 1);
                    &cells[..len]
                }
                _ => cells,
            };
            let start = line.columns.len();
            for (col, cell) in cells.iter().enumerate() {
                if cell.flags.wide_continuation() {
                    if line.columns.len() > start {
                        line.columns.last_mut().unwrap().end = col + 1;
                    }
                    continue;
                }
                line.text.push(cell.character);
                line.columns.push(col..col + 1);
            }
            let end = line.columns.len();
            line.rows.push((row, start..end));
            if margins.get(row) == Some(&WrapMargin::Resized) {
                let after = if row < last { row_at(row + 1) } else { &[] };
                let (trailing, leading) = super::resized_file_token_lengths(cells, after);
                // Sorted by both endpoints: each side only reaches into
                // its adjacent physical row.
                line.resized_seams.push(end - trailing..end + leading);
            }
        }
        visit(&line);
        line.text.clear();
        line.columns.clear();
        line.rows.clear();
        line.resized_seams.clear();
    }
    found
}

/// Remove candidates overlapped by higher-priority spans and all other
/// fragments of the same reference. The surviving order stays unchanged.
///
/// Both lists may be out of order. For example, an OSC 8 link takes priority
/// over detected paths and a refused quoted reference can reserve its cells
/// without becoming clickable. Do not copy targets into the overlap index.
pub fn retain_uncovered_links<T>(
    candidates: &mut Vec<T>,
    authoritative: &[T],
    span: impl Fn(&T) -> LinkSpan,
) {
    if candidates.is_empty() || authoritative.is_empty() {
        return;
    }

    // For short lists a direct scan is faster than building and sorting the
    // index. Bound the direct work by a constant times the longer list.
    if candidates.len() < 48 || authoritative.len() < 24 {
        return retain_groups(candidates, &span, |candidate| {
            authoritative.iter().any(|other| {
                let other = span(other);
                other.line == candidate.line
                    && other.columns.start < candidate.columns.end
                    && candidate.columns.start < other.columns.end
            })
        });
    }

    let mut spans: Vec<_> = authoritative
        .iter()
        .map(|link| {
            let LinkSpan { line, columns, .. } = span(link);
            (line, columns.start, columns.end)
        })
        .collect();
    spans.sort_unstable();
    // A shorter, nested span must not hide an earlier wide span. Keep
    // each row's greatest end up to and including this start position.
    for i in 1..spans.len() {
        if spans[i].0 == spans[i - 1].0 {
            spans[i].2 = spans[i].2.max(spans[i - 1].2);
        }
    }

    retain_groups(candidates, span, |candidate| {
        let after = spans.partition_point(|&(row, start, _)| {
            (row, start) < (candidate.line, candidate.columns.end)
        });
        after > 0
            && spans[after - 1].0 == candidate.line
            && candidate.columns.start < spans[after - 1].2
    });
}

fn retain_groups<T>(
    candidates: &mut Vec<T>,
    span: impl Fn(&T) -> LinkSpan,
    overlaps: impl Fn(&LinkSpan) -> bool,
) {
    let mut covered = HashSet::new();
    candidates.retain(|candidate| {
        let fragment = span(candidate);
        if overlaps(&fragment) {
            covered.extend(fragment.group);
            return false;
        }
        true
    });
    if !covered.is_empty() {
        candidates.retain(|link| {
            span(link)
                .group
                .is_none_or(|group| !covered.contains(&group))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(text: &str) -> Vec<TerminalCell> {
        text.chars()
            .map(|character| TerminalCell {
                character,
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn marker_can_follow_wrap_and_wide_cells_keep_their_full_extent() {
        let mut rows = [
            cells("plain"),
            cells("src"),
            cells("/x "),
            cells("界 .rs   "),
            cells("a.md "),
        ];
        rows[3][0].flags.set_wide(true);
        rows[3][1].flags.set_wide_continuation(true);
        let mut margins = [WrapMargin::Unknown; 5];
        margins[2] = WrapMargin::SyntheticGap;
        let mut visited = Vec::new();
        assert!(visit_link_lines(
            rows.len(),
            |row| &rows[row],
            &[false, true, true, false, false],
            &margins,
            |line| {
                let columns = 0..line.text().chars().count();
                let fragments: Vec<_> = line.fragments(columns.clone()).collect();
                if visited.is_empty() {
                    assert!(line.allows_file(&columns, &[(1, 0), (3, 5)]));
                    assert!(!line.allows_file(&columns, &[(2, 0)]));
                    assert!(!line.allows_file(&columns, &[(3, 1)]));
                    assert!(line.fragments(1..1).next().is_none());
                    assert!(line.fragments(3..usize::MAX).next().is_none());
                    assert!(!line.allows_file(&(3..usize::MAX), &[]));
                }
                visited.push((line.text().to_owned(), fragments));
            },
        ));
        let mut wrapped = vec![span(1, 0..3), span(2, 0..2), span(3, 0..5)];
        for part in &mut wrapped {
            part.group = Some((1, 0));
        }
        assert_eq!(
            visited,
            [
                ("src/x界.rs".into(), wrapped),
                ("a.md".into(), vec![span(4, 0..4)])
            ]
        );
    }

    #[test]
    fn invalid_wrap_metadata_never_joins_rows_or_drops_a_cell() {
        let rows = [cells("a.b"), cells("x.y")];
        let mut lines = Vec::new();
        visit_link_lines(
            2,
            |row| &rows[row],
            &[true],
            &[WrapMargin::SyntheticGap; 2],
            |line| lines.push(line.text().to_owned()),
        );
        assert_eq!(lines, ["a.b", "x.y"]);
        let plain = cells("not a link (123)");
        assert!(!visit_link_lines(
            1,
            |_| &plain,
            &[],
            &[],
            |_| panic!("no marker")
        ));
    }

    #[test]
    fn resized_seams_only_block_touching_tokens_and_written_spaces_remain_separators() {
        let rows = [cells("a.md src  "), cells("main.rs  b.rs "), cells("c.js")];
        let mut calls = 0;
        visit_link_lines(
            3,
            |row| &rows[row],
            &[true, true, false],
            &[
                WrapMargin::Resized,
                WrapMargin::WrittenSpace,
                WrapMargin::Unknown,
            ],
            |line| {
                calls += 1;
                assert_eq!(line.text(), "a.md src  main.rs  b.rs c.js");
                assert!(line.allows_file(&(0..4), &[]));
                assert!(!line.allows_file(&(5..8), &[]));
                assert!(!line.allows_file(&(10..17), &[]));
                assert!(line.allows_file(&(19..23), &[]));
                assert!(line.allows_file(&(24..28), &[]));
            },
        );
        assert_eq!(calls, 1);
    }

    #[test]
    fn offsets_count_each_scalar_once_and_reject_invalid_steps_without_moving() {
        let text = "诊断 a\u{301}🚧 ./项目/file.rs";
        let mut offsets = LinkColumns::new(text);
        for (byte, _) in text.char_indices().chain([(text.len(), '\0')]) {
            let expected = Some(text[..byte].chars().count());
            assert_eq!(offsets.advance(byte), expected);
            assert_eq!(offsets.advance(byte), expected);
            if byte != 0 {
                assert_eq!(offsets.advance(0), None);
            }
            if !text.is_char_boundary(byte + 1) {
                assert_eq!(offsets.advance(byte + 1), None);
            }
            assert_eq!(offsets.advance(usize::MAX), None);
            assert_eq!(offsets.bytes_consumed(), byte);
        }
    }

    fn span(line: usize, columns: Range<usize>) -> LinkSpan {
        LinkSpan {
            line,
            columns,
            group: None,
        }
    }

    fn reference(candidates: &[LinkSpan], authoritative: &[LinkSpan]) -> Vec<LinkSpan> {
        let covered = |candidate: &LinkSpan| {
            authoritative.iter().any(|other| {
                other.line == candidate.line
                    && other.columns.start < candidate.columns.end
                    && candidate.columns.start < other.columns.end
            })
        };
        let groups: HashSet<_> = candidates
            .iter()
            .filter(|candidate| covered(candidate))
            .filter_map(|candidate| candidate.group)
            .collect();
        candidates
            .iter()
            .filter(|candidate| {
                !covered(candidate) && candidate.group.is_none_or(|group| !groups.contains(&group))
            })
            .cloned()
            .collect()
    }

    #[test]
    fn nested_and_duplicate_spans_cover_only_their_own_row_and_entire_group() {
        let mut first = span(3, 5..10);
        first.group = Some((3, 5));
        let mut last = span(4, 0..10);
        last.group = first.group;
        let mut candidates = vec![
            first,
            span(0, 0..5),
            span(1, 0..5),
            span(0, 12..13),
            last,
            span(0, 10..11),
            span(1, 11..12),
        ];
        let mut authoritative = vec![span(4, 9..12), span(0, 6..8), span(0, 5..12)];
        authoritative.extend(std::iter::repeat_n(span(0, 7..9), 30));
        candidates.extend(std::iter::repeat_n(span(0, 9..11), 48));
        retain_uncovered_links(&mut candidates, &authoritative, LinkSpan::clone);
        assert_eq!(
            candidates,
            [
                span(0, 0..5),
                span(1, 0..5),
                span(0, 12..13),
                span(1, 11..12)
            ]
        );
    }

    #[test]
    fn both_paths_match_pairwise_scan_including_wrapped_groups_and_limit_coordinates() {
        let mut seed = 0x5EED_u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 12) as usize
        };
        for count in [0, 1, 4, 23, 24, 47, 48, 127] {
            for other_count in [0, 1, 4, 23, 24, 47, 48, 127] {
                for _ in 0..12 {
                    let mut make = || {
                        let start = next() % 80;
                        let end = start + next() % 20 + 1;
                        let line = next() % 8;
                        let mut item = if next() % 5 == 0 {
                            span(usize::MAX, usize::MAX - end..usize::MAX - start)
                        } else {
                            span(line, start..end)
                        };
                        item.group = (next() % 3 == 0).then(|| (next() % 6, next() % 4));
                        item
                    };
                    let mut candidates: Vec<_> = (0..count).map(|_| make()).collect();
                    let other: Vec<_> = (0..other_count).map(|_| make()).collect();
                    let expected = reference(&candidates, &other);
                    retain_uncovered_links(&mut candidates, &other, LinkSpan::clone);
                    assert_eq!(candidates, expected);
                }
            }
        }
    }

    #[test]
    fn dense_disjoint_overlays_do_not_rescan_every_authoritative_link_per_candidate() {
        let mut candidates: Vec<_> = (0..4096).map(|i| span(i, 0..5)).collect();
        let other: Vec<_> = (0..4096).rev().map(|i| span(i, 5..6)).collect();
        let calls = std::cell::Cell::new(0);
        retain_uncovered_links(&mut candidates, &other, |link| {
            calls.set(calls.get() + 1);
            link.clone()
        });
        assert_eq!(candidates.len(), 4096);
        assert_eq!(calls.get(), other.len() + candidates.len());
    }
}
