//! Shared matching for names, directory components and URL filters.
//! Callers supply the case-folded strings. No regular expression syntax.
use super::tokens::plain_symbols;

/// Compiled once per query term. A literal keycap never acts as a wildcard.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WildcardPattern<'a> {
    prefix: &'a str,
    suffix: Option<&'a str>,
    middle: Vec<&'a str>,
    pub exclude: bool,
}

impl<'a> WildcardPattern<'a> {
    /// Match the full component. Only plain asterisks stand for arbitrary text.
    pub fn new(pattern: &'a str, exclude: bool) -> Self {
        let mut wildcards = plain_symbols(pattern, '*');
        let mut middle = Vec::new();
        let (prefix, suffix) = if let Some(first) = wildcards.next() {
            let mut start = first + 1;
            for next in wildcards {
                if start < next {
                    middle.push(&pattern[start..next]);
                }
                start = next + 1;
            }
            (&pattern[..first], Some(&pattern[start..]))
        } else {
            (pattern, None)
        };
        Self {
            prefix,
            suffix,
            middle,
            exclude,
        }
    }

    /// Require every inclusion and reject any matching exclusion.
    pub fn accepts(patterns: &[Self], value: &str) -> bool {
        patterns
            .iter()
            .all(|pattern| pattern.matches(value) != pattern.exclude)
    }

    /// Match one component independently of the exclusion flag.
    pub fn matches(&self, part: &str) -> bool {
        if part.is_empty() {
            return false;
        }
        let Some(suffix) = self.suffix else {
            return part == self.prefix;
        };
        let Some(mut text) = part
            .strip_prefix(self.prefix)
            .and_then(|s| s.strip_suffix(suffix))
        else {
            return false;
        };
        // Anchor both ends first. The remaining fragments can be consumed
        // from left to right with no overlap or backtracking.
        let Some((&last, middle)) = self.middle.split_last() else {
            return true;
        };
        for &fragment in middle {
            let Some((_, after)) = text.split_once(fragment) else {
                return false;
            };
            text = after;
        }
        text.contains(last)
    }
}
