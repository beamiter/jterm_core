//! Shared Quick Open and Go to line input policy. Locations are data, never Ex
//! commands; resolving a query only reads the immutable project index.

use super::{
    Vim9Command, Vim9FileAction, Vim9ProjectFile, Vim9ProjectSnapshot, Vim9Snapshot,
    Vim9WorkbenchPick,
};

const MAX_QUERY_CHARS: usize = 256;
const MAX_POSITION: u64 = i32::MAX as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Activation {
    Open,
    Peek,
    File(Vim9FileAction),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PickerRoute {
    SinglePrefix(&'static str),
    PeekText,
}

/// A Vimrc picker or direct result. Cache this object with the row until the
/// input changes, so a background snapshot cannot retarget an activation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vim9SimpleQuery {
    route: PickerRoute,
    query: Option<String>,
    window: i64,
    buffer: i64,
    changedtick: u64,
    line: u64,
    column: u64,
    target: Option<Box<Vim9WorkbenchPick>>,
    activation: Activation,
}

impl Vim9SimpleQuery {
    pub(super) const CAPABILITY: &'static str = "simple_quick_query";

    pub(super) const EXTENDED: &'static str = "simple_quick_query_v2";
    pub(super) const QUICKFIX_RESULTS: &'static str = "simple_quickfix_results";

    pub(super) const FILE_PICKER: &'static str = "simple_quick_query_v3";
    pub(super) const FILE_RESULTS: &'static str = "simple_file_results";
    pub(super) const FILE_ACTIONS: &'static str = "simple_file_actions";
    pub(super) const FILE_PEEK: &'static str = "simple_file_peek";

    /// The full Vim picker remains available with native file metadata disabled.
    pub fn file_picker(snapshot: &Vim9Snapshot) -> bool {
        snapshot.connected
            && !snapshot.workbench.remote.connected
            && !snapshot.workbench.large_file
            && Self::supported(snapshot)
            && snapshot
                .capabilities
                .iter()
                .any(|id| id == Self::FILE_PICKER)
            && snapshot
                .capabilities
                .iter()
                .any(|id| id == super::Vim9WorkbenchAction::SimpleInspector.capability())
    }

    pub fn file_results(snapshot: &Vim9Snapshot) -> bool {
        Self::file_picker(snapshot)
            && snapshot
                .capabilities
                .iter()
                .any(|id| id == Self::FILE_RESULTS)
    }

    /// Older bridges may support the & picker without publishing local rows.
    pub fn quickfix_results(snapshot: &Vim9Snapshot) -> bool {
        snapshot.connected
            && !snapshot.workbench.remote.connected
            && Self::extended(snapshot)
            && snapshot
                .capabilities
                .iter()
                .any(|id| id == Self::QUICKFIX_RESULTS)
            && snapshot
                .capabilities
                .iter()
                .any(|id| id == super::Vim9WorkbenchAction::SimpleFinderQuickfix.capability())
    }

    /// Older Vimrc sessions retain literal filename syntax for the new prefixes.
    pub fn extended(snapshot: &Vim9Snapshot) -> bool {
        Self::supported(snapshot) && snapshot.capabilities.iter().any(|id| id == Self::EXTENDED)
    }

    pub fn supported(snapshot: &Vim9Snapshot) -> bool {
        snapshot
            .capabilities
            .iter()
            .any(|id| id == Self::CAPABILITY)
    }

    fn extra_route(input: &str) -> Option<&'static str> {
        Some(match input.as_bytes().first()? {
            b']' => "Compare Git ref",
            b'$' => "Git commits",
            b'+' => "Search changed files",
            b'&' => "Quickfix",
            b'\'' => "Recent files",
            b'?' => "Key bindings",
            _ => return None,
        })
    }

    pub(super) fn route(input: &str) -> Option<&'static str> {
        Some(match input.as_bytes().first()? {
            b'[' => "JVide file inspector",
            b'@' => "Document symbols",
            b'#' => "Workspace symbols",
            b'!' => "Search text",
            b'=' => "Problems",
            b'~' if !input.contains('/') => "Windows",
            b'%' => "Buffers",
            b'^' => "TODOs",
            b',' => "Recent edits",
            b';' => "Task output",
            b'*' => "Related files",
            _ => return Self::extra_route(input),
        })
    }

    // Older Vim sessions interpret "!!word" as a search for "!word".
    // Keep "! !word" available for that literal search in either session.
    fn picker_route(input: &str, snapshot: &Vim9Snapshot) -> Option<PickerRoute> {
        if input.starts_with("!!")
            && snapshot
                .capabilities
                .iter()
                .any(|id| id == super::Vim9WorkbenchAction::SimplePeekText.capability())
        {
            return Some(PickerRoute::PeekText);
        }
        Self::route(input).map(PickerRoute::SinglePrefix)
    }

    pub(super) fn valid_text(input: &str) -> bool {
        input.len() <= MAX_QUERY_CHARS * 4
            && input.chars().count() <= MAX_QUERY_CHARS
            && !input.contains(char::is_control)
    }

    /// Parse before resolving file locations, using the original input.
    /// `None` leaves the existing file/command picker in control. A recognized
    /// but invalid query stays a disabled result and cannot open a file.
    pub fn parse(input: &str, snapshot: &Vim9Snapshot) -> Option<Self> {
        let route = Self::picker_route(input, snapshot)?;
        if input.starts_with('[') && !Self::file_picker(snapshot) {
            return None;
        }
        if Self::extra_route(input).is_some() && !Self::extended(snapshot) {
            return None;
        }
        Self::supported(snapshot).then(|| Self {
            route,
            query: Self::valid_text(input).then(|| input.to_owned()),
            window: snapshot.window,
            buffer: snapshot.buffer,
            changedtick: snapshot.changedtick,
            line: snapshot.line,
            column: snapshot.column,
            target: None,
            activation: Activation::Open,
        })
    }

    /// Expand a typed query against this snapshot only. Reserve the final
    /// slot for the full Vimrc picker, including when there are no matches.
    pub fn rows(&self, snapshot: &Vim9Snapshot, limit: usize) -> Vec<Self> {
        if limit == 0 {
            return Vec::new();
        }
        let mut picker = self.clone();
        picker.target = None;
        picker.activation = Activation::Open;
        let mut rows = Vec::new();
        if limit > 1 {
            if let Ok(query) = picker.checked_query(snapshot) {
                for target in Vim9WorkbenchPick::search(query, snapshot, limit - 1) {
                    rows.push(Self {
                        target: Some(Box::new(target)),
                        ..picker.clone()
                    });
                }
            }
        }
        rows.push(picker);
        rows
    }

    pub fn is_direct(&self) -> bool {
        self.target.is_some()
    }

    /// Pin a read-only preview to the same row. Vim renders the context from
    /// its live buffer, including unsaved edits, without sending it as metadata.
    pub fn peek(&self, snapshot: &Vim9Snapshot) -> Option<Self> {
        if !matches!(
            self.target.as_deref(),
            Some(Vim9WorkbenchPick::FileItem { .. })
        ) || !Self::can_peek(snapshot)
            || self.checked_query(snapshot).is_err()
        {
            return None;
        }
        let mut row = self.clone();
        row.activation = Activation::Peek;
        Some(row)
    }

    fn available_actions(&self, snapshot: &Vim9Snapshot) -> Vec<Vim9FileAction> {
        let Some(Vim9WorkbenchPick::FileItem { file_item, .. }) = self.target.as_deref() else {
            return Vec::new();
        };
        if !Self::can_peek(snapshot)
            || !snapshot
                .capabilities
                .iter()
                .any(|id| id == Self::FILE_ACTIONS)
        {
            return Vec::new();
        }
        file_item
            .actions
            .iter()
            .copied()
            .filter(|op| op.kind() == file_item.kind)
            .collect()
    }

    /// Resolve against the originally displayed result, never a new row index.
    pub fn file_actions(&self, snapshot: &Vim9Snapshot) -> Vec<Vim9FileAction> {
        if self.activation != Activation::Open || self.checked_query(snapshot).is_err() {
            return Vec::new();
        }
        self.available_actions(snapshot)
    }

    pub fn file_action(&self, action: Vim9FileAction, snapshot: &Vim9Snapshot) -> Option<Self> {
        self.file_actions(snapshot).contains(&action).then(|| Self {
            activation: Activation::File(action),
            ..self.clone()
        })
    }

    fn can_peek(snapshot: &Vim9Snapshot) -> bool {
        Self::file_results(snapshot)
            && snapshot.capabilities.iter().any(|id| id == Self::FILE_PEEK)
            && snapshot
                .capabilities
                .iter()
                .any(|id| id == super::Vim9WorkbenchAction::SimpleFileItems.capability())
    }

    pub fn title(&self) -> String {
        if let Some(target) = &self.target {
            return target.title();
        }
        let (label, prefix_len) = match self.route {
            PickerRoute::SinglePrefix(label) => (label, 1),
            PickerRoute::PeekText => ("Peek project text", 2),
        };
        // Strip only the negotiated ASCII prefix from the display text.
        // The command keeps the original query intact.
        let text = self
            .query
            .as_deref()
            .map_or("", |s| s[prefix_len..].trim_start_matches(' '));
        if text.is_empty() {
            label.to_owned()
        } else {
            format!("{label} · {text}")
        }
    }

    fn checked_query(&self, snapshot: &Vim9Snapshot) -> Result<&str, &'static str> {
        if !snapshot.connected || !Self::supported(snapshot) {
            return Err("Quick Open is no longer available in Vim");
        }
        if snapshot.waiting_for_input || snapshot.mode != "n" {
            return Err("Return to Vim Normal mode before opening a picker");
        }
        if !(1..=i64::from(i32::MAX)).contains(&self.window)
            || self.window != snapshot.window
            || !(1..=i64::from(i32::MAX)).contains(&self.buffer)
            || self.buffer != snapshot.buffer
            || self.changedtick > i64::MAX as u64
            || self.changedtick != snapshot.changedtick
            || !(1..=MAX_POSITION).contains(&self.line)
            || self.line != snapshot.line
            || !(1..=MAX_POSITION).contains(&self.column)
            || self.column != snapshot.column
        {
            return Err("The Vim source changed. Reopen Quick Open");
        }
        let query = self
            .query
            .as_deref()
            .ok_or("Enter up to 256 characters without control characters")?;
        if Self::picker_route(query, snapshot) != Some(self.route) {
            return Err("The Vim picker changed. Reopen Quick Open");
        }
        if self.activation == Activation::Peek && !Self::can_peek(snapshot) {
            return Err("The JVide preview is no longer available");
        }
        if let Activation::File(operation) = self.activation {
            if !self.available_actions(snapshot).contains(&operation) {
                return Err("The selected JVide action is no longer available");
            }
        }
        if query.starts_with('[') && !Self::file_picker(snapshot) {
            return Err("The JVide file picker is no longer available");
        }
        if self
            .target
            .as_ref()
            .is_some_and(|target| !target.is_current(snapshot, query))
        {
            return Err("The Vim target changed. Reopen Quick Open");
        }
        if Self::extra_route(query).is_some() && !Self::extended(snapshot) {
            return Err("Extended Quick Open is no longer available in Vim");
        }
        Ok(query)
    }

    pub fn unavailable_reason(&self, snapshot: &Vim9Snapshot) -> Option<&'static str> {
        self.checked_query(snapshot).err()
    }

    pub fn command(&self, snapshot: &Vim9Snapshot) -> Result<Vim9Command, &'static str> {
        let query = self.checked_query(snapshot)?.to_owned();
        if let Some(target) = &self.target {
            if let Activation::File(operation) = self.activation {
                return Ok(Vim9Command::WorkbenchFileAction {
                    operation,
                    query,
                    window: self.window,
                    buffer: self.buffer,
                    changedtick: self.changedtick,
                    line: self.line as i64,
                    column: self.column as i64,
                    target: target.as_ref().clone(),
                });
            }
            if self.activation == Activation::Peek {
                return Ok(Vim9Command::WorkbenchPeek {
                    query,
                    window: self.window,
                    buffer: self.buffer,
                    changedtick: self.changedtick,
                    line: self.line as i64,
                    column: self.column as i64,
                    target: target.as_ref().clone(),
                });
            }
            return Ok(Vim9Command::WorkbenchPick {
                query,
                window: self.window,
                buffer: self.buffer,
                changedtick: self.changedtick,
                line: self.line as i64,
                column: self.column as i64,
                target: target.as_ref().clone(),
            });
        }
        Ok(Vim9Command::WorkbenchQuery {
            query,
            window: self.window,
            buffer: self.buffer,
            changedtick: self.changedtick,
            line: self.line as i64,
            column: self.column as i64,
        })
    }
}

