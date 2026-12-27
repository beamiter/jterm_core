//! A native Vim 9 editor session shared by the five terminal workbenches.
//!
//! The frontend owns a real PTY; Vim owns all text, undo, modes and buffers.
//! This module transports a small typed command vocabulary, editor state and
//! opt-in buffer-origin GUI paint frames. It never reconstructs the document,
//! GUI colors or editor commands from terminal output.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender, TrySendError};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[path = "vim9_project.rs"]
mod project;
pub use project::{Vim9ProjectFile, Vim9ProjectIndex, Vim9ProjectSnapshot};

#[path = "vim9_navigation.rs"]
mod navigation;
pub use navigation::{parse_vim9_location, Vim9QuickOpenQuery, Vim9SimpleQuery};

#[path = "vim9_picks.rs"]
mod picks;
pub use picks::{Vim9FileAction, Vim9FileItem, Vim9QuickfixPick, Vim9WorkbenchPick};

#[cfg(test)]
#[path = "vim9_file_tests.rs"]
mod file_tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "vim9_benchmarks.rs"]
mod benchmarks;

#[path = "vim9_palette.rs"]
mod palette;
pub use palette::{vim9_palette_matches, vim9_palette_query, Vim9PaletteCommand};

#[path = "vim9_workspace.rs"]
mod workspace;
pub use workspace::{Vim9WorkbenchFocus, Vim9WorkspaceState, Vim9WorkspaceStateStore};

#[path = "vim9_workbench.rs"]
mod workbench;
pub use workbench::{
    Vim9WorkbenchAction, Vim9WorkbenchDiagnostics, Vim9WorkbenchGit, Vim9WorkbenchLsp,
    Vim9WorkbenchPlugins, Vim9WorkbenchRemote, Vim9WorkbenchSection, Vim9WorkbenchState,
    Vim9WorkbenchStatusline, Vim9WorkbenchTask, Vim9WorkbenchTree,
};

#[path = "vim9_render.rs"]
mod render;
#[path = "vim9_wire.rs"]
mod wire;
pub use render::{
    Vim9DisplayRow, Vim9IndentGuide, Vim9RenderCompletion, Vim9RenderCursor, Vim9RenderFrame,
    Vim9RenderMarginRow, Vim9RenderPopup, Vim9RenderRect, Vim9RenderRun, Vim9RenderStyle,
    Vim9RenderWindow,
};

#[path = "vim9_compatibility.rs"]
mod compatibility;
pub use compatibility::{Vim9CompatibilityReason, Vim9RenderDiagnostics};

#[path = "vim9_render_watch.rs"]
mod render_watch;
pub use render_watch::{Vim9RenderCancel, Vim9RenderUpdate, Vim9RenderWaitError, Vim9RenderWatch};

#[path = "vim9_cursor.rs"]
mod cursor;
pub use cursor::{Vim9CursorAppearance, Vim9CursorBlink, Vim9CursorShape};

#[path = "vim9_gui.rs"]
mod gui;
pub use gui::{
    Vim9BufferPosition, Vim9PixelRect, Vim9RenderAnchor, Vim9RenderMetrics, Vim9UiConfig,
};

#[path = "vim9_entry.rs"]
mod entry;
pub use entry::{explicit_ide_target, shell_vim_request, Vim9EntryRequest, Vim9EntryTrigger};

#[path = "vim9_shell.rs"]
mod shell;
pub use shell::{shell_argv_eligible, Vim9ShellIntegration, VIM9_SHELL_EXEC};

#[path = "vim9_shell_host.rs"]
mod shell_host;
pub use shell_host::{
    forward_shell_vim, set_shell_vim_wake, take_shell_vim_requests, Vim9ShellCompletion,
    Vim9ShellInvocation,
};

#[path = "vim9_scroll.rs"]
mod scroll;
pub use scroll::{Vim9ScrollAccumulator, Vim9ScrollAnimation};

#[path = "vim9_viewport.rs"]
mod viewport;
pub use viewport::{Vim9ProjectedRun, Vim9Viewport, Vim9ViewportAnchor};

#[path = "vim9_pixel_scroll.rs"]
mod pixel_scroll;
pub use pixel_scroll::Vim9PixelScroll;

/// Source-bound primary-pointer phases. No arbitrary Vim keys or Ex commands.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Vim9PointerPhase {
    Press,
    Drag,
    Release,
}

/// Only these actions can be directed to a Vim-owned completion list.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Vim9CompletionAction {
    Select,
    Accept,
    Previous,
    Next,
}

const PROTOCOL: u64 = 1;
/// Native paint negotiated at authentication. Version 8 adds closed-fold
/// display rows and version 9 wrapped continuation rows; the bridge keeps
/// older peers on their previous contracts.
const RENDER_PROTOCOL: u64 = 9;
const MAX_FRAME: usize = 1024 * 1024;
const MAX_COMMAND: usize = 64 * 1024;
const MAX_PENDING: usize = 64;
const MAX_ITEMS: usize = 256;
const TICK: Duration = Duration::from_millis(20);
const AUTH_TIMEOUT: Duration = Duration::from_secs(3);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);

const RUNTIME: crate::vendored_script::VendoredScript = crate::vendored_script::VendoredScript {
    name: "vim9-ide-bridge.vim",
    source: include_str!("../runtime/vim9/bridge.vim"),
};

/// Arguments and environment are separate, with no shell evaluation.
#[derive(Clone)]
pub struct Vim9Launch {
    pub program: String,
    pub args: Vec<String>,
    /// Child-local `KEY=value` entries, suitable for VTE's spawn environment.
    pub env: Vec<String>,
    pub cwd: PathBuf,
}

impl std::fmt::Debug for Vim9Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vim9Launch")
            .field("program", &self.program)
            .field("argument_count", &self.args.len())
            .field("cwd", &self.cwd)
            .field("env", &"[child-local bridge credentials]")
            .finish()
    }
}

