//! Shared, bounded operations on matches in physical terminal rows.
//!
//! The frontend owns session, generation and row identity. Validate them
//! under the terminal lock before reading text. Screen coordinates alone
//! cannot identify a retained match after scrollback eviction or reflow.

use std::ops::Range;

pub const MAX_SEARCH_MATCHES: usize = 20_000;
pub const MATCH_NUMBER_DIGITS: usize = MAX_SEARCH_MATCHES.ilog10() as usize + 1;
pub const MAX_COPY_BYTES: usize = 1024 * 1024;

pub const STALE: &str = "Find result changed. Choose a current match to copy.";
pub const UNSAFE: &str = "Not copied. Text contains control or visual-spoofing characters.";
pub const PARTIAL: &str = "Only part of the terminal was searched. Copy a single row instead.";
pub const CAPPED: &str = "Match limit reached. Narrow the search to copy all results.";
pub const TOO_LARGE: &str = "Find results exceed 1 MiB. Narrow the search to copy them.";

/// A one-based index in the collected result set. Accept ASCII and
/// full-width decimal digits only. Editors should retain at least one
/// extra character so an oversized paste cannot become a valid index.
pub fn parse_match_number(draft: &str, count: usize) -> Option<usize> {
    let mut number = 0;
    for (index, ch) in draft.chars().enumerate() {
        if index >= MATCH_NUMBER_DIGITS {
            return None;
        }
        let digit = match ch {
            '0'..='9' => ch as usize - '0' as usize,
            '０'..='９' => ch as usize - '０' as usize,
            _ => return None,
        };
        number = number * 10 + digit;
    }
    (1..=count.min(MAX_SEARCH_MATCHES))
        .contains(&number)
        .then_some(number)
}

/// A source fragment per hit or per matching physical row. The frontend
/// rejects batch copies of partial or capped result sets before decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindCopy {
    Match,
    Line,
    Rows,
    Matches,
}

impl FindCopy {
    pub fn batch(self) -> bool {
        matches!(self, Self::Rows | Self::Matches)
    }

    /// Append a verified original fragment in navigation order. The
    /// certification callback must check every joiner and presentation
    /// selector against complete glyphs in this exact physical row.
    ///
    /// Stop on the first error and discard the whole buffer. The clipboard
    /// should only be changed after every requested fragment succeeds.
    pub fn append(
        self,
        output: &mut String,
        text: &str,
        certified: impl FnOnce() -> bool,
    ) -> Result<(), &'static str> {
        if text.is_empty() {
            return Err(STALE);
        }
        let separator = usize::from(!output.is_empty());
        if self.batch() && output.len() + separator + text.len() > MAX_COPY_BYTES {
            return Err(TOO_LARGE);
        }
        let mut annotated = false;
        for ch in text.chars() {
            if ch.is_control() || ch == '\u{fffd}' {
                return Err(UNSAFE);
            }
            if matches!(ch, '\u{200d}' | '\u{fe0e}' | '\u{fe0f}') {
                annotated = true;
            } else if !ch.is_ascii()
                && crate::review_input::is_terminal_visual_spoofing_character(ch)
            {
                return Err(UNSAFE);
            }
        }
        if annotated && !certified() {
            return Err(UNSAFE);
        }
        if separator != 0 {
            output.push('\n');
        }
        output.push_str(text);
        Ok(())
    }
}

/// Convert physical-row scalar boundaries to slices of the original text
/// without walking the entire prefix for every hit. Consecutive matches may
/// overlap, so reuse the previous start, never its end.
pub struct SourceCursor<'a> {
    text: &'a str,
    ascii: bool,
    scalar: usize,
    byte: usize,
}