/// Parse a one-based line and optional UTF-8 byte column. Whitespace around
/// numbers is allowed; signs, zero, overflow and command text are not.
pub fn parse_vim9_location(value: &str) -> Result<(u64, Option<u64>), &'static str> {
    fn number(value: &str) -> Option<u64> {
        let value = value.trim();
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        value
            .parse::<u64>()
            .ok()
            .filter(|number| (1..=MAX_POSITION).contains(number))
    }
    if value.contains(['\r', '\n', '\0']) {
        return Err("Enter a single-line position, for example 42:8.");
    }
    let mut parts = value.trim().split(':');
    let line = parts
        .next()
        .and_then(number)
        .ok_or("Enter a line from 1 to 2147483647, optionally followed by :byte-column.")?;
    let column = parts
        .next()
        .map(|part| number(part).ok_or("The byte column must be from 1 to 2147483647."))
        .transpose()?;
    if parts.next().is_some() {
        return Err("Use line or line:byte-column, for example 42:8.");
    }
    Ok((line, column))
}

/// A validated picker query, tied to the index snapshot used to interpret
/// literal colon filenames. Cache it with the matching rows, and reconcile the
/// input before activation so a delayed event cannot use an earlier location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vim9QuickOpenQuery {
    pub file_query: String,
    pub location: Option<(u64, Option<u64>)>,
    pub current_buffer: bool,
}

