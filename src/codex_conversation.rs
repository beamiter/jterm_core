//! Read-only projection of the recent, already decoded rows of a Codex CLI.
//! Callers establish the live session and input boundary. This module reads
//! no files, sends no terminal input, and never rewrites the backing grid.
use std::collections::{hash_map::DefaultHasher, HashMap};
use std::hash::{Hash, Hasher};

const ROW_LIMIT: usize = 256;
const BYTE_LIMIT: usize = 96 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conversation {
    pub items: Vec<Item>,
    pub groups: usize,
    /// Pass control back to the original UI for approvals and modal prompts.
    pub blocked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    User(String),
    Assistant(String),
    Activity {
        id: u64,
        summary: String,
        details: Vec<String>,
    },
}

/// A reference to offer for an explicit preview. This is not authorization
/// to read the path. Resolve it in the originating session's preview handler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub target: String,
    pub label: String,
    pub image: bool,
}

fn unsafe_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Split optional trailing `:line` or `:line:col` suffixes from a local file
/// reference. Rejects zero line/column numbers and leaves malformed paths intact.
pub fn strip_line_col(target: &str) -> (&str, Option<usize>, Option<usize>) {
    let mut parts = [None, None];
    let mut path = target;
    let mut found = 0;
    for slot in &mut parts {
        let Some((head, tail)) = path.rsplit_once(':') else {
            break;
        };
        if tail.is_empty() || !tail.bytes().all(|b| b.is_ascii_digit()) {
            break;
        }
        let Ok(number) = tail.parse::<usize>() else {
            break;
        };
        if number == 0 {
            return (target, None, None);
        }
        *slot = Some(number);
        path = head;
        found += 1;
    }
    match found {
        2 => (path, parts[1], parts[0]),
        1 => (path, parts[0], None),
        _ => (target, None, None),
    }
}

const MAX_LINK_BYTES: usize = 2048;

fn reference(value: &str) -> Option<Link> {
    let target = value.strip_prefix("sandbox:").unwrap_or(value);
    if target.is_empty() || target.len() > MAX_LINK_BYTES {
        return None;
    }
    // Most tokens in a streamed reply are ordinary words. Reject unknown
    // filenames before checking the entire target for unsafe characters.
    let (path, _, _) = strip_line_col(target);
    let label = path.rsplit('/').next()?;
    let ext = label.rsplit_once('.').map_or("", |(_, ext)| ext);
    let lower;
    let ext = if ext.bytes().any(|c| c.is_ascii_uppercase()) {
        lower = ext.to_ascii_lowercase();
        lower.as_str()
    } else {
        ext
    };
    let image = matches!(
        ext,
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "tiff"
    );
    if !image
        && !matches!(
            ext,
            "rs" | "toml"
                | "lock"
                | "md"
                | "markdown"
                | "txt"
                | "json"
                | "jsonl"
                | "yaml"
                | "yml"
                | "ini"
                | "conf"
                | "cfg"
                | "ts"
                | "tsx"
                | "js"
                | "mjs"
                | "cjs"
                | "jsx"
                | "vue"
                | "svelte"
                | "html"
                | "css"
                | "xml"
                | "csv"
                | "tsv"
                | "log"
                | "diff"
                | "patch"
                | "py"
                | "pyi"
                | "sh"
                | "bash"
                | "zsh"
                | "go"
                | "java"
                | "kt"
                | "c"
                | "cc"
                | "cpp"
                | "h"
                | "hpp"
                | "lua"
                | "rb"
                | "swift"
                | "sql"
                | "nix"
                | "dart"
                | "zig"
                | "cs"
                | "ipynb"
                | "svg"
                | "pdf"
                | "r"
                | "tex"
                | "php"
                | "proto"
                | "gradle"
                | "scss"
                | "razor"
                | "ex"
                | "exs"
                | "fish"
                | "ps1"
                | "properties"
                | "graphql"
                | "dockerfile"
                | "scala"
                | "kts"
                | "envrc"
        )
        && !matches!(
            label,
            "Makefile" | "Dockerfile" | "README" | "LICENSE" | "CHANGELOG"
        )
    {
        return None;
    }
    if target.starts_with(['-', '~'])
        || path.contains(':')
        || target.starts_with("//")
        || target.contains("://")
        || target.contains(['\\', '?', '#', '$', '|', '<', '>'])
        || target.chars().any(unsafe_char)
        || target.split('/').any(|s| s == "..")
        || label.starts_with('.')
        || label.contains(['[', ']', '`'])
    {
        return None;
    }
    Some(Link {
        target: target.to_owned(),
        label: target.rsplit('/').next()?.to_owned(),
        image,
    })
}