impl Vim9Launch {
    /// For PTY adapters with an argv API but no per-child environment API.
    /// `env` receives each value as one argument, so shell metacharacters in a
    /// project path or Vim executable never become executable shell syntax.
    pub fn argv(&self) -> Vec<String> {
        let mut argv = vec!["/usr/bin/env".into()];
        argv.extend(self.env.iter().cloned());
        argv.push(self.program.clone());
        argv.extend(self.args.iter().cloned());
        argv
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Vim9Buffer {
    pub id: i64,
    pub name: String,
    pub modified: bool,
    pub current: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Vim9Diagnostic {
    pub filename: String,
    pub line: u64,
    pub column: u64,
    pub text: String,
    pub kind: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Vim9Build {
    pub running: bool,
    pub command: String,
    pub exit_code: Option<i32>,
    /// A bounded tail for the native build-output surface.
    pub output: Vec<String>,
    pub cancelled: bool,
    pub truncated: usize,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Vim9Search {
    pub running: bool,
    pub query: String,
    pub count: usize,
    pub truncated: usize,
    /// Ripgrep uses 0 for matches, 1 for no matches, and >1 for errors.
    /// A job that could not be started publishes -1.
    pub exit_code: i32,
    pub errors: Vec<String>,
    pub options: Vim9SearchOptions,
    /// Cancellation retains the previous quickfix list, not partial matches.
    pub cancelled: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Vim9SearchCase {
    /// Ignore case unless the query includes an uppercase character.
    #[default]
    Smart,
    Sensitive,
    Ignore,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Vim9SearchOptions {
    pub case: Vim9SearchCase,
    pub regex: bool,
    pub whole_word: bool,
    /// One optional ripgrep glob, passed as a single literal argv value.
    pub glob: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Vim9Navigation {
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

/// Identity of Vim's current quickfix list. The combined diagnostics may also
/// contain entries from a window location list or language server.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct Vim9Quickfix {
    pub source: String,
    pub title: String,
    /// One-based position in the actual quickfix list, zero when it is empty.
    pub index: usize,
    pub count: usize,
    // Keep the optional native picker data out of the serialized summary.
    #[serde(skip_serializing)]
    pub list_id: u64,
    #[serde(skip_serializing)]
    pub changedtick: u64,
    #[serde(skip_serializing)]
    pub items: Vec<Vim9QuickfixItem>,
}

/// One local quickfix result. Index is one-based in the original Vim list,
/// including any rows the bridge excluded from its bounded projection.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Vim9QuickfixItem {
    pub index: usize,
    pub file: String,
    pub line: u64,
    pub column: u64,
    pub kind: String,
    pub text: String,
    pub fingerprint: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Vim9Snapshot {
    pub connected: bool,
    /// Source identity for commands originating in a native command palette.
    pub buffer: i64,
    pub window: i64,
    pub changedtick: u64,
    pub mode: String,
    pub file: String,
    pub root: String,
    pub cwd: String,
    pub filetype: String,
    pub encoding: String,
    pub line: u64,
    pub column: u64,
    pub line_count: u64,
    pub window_count: usize,
    /// A save awaits Vim's SafeState event after queued or partially decoded input.
    pub waiting_for_input: bool,
    pub modified: bool,
    pub buffers: Vec<Vim9Buffer>,
    pub diagnostics: Vec<Vim9Diagnostic>,
    pub build: Vim9Build,
    pub search: Vim9Search,
    pub navigation: Vim9Navigation,
    pub quickfix: Vim9Quickfix,
    /// Current-file metadata shared by all five hosts. No buffer text is cloned
    /// when the UI reads a fresh snapshot.
    pub file_items: Arc<[Vim9FileItem]>,
    pub workbench: Vim9WorkbenchState,
    /// Available optional semantic commands; for example `definition`.
    pub capabilities: Vec<String>,
    pub error: Option<String>,
    pub pending: usize,
    pub buffers_truncated: bool,
    pub diagnostics_truncated: bool,
    /// Independently published native buffer paint data. Cloning a metadata
    /// snapshot does not copy the visible text. Only authenticated render
    /// events may populate this field, never a metadata JSON property.
    #[serde(skip)]
    pub render: Option<Arc<Vim9RenderFrame>>,
}

/// Only these operations can cross the host/editor boundary. In particular
/// there is no `eval`, `ex` or `normal` catch-all. Build is an explicit user
/// action whose shell semantics belong to Vim's configured build workflow.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Vim9Command {
    Open {
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        line: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        column: Option<u64>,
    },
    Save,
    SaveAll,
    Buffer {
        buffer: i64,
    },
    Goto {
        line: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        column: Option<u64>,
    },
    CloseBuffer {
        buffer: i64,
    },
    /// Resolve the current buffer in Vim after preceding queued navigation.
    CloseCurrentBuffer,
    ReopenBuffer,
    NextBuffer,
    PreviousBuffer,
    /// Traverse the current Vim window's native jumplist without mappings.
    NavigateBack,
    NavigateForward,
    Split {
        vertical: bool,
    },
    Build {
        command: String,
    },
    /// Save all modified buffers, then build only if every write succeeds.
    SaveAndBuild {
        command: String,
    },
    CancelBuild,
    Search {
        query: String,
    },
    SearchWithOptions {
        query: String,
        options: Vim9SearchOptions,
    },
    CancelSearch,
    Definition,
    Hover,
    References,
    Rename {
        name: String,
    },
    Format,
    /// A fixed provider action, bound to the source snapshot used when the
    /// palette action is activated.
    /// There is no arbitrary command or executable string on this interface.
    Workbench {
        command: Vim9WorkbenchAction,
        window: i64,
        buffer: i64,
        changedtick: u64,
        /// One-based Vim cursor line and UTF-8 byte column.
        line: i64,
        column: i64,
    },
    /// Bind a debugger action to the exact stop or launch shown in the menu.
    WorkbenchDebug {
        command: Vim9WorkbenchAction,
        debug_epoch: u64,
        window: i64,
        buffer: i64,
        changedtick: u64,
        line: i64,
        column: i64,
    },
    /// A prefixed Quick Open query. The query is an argument to a fixed
    /// Vimrc provider, bound to the source of the native result row.
    WorkbenchQuery {
        query: String,
        window: i64,
        buffer: i64,
        changedtick: u64,
        line: i64,
        column: i64,
    },
    /// A specific native Quick Open result. Vim checks both the source and
    /// the selected item against its live state before moving the cursor.
    WorkbenchPick {
        query: String,
        window: i64,
        buffer: i64,
        changedtick: u64,
        line: i64,
        column: i64,
        #[serde(flatten)]
        target: Vim9WorkbenchPick,
    },
    /// Open JVide's file picker on a validated row. A separate command
    /// prevents an older bridge from interpreting a preview as a jump.
    WorkbenchPeek {
        query: String,
        window: i64,
        buffer: i64,
        changedtick: u64,
        line: i64,
        column: i64,
        #[serde(flatten)]
        target: Vim9WorkbenchPick,
    },
    /// Intentionally distinct from pick and preview. Never downgrade a rejected action.
    WorkbenchFileAction {
        operation: Vim9FileAction,
        query: String,
        window: i64,
        buffer: i64,
        changedtick: u64,
        line: i64,
        column: i64,
        #[serde(flatten)]
        target: Vim9WorkbenchPick,
    },
    NextDiagnostic,
    PreviousDiagnostic,
    /// Scroll an existing window without focusing it or evaluating user text.
    /// Positive counts move the viewport down. Hosts retain fractional input
    /// and coalesce it before sending at most 120 lines in one request.
    Scroll {
        window: i64,
        lines: i32,
    },
    /// Subscribe to buffer-origin GUI paint frames, independently of PTY
    /// output. Existing hosts remain unchanged until they explicitly opt in.
    SetRender {
        enabled: bool,
    },
    /// A precision-scroll transaction bound to the sampled source and view.
    ScrollView {
        window: i64,
        buffer: i64,
        changedtick: u64,
        topline: u64,
        leftcol: usize,
        /// Smoothscroll offset of the sampled topline (render protocol 9).
        skipcol: usize,
        lines: i32,
    },
    /// A standard primary click/character drag using captured source bytes.
    Pointer {
        window: i64,
        buffer: i64,
        changedtick: u64,
        line: u64,
        byte_column: usize,
        gesture: u64,
        phase: Vim9PointerPhase,
    },
    /// The index is in the filtered list, never a source byte or a row in
    /// a subsequently rendered page. Vim validates the live list again.
    CompletionInput {
        menu_id: u64,
        index: usize,
        motion: Vim9CompletionAction,
    },
    Snapshot,
    Quit,
}

impl Vim9Command {
    fn frame(&self, id: u64) -> io::Result<Vec<u8>> {
        match self {
            Self::Workbench { command, .. } if command.group() == Some("debug") => {
                return Err(invalid(
                    "Debugger action requires its original stop identity",
                ));
            }
            Self::WorkbenchDebug {
                command,
                debug_epoch,
                ..
            } if command.group() != Some("debug")
                || !(1..=i32::MAX as u64).contains(debug_epoch) =>
            {
                return Err(invalid("Invalid debugger action"));
            }
            Self::WorkbenchQuery { query, .. }
                if Vim9SimpleQuery::route(query).is_none()
                    || !Vim9SimpleQuery::valid_text(query) =>
            {
                return Err(invalid("Invalid Quick Open query"));
            }
            Self::WorkbenchFileAction {
                operation,
                target,
                query,
                ..
            } if !query.starts_with('[')
                || !matches!(target, Vim9WorkbenchPick::FileItem { file_item, .. }
                    if file_item.kind == operation.kind() && file_item.actions.contains(operation)) =>
            {
                return Err(invalid("Invalid JVide file action"));
            }
            Self::WorkbenchPeek { target, .. }
                if !matches!(target, Vim9WorkbenchPick::FileItem { .. }) =>
            {
                return Err(invalid("Only file items support source preview"));
            }
            Self::WorkbenchFileAction {
                query,
                buffer,
                target,
                ..
            }
            | Self::WorkbenchPeek {
                query,
                buffer,
                target,
                ..
            }
            | Self::WorkbenchPick {
                query,
                buffer,
                target,
                ..
            } if !target.valid_for(query, *buffer) => {
                return Err(invalid("Invalid Quick Open target"));
            }
            Self::Workbench {
                window,
                buffer,
                changedtick,
                line,
                column,
                ..
            }
            | Self::WorkbenchDebug {
                window,
                buffer,
                changedtick,
                line,
                column,
                ..
            }
            | Self::WorkbenchQuery {
                window,
                buffer,
                changedtick,
                line,
                column,
                ..
            }
            | Self::WorkbenchFileAction {
                window,
                buffer,
                changedtick,
                line,
                column,
                ..
            }
            | Self::WorkbenchPeek {
                window,
                buffer,
                changedtick,
                line,
                column,
                ..
            }
            | Self::WorkbenchPick {
                window,
                buffer,
                changedtick,
                line,
                column,
                ..
            } if !(1..=i64::from(i32::MAX)).contains(window)
                || !(1..=i64::from(i32::MAX)).contains(buffer)
                || *changedtick > i64::MAX as u64
                || !(1..=i64::from(i32::MAX)).contains(line)
                || !(1..=i64::from(i32::MAX)).contains(column) =>
            {
                return Err(invalid("Invalid source-bound workbench action"));
            }
            Self::ScrollView {
                window,
                buffer,
                changedtick,
                topline,
                leftcol,
                skipcol,
                lines,
            } if *window <= 0
                || *buffer <= 0
                || *changedtick > i64::MAX as u64
                || *topline == 0
                || *topline > i32::MAX as u64
                || *leftcol > i32::MAX as usize
                || *skipcol > i32::MAX as usize
                || *lines == 0
                || lines.unsigned_abs() > 120 =>
            {
                return Err(invalid("Invalid source-bound precision-scroll transaction"));
            }
            Self::CompletionInput { menu_id, index, .. }
                if *menu_id == 0 || *menu_id > i32::MAX as u64 || *index >= 256 =>
            {
                return Err(invalid("Invalid native completion target"));
            }
            Self::Pointer {
                window,
                buffer,
                changedtick,
                line,
                byte_column,
                gesture,
                ..
            } if *window <= 0
                || *buffer <= 0
                || *changedtick > i64::MAX as u64
                || *line == 0
                || *line > i32::MAX as u64
                || *byte_column > 16384
                || *gesture == 0
                || *gesture > i32::MAX as u64 =>
            {
                return Err(invalid("Invalid source-bound pointer transaction"));
            }
            Self::Scroll { window, lines }
                if *window <= 0 || *lines == 0 || lines.unsigned_abs() > 120 =>
            {
                return Err(invalid(
                    "Scroll needs a window and between 1 and 120 signed lines",
                ));
            }
            Self::Open { path, line, column } => {
                if path.is_empty() || path.contains('\0') || *line == Some(0) || *column == Some(0)
                {
                    return Err(invalid(
                        "Open needs a filename and positive line/column numbers",
                    ));
                }
            }
            Self::Buffer { buffer } | Self::CloseBuffer { buffer } if *buffer <= 0 => {
                return Err(invalid("Invalid Vim buffer id"))
            }
            Self::Goto { line, column }
                if *line == 0
                    || *line > i32::MAX as u64
                    || column.is_some_and(|value| value == 0 || value > i32::MAX as u64) =>
            {
                return Err(invalid("Enter a positive line and optional byte column"));
            }
            Self::Search { query } | Self::SearchWithOptions { query, .. }
                if query.is_empty() || query.len() > 4096 || query.contains(['\n', '\r', '\0']) =>
            {
                return Err(invalid(
                    "Enter a single-line search query of at most 4096 bytes",
                ));
            }
            Self::SearchWithOptions { options, .. }
                if options.glob.len() > 4096 || options.glob.contains(['\n', '\r', '\0']) =>
            {
                return Err(invalid(
                    "Enter a single-line file glob of at most 4096 bytes",
                ));
            }
            Self::Rename { name } if name.is_empty() || name.contains(['\n', '\r', '\0']) => {
                return Err(invalid("Enter a single-line symbol name"));
            }
            _ => {}
        }
        let mut value = serde_json::to_value(self).map_err(io::Error::other)?;
        value["id"] = id.into();
        let mut frame = serde_json::to_vec(&value).map_err(io::Error::other)?;
        if frame.len() > MAX_COMMAND {
            return Err(invalid("Vim9 command exceeds the 64 KiB limit"));
        }
        frame.push(b'\n');
        Ok(frame)
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

struct Request {
    id: u64,
    bytes: Vec<u8>,
}

struct Shared {
    entry_id: Option<uuid::Uuid>,
    snapshot: Vim9Snapshot,
    pending: HashSet<u64>,
    pending_scroll_views: HashSet<u64>,
    pending_palette: HashMap<u64, Vim9PaletteCommand>,
    // Kept independently of the UI snapshot: metadata may temporarily hide a
    // frame on a mode change without invalidating the ordered wire baseline.
    render_baseline: Option<Arc<Vim9RenderFrame>>,
    render_revision: u64,
    render_diagnostics: Vim9RenderDiagnostics,
    render_resync: bool,
    render_publisher: render_watch::Publisher,
}

struct SessionInner {
    entry_id: uuid::Uuid,
    launch: Vim9Launch,
    requests: Sender<Request>,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    next_id: AtomicU64,
    wake: UnixStream,
}

impl Drop for SessionInner {
    fn drop(&mut self) {
        // Never join a socket worker on a UI thread. Its poll and socket
        // timeouts are bounded, and it does not hold an owning session Arc.
        self.stop.store(true, Ordering::Release);
        let _ = (&self.wake).write(&[1]);
        set_disconnected(&self.shared, None);
    }
}

/// A cheap cloneable handle. Dropping the last handle disconnects the bridge;
/// the frontend remains responsible for the PTY and graceful close handling.
#[derive(Clone)]
pub struct Vim9Session(Arc<SessionInner>);

/// Native input observes paint and command completion from one worker instant.
/// Keep this snapshot while reconciling a frame: combining an older render
/// with a newer completion status can falsely retire a precision gesture.
#[derive(Clone, Debug, Default)]
pub struct Vim9InputSnapshot {
    pub frame: Option<Arc<Vim9RenderFrame>>,
    pending: HashSet<u64>,
}

impl Vim9InputSnapshot {
    /// Whether the request was pending when `frame` was sampled. Completion
    /// is not success; scroll consumers must still check the frame's ack id.
    pub fn command_pending(&self, id: u64) -> bool {
        self.pending.contains(&id)
    }
}

impl std::fmt::Debug for Vim9Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Do not include connection credentials in debug dumps.
        f.debug_struct("Vim9Session")
            .field("root", &self.root())
            .field("connected", &self.snapshot().connected)
            .finish_non_exhaustive()
    }
}

/// A launcher may opt its managed editors into a specific checkout. Use
/// Vim's startup environment so an explicit -u or --clean keeps precedence.
/// Only the Vim child receives the initialization command. Paths are data.
fn editor_profile(env: &mut Vec<String>, profile: Option<std::ffi::OsString>) -> io::Result<()> {
    let Some(path) = profile.filter(|value| !value.is_empty()) else {
        return Ok(());
    };
    let file = Path::new(&path);
    if !file.is_absolute() || !file.is_file() {
        return Err(invalid(
            "JTERM_VIM9_VIMRC must be an existing absolute file",
        ));
    }
    let value = path_text(file)?;
    if value.contains(char::is_control) {
        return Err(invalid("Vim profile path contains control characters"));
    }
    env.push(format!("JTERM_VIM9_VIMRC={value}"));
    env.push("VIMINIT=execute 'source ' . fnameescape($JTERM_VIM9_VIMRC)".into());
    Ok(())
}

impl Vim9Session {
    /// Prepare a Vim9 workbench for a directory or file, including a new file
    /// in an existing directory. The caller must launch the returned command
    /// in a dedicated PTY, never inject it into an existing shell's input.
    pub fn start(request: Vim9EntryRequest) -> io::Result<Self> {
        let (entry_id, target, shell_launch) = request.into_parts();
        let runtime = RUNTIME.path()?;
        if let Some((program, args)) = shell_launch {
            // A shell invocation owns its exact cwd and argv. Do not climb to
            // a project root, collapse several files, or reinterpret +commands.
            Self::prepare_argv(target, program, args, runtime, entry_id)
        } else {
            let program = find_vim()?;
            let (root, file) = project_target(&target)?;
            Self::prepare(root, file, program, runtime, entry_id)
        }
    }

    fn prepare(
        root: PathBuf,
        file: Option<PathBuf>,
        program: String,
        runtime: PathBuf,
        entry_id: uuid::Uuid,
    ) -> io::Result<Self> {
        let mut args = vec!["-N".into(), "--".into()];
        if let Some(file) = file {
            args.push(path_text(&file)?);
        }
        Self::prepare_argv(root, program, args, runtime, entry_id)
    }

    fn prepare_argv(
        root: PathBuf,
        program: String,
        original_args: Vec<String>,
        runtime: PathBuf,
        entry_id: uuid::Uuid,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let token = uuid::Uuid::new_v4().simple().to_string();
        let mut env = vec![
            format!("JTERM_VIM9_ADDR={}", listener.local_addr()?),
            format!("JTERM_VIM9_TOKEN={token}"),
            format!("JTERM_VIM9_ROOT={}", path_text(&root)?),
        ];
        editor_profile(&mut env, std::env::var_os("JTERM_VIM9_VIMRC"))?;
        let mut args = vec!["-S".into(), path_text(&runtime)?];
        args.extend(original_args);
        let mut launch = Vim9Launch {
            program,
            args,
            env,
            cwd: root.clone(),
        };
        if crate::host::is_flatpak() {
            // The cached runtime lives in the app's host-visible cache. Both
            // the Vim executable and build tools must run in the host namespace,
            // as ordinary terminal sessions already do. `env` forwards only
            // this editor's bootstrap values without global environment writes.
            let argv = crate::host::wrap_argv(&launch.argv(), root.to_str(), &[]);
            launch.program.clone_from(&argv[0]);
            launch.args = argv[1..].to_vec();
            launch.env.clear();
        }
        let shared = Arc::new(Mutex::new(Shared {
            entry_id: Some(entry_id),
            snapshot: Vim9Snapshot {
                root: path_text(&root)?,
                ..Default::default()
            },
            pending: HashSet::new(),
            pending_scroll_views: HashSet::new(),
            pending_palette: HashMap::new(),
            render_baseline: None,
            render_revision: 0,
            render_diagnostics: Vim9RenderDiagnostics::default(),
            render_resync: false,
            render_publisher: render_watch::Publisher::default(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = bounded(MAX_PENDING);
        let (wake, reader) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        reader.set_nonblocking(true)?;
        let worker_shared = shared.clone();
        let worker_stop = stop.clone();
        thread::Builder::new()
            .name("vim9-bridge".into())
            .spawn(move || {
                bridge_worker(listener, token, rx, worker_shared, worker_stop, reader);
            })?;
        Ok(Self(Arc::new(SessionInner {
            entry_id,
            launch,
            requests: tx,
            shared,
            stop,
            next_id: AtomicU64::new(1),
            wake,
        })))
    }

    /// The non-secret identity of this explicit entry, distinct on re-entry.
    pub fn entry_id(&self) -> uuid::Uuid {
        self.0.entry_id
    }

    pub fn is_active(&self) -> bool {
        self.0.shared.lock().entry_id == Some(self.0.entry_id)
    }

    pub fn accepts_entry(&self, entry_id: uuid::Uuid) -> bool {
        self.0.shared.lock().entry_id == Some(entry_id)
    }

    /// Revoke all clones and already queued frames on actual exit. A refused
    /// modified-buffer quit must not call this method.
    pub fn revoke(&self) {
        self.0.stop.store(true, Ordering::Release);
        let _ = (&self.0.wake).write(&[1]);
        set_disconnected(&self.0.shared, None);
    }

    pub fn root(&self) -> &Path {
        &self.0.launch.cwd
    }

    pub fn launch(&self) -> &Vim9Launch {
        &self.0.launch
    }

    pub fn launch_argv(&self) -> Vec<String> {
        self.0.launch.argv()
    }

    /// At most 256 buffers/problems and 1 MiB of state are retained. Network
    /// reads and JSON decoding run on the worker rather than the render path.
    pub fn snapshot(&self) -> Vim9Snapshot {
        self.0.shared.lock().snapshot.clone()
    }

    /// Content-free lifetime counters for accepted native/compatibility paint
    /// and recovery, scoped to this real Vim bridge connection.
    pub fn render_diagnostics(&self) -> Vim9RenderDiagnostics {
        self.0.shared.lock().render_diagnostics.clone()
    }

    /// Cheap access for a frame-rate native paint loop; does not clone the
    /// buffer list, diagnostics, search results or build output.
    pub fn render_snapshot(&self) -> Option<Arc<Vim9RenderFrame>> {
        self.0.shared.lock().snapshot.render.clone()
    }

    /// Subscribe atomically to the current paint and subsequent accepted changes.
    /// Updates coalesce in one slot; the subscription does not retain this session.
    /// Use `input_snapshot()` (not a notification) to reconcile command completion.
    pub fn watch_render(&self) -> io::Result<Vim9RenderWatch> {
        let mut shared = self.0.shared.lock();
        if shared.entry_id != Some(self.0.entry_id) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "Vim entry ended",
            ));
        }
        let frame = shared.snapshot.render.clone();
        shared.render_publisher.subscribe(frame)
    }

    /// Sample native paint and bounded outstanding request IDs under one lock.
    /// This avoids the old-frame/completed-request race without copying editor
    /// buffers, diagnostics or build output. Subsequent worker events cannot
    /// change this snapshot while a frontend reconciles its input state.
    pub fn input_snapshot(&self) -> Vim9InputSnapshot {
        let shared = self.0.shared.lock();
        Vim9InputSnapshot {
            frame: shared.snapshot.render.clone(),
            pending: shared.pending.clone(),
        }
    }

    /// Whether a command accepted by `send()` is queued or awaiting its reply.
    /// This does not clone editor metadata or wait for unrelated requests.
    /// Unknown IDs and disconnected sessions return false; a completed command
    /// may have failed, so this is an ordering check rather than a success flag.
    /// Use `input_snapshot()` when pairing completion with a native paint frame.
    pub fn command_pending(&self, id: u64) -> bool {
        self.0.shared.lock().pending.contains(&id)
    }

    pub fn clear_error(&self) {
        self.0.shared.lock().snapshot.error = None;
    }

    pub fn send(&self, command: Vim9Command) -> io::Result<u64> {
        let id = self.0.next_id.fetch_add(1, Ordering::Relaxed);
        let bytes = command.frame(id)?;
        let mut shared = self.0.shared.lock();
        if shared.entry_id != Some(self.0.entry_id) || !shared.snapshot.connected {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "Vim9 bridge is not connected",
            ));
        }
        if shared.pending.len() >= MAX_PENDING {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Vim is busy; wait for pending editor commands",
            ));
        }
        // Register before enqueue so an immediate reply cannot race the id.
        shared.pending.insert(id);
        if matches!(&command, Vim9Command::ScrollView { .. }) {
            shared.pending_scroll_views.insert(id);
        }
        if let Some(palette) = Vim9PaletteCommand::from_request(&command) {
            shared.pending_palette.insert(id, palette);
        }
        shared.snapshot.pending = shared.pending.len();
        if let Err(error) = self.0.requests.try_send(Request { id, bytes }) {
            shared.pending.remove(&id);
            shared.pending_scroll_views.remove(&id);
            shared.pending_palette.remove(&id);
            shared.snapshot.pending = shared.pending.len();
            let kind = match error {
                TrySendError::Full(_) => io::ErrorKind::WouldBlock,
                TrySendError::Disconnected(_) => io::ErrorKind::NotConnected,
            };
            return Err(io::Error::new(kind, "Vim9 command queue is unavailable"));
        }
        // Wake the socket worker immediately. A full nonblocking wake socket
        // already contains a notification; commands remain in the bounded queue.
        let _ = (&self.0.wake).write(&[1]);
        shared.snapshot.error = None;
        Ok(id)
    }
}

fn path_text(path: &Path) -> io::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid("Vim9 workbench requires UTF-8 paths"))
}

fn find_vim() -> io::Result<String> {
    let configured = match std::env::var("JTERM_VIM9_BIN") {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => {
            if crate::host::is_flatpak() {
                "/usr/bin/vim".into()
            } else {
                "vim".into()
            }
        }
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err(invalid("JTERM_VIM9_BIN must be UTF-8"));
        }
    };
    if crate::host::is_flatpak() {
        if !Path::new(&configured).is_absolute() || configured.contains('\0') {
            return Err(invalid(
                "JTERM_VIM9_BIN must be an absolute host Vim path in Flatpak",
            ));
        }
        // A sandbox's /usr is different from the host's /usr. The host PTY
        // launch reports a missing host executable; do not stat the wrong one.
        return Ok(configured);
    }
    // A native window can itself be launched from an integrated shell. Never
    // feed its PATH shim back into the editor PTY and recursively open windows.
    let path = std::env::var_os("PATH");
    let shim = std::env::var_os("JTERM_VIM9_SHIM_DIR")
        .map(PathBuf::from)
        .or_else(shell::generated_shim_dir);
    if let Some(path) = shell::resolve_vim_program(&configured, path.as_deref(), shim.as_deref())? {
        return path_text(&fs::canonicalize(path)?);
    }
    Err(io::Error::new(io::ErrorKind::NotFound,
        "Vim 9 was not found. Install Vim 9 with +eval, +channel, +job and +timers, or set JTERM_VIM9_BIN to its executable."))
}

fn project_target(target: &Path) -> io::Result<(PathBuf, Option<PathBuf>)> {
    let target = if target.as_os_str().is_empty() {
        Path::new(".")
    } else {
        target
    };
    let absolute = if target.is_absolute() {
        target.to_owned()
    } else {
        std::env::current_dir()?.join(target)
    };
    if absolute.is_dir() {
        return Ok((fs::canonicalize(absolute)?, None));
    }
    let filename = absolute
        .file_name()
        .ok_or_else(|| invalid("Choose a project directory or a file"))?;
    let parent = fs::canonicalize(
        absolute
            .parent()
            .ok_or_else(|| invalid("File has no parent directory"))?,
    )?;
    let file = parent.join(filename);
    if file.exists() && !file.is_file() {
        return Err(invalid("The requested editor target is not a regular file"));
    }
    let root = parent
        .ancestors()
        .find(|dir| {
            [
                ".git",
                "Cargo.toml",
                "package.json",
                "pyproject.toml",
                "CMakeLists.txt",
                "Makefile",
            ]
            .iter()
            .any(|marker| dir.join(marker).exists())
        })
        .unwrap_or(&parent)
        .to_owned();
    Ok((root, Some(file)))
}

/// One level of native project navigation. Frontends should perform filesystem
/// I/O on their worker, and display the cap when a directory has 1024 entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
}