impl Vim9QuickOpenQuery {
    /// Build a typed navigation action. Current-buffer jumps work for unnamed
    /// and modified buffers and do not depend on the project index or a path.
    pub fn command(&self, file: Option<&Vim9ProjectFile>) -> Result<Vim9Command, &'static str> {
        if self.current_buffer {
            let (line, column) = self.location.ok_or("Enter a line or line:byte-column.")?;
            return Ok(Vim9Command::Goto { line, column });
        }
        let path = file
            .ok_or("Choose a matching project file")?
            .path
            .to_str()
            .ok_or("The filename is not valid UTF-8")?;
        let (line, column) = self
            .location
            .map_or((None, None), |(line, column)| (Some(line), column));
        Ok(Vim9Command::Open {
            path: path.to_owned(),
            line,
            column,
        })
    }
}

impl Vim9ProjectSnapshot {
    /// Resolve `path[:line[:byte-column]]` or `:line[:byte-column]` without I/O.
    /// An exact indexed filename (relative, absolute or basename) takes
    /// precedence over location syntax, preserving real colon filenames.
    /// Exact absolute paths are converted to the relative text used by fuzzy
    /// ranking; external/unindexed paths remain the explicit Open action's job.
    pub fn quick_open_query(&self, value: &str) -> Result<Vim9QuickOpenQuery, &'static str> {
        if value.contains(['\r', '\n', '\0']) {
            return Err("Enter a single-line filename or position.");
        }
        let value = value.trim();
        if value.chars().count() > MAX_QUERY_CHARS {
            return Err("Quick Open accepts up to 256 characters.");
        }
        let normalize = |query: &str| {
            self.files
                .iter()
                .find(|file| file.path.to_str() == Some(query))
                .map_or_else(
                    || query.strip_prefix("./").unwrap_or(query).to_owned(),
                    |file| file.relative.clone(),
                )
        };
        // The ./ escape belongs to the picker syntax. Strip it before
        // testing either the whole basename or a basename with a location.
        let indexed = |name: &str| {
            self.files.iter().any(|file| {
                file.relative == name
                    || file.path.file_name().and_then(|s| s.to_str()) == Some(name)
            })
        };
        let literal = normalize(value);
        if indexed(&literal) {
            return Ok(Vim9QuickOpenQuery {
                file_query: literal,
                location: None,
                current_buffer: false,
            });
        }
        if let Some(position) = value.strip_prefix(':') {
            return Ok(Vim9QuickOpenQuery {
                file_query: String::new(),
                location: Some(parse_vim9_location(position)?),
                current_buffer: true,
            });
        }
        let Some((prefix, last)) = value.rsplit_once(':') else {
            return Ok(Vim9QuickOpenQuery {
                file_query: literal,
                location: None,
                current_buffer: false,
            });
        };
        let prefix_query = normalize(prefix.trim());
        if indexed(&prefix_query) {
            return Ok(Vim9QuickOpenQuery {
                file_query: prefix_query,
                location: Some(parse_vim9_location(last)?),
                current_buffer: false,
            });
        }
        // Only a numeric-looking penultimate segment is a line number. Other
        // colons remain in the path, e.g. `src/a:b.rs:42`. Include incomplete
        // and signed numbers here so they report errors instead of opening a
        // different file at the trailing number.
        let (path, position) = match prefix.rsplit_once(':') {
            Some((path, line))
                if line.trim().is_empty()
                    || line.trim().starts_with(['+', '-'])
                    || line.trim().bytes().all(|byte| byte.is_ascii_digit()) =>
            {
                (path, &value[path.len() + 1..])
            }
            _ => (prefix, last),
        };
        if path.trim().is_empty() {
            return Err("Enter a filename before :line, or use :line for the current buffer.");
        }
        Ok(Vim9QuickOpenQuery {
            file_query: normalize(path.trim()),
            location: Some(parse_vim9_location(position)?),
            current_buffer: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::path::Path;
    use std::sync::Arc;

    fn project(names: &[&str]) -> Vim9ProjectSnapshot {
        Vim9ProjectSnapshot {
            files: Arc::new(
                names
                    .iter()
                    .map(|name| Vim9ProjectFile {
                        path: Path::new("/project").join(name),
                        relative: (*name).into(),
                    })
                    .collect(),
            ),
            ..Default::default()
        }
    }

    fn editor() -> Vim9Snapshot {
        Vim9Snapshot {
            connected: true,
            mode: "n".into(),
            capabilities: vec!["simple_quick_query".into()],
            window: 1001,
            buffer: 4,
            changedtick: 7,
            line: 9,
            column: 13,
            ..Default::default()
        }
    }

    #[test]
    fn simple_queries_preserve_data_and_leave_ordinary_navigation_alone() {
        let mut state = editor();
        for text in [
            "",
            "main",
            ">save",
            ":42:8",
            "./@main",
            "~/src",
            "~alice/src",
            "a/b:4",
            "+foo",
        ] {
            assert!(Vim9SimpleQuery::parse(text, &state).is_none(), "{text}");
        }
        for prefix in "@#!=~%^,;*".chars() {
            let input = prefix.to_string();
            let row = Vim9SimpleQuery::parse(&input, &state).unwrap();
            assert!(!row.title().is_empty());
            assert!(row.command(&state).is_ok());
        }
        let input = "@  中文 |quit \"\\  ";
        let row = Vim9SimpleQuery::parse(input, &state).unwrap();
        assert_eq!(row.title(), "Document symbols · 中文 |quit \"\\  ");
        let frame = row.command(&state).unwrap().frame(42).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&frame).unwrap(),
            json!({"id":42,"action":"workbench_query","query":input,
                "window":1001,"buffer":4,"changedtick":7,"line":9,"column":13})
        );
        state.capabilities = vec!["simple_quick_open".into()];
        assert!(Vim9SimpleQuery::parse(input, &state).is_none());
        assert!(row.command(&state).is_err());
    }