const MARKDOWN_LABEL_SCAN: usize = 513;

fn markdown_destination(tail: &str) -> Option<&str> {
    let end = tail
        .as_bytes()
        .iter()
        .take(MARKDOWN_LABEL_SCAN)
        .position(|b| matches!(b, b']' | b'[' | b'\n'))?;
    tail[end..].strip_prefix("](")
}

/// Extract bounded local references, including Markdown destinations with
/// spaces. A remote Markdown URL must never fall back to its display label.
pub fn links(text: &str) -> Vec<Link> {
    let mut out = Vec::new();
    scan_links(text, &mut out, |link| link, &mut LinkCursor::default());
    out
}

/// Link destinations for one append-only assistant message. Replacing the
/// text (even with a same-length correction) requires a fresh cache.
#[derive(Default)]
pub(crate) struct StreamingLinks {
    targets: Vec<String>,
    scanned: usize,
    cursor: LinkCursor,
}

// Target counts are capped at 12. A single unmatched backtick can
// invalidate provisional results back to the earlier token boundary.
#[derive(Default)]
struct LinkCursor {
    bytes: usize,
    count: u8,
    tick_bytes: usize,
    tick_count: Option<u8>,
    skip_word: bool,
}

impl StreamingLinks {
    pub(crate) fn targets(&mut self, text: &str) -> &[String] {
        if text.len() != self.scanned {
            // A closing backtick can replace all tentative links since
            // the opening tick with a single path containing spaces.
            if let Some(count) = self.cursor.tick_count {
                if text[self.scanned..].contains('`') {
                    self.cursor = LinkCursor {
                        bytes: self.cursor.tick_bytes,
                        count,
                        ..Default::default()
                    };
                }
            }
            self.targets.truncate(self.cursor.count.into());
            scan_links(
                text,
                &mut self.targets,
                |link| link.target,
                &mut self.cursor,
            );
            self.scanned = text.len();
        }
        &self.targets
    }
}

fn word_boundary(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '，' | '。' | '、' | '（' | '）' | '：' | '！' | '；' | '`' | '[' | '!'
        )
}

fn trim_token(token: &str) -> &str {
    token
        .trim_matches(['(', ')', ',', ';', '\'', '"', '*', '[', ']'])
        .trim_end_matches('.')
}

