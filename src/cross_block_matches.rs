//! Cross-block results are line based. Preserve the same match order when
//! mapping a palette row back into a completed document.

use super::prepared_search::{LinePattern, RepeatedLiteral};
use std::ops::Range;

const PREVIEW_CHARS: usize = 240;

/// Locate a zero-based LF within a chunk whose LF count is already known.
/// For dense logs even a 4 KiB chunk can contain thousands of rows. Bisect
/// using bulk counts until the target is near either edge, then visit at
/// most 16 individual delimiters. Only slice the string at the chosen LF.
fn line_break_in_chunk(mut bytes: &[u8], mut index: usize, mut count: usize) -> usize {
    const EDGE: usize = 16;
    let mut base = 0;
    loop {
        if index < EDGE {
            let mut breaks = memchr::memchr_iter(b'\n', bytes);
            return base + breaks.nth(index).expect("counted line break");
        }
        let from_end = count - index - 1;
        if from_end < EDGE {
            let mut breaks = memchr::memrchr_iter(b'\n', bytes);
            return base + breaks.nth(from_end).expect("counted line break");
        }
        let (left, right) = bytes.split_at(bytes.len() / 2);
        let left_count = memchr::memchr_iter(b'\n', left).count();
        if index < left_count {
            bytes = left;
            count = left_count;
        } else {
            bytes = right;
            base += left.len();
            index -= left_count;
            count -= left_count;
        }
    }
}

/// Resume at a logical line without walking every preceding row individually.
/// A few million short rows can otherwise spend an entire idle slice in skip().
pub fn lines_from(text: &str, start_line: usize) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0;
    if start_line != 0 {
        let mut remaining = start_line;
        // Count delimiters in bulk. Chunks may split CRLF or UTF-8, but the
        // final string slice starts only after an LF or at the end of text.
        for bytes in text.as_bytes().chunks(4096) {
            let count = memchr::memchr_iter(b'\n', bytes).count();
            if count >= remaining {
                offset += line_break_in_chunk(bytes, remaining - 1, count) + 1;
                break;
            }
            remaining -= count;
            offset += bytes.len();
        }
    }
    text[offset..]
        .lines()
        .enumerate()
        .map(move |(index, line)| (start_line + index, line))
}

fn is_word_character(character: char) -> bool {
    if character.is_ascii() {
        regex_syntax::is_word_byte(character as u8)
    } else {
        // Match the wrapped expression's \w plus non-decimal numbers.
        regex_syntax::is_word_character(character) || character.is_numeric()
    }
}

fn is_whole_word(line: &str, range: &Range<usize>) -> bool {
    !line[..range.start]
        .chars()
        .next_back()
        .is_some_and(is_word_character)
        && !line[range.end..]
            .chars()
            .next()
            .is_some_and(is_word_character)
}

/// Enumerate accepted byte ranges in scan order within one logical line.
pub fn line_matches<'a>(
    expression: &'a dyn LinePattern,
    line: &'a str,
    whole_word: bool,
) -> impl Iterator<Item = Range<usize>> + 'a {
    let mut fast = expression.fast().find_iter(line);
    let mut ascii: Option<AsciiMatches<'_>> = None;
    let mut unicode: Option<UnicodeMatches<'_>> = None;
    let mut numeric: Option<NumericMatches<'_>> = None;
    let mut last_end = None;
    std::iter::from_fn(move || loop {
        if !whole_word {
            return fast.next().map(|found| found.range());
        }
        if let Some(matches) = &mut ascii {
            return matches.next();
        }
        if let Some(matches) = &mut unicode {
            return matches.next();
        }
        if let Some(matches) = &mut numeric {
            return matches.next();
        }
        let range = fast.next()?.range();
        if is_whole_word(line, &range) {
            // Let the wrapped regex skip rows without a whole word. Only
            // switch to a literal matcher after a hit with text remaining.
            if last_end.is_none() && range.end < line.len() {
                match expression.repeated_literal(line) {
                    Some(RepeatedLiteral::Ascii { word, sensitive }) => {
                        ascii = Some(AsciiMatches {
                            line: line.as_bytes(),
                            word,
                            sensitive,
                            next: range.end,
                        });
                    }
                    Some(RepeatedLiteral::Unicode(regex)) => {
                        unicode = Some(UnicodeMatches {
                            regex,
                            line,
                            next: range.end,
                        });
                    }
                    None => {}
                }
            }
            last_end = Some(range.end);
            return Some(range);
        }

        // The fast search can choose a short alternative before a fraction
        // or skip a later start inside a rejected match. Switch only once per
        // line and start at this candidate, keeping the original anchor context.
        if let Some(regex) = expression.numeric() {
            numeric = Some(NumericMatches {
                regex,
                line,
                locations: regex.capture_locations(),
                next: range.start,
                last_end,
            });
        }
    })
}

