//! Shared fuzzy scoring for the project, command and workflow pickers.
use fuzzy_matcher::{
    skim::{SkimMatcherV2, SkimScoreConfig},
    FuzzyMatcher,
};

enum MatrixScoring {
    Single,
    Pair,
    Isolated,
    Shared,
}

pub(crate) struct PickerQuery<'a> {
    pattern: &'a str,
    case_sensitive: bool,
    matrix: MatrixScoring,
    last: char,
    columns: usize,
    matcher: SkimMatcherV2,
}

impl<'a> PickerQuery<'a> {
    /// Vim accepts either ASCII case even when the user types capitals.
    pub(crate) fn ignore_case(pattern: &'a str) -> Self {
        Self::new(pattern, false, 2048)
    }

    /// Workflow search bounds both matrix allocation and scoring work.
    pub(crate) fn smart_case(pattern: &'a str, cells: usize) -> Self {
        let case_sensitive = pattern.bytes().any(|b| b.is_ascii_uppercase());
        let columns = (cells / pattern.chars().count()).max(1);
        Self::new(pattern, case_sensitive, columns)
    }

    fn new(pattern: &'a str, case_sensitive: bool, columns: usize) -> Self {
        let mut chars = pattern.chars();
        let first = chars
            .next()
            .expect("pickers handle empty queries separately");
        let last = chars.next_back();
        let matrix = match last {
            None => MatrixScoring::Single,
            Some(_) if chars.as_str().is_empty() => MatrixScoring::Pair,
            // Skim 0.3.7 can retain a first-character bonus. It can affect
            // a consecutive match only if that character appears again
            // before the end of the pattern.
            Some(_) if chars.any(|ch| ch.eq_ignore_ascii_case(&first)) => MatrixScoring::Isolated,
            Some(_) => MatrixScoring::Shared,
        };
        Self {
            pattern,
            case_sensitive,
            matrix,
            last: last.unwrap_or(first),
            columns,
            matcher: matcher(case_sensitive).element_limit(2 * columns),
        }
    }

    fn find(&self, text: &str, ch: char) -> Option<usize> {
        if !self.case_sensitive && ch.is_ascii_alphabetic() {
            memchr::memchr2(
                ch.to_ascii_lowercase() as u8,
                ch.to_ascii_uppercase() as u8,
                text.as_bytes(),
            )
        } else {
            text.find(ch)
        }
    }

    pub(crate) fn score(&self, text: &str) -> Option<i64> {
        if self.pattern.len() > text.len() {
            return None;
        }
        // Reject obvious misses on borrowed UTF-8. Limit the probe so a
        // long pasted pattern does not require a second complete scan.
        let mut chars = self.pattern.chars();
        let first = chars.next()?;
        let start = self.find(text, first)?;
        let mut rest = &text[start + first.len_utf8()..];
        for ch in chars.take(7) {
            rest = &rest[self.find(rest, ch)? + ch.len_utf8()..];
        }

        // The original width, including the initial empty column, selects
        // Skim's linear fallback. Never switch scorers by trimming first.
        if text.len() >= self.columns && text.chars().count() >= self.columns {
            return self.matcher.fuzzy_match(text, self.pattern);
        }

        // Matrix scores have no leading gap penalty. Keep the character
        // immediately before the first possible match for the boundary
        // bonus and to preserve the special treatment of column one.
        let start = text[..start]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
        let text = &text[start..];
        let last = self.last;
        let end = if !self.case_sensitive && last.is_ascii_alphabetic() {
            memchr::memrchr2(
                last.to_ascii_lowercase() as u8,
                last.to_ascii_uppercase() as u8,
                text.as_bytes(),
            )
        } else {
            text.rfind(last)
        }?;
        let window = &text[..end + last.len_utf8()];
        match self.matrix {
            MatrixScoring::Single => short_score(window, first, None, self.case_sensitive),
            MatrixScoring::Pair => short_score(window, first, Some(last), self.case_sensitive),
            MatrixScoring::Isolated => {
                matcher(self.case_sensitive).fuzzy_match(window, self.pattern)
            }
            MatrixScoring::Shared => self.matcher.fuzzy_match(window, self.pattern),
        }
    }
}

fn matcher(case_sensitive: bool) -> SkimMatcherV2 {
    if case_sensitive {
        SkimMatcherV2::default().respect_case()
    } else {
        SkimMatcherV2::default().ignore_case()
    }
}