pub fn list_project_directory(path: &Path) -> io::Result<Vec<ProjectEntry>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(path)?.take(1024) {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let file_type = entry.file_type()?;
        let is_dir = file_type.is_dir() || (file_type.is_symlink() && entry.path().is_dir());
        if is_dir || file_type.is_file() || file_type.is_symlink() {
            // Fold once per entry instead of allocating two lowercase
            // names per comparison. Keep the original name for ties.
            entries.push((
                name.to_lowercase(),
                ProjectEntry {
                    path: entry.path(),
                    name,
                    is_dir,
                },
            ));
        }
    }
    entries.sort_unstable_by(|(left, a), (right, b)| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| left.cmp(right))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(entries.into_iter().map(|(_, entry)| entry).collect())
}

fn set_disconnected(shared: &Mutex<Shared>, error: Option<String>) {
    let mut shared = shared.lock();
    shared.entry_id = None;
    let root = std::mem::take(&mut shared.snapshot.root);
    let prior_error = shared.snapshot.error.take();
    shared.snapshot = Vim9Snapshot {
        root,
        error: prior_error,
        ..Default::default()
    };
    shared.snapshot.render = None;
    shared.render_baseline = None;
    shared.render_resync = false;
    shared.snapshot.pending = 0;
    shared.pending.clear();
    shared.pending_scroll_views.clear();
    shared.pending_palette.clear();
    if let Some(error) = error {
        shared.snapshot.error = Some(error);
    }
    let wakers = shared.render_publisher.publish(None, true);
    drop(shared);
    render_watch::dispatch(wakers);
}

fn bridge_worker(
    listener: TcpListener,
    token: String,
    requests: Receiver<Request>,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    wake: UnixStream,
) {
    let started = Instant::now();
    let mut announced_timeout = false;
    let mut connected_once = false;
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, address)) if address.ip().is_loopback() => {
                match connection(stream, &token, &requests, &shared, &stop, &wake) {
                    Ok(authenticated) => {
                        if authenticated {
                            connected_once = true;
                            set_disconnected(&shared, None);
                            // A PTY belongs to one editor. Never replay requests
                            // to a second Vim after the original process exits.
                            break;
                        }
                    }
                    Err((authenticated, error)) => {
                        if authenticated {
                            connected_once = true;
                            set_disconnected(
                                &shared,
                                Some(format!("Vim9 bridge disconnected: {error}")),
                            );
                            break;
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => {
                set_disconnected(&shared, Some(format!("Vim9 bridge: {error}")));
                break;
            }
        }
        if !announced_timeout && started.elapsed() >= STARTUP_TIMEOUT {
            shared.lock().snapshot.error = Some("Vim9 has not connected. Check the editor output and Vim's +channel, +job and +timers features.".into());
            announced_timeout = true;
        }
        thread::sleep(TICK);
    }
    if !connected_once {
        set_disconnected(&shared, None);
    }
}

fn connection(
    mut stream: TcpStream,
    token: &str,
    requests: &Receiver<Request>,
    shared: &Mutex<Shared>,
    stop: &AtomicBool,
    wake: &UnixStream,
) -> Result<bool, (bool, io::Error)> {
    let mut authenticated = false;
    let mut run = || -> io::Result<bool> {
        stream.set_read_timeout(Some(Duration::from_millis(250)))?;
        stream.set_write_timeout(Some(Duration::from_millis(250)))?;
        stream.set_nodelay(true)?;
        let deadline = Instant::now() + AUTH_TIMEOUT;
        let mut pending_bytes = Vec::new();
        let mut chunk = [0_u8; 16 * 1024];
        while !stop.load(Ordering::Acquire) {
            if !authenticated && Instant::now() >= deadline {
                return Ok(false);
            }
            if authenticated {
                // Internal, read-only protocol recovery. ID zero cannot
                // acknowledge a user command and is never written to the PTY.
                let resync = std::mem::take(&mut shared.lock().render_resync);
                if resync {
                    stream.write_all(b"{\"action\":\"render_resync\",\"id\":0}\n")?;
                    let mut state = shared.lock();
                    state.render_diagnostics.recovery_requests =
                        state.render_diagnostics.recovery_requests.saturating_add(1);
                }
                // A fixed budget prevents a producer from starving state reads.
                for request in requests.try_iter().take(8) {
                    if shared.lock().pending.contains(&request.id) {
                        stream.write_all(&request.bytes)?;
                    }
                }
            }
            let timeout = if requests.is_empty() || !authenticated {
                250
            } else {
                0
            };
            if !wait_for_editor(&stream, wake, timeout)? {
                continue;
            }
            let buffered = pending_bytes.len();
            match stream.read(&mut chunk) {
                Ok(0) => return Ok(authenticated),
                Ok(size) => pending_bytes.extend_from_slice(&chunk[..size]),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue
                }
                Err(error) => return Err(error),
            }
            let mut consumed = 0;
            // Prior reads already checked the partial line. Only scan the
            // newly appended bytes, including any coalesced follow-up events.
            for offset in memchr::memchr_iter(b'\n', &pending_bytes[buffered..]) {
                let end = buffered + offset;
                if end - consumed > MAX_FRAME {
                    return Err(invalid("Editor state exceeds the 1 MiB frame limit"));
                }
                let bytes = &pending_bytes[consumed..end];
                consumed = end + 1;
                if !authenticated {
                    let value: Value = serde_json::from_slice(bytes).map_err(io::Error::other)?;
                    if value.get("event").and_then(Value::as_str) != Some("hello")
                        || value.get("protocol").and_then(Value::as_u64) != Some(PROTOCOL)
                        || value.get("token").and_then(Value::as_str) != Some(token)
                    {
                        return Ok(false);
                    }
                    let mut reply = serde_json::to_vec(
                        &json!({"action":"auth","token":token,"protocol":PROTOCOL,"render_protocol":RENDER_PROTOCOL}),
                    )
                    .map_err(io::Error::other)?;
                    reply.push(b'\n');
                    stream.write_all(&reply)?;
                    authenticated = true;
                    let mut state = shared.lock();
                    if state.entry_id.is_none() {
                        return Ok(false);
                    }
                    state.snapshot.connected = true;
                    state.snapshot.error = None;
                } else {
                    let event = EditorEvent::decode(bytes).map_err(io::Error::other)?;
                    apply_event(event, shared)?;
                }
            }
            if consumed > 0 {
                pending_bytes.drain(..consumed);
            }
            if pending_bytes.len() > MAX_FRAME {
                return Err(invalid("Unterminated editor frame exceeds the 1 MiB limit"));
            }
        }
        Ok(authenticated)
    };
    run().map_err(|error| (authenticated, error))
}

