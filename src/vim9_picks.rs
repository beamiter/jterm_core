//! Native Quick Open results use only metadata already published by Vim.
//! Keep a copy of each selected identity, never a live buffer/quickfix index.

use super::{
    Vim9Diagnostic, Vim9Quickfix, Vim9QuickfixItem, Vim9SimpleQuery, Vim9Snapshot,
    Vim9WorkbenchAction, MAX_ITEMS,
};
use serde::{Deserialize, Serialize};
use std::{
    fmt::Write as _,
    path::{Component, Path},
};

const MAX_PICKS: usize = 8;
const MAX_QUICKFIX_ITEMS: usize = 64;
const MAX_QUICKFIX_BYTES: usize = 64 * 1024;

/// The bridge resolves an opaque list entry, never a host-provided path.
/// Keep the full observation locally to reject even a stale display label.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Vim9QuickfixPick {
    list_id: u64,
    changedtick: u64,
    index: usize,
    fingerprint: String,
    #[serde(skip)]
    root: String,
    #[serde(skip)]
    item: Vim9QuickfixItem,
}

/// Only fixed, provider-advertised operations on a particular file result.
/// The native UI never receives a test selector, executable or diagnostic edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Vim9FileAction {
    Run,
    Debug,
    Failure,
    Log,
    Diff,
    Fix,
    Code,
}

impl Vim9FileAction {
    pub fn key(self) -> char {
        match self {
            Self::Run => 'r',
            Self::Debug => 'b',
            Self::Failure => 'e',
            Self::Log => 'l',
            Self::Diff => 'd',
            Self::Fix => 'f',
            Self::Code => 'k',
        }
    }

    pub fn from_key(key: char) -> Option<Self> {
        [
            Self::Run,
            Self::Debug,
            Self::Failure,
            Self::Log,
            Self::Diff,
            Self::Fix,
            Self::Code,
        ]
        .into_iter()
        .find(|action| action.key() == key.to_ascii_lowercase())
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Run => "Run",
            Self::Debug => "Debug",
            Self::Failure => "Failure",
            Self::Log => "Log",
            Self::Diff => "Diff",
            Self::Fix => "Preview fix",
            Self::Code => "Code actions",
        }
    }

    pub(super) fn kind(self) -> &'static str {
        match self {
            Self::Run | Self::Debug | Self::Failure | Self::Log => "test",
            Self::Fix | Self::Code => "diagnostic",
            Self::Diff => "hunk",
        }
    }
}

// An unknown action in a newer provider must not break snapshot decoding.
fn read_actions<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Vec<Vim9FileAction>, D::Error> {
    let mut actions = Vec::new();
    if let serde_json::Value::Array(values) = serde_json::Value::deserialize(input)? {
        for value in values.into_iter().take(4) {
            if let Ok(action) = serde_json::from_value(value) {
                if !actions.contains(&action) {
                    actions.push(action);
                }
            }
        }
    }
    Ok(actions)
}

/// A row in JVide's file inspector. Only the opaque identity goes back to
/// Vim. Presentation and line numbers always come from the live provider.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Vim9FileItem {
    pub fingerprint: String,
    #[serde(skip_serializing)]
    pub kind: String,
    #[serde(skip_serializing)]
    pub label: String,
    #[serde(skip_serializing)]
    pub detail: String,
    #[serde(skip_serializing)]
    pub line: u64,
    #[serde(skip_serializing)]
    pub column: u64,
    #[serde(skip_serializing, deserialize_with = "read_actions")]
    pub actions: Vec<Vim9FileAction>,
}

const MAX_FILE_ITEMS: usize = 128;
const MAX_FILE_ITEM_BYTES: usize = 64 * 1024;

impl Vim9FileItem {
    fn valid(&self, lines: u64) -> bool {
        matches!(
            self.kind.as_str(),
            "diagnostic" | "test" | "hunk" | "symbol"
        ) && valid_fingerprint(&self.fingerprint)
            && (1..=lines.min(i32::MAX as u64)).contains(&self.line)
            && (1..=i32::MAX as u64).contains(&self.column)
            && !self.label.trim().is_empty()
            && self.label.chars().count() <= 256
            && self.detail.chars().count() <= 80
            && !self.label.contains(char::is_control)
            && !self.detail.contains(char::is_control)
    }

