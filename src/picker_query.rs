//! Shared fuzzy scoring for the project, command and workflow pickers.
use fuzzy_matcher::{skim::SkimMatcherV2, FuzzyMatcher};

pub(crate) struct PickerQuery<'a> {
    pattern: &'a str,
    case_sensitive: bool,
    isolate: bool,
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
        let last = chars.next_back().unwrap_or(first);
        // Skim 0.3.7 can retain a bonus at a first-character match.
        // The bonus is used only for a consecutive match, so it can
        // leak into a later score only if that character occurs again
        // *before* the final pattern character.
        let isolate = chars.any(|ch| ch.eq_ignore_ascii_case(&first));
        Self {
            pattern,
            case_sensitive,
            isolate,
            last,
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
        if self.isolate {
            matcher(self.case_sensitive).fuzzy_match(window, self.pattern)
        } else {
            self.matcher.fuzzy_match(window, self.pattern)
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

#[cfg(test)]
mod tests {
    use super::*;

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