/// Keep the byte and output offsets before the first token that could
/// change if more input arrives. A final bare path can gain a new suffix.
fn scan_links<T: PartialEq>(
    text: &str,
    out: &mut Vec<T>,
    project: impl Fn(Link) -> T,
    cursor: &mut LinkCursor,
) {
    let mut rest = &text[cursor.bytes..];
    if cursor.skip_word {
        let end = rest.find(word_boundary).unwrap_or(rest.len());
        cursor.bytes += end;
        rest = &rest[end..];
        if rest.is_empty() {
            return;
        }
        cursor.skip_word = false;
    }
    let mut ambiguous = false;
    while !rest.is_empty() && out.len() < 12 {
        let token;
        rest = rest.trim_start();
        if !ambiguous {
            cursor.bytes = text.len() - rest.len();
            cursor.count = out.len() as u8;
        }
        if rest.is_empty() {
            break;
        }
        if let Some(tail) = rest.strip_prefix("![").or_else(|| rest.strip_prefix('[')) {
            if let Some(dest) = markdown_destination(tail) {
                if let Some((path, after)) = dest.split_once(')') {
                    token = path.trim().trim_matches(['<', '>']);
                    rest = after;
                } else {
                    break;
                }
            } else {
                // A later ]( can turn several apparent words into one
                // Markdown label until the label scan limit or newline.
                ambiguous |= tail.len() <= MARKDOWN_LABEL_SCAN && !tail.contains('\n');
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                (token, rest) = rest.split_at(end);
            }
        } else if let Some((path, after)) = rest.strip_prefix('`').and_then(|s| s.split_once('`')) {
            token = path;
            rest = after;
        } else {
            if rest.starts_with('`') && cursor.tick_count.is_none() {
                cursor.tick_bytes = cursor.bytes;
                cursor.tick_count = Some(cursor.count);
            }
            let end = rest.find(word_boundary).unwrap_or(rest.len());
            // Appending cannot shrink the trimmed part of an ordinary
            // word. Once even a sandbox path would be too long, resume
            // at the next separator instead of rescanning the word.
            if !ambiguous
                && end == rest.len()
                && end > MAX_LINK_BYTES
                && trim_token(rest).len() > MAX_LINK_BYTES + "sandbox:".len()
            {
                cursor.bytes = text.len();
                cursor.skip_word = true;
                break;
            }
            if end == 0 {
                rest = &rest[rest.chars().next().unwrap().len_utf8()..];
                continue;
            }
            (token, rest) = rest.split_at(end);
        }
        if let Some(link) = reference(trim_token(token)) {
            let link = project(link);
            if !out.contains(&link) {
                out.push(link);
            }
        }
    }
}

#[derive(Default)]
struct Activity {
    lines: Vec<String>,
    edits: usize,
    reads: usize,
    commands: usize,
    tools: usize,
    searches: usize,
    explored: bool,
    diff: bool,
    branch: bool,
    timing: Option<String>,
}

fn heading(s: &str) -> Option<&str> {
    let s = s.trim_start();
    ["• ", "◦ ", "● "]
        .iter()
        .find_map(|prefix| s.strip_prefix(prefix))
        .map(str::trim_start)
}

fn with_arg(s: &str, commands: &[&str]) -> bool {
    commands.iter().any(|cmd| {
        s.strip_prefix(cmd)
            .is_some_and(|v| v.starts_with(' ') && !v.trim().is_empty())
    })
}