/// Sleep on either editor data or newly queued host input. The former 20 ms
/// socket read timeout delayed every wheel event and command arriving at idle.
/// This wakeup is event driven and consumes no extra idle polling budget.
fn wait_for_editor(stream: &TcpStream, mut wake: &UnixStream, timeout: i32) -> io::Result<bool> {
    let mut descriptors = [
        libc::pollfd {
            fd: stream.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: wake.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    // SAFETY: both descriptors remain owned throughout poll; the array has
    // exactly the two initialized entries described by nfds.
    let result = unsafe { libc::poll(descriptors.as_mut_ptr(), descriptors.len() as _, timeout) };
    if result < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    let mut bytes = [0_u8; 128];
    while matches!(wake.read(&mut bytes), Ok(n) if n > 0) {}
    Ok(descriptors[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0)
}

enum EditorEvent {
    State(serde_json::Result<Box<Vim9Snapshot>>),
    Render(serde_json::Result<Vim9RenderFrame>),
    RenderDelta {
        revision: Option<u64>,
        delta: Option<render::RenderDelta>,
    },
    RenderDisabled,
    Response(Value),
    Error(Value),
    Unknown,
}

impl EditorEvent {
    fn decode(bytes: &[u8]) -> serde_json::Result<Self> {
        if let Some(event) = Self::decode_typed(bytes) {
            return Ok(event);
        }
        // Keep the legacy handling of incomplete, old or malformed events,
        // including delta recovery when the revision itself is unavailable.
        serde_json::from_slice::<Value>(bytes).map(Self::from)
    }

    fn decode_typed(bytes: &[u8]) -> Option<Self> {
        let json = std::str::from_utf8(bytes).ok()?;
        // Check even the fields ignored by both the header and the payload.
        // All parsing happens before taking the session lock.
        Some(match wire::event_name(json).ok()? {
            "state" => Self::State(Ok(serde_json::from_str(json).ok()?)),
            "render" => Self::Render(Ok(serde_json::from_str(json).ok()?)),
            "render_delta" => {
                // Separate typed passes avoid buffering all window margins
                // in the intermediate representation used by serde(flatten).
                #[derive(Deserialize)]
                struct Update {
                    revision: Option<u64>,
                    base_revision: u64,
                    row_updates: Vec<render::RenderRow>,
                }
                let update: Update = serde_json::from_str(json).ok()?;
                Self::RenderDelta {
                    revision: update.revision,
                    delta: Some(render::RenderDelta {
                        base_revision: update.base_revision,
                        row_updates: update.row_updates,
                        frame: serde_json::from_str(json).ok()?,
                    }),
                }
            }
            "render_disabled" => Self::RenderDisabled,
            _ => return None,
        })
    }
}

impl From<Value> for EditorEvent {
    fn from(value: Value) -> Self {
        match value.get("event").and_then(Value::as_str) {
            Some("state") => Self::State(serde_json::from_value(value)),
            Some("render") => Self::Render(serde_json::from_value(value)),
            Some("render_delta") => Self::RenderDelta {
                revision: value.get("revision").and_then(Value::as_u64),
                delta: serde_json::from_value(value).ok(),
            },
            Some("render_disabled") => Self::RenderDisabled,
            Some("response") => Self::Response(value),
            Some("error") => Self::Error(value),
            _ => Self::Unknown,
        }
    }
}

fn apply_event(event: impl Into<EditorEvent>, shared: &Mutex<Shared>) -> io::Result<()> {
    let event = event.into();
    let mut shared = shared.lock();
    let mut completed_palette = None;
    if shared.entry_id.is_none() {
        return Ok(());
    }
    let previous_render = shared.snapshot.render.clone();
    match event {
        EditorEvent::State(snapshot) => {
            let mut snapshot = *snapshot.map_err(io::Error::other)?;
            snapshot.buffers_truncated |= snapshot.buffers.len() > MAX_ITEMS;
            snapshot.diagnostics_truncated |= snapshot.diagnostics.len() > MAX_ITEMS;
            // Older or third-party bridges may send an uncapped list. Keep
            // its active tab available when enforcing the receiver's bound.
            if let Some(current) = snapshot.buffers.iter().position(|buffer| buffer.current) {
                if current >= MAX_ITEMS {
                    snapshot.buffers.swap(MAX_ITEMS - 1, current);
                }
            }
            snapshot.buffers.truncate(MAX_ITEMS);
            snapshot.diagnostics.truncate(MAX_ITEMS);
            snapshot.search.errors.truncate(8);
            if snapshot.build.output.len() > 80 {
                snapshot.build.truncated = snapshot
                    .build
                    .truncated
                    .saturating_add(snapshot.build.output.len() - 80);
                snapshot
                    .build
                    .output
                    .drain(..snapshot.build.output.len() - 80);
            }
            snapshot.capabilities.retain(|capability| {
                matches!(
                    capability.as_str(),
                    "definition"
                        | "hover"
                        | "references"
                        | "rename"
                        | "format"
                        | "reopen_buffer"
                        | Vim9SimpleQuery::CAPABILITY
                        | Vim9SimpleQuery::EXTENDED
                        | Vim9SimpleQuery::QUICKFIX_RESULTS
                        | Vim9SimpleQuery::FILE_PICKER
                        | Vim9SimpleQuery::FILE_RESULTS
                        | Vim9SimpleQuery::FILE_PEEK
                        | Vim9SimpleQuery::FILE_ACTIONS
                ) || Vim9WorkbenchAction::ALL
                    .iter()
                    .any(|action| action.capability() == capability)
            });
            snapshot.capabilities.sort();
            snapshot.capabilities.dedup();
            snapshot.connected = true;
            // Observe the original remote flag before expiring any workbench
            // context that belongs to a different source.
            Vim9FileItem::bound_results(&mut snapshot);
            let allow_results = Vim9SimpleQuery::quickfix_results(&snapshot);
            if !allow_results {
                snapshot
                    .capabilities
                    .retain(|id| id != Vim9SimpleQuery::QUICKFIX_RESULTS);
            }
            snapshot
                .workbench
                .bound(snapshot.buffer, snapshot.window, snapshot.changedtick);
            snapshot.pending = shared.pending.len();
            snapshot.error = shared.snapshot.error.take();
            snapshot.render = shared.snapshot.render.take();
            if snapshot.render.as_ref().is_some_and(|frame| {
                frame.mode != snapshot.mode
                    || snapshot
                        .buffers
                        .iter()
                        .find(|buffer| buffer.current)
                        .is_some_and(|buffer| buffer.id != frame.buffer)
            }) {
                snapshot.render = None;
            }
            if snapshot.root.is_empty() {
                snapshot.root.clone_from(&shared.snapshot.root);
            }
            snapshot
                .quickfix
                .bound_results(&snapshot.root, allow_results);
            shared.snapshot = snapshot;
        }
        EditorEvent::Render(frame) => {
            let frame = frame
                .inspect_err(|_| {
                    shared.render_diagnostics.invalid_frames =
                        shared.render_diagnostics.invalid_frames.saturating_add(1);
                })
                .map_err(io::Error::other)?;
            if !frame.valid() {
                shared.render_diagnostics.invalid_frames =
                    shared.render_diagnostics.invalid_frames.saturating_add(1);
                return Err(invalid("Invalid native Vim buffer paint frame"));
            }
            if frame.revision > shared.render_revision {
                shared.render_diagnostics.observe(&frame);
                shared.render_revision = frame.revision;
                let frame = Arc::new(frame);
                shared.render_baseline = Some(frame.clone());
                shared.snapshot.render = Some(frame);
                shared.render_resync = false;
            }
        }
        EditorEvent::RenderDelta {
            revision: observed_revision,
            delta,
        } => {
            // Duplicates and delayed old data cannot resurrect an old buffer,
            // even after metadata or compatibility mode hid its native paint.
            if observed_revision.is_some_and(|revision| revision <= shared.render_revision) {
                return Ok(());
            }
            let frame = delta.and_then(|delta| {
                shared
                    .render_baseline
                    .as_ref()
                    .and_then(|previous| delta.apply(previous))
            });
            if let Some(frame) = frame {
                shared.render_diagnostics.observe(&frame);
                shared.render_revision = frame.revision;
                let frame = Arc::new(frame);
                shared.render_baseline = Some(frame.clone());
                shared.snapshot.render = Some(frame);
            } else {
                // Reject atomically; continue ordinary Vim input, metadata and
                // saving while a complete native paint frame is requested.
                // Remember the observed revision even without its baseline so
                // a delayed older keyframe cannot restore stale paint first.
                if let Some(revision) = observed_revision {
                    shared.render_revision = shared.render_revision.max(revision);
                }
                shared.render_baseline = None;
                shared.snapshot.render = None;
                shared.render_resync = true;
                shared.render_diagnostics.rejected_deltas =
                    shared.render_diagnostics.rejected_deltas.saturating_add(1);
            }
        }
        EditorEvent::RenderDisabled => {
            shared.snapshot.render = None;
            shared.render_baseline = None;
            shared.render_resync = false;
        }
        EditorEvent::Response(value) => {
            let id = value
                .get("id")
                .and_then(Value::as_u64)
                .ok_or_else(|| invalid("Editor response has no request id"))?;
            if shared.pending.remove(&id) {
                let is_scroll_view = shared.pending_scroll_views.remove(&id);
                let command = shared.pending_palette.remove(&id);
                if value.get("ok").and_then(Value::as_bool) == Some(true) {
                    completed_palette = command;
                }
                shared.snapshot.pending = shared.pending.len();
                if value.get("ok").and_then(Value::as_bool) == Some(false) {
                    if is_scroll_view
                        && value.get("code").and_then(Value::as_str) == Some("viewport_changed")
                    {
                        // The fresh Vim frame precedes this response. Completing
                        // without a scroll acknowledgement cancels the gesture.
                        // Error chrome would itself resize that recovered view.
                        let counter = &mut shared.render_diagnostics.obsolete_scroll_views;
                        *counter = counter.saturating_add(1);
                    } else {
                        shared.snapshot.error = Some(
                            value
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("Vim rejected the command")
                                .to_owned(),
                        );
                    }
                }
            }
        }
        EditorEvent::Error(value) => {
            shared.snapshot.error = Some(
                value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("Vim9 runtime error")
                    .to_owned(),
            );
        }
        // New informational events are forward-compatible; no data from an
        // unknown event is interpreted as a command or written to the PTY.
        EditorEvent::Unknown => {}
    }
    let changed = match (&previous_render, &shared.snapshot.render) {
        (Some(before), Some(after)) => !Arc::ptr_eq(before, after),
        (None, None) => false,
        _ => true,
    };
    let wakers = if changed {
        let frame = shared.snapshot.render.clone();
        shared.render_publisher.publish(frame, false)
    } else {
        Vec::new()
    };
    drop(shared);
    // A frontend executor may re-enter snapshot APIs from wake(). Never run
    // it with the shared session lock held.
    render_watch::dispatch(wakers);
    if let Some(command) = completed_palette {
        workspace::remember_command(command.id());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("jterm-vim9-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn explicit_profile_is_literal_child_data_and_never_selected_from_the_project() {
        let tmp = Scratch::new();
        let mut vars = Vec::new();
        editor_profile(&mut vars, None).unwrap();
        assert!(vars.is_empty());
        for path in [
            PathBuf::from(".vimrc"),
            tmp.0.clone(),
            tmp.0.join("missing"),
        ] {
            assert!(editor_profile(&mut vars, Some(path.into_os_string())).is_err());
        }
        let path = tmp.0.join("JVide #1 ' 你好 | quit");
        fs::write(&path, "set nocompatible").unwrap();
        editor_profile(&mut vars, Some(path.clone().into_os_string())).unwrap();
        assert_eq!(vars.len(), 2);
        assert_eq!(vars[0], format!("JTERM_VIM9_VIMRC={}", path.display()));
        assert_eq!(
            vars[1],
            "VIMINIT=execute 'source ' . fnameescape($JTERM_VIM9_VIMRC)"
        );
    }

    fn session(scratch: &Scratch) -> Vim9Session {
        Vim9Session::prepare(
            scratch.0.clone(),
            None,
            "/usr/bin/vim".into(),
            scratch.0.join("bridge.vim"),
            uuid::Uuid::new_v4(),
        )
        .unwrap()
    }

    fn watch_frame(revision: u64) -> Value {
        json!({"event":"render","revision":revision,"supported":true,"mode":"n",
            "rows":5,"columns":10,"window":10,"buffer":1,
            "view":{"row":0,"column":0,"rows":4,"columns":10}})
    }

    #[test]
    fn typed_events_require_objects_and_valid_utf8_even_in_ignored_fields() {
        let array = br#"["render_disabled",0,0,[]]"#;
        assert!(EditorEvent::decode_typed(array).is_none());
        assert!(matches!(
            EditorEvent::decode(array),
            Ok(EditorEvent::Unknown)
        ));
        let malformed = b"{\"event\":\"render_disabled\",\"extra\":\"\xff\"}";
        assert!(EditorEvent::decode(malformed).is_err());
        assert!(matches!(
            EditorEvent::decode(br#" {"event":"render_disabled"} "#),
            Ok(EditorEvent::RenderDisabled)
        ));
    }

    #[test]
    fn typed_events_check_unknown_fields_at_every_depth() {
        let nested = |count: usize| format!("{}1{}", "[".repeat(count), "]".repeat(count));
        for value in [
            "1e400",
            r#""\ud800""#,
            r#""\udfff""#,
            r#"{"\ud800":1}"#,
            r#"{"$serde_json::private::RawValue":"!"}"#,
            r#"{"$serde_json::private::Raw\u0056alue":"!"}"#,
            &nested(128),
        ] {
            for event in [
                "state",
                "render",
                "render_delta",
                "render_disabled",
                "response",
                "error",
                "future",
            ] {
                let json = format!(
                    r#"{{"event":"{event}","revision":2,"base_revision":1,"row_updates":[],"extra":{value}}}"#
                );
                assert!(serde_json::from_str::<Value>(&json).is_err(), "{json}");
                assert!(EditorEvent::decode(json.as_bytes()).is_err(), "{json}");
            }
            for template in [
                r#"{"event":"state","buffers":[{"extra":VALUE}]}"#,
                r#"{"event":"render","windows":[{"overscan":[{"runs":[{"extra":VALUE}]}]}]}"#,
                r#"{"event":"render_delta","revision":2,"base_revision":1,"row_updates":[{"row":0,"runs":[{"extra":VALUE}]}]}"#,
            ] {
                let json = template.replace("VALUE", value);
                assert!(EditorEvent::decode(json.as_bytes()).is_err(), "{json}");
            }
        }
        // The envelope contributes one nesting level. Preserve the final
        // legal level and reject extra data after the end of the object.
        for count in [126, 127] {
            let json = format!(r#"{{"event":"render_disabled","extra":{}}}"#, nested(count));
            let expected = serde_json::from_str::<Value>(&json).is_ok();
            assert_eq!(expected, count == 126);
            assert_eq!(EditorEvent::decode(json.as_bytes()).is_ok(), expected);
        }
        assert!(EditorEvent::decode(br#"{"event":"render_disabled"} null"#).is_err());
    }

    #[test]
    fn typed_events_keep_legacy_reserved_objects_and_escaped_fields() {
        for json in [
            r#"{"event":"state","buffers":[{"$serde_json::private::RawValue":"{\"id\":7}"}]}"#,
            r#"{"event":"state","buffers":[{"$serde_json::private::Raw\u0056alue":"{\"id\":7}"}]}"#,
            r#"{"$serde_json::private::RawValue":"{\"event\":\"state\",\"buffers\":[{\"id\":7}]}"}"#,
            r#"{"event":"render_disabled","event":"state","buffers":[{"id":7}]}"#,
            r#"{"ev\u0065nt":"state","buffers":[{"id":7}]}"#,
        ] {
            let Ok(EditorEvent::State(Ok(state))) = EditorEvent::decode(json.as_bytes()) else {
                panic!("expected state for {json}");
            };
            assert_eq!(state.buffers[0].id, 7);
        }
        assert!(matches!(
            EditorEvent::decode_typed(
                br#"{"extra":[1.25,-2,3,true,false,null,"\ud83d\ude00"],"event":"render_disabled"}"#
            ),
            Some(EditorEvent::RenderDisabled)
        ));
    }

    #[test]
    fn typed_paint_preserves_source_margins_and_complete_row_replacements() {
        let mut full = watch_frame(1);
        full["windows"] = json!([{
            "window":10, "buffer":1, "view":full["view"], "topline":2, "botline":5,
            "line_count":5, "line_lengths":[3,3,1,1], "native_scroll":true,
            "overscan":[{"row":-1,"line":1,"byte_length":1,"runs":[
                {"row":0,"window":10,"line":1,"text":"x","cells":1,"byte_end":1}]}]
        }]);
        full["runs"] = json!([
            {"row":0,"window":10,"line":2,"text":"界","cells":2,"byte_end":3},
            {"row":1,"window":10,"line":3,"text":"e\u{301}","cells":1,"byte_end":3}
        ]);
        let bytes = serde_json::to_vec(&full).unwrap();
        let Some(EditorEvent::Render(Ok(frame))) = EditorEvent::decode_typed(&bytes) else {
            panic!("full paint should take the typed path")
        };
        assert!(frame.valid());
        assert_eq!(frame, serde_json::from_value(full.clone()).unwrap());

        let mut update = full;
        update.as_object_mut().unwrap().remove("runs");
        update["event"] = json!("render_delta");
        update["revision"] = json!(2);
        update["base_revision"] = json!(1);
        update["row_updates"] = json!([
            {"row":2,"runs":[{"row":2,"line":4,"window":10,"cells":1,"text":"y","byte_end":1}]},
            {"row":0,"runs":[]}
        ]);
        let bytes = serde_json::to_vec(&update).unwrap();
        let Some(EditorEvent::RenderDelta {
            revision: Some(2),
            delta: Some(delta),
        }) = EditorEvent::decode_typed(&bytes)
        else {
            panic!("delta should take the typed path")
        };
        let expected = serde_json::from_value::<render::RenderDelta>(update)
            .unwrap()
            .apply(&frame)
            .unwrap();
        let actual = delta.apply(&frame).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(actual.runs[0].text, "e\u{301}");
        assert_eq!(actual.runs[1].text, "y");
        assert_eq!(frame.runs[0].text, "界");
    }

    #[test]
    fn incomplete_wire_deltas_keep_old_revision_and_resync_rules() {
        let scratch = Scratch::new();
        let editor = session(&scratch);
        let receive = |value| {
            let bytes = serde_json::to_vec(&value).unwrap();
            apply_event(EditorEvent::decode(&bytes).unwrap(), &editor.0.shared).unwrap();
        };
        receive(watch_frame(9));
        receive(json!({"event":"render_delta","revision":8,"row_updates":"invalid"}));
        assert_eq!(editor.render_snapshot().unwrap().revision, 9);
        assert_eq!(editor.render_diagnostics().rejected_deltas, 0);
        receive(json!({"event":"render_delta","base_revision":9,"row_updates":[]}));
        assert!(editor.render_snapshot().is_none());
        assert_eq!(editor.render_diagnostics().rejected_deltas, 1);
        receive(watch_frame(10));
        receive(json!({"event":"render_delta","revision":12,"base_revision":10}));
        receive(watch_frame(11));
        assert!(editor.render_snapshot().is_none());
        assert_eq!(editor.render_diagnostics().rejected_deltas, 2);
        receive(watch_frame(13));
        assert_eq!(editor.render_snapshot().unwrap().revision, 13);
    }

    #[test]
    fn render_watch_accepts_new_paint_but_not_duplicates_metadata_or_commands() {
        let scratch = Scratch::new();
        let session = session(&scratch);
        let mut watch = session.watch_render().unwrap();
        assert!(watch.recv().unwrap().frame.is_none());
        apply_event(watch_frame(1), &session.0.shared).unwrap();
        let update = watch.recv().unwrap();
        assert_eq!(update.frame.unwrap().revision, 1);
        assert!(update.published_at <= Instant::now());
        apply_event(watch_frame(1), &session.0.shared).unwrap();
        apply_event(json!({"event":"state","mode":"n"}), &session.0.shared).unwrap();
        apply_event(
            json!({"event":"response","id":99,"ok":true}),
            &session.0.shared,
        )
        .unwrap();
        assert!(matches!(
            watch.recv_timeout(Duration::ZERO),
            Err(Vim9RenderWaitError::Timeout)
        ));
        apply_event(json!({"event":"state","mode":"i"}), &session.0.shared).unwrap();
        assert!(
            watch.recv().unwrap().frame.is_none(),
            "metadata invalidation must clear native paint"
        );
    }

    #[test]
    fn render_watch_resync_clear_disable_and_revoke_replace_pending_paint() {
        let scratch = Scratch::new();
        let session = session(&scratch);
        let mut watch = session.watch_render().unwrap();
        apply_event(watch_frame(1), &session.0.shared).unwrap();
        apply_event(
            json!({"event":"render_delta","revision":3,"base_revision":2}),
            &session.0.shared,
        )
        .unwrap();
        assert!(watch.recv().unwrap().frame.is_none());
        apply_event(watch_frame(2), &session.0.shared).unwrap();
        assert!(matches!(
            watch.recv_timeout(Duration::ZERO),
            Err(Vim9RenderWaitError::Timeout)
        ));
        apply_event(watch_frame(4), &session.0.shared).unwrap();
        assert_eq!(watch.recv().unwrap().frame.unwrap().revision, 4);
        apply_event(json!({"event":"render_disabled"}), &session.0.shared).unwrap();
        assert!(watch.recv().unwrap().frame.is_none());
        apply_event(watch_frame(5), &session.0.shared).unwrap();
        session.revoke();
        assert!(watch.recv().unwrap().frame.is_none());
        assert!(watch.recv().is_none());
        apply_event(watch_frame(6), &session.0.shared).unwrap();
        assert!(watch.recv().is_none());
        assert!(session.watch_render().is_err());
    }

    #[test]
    fn render_watch_does_not_retain_editor_lifetime() {
        let scratch = Scratch::new();
        let session = session(&scratch);
        let mut watch = session.watch_render().unwrap();
        let weak = Arc::downgrade(&session.0);
        drop(session);
        assert!(weak.upgrade().is_none());
        assert!(watch.recv().unwrap().frame.is_none());
        assert!(watch.recv().is_none());
    }

    #[test]
    fn render_watch_waker_can_read_session_without_lock_reentry_deadlock() {
        use std::future::Future;
        use std::task::{Context, Wake, Waker};
        struct Reenter(Arc<Mutex<Shared>>);
        impl Wake for Reenter {
            fn wake(self: Arc<Self>) {
                assert!(
                    self.0.try_lock().is_some(),
                    "frontend waker ran under Shared's lock"
                );
            }
        }
        let scratch = Scratch::new();
        let session = session(&scratch);
        let mut watch = session.watch_render().unwrap();
        watch.recv();
        let waker = Waker::from(Arc::new(Reenter(session.0.shared.clone())));
        let mut next = std::pin::pin!(watch.changed());
        assert!(next
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending());
        apply_event(watch_frame(1), &session.0.shared).unwrap();
        assert!(next
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_ready());
    }

    #[test]
    fn native_input_snapshot_keeps_ack_and_completion_in_the_same_observation() {
        let scratch = Scratch::new();
        let session = session(&scratch);
        let frame = |revision, top, ack| {
            json!({
                "event":"render", "revision":revision, "supported":true, "mode":"n",
                "rows":5, "columns":10, "window":10, "buffer":1, "changedtick":3,
                "view":{"row":0,"column":0,"rows":4,"columns":10},
                "windows":[{"window":10,"buffer":1,"changedtick":3,
                    "view":{"row":0,"column":0,"rows":4,"columns":10},
                    "topline":top,"botline":top + 3,"line_count":100,
                    "native_pointer":true,"native_scroll":true,
                    "line_lengths":[0,0,0,0],"scroll_ack":ack}]
            })
        };
        session.0.shared.lock().pending.insert(41);
        apply_event(frame(1, 10, 0), &session.0.shared).unwrap();
        let before = session.input_snapshot();
        let metrics = Vim9RenderMetrics {
            origin_x: 0.0,
            origin_y: 0.0,
            cell_width: 8.0,
            line_height: 20.0,
        };
        let mut scroll =
            Vim9PixelScroll::new(&before.frame.as_ref().unwrap().windows[0], metrics).unwrap();
        scroll.push(1.25);
        scroll.submitted(41);

        // Vim emits the acknowledged frame before the command response. Each
        // retained observation must remain usable even after both arrive.
        apply_event(frame(2, 11, 41), &session.0.shared).unwrap();
        let acknowledged = session.input_snapshot();
        apply_event(
            json!({"event":"response","id":41,"ok":true}),
            &session.0.shared,
        )
        .unwrap();
        let completed = session.input_snapshot();
        assert!(before.command_pending(41));
        assert!(acknowledged.command_pending(41));
        assert!(!completed.command_pending(41));
        assert!(Arc::ptr_eq(
            acknowledged.frame.as_ref().unwrap(),
            completed.frame.as_ref().unwrap()
        ));
        assert_eq!(before.frame.as_ref().unwrap().windows[0].scroll_ack, 0);
        assert!(scroll.reconcile(
            &before.frame.as_ref().unwrap().windows[0],
            metrics,
            before.command_pending(41)
        ));
        assert!(scroll.reconcile(
            &completed.frame.as_ref().unwrap().windows[0],
            metrics,
            completed.command_pending(41)
        ));
        scroll.push(0.75);
        assert!(matches!(
            scroll.command(),
            Some(Vim9Command::ScrollView {
                topline: 11,
                lines: 1,
                ..
            })
        ));
        session.revoke();
        let disconnected = session.input_snapshot();
        assert!(disconnected.frame.is_none());
        assert!(!disconnected.command_pending(41));
        assert!(before.command_pending(41));
    }

    #[test]
    fn recent_palette_history_records_only_successfully_acknowledged_commands() {
        let shared = Mutex::new(Shared {
            entry_id: Some(uuid::Uuid::new_v4()),
            snapshot: Vim9Snapshot::default(),
            pending: HashSet::from([9001, 9002]),
            pending_scroll_views: HashSet::new(),
            pending_palette: HashMap::from([
                (9001, Vim9PaletteCommand::ReopenBuffer),
                (
                    9002,
                    Vim9PaletteCommand::Workbench(Vim9WorkbenchAction::SimpleDocPin),
                ),
            ]),
            render_baseline: None,
            render_revision: 0,
            render_diagnostics: Vim9RenderDiagnostics::default(),
            render_resync: false,
            render_publisher: render_watch::Publisher::default(),
        });
        apply_event(
            json!({"event":"response","id":9001,"ok":false,"error":"no history"}),
            &shared,
        )
        .unwrap();
        assert!(!workspace::recent_commands()
            .iter()
            .any(|id| id == "reopen_buffer"));
        apply_event(json!({"event":"response","id":9002,"ok":true}), &shared).unwrap();
        assert!(workspace::recent_commands()
            .iter()
            .any(|id| id == "simple_doc_pin"));
        assert!(shared.lock().pending_palette.is_empty());
    }

    #[test]
    fn explicit_exit_rejects_late_events_and_reentry_gets_fresh_identity() {
        let scratch = Scratch::new();
        let first = session(&scratch);
        let first_id = first.entry_id();
        let alias = first.clone();
        apply_event(
            json!({"event":"state","file":"explicit.rs","mode":"n"}),
            &first.0.shared,
        )
        .unwrap();
        assert!(first.is_active());
        assert_eq!(first.snapshot().file, "explicit.rs");
        first.revoke();
        assert!(!alias.is_active());
        assert!(!first.accepts_entry(first_id));
        assert!(!first.snapshot().connected);
        assert!(first.snapshot().file.is_empty());
        for event in [
            json!({"event":"state","file":"late.rs","connected":true,"entry_id":first_id}),
            json!({"event":"render","revision":999}),
            json!({"event":"render_delta","revision":1000}),
            json!({"event":"error","error":"late"}),
        ] {
            apply_event(event, &first.0.shared).unwrap();
        }
        assert_eq!(first.snapshot().file, "");
        assert!(first.render_snapshot().is_none());
        assert!(first.send(Vim9Command::Save).is_err());
        let next = session(&scratch);
        assert_ne!(next.entry_id(), first_id);
        assert!(!next.accepts_entry(first_id));
        apply_event(json!({"event":"state","file":"new.rs"}), &next.0.shared).unwrap();
        assert_eq!(next.snapshot().file, "new.rs");
        assert!(first.snapshot().file.is_empty());
    }

    #[test]
    fn metadata_json_cannot_grant_an_inactive_session() {
        let scratch = Scratch::new();
        let session = session(&scratch);
        let id = session.entry_id();
        session.revoke();
        for event in ["cwd", "title", "hello", "foreground", "restore", "state"] {
            apply_event(json!({"event":event,"cwd":"/tmp/vim","title":"Vim9", "file":"forged", "connected":true,"entry_id":id}), &session.0.shared).unwrap();
            assert!(!session.is_active());
            assert!(!session.snapshot().connected);
            assert!(session.snapshot().file.is_empty());
        }
    }

    fn attach(
        session: &Vim9Session,
        token: Option<&str>,
    ) -> (TcpStream, std::io::BufReader<TcpStream>) {
        let env = &session.launch().env;
        let address = env[0].strip_prefix("JTERM_VIM9_ADDR=").unwrap();
        let own_token = env[1].strip_prefix("JTERM_VIM9_TOKEN=").unwrap();
        let mut stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let hello = json!({"event":"hello","protocol":1,"token":token.unwrap_or(own_token)});
        writeln!(stream, "{hello}").unwrap();
        let reader = std::io::BufReader::new(stream.try_clone().unwrap());
        (stream, reader)
    }

    #[track_caller]
    fn wait_for(mut predicate: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !predicate() {
            assert!(Instant::now() < deadline, "condition timed out");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn file_targets_discover_project_without_losing_new_filename() {
        let scratch = Scratch::new();
        fs::write(scratch.0.join("Cargo.toml"), "").unwrap();
        fs::create_dir(scratch.0.join("src")).unwrap();
        let target = scratch.0.join("src/new file|name.rs");
        let (root, file) = project_target(&target).unwrap();
        assert_eq!(root, scratch.0);
        assert_eq!(file, Some(target));
        assert_eq!(
            project_target(&scratch.0.join("src")).unwrap().0,
            scratch.0.join("src")
        );
    }

    #[test]
    fn argv_keeps_paths_and_environment_as_literal_arguments() {
        let launch = Vim9Launch {
            program: "/tmp/vim binary".into(),
            args: vec!["--".into(), "a;$(touch NO)|b".into()],
            env: vec!["JTERM_VIM9_ROOT=/tmp/project $x".into()],
            cwd: PathBuf::from("/tmp/project $x"),
        };
        assert_eq!(
            launch.argv(),
            [
                "/usr/bin/env",
                "JTERM_VIM9_ROOT=/tmp/project $x",
                "/tmp/vim binary",
                "--",
                "a;$(touch NO)|b"
            ]
        );
    }

    #[test]
    fn native_render_frames_keep_rgb_identity_and_arc_ownership() {
        let shared = Mutex::new(Shared {
            entry_id: Some(uuid::Uuid::new_v4()),
            snapshot: Vim9Snapshot {
                connected: true,
                ..Default::default()
            },
            pending: HashSet::new(),
            pending_scroll_views: HashSet::new(),
            pending_palette: HashMap::new(),
            render_baseline: None,
            render_revision: 0,
            render_diagnostics: Vim9RenderDiagnostics::default(),
            render_resync: false,
            render_publisher: render_watch::Publisher::default(),
        });
        let frame = json!({
            "event":"render", "revision":2, "supported":true, "mode":"n",
            "rows":30, "columns":120, "window":1000, "buffer":1,
            "view":{"row":0,"column":0,"rows":29,"columns":120},
            "default_style":{"foreground":0x12ab34,"background":0x253647},
            "runs":[{"row":0,"column":0,"text":"界","cells":2,"line":1,
                "byte_start":0,"byte_end":3,"style":{"foreground":0x12ab34,"undercurl":true,"special":0xedab19}}]
        });
        apply_event(frame.clone(), &shared).unwrap();
        let native = shared.lock().snapshot.render.clone().unwrap();
        assert_eq!(native.runs[0].style.foreground, Some(0x12ab34));
        assert_eq!(native.runs[0].cells, 2);
        apply_event(
            json!({"event":"state","mode":"n","buffers":[{"id":1,"current":true}]}),
            &shared,
        )
        .unwrap();
        assert!(Arc::ptr_eq(
            &native,
            shared.lock().snapshot.render.as_ref().unwrap()
        ));
        let mut stale = frame.clone();
        stale["revision"] = 1.into();
        stale["runs"][0]["text"] = "old".into();
        apply_event(stale, &shared).unwrap();
        assert_eq!(
            shared.lock().snapshot.render.as_ref().unwrap().runs[0].text,
            "界"
        );
        apply_event(
            json!({"event":"state","mode":"n","buffers":[{"id":2,"current":true}]}),
            &shared,
        )
        .unwrap();
        assert!(
            shared.lock().snapshot.render.is_none(),
            "never paint another buffer's text"
        );
        apply_event(frame, &shared).unwrap();
        set_disconnected(&shared, None);
        assert!(shared.lock().snapshot.render.is_none());
        let bytes = Vim9Command::SetRender { enabled: true }.frame(8).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap()["action"],
            "set_render"
        );
    }

    #[test]
    fn native_delta_gap_recovers_without_disconnect_or_replaying_old_paint() {
        let shared = Mutex::new(Shared {
            entry_id: Some(uuid::Uuid::new_v4()),
            snapshot: Vim9Snapshot {
                connected: true,
                ..Default::default()
            },
            pending: HashSet::new(),
            pending_scroll_views: HashSet::new(),
            pending_palette: HashMap::new(),
            render_baseline: None,
            render_revision: 0,
            render_diagnostics: Vim9RenderDiagnostics::default(),
            render_resync: false,
            render_publisher: render_watch::Publisher::default(),
        });
        let full = json!({"event":"render","revision":1,"supported":true,
            "rows":3,"columns":20,"window":100,"buffer":1,"mode":"n",
            "view":{"row":0,"column":0,"rows":2,"columns":20},
            "runs":[{"row":0,"column":0,"text":"old","cells":3}]});
        apply_event(full.clone(), &shared).unwrap();
        let original = shared.lock().snapshot.render.clone().unwrap();
        let mut delta = full.clone();
        delta.as_object_mut().unwrap().remove("runs");
        delta["event"] = json!("render_delta");
        delta["revision"] = json!(2);
        delta["base_revision"] = json!(1);
        delta["row_updates"] = json!([{"row":0,"runs":[]}]);
        // Metadata can hide paint while the reliable transport baseline stays.
        apply_event(json!({"event":"state","mode":"i"}), &shared).unwrap();
        assert!(shared.lock().snapshot.render.is_none());
        delta["mode"] = json!("i");
        apply_event(delta.clone(), &shared).unwrap();
        assert!(shared
            .lock()
            .snapshot
            .render
            .as_ref()
            .unwrap()
            .runs
            .is_empty());
        assert_eq!(original.runs[0].text, "old");
        delta["revision"] = json!(4);
        delta["base_revision"] = json!(3);
        apply_event(delta.clone(), &shared).unwrap();
        {
            let state = shared.lock();
            assert!(state.snapshot.render.is_none());
            assert!(state.render_resync);
            assert!(state.snapshot.connected);
            assert!(state.snapshot.error.is_none());
        }
        let mut delayed = full.clone();
        delayed["revision"] = json!(3);
        apply_event(delayed, &shared).unwrap();
        {
            let state = shared.lock();
            assert!(
                state.snapshot.render.is_none(),
                "a keyframe older than the failed delta cannot restore paint"
            );
            assert!(state.render_baseline.is_none());
            assert_eq!(state.render_revision, 4);
            assert!(state.render_resync);
        }
        let mut recovered = full.clone();
        recovered["revision"] = json!(5);
        recovered["mode"] = json!("i");
        recovered["runs"][0]["text"] = json!("new");
        apply_event(recovered.clone(), &shared).unwrap();
        let restored = shared.lock().snapshot.render.clone().unwrap();
        assert!(!shared.lock().render_resync);
        assert_eq!(shared.lock().render_diagnostics.native_frames, 3);
        assert_eq!(shared.lock().render_diagnostics.rejected_deltas, 1);
        apply_event(delta, &shared).unwrap();
        apply_event(full, &shared).unwrap();
        assert!(Arc::ptr_eq(
            &restored,
            shared.lock().snapshot.render.as_ref().unwrap()
        ));
        apply_event(json!({"event":"render_disabled"}), &shared).unwrap();
        apply_event(recovered, &shared).unwrap();
        assert!(
            shared.lock().snapshot.render.is_none(),
            "old keyframe cannot undo disable"
        );
    }

    #[test]
    fn full_size_fragmented_paint_and_coalesced_followups_keep_their_boundaries() {
        let scratch = Scratch::new();
        let editor = session(&scratch);
        let (mut writer, mut reader) = attach(&editor, None);
        reader.read_line(&mut String::new()).unwrap();

        let mut full = watch_frame(1);
        full["runs"] = json!([{"row":0,"text":"界","cells":2}]);
        let mut wire = serde_json::to_vec(&full).unwrap();
        wire.resize(MAX_FRAME, b' ');
        wire.push(b'\n');
        let mut delta = watch_frame(2);
        delta["event"] = json!("render_delta");
        delta["base_revision"] = json!(1);
        delta["row_updates"] = json!([{"row":1,"runs":[{"row":1,"text":"e\u{301}","cells":1}]}]);
        writeln!(wire, "{delta}").unwrap();
        writeln!(
            wire,
            "{}",
            json!({"event":"state","mode":"n","file":"wire.rs"})
        )
        .unwrap();
        writer.write_all(&wire).unwrap();
        wait_for(|| editor.snapshot().file == "wire.rs");
        let paint = editor.render_snapshot().unwrap();
        assert_eq!(paint.revision, 2);
        assert_eq!(paint.runs[0].text, "界");
        assert_eq!(paint.runs[1].text, "e\u{301}");
        assert_eq!(editor.render_diagnostics().native_frames, 2);
    }

    #[test]
    fn fragmented_delta_gap_requests_keyframe_and_preserves_command_channel() {
        let scratch = Scratch::new();
        let editor = session(&scratch);
        let (mut writer, mut reader) = attach(&editor, None);
        let mut wire = String::new();
        reader.read_line(&mut wire).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&wire).unwrap()["render_protocol"],
            9
        );
        let full = json!({"event":"render","revision":1,"supported":true,
            "rows":3,"columns":20,"window":100,"buffer":1,"mode":"n",
            "view":{"row":0,"column":0,"rows":2,"columns":20},
            "runs":[{"row":0,"column":0,"text":"界","cells":2}]});
        writeln!(writer, "{full}").unwrap();
        wait_for(|| editor.render_snapshot().is_some());
        let mut delta = full.clone();
        delta.as_object_mut().unwrap().remove("runs");
        delta["event"] = json!("render_delta");
        delta["base_revision"] = json!(2);
        delta["revision"] = json!(3);
        delta["row_updates"] = json!([]);
        for bytes in format!("{delta}\n").as_bytes().chunks(7) {
            writer.write_all(bytes).unwrap();
        }
        wire.clear();
        reader.read_line(&mut wire).unwrap();
        let recovery: Value = serde_json::from_str(&wire).unwrap();
        assert_eq!(recovery["action"], "render_resync");
        assert_eq!(recovery["id"], 0);
        wait_for(|| editor.render_diagnostics().recovery_requests == 1);
        assert_eq!(editor.render_diagnostics().rejected_deltas, 1);
        assert!(editor.snapshot().connected);
        assert!(editor.render_snapshot().is_none());
        let mut recovered = full;
        recovered["revision"] = json!(4);
        writeln!(writer, "{recovered}").unwrap();
        wait_for(|| {
            editor
                .render_snapshot()
                .is_some_and(|frame| frame.revision == 4)
        });
        editor.send(Vim9Command::Save).unwrap();
        wire.clear();
        reader.read_line(&mut wire).unwrap();
        let save: Value = serde_json::from_str(&wire).unwrap();
        assert_eq!(save["action"], "save");
        assert!(save["id"].as_u64().unwrap() > 0);
        writeln!(
            writer,
            "{}",
            json!({"event":"response","id":save["id"],"ok":true})
        )
        .unwrap();
        wait_for(|| editor.snapshot().pending == 0);
    }

    #[test]
    fn native_render_rejects_invalid_geometry_colors_and_embedded_control_text() {
        let shared = Mutex::new(Shared {
            entry_id: Some(uuid::Uuid::new_v4()),
            snapshot: Vim9Snapshot::default(),
            pending: HashSet::new(),
            pending_scroll_views: HashSet::new(),
            pending_palette: HashMap::new(),
            render_baseline: None,
            render_revision: 0,
            render_diagnostics: Vim9RenderDiagnostics::default(),
            render_resync: false,
            render_publisher: render_watch::Publisher::default(),
        });
        let frame = json!({"event":"render","revision":1,"supported":true,
            "rows":30,"columns":120,"window":1000,"buffer":1,
            "view":{"row":0,"column":0,"rows":29,"columns":120},
            "runs":[{"row":0,"column":119,"text":"x","cells":1,"line":1,
                "byte_start":0,"byte_end":1,"style":{"foreground":0x123456}}]});
        for (name, value) in [
            ("column", json!(120)),
            ("cells", json!(usize::MAX)),
            ("text", json!("\u{1b}[31m")),
        ] {
            let mut malformed = frame.clone();
            malformed["runs"][0][name] = value;
            assert!(apply_event(malformed, &shared).is_err(), "{name}");
        }
        let mut invalid_color = frame.clone();
        invalid_color["runs"][0]["style"]["foreground"] = json!(0x1000000);
        assert!(apply_event(invalid_color, &shared).is_err());
        assert!(shared.lock().snapshot.render.is_none());
        apply_event(frame, &shared).unwrap();
        apply_event(json!({"event":"render_disabled"}), &shared).unwrap();
        assert!(shared.lock().snapshot.render.is_none());
    }

    #[test]
    fn command_serialization_cannot_turn_filename_into_an_action() {
        let filename = "a\"\n{\"action\":\"build\"}|%#.rs";
        let bytes = Vim9Command::Open {
            path: filename.into(),
            line: Some(12),
            column: None,
        }
        .frame(7)
        .unwrap();
        assert_eq!(bytes.iter().filter(|byte| **byte == b'\n').count(), 1);
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["path"], filename);
        assert_eq!(value["action"], "open");
        assert_eq!(value["id"], 7);
        assert!(Vim9Command::Buffer { buffer: 0 }.frame(1).is_err());
        assert!(Vim9Command::Search {
            query: String::new()
        }
        .frame(1)
        .is_err());
        assert!(Vim9Command::Build {
            command: "x".repeat(MAX_COMMAND)
        }
        .frame(1)
        .is_err());
    }

    #[test]
    fn workbench_actions_validate_cursor_coordinates() {
        for (line, column) in [(0, 1), (1, 0), (-1, 1), (1, -1)] {
            assert!(Vim9Command::Workbench {
                command: Vim9WorkbenchAction::SimpleRename,
                window: 1,
                buffer: 1,
                changedtick: 0,
                line,
                column,
            }
            .frame(1)
            .is_err());
        }
        let bytes = Vim9Command::Workbench {
            command: Vim9WorkbenchAction::SimpleRename,
            window: 1,
            buffer: 1,
            changedtick: 0,
            line: 2,
            column: 5,
        }
        .frame(1)
        .unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["line"], 2);
        assert_eq!(value["column"], 5);
    }

    #[test]
    fn navigation_actions_validate_positions_and_buffer_identity() {
        for command in [
            Vim9Command::Goto {
                line: 0,
                column: None,
            },
            Vim9Command::Goto {
                line: 1,
                column: Some(0),
            },
            Vim9Command::Goto {
                line: u64::MAX,
                column: None,
            },
            Vim9Command::CloseBuffer { buffer: -1 },
        ] {
            assert!(command.frame(1).is_err());
        }
        for (command, action) in [
            (
                Vim9Command::Goto {
                    line: 24,
                    column: Some(3),
                },
                "goto",
            ),
            (Vim9Command::CloseBuffer { buffer: 3 }, "close_buffer"),
            (Vim9Command::CloseCurrentBuffer, "close_current_buffer"),
            (Vim9Command::NextBuffer, "next_buffer"),
            (Vim9Command::PreviousBuffer, "previous_buffer"),
            (Vim9Command::NavigateBack, "navigate_back"),
            (Vim9Command::NavigateForward, "navigate_forward"),
            (Vim9Command::CancelSearch, "cancel_search"),
            (Vim9Command::Split { vertical: true }, "split"),
            (
                Vim9Command::SaveAndBuild {
                    command: "cargo check".into(),
                },
                "save_and_build",
            ),
        ] {
            let value: Value = serde_json::from_slice(&command.frame(42).unwrap()).unwrap();
            assert_eq!(value["action"], action);
            assert_eq!(value["id"], 42);
        }
    }

    #[test]
    fn search_options_preserve_literals_and_validate_before_transport() {
        let options = Vim9SearchOptions {
            case: Vim9SearchCase::Ignore,
            regex: true,
            whole_word: true,
            glob: "a file*.rs;$(touch NEVER)".into(),
        };
        let query = "--Needle|内容";
        let value: Value = serde_json::from_slice(
            &Vim9Command::SearchWithOptions {
                query: query.into(),
                options: options.clone(),
            }
            .frame(8)
            .unwrap(),
        )
        .unwrap();
        assert_eq!(value["action"], "search_with_options");
        assert_eq!(value["query"], query);
        assert_eq!(value["options"]["glob"], options.glob);
        assert_eq!(value["options"]["case"], "ignore");
        assert_eq!(value["options"]["regex"], true);
        assert_eq!(value["options"]["whole_word"], true);
        for query in [
            "".into(),
            "two\nlines".into(),
            "zero\0byte".into(),
            "x".repeat(4097),
        ] {
            assert!(Vim9Command::Search {
                query: query.clone()
            }
            .frame(1)
            .is_err());
            assert!(Vim9Command::SearchWithOptions {
                query,
                options: options.clone()
            }
            .frame(1)
            .is_err());
        }
        for glob in ["two\rrows".into(), "zero\0byte".into(), "x".repeat(4097)] {
            assert!(Vim9Command::SearchWithOptions {
                query: "valid".into(),
                options: Vim9SearchOptions {
                    glob,
                    ..Vim9SearchOptions::default()
                },
            }
            .frame(1)
            .is_err());
        }
        let defaults: Vim9SearchOptions = serde_json::from_value(json!({})).unwrap();
        assert_eq!(defaults.case, Vim9SearchCase::Smart);
        assert!(!defaults.regex && !defaults.whole_word && defaults.glob.is_empty());
    }

    #[test]
    fn navigation_and_result_metadata_decode_with_old_snapshot_defaults() {
        let legacy: Vim9Snapshot = serde_json::from_value(json!({"file":"legacy.txt"})).unwrap();
        assert!(!legacy.navigation.can_go_back);
        assert!(!legacy.navigation.can_go_forward);
        assert_eq!(legacy.search.options.case, Vim9SearchCase::Smart);
        assert!(!legacy.search.cancelled);
        let value = json!({
            "event":"state","render":{"revision":77,"supported":true},
            "navigation":{"can_go_back":true,"can_go_forward":false},
            "quickfix":{"source":"build","title":"Build: cargo check","index":2,"count":4},
            "search":{"cancelled":true,"options":{"case":"sensitive","regex":true,"whole_word":true,"glob":"*.rs"}}
        });
        let bytes = serde_json::to_vec(&value).unwrap();
        let Some(EditorEvent::State(Ok(snapshot))) = EditorEvent::decode_typed(&bytes) else {
            panic!("state should take the typed path")
        };
        assert_eq!(
            *snapshot,
            serde_json::from_value::<Vim9Snapshot>(value).unwrap()
        );
        assert!(snapshot.render.is_none());
        assert!(snapshot.navigation.can_go_back);
        assert!(!snapshot.navigation.can_go_forward);
        assert_eq!(snapshot.quickfix.source, "build");
        assert_eq!((snapshot.quickfix.index, snapshot.quickfix.count), (2, 4));
        assert!(snapshot.search.cancelled);
        assert_eq!(snapshot.search.options.case, Vim9SearchCase::Sensitive);
        assert!(snapshot.search.options.regex && snapshot.search.options.whole_word);
    }

    #[test]
    fn editor_metadata_and_build_outcome_survive_the_protocol_boundary() {
        let shared = Mutex::new(Shared {
            entry_id: Some(uuid::Uuid::new_v4()),
            snapshot: Vim9Snapshot::default(),
            pending: HashSet::new(),
            pending_scroll_views: HashSet::new(),
            pending_palette: HashMap::new(),
            render_baseline: None,
            render_revision: 0,
            render_diagnostics: Vim9RenderDiagnostics::default(),
            render_resync: false,
            render_publisher: render_watch::Publisher::default(),
        });
        apply_event(json!({"event":"state", "cwd":"/project/src", "filetype":"rust", "encoding":"utf-8", "line_count":500, "window_count":2, "build":{"running":false, "cancelled":true, "truncated":23}}), &shared).unwrap();
        let snapshot = &shared.lock().snapshot;
        assert_eq!(snapshot.cwd, "/project/src");
        assert_eq!(snapshot.filetype, "rust");
        assert_eq!(snapshot.encoding, "utf-8");
        assert_eq!(snapshot.line_count, 500);
        assert_eq!(snapshot.window_count, 2);
        assert!(snapshot.build.cancelled);
        assert_eq!(snapshot.build.truncated, 23);
    }

    #[test]
    fn wrong_client_cannot_publish_state_and_valid_client_can_still_connect() {
        let scratch = Scratch::new();
        let session = session(&scratch);
        let (mut wrong, mut wrong_reader) = attach(&session, Some("wrong"));
        let _ = writeln!(wrong, "{}", json!({"event":"state","file":"spoofed"}));
        let mut reply = String::new();
        let _ = wrong_reader.read_line(&mut reply);
        assert!(reply.is_empty());
        assert!(!session.snapshot().connected);
        assert!(session.snapshot().file.is_empty());
        let (_stream, mut reader) = attach(&session, None);
        reader.read_line(&mut reply).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&reply).unwrap()["action"],
            "auth"
        );
        wait_for(|| session.snapshot().connected);
    }

    #[test]
    fn fragmented_frames_and_responses_update_the_actual_session() {
        let scratch = Scratch::new();
        let session = session(&scratch);
        let (mut stream, mut reader) = attach(&session, None);
        let mut auth = String::new();
        reader.read_line(&mut auth).unwrap();
        wait_for(|| session.snapshot().connected);
        let frame = format!(
            "{}\n",
            json!({"event":"state","mode":"n","file":"a.rs","modified":true,"line":11,"buffers":[{"id":3,"name":"a.rs","current":true,"modified":true}]})
        );
        for chunk in frame.as_bytes().chunks(3) {
            stream.write_all(chunk).unwrap();
        }
        wait_for(|| session.snapshot().file == "a.rs");
        assert!(session.snapshot().modified);
        let id = session.send(Vim9Command::Save).unwrap();
        assert_eq!(session.snapshot().pending, 1);
        assert!(session.command_pending(id));
        assert!(!session.command_pending(id + 1));
        let other_id = session.send(Vim9Command::Snapshot).unwrap();
        assert!(session.command_pending(other_id));
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        let command: Value = serde_json::from_str(&request).unwrap();
        assert_eq!(command["action"], "save");
        assert_eq!(command["id"], id);
        writeln!(
            stream,
            "{}",
            json!({"event":"response","id":id,"ok":false,"error":"E45: readonly"})
        )
        .unwrap();
        wait_for(|| !session.command_pending(id));
        assert!(session.command_pending(other_id));
        assert_eq!(session.snapshot().pending, 1);
        assert_eq!(session.snapshot().error.as_deref(), Some("E45: readonly"));
        drop(reader);
        drop(stream);
        wait_for(|| !session.snapshot().connected);
        assert!(!session.command_pending(other_id));
        assert!(session.send(Vim9Command::Save).is_err());
    }

    #[test]
    fn obsolete_scroll_reply_completes_only_its_gesture_without_an_editor_error() {
        let scratch = Scratch::new();
        let session = session(&scratch);
        let (mut stream, mut reader) = attach(&session, None);
        reader.read_line(&mut String::new()).unwrap();
        wait_for(|| session.snapshot().connected);

        let scroll_id = session
            .send(Vim9Command::ScrollView {
                window: 10,
                buffer: 2,
                changedtick: 4,
                topline: 50,
                leftcol: 0,
                skipcol: 0,
                lines: 3,
            })
            .unwrap();
        let save_id = session.send(Vim9Command::Save).unwrap();
        for action in ["scroll_view", "save"] {
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&request).unwrap()["action"],
                action
            );
        }
        writeln!(
            stream,
            "{}",
            json!({"event":"response","id":scroll_id,"ok":false,"code":"viewport_changed","error":"obsolete view"})
        )
        .unwrap();
        wait_for(|| !session.command_pending(scroll_id));
        assert!(session.command_pending(save_id));
        assert_eq!(session.render_diagnostics().obsolete_scroll_views, 1);
        assert!(session.snapshot().error.is_none());

        // Typed transient outcomes apply only to the original scroll request.
        writeln!(
            stream,
            "{}",
            json!({"event":"response","id":save_id,"ok":false,"code":"viewport_changed","error":"save rejected"})
        )
        .unwrap();
        wait_for(|| !session.command_pending(save_id));
        assert_eq!(session.snapshot().error.as_deref(), Some("save rejected"));
        assert_eq!(session.render_diagnostics().obsolete_scroll_views, 1);
    }

    #[test]
    fn oversized_unterminated_state_disconnects_without_unbounded_memory() {
        let scratch = Scratch::new();
        let session = session(&scratch);
        let (mut stream, mut reader) = attach(&session, None);
        reader.read_line(&mut String::new()).unwrap();
        wait_for(|| session.snapshot().connected);
        let _ = stream.write_all(&vec![b'x'; MAX_FRAME + 1]);
        wait_for(|| !session.snapshot().connected);
        assert!(session.snapshot().error.unwrap().contains("1 MiB"));
    }

    #[test]
    fn pending_commands_are_bounded_and_not_replayed_after_disconnect() {
        let scratch = Scratch::new();
        let session = session(&scratch);
        let (stream, mut reader) = attach(&session, None);
        reader.read_line(&mut String::new()).unwrap();
        wait_for(|| session.snapshot().connected);
        for _ in 0..MAX_PENDING {
            session.send(Vim9Command::Save).unwrap();
        }
        assert_eq!(
            session.send(Vim9Command::Save).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(reader);
        drop(stream);
        wait_for(|| !session.snapshot().connected);
        assert_eq!(session.snapshot().pending, 0);
    }

    #[test]
    fn snapshots_cap_items_and_only_publish_supported_semantic_actions() {
        let shared = Mutex::new(Shared {
            entry_id: Some(uuid::Uuid::new_v4()),
            snapshot: Vim9Snapshot::default(),
            pending: HashSet::new(),
            pending_scroll_views: HashSet::new(),
            pending_palette: HashMap::new(),
            render_baseline: None,
            render_revision: 0,
            render_diagnostics: Vim9RenderDiagnostics::default(),
            render_resync: false,
            render_publisher: render_watch::Publisher::default(),
        });
        apply_event(json!({"event":"state","buffers":vec![json!({"id":1});300],"capabilities":["eval","definition","definition","format","simple_quick_query","simple_quick_query_v2"],"search":{"query":"needle","count":256,"truncated":3,"exit_code":2,"errors":vec!["search failed";12]}}), &shared).unwrap();
        let snapshot = &shared.lock().snapshot;
        assert_eq!(snapshot.buffers.len(), MAX_ITEMS);
        assert!(snapshot.buffers_truncated);
        assert_eq!(
            snapshot.capabilities,
            [
                "definition",
                "format",
                "simple_quick_query",
                "simple_quick_query_v2"
            ]
        );
        assert_eq!(snapshot.search.query, "needle");
        assert_eq!(snapshot.search.exit_code, 2);
        assert_eq!(snapshot.search.truncated, 3);
        assert_eq!(snapshot.search.errors.len(), 8);
    }

    #[test]
    fn quickfix_state_requires_local_capabilities_and_clears_old_results() {
        let scratch = Scratch::new();
        let session = session(&scratch);
        let mut state = json!({
            "event":"state", "buffer":7, "window":1001, "changedtick":9,
            "line":1, "column":1, "mode":"n", "root":scratch.0,
            "capabilities":["simple_quick_query","simple_quick_query_v2","simple_finder_quickfix"],
            "quickfix":{"title":"test run","count":3, "index":1, "list_id":4, "changedtick":5,
                "items":[{"index":2, "file":scratch.0.join("src/test.rs"),
                    "kind":"error", "line":6, "column":1, "text":"failed",
                    "fingerprint":"a".repeat(64)}]}
        });
        apply_event(state.clone(), &session.0.shared).unwrap();
        assert!(session.snapshot().quickfix.items.is_empty());
        state["capabilities"]
            .as_array_mut()
            .unwrap()
            .push(json!("simple_quickfix_results"));
        apply_event(state.clone(), &session.0.shared).unwrap();
        let snapshot = session.snapshot();
        assert_eq!(snapshot.quickfix.items.len(), 1);
        let selected = &Vim9SimpleQuery::parse("&failed", &snapshot)
            .unwrap()
            .rows(&snapshot, 2)[0];
        assert!(matches!(
            selected.command(&snapshot),
            Ok(Vim9Command::WorkbenchPick { .. })
        ));
        state["workbench"] = json!({"remote":{"connected":true}});
        apply_event(state, &session.0.shared).unwrap();
        let remote = session.snapshot();
        assert_eq!(remote.quickfix.count, 3);
        assert!(!Vim9SimpleQuery::quickfix_results(&remote));
        assert!(remote.quickfix.items.is_empty());
        assert!(selected.command(&remote).is_err());
    }

    #[test]
    fn capped_snapshot_keeps_the_current_buffer() {
        let shared = Mutex::new(Shared {
            entry_id: Some(uuid::Uuid::new_v4()),
            snapshot: Vim9Snapshot::default(),
            pending: HashSet::new(),
            pending_scroll_views: HashSet::new(),
            pending_palette: HashMap::new(),
            render_baseline: None,
            render_revision: 0,
            render_diagnostics: Vim9RenderDiagnostics::default(),
            render_resync: false,
            render_publisher: render_watch::Publisher::default(),
        });
        let buffers: Vec<_> = (1..=300)
            .map(|id| json!({"id":id,"current":id == 300,"modified":id == 300}))
            .collect();
        apply_event(json!({"event":"state","buffers":buffers}), &shared).unwrap();
        let snapshot = &shared.lock().snapshot;
        assert_eq!(snapshot.buffers.len(), MAX_ITEMS);
        assert!(snapshot.buffers_truncated);
        let current = snapshot
            .buffers
            .iter()
            .find(|buffer| buffer.current)
            .unwrap();
        assert_eq!(current.id, 300);
        assert!(current.modified);
        assert_eq!(snapshot.buffers[0].id, 1);
    }

    #[test]
    fn project_navigation_preserves_case_ties_and_unicode_sorting() {
        let scratch = Scratch::new();
        for name in [
            "m.rs",
            "M.rs",
            "é.rs",
            "É.rs",
            "İ.rs",
            "i\u{307}.rs",
            "alpha",
        ] {
            fs::write(scratch.0.join(name), "").unwrap();
        }
        // Use the names returned by the filesystem, which may normalize
        // Unicode or collapse case variants.
        let mut expected: Vec<_> = fs::read_dir(&scratch.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        expected.sort_by_key(|name| (name.to_lowercase(), name.clone()));
        let names: Vec<_> = list_project_directory(&scratch.0)
            .unwrap()
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, expected);
    }

    #[test]
    fn project_navigation_lists_directories_first_without_recursion() {
        let scratch = Scratch::new();
        fs::write(scratch.0.join("a.rs"), "").unwrap();
        fs::create_dir(scratch.0.join("z-dir")).unwrap();
        fs::write(scratch.0.join("z-dir/hidden.rs"), "").unwrap();
        let entries = list_project_directory(&scratch.0).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "z-dir");
        assert!(entries[0].is_dir);
        assert_eq!(entries[1].name, "a.rs");
    }

    /// Simultaneous observers isolate host notification lag from the same
    /// actual PTY/Vim/decoder workload. No GPU or presentation claim is made.
    #[test]
    #[cfg(unix)]
    #[ignore = "requires Vim 9, a PTY and loopback sockets; set VIM9_TEST_VIM"]
    fn real_vim9_notification_latency() {
        use std::os::fd::FromRawFd;
        use std::os::unix::process::CommandExt;

        struct Child(std::process::Child);
        impl Drop for Child {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let scratch = Scratch::new();
        let first = scratch.0.join("native.txt");
        let second = scratch.0.join("space | '%.txt");
        fs::write(
            &first,
            (0..1000)
                .map(|n| format!("source_{n:04} 中文 é\n"))
                .collect::<String>(),
        )
        .unwrap();
        fs::write(&second, "three\nfour\n").unwrap();
        let vimrc = scratch.0.join("user.vimrc");
        fs::write(
            &vimrc,
            "set nocompatible nomore noswapfile nowrap scrolloff=0\nset errorformat=%f:%l:%c:%m\nset shortmess+=I\n",
        )
        .unwrap();
        let runtime = RUNTIME.materialize(&scratch.0.join("runtime")).unwrap();
        let program = std::env::var("VIM9_TEST_VIM").unwrap_or_else(|_| find_vim().unwrap());
        let editor = Vim9Session::prepare(
            scratch.0.clone(),
            Some(first.clone()),
            program,
            runtime,
            uuid::Uuid::new_v4(),
        )
        .unwrap();
        let mut master = -1;
        let mut slave = -1;
        let size = libc::winsize {
            ws_row: 30,
            ws_col: 120,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: output descriptors and window-size pointers are valid.
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &size,
                )
            },
            0
        );
        // SAFETY: openpty returned two owned descriptors, consumed once here.
        let mut master = unsafe { fs::File::from_raw_fd(master) };
        let slave = unsafe { fs::File::from_raw_fd(slave) };
        let mut command = std::process::Command::new(&editor.launch().program);
        command
            .args(["-u", vimrc.to_str().unwrap(), "-i", "NONE", "-n"])
            .args(&editor.launch().args)
            .current_dir(editor.root())
            .env("TERM", "xterm-256color")
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        for entry in &editor.launch().env {
            let (name, value) = entry.split_once('=').unwrap();
            command.env(name, value);
        }
        // SAFETY: only async-signal-safe libc operations run between fork and
        // exec. The child receives a separate controlling terminal/session.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = Child(command.spawn().unwrap());
        let mut drain = master.try_clone().unwrap();
        thread::spawn(move || {
            let mut chunk = [0_u8; 4096];
            while matches!(drain.read(&mut chunk), Ok(1..)) {}
        });
        wait_for(|| editor.snapshot().connected);
        let mut updates = editor.watch_render().unwrap();
        editor
            .send(Vim9Command::SetRender { enabled: true })
            .unwrap();
        let initial = loop {
            let update = updates
                .recv_timeout(Duration::from_secs(5))
                .expect("native initial frame");
            if let Some(frame) = update.frame.filter(|frame| frame.supported) {
                break frame;
            }
        };
        let baseline_window = initial.window;
        let baseline_buffer = initial.buffer;
        let baseline_tick = initial.changedtick;
        let mut expected_top = initial
            .windows
            .iter()
            .find(|w| w.window == baseline_window)
            .unwrap()
            .topline;
        let (observed_tx, observed_rx) = std::sync::mpsc::sync_channel(4);
        let polling_editor = editor.clone();
        let polling_stop = Arc::new(AtomicBool::new(false));
        let worker_stop = polling_stop.clone();
        let poller = thread::spawn(move || {
            let mut previous = None;
            while !worker_stop.load(Ordering::Acquire) {
                let frame = polling_editor.render_snapshot();
                let revision = frame.as_ref().map(|frame| frame.revision);
                if revision != previous {
                    previous = revision;
                    if let Some(frame) = frame {
                        let _ = observed_tx.try_send((frame.revision, Instant::now()));
                    }
                }
                thread::park_timeout(Duration::from_millis(16));
            }
        });
        let samples = 80;
        let mut input_to_publication = Vec::new();
        let mut publication_to_event = Vec::new();
        let mut publication_to_poll = Vec::new();
        let mut input_to_event = Vec::new();
        for index in 0..samples {
            // Different phases of the same real 16ms poll, not two machines
            // or synthetic sleeps pretending to be a frontend measurement.
            thread::sleep(Duration::from_micros(
                1000 + ((index * 7919) % 18000) as u64,
            ));
            let sent = Instant::now();
            master.write_all(&[5]).unwrap(); // real PTY Ctrl-E; Vim owns scrolling
            expected_top += 1;
            let deadline = Instant::now() + Duration::from_secs(5);
            let update = loop {
                let update = updates
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .expect("native Ctrl-E publication");
                let Some(frame) = update.frame.as_ref() else {
                    continue;
                };
                let Some(window) = frame.windows.iter().find(|w| w.window == baseline_window)
                else {
                    continue;
                };
                assert_eq!(window.buffer, baseline_buffer);
                assert_eq!(window.changedtick, baseline_tick);
                assert!(
                    window.topline <= expected_top,
                    "multiple source rows advanced"
                );
                if window.topline == expected_top {
                    break update;
                }
            };
            let notified = Instant::now();
            let frame = update.frame.as_ref().unwrap();
            assert!(update.published_at >= sent);
            let polled = loop {
                let (revision, time) = observed_rx
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .expect("legacy observer of the same source frame");
                if revision == frame.revision {
                    break time;
                }
                assert!(
                    revision < frame.revision,
                    "observer skipped the sampled frame"
                );
            };
            assert!(polled >= update.published_at);
            input_to_publication.push((update.published_at - sent).as_secs_f64() * 1000.0);
            publication_to_event.push((notified - update.published_at).as_secs_f64() * 1000.0);
            publication_to_poll.push((polled - update.published_at).as_secs_f64() * 1000.0);
            input_to_event.push((notified - sent).as_secs_f64() * 1000.0);
        }
        polling_stop.store(true, Ordering::Release);
        poller.thread().unpark();
        poller.join().unwrap();
        fn stats(mut values: Vec<f64>) -> Value {
            values.sort_by(f64::total_cmp);
            let len = values.len();
            json!({"samples":len,"median_ms":(values[(len - 1) / 2] + values[len / 2]) / 2.0,
                "p95_ms":values[(len * 95).div_ceil(100) - 1],"min_ms":values[0],"max_ms":values[len - 1]})
        }
        let report = json!({
            "metric":"host-side publication and notification; not GUI paint, compositor presentation or input-to-photon",
            "comparison":"simultaneous event subscription and legacy 16ms poll observing the same real-Vim source frame",
            "sample_validation":"one source line advanced; window/buffer/changedtick unchanged; exact render revision matched",
            "input_to_publication":stats(input_to_publication),
            "publication_to_event":stats(publication_to_event),
            "publication_to_legacy_poll":stats(publication_to_poll),
            "input_to_event":stats(input_to_event)
        });
        println!("VIM9_WAKE_BENCHMARK={report}");
        editor.revoke();
        assert!(updates.recv().unwrap().frame.is_none());
        assert!(updates.recv().is_none());
        child.0.kill().unwrap();
        child.0.wait().unwrap();
    }

    /// The Python runtime suite exercises Vim's editing semantics; this test
    /// additionally sends those real messages through the production Rust
    /// decoder, catching incompatible bool/number/field changes at the seam.
    #[test]
    #[cfg(unix)]
    #[ignore = "requires Vim 9, a PTY and loopback sockets; set VIM9_TEST_VIM"]
    fn real_vim9_round_trip() {
        use std::os::fd::FromRawFd;
        use std::os::unix::process::CommandExt;

        struct Child(std::process::Child);
        impl Drop for Child {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }

        let scratch = Scratch::new();
        let first = scratch.0.join("native.txt");
        let second = scratch.0.join("space | '%.txt");
        fs::write(&first, "one\ntwo\n").unwrap();
        fs::write(&second, "three\nfour\n").unwrap();
        let vimrc = scratch.0.join("user.vimrc");
        fs::write(
            &vimrc,
            "set nocompatible nomore noswapfile\nset errorformat=%f:%l:%c:%m\nset shortmess+=I\n",
        )
        .unwrap();
        let runtime = RUNTIME.materialize(&scratch.0.join("runtime")).unwrap();
        let program = std::env::var("VIM9_TEST_VIM").unwrap_or_else(|_| find_vim().unwrap());
        let editor = Vim9Session::prepare(
            scratch.0.clone(),
            Some(first.clone()),
            program,
            runtime,
            uuid::Uuid::new_v4(),
        )
        .unwrap();
        let mut master = -1;
        let mut slave = -1;
        let size = libc::winsize {
            ws_row: 30,
            ws_col: 120,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: output descriptors and window-size pointers are valid.
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    &size,
                )
            },
            0
        );
        // SAFETY: openpty returned two owned descriptors, consumed once here.
        let mut master = unsafe { fs::File::from_raw_fd(master) };
        let slave = unsafe { fs::File::from_raw_fd(slave) };
        let mut command = std::process::Command::new(&editor.launch().program);
        command
            .args(["-u", vimrc.to_str().unwrap(), "-i", "NONE", "-n"])
            .args(&editor.launch().args)
            .current_dir(editor.root())
            .env("TERM", "xterm-256color")
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        for entry in &editor.launch().env {
            let (name, value) = entry.split_once('=').unwrap();
            command.env(name, value);
        }
        // SAFETY: only async-signal-safe libc operations run between fork and
        // exec. The child receives a separate controlling terminal/session.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = Child(command.spawn().unwrap());
        let mut drain = master.try_clone().unwrap();
        thread::spawn(move || {
            let mut chunk = [0_u8; 4096];
            while matches!(drain.read(&mut chunk), Ok(1..)) {}
        });
        wait_for(|| editor.snapshot().file == first.to_str().unwrap());
        assert!(editor.snapshot().connected);
        assert!(!editor.snapshot().modified);
        assert!(!editor.snapshot().buffers_truncated);
        editor
            .send(Vim9Command::SetRender { enabled: true })
            .unwrap();
        wait_for(|| editor.render_snapshot().is_some());
        let first_frame = editor.render_snapshot().unwrap();
        assert!(first_frame.supported, "{}", first_frame.fallback_reason);
        assert!(first_frame.runs.iter().any(|run| run.text == "one"));
        assert!(editor.render_diagnostics().native_frames > 0);
        // A real display-option fallback must be observable without retaining
        // file contents, and resume native paint in the same Vim process.
        master.write_all(b":set conceallevel=1\r").unwrap();
        wait_for(|| {
            editor.render_snapshot().is_some_and(|frame| {
                !frame.supported && frame.fallback_reason.contains("display option")
            })
        });
        let compatibility = editor.render_diagnostics();
        assert!(compatibility.compatibility_frames > 0);
        assert!(compatibility.compatibility_reasons[&Vim9CompatibilityReason::DisplayOption] > 0);
        assert!(!serde_json::to_string(&compatibility)
            .unwrap()
            .contains("native.txt"));
        assert!(child.0.try_wait().unwrap().is_none());
        master.write_all(b":set conceallevel=0\r").unwrap();
        wait_for(|| {
            editor
                .render_snapshot()
                .is_some_and(|frame| frame.supported)
        });
        assert_eq!(editor.render_snapshot().unwrap().buffer, first_frame.buffer);
        println!(
            "VIM9_RENDER_DIAGNOSTICS={}",
            serde_json::to_string(&editor.render_diagnostics()).unwrap()
        );

        let id = editor
            .send(Vim9Command::Open {
                path: second.to_str().unwrap().into(),
                line: Some(2),
                column: Some(2),
            })
            .unwrap();
        wait_for(|| {
            editor.snapshot().file == second.to_str().unwrap() && editor.snapshot().pending == 0
        });
        assert!(id > 0);
        assert_eq!(editor.snapshot().line, 2);
        assert_eq!(editor.snapshot().column, 2);
        wait_for(|| {
            editor
                .render_snapshot()
                .is_some_and(|frame| frame.buffer != first_frame.buffer)
        });
        assert!(editor
            .render_snapshot()
            .unwrap()
            .runs
            .iter()
            .any(|run| run.text == "four"));

        master.write_all(b"iX\x1b").unwrap();
        wait_for(|| {
            let snapshot = editor.snapshot();
            snapshot.modified && snapshot.mode == "n"
        });
        editor.send(Vim9Command::Quit).unwrap();
        wait_for(|| editor.snapshot().error.is_some());
        let quit_error = editor.snapshot().error.unwrap();
        assert!(
            quit_error.contains("E37") || quit_error.contains("E162"),
            "{quit_error}"
        );
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "dirty Vim must remain alive"
        );
        editor
            .send(
                Vim9PaletteCommand::Save
                    .command(&editor.snapshot())
                    .unwrap(),
            )
            .unwrap();
        wait_for(|| editor.snapshot().pending == 0 && !editor.snapshot().modified);
        assert_eq!(fs::read_to_string(&second).unwrap(), "three\nfXour\n");

        editor
            .send(Vim9Command::Build {
                command: "printf 'native.txt:2:1:typed bridge check\\n'; exit 3".into(),
            })
            .unwrap();
        wait_for(|| {
            editor.snapshot().build.exit_code == Some(3) && !editor.snapshot().build.running
        });
        let snapshot = editor.snapshot();
        assert_eq!(snapshot.build.output, ["native.txt:2:1:typed bridge check"]);
        assert_eq!(snapshot.diagnostics.len(), 1);
        assert_eq!(snapshot.diagnostics[0].line, 2);
        editor
            .send(Vim9Command::Goto {
                line: 1,
                column: Some(3),
            })
            .unwrap();
        wait_for(|| editor.snapshot().pending == 0 && editor.snapshot().line == 1);
        assert_eq!(editor.snapshot().column, 3);
        assert_eq!(editor.snapshot().line_count, 2);
        assert_eq!(editor.snapshot().encoding, "utf-8");
        editor
            .send(
                Vim9PaletteCommand::PreviousBuffer
                    .command(&editor.snapshot())
                    .unwrap(),
            )
            .unwrap();
        wait_for(|| {
            editor.snapshot().pending == 0 && editor.snapshot().file == first.to_str().unwrap()
        });
        editor
            .send(
                Vim9PaletteCommand::NextBuffer
                    .command(&editor.snapshot())
                    .unwrap(),
            )
            .unwrap();
        wait_for(|| {
            editor.snapshot().pending == 0 && editor.snapshot().file == second.to_str().unwrap()
        });
        assert_eq!(editor.snapshot().column, 3);
        editor
            .send(
                Vim9PaletteCommand::SplitVertical
                    .command(&editor.snapshot())
                    .unwrap(),
            )
            .unwrap();
        wait_for(|| editor.snapshot().pending == 0 && editor.snapshot().window_count == 2);
        master.write_all(b"iY\x1b").unwrap();
        wait_for(|| editor.snapshot().modified && editor.snapshot().mode == "n");
        editor
            .send(Vim9Command::SaveAndBuild {
                command: "printf 'saved build\\n'".into(),
            })
            .unwrap();
        wait_for(|| editor.snapshot().pending == 0 && editor.snapshot().build.exit_code == Some(0));
        assert_eq!(fs::read_to_string(&second).unwrap(), "thYree\nfXour\n");
        let current = editor
            .snapshot()
            .buffers
            .into_iter()
            .find(|buffer| buffer.current)
            .unwrap()
            .id;
        editor
            .send(Vim9Command::CloseBuffer { buffer: current })
            .unwrap();
        wait_for(|| {
            editor.snapshot().pending == 0
                && !editor
                    .snapshot()
                    .buffers
                    .iter()
                    .any(|buffer| buffer.id == current)
        });
        editor.send(Vim9Command::Quit).unwrap();
        wait_for(|| child.0.try_wait().unwrap().is_some());
    }
}