impl<'a> SourceCursor<'a> {
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            ascii: text.is_ascii(),
            scalar: 0,
            byte: 0,
        }
    }

    /// Return a nonempty fragment. Starts must be in ascending order.
    pub fn fragment(&mut self, scalars: Range<usize>) -> Option<&'a str> {
        if scalars.is_empty() || scalars.start < self.scalar {
            return None;
        }
        let (start, end) = if self.ascii {
            (scalars.start, scalars.end)
        } else {
            let tail = self.text.get(self.byte..)?;
            let start = self.byte + tail.char_indices().nth(scalars.start - self.scalar)?.0;
            let (last, ch) = self.text[start..].char_indices().nth(scalars.len() - 1)?;
            (start, start + last + ch.len_utf8())
        };
        let fragment = self.text.get(start..end)?;
        self.scalar = scalars.start;
        self.byte = start;
        Some(fragment)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_numbers_are_bounded_and_one_based() {
        for bad in [
            "",
            "0",
            "＋1",
            "-1",
            "1.0",
            "000001",
            " 1",
            "1 ",
            "1\n2",
            "1\u{200b}2",
            "1\u{2066}2",
            "1️⃣",
            "①",
            "2０0０1",
        ] {
            assert_eq!(parse_match_number(bad, usize::MAX), None, "{bad:?}");
        }
        assert_eq!(parse_match_number("０1", 1), Some(1));
        assert_eq!(parse_match_number("１２", 11), None);
        assert_eq!(parse_match_number("１2", 12), Some(12));
        assert_eq!(parse_match_number("2０0０0", 20_000), Some(20_000));
        assert_eq!(parse_match_number("1", 0), None);
    }

    #[test]
    fn source_fragments_preserve_overlaps_and_reject_bad_bounds() {
        for text in ["aaaab", "编译e\u{301}👩🏽‍💻", "a１２3🌗éb"] {
            let count = text.chars().count();
            let mut cursor = SourceCursor::new(text);
            for start in 0..count {
                for end in (start + 1..=count).rev() {
                    let expected: String = text.chars().skip(start).take(end - start).collect();
                    assert_eq!(cursor.fragment(start..end), Some(expected.as_str()));
                }
                assert_eq!(cursor.fragment(start..count + 1), None);
            }
            assert_eq!(cursor.fragment(0..1), None);
            assert_eq!(cursor.fragment(count..count), None);
            assert_eq!(cursor.fragment(count..count + 1), None);
        }
    }

    #[test]
    fn copying_requires_certification_for_controls_inside_a_glyph() {
        let mut output = String::new();
        FindCopy::Rows
            .append(&mut output, "第一行", || unreachable!())
            .unwrap();
        for bad in [
            "\t", "\n", "\0", "\x1b", "\u{fffd}", "\u{fff9}", "\u{202e}", "\u{200b}",
        ] {
            assert_eq!(
                FindCopy::Rows.append(&mut output, bad, || true),
                Err(UNSAFE)
            );
            assert_eq!(output, "第一行");
        }
        assert_eq!(FindCopy::Rows.append(&mut output, "", || true), Err(STALE));
        for text in ["👩🏽‍💻", "❤\u{fe0f}", "⌚\u{fe0e}", "1\u{fe0f}\u{20e3}"] {
            assert_eq!(
                FindCopy::Matches.append(&mut output, text, || false),
                Err(UNSAFE)
            );
            FindCopy::Matches
                .append(&mut output, text, || true)
                .unwrap();
        }
        assert_eq!(output, "第一行\n👩🏽‍💻\n❤️\n⌚︎\n1️⃣");
    }

    #[test]
    fn joined_fragments_charge_utf8_bytes_and_exactly_one_line_break() {
        for part in [FindCopy::Rows, FindCopy::Matches] {
            let mut output = String::new();
            part.append(&mut output, &"a".repeat(MAX_COPY_BYTES - 4), || false)
                .unwrap();
            part.append(&mut output, "界", || false).unwrap();
            assert!(output.ends_with("a\n界"));
            assert_eq!(output.len(), MAX_COPY_BYTES);
            assert_eq!(part.append(&mut output, "b", || false), Err(TOO_LARGE));
            assert_eq!(output.len(), MAX_COPY_BYTES);
        }
    }
}