struct UnicodeMatches<'a> {
    regex: &'a regex::Regex,
    line: &'a str,
    next: usize,
}

impl Iterator for UnicodeMatches<'_> {
    type Item = Range<usize>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let found = self.regex.find_at(self.line, self.next)?;
            if is_whole_word(self.line, &found.range()) {
                self.next = found.end();
                return Some(found.range());
            }
            // A rejected path can contain another valid start. Advance by
            // one matched scalar, whose byte length may differ from the query.
            self.next = found.start() + found.as_str().chars().next()?.len_utf8();
        }
    }
}

struct AsciiMatches<'a> {
    line: &'a [u8],
    word: &'a [u8],
    sensitive: bool,
    next: usize,
}

impl Iterator for AsciiMatches<'_> {
    type Item = Range<usize>;

    fn next(&mut self) -> Option<Self::Item> {
        let first = self.word[0];
        let is_word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
        loop {
            let tail = &self.line[self.next..];
            let skip = if self.sensitive || !first.is_ascii_alphabetic() {
                memchr::memchr(first, tail)?
            } else {
                memchr::memchr2(first.to_ascii_lowercase(), first.to_ascii_uppercase(), tail)?
            };
            let start = self.next + skip;
            let end = start + self.word.len();
            let found = self.line.get(start..end)?;
            // Only accepted hits consume the entire word. A rejected
            // candidate can contain another valid start, e.g. xfoo.foo.foo.
            self.next = start + 1;
            if self.line[..start].last().is_some_and(is_word)
                || self.line.get(end).is_some_and(is_word)
            {
                continue;
            }
            let matches = if self.sensitive {
                found == self.word
            } else {
                found.eq_ignore_ascii_case(self.word)
            };
            if matches {
                self.next = end;
                return Some(start..end);
            }
        }
    }
}

struct NumericMatches<'a> {
    regex: &'a regex::Regex,
    line: &'a str,
    locations: regex::CaptureLocations,
    next: usize,
    last_end: Option<usize>,
}

impl Iterator for NumericMatches<'_> {
    type Item = Range<usize>;
    fn next(&mut self) -> Option<Self::Item> {
        while self.next <= self.line.len() {
            // Reuse one delimiter as left context, even between two hits.
            let from = self.next
                - self.line[..self.next]
                    .chars()
                    .next_back()
                    .map_or(0, char::len_utf8);
            self.regex
                .captures_read_at(&mut self.locations, self.line, from)?;
            let (a, b) = self.locations.get(1)?;
            let range = if a < self.next {
                // Only possible when replaying the first scalar re-matches
                // position zero via \A. Mask that anchor once for this line,
                // keeping the original first scalar as the left delimiter.
                debug_assert_eq!(from, 0);
                let guarded = format!("x{}", self.line);
                self.regex
                    .captures_read_at(&mut self.locations, &guarded, 1)?;
                let (a, b) = self.locations.get(1)?;
                a - 1..b - 1
            } else {
                a..b
            };
            self.next = range.end;
            if range.is_empty() {
                // Match regex::find_iter's UTF-8 advancement and suppression
                // of an empty match immediately following a non-empty one.
                self.next += self.line[range.end..]
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8);
                if self.last_end == Some(range.end) {
                    continue;
                }
            }
            self.last_end = Some(range.end);
            return Some(range);
        }
        None
    }
}

/// Rule out runs of short output lines with one search. Only a nonempty
/// literal without boundary assertions has the same matches across rows.
/// Use the compiled expression itself so Unicode case folding stays exact.
/// Offsets live only for this borrowed output and this budget slice.
pub struct OutputSearch<'a> {
    text: &'a str,
    expression: &'a dyn LinePattern,
    whole_word: bool,
    next_probe: usize,
    clear: Range<usize>,
}