impl Activity {
    fn absorb(&mut self, line: &str) -> bool {
        let trimmed = line.trim();
        if trimmed.starts_with('─') {
            let elapsed = trimmed.trim_matches('─').trim();
            if elapsed.starts_with("Worked for ")
                || elapsed.starts_with("工作用时 ")
                || elapsed.starts_with("用时 ")
            {
                self.timing = Some(elapsed.to_string());
                self.lines.push(line.into());
                return true;
            }
        }
        if let Some(text) = heading(line) {
            let edit = with_arg(
                text,
                &[
                    "Edited",
                    "Added",
                    "Deleted",
                    "Created",
                    "Modified",
                    "已编辑",
                    "已添加",
                    "已删除",
                ],
            ) && (text.contains(" (+")
                || text.contains(" files")
                || text.contains(" 个文件")
                || !links(text).is_empty());
            if edit {
                self.edits += text
                    .split_whitespace()
                    .nth(1)
                    .and_then(|n| n.parse::<usize>().ok())
                    .filter(|n| (1..=10000).contains(n) && text.contains(" files"))
                    .unwrap_or(1);
            } else if with_arg(text, &["Ran", "Running", "已运行", "正在运行"])
                && !text.starts_with("Ran into ")
            {
                self.commands += 1;
            } else if text == "Explored" || text == "已浏览" {
                self.explored = true;
            } else if with_arg(text, &["Read", "Viewed", "已读取"]) && !links(text).is_empty() {
                self.reads += 1;
            } else if with_arg(text, &["Search", "Searched", "Listed", "已搜索"]) {
                self.searches += 1;
            } else if with_arg(
                text,
                &[
                    "Called",
                    "Calling",
                    "Used tool",
                    "已调用",
                    "正在调用",
                    "Spawned",
                    "Waited for",
                    "Sent input to",
                    "Closed agent",
                    "Viewed Image",
                ],
            ) {
                self.tools += 1;
            } else {
                return false;
            }
            self.branch = false;
            self.diff = edit;
        } else if !self.lines.is_empty() && line.starts_with(' ') {
            let branch = trimmed.starts_with(['└', '├', '│', '┌', '┊', '┆', '↳', '…']);
            let body = trimmed
                .trim_start_matches(['└', '├', '│', '┌', '┊', '┆', '↳'])
                .trim_start();
            let detail = branch
                || (self.branch && line.starts_with("    "))
                || (self.diff
                    && (trimmed.starts_with(['+', '-', '@'])
                        || trimmed.as_bytes().first().is_some_and(u8::is_ascii_digit)));
            if !detail {
                return false;
            }
            if self.explored {
                if with_arg(body, &["Read", "View", "读取"]) {
                    self.reads += body.split(',').count().min(100);
                } else if with_arg(body, &["Search", "List", "搜索", "列出"]) {
                    self.searches += 1;
                }
            }
            self.branch |= branch;
        } else {
            return false;
        }
        self.lines.push(line.into());
        true
    }

    fn finish(&mut self, result: &mut Conversation, seen: &mut HashMap<String, usize>) {
        let Some(first) = self.lines.first() else {
            return;
        };
        let n = seen.entry(first.clone()).or_default();
        let mut h = DefaultHasher::new();
        first.hash(&mut h);
        n.hash(&mut h);
        *n += 1;
        let mut parts = Vec::new();
        if self.edits != 0 {
            parts.push(format!("已编辑 {} 个文件", self.edits));
        }
        if self.reads != 0 {
            parts.push(format!("已浏览 {} 个文件", self.reads));
        } else if self.explored && self.searches == 0 {
            parts.push("已浏览工作区".into());
        }
        if self.searches != 0 {
            parts.push(format!("搜索或列出 {} 次", self.searches));
        }
        if self.commands != 0 {
            parts.push(format!("命令 {} 条", self.commands));
        }
        if self.tools != 0 {
            parts.push(format!("工具 {} 次", self.tools));
        }
        if let Some(time) = self.timing.take() {
            parts.push(time);
        }
        result.items.push(Item::Activity {
            id: h.finish(),
            summary: parts.join(" · "),
            details: std::mem::take(&mut self.lines),
        });
        result.groups += 1;
        *self = Self::default();
    }
}