    #[test]
    fn project_text_preview_strips_only_the_display_prefix() {
        let mut state = editor();
        state.capabilities.push("simple_peek_text".into());
        state.capabilities.push("simple_resume_peek".into());
        for (input, title) in [
            ("!!", "Peek project text"),
            ("!!价格🦀", "Peek project text · 价格🦀"),
            ("!!  中文 | quit  ", "Peek project text · 中文 | quit  "),
            ("!!!foo", "Peek project text · !foo"),
            ("! !foo", "Search text · !foo"),
            ("!词", "Search text · 词"),
        ] {
            let row = Vim9SimpleQuery::parse(input, &state).unwrap();
            let rows = row.rows(&state, 8);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].title(), title);
            let frame = rows[0].command(&state).unwrap().frame(1).unwrap();
            let data = serde_json::from_slice::<Value>(&frame).unwrap();
            assert_eq!(data["action"], "workbench_query");
            assert_eq!(data["query"], input);
        }
        let invalid = Vim9SimpleQuery::parse("!!词\n", &state).unwrap();
        assert_eq!(invalid.title(), "Peek project text");
        assert!(invalid.command(&state).is_err());
        state.capabilities.remove(0);
        assert!(Vim9SimpleQuery::parse("!!", &state).is_none());
    }

    #[test]
    fn cached_double_bang_queries_never_switch_between_search_and_preview() {
        let old = editor();
        let mut new = old.clone();
        new.capabilities.push("simple_peek_text".into());
        let search = Vim9SimpleQuery::parse("!!价格", &old).unwrap();
        assert_eq!(search.title(), "Search text · !价格");
        assert!(search.command(&old).is_ok());
        assert!(search.command(&new).is_err());
        let preview = Vim9SimpleQuery::parse("!!价格", &new).unwrap();
        assert!(preview.unavailable_reason(&old).is_some());
        assert!(preview.command(&old).is_err());
        let literal = Vim9SimpleQuery::parse("! !价格", &new).unwrap();
        assert_eq!(literal.title(), "Search text · !价格");
        assert!(literal.command(&old).is_ok());
    }

    #[test]
    fn extended_queries_require_an_opt_in_at_lookup_and_activation() {
        let old = editor();
        let mut new = old.clone();
        new.capabilities.push("simple_quick_query_v2".into());
        for prefix in "]$+&'?".chars() {
            let query = format!("{prefix}源 | quit");
            assert!(Vim9SimpleQuery::parse(&query, &old).is_none());
            assert!(Vim9SimpleQuery::parse(&format!("./{query}"), &new).is_none());
            let row = Vim9SimpleQuery::parse(&query, &new).unwrap();
            assert!(row.command(&old).is_err());
            let frame = row.command(&new).unwrap().frame(1).unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&frame).unwrap()["query"],
                query
            );
        }
        new.capabilities.remove(0);
        assert!(!Vim9SimpleQuery::extended(&new));
    }

    #[test]
    fn simple_queries_never_retarget_a_stale_row() {
        let row = Vim9SimpleQuery::parse("!text", &editor()).unwrap();
        let changes: [fn(&mut Vim9Snapshot); 8] = [
            |s| s.connected = false,
            |s| s.waiting_for_input = true,
            |s| s.mode = "i".into(),
            |s| s.window += 1,
            |s| s.buffer += 1,
            |s| s.changedtick += 1,
            |s| s.line += 1,
            |s| s.column += 1,
        ];
        for change in changes {
            let mut state = editor();
            change(&mut state);
            assert!(row.unavailable_reason(&state).is_some());
            assert!(row.command(&state).is_err());
        }
    }

    #[test]
    fn malformed_queries_cannot_become_paths_or_cross_the_wire() {
        let state = editor();
        let text = format!("#{}", "🦀".repeat(255));
        let row = Vim9SimpleQuery::parse(&text, &state).unwrap();
        assert!(row.command(&state).unwrap().frame(1).is_ok());
        for input in [
            "#\0",
            "#\n",
            "#\r",
            "#\t",
            "#\x7f",
            "#\u{80}",
            &format!("{text}x"),
            ">save",
            "~foo/src",
        ] {
            if input.starts_with('#') {
                let invalid = Vim9SimpleQuery::parse(input, &state).unwrap();
                assert_eq!(invalid.title(), "Workspace symbols");
                assert!(invalid.command(&state).is_err());
            }
            let mut direct = row.command(&state).unwrap();
            if let Vim9Command::WorkbenchQuery { query, .. } = &mut direct {
                *query = input.into();
            }
            assert!(direct.frame(1).is_err());
        }
    }

    #[test]
    fn shared_positions_reject_invalid_or_executable_text() {
        assert_eq!(parse_vim9_location(" 42 : 8 "), Ok((42, Some(8))));
        assert_eq!(parse_vim9_location("2147483647"), Ok((MAX_POSITION, None)));
        assert_eq!(parse_vim9_location("001:002"), Ok((1, Some(2))));
        for invalid in [
            "",
            "0",
            "-1",
            "+2",
            "2:",
            ":2",
            "2:0",
            "2:3:4",
            "２",
            "1|quit",
            "1:2\n",
            "2147483648",
            "1:2147483648",
            "18446744073709551616",
        ] {
            assert!(parse_vim9_location(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn fuzzy_and_absolute_targets_carry_typed_locations() {
        let project = project(&["src/main.rs", "文档/数据 |%.rs", "src/a:b.rs"]);
        for (text, name, line, column) in [
            ("src/mrs:42:8", "src/main.rs", 42, Some(8)),
            ("/project/src/main.rs:20", "src/main.rs", 20, None),
            ("./src/main.rs: 7 : 3", "src/main.rs", 7, Some(3)),
            ("数据:3:4", "文档/数据 |%.rs", 3, Some(4)),
            ("src/a:b.rs:2", "src/a:b.rs", 2, None),
        ] {
            let parsed = project.quick_open_query(text).unwrap();
            assert_eq!(parsed.location, Some((line, column)));
            assert!(!parsed.current_buffer);
            let matches = project.matches(&parsed.file_query, 20);
            assert_eq!(matches[0].relative, name);
            let Vim9Command::Open {
                path,
                line: actual_line,
                column: actual_column,
            } = parsed.command(matches.first()).unwrap()
            else {
                panic!("expected Open")
            };
            assert_eq!(path, format!("/project/{name}"));
            assert_eq!(actual_line, Some(line));
            assert_eq!(actual_column, column);
        }
    }

    #[test]
    fn current_buffer_navigation_does_not_need_files_or_a_successful_index() {
        let project = Vim9ProjectSnapshot {
            scanning: true,
            error: Some("rg unavailable".into()),
            ..Default::default()
        };
        for value in [":42", ":42:8", " : 42 : 8 "] {
            let parsed = project.quick_open_query(value).unwrap();
            assert!(parsed.current_buffer);
            assert!(parsed.file_query.is_empty());
            assert!(matches!(
                parsed.command(None),
                Ok(Vim9Command::Goto { line: 42, .. })
            ));
        }
    }

    #[test]
    fn exact_colon_filenames_win_over_location_syntax() {
        let project = project(&["src/main.rs:42", "src/main.rs", ":12", "notes:0", "a:1:2"]);
        for value in [
            "src/main.rs:42",
            "main.rs:42",
            "./src/main.rs:42",
            "/project/src/main.rs:42",
            ":12",
            "notes:0",
            "a:1:2",
        ] {
            let parsed = project.quick_open_query(value).unwrap();
            assert!(!parsed.current_buffer, "{value}");
            assert_eq!(parsed.location, None, "{value}");
            let matches = project.matches(&parsed.file_query, 20);
            assert!(matches!(
                parsed.command(matches.first()),
                Ok(Vim9Command::Open {
                    line: None,
                    column: None,
                    ..
                })
            ));
        }
        let colon = project.quick_open_query("src/main.rs:42:9").unwrap();
        assert_eq!(colon.file_query, "src/main.rs:42");
        assert_eq!(colon.location, Some((9, None)));
    }

    #[test]
    fn escaped_picker_prefix_preserves_nested_colon_filenames() {
        let project = project(&["src/@notes", "src/@notes:42"]);
        for (input, line) in [("./@notes:42", None), ("./@notes:42:7", Some(7))] {
            assert!(Vim9SimpleQuery::parse(input, &editor()).is_none());
            let parsed = project.quick_open_query(input).unwrap();
            assert_eq!(parsed.file_query, "@notes:42");
            let matches = project.matches(&parsed.file_query, 10);
            assert!(matches!(
                parsed.command(matches.first()),
                Ok(Vim9Command::Open { path, line: actual, column: None })
                    if path == "/project/src/@notes:42" && actual == line
            ));
        }
    }

    #[test]
    fn invalid_suffixes_and_unmatched_queries_cannot_dispatch() {
        let project = project(&["src/main.rs"]);
        for invalid in [
            ":",
            ":0",
            ":1:",
            "::1",
            "src/main.rs:",
            "src/main.rs:0",
            "src/main.rs:-1",
            "src/main.rs:+1",
            "src/main.rs:1:0",
            "src/main.rs:1:2147483648",
            "src/main.rs:1:2|quit",
            "src/main.rs::2",
            "src/main.rs:0:2",
            "src/main.rs:1\n",
            "src/main.rs:1\0",
            "src/main.rs:abc",
        ] {
            assert!(project.quick_open_query(invalid).is_err(), "{invalid:?}");
        }
        assert!(project.quick_open_query(&"界".repeat(257)).is_err());
        assert!(project.quick_open_query(&"界".repeat(256)).is_ok());
        let query = project.quick_open_query("missing:8").unwrap();
        assert!(query
            .command(project.matches(&query.file_query, 20).first())
            .is_err());
    }
}
