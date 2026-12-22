//! Native Quick Open results use only metadata already published by Vim.
//! Keep a copy of each selected identity, never a live buffer/quickfix index.

use super::{Vim9Diagnostic, Vim9SimpleQuery, Vim9Snapshot, Vim9WorkbenchAction, MAX_ITEMS};
use serde::Serialize;

const MAX_PICKS: usize = 8;

/// The exact identity to recheck in Vim. Neither kind opens a path from the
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
}

// Only plain text maps to local results. Vimrc's Problems picker owns
// provider (@name), exact code (#code), and current-buffer (%) operators.
// Treating these as words could select a diagnostic whose text merely
// mentions the operator, before Vim has evaluated the filter.
fn direct_filter(query: &str) -> Option<(&str, &str)> {
    let (prefix, term) = query.split_at_checked(1)?;
    let term = term.trim();
    if term.is_empty() {
        return None;
    }
    match prefix {
        "%" => Some((prefix, term)),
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

// Sort only references, preserving Vim's order for ties. Clone at most the
// visible items even for a full snapshot of long paths or diagnostics.
fn ranked<T>(items: &[T], limit: usize, score: impl Fn(&T) -> Option<u8>) -> Vec<&T> {
    let mut matches: Vec<_> = items
        .iter()
        .take(MAX_ITEMS)
        .filter_map(|item| score(item).map(|rank| (rank, item)))
        .collect();
    matches.sort_by_key(|pair| pair.0);
    matches
        .into_iter()
        .take(limit.min(MAX_PICKS))
        .map(|(_, item)| item)
        .collect()
}

// Literal, case-insensitive terms can span the main label and its context.
fn score(term: &str, words: &[&str], primary: &str, context: &str) -> Option<u8> {
    if primary == term {
        Some(0)
    } else if primary.starts_with(term) {
        Some(1)
    } else if words.iter().all(|word| primary.contains(word)) {
        Some(2)
    } else if words
        .iter()
        .all(|word| primary.contains(word) || context.contains(word))
    {
        Some(3)
    } else {
        None
    }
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
        match prefix {
            "%" if supported(snapshot, Vim9WorkbenchAction::SimpleBuffers) => {
                ranked(&snapshot.buffers, limit, |b| {
                    if !(1..=i64::from(i32::MAX)).contains(&b.id)
                        || b.id == snapshot.buffer
                        || b.current
                        || !local_file(&b.name)
                    {
                        return None;
                    }
                    let path = b.name.to_lowercase();
                    let (_, name) = path.rsplit_once('/')?;
                    score(&term, &words, name, &path)
                })
                .into_iter()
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
                    let kind = d.kind.to_lowercase();
                    let context = format!("{} {}:{}", severity(&kind), d.line, d.column);
                    score(&term, &words, &d.text.to_lowercase(), &context)
                })
                .into_iter()
                .map(|d| Self::Diagnostic {
                    diagnostic: d.clone(),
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
            (Self::Diagnostic { diagnostic }, Some(("=", _))) => valid_diagnostic(diagnostic),
            _ => false,
        }
    }

    pub(super) fn is_current(&self, snapshot: &Vim9Snapshot) -> bool {
        match self {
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
        }
    }

    pub(super) fn title(&self) -> String {
        let label = match self {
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