    pub(super) fn bound_results(snapshot: &mut Vim9Snapshot) {
        if !Vim9SimpleQuery::file_picker(snapshot) || !local_file(&snapshot.file) {
            snapshot
                .capabilities
                .retain(|id| id != Vim9SimpleQuery::FILE_PICKER);
        }
        if !Vim9SimpleQuery::file_results(snapshot) {
            snapshot.file_items = Default::default();
            snapshot.capabilities.retain(|id| {
                id != Vim9SimpleQuery::FILE_RESULTS
                    && id != Vim9SimpleQuery::FILE_PEEK
                    && id != Vim9SimpleQuery::FILE_ACTIONS
            });
            return;
        }
        let items = &snapshot.file_items;
        let mut remaining = MAX_FILE_ITEM_BYTES;
        let mut backing_bytes = 0;
        let mut seen = std::collections::HashSet::with_capacity(items.len().min(MAX_FILE_ITEMS));
        let mut keep = [false; MAX_FILE_ITEMS];
        let mut accepted = 0;
        for (item, slot) in items.iter().zip(&mut keep) {
            if !item.valid(snapshot.line_count) || !seen.insert(&item.fingerprint) {
                continue;
            }
            let bytes = item.label.len()
                + item.detail.len()
                + item.kind.len()
                + item.fingerprint.len()
                + item.actions.len() * 10;
            if let Some(left) = remaining.checked_sub(bytes) {
                remaining = left;
                *slot = true;
                accepted += 1;
                backing_bytes += item.label.capacity()
                    + item.detail.capacity()
                    + item.kind.capacity()
                    + item.fingerprint.capacity()
                    + item.actions.capacity() * size_of::<Vim9FileAction>();
            }
        }
        // Reuse a valid immutable snapshot unless spare capacity would
        // keep an oversized provider allocation alive.
        if accepted != items.len() || backing_bytes > MAX_FILE_ITEM_BYTES {
            snapshot.file_items = items
                .iter()
                .zip(keep)
                .filter_map(|(item, keep)| keep.then_some(item))
                .cloned()
                .collect();
        }
    }

    // Match JVide's first-word filters. A symbol named test_login must
    // never take the place of the runnable declaration under [test.
    fn in_group(&self, token: &str) -> bool {
        match token {
            "test" | "symbol" | "diagnostic" | "hunk" => self.kind == token,
            "git" => self.kind == "hunk",
            "error" | "warning" | "info" | "hint" => {
                self.kind == "diagnostic"
                    && self
                        .detail
                        .split_whitespace()
                        .any(|w| w.eq_ignore_ascii_case(token))
            }
            "failed" | "done" | "running" | "timeout" | "cancelled" => {
                self.kind == "test"
                    && self
                        .detail
                        .split_whitespace()
                        .any(|w| w.eq_ignore_ascii_case(token))
            }
            _ => true,
        }
    }

    fn available(snapshot: &Vim9Snapshot, symbols_only: bool) -> bool {
        Vim9SimpleQuery::file_results(snapshot)
            && local_file(&snapshot.file)
            && (!symbols_only || supported(snapshot, Vim9WorkbenchAction::SimpleTreesitterPick))
    }
}

fn valid_fingerprint(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// The exact identity to recheck in Vim. No pick opens a path from the
/// query or executes text from the snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Vim9WorkbenchPick {
    Buffer {
        target_buffer: i64,
        target_name: String,
        target_modified: bool,
    },
    Diagnostic {
        diagnostic: Vim9Diagnostic,
    },
    Quickfix {
        quickfix: Box<Vim9QuickfixPick>,
    },
    FileItem {
        file_item: Box<Vim9FileItem>,
        #[serde(skip)]
        file: String,
        #[serde(skip)]
        root: String,
    },
}

// Only plain text maps to local results. Vimrc's Problems picker owns
// provider (@name), exact code (#code), and current-buffer (%) operators.
// Treating these as words could select a diagnostic whose text merely
// mentions the operator, before Vim has evaluated the filter.
fn direct_filter(query: &str) -> Option<(&str, &str)> {
    let (prefix, term) = query.split_at_checked(1)?;
    let term = term.trim();
    if prefix == "[" {
        return Some((prefix, term));
    }
    if term.is_empty() {
        return None;
    }
    match prefix {
        "%" | "&" | "@" => Some((prefix, term)),
        "=" if !term
            .split_whitespace()
            .any(|word| word == "%" || (word.len() > 1 && word.starts_with(['@', '#']))) =>
        {
            Some((prefix, term))
        }
        _ => None,
    }
}

fn local_file(name: &str) -> bool {
    name.starts_with('/')
        && !name.ends_with('/')
        && name.len() <= 4 * 4096
        && name.chars().count() <= 4096
        && !name.contains(char::is_control)
}

fn valid_diagnostic(d: &Vim9Diagnostic) -> bool {
    local_file(&d.filename)
        && (1..=i32::MAX as u64).contains(&d.line)
        && (1..=i32::MAX as u64).contains(&d.column)
        && d.kind.len() <= 4 * 32
        && d.kind.chars().count() <= 32
        && !d.kind.contains(char::is_control)
        && d.text.len() <= 4 * 2048
        && d.text.chars().count() <= 2048
        && !d.text.contains('\0')
}