impl<'a> OutputSearch<'a> {
    const WINDOW: usize = 4096;
    const MIN_BYTES: usize = 256;

    pub fn new(text: &'a str, expression: &'a dyn LinePattern, whole_word: bool) -> Self {
        let probe =
            text.len() >= Self::MIN_BYTES && !whole_word && expression.single_line_literal();
        Self {
            text,
            expression,
            whole_word,
            next_probe: if probe { 0 } else { usize::MAX },
            clear: 0..0,
        }
    }

    /// Scan a line from `lines_from` and count every accepted occurrence.
    /// Budget limits negative lookahead. The caller still charges this line.
    pub fn hit(&mut self, line: &str, budget: usize) -> Option<(String, usize)> {
        if self.known_empty(line, budget) {
            return None;
        }
        line_hit(self.expression, line, self.whole_word)
    }

    /// Return the first preview only. A one-result-per-record scan never
    /// needs to enumerate the remaining matches on a very long line.
    pub fn first_hit(&mut self, line: &str, budget: usize) -> Option<String> {
        if self.known_empty(line, budget) {
            return None;
        }
        let first = line_matches(self.expression, line, self.whole_word).next()?;
        Some(snippet(line, first))
    }

    fn known_empty(&mut self, line: &str, budget: usize) -> bool {
        if self.next_probe == usize::MAX {
            return false;
        }
        // Public callers can retry earlier rows or pass a copied line. Only
        // trust a negative result for a proven subslice inside this window.
        let Some(start) = line.as_ptr().addr().checked_sub(self.text.as_ptr().addr()) else {
            return false;
        };
        if start > self.text.len() || line.len() > self.text.len() - start {
            return false;
        }
        if start >= self.next_probe && line.len() < Self::MIN_BYTES && budget >= Self::MIN_BYTES {
            let size = (self.text.len() - start).min(Self::WINDOW).min(budget);
            if size < Self::MIN_BYTES {
                self.next_probe = usize::MAX;
            } else {
                let mut end = start + size;
                while !self.text.is_char_boundary(end) {
                    end -= 1;
                }
                let window = &self.text[start..end];
                if let Some(found) = self.expression.fast().find(window) {
                    self.clear = start..start + found.start();
                    // A nearby hit suggests dense output. Avoid probing
                    // again in this window and use the usual row scan.
                    self.next_probe = if found.start() < Self::MIN_BYTES {
                        end
                    } else {
                        start + found.end()
                    };
                } else {
                    self.clear = start..end;
                    self.next_probe = end;
                }
            }
        }
        // A hit may straddle the window edge. Skip only complete rows.
        start >= self.clear.start && start + line.len() <= self.clear.end
    }
}

/// One row per matching line, but the jump cursor counts every match.
pub fn line_hit(
    expression: &dyn LinePattern,
    line: &str,
    whole_word: bool,
) -> Option<(String, usize)> {
    let (first, count) = if whole_word {
        let mut matches = line_matches(expression, line, true);
        (matches.next()?, 1 + matches.count())
    } else {
        // Only the first hit needs a start offset. Let regex count the
        // remainder directly without recovering every match's full span.
        let mut matches = expression.fast().find_iter(line);
        (matches.next()?.range(), 1 + matches.count())
    };
    Some((snippet(line, first), count))
}

