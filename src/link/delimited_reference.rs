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

pub struct DelimitedReference {
    pub target: String,
    pub web: bool,
    /// Reserve the visible region without authorizing a guessed target.
    pub blocked: bool,
    pub spans: Vec<(usize, Range<usize>)>,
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
            let after = &line[matched.get(0).unwrap().end()..];
            let ascii_wrapper = matched.get(4).is_none() && matched.get(5).is_none();
            let blocked = oversized
                || text.trim() != text
                || text.ends_with('/')
                || (ascii_wrapper
                    && after
                        .starts_with(|ch: char| ch.is_alphanumeric() || matches!(ch, '/' | '\\')))
                || !safe_local_text(text);
            references.push(DelimitedReference {
                target: if oversized {
                    String::new()
                } else {
                    text.to_owned()
                },
                web: false,
                blocked,
                spans: vec![(row, raw.range())],
            });
        }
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
                web: is_web,
                blocked,
                spans,
            });
        }
    }
    references
}