fn requires_input(s: &str) -> bool {
    let trimmed = s.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    let strict_modal = [
        "yes, proceed",
        "esc to cancel",
        "press enter to confirm",
        "enter to confirm",
        "approve this",
        "1. yes",
        "allow once",
        "按 esc 取消",
        "允许一次",
        "确认执行",
        "是否要运行",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    if strict_modal {
        return true;
    }
    // Ordinary assistant bullet prose (e.g. "• Would you like to ...") is not a
    // modal terminal prompt and must not collapse the conversation reader.
    if heading(trimmed).is_some() {
        return false;
    }
    [
        "would you like to run",
        "would you like to allow",
        "would you like to apply",
        "would you like to proceed",
        "would you like to edit",
        "do you want to run",
        "do you want to allow",
        "do you want to apply",
        "do you want to proceed",
        "select an option",
        "需要批准",
        "是否允许",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Project only the bounded tail, never parsing raw escapes. An unfamiliar
/// bullet starts a visible message. Tool details require explicit structure.
pub fn project(lines: &[String]) -> Conversation {
    project_messages(lines, |_| {})
}

/// Automatically show the reader only for structured activities or local
/// references inside an explicit user or assistant message. A bare build
/// log can contain many paths. It should keep the native rows, selection
/// and paging intact. Use [`project`] for an explicit, unfiltered request.
///
/// Ineligible input returns no items and zero groups. Always respect
/// [`Conversation::blocked`], including when showing a previously pinned view.
pub fn project_reader(lines: &[String]) -> Conversation {
    let mut messages = Vec::new();
    let view = project_messages(lines, |index| messages.push(index));
    if view.groups > 0
        || messages.into_iter().any(|index| match &view.items[index] {
            Item::User(text) | Item::Assistant(text) => !links(text).is_empty(),
            Item::Activity { .. } => false,
        })
    {
        return view;
    }
    Conversation {
        blocked: view.blocked,
        ..Conversation::default()
    }
}

/// Adjust a keyboard page when the live reader leaves only `native_rows`
/// of the original terminal visible. `offset` counts rows above the live edge,
/// positive `delta` moves toward older output. Apply the result with normal
/// viewport clamping and update the offset before handling the next key.
///
/// The first page keeps two rows of context where possible. Coming back
/// from an arbitrary wheel or scrollbar position can require an extra stop
/// before the reader reappears. Interior pages keep their normal stride.
pub fn reader_page_delta(offset: usize, delta: isize, native_rows: usize) -> isize {
    let first = native_rows.saturating_sub(2).max(1);
    if offset == 0 && delta > 0 {
        return (delta as usize).min(first) as isize;
    }
    if delta < 0 && offset > first && offset <= delta.unsigned_abs() {
        // first >= 1, so even isize::MIN leaves a representable magnitude.
        return -((offset - first) as isize);
    }
    delta
}

// Record message starts where the parser actually consumes a marker. A
// second pass over raw lines would mistake fenced examples for real replies.
// The completed item includes any continuation rows and can be scanned once.
fn project_messages(lines: &[String], mut mark_message: impl FnMut(usize)) -> Conversation {
    let mut start = lines.len();
    let mut bytes = 0;
    for s in lines.iter().rev().take(ROW_LIMIT) {
        bytes += s.len();
        if bytes > BYTE_LIMIT {
            break;
        }
        start -= 1;
    }
    let lines = &lines[start..];
    let mut result = Conversation {
        blocked: lines.iter().rev().take(18).any(|row| requires_input(row)),
        ..Conversation::default()
    };
    let mut activity = Activity::default();
    let mut seen = HashMap::new();
    let mut separate = true;
    let mut fenced = false;
    for line in lines {
        let clean = line.trim_end().replace(unsafe_char, "");
        let s = clean.trim();
        if s.is_empty() {
            separate = true;
            activity.branch = false;
            continue;
        }
        if !fenced && activity.absorb(&clean) {
            continue;
        }
        activity.finish(&mut result, &mut seen);
        if !fenced {
            if let Some(question) = s.strip_prefix("› ").or_else(|| s.strip_prefix("❯ ")) {
                mark_message(result.items.len());
                result.items.push(Item::User(question.to_owned()));
                separate = false;
                continue;
            }
            if matches!(s, "›" | "❯") || s.chars().all(|c| matches!(c, '─' | '━')) {
                separate = true;
                continue;
            }
        }
        let message = if fenced { None } else { heading(&clean) };
        if message.is_some() {
            mark_message(result.items.len());
        }
        if message.unwrap_or(s).starts_with("```") {
            fenced = !fenced;
        }
        let body = message.unwrap_or(&clean);
        match result.items.last_mut() {
            Some(Item::Assistant(last)) if message.is_none() && !separate => {
                last.push('\n');
                last.push_str(body);
            }
            Some(Item::User(last)) if message.is_none() && !separate && clean.starts_with("  ") => {
                last.push('\n');
                last.push_str(s);
            }
            _ => result.items.push(Item::Assistant(body.to_owned())),
        }
        separate = false;
    }
    activity.finish(&mut result, &mut seen);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(text: &str) -> Conversation {
        project(&text.lines().map(str::to_owned).collect::<Vec<_>>())
    }

    fn reader(text: &str) -> Conversation {
        project_reader(&text.lines().map(str::to_owned).collect::<Vec<_>>())
    }

    #[test]
    fn path_logs_keep_native_rows_until_a_message_or_activity_qualifies() {
        for text in [
            "compile ./src/tools/test-007.rs:42:11 done",
            "编译 ./src/路径/测试-007.rs:42:11 👩🏽‍💻tail e\u{301}",
            "› check\n./src/test.rs:42:11",
            "• Done.\n\n./src/test.rs:42:11",
            "./src/test.rs:42:11\n• Done.",
            "```text\n• See src/main.rs\n› src/check.rs\n```",
            "• See [src/main.rs](https://example.test/guide)",
        ] {
            assert!(!screen(text).items.is_empty(), "{text}");
            assert_eq!(reader(text), Conversation::default(), "{text}");
        }
    }

    #[test]
    fn reader_keeps_the_entire_projection_for_explicit_links_and_activity() {
        for text in [
            "• Ran cargo check\n  └ finished successfully",
            "› check src/main.rs",
            "❯ look here\n  ./src/example.rs:22",
            "• See `src/路径/测试.rs:42:11`",
            "◦ Details\n  [local report](./docs/my report.md)",
            "earlier log\n● [image](./plots/latest.png)\n\nadditional text",
            "• No links\n\n• See src/file.rs",
        ] {
            assert!(!reader(text).items.is_empty(), "{text}");
            assert_eq!(reader(text), screen(text), "{text}");
        }
    }

    #[test]
    fn reader_checks_approvals_even_when_no_attachment_or_activity_is_present() {
        for prefix in ["log ./src/main.rs", "• See src/main.rs", "• Ran ls"] {
            let text = format!("{prefix}\nWould you like to run this command?");
            assert!(reader(&text).blocked, "{text}");
        }
    }

    #[test]
    fn reader_does_not_authorize_paths_using_markers_outside_the_bounded_tail() {
        let mut lines = vec!["• See src/main.rs".to_owned()];
        lines.extend(vec!["compile ./src/main.rs".to_owned(); ROW_LIMIT - 1]);
        assert_eq!(project_reader(&lines), project(&lines));
        lines.push("compile ./src/main.rs".to_owned());
        assert_eq!(project_reader(&lines), Conversation::default());
        let lines = ["› check src/main.rs".to_owned(), "x".repeat(BYTE_LIMIT)];
        assert_eq!(project_reader(&lines), Conversation::default());
    }

    #[test]
    fn reader_pages_cross_the_live_boundary_once_and_keep_interior_strides() {
        let mut offset = 0usize;
        for (page, expected) in [(33, 5), (33, 38), (33, 71), (-33, 38), (-33, 5), (-33, 0)] {
            offset = offset.saturating_add_signed(reader_page_delta(offset, page, 7));
            assert_eq!(offset, expected);
        }
        // A wheel need not stop on an exact page boundary.
        for (position, expected) in [(31, 5), (5, 0), (3, 0), (0, 0), (34, 1)] {
            let delta = reader_page_delta(position, -33, 7);
            assert_eq!(position.saturating_add_signed(delta), expected);
        }
        assert_eq!(reader_page_delta(0, 0, 7), 0);
        assert_eq!(reader_page_delta(0, 2, 8), 2);
        assert_eq!(reader_page_delta(0, isize::MAX, usize::MAX), isize::MAX);
        assert_eq!(
            reader_page_delta(isize::MIN.unsigned_abs(), isize::MIN, 1),
            -isize::MAX
        );
    }

    #[test]
    fn reader_pages_always_progress_and_overlap_in_small_or_partial_panes() {
        for rows in 1usize..=40 {
            let page = rows.saturating_sub(2).max(1) as isize;
            for native in 1..=rows {
                for maximum in [0, 1, 4, rows - 1, rows * 3 + 1] {
                    for offset in 0..=maximum {
                        for delta in [page, -page] {
                            let step = reader_page_delta(offset, delta, native);
                            let next = offset.saturating_add_signed(step).min(maximum);
                            if delta > 0 {
                                assert_eq!(next > offset, offset < maximum);
                            } else {
                                assert_eq!(next < offset, offset > 0);
                            }
                            let visible = if offset.min(next) == 0 { native } else { rows };
                            let overlap = visible.saturating_sub(offset.abs_diff(next));
                            assert!(overlap >= visible.saturating_sub(1).min(2));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn consecutive_actions_share_one_disclosure_without_absorbing_prose() {
        let c=screen("› 修复测试\n\n• Explored\n  └ Read a.rs, b.rs\n    Search tests in src\n\n• Edited src/a.rs (+2 -1)\n  8 + new\n• Ran cargo test\n  └ passed\n• Called local.show\n─ Worked for 9s ─\n\n• 已修复。\n  见 `src/a.rs:8`。");
        assert!(!c.blocked);
        assert_eq!(c.groups, 1);
        let [Item::User(user), Item::Activity {
            summary, details, ..
        }, Item::Assistant(reply)] = &c.items[..]
        else {
            panic!("{c:?}")
        };
        assert_eq!(user, "修复测试");
        assert_eq!(details.len(), 9);
        assert_eq!(summary,"已编辑 1 个文件 · 已浏览 2 个文件 · 搜索或列出 1 次 · 命令 1 条 · 工具 1 次 · Worked for 9s");
        assert_eq!(reply, "已修复。\n  见 `src/a.rs:8`。");
    }

    #[test]
    fn ids_survive_appends_and_distinguish_repeated_commands() {
        let a = screen("• Ran ls");
        let b = screen("• Ran ls\n  └ foo\n• Ran pwd\n• Answer\n• Ran ls");
        let id = |item: &Item| match item {
            Item::Activity { id, .. } => *id,
            _ => panic!(),
        };
        assert_eq!(id(&a.items[0]), id(&b.items[0]));
        assert_ne!(id(&b.items[0]), id(&b.items[2]));
    }

    #[test]
    fn ordinary_bullets_code_and_approval_prompts_remain_accessible() {
        for s in [
            "• Ran into a problem",
            "• Updated the plan",
            "• Read this first",
            "• Created a new branch",
            "• ```text\n• Ran rm\n```",
            "non-Codex output",
        ] {
            assert_eq!(screen(s).groups, 0, "{s}");
        }
        for s in [
            "Would you like to run the following command?",
            "  › 1. Yes, proceed (y)",
            "是否允许执行？",
            "Esc to cancel",
        ] {
            assert!(screen(&format!("• Ran ls\n{s}")).blocked);
        }
        for prose in [
            "• Would you like to add more tests?",
            "• Do you want to explore another module?",
            "• 如果需要，请问是否允许继续重构？",
        ] {
            assert!(!screen(&format!("• Ran ls\n{prose}")).blocked, "{prose}");
        }
    }

    #[test]
    fn strip_line_col_parses_valid_suffixes() {
        assert_eq!(
            strip_line_col("src/main.rs:42:7"),
            ("src/main.rs", Some(42), Some(7))
        );
        assert_eq!(
            strip_line_col("src/main.rs:12"),
            ("src/main.rs", Some(12), None)
        );
        assert_eq!(strip_line_col("src/main.rs"), ("src/main.rs", None, None));
        assert_eq!(
            strip_line_col("src/main.rs:0"),
            ("src/main.rs:0", None, None)
        );
    }

    #[test]
    fn files_and_images_are_explicit_local_references_only() {
        let refs=links("见 `src/main.rs:9:2`、![设计稿](sandbox:/tmp/示意 图.PNG) [README](docs/guide.md)。 src/main.rs:9:2");
        assert_eq!(refs.len(), 3);
        assert_eq!(refs[0].target, "src/main.rs:9:2");
        assert_eq!(refs[0].label, "main.rs:9:2");
        assert_eq!(refs[1].target, "/tmp/示意 图.PNG");
        assert!(refs[1].image);
        assert_eq!(refs[2].target, "docs/guide.md");
        for text in [
            "[local.rs](https://host/remote.png)",
            "ssh://host/a.rs",
            "../escape.rs",
            "file:///etc/a.md",
            "//remote/a.png",
            "`bad\u{202e}.txt`",
            "src/foo.rs:0",
            "~/.ssh/a.png",
        ] {
            assert!(links(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn streaming_targets_match_full_scan_after_each_append() {
        let mut cache = StreamingLinks::default();
        let mut text = String::new();
        let mut push = |piece: &str| {
            text.push_str(piece);
            let expected = links(&text)
                .into_iter()
                .map(|link| link.target)
                .collect::<Vec<_>>();
            assert_eq!(cache.targets(&text), expected, "{text}");
        };
        for piece in [
            "src/lib.r",
            "s:12",
            ":4 ",
            "[a.md and b.md",
            "]",
            "(https://host/remote.png)",
            " !",
            "[示例]",
            "(sandbox:/tmp/图 片.",
            "PNG)",
            " `docs/with space",
            ".md` ",
            "src/lib.rs:12:4 ",
            "[unclosed\n",
            "next.md ",
            "`inline.md\n",
            "more text` ",
        ] {
            push(piece);
        }
        // The closing bracket is the last byte inspected for a label.
        push(&format!("[{} a.md]", "x".repeat(MARKDOWN_LABEL_SCAN - 6)));
        push("(https://host/file.txt) ");
        for i in 0..12 {
            push(&format!(" {i}.rs"));
            push("x");
            push(".rs");
        }
    }

    #[test]
    fn streaming_targets_resume_after_long_words_and_recheck_open_ticks() {
        let mut cache = StreamingLinks::default();
        let mut text = String::new();
        let long = "界".repeat(MAX_LINK_BYTES);
        let quoted = format!("{}a.rs", "'".repeat(MAX_LINK_BYTES + 32));
        let limit = format!("sandbox:{}.md", "x".repeat(MAX_LINK_BYTES - 3));
        for piece in [
            "a.rs `dir with spaces/one.md ",
            "two.rs ",
            "three.md",
            "` after.md ",
            &long,
            "suffix.txt",
            "。valid.rs ",
            &quoted,
            " ",
            &limit,
            "aa",
            "![ok](b.md) ",
            "[title ",
            &long,
            " foo.rs `unclosed.md",
            " more",
            "`",
            " `",
            &long,
            ".rs` good.rs ",
        ] {
            text.push_str(piece);
            let expected = links(&text)
                .into_iter()
                .map(|link| link.target)
                .collect::<Vec<_>>();
            assert_eq!(cache.targets(&text), expected);
        }
    }

    #[test]
    fn work_and_display_are_bounded_even_for_a_large_buffer() {
        let mut lines = vec!["• Ran old".to_owned(); 12000];
        lines.push("• New reply".to_owned());
        let c = project(&lines);
        let Item::Activity { details, .. } = &c.items[0] else {
            panic!()
        };
        assert_eq!(details.len(), ROW_LIMIT - 1);
        assert_eq!(
            links(&(0..100).map(|i| format!("f{i}.rs ")).collect::<String>()).len(),
            12
        );
        assert!(project(&["a".repeat(BYTE_LIMIT + 1)]).items.is_empty());
    }
}