impl Vim9QuickfixItem {
    fn valid(&self, root: &str, count: usize) -> bool {
        let file = Path::new(&self.file);
        (1..=count.min(MAX_QUICKFIX_ITEMS)).contains(&self.index)
            && valid_fingerprint(&self.fingerprint)
            && local_file(&self.file)
            && file != Path::new(root)
            && file.starts_with(root)
            && !file.components().any(|part| part == Component::ParentDir)
            && (1..=i32::MAX as u64).contains(&self.line)
            && (1..=i32::MAX as u64).contains(&self.column)
            && self.kind.len() <= 4 * 32
            && self.kind.chars().count() <= 32
            && !self.kind.contains(char::is_control)
            && self.text.len() <= 4 * 2048
            && self.text.chars().count() <= 2048
            && !self.text.contains('\0')
    }
}

impl Vim9Quickfix {
    fn valid_list(&self, root: &str) -> bool {
        (1..=i32::MAX as u64).contains(&self.list_id)
            && self.changedtick <= i64::MAX as u64
            && root.starts_with('/')
            && root.len() <= 4 * 4096
            && !root.contains(char::is_control)
            && Path::new(root).file_name().is_some()
    }

    pub(super) fn bound_results(&mut self, root: &str, enabled: bool) {
        if !enabled || !self.valid_list(root) {
            self.list_id = 0;
            self.changedtick = 0;
            self.items = Vec::new();
            return;
        }
        let mut remaining = MAX_QUICKFIX_BYTES;
        let mut seen = std::collections::HashSet::new();
        self.items.truncate(MAX_QUICKFIX_ITEMS);
        self.items.shrink_to(MAX_QUICKFIX_ITEMS);
        self.items.retain(|row| {
            if !row.valid(root, self.count) || !seen.insert(row.index) {
                return false;
            }
            let size = row.file.len() + row.text.len() + row.kind.len() + row.fingerprint.len();
            let Some(left) = remaining.checked_sub(size) else {
                return false;
            };
            remaining = left;
            true
        });
    }
}

fn supported(snapshot: &Vim9Snapshot, action: Vim9WorkbenchAction) -> bool {
    !snapshot.workbench.remote.connected
        && snapshot
            .capabilities
            .iter()
            .any(|id| id == action.capability())
}

fn in_source(d: &Vim9Diagnostic, snapshot: &Vim9Snapshot) -> bool {
    d.filename == snapshot.file && (snapshot.line_count == 0 || d.line <= snapshot.line_count)
}

// Keep only the visible references. Inserting after equal scores preserves
// Vim's order, including ties at the cut-off. An exact hit cannot be beaten.
fn ranked<T>(
    items: &[T],
    limit: usize,
    mut score: impl FnMut(&T) -> Option<u8>,
) -> impl Iterator<Item = &T> {
    let limit = limit.min(MAX_PICKS);
    let mut best = Vec::with_capacity(limit);
    for item in items.iter().take(MAX_ITEMS) {
        if best.len() == limit && best.last().is_none_or(|&(rank, _)| rank == 0) {
            break;
        }
        let Some(rank) = score(item) else { continue };
        let at = best.partition_point(|&(other, _)| other <= rank);
        if at < limit {
            if best.len() == limit {
                best.pop();
            }
            best.insert(at, (rank, item));
        }
    }
    best.into_iter().map(|(_, item)| item)
}

// Lowercase a field as a whole so contextual mappings such as final sigma
// never depend on adjacent fields in the search context.
fn lowercase<'a>(buffer: &'a mut String, value: &str) -> &'a str {
    if value.is_ascii() {
        buffer.clear();
        buffer.push_str(value);
        buffer.make_ascii_lowercase();
    } else {
        *buffer = value.to_lowercase();
    }
    buffer
}

// Only prepare context if a query word is missing from the primary label.
fn score<'a>(
    term: &str,
    words: &[&str],
    primary: &str,
    context: impl FnOnce() -> &'a str,
) -> Option<u8> {
    if primary == term {
        return Some(0);
    }
    if primary.starts_with(term) {
        return Some(1);
    }
    let mut missing = words
        .iter()
        .filter(|word| !primary.contains(**word))
        .peekable();
    if missing.peek().is_none() {
        return Some(2);
    }
    let context = context();
    missing.all(|word| context.contains(*word)).then_some(3)
}

fn severity(kind: &str) -> &str {
    match kind {
        "e" => "error",
        "w" => "warning",
        "i" => "info",
        "n" => "note",
        "h" => "hint",
        _ => kind,
    }
}