/// Keep the first match near the front of a long subtitle. Look behind the
/// byte offset by at most 24 characters, even for a multi-megabyte log line.
/// Build a bounded preview centered on the first accepted match.
pub fn snippet(line: &str, first: Range<usize>) -> String {
    if line.len() <= PREVIEW_CHARS || line.chars().nth(PREVIEW_CHARS).is_none() {
        return line.to_owned();
    }
    let context = 24.min(PREVIEW_CHARS - line[first.clone()].chars().take(PREVIEW_CHARS).count());
    let start = line[..first.start]
        .char_indices()
        .rev()
        .nth(context)
        .map_or(0, |(offset, ch)| offset + ch.len_utf8());
    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    let mut chars = line[start..].chars();
    out.extend(chars.by_ref().take(PREVIEW_CHARS));
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// Exact selected bytes and paint ranges in the displayed document.
pub struct Activation {
    pub selected: Range<usize>,
    pub highlights: Vec<Range<usize>>,
}

fn line_body(raw: &str) -> &str {
    raw.strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(raw)
}

/// A card's output filter keeps whole lines in order. A repeated line can
/// nevertheless have several plausible origins. Match rows greedily from
/// both ends: only use a row if its earliest and latest possible origins
/// both equal the requested source row. No line index or text copy is needed.
fn projected_range(source: &str, shown: &str, hit: Range<usize>) -> Option<Range<usize>> {
    let start = memchr::memrchr(b'\n', &source.as_bytes()[..hit.start]).map_or(0, |n| n + 1);
    let mut before = source[..start].lines();
    let mut after = source[start..].lines();
    let target = after.next()?;
    let mut visible = shown.split_inclusive('\n');
    let mut offset = 0;
    loop {
        let raw = visible.next()?;
        let line = line_body(raw);
        if !before.any(|candidate| candidate == line) {
            if line != target {
                return None;
            }
            break;
        }
        offset += raw.len();
    }
    for raw in visible.rev() {
        let line = line_body(raw);
        after.rfind(|&candidate| candidate == line)?;
    }
    if after.any(|candidate| candidate == target) {
        return None;
    }
    Some(offset + (hit.start - start)..offset + (hit.end - start))
}

/// Search rows count occurrences in retained output, even when a card has
/// since hidden matching rows. Paint only the displayed document, and never
/// reinterpret a retained ordinal as an ordinal in a different document.
pub fn output_activation(
    expression: &dyn LinePattern,
    retained: &str,
    shown: &str,
    whole_word: bool,
    occurrence: usize,
    paint_limit: usize,
) -> Option<Activation> {
    if retained == shown {
        return activation(expression, shown, whole_word, occurrence, paint_limit);
    }
    let source = activation(expression, retained, whole_word, occurrence, 0)?;
    let selected = projected_range(retained, shown, source.selected)?;
    let highlights = activation(expression, shown, whole_word, 0, paint_limit)?.highlights;
    Some(Activation {
        selected,
        highlights,
    })
}

/// Locate a zero-based occurrence. The paint limit does not cap navigation.
pub fn activation(
    expression: &dyn LinePattern,
    text: &str,
    whole_word: bool,
    occurrence: usize,
    paint_limit: usize,
) -> Option<Activation> {
    // Match str::lines(), keeping each original delimiter's byte length.
    // A document-wide regex could otherwise span two rows or interpret
    // absolute anchors differently from the line-by-line result scan.
    let mut offset = 0;
    let mut matches = text.split_inclusive('\n').flat_map(|raw| {
        let base = offset;
        offset += raw.len();
        line_matches(expression, line_body(raw), whole_word)
            .map(move |range| base + range.start..base + range.end)
    });
    // GTK can paint adjacent hits with one tag. Count the original matches
    // for both the paint budget and the jump, even inside a merged span.
    let mut highlights: Vec<Range<usize>> = Vec::new();
    let mut selected = None;
    for (ordinal, range) in matches.by_ref().take(paint_limit).enumerate() {
        if ordinal == occurrence {
            selected = Some(range.clone());
        }
        if let Some(last) = highlights.last_mut().filter(|last| last.end == range.start) {
            last.end = range.end;
        } else {
            highlights.push(range);
        }
    }
    if occurrence >= paint_limit {
        selected = matches.nth(occurrence - paint_limit);
    }
    Some(Activation {
        selected: selected?,
        highlights,
    })
}

#[cfg(test)]
mod search_tests {
    use super::*;

    #[test]
    fn output_probes_respect_the_remaining_bytes_and_utf8_boundaries() {
        use super::super::prepared_search::{PatternOptions, PreparedSearch};
        let mut prepared = PreparedSearch::default();
        let re = prepared
            .prepare("needle", PatternOptions::default(), 2 * 1024 * 1024)
            .unwrap();
        let output = format!("{}🙂needle\r\n{}", "a\n".repeat(127), "x\n".repeat(200));
        let mut search = OutputSearch::new(&output, re, false);
        let first = output.lines().next().unwrap();
        assert!(search.hit(first, 0).is_none());
        assert_eq!(search.clear.end, 0, "forced resume processes only one row");
        assert!(search.hit(first, 256).is_none());
        assert_eq!(search.clear.end, 254, "stop before the split emoji");
        for line in output.lines().skip(1) {
            assert_eq!(search.hit(line, 256), line_hit(re, line, false));
        }
    }

    #[test]
    fn copied_lines_and_retries_before_the_probe_window_are_searched() {
        use super::super::prepared_search::PreparedSearch;
        let mut prepared = PreparedSearch::default();
        let re = prepared
            .prepare("needle", Default::default(), 2 * 1024 * 1024)
            .unwrap();
        let text = format!("needle\n{}\nneedle needle", "log\n".repeat(2200));
        let mut search = OutputSearch::new(&text, re, false);
        let mut lines = text.lines();
        let first = lines.next().unwrap();
        assert!(search.hit(lines.next().unwrap(), 4096).is_none());
        assert_eq!(search.hit(first, 4096), Some(("needle".into(), 1)));
        let copied = first.to_owned();
        assert_eq!(search.first_hit(&copied, 4096).as_deref(), Some("needle"));
        assert_eq!(search.hit("needle", 4096), Some(("needle".into(), 1)));
        assert_eq!(
            search
                .first_hit(lines.next_back().unwrap(), 4096)
                .as_deref(),
            Some("needle needle")
        );
    }

    #[test]
    fn one_hit_per_record_uses_the_same_accepted_preview_without_counting() {
        use super::super::prepared_search::{PatternOptions, PreparedSearch};
        let text = format!(
            "{}needleX 𝟚needle needle{}\r\nnext",
            "x\n".repeat(400),
            " needle".repeat(2048)
        );
        for (regex, whole_word, query) in [
            (false, false, "needle"),
            (true, false, r"\AneedleX"),
            (false, true, "needle"),
            (true, true, r"n.e.dle"),
        ] {
            let mut prepared = PreparedSearch::default();
            let re = prepared
                .prepare(
                    query,
                    PatternOptions {
                        regex,
                        whole_word,
                        ..Default::default()
                    },
                    2 * 1024 * 1024,
                )
                .unwrap();
            let mut search = OutputSearch::new(&text, re, whole_word);
            for line in text.lines() {
                assert_eq!(
                    search.first_hit(line, 4096),
                    line_hit(re, line, whole_word).map(|(preview, _)| preview),
                );
            }
        }
    }

    #[test]
    fn short_negative_rows_share_one_regex_search_per_window() {
        use std::cell::Cell;
        struct CountingLiteral(regex::Regex, Cell<usize>);
        impl LinePattern for CountingLiteral {
            fn fast(&self) -> &regex::Regex {
                self.1.set(self.1.get() + 1);
                &self.0
            }

            fn single_line_literal(&self) -> bool {
                true
            }
        }
        let re = CountingLiteral(regex::Regex::new("needle").unwrap(), Cell::new(0));
        let text = "log\n".repeat(OutputSearch::WINDOW);
        let mut search = OutputSearch::new(&text, &re, false);
        for line in text.lines() {
            assert!(search.hit(line, usize::MAX).is_none());
        }
        assert_eq!(re.1.get(), 4);
    }

    #[test]
    fn long_preview_tracks_the_first_accepted_match_and_counts_duplicates() {
        let line = format!(
            "{}超测试 (测试) 测试 {}",
            "🙂界".repeat(4096),
            "x".repeat(300)
        );
        let re = regex::Regex::new("测试").unwrap();
        let (text, count) = line_hit(&re, &line, true).unwrap();
        assert_eq!(count, 2);
        assert!(text.starts_with('…') && text.ends_with('…'));
        assert!(text.contains("(测试) 测试"));
        assert_eq!(text.chars().count(), PREVIEW_CHARS + 2);
        assert_eq!(line_hit(&re, "超测试", true), None);
    }

    #[test]
    fn tail_and_oversized_matches_keep_the_start_of_the_hit() {
        let re = regex::Regex::new("界+").unwrap();
        let (tail, _) = line_hit(&re, &format!("{}界", "a".repeat(500)), false).unwrap();
        assert!(tail.starts_with('…') && tail.ends_with('界'));
        let (wide, _) = line_hit(&re, &format!("prefix{}", "界".repeat(500)), false).unwrap();
        assert_eq!(wide, format!("…{}…", "界".repeat(PREVIEW_CHARS)));
        assert_eq!(line_hit(&re, "🙂界", false), Some(("🙂界".into(), 1)));
    }

    #[test]
    fn document_activation_keeps_line_anchors_crlf_and_utf8_offsets() {
        let re = regex::Regex::new(r"\A界|a\s+b").unwrap();
        let text = "a\nb\r\n界 a b\n界";
        let hit = activation(&re, text, false, 2, 10).unwrap();
        assert_eq!(hit.highlights, vec![5..8, 9..12, 13..16]);
        assert_eq!(hit.selected, 13..16);
        assert!(activation(&re, text, false, 3, 10).is_none());
    }

    #[test]
    fn filtered_output_maps_retained_occurrences_and_paints_visible_rows() {
        let re = regex::Regex::new("界").unwrap();
        let source = "隐界界\r\n甲界\r\n\n乙🙂界界\r\n丙界";
        let shown = "甲界\n\n乙🙂界界";
        let jump = |n| output_activation(&re, source, shown, false, n, 2);
        for n in [0, 1, 5, 6] {
            assert!(jump(n).is_none(), "unexpected hit for {n}");
        }
        for (n, expected) in [(2, 3..6), (3, 15..18), (4, 18..21)] {
            let hit = jump(n).unwrap();
            assert_eq!(hit.selected, expected);
            assert_eq!(hit.highlights, vec![3..6, 15..18]);
        }
    }

    #[test]
    fn projected_output_requires_an_unambiguous_complete_line_in_order() {
        let re = regex::Regex::new(r"^hit$").unwrap();
        let source = "hit\nstart\nhit\nend\nhit";
        let jump = |shown, n| output_activation(&re, source, shown, false, n, 0);
        for n in 0..3 {
            assert!(jump("hit", n).is_none());
            assert!(jump("end\nhit\nstart", n).is_none());
            assert!(jump("start\nhit\nnew", n).is_none());
        }
        let shown = "start\nhit\nend";
        assert!(jump(shown, 0).is_none() && jump(shown, 2).is_none());
        let middle = jump(shown, 1).unwrap();
        assert_eq!(middle.selected, 6..9);
        assert!(middle.highlights.is_empty());
        assert_eq!(jump(source, 2).unwrap().selected, 18..21);
        // Ambiguity belongs to the duplicate row, not the entire card.
        let re = regex::Regex::new(r"hit|end").unwrap();
        let jump = |n| output_activation(&re, "hit\nhit\nend", "hit\nend", false, n, 2);
        assert!(jump(0).is_none() && jump(1).is_none());
        assert_eq!(jump(2).unwrap().selected, 4..7);
    }

    #[test]
    fn output_projection_preserves_empty_lines_and_rejects_partial_rows() {
        let empty = regex::Regex::new(r"^$").unwrap();
        let hit = output_activation(&empty, "old\r\n\r\nlast", "\nlast", false, 0, 1).unwrap();
        assert_eq!(hit.selected, 0..0);
        let re = regex::Regex::new("tag").unwrap();
        assert!(output_activation(&re, "original tag", "tag", false, 0, 1).is_none());
    }

    #[test]
    fn empty_lines_and_terminal_newlines_follow_the_scanners_line_boundaries() {
        let re = regex::Regex::new("^$").unwrap();
        let text = "\r\n界\n\n";
        let hit = activation(&re, text, false, 1, 3).unwrap();
        assert_eq!(hit.highlights, vec![0..0, 6..6]);
        assert_eq!(hit.selected, 6..6);
        assert!(activation(&re, text, false, 2, 3).is_none());
        assert!(activation(&re, "", false, 0, 3).is_none());
    }

    #[test]
    fn paint_cap_does_not_change_the_jump_ordinal_or_whole_word_filter() {
        let re = regex::Regex::new("ab").unwrap();
        let text = "abc ab ab\n界ab (ab)\n";
        let hit = activation(&re, text, true, 2, 1).unwrap();
        assert_eq!(hit.highlights, vec![4..6]);
        assert_eq!(hit.selected, 17..19);
        assert_eq!(&text[hit.selected], "ab");
    }
}