// With at most two pattern characters, Skim's matrix reduces to the
// score of a first hit at the previous column and the best earlier hit
// followed by a nonempty gap. Every eligible second hit finishes a path.
// Track both in scalar columns, including on UTF-8 and repeated letters.
fn short_score(text: &str, first: char, second: Option<char>, case_sensitive: bool) -> Option<i64> {
    let config = SkimScoreConfig::default();
    let reward = |ch: char, pattern: char| {
        if ch == pattern {
            Some(config.score_match)
        } else if !case_sensitive && ch.eq_ignore_ascii_case(&pattern) {
            Some(config.score_match + config.penalty_case_mismatch)
        } else {
            None
        }
    };
    let mut best = None;
    let mut adjacent = None;
    let mut gapped = None;
    let mut previous = None;
    for ch in text.chars() {
        // Skim 0.3.7 distinguishes hard separators, other ASCII
        // punctuation, and transitions into ASCII capitals.
        let bonus = || match previous {
            None => config.bonus_head * config.bonus_first_char_multiplier,
            Some('\0' | ' ' | '/' | '\\' | '|' | '(' | ')' | '[' | ']' | '{' | '}') => {
                config.bonus_head
            }
            Some(c) if c.is_ascii_punctuation() => config.bonus_break,
            Some(c) if !c.is_ascii_uppercase() && ch.is_ascii_uppercase() => config.bonus_camel,
            _ => 0,
        };
        let first_here = reward(ch, first).map(|points| points + config.gap_extension + bonus());
        if let Some(second) = second {
            if let Some(points) = reward(ch, second) {
                let consecutive =
                    adjacent.map(|score| score + bonus().max(config.bonus_consecutive));
                let separated = gapped.map(|score| score + bonus());
                best = best.max(consecutive.max(separated).map(|score| score + points));
            }
            gapped = gapped
                .max(adjacent.map(|score| score + config.gap_start))
                .map(|score| score + config.gap_extension);
            adjacent = first_here;
        } else {
            // No later column can beat a case-exact word head.
            best = best.max(first_here);
            if best >= Some(config.score_match + config.gap_extension + config.bonus_head) {
                break;
            }
        }
        previous = Some(ch);
    }
    best.map(i64::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_patterns_match_skim_across_separators_case_and_competing_gaps() {
        for pattern in ["a", "A", "aa", "aA", "ab", "AB", "界B", "a🎯"] {
            let vim = PickerQuery::ignore_case(pattern);
            let workflow = PickerQuery::smart_case(pattern, 65536);
            for separator in (0..=127)
                .map(char::from)
                .chain(['é', '界', '🎯', '\u{301}'])
            {
                for text in [
                    format!("x{separator}Ab"),
                    format!("a{separator}B/ab"),
                    format!("a{separator}aAb"),
                    format!("A{separator}a🎯"),
                    format!("界{separator}B"),
                    format!("x{separator}A/a"),
                ] {
                    let full = SkimMatcherV2::default().ignore_case();
                    assert_eq!(
                        vim.score(&text),
                        full.fuzzy_match(&text, pattern),
                        "{pattern} {text:?}"
                    );
                    let full = SkimMatcherV2::default();
                    assert_eq!(
                        workflow.score(&text),
                        full.fuzzy_match(&text, pattern),
                        "{pattern} {text:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn two_character_scores_keep_long_negative_matches_and_the_original_cutoff() {
        for columns in [2048, 32768] {
            let scorer = PickerQuery::smart_case("ab", 2 * columns);
            let full = SkimMatcherV2::default().element_limit(2 * columns);
            for length in [columns - 1, columns, columns + 1] {
                let text = format!("xA{}B", "界".repeat(length - 3));
                let expected = full.fuzzy_match(&text, "ab").unwrap();
                if length < columns {
                    assert!(expected < 0);
                }
                assert_eq!(scorer.score(&text), Some(expected), "{columns} {length}");
            }
        }
    }

    #[test]
    fn trimmed_scores_preserve_start_boundary_case_and_linear_fallback() {
        for pattern in [
            "A",
            "a",
            "aa",
            "aaa",
            "aBa",
            "aAa",
            "srs",
            "界A",
            "🎯a",
            "abcdefghz",
        ] {
            let vim = PickerQuery::ignore_case(pattern);
            let workflow = PickerQuery::smart_case(pattern, 64 * 1024);
            for suffix in [
                "a-a-a",
                "caaa",
                "aAbA",
                "/aBa",
                "文aBa",
                "9ABa",
                "aAa",
                "🎯A",
                "界a",
                "src/rs",
                "SRC/Rs",
                "z.zz.abcdefgh",
                "abCdefghZ",
            ] {
                for padding in [0usize, 1, 13, 2047, 2048, 2049] {
                    let text = format!(
                        "{}{suffix}",
                        "前".repeat(padding.saturating_sub(suffix.chars().count()))
                    );
                    let full = SkimMatcherV2::default().ignore_case().element_limit(4096);
                    assert_eq!(
                        vim.score(&text),
                        full.fuzzy_match(&text, pattern),
                        "{pattern} {suffix} {padding}"
                    );
                    let full = SkimMatcherV2::default()
                        .element_limit(2 * (65536 / pattern.chars().count()));
                    assert_eq!(
                        workflow.score(&text),
                        full.fuzzy_match(&text, pattern),
                        "{pattern} {suffix} {padding}"
                    );
                }
            }
        }
    }
}