impl Vim9WorkbenchPick {
    pub(super) fn search(query: &str, snapshot: &Vim9Snapshot, limit: usize) -> Vec<Self> {
        let Some((prefix, term)) = direct_filter(query) else {
            return Vec::new();
        };
        let term = term.to_lowercase();
        let words: Vec<_> = term.split_whitespace().collect();
        let mut primary = String::new();
        let mut context = String::new();
        let mut field = String::new();
        match prefix {
            "[" | "@" if Vim9FileItem::available(snapshot, prefix == "@") => {
                let items = &snapshot.file_items[..snapshot.file_items.len().min(MAX_FILE_ITEMS)];
                ranked(items, limit, |row| {
                    if !row.valid(snapshot.line_count)
                        || (prefix == "@" && row.kind != "symbol")
                        || (prefix == "[" && !row.in_group(words.first().copied().unwrap_or("")))
                    {
                        return None;
                    }
                    // A bare "[" lists the first valid rows in provider order.
                    if term.is_empty() {
                        return Some(0);
                    }
                    let label = lowercase(&mut primary, &row.label);
                    score(&term, &words, label, || {
                        context.clear();
                        let _ = write!(
                            context,
                            "{} {} {}:{}",
                            row.kind,
                            lowercase(&mut field, &row.detail),
                            row.line,
                            row.column
                        );
                        context.as_str()
                    })
                })
                .map(|item| Self::FileItem {
                    file_item: Box::new(item.clone()),
                    file: snapshot.file.clone(),
                    root: snapshot.root.clone(),
                })
                .collect()
            }
            "%" if supported(snapshot, Vim9WorkbenchAction::SimpleBuffers) => {
                ranked(&snapshot.buffers, limit, |b| {
                    if !(1..=i64::from(i32::MAX)).contains(&b.id)
                        || b.id == snapshot.buffer
                        || b.current
                        || !local_file(&b.name)
                    {
                        return None;
                    }
                    let path = lowercase(&mut primary, &b.name);
                    let (_, name) = path.rsplit_once('/')?;
                    score(&term, &words, name, || path)
                })
                .map(|b| Self::Buffer {
                    target_buffer: b.id,
                    target_name: b.name.clone(),
                    target_modified: b.modified,
                })
                .collect()
            }
            "=" if supported(snapshot, Vim9WorkbenchAction::SimpleProblems) => {
                ranked(&snapshot.diagnostics, limit, |d| {
                    if !in_source(d, snapshot) || !valid_diagnostic(d) {
                        return None;
                    }
                    let label = lowercase(&mut primary, &d.text);
                    score(&term, &words, label, || {
                        context.clear();
                        let kind = severity(lowercase(&mut field, &d.kind));
                        let _ = write!(context, "{kind} {}:{}", d.line, d.column);
                        context.as_str()
                    })
                })
                .map(|d| Self::Diagnostic {
                    diagnostic: d.clone(),
                })
                .collect()
            }
            "&" if Vim9SimpleQuery::quickfix_results(snapshot)
                && snapshot.quickfix.valid_list(&snapshot.root) =>
            {
                let list = &snapshot.quickfix;
                let rows = &list.items[..list.items.len().min(MAX_QUICKFIX_ITEMS)];
                ranked(rows, limit, |row| {
                    if !row.valid(&snapshot.root, list.count) {
                        return None;
                    }
                    let label = lowercase(&mut primary, &row.text);
                    score(&term, &words, label, || {
                        context.clear();
                        context.push_str(severity(lowercase(&mut field, &row.kind)));
                        let _ = write!(
                            context,
                            " {}:{}:{}",
                            lowercase(&mut field, &row.file),
                            row.line,
                            row.column
                        );
                        context.as_str()
                    })
                })
                .map(|row| Self::Quickfix {
                    quickfix: Box::new(Vim9QuickfixPick {
                        list_id: list.list_id,
                        changedtick: list.changedtick,
                        index: row.index,
                        fingerprint: row.fingerprint.clone(),
                        root: snapshot.root.clone(),
                        item: row.clone(),
                    }),
                })
                .collect()
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn valid_for(&self, query: &str, source: i64) -> bool {
        if !Vim9SimpleQuery::valid_text(query) {
            return false;
        }
        match (self, direct_filter(query)) {
            (
                Self::Buffer {
                    target_buffer,
                    target_name,
                    ..
                },
                Some(("%", _)),
            ) => {
                (1..=i64::from(i32::MAX)).contains(target_buffer)
                    && *target_buffer != source
                    && local_file(target_name)
            }
            (
                Self::FileItem {
                    file_item, file, ..
                },
                Some((prefix @ ("[" | "@"), _)),
            ) => {
                local_file(file)
                    && file_item.valid(i32::MAX as u64)
                    && (prefix != "@" || file_item.kind == "symbol")
            }
            (Self::Diagnostic { diagnostic }, Some(("=", _))) => valid_diagnostic(diagnostic),
            (Self::Quickfix { quickfix }, Some(("&", _))) => {
                quickfix.item.valid(&quickfix.root, MAX_QUICKFIX_ITEMS)
                    && quickfix.index == quickfix.item.index
                    && quickfix.fingerprint == quickfix.item.fingerprint
            }
            _ => false,
        }
    }

    pub(super) fn is_current(&self, snapshot: &Vim9Snapshot, query: &str) -> bool {
        match self {
            Self::FileItem {
                file_item,
                file,
                root,
            } => {
                Vim9FileItem::available(snapshot, query.starts_with('@'))
                    && *file == snapshot.file
                    && *root == snapshot.root
                    && file_item.valid(snapshot.line_count)
                    && snapshot
                        .file_items
                        .iter()
                        .take(MAX_FILE_ITEMS)
                        .any(|item| item == file_item.as_ref())
            }
            Self::Buffer {
                target_buffer,
                target_name,
                target_modified,
            } => {
                supported(snapshot, Vim9WorkbenchAction::SimpleBuffers)
                    && snapshot.buffers.iter().take(MAX_ITEMS).any(|b| {
                        b.id == *target_buffer
                            && !b.current
                            && b.name == *target_name
                            && b.modified == *target_modified
                    })
            }
            Self::Diagnostic { diagnostic } => {
                supported(snapshot, Vim9WorkbenchAction::SimpleProblems)
                    && in_source(diagnostic, snapshot)
                    && snapshot
                        .diagnostics
                        .iter()
                        .take(MAX_ITEMS)
                        .any(|d| d == diagnostic)
            }
            Self::Quickfix { quickfix } => {
                let list = &snapshot.quickfix;
                Vim9SimpleQuery::quickfix_results(snapshot)
                    && snapshot.root == quickfix.root
                    && list.list_id == quickfix.list_id
                    && list.changedtick == quickfix.changedtick
                    && quickfix.index <= list.count
                    && list
                        .items
                        .iter()
                        .take(MAX_QUICKFIX_ITEMS)
                        .any(|row| row == &quickfix.item)
            }
        }
    }

    pub(super) fn title(&self) -> String {
        let label = match self {
            Self::FileItem { file_item: row, .. } => {
                let kind = if row.detail.is_empty() {
                    &row.kind
                } else {
                    &row.detail
                };
                format!(
                    "{} {}:{} · {}",
                    kind.trim(),
                    row.line,
                    row.column,
                    row.label
                )
            }
            Self::Buffer {
                target_name,
                target_modified,
                ..
            } => {
                let (parent, name) = target_name.rsplit_once('/').unwrap_or(("", target_name));
                let modified = if *target_modified { " [+]" } else { "" };
                let parent = if parent.is_empty() { "/" } else { parent };
                format!("{name}{modified} · {parent}")
            }
            Self::Diagnostic { diagnostic: d } => {
                let kind = if d.kind.is_empty() {
                    "Problem"
                } else {
                    &d.kind
                };
                format!("{kind} {}:{} · {}", d.line, d.column, d.text)
            }
            Self::Quickfix { quickfix } => {
                let row = &quickfix.item;
                let file = Path::new(&row.file)
                    .strip_prefix(&quickfix.root)
                    .unwrap_or_else(|_| Path::new(&row.file));
                format!(
                    "{}:{}:{} · {} {}",
                    file.display(),
                    row.line,
                    row.column,
                    row.kind,
                    row.text
                )
            }
        };
        // Sanitize only presentation. The diagnostic on the wire must still
        // compare equal to Vim's original, including tabs and line breaks.
        let mut chars = label.chars().map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        });
        let mut title: String = chars.by_ref().take(180).collect();
        if chars.next().is_some() {
            title.push('…');
        }
        title
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vim9::{Vim9Buffer, Vim9Command};
    use serde_json::{json, Value};

    fn buffer(id: i64, name: &str) -> Vim9Buffer {
        Vim9Buffer {
            id,
            name: name.into(),
            ..Default::default()
        }
    }

    fn editor() -> Vim9Snapshot {
        let file = "/src/main.rs";
        Vim9Snapshot {
            connected: true,
            mode: "n".into(),
            capabilities: vec![
                "simple_quick_query".into(),
                "simple_buffers".into(),
                "simple_problems".into(),
            ],
            window: 1001,
            buffer: 4,
            changedtick: 7,
            line: 1,
            column: 3,
            line_count: 20,
            file: file.into(),
            buffers: vec![
                buffer(4, file),
                buffer(8, "/src/trymain"),
                buffer(9, "/src/MaIn.py"),
                buffer(10, "/main/lib.py"),
                Vim9Buffer {
                    modified: true,
                    ..buffer(11, "/中文/main")
                },
            ],
            diagnostics: vec![Vim9Diagnostic {
                filename: file.into(),
                line: 7,
                column: 8,
                text: "Unused\n变量\t|quit".into(),
                kind: "W".into(),
            }],
            ..Default::default()
        }
    }

    fn rows(input: &str, state: &Vim9Snapshot, limit: usize) -> Vec<Vim9SimpleQuery> {
        Vim9SimpleQuery::parse(input, state)
            .unwrap()
            .rows(state, limit)
    }

    fn wire(row: &Vim9SimpleQuery, state: &Vim9Snapshot) -> Value {
        let bytes = row.command(state).unwrap().frame(42).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn project() -> Vim9Snapshot {
        let mut state = editor();
        state.root = "/src".into();
        state.capabilities.extend([
            "simple_quick_query_v2".into(),
            "simple_finder_quickfix".into(),
            "simple_quickfix_results".into(),
        ]);
        state.quickfix = Vim9Quickfix {
            list_id: 13,
            changedtick: 8,
            index: 1,
            count: 12,
            items: vec![
                Vim9QuickfixItem {
                    index: 3,
                    file: "/src/lib/example.rs".into(),
                    line: 12,
                    column: 4,
                    text: "First failure".into(),
                    kind: "E".into(),
                    fingerprint: "1".repeat(64),
                },
                Vim9QuickfixItem {
                    index: 9,
                    file: "/src/tests/测试.rs".into(),
                    line: 7,
                    column: 8,
                    text: "Failure\nprivate details".into(),
                    kind: "error".into(),
                    fingerprint: "a".repeat(64),
                },
            ],
            ..Default::default()
        };
        state
    }

    #[test]
    fn quickfix_uses_original_indices_and_sends_only_the_selected_identity() {
        let state = project();
        let choices = rows("&FAILURE", &state, 9);
        assert_eq!(choices.len(), 3);
        assert_eq!(
            choices[0].title(),
            "tests/测试.rs:7:8 · error Failure private details"
        );
        assert_eq!(choices[1].title(), "lib/example.rs:12:4 · E First failure");
        assert_eq!(
            wire(&choices[0], &state),
            json!({
                "id":42, "action":"workbench_pick", "query":"&FAILURE",
                "window":1001, "buffer":4, "changedtick":7, "line":1, "column":3,
                "quickfix":{"list_id":13,"changedtick":8,"index":9,"fingerprint":"a".repeat(64)}
            })
        );
        assert_eq!(wire(&choices[2], &state)["action"], "workbench_query");
        assert_eq!(rows("&error 7:8 测试", &state, 9).len(), 2);
        assert_eq!(rows("&   ", &state, 9).len(), 1);
        assert_eq!(rows("&unused", &state, 9).len(), 1);
        assert!(!rows("&failure", &state, 1)[0].is_direct());
        assert_eq!(
            serde_json::to_value(&state.quickfix).unwrap(),
            json!({"source":"", "title":"", "index":1, "count":12})
        );
        let mut pick = choices[0].command(&state).unwrap();
        if let Vim9Command::WorkbenchPick { query, .. } = &mut pick {
            *query = "=failure".into();
        }
        assert!(pick.frame(1).is_err());
    }

    #[test]
    fn quickfix_stale_selection_cannot_fall_through_to_a_different_match() {
        let state = project();
        let selected = &rows("&failure", &state, 9)[0];
        let mut reordered = state.clone();
        reordered.quickfix.items.reverse();
        reordered.quickfix.index = 3;
        assert_eq!(wire(selected, &state), wire(selected, &reordered));
        for change in [
            (|s: &mut Vim9Snapshot| s.quickfix.list_id += 1) as fn(&mut Vim9Snapshot),
            |s| s.quickfix.changedtick += 1,
            |s| s.quickfix.items[1].fingerprint = "b".repeat(64),
            |s| s.quickfix.items[1].index = 10,
            |s| s.quickfix.items[1].text.clear(),
            |s| s.quickfix.items.truncate(1),
            |s| s.quickfix.count = 1,
            |s| s.root = "/src/tests".into(),
            |s| s.changedtick += 1,
            |s| s.workbench.remote.connected = true,
        ] {
            let mut changed = state.clone();
            change(&mut changed);
            assert!(selected.command(&changed).is_err());
        }
        for capability in ["simple_finder_quickfix", "simple_quickfix_results"] {
            let mut older = state.clone();
            older.capabilities.retain(|id| id != capability);
            assert!(selected.command(&older).is_err());
            let fallback = rows("&failure", &older, 9);
            assert_eq!(fallback.len(), 1);
            assert_eq!(wire(&fallback[0], &older)["action"], "workbench_query");
        }
    }

    #[test]
    fn quickfix_receiver_limits_rows_bytes_and_scope_without_renumbering() {
        let mut state = project();
        let list = &mut state.quickfix;
        list.count = 128;
        let valid = list.items[0].clone();
        list.items = (1..=128)
            .map(|index| Vim9QuickfixItem {
                index,
                ..valid.clone()
            })
            .collect();
        list.items[0].index = 65;
        list.items[1].file = "/src-copy/file".into();
        list.items[2].file = "/src/../secret".into();
        list.items[3].fingerprint = "F".repeat(64);
        list.items[4].line = 0;
        list.items[5].text = "a".repeat(2049);
        list.items[6].index = 8;
        list.bound_results(&state.root, true);
        assert_eq!(list.items.first().unwrap().index, 8);
        assert_eq!(list.items.last().unwrap().index, MAX_QUICKFIX_ITEMS);
        assert_eq!(list.items.len(), 57);
        for row in &mut list.items {
            row.text = "中".repeat(2048);
        }
        list.bound_results(&state.root, true);
        assert_eq!(list.items.len(), 10);
        assert_eq!(rows("&中", &state, usize::MAX).len(), MAX_PICKS + 1);
        state.quickfix.bound_results(&state.root, false);
        assert_eq!(state.quickfix.count, 128);
        assert!(state.quickfix.items.is_empty());
        assert_eq!(state.quickfix.list_id, 0);
    }

    #[test]
    fn bounded_ranking_matches_stable_sort_for_late_hits_and_ties() {
        let items: Vec<_> = (0..MAX_ITEMS + 2).collect();
        for seed in 0usize..8 {
            let score = |&i: &usize| {
                if i >= MAX_ITEMS - 1 {
                    Some(0)
                } else {
                    (!(i + seed).is_multiple_of(5)).then_some(1 + ((i * 7 + seed) % 3) as u8)
                }
            };
            let mut expected: Vec<_> = items
                .iter()
                .take(MAX_ITEMS)
                .filter(|item| score(item).is_some())
                .collect();
            expected.sort_by_key(|item| score(item));
            for limit in [0, 1, 3, MAX_PICKS, usize::MAX] {
                let actual: Vec<_> = ranked(&items, limit, score).collect();
                assert_eq!(actual, expected[..limit.min(MAX_PICKS)]);
            }
        }
        let mut scored = 0;
        let hits: Vec<_> = ranked(&items, 2, |_| {
            scored += 1;
            Some(0)
        })
        .collect();
        assert_eq!(hits, [&0, &1]);
        assert_eq!(scored, 2);
    }

    #[test]
    fn mixed_case_diagnostic_filters_preserve_context_and_original_identity() {
        let mut state = editor();
        let sample = &state.diagnostics[0];
        state.diagnostics = [("ΟΣ", "E"), ("test", "W"), ("İ.PY", "W"), ("I.PY", "E")]
            .into_iter()
            .map(|(text, kind)| Vim9Diagnostic {
                text: text.into(),
                kind: kind.into(),
                ..sample.clone()
            })
            .collect();
        for (query, index) in [
            ("=error ος", 0),
            ("=TEST warning", 1),
            ("=i\u{307}.py 7:8", 2),
            ("=I.PY error", 3),
        ] {
            assert_eq!(
                Vim9WorkbenchPick::search(query, &state, 8),
                [Vim9WorkbenchPick::Diagnostic {
                    diagnostic: state.diagnostics[index].clone()
                }]
            );
        }
        assert!(Vim9WorkbenchPick::search("=i.py warning", &state, 8).is_empty());
    }

    #[test]
    fn ranked_buffers_prioritize_the_basename_and_reserve_the_picker() {
        let mut state = editor();
        let input = "% main ";
        assert!(rows(input, &state, 0).is_empty());
        assert!(!rows(input, &state, 1)[0].is_direct());
        let choices = rows(input, &state, 9);
        assert_eq!(
            choices
                .iter()
                .map(Vim9SimpleQuery::title)
                .collect::<Vec<_>>(),
            [
                "main [+] · /中文",
                "MaIn.py · /src",
                "trymain · /src",
                "lib.py · /main",
                "Buffers · main "
            ]
        );
        assert_eq!(
            wire(&choices[0], &state),
            json!({
                "id":42, "action":"workbench_pick", "query":input,
                "window":1001, "buffer":4, "changedtick":7, "line":1, "column":3,
                "target_buffer":11, "target_name":"/中文/main", "target_modified":true
            })
        );
        assert_eq!(wire(&choices[4], &state)["action"], "workbench_query");
        assert_eq!(rows("%中文 main", &state, 9).len(), 2);
        state
            .buffers
            .extend((20..40).map(|n| buffer(n, &format!("/src/main{n}"))));
        let capped = rows(input, &state, usize::MAX);
        assert_eq!(capped.len(), 9);
        assert!(!capped[8].is_direct());
        assert_eq!(capped[2].title(), "main20 · /src");
    }

    #[test]
    fn diagnostic_results_scope_to_the_current_file_and_preserve_literal_wire_text() {
        let mut state = editor();
        let item = state.diagnostics[0].clone();
        state.diagnostics.extend([
            Vim9Diagnostic {
                filename: "/other.rs".into(),
                ..item.clone()
            },
            Vim9Diagnostic {
                line: 21,
                ..item.clone()
            },
            Vim9Diagnostic {
                column: 0,
                ..item.clone()
            },
            Vim9Diagnostic {
                kind: "invalid\n".into(),
                ..item.clone()
            },
        ]);
        let input = "=warning 7:8 变量 UNUSED";
        let choices = rows(input, &state, 9);
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].title(), "W 7:8 · Unused 变量 |quit");
        assert_eq!(
            wire(&choices[0], &state),
            json!({
                "id":42, "action":"workbench_pick", "query":input,
                "window":1001, "buffer":4, "changedtick":7, "line":1, "column":3,
                "diagnostic":item
            })
        );
        state.diagnostics[0].text = "变量".repeat(1024);
        let title = rows("=变量", &state, 9)[0].title();
        assert!(title.ends_with('…'));
        assert_eq!(title.chars().count(), 181);
    }

    #[test]
    fn fallback_handles_operators_bare_prefixes_remote_and_disabled_providers() {
        let mut state = editor();
        state.diagnostics[0].text = "unused @ruff #F401 %".into();
        for input in [
            "=unused @ruff",
            "=#F401",
            "=% unused",
            "= @ruff #F401",
            "%",
            "%　",
            "=",
            "=  ",
            "!main",
            "@main",
        ] {
            let choices = rows(input, &state, 9);
            assert_eq!(choices.len(), 1, "{input}");
            assert_eq!(wire(&choices[0], &state)["action"], "workbench_query");
        }
        for input in ["%main", "=unused"] {
            let mut current = state.clone();
            let direct = &rows(input, &current, 9)[0];
            assert!(direct.is_direct());
            current.workbench.remote.connected = true;
            assert_eq!(rows(input, &current, 9).len(), 1);
            assert!(direct.command(&current).is_err());
            current.workbench.remote.connected = false;
            current.capabilities.truncate(1);
            assert_eq!(rows(input, &current, 9).len(), 1);
            assert!(direct.command(&current).is_err());
        }
    }

    #[test]
    fn reordering_is_safe_but_replacement_or_source_movement_requires_reselection() {
        let mut state = editor();
        let buffer = &rows("%main", &state, 9)[0];
        let diagnostic = &rows("=unused", &state, 9)[0];
        let expected = wire(buffer, &state);
        state.buffers.reverse();
        assert_eq!(wire(buffer, &state), expected);
        state.buffers[0].modified = false;
        assert!(buffer.command(&state).is_err());
        state.buffers[0].modified = true;
        state.buffers[0].name.push_str(".old");
        assert!(buffer.command(&state).is_err());
        state.diagnostics[0].text.push('!');
        assert!(diagnostic.command(&state).is_err());
        let mut current = editor();
        current.column += 1;
        for row in [buffer, diagnostic] {
            assert!(row.unavailable_reason(&current).is_some());
            assert!(row.command(&current).is_err());
        }
    }

    #[test]
    fn invalid_targets_cannot_become_direct_commands() {
        let mut state = editor();
        state.buffers = vec![
            buffer(0, "/main"),
            buffer(i64::MAX, "/main"),
            buffer(4, "/main"),
            buffer(9, "remote:///main"),
            buffer(10, "/main/"),
            buffer(11, "/main\n"),
            buffer(12, &format!("/main{}", "a".repeat(4096))),
        ];
        assert_eq!(rows("%main", &state, 9).len(), 1);
        let pick = rows("=unused", &state, 9)[0].command(&state).unwrap();
        for invalid in ["%unused", "=", "= ", "=\n", "=#unused", "=unused %"] {
            let mut changed = pick.clone();
            if let Vim9Command::WorkbenchPick { query, .. } = &mut changed {
                *query = invalid.into();
            }
            assert!(changed.frame(1).is_err(), "{invalid:?}");
        }
    }
}
