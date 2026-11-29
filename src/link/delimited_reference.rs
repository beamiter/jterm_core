//! Recover the explicitly delimited destinations that a TUI prints.
use std::ops::Range;
use std::sync::LazyLock;

const MAX_BYTES: usize = 4096;

static FILE_END: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"(?i-u:\.(?:canvas\.tsx|tsx|jsx|mdx?|txt|rs|py|jsonc?|toml|ya?ml|css|html|svg|png|jpe?g|webp|ts|js|pdf|csv|sh))(?::[0-9]+){0,2}$",
    )
    .unwrap()
});

/// One-based source coordinates written after an explicit path delimiter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceLocation {
    pub line: usize,
    pub column: Option<usize>,
}

pub struct DelimitedReference {
    pub target: String,
    pub location: Option<SourceLocation>,
    pub web: bool,
    /// Reserve the visible region without authorizing a guessed target.
    pub blocked: bool,
    pub spans: Vec<(usize, Range<usize>)>,
}

fn source_suffix(text: &str) -> Option<(SourceLocation, usize)> {
    let numbers = text.strip_prefix(':')?;
    let length = numbers
        .bytes()
        .take_while(|byte| byte.is_ascii_digit() || *byte == b':')
        .count();
    let (numbers, after) = numbers.split_at(length);
    let numbers = numbers.strip_suffix(':').unwrap_or(numbers);
    let positive = |digits: &str| {
        digits
            .parse::<usize>()
            .ok()
            .filter(|&coordinate| coordinate > 0)
    };
    let (line, column) = match numbers.split_once(':') {
        Some((line, column)) => (positive(line)?, Some(positive(column)?)),
        None => (positive(numbers)?, None),
    };
    if after
        .chars()
        .next()
        .is_some_and(|ch| !ch.is_whitespace() && !",.;!?)]}，。；！？）】".contains(ch))
        || after
            .strip_prefix('.')
            .is_some_and(|rest| rest.starts_with(|ch: char| ch.is_ascii_digit()))
    {
        return None;
    }
    Some((SourceLocation { line, column }, 1 + numbers.len()))
}

fn safe_local_text(text: &str) -> bool {
    !text.contains("://")
        && !text.contains(['\\', '<', '>', '|'])
        && !text.chars().any(char::is_control)
        && !crate::review_input::contains_visual_spoofing(text)
}

fn legacy_local_uri_token(text: &str) -> bool {
    (text.starts_with("file:///") || text.starts_with("file://localhost/"))
        && text.len() <= MAX_BYTES
        && !text.contains(['\\', '<', '>', '|'])
        && !text.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        && !crate::review_input::contains_visual_spoofing(text)
}

/// Match literal single-line paths in quotes and Markdown backticks. Byte
/// ranges exclude the wrappers and keep whitespace inside the displayed path.
pub fn detect_quoted_file_references(rows: &[&str]) -> Vec<DelimitedReference> {
    static QUOTED: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r#"(?:(?:^|[\s(\[={])(?:"([^"\r\n]+)"|'([^'\r\n]+)'|`([^`\r\n]+)`)|「([^」\r\n]+)」|“([^”\r\n]+)”)"#,
        )
        .unwrap()
    });

    let mut references = Vec::new();
    for (row, line) in rows.iter().enumerate() {
        if !line.contains(['"', '\'', '`', '「', '“']) {
            continue;
        }
        for matched in QUOTED.captures_iter(line) {
            let raw = matched.iter().skip(1).flatten().next().unwrap();
            let text = raw.as_str();
            let explicit_path = ["/", "./", "../", "~/"]
                .iter()
                .any(|prefix| text.starts_with(prefix) && text.len() > prefix.len())
                && !text.starts_with("//");
            let named_file = text
                .starts_with(|ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '.'))
                && FILE_END.is_match(text);
            // Some frontends already decode explicit local file URI tokens
            // under their own preview policy, without opening them as URLs.
            if !(explicit_path || named_file)
                || super::is_openable_url(text)
                || legacy_local_uri_token(text)
            {
                continue;
            }

            let oversized = text.len() > MAX_BYTES;
            let wrapper_end = matched.get(0).unwrap().end();
            let after = &line[wrapper_end..];
            let ascii_wrapper = matched.get(4).is_none() && matched.get(5).is_none();
            let blocked = oversized
                || text.trim() != text
                || text.ends_with('/')
                || (ascii_wrapper
                    && after
                        .starts_with(|ch: char| ch.is_alphanumeric() || matches!(ch, '/' | '\\')))
                || !safe_local_text(text);
            let mut spans = vec![(row, raw.range())];
            let location = source_suffix(after).map(|(location, length)| {
                spans.push((row, wrapper_end..wrapper_end + length));
                location
            });
            references.push(DelimitedReference {
                target: if oversized {
                    String::new()
                } else {
                    text.to_owned()
                },
                location,
                web: false,
                blocked,
                spans,
            });
        }
    }
    references
}

/// Scan quotes across terminal rows that the caller knows were soft-wrapped.
/// Returned byte ranges are relative to the original physical rows.
pub fn detect_quoted_file_references_with_wrapping(
    rows: &[&str],
    soft_wraps: &[bool],
) -> Vec<DelimitedReference> {
    if soft_wraps.len() != rows.len() || !soft_wraps.contains(&true) {
        return detect_quoted_file_references(rows);
    }

    let mut references = Vec::new();
    let mut first = 0;
    while first < rows.len() {
        let mut end = first + 1;
        while end < rows.len() && soft_wraps[end - 1] {
            end += 1;
        }
        let group = &rows[first..end];
        if group.len() == 1 {
            references.extend(detect_quoted_file_references(group).into_iter().map(
                |mut reference| {
                    for (row, _) in &mut reference.spans {
                        *row = first;
                    }
                    reference
                },
            ));
        } else if group
            .iter()
            .any(|row| row.contains(['"', '\'', '`', '「', '“']))
        {
            let mut offsets = Vec::with_capacity(group.len() + 1);
            let mut logical = String::new();
            for row in group {
                offsets.push(logical.len());
                logical.push_str(row);
            }
            offsets.push(logical.len());
            for mut reference in detect_quoted_file_references(&[&logical]) {
                let mut spans = Vec::new();
                for (_, range) in reference.spans {
                    let start_row = offsets.partition_point(|&offset| offset <= range.start) - 1;
                    for row in start_row..group.len() {
                        if offsets[row] >= range.end {
                            break;
                        }
                        let start = range.start.max(offsets[row]);
                        let end = range.end.min(offsets[row + 1]);
                        if start < end {
                            spans.push((first + row, start - offsets[row]..end - offsets[row]));
                        }
                    }
                }
                reference.spans = spans;
                references.push(reference);
            }
        }
        first = end;
    }
    references
}

pub fn detect_delimited_references(rows: &[&str]) -> Vec<DelimitedReference> {
    static DESTINATION: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"\(((?:(?i:https?)://|(?:\.{0,2}|~)/|[\p{L}\p{N}_][\p{L}\p{N}\p{M}_.-]*/)[^()\r\n]*(?:\n[^()\r\n]+){0,7})\)",
        )
        .unwrap()
    });
    let mut references = detect_quoted_file_references(rows);
    if !rows.iter().any(|text| text.contains('(')) {
        return references;
    }
    let mut text = String::new();
    let mut row_starts = Vec::with_capacity(rows.len());
    for row in rows {
        row_starts.push(text.len());
        text.push_str(row);
        text.push('\n');
    }

    for matched in DESTINATION.captures_iter(&text) {
        let raw = matched.get(1).unwrap();
        let oversized = raw.len() > MAX_BYTES;
        let first_row = row_starts.partition_point(|&start| start <= raw.start()) - 1;
        let is_web = raw.as_str().split_once("://").is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
        });
        // Row width cannot distinguish a hard newline from a soft wrap.
        // Retain exact text and reserve ambiguous regions without inventing a
        // different filesystem path, host name, or URL path by trimming.
        let spans = raw
            .as_str()
            .split('\n')
            .enumerate()
            .map(|(index, fragment)| {
                let row = first_row + index;
                let start = if index == 0 {
                    raw.start() - row_starts[row]
                } else {
                    0
                };
                (row, start..start + fragment.len())
            })
            .collect::<Vec<_>>();
        let target = if oversized { "" } else { raw.as_str() };
        let blocked = oversized
            || spans.len() > 1
            || if is_web {
                !super::is_openable_url(target)
            } else {
                !safe_local_text(target) || !FILE_END.is_match(target)
            };
        // Valid single-row URLs/tokens keep their native matchers. Spaced local
        // names and refused delimited regions need our exact span handling.
        if blocked
            || (!is_web
                && (target.contains(char::is_whitespace) || target.contains(['"', '\'', '`'])))
        {
            references.push(DelimitedReference {
                target: target.to_owned(),
                location: None,
                web: is_web,
                blocked,
                spans,
            });
        }
    }
    references
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_soft_wrap_joins_exact_bytes_and_maps_location_to_original_rows() {
        let rows = ["see \"./docs/中 ", "文.md\":3", ":2"];
        let references = detect_quoted_file_references_with_wrapping(&rows, &[true, true, false]);
        assert_eq!(references.len(), 1);
        let reference = &references[0];
        assert_eq!(reference.target, "./docs/中 文.md");
        assert_eq!(
            reference.location,
            Some(SourceLocation {
                line: 3,
                column: Some(2)
            })
        );
        assert!(!reference.blocked);
        assert_eq!(
            reference.spans,
            [(0, 5..16), (1, 0..6), (1, 7..9), (2, 0..2)]
        );
        assert!(detect_quoted_file_references_with_wrapping(&rows, &[false; 3]).is_empty());
        assert!(detect_quoted_file_references_with_wrapping(&rows, &[true]).is_empty());
    }
}
