//! Desktop, local-project Codex App Server sessions. Launched only from an
//! explicit IDE action, separate from the unattended task execution driver.
//! The child owns authentication and its sandbox. The UI never receives keys.
mod attachment;
pub use attachment::{Attachment, PastedImage, IMAGE_MIMES, MAX_PASTE_BYTES};

use crossbeam_channel::{bounded, Receiver, Sender};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use std::time::{Duration, Instant};
use std::{path::Path, sync::Arc};

/// Per-conversation setting. Never inherited from a resumed thread or
/// written to the user's Codex configuration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Permission {
    ReadOnly,
    #[default]
    Workspace,
    Full,
}

impl Permission {
    pub const ALL: [Self; 3] = [Self::ReadOnly, Self::Workspace, Self::Full];

    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "只读",
            Self::Workspace => "工作区写入",
            Self::Full => "完全访问",
        }
    }

    fn policy(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::ReadOnly => ("read-only", "readOnly", "never"),
            Self::Workspace => ("workspace-write", "workspaceWrite", "on-request"),
            Self::Full => ("danger-full-access", "dangerFullAccess", "never"),
        }
    }

    fn on_switch(self) -> Self {
        if self == Self::Full {
            Self::Workspace
        } else {
            self
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    pub revision: u64,
    pub ready: bool,
    pub running: bool,
    /// One-shot handle for an explicit, text-only follow-up to this turn.
    /// Absent during startup, approvals, steering, interruption and idle.
    pub steer_token: Option<u64>,
    /// Echo only an acknowledged handle. Queueing alone never clears a draft.
    pub steer_accepted: Option<u64>,
    pub status: String,
    pub error: Option<String>,
    pub root: String,
    pub thread_id: Option<String>,
    pub threads: Vec<Thread>,
    pub entries: Vec<Entry>,
    pub approval: Option<Approval>,
    pub approvals_pending: usize,
    pub has_more_turns: bool,
    pub token_summary: Option<String>,
    pub active_plan: Option<String>,
    pub models: Vec<ModelOption>,
    pub permission: Permission,
    pub selected_model: Option<String>,
    pub selected_effort: Option<String>,
    pub reasoning_summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ModelOption {
    pub id: String,
    pub label: String,
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Thread {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    pub id: u64,
    pub kind: String,
    pub item_type: String,
    pub status: String,
    pub text: String,
    pub details: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Approval {
    pub token: u64,
    pub kind: String,
    pub text: String,
    pub summary: String,
    pub cwd: String,
    pub command: String,
    pub diff: String,
    pub paths: Vec<String>,
}

const MAX_PROMPT: usize = 128 * 1024;
const MAX_STEER: usize = 64 * 1024;
const MAX_PACKET: usize = 16 * 1024 * 1024;
const MAX_TEXT: usize = 192 * 1024;
const MAX_DETAIL: usize = 24 * 1024;
const MAX_HISTORY: usize = 2 * 1024 * 1024;
const MAX_ITEMS: usize = 256;
const MAX_THREADS: usize = 32;
const MAX_APPROVAL: usize = 64 * 1024;
const MAX_STDERR_TAIL: usize = 4096;
const MAX_ATTACHED_IMAGES: usize = 8;
const MAX_REASONING_SUMMARY: usize = 1024;

#[derive(Debug)]
pub struct Client {
    state: Arc<Mutex<Arc<Snapshot>>>,
    commands: Sender<Action>,
    busy: Arc<AtomicBool>,
    // A published snapshot may outlive the time it takes to queue a follow-up.
    // Only one caller can claim its acknowledgement, even before the next publish.
    queued_steer: Mutex<Option<u64>>,
}

enum Action {
    Send(String, Vec<Attachment>),
    Steer(u64, String),
    Permission(Permission),
    Interrupt,
    Decide(u64, bool),
    New,
    Resume(String),
    RefreshThreads,
    LoadOlderTurns,
    ArchiveThread(String),
    SetModel(Option<String>, Option<String>),
}

impl Client {
    /// Start one private stdio server for the directory chosen by the user.
    pub fn launch(root: &Path) -> Result<Client, String> {
        if !root.is_absolute() {
            return Err("Choose an absolute local project path".into());
        }
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        if !root.is_dir() || root.parent().is_none() {
            return Err("Choose a project directory".into());
        }
        let root = root
            .to_str()
            .ok_or("Codex needs a UTF-8 project path")?
            .to_owned();
        let mut command = crate::agent_sessions::codex_command()?;
        command
            .args(["app-server", "--listen", "stdio://"])
            .current_dir(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        Self::spawn(command, root)
    }

    fn spawn(mut command: Command, root: String) -> Result<Self, String> {
        let initial = Snapshot {
            root,
            status: "Connecting to Codex…".into(),
            ..Default::default()
        };
        let state = Arc::new(Mutex::new(Arc::new(initial.clone())));
        let publish = state.clone();
        let busy = Arc::new(AtomicBool::new(false));
        let gate = busy.clone();
        let (tx, rx) = bounded(12);
        std::thread::Builder::new()
            .name("codex-ide".into())
            .spawn(move || {
                let mut session = Session::new(initial);
                if let Err(error) = session.run(&mut command, rx, &publish, &gate) {
                    session.disconnect(error);
                    session.publish(&publish, &gate);
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            state,
            commands: tx,
            busy,
            queued_steer: Mutex::new(None),
        })
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn queue(&self, cmd: Action) -> Result<(), String> {
        self.commands
            .try_send(cmd)
            .map_err(|_| "Codex is busy or disconnected".to_owned())
    }

    fn idle(&self, cmd: Action) -> Result<(), String> {
        let s = self.snapshot();
        if !s.ready || s.running || self.busy.swap(true, Ordering::AcqRel) {
            return Err("Wait for the current Codex operation".into());
        }
        self.queue(cmd)
            .inspect_err(|_| self.busy.store(false, Ordering::Release))
    }

    pub fn send(&self, text: &str) -> Result<(), String> {
        self.send_with_images(text, Vec::new())
    }

    pub fn send_with_images(&self, text: &str, images: Vec<String>) -> Result<(), String> {
        self.send_with_attachments(text, images.into_iter().map(Attachment::File).collect())
    }

    pub fn send_with_attachments(&self, text: &str, images: Vec<Attachment>) -> Result<(), String> {
        if (text.trim().is_empty() && images.is_empty()) || text.len() > MAX_PROMPT {
            return Err("Enter a message of up to 128 KiB".into());
        }
        if images.len() > MAX_ATTACHED_IMAGES {
            return Err("Attach up to 8 images per message".into());
        }
        PastedImage::check_total(images.iter().filter_map(|image| match image {
            Attachment::Pasted(image) => Some(image),
            _ => None,
        }))?;
        let root = self.snapshot().root.clone();
        let mut validated = Vec::with_capacity(images.len());
        for image in images {
            let resolved = match image {
                Attachment::File(path) => {
                    Attachment::File(validate_workspace_image(Path::new(&root), &path)?)
                }
                Attachment::Pasted(_) => image,
            };
            if !validated.contains(&resolved) {
                validated.push(resolved);
            }
        }
        self.idle(Action::Send(text.to_owned(), validated))
    }

    pub fn new_thread(&self) -> Result<(), String> {
        self.idle(Action::New)
    }

    pub fn resume(&self, id: &str) -> Result<(), String> {
        if !self.snapshot().threads.iter().any(|t| t.id == id) {
            return Err("Choose a thread from this project".into());
        }
        self.idle(Action::Resume(id.into()))
    }

    pub fn refresh_threads(&self) -> Result<(), String> {
        self.idle(Action::RefreshThreads)
    }

    pub fn load_older_turns(&self) -> Result<(), String> {
        let s = self.snapshot();
        if !s.has_more_turns || s.thread_id.is_none() {
            return Err("No older turns to load".into());
        }
        self.idle(Action::LoadOlderTurns)
    }

    pub fn archive_thread(&self, id: &str) -> Result<(), String> {
        if !self.snapshot().threads.iter().any(|t| t.id == id) {
            return Err("Choose a thread from this project".into());
        }
        self.idle(Action::ArchiveThread(id.into()))
    }

    pub fn set_permission(&self, permission: Permission) -> Result<(), String> {
        self.idle(Action::Permission(permission))
    }

    pub fn set_model(&self, model: Option<String>, effort: Option<String>) -> Result<(), String> {
        let model = normalize_model_choice(model)?;
        let state = self.snapshot();
        let effort = normalize_effort_choice(&state, model.as_deref(), effort)?;
        self.idle(Action::SetModel(model, effort))
    }

    /// Explicitly add text to the active turn. The caller must keep its
    /// draft until a snapshot acknowledges this specific token.
    pub fn steer(&self, token: u64, text: &str) -> Result<(), String> {
        if text.trim().is_empty() || text.len() > MAX_STEER {
            return Err("Enter a follow-up of up to 64 KiB".into());
        }
        let mut queued = self.queued_steer.lock().unwrap_or_else(|p| p.into_inner());
        if *queued == Some(token) || self.snapshot().steer_token != Some(token) {
            return Err("This turn is no longer available for a follow-up".into());
        }
        self.queue(Action::Steer(token, text.to_owned()))?;
        *queued = Some(token);
        Ok(())
    }

    pub fn interrupt(&self) -> Result<(), String> {
        if !self.snapshot().running {
            return Err("No active Codex turn".into());
        }
        self.queue(Action::Interrupt)
    }

    pub fn decide(&self, token: u64, allow: bool) -> Result<(), String> {
        if self
            .snapshot()
            .approval
            .as_ref()
            .is_none_or(|a| a.token != token)
        {
            return Err("This approval has expired".into());
        }
        self.queue(Action::Decide(token, allow))
    }
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        // Our unreaped child owns a private process group. Closing a pane
        // must also stop a child command that inherited the session's pipes.
        let pid = self.0.id() as i32;
        if pid > 1 {
            // SAFETY: process_group(0) above makes the child the group leader.
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
            }
            for _ in 0..15 {
                if matches!(self.0.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            // SAFETY: the leader has not been reaped by this worker.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn nonblocking(fd: i32) -> io::Result<()> {
    // SAFETY: caller retains the pipe for the duration of these two calls.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

enum Request {
    Init,
    List { fetch_models: bool },
    Models,
    Start(String, Vec<Attachment>),
    Resume(String),
    History,
    OlderHistory,
    Archive(String),
    Turn,
    Interrupt,
}

struct Pending {
    id: Value,
    item: String,
    ui: Approval,
}

struct Record {
    key: String,
    item: Entry,
    // For clipped previews only. Never use this fingerprint for approvals.
    clipped_patch: Option<(u64, u64)>,
    // Derived from the exact assistant text on first publication. Keep these
    // separate from source paths so they do not change history eviction.
    assistant_paths: crate::codex_conversation::StreamingLinks,
}

impl Record {
    fn append_delta(&mut self, delta: &str, output: bool) {
        if output {
            append(&mut self.item.details, delta, MAX_DETAIL);
        } else {
            append(&mut self.item.text, delta, MAX_TEXT);
        }
    }

    fn project(&mut self) -> Entry {
        let mut entry = self.item.clone();
        if entry.kind == "activity" {
            entry.details = format!("{}\n{}", entry.text, entry.details);
        } else if entry.kind == "assistant" {
            // The shared link scanner already enforces local targets,
            // control-character filtering, uniqueness and the 12-link cap.
            entry
                .paths
                .extend_from_slice(self.assistant_paths.targets(&entry.text));
        }
        entry
    }
}

#[derive(Clone, Copy)]
enum Stop {
    Requested,
    Acknowledged(Instant),
}

struct PendingInput {
    text: String,
    paths: Vec<String>,
    pasted_images: usize,
}

struct Session {
    view: Snapshot,
    // A queued idle-only action owns Client::busy until the worker has
    // consumed it and published the resulting idle state.
    owns_idle_gate: bool,
    seq: u64,
    request: Option<(Request, u64, Instant)>,
    // Steering is independent of the primary RPC. Interruption and
    // approval replies must never wait for a steering response.
    steering: Option<(u64, u64, Instant)>,
    stopping: Option<Stop>,
    write: Vec<u8>,
    written: usize,
    turn: Option<String>,
    cancel: bool,
    approvals: VecDeque<Pending>,
    records: VecDeque<Record>,
    file_changes: HashMap<String, Value>,
    streamed_outputs: HashMap<String, String>,
    history_cursor: Option<String>,
    pending_user: Option<PendingInput>,
    // Only locally created, still-listed threads may acquire a title from
    // their first confirmed message. No draft text survives here.
    unnamed_threads: HashSet<String>,
    changed: bool,
}

fn s<'a>(obj: &'a Value, k: &str) -> &'a str {
    obj[k].as_str().unwrap_or_default()
}

fn server_title(thread: &Value) -> Option<&str> {
    [s(thread, "name"), s(thread, "preview")]
        .into_iter()
        .find(|text| !text.trim().is_empty())
}

fn bounded_text(text: &str, max: usize) -> String {
    let mut n = max.min(text.len());
    while !text.is_char_boundary(n) {
        n -= 1
    }
    let mut value = text[..n].replace(unsafe_char, "");
    if n < text.len() {
        value.push('…')
    }
    value
}

fn unsafe_char(c: char) -> bool {
    (c.is_control() && !matches!(c, '\t' | '\n'))
        || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn contains_unsafe_char(text: &str) -> bool {
    text.chars().any(unsafe_char)
}

fn append(out: &mut String, text: &str, max: usize) {
    if out.len() < max {
        let room = max - out.len();
        if text.len() <= room && !contains_unsafe_char(text) {
            out.push_str(text);
        } else {
            out.push_str(&bounded_text(text, room));
        }
    }
}

fn invalid(msg: &str) -> String {
    format!("Codex protocol: {msg}")
}

fn normalize_model_choice(model: Option<String>) -> Result<Option<String>, String> {
    let Some(raw) = model else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > 128
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':'))
    {
        return Err("Invalid Codex model identifier".into());
    }
    Ok(Some(trimmed.to_owned()))
}

fn effort_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn normalize_effort_choice(
    state: &Snapshot,
    model: Option<&str>,
    effort: Option<String>,
) -> Result<Option<String>, String> {
    let Some(raw) = effort.as_deref().map(str::trim).filter(|e| !e.is_empty()) else {
        return Ok(None);
    };
    let active = model.or(state.selected_model.as_deref());
    if let Some(option) = state.models.iter().find(|m| Some(m.id.as_str()) == active) {
        if let Some(choice) = option.efforts.iter().find(|e| e.eq_ignore_ascii_case(raw)) {
            return Ok(Some(choice.clone()));
        }
    } else if state.models.is_empty() && effort_id(raw) {
        // Pre-model/list servers validate their own model-specific names.
        return Ok(Some(raw.to_ascii_lowercase()));
    }
    Err("This model does not advertise that reasoning effort".into())
}

fn validate_workspace_image(root: &Path, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 2048
        || trimmed.starts_with('~')
        || contains_unsafe_char(trimmed)
    {
        return Err("Invalid workspace image path".into());
    }
    let path = Path::new(trimmed);
    let relative = if path.is_absolute() {
        path.strip_prefix(root)
            .map_err(|_| "Image must stay inside the selected project directory".to_owned())?
    } else {
        path
    };
    let mut normalized = std::path::PathBuf::new();
    for component in relative.components() {
        match component {
            std::path::Component::Normal(part) if part != ".git" => normalized.push(part),
            std::path::Component::CurDir => {}
            _ => {
                return Err("Image must stay inside the selected project directory".into());
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err("Invalid workspace image path".into());
    }
    let ext = normalized
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif") {
        return Err("Only PNG, JPEG, WebP and GIF workspace images can be attached".into());
    }
    let full = root.join(&normalized);
    full.to_str()
        .map(str::to_owned)
        .ok_or_else(|| "Image path must be valid UTF-8".to_owned())
}

fn parse_models(result: &Value) -> Vec<ModelOption> {
    let rows = result["data"]
        .as_array()
        .or_else(|| result["models"].as_array());
    let Some(rows) = rows else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for row in rows.iter().take(32) {
        let id = s(row, "model");
        let id = if id.is_empty() { s(row, "id") } else { id };
        if id.is_empty() || id.len() > 128 {
            continue;
        }
        let label = s(row, "displayName");
        let label = if label.is_empty() {
            let name = s(row, "name");
            if name.is_empty() {
                id
            } else {
                name
            }
        } else {
            label
        };
        let mut efforts = Vec::new();
        if let Some(list) = row["supportedReasoningEfforts"]
            .as_array()
            .or_else(|| row["reasoningEfforts"].as_array())
        {
            for item in list.iter().take(64) {
                let effort = item
                    .as_str()
                    .or_else(|| item["reasoningEffort"].as_str())
                    .or_else(|| item["effort"].as_str())
                    .unwrap_or_default();
                if effort_id(effort) && !efforts.iter().any(|e| e == effort) {
                    efforts.push(effort.to_owned());
                }
            }
        }
        let default_effort = row["defaultReasoningEffort"]
            .as_str()
            .filter(|e| effort_id(e) && (efforts.is_empty() || efforts.iter().any(|v| v == e)))
            .map(str::to_owned);
        if !out.iter().any(|m: &ModelOption| m.id == id) {
            out.push(ModelOption {
                id: bounded_text(id, 128),
                label: bounded_text(label, 128),
                efforts,
                default_effort,
            });
        }
    }
    out
}

fn same_project_cwd(expected_root: &str, candidate: &str) -> bool {
    if candidate == expected_root {
        return true;
    }
    if candidate.is_empty() {
        return false;
    }
    Path::new(candidate)
        .canonicalize()
        .ok()
        .and_then(|p| p.to_str().map(|s| s == expected_root))
        .unwrap_or(false)
}

fn first_line_preview(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let line = trimmed.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (idx, ch) in line.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    bounded_text(&out, max_chars * 4)
}

fn count_diff_lines(diff: &str, kind: &str) -> (usize, usize) {
    // App Server can supply the full contents for a creation or deletion.
    // Only an update (or a patch with unified file headers) uses +/- lines.
    if matches!(kind, "add" | "delete")
        && !(diff.starts_with("--- ")
            && diff.lines().nth(1).is_some_and(|l| l.starts_with("+++ "))
            && diff.lines().nth(2).is_some_and(|l| l.starts_with("@@ ")))
    {
        let n = diff.lines().count();
        return if kind == "add" { (n, 0) } else { (0, n) };
    }
    let mut in_hunk = false;
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in diff.lines() {
        if line.starts_with("@@ ") {
            in_hunk = true;
        }
        // Inside a hunk, even a line that looks like a file header is
        // source text, e.g. an added `++counter` expression.
        if !in_hunk && (line.starts_with("+++ ") || line.starts_with("--- ")) {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added, removed)
}

fn format_file_changes(changes: &Value, max_len: usize) -> (String, usize, usize, Vec<String>) {
    let mut out = String::new();
    let mut total_added = 0usize;
    let mut total_removed = 0usize;
    let mut paths = Vec::new();
    let Some(list) = changes.as_array() else {
        return (bounded_text(&changes.to_string(), max_len), 0, 0, paths);
    };
    for (index, change) in list.iter().take(24).enumerate() {
        let path = s(change, "path");
        // v2 uses a tagged PatchChangeKind. Older history can have only
        // the kind string. Never infer rename targets from diff contents.
        let operation = &change["kind"];
        let kind = operation.as_str().unwrap_or_else(|| s(operation, "type"));
        let moved_to = (kind == "update")
            .then(|| {
                operation["move_path"]
                    .as_str()
                    .or_else(|| operation["movePath"].as_str())
            })
            .flatten()
            .filter(|target| !target.is_empty() && *target != path);
        let diff = s(change, "diff");
        for name in std::iter::once(path).chain(moved_to) {
            if !name.is_empty()
                && name.len() <= 2048
                && !contains_unsafe_char(name)
                && !paths.iter().any(|p| p == name)
            {
                paths.push(name.to_owned());
            }
        }
        let (added, removed) = count_diff_lines(diff, kind);
        total_added += added;
        total_removed += removed;
        if index > 0 {
            append(&mut out, "\n\n", max_len);
        }
        let mut header = format!("--- {}", if path.is_empty() { "(file)" } else { path });
        if let Some(target) = moved_to {
            header.push_str(" → ");
            header.push_str(target);
        }
        if !kind.is_empty() {
            header.push_str(&format!(" [{kind}]"));
        }
        if added > 0 || removed > 0 {
            header.push_str(&format!(" (+{added} -{removed})"));
        }
        append(&mut out, &header, max_len);
        if !diff.is_empty() {
            append(&mut out, "\n", max_len);
            append(&mut out, diff, max_len);
        }
    }
    (out, total_added, total_removed, paths)
}

fn format_token_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn format_plan_update(params: &Value) -> Option<String> {
    let mut lines = Vec::new();
    let explanation = s(params, "explanation").trim();
    if !explanation.is_empty() {
        lines.push(bounded_text(explanation, 240));
    }
    if let Some(steps) = params["plan"].as_array() {
        for step in steps.iter().take(12) {
            let label = s(step, "step").trim();
            if label.is_empty() {
                continue;
            }
            let icon = match s(step, "status") {
                "completed" => "✓",
                "inProgress" | "in_progress" => "▸",
                _ => "○",
            };
            lines.push(format!("{icon} {}", bounded_text(label, 180)));
        }
    }
    if lines.is_empty() {
        None
    } else {
        Some(bounded_text(&lines.join("\n"), 2048))
    }
}

fn format_token_usage(params: &Value) -> Option<String> {
    let usage = if params["tokenUsage"].is_object() {
        &params["tokenUsage"]
    } else if params["usage"].is_object() {
        &params["usage"]
    } else {
        params
    };
    let total = usage["total"]["totalTokens"]
        .as_u64()
        .or_else(|| usage["last"]["totalTokens"].as_u64())
        .or_else(|| usage["totalTokens"].as_u64())
        .or_else(|| usage["total_tokens"].as_u64())?;
    let window = usage["modelContextWindow"]
        .as_u64()
        .or_else(|| usage["contextWindow"].as_u64())
        .or_else(|| params["modelContextWindow"].as_u64());
    if let Some(window) = window.filter(|w| *w > 0) {
        let pct = ((total as f64 / window as f64) * 100.0).min(100.0);
        Some(format!(
            "上下文 {} / {} ({:.0}%)",
            format_token_count(total),
            format_token_count(window),
            pct
        ))
    } else {
        Some(format!("Tokens {}", format_token_count(total)))
    }
}

fn push_stderr_tail(tail: &mut Vec<u8>, chunk: &[u8]) {
    if chunk.len() >= MAX_STDERR_TAIL {
        tail.clear();
        tail.extend_from_slice(&chunk[chunk.len() - MAX_STDERR_TAIL..]);
        return;
    }
    let overflow = (tail.len() + chunk.len()).saturating_sub(MAX_STDERR_TAIL);
    if overflow > 0 {
        tail.drain(..overflow);
    }
    tail.extend_from_slice(chunk);
}

impl Session {
    fn new(view: Snapshot) -> Self {
        Self {
            view,
            owns_idle_gate: false,
            seq: 0,
            request: None,
            steering: None,
            stopping: None,
            write: Vec::new(),
            written: 0,
            turn: None,
            cancel: false,
            approvals: VecDeque::new(),
            records: VecDeque::new(),
            file_changes: HashMap::new(),
            streamed_outputs: HashMap::new(),
            history_cursor: None,
            pending_user: None,
            unnamed_threads: HashSet::new(),
            changed: true,
        }
    }

    fn next(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    fn enqueue(&mut self, v: Value) -> Result<(), String> {
        if self.write.len() > 512 * 1024 {
            return Err(invalid("output queue limit"));
        }
        serde_json::to_writer(&mut self.write, &v).map_err(|e| e.to_string())?;
        self.write.push(b'\n');
        Ok(())
    }

    fn rpc(&mut self, r: Request, method: &str, params: Value) -> Result<(), String> {
        if self.request.is_some() {
            return Err(invalid("overlapping operation"));
        }
        let id = self.next();
        self.request = Some((r, id, Instant::now()));
        let mut request = json!({"id":id,"method":method});
        request["params"] = params;
        self.enqueue(request)
    }

    fn run(
        &mut self,
        command: &mut Command,
        rx: Receiver<Action>,
        state: &Mutex<Arc<Snapshot>>,
        busy: &AtomicBool,
    ) -> Result<(), String> {
        let mut process = Process(
            command
                .spawn()
                .map_err(|e| format!("Cannot start codex app-server: {e}"))?,
        );
        let mut stdin = process.0.stdin.take().ok_or("Missing Codex input")?;
        let mut stdout = process.0.stdout.take().ok_or("Missing Codex output")?;
        let mut stderr = process.0.stderr.take();
        for fd in [stdin.as_raw_fd(), stdout.as_raw_fd()] {
            nonblocking(fd).map_err(|e| e.to_string())?
        }
        if let Some(ref err_pipe) = stderr {
            let _ = nonblocking(err_pipe.as_raw_fd());
        }
        self.rpc(
            Request::Init,
            "initialize",
            json!({"clientInfo":{"name":"jterm_ide","version":env!("CARGO_PKG_VERSION"),"title":"Codex IDE"},"capabilities":{"experimentalApi":false}}),
        )?;
        let mut partial = Vec::new();
        let mut stderr_tail = Vec::new();
        let mut buf = [0; 32768];
        let mut err_buf = [0; 4096];
        let mut last = Instant::now();
        loop {
            self.expire_steering();
            self.check_stop_timeout()?;
            if self
                .request
                .as_ref()
                .is_some_and(|(_, _, at)| at.elapsed() > Duration::from_secs(45))
            {
                return Err(invalid("request timed out"));
            }
            if let Some(ref mut err_pipe) = stderr {
                for _ in 0..4 {
                    match err_pipe.read(&mut err_buf) {
                        Ok(0) => {
                            stderr = None;
                            break;
                        }
                        Ok(n) => push_stderr_tail(&mut stderr_tail, &err_buf[..n]),
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                            ) =>
                        {
                            break
                        }
                        Err(_) => {
                            stderr = None;
                            break;
                        }
                    }
                }
            }
            if self.written < self.write.len() {
                match stdin.write(&self.write[self.written..]) {
                    Ok(0) => return Err(invalid("input closed")),
                    Ok(n) => self.written += n,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {}
                    Err(e) => return Err(e.to_string()),
                }
                if self.written == self.write.len() {
                    self.write.clear();
                    self.written = 0
                }
            }
            let mut read = false;
            for _ in 0..8 {
                match stdout.read(&mut buf) {
                    Ok(0) => {
                        if let Some(ref mut err_pipe) = stderr {
                            while let Ok(n) = err_pipe.read(&mut err_buf) {
                                if n == 0 {
                                    break;
                                }
                                push_stderr_tail(&mut stderr_tail, &err_buf[..n]);
                            }
                        }
                        let stderr_msg = String::from_utf8_lossy(&stderr_tail);
                        let diag = bounded_text(stderr_msg.trim(), 512);
                        if diag.is_empty() {
                            return Err(
                                "Codex server exited. Check your CLI installation and account."
                                    .into(),
                            );
                        }
                        return Err(format!("Codex server exited: {diag}"));
                    }
                    Ok(n) => {
                        read = true;
                        for part in buf[..n].split_inclusive(|b| *b == b'\n') {
                            if partial.len() + part.len() > MAX_PACKET {
                                return Err(invalid("message exceeds 16 MiB"));
                            }
                            partial.extend_from_slice(part);
                            if part.last() == Some(&b'\n') {
                                let msg: Value = serde_json::from_slice(&partial)
                                    .map_err(|_| invalid("invalid JSON"))?;
                                partial.clear();
                                self.receive(msg)?;
                            }
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) =>
                    {
                        break
                    }
                    Err(e) => return Err(e.to_string()),
                }
            }
            if self.cancel && self.turn.is_some() && self.request.is_none() {
                self.cancel = false;
                self.rpc(
                    Request::Interrupt,
                    "turn/interrupt",
                    json!({"threadId":self.view.thread_id,"turnId":self.turn}),
                )?;
            }
            if self.changed && (!self.view.running || last.elapsed() >= Duration::from_millis(30)) {
                self.publish(state, busy);
                last = Instant::now();
            }
            if !read && (self.view.running || self.request.is_some()) && self.write.is_empty() {
                let mut fds = [libc::pollfd {
                    fd: stdout.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                }];
                // Wait directly on stdout readiness so streaming deltas wake
                // immediately without spinning while remaining responsive to commands.
                // SAFETY: `fds` points to one valid pollfd with an open pipe fd.
                unsafe {
                    libc::poll(fds.as_mut_ptr(), 1, 15);
                }
                match rx.try_recv() {
                    Ok(action) => {
                        self.action(action)?;
                        self.publish(state, busy);
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => {}
                    Err(crossbeam_channel::TryRecvError::Disconnected) => return Ok(()),
                }
                continue;
            }
            let wait = if read || !self.write.is_empty() {
                0
            } else {
                80
            };
            match rx.recv_timeout(Duration::from_millis(wait)) {
                Ok(action) => {
                    self.action(action)?;
                    self.publish(state, busy);
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }

    fn retain_listed_placeholders(&mut self) {
        self.unnamed_threads
            .retain(|id| self.view.threads.iter().any(|thread| &thread.id == id));
    }

    fn resolve_local_title(&mut self, title: Option<&str>) {
        let Some(id) = self.view.thread_id.as_ref() else {
            return;
        };
        if !self.unnamed_threads.remove(id) {
            return;
        }
        if let Some(title) = title.filter(|text| !text.trim().is_empty()) {
            if let Some(thread) = self.view.threads.iter_mut().find(|thread| &thread.id == id) {
                thread.title = bounded_text(title, 120);
            }
        }
    }

    fn clear(&mut self) {
        self.reset_steering();
        self.view.steer_accepted = None;
        self.records.clear();
        self.file_changes.clear();
        self.streamed_outputs.clear();
        self.approvals.clear();
        self.history_cursor = None;
        self.pending_user = None;
        self.turn = None;
        self.cancel = false;
        self.view.thread_id = None;
        self.view.permission = self.view.permission.on_switch();
        self.view.has_more_turns = false;
        self.view.active_plan = None;
        self.view.token_summary = None;
        self.view.reasoning_summary = None;
        self.view.error = None;
        self.changed = true;
    }

    // Once a client accepts a send, the editor may already be empty. Keep
    // the recoverable input locally without presenting it as chat history
    // or assuming the server did (or did not) process it. Never replay it.
    fn preserve_unconfirmed_input(&mut self) {
        let Some(input) = self.pending_user.take() else {
            return;
        };
        let id = self.next();
        self.records.push_back(Record {
            // Server item keys always contain a colon.
            key: format!("unconfirmed-{id}"),
            item: Entry {
                id,
                kind: "status".into(),
                item_type: "unconfirmedInput".into(),
                status: "unconfirmed".into(),
                text: input.text,
                details: "请先核对会话再决定是否重发。复制原文不包含附件。".into(),
                paths: input.paths,
            },
            clipped_patch: None,
            assistant_paths: Default::default(),
        });
        self.changed = true;
    }

    fn disconnect(&mut self, error: String) {
        self.preserve_unconfirmed_input();
        // Published approvals are derived from this queue, not from view.
        self.approvals.clear();
        self.reset_steering();
        self.view.running = false;
        self.view.ready = false;
        self.view.status = "Codex disconnected".into();
        self.view.error = Some(error);
    }

    fn idle(&mut self) {
        self.reset_steering();
        self.view.running = false;
        self.view.ready = true;
        self.cancel = false;
        self.turn = None;
        self.pending_user = None;
        self.view.reasoning_summary = None;
        self.approvals.clear();
        self.file_changes.clear();
        self.streamed_outputs.clear();
        self.changed = true;
        self.view.status = "Ready".into();
    }

    fn can_steer(&self) -> bool {
        self.view.ready
            && self.view.running
            && self.view.thread_id.is_some()
            && self.turn.is_some()
            && self.request.is_none()
            && self.steering.is_none()
            && self.approvals.is_empty()
            && !self.cancel
            && self.stopping.is_none()
    }

    fn reset_steering(&mut self) {
        self.view.steer_token = None;
        self.steering = None;
        self.stopping = None;
    }

    // The interrupt reply confirms receipt, not completion. If the final
    // notification never comes, we cannot safely offer another turn on
    // this connection. Follow the same failure path as an RPC timeout.
    fn check_stop_timeout(&self) -> Result<(), String> {
        if let Some(Stop::Acknowledged(at)) = self.stopping {
            if at.elapsed() >= Duration::from_secs(45) {
                return Err(
                    "Stop unconfirmed. Reconnect and check the conversation before retrying."
                        .into(),
                );
            }
        }
        Ok(())
    }

    fn expire_steering(&mut self) {
        if self
            .steering
            .is_some_and(|(_, _, at)| at.elapsed() >= Duration::from_secs(45))
        {
            self.steering = None;
            self.view.error =
                Some("Follow-up unconfirmed. Check the conversation before retrying.".into());
            self.changed = true;
        }
    }

    fn action(&mut self, cmd: Action) -> Result<(), String> {
        // A delayed notification can publish a ready snapshot between
        // Client::idle claiming the gate and this dequeue. Such snapshots
        // (and unrelated queued controls) must not accept a second send.
        if !matches!(
            cmd,
            Action::Steer(..) | Action::Decide(..) | Action::Interrupt
        ) {
            self.owns_idle_gate = true;
        }
        let idle = self.view.ready && !self.view.running && self.request.is_none();
        match cmd {
            Action::New if idle => {
                self.clear();
                self.idle();
            }
            Action::Resume(id) if idle && self.view.threads.iter().any(|t| t.id == id) => {
                self.view.ready = false;
                self.view.status = "Restoring thread…".into();
                self.view.error = None;
                self.rpc(
                    Request::Resume(id.clone()),
                    "thread/resume",
                    self.settings(Some(&id)),
                )?;
            }
            Action::RefreshThreads if idle => {
                self.view.ready = false;
                self.view.status = "Refreshing threads…".into();
                self.view.error = None;
                self.rpc(
                    Request::List {
                        fetch_models: false,
                    },
                    "thread/list",
                    json!({"cwd":self.view.root,"limit":MAX_THREADS,"archived":false}),
                )?;
            }
            Action::LoadOlderTurns if idle => {
                if let (Some(thread_id), Some(cursor)) =
                    (self.view.thread_id.clone(), self.history_cursor.clone())
                {
                    self.view.ready = false;
                    self.view.status = "Loading earlier turns…".into();
                    self.view.error = None;
                    self.rpc(
                        Request::OlderHistory,
                        "thread/turns/list",
                        json!({"threadId":thread_id,"limit":16,"cursor":cursor,"itemsView":"full","sortDirection":"desc"}),
                    )?;
                }
            }
            Action::ArchiveThread(id) if idle && self.view.threads.iter().any(|t| t.id == id) => {
                self.view.ready = false;
                self.view.status = "Archiving thread…".into();
                self.view.error = None;
                self.rpc(
                    Request::Archive(id.clone()),
                    "thread/archive",
                    json!({"threadId": id}),
                )?;
            }
            Action::Permission(permission) if idle => {
                self.view.permission = permission;
                self.view.error = None;
                self.idle();
            }
            Action::SetModel(model, effort) if idle => {
                self.view.selected_model = model;
                self.view.selected_effort = effort;
                self.view.error = None;
                self.idle();
            }
            Action::Send(text, images) if idle => {
                self.view.steer_accepted = None;
                self.view.error = None;
                self.view.running = true;
                self.view.active_plan = None;
                self.view.reasoning_summary = None;
                self.view.status = "Working…".into();
                let mut pasted_images = 0;
                let mut paths = Vec::new();
                for image in &images {
                    match image {
                        Attachment::File(path) => paths.push(path.clone()),
                        Attachment::Pasted(_) => pasted_images += 1,
                    }
                }
                self.pending_user = Some(PendingInput {
                    text: text.clone(),
                    paths,
                    pasted_images,
                });
                if self.view.thread_id.is_some() {
                    self.send_turn(&text, &images)?
                } else {
                    self.rpc(
                        Request::Start(text, images),
                        "thread/start",
                        self.settings(None),
                    )?
                }
            }
            Action::Steer(token, text)
                if self.view.steer_token == Some(token) && self.can_steer() =>
            {
                self.view.steer_token = None;
                self.view.error = None;
                let id = self.next();
                self.enqueue(json!({"id":id,"method":"turn/steer","params":{
                    "threadId":self.view.thread_id,
                    "expectedTurnId":self.turn,
                    "input":[{"type":"text","text":text,"text_elements":[]}]
                }}))?;
                self.steering = Some((id, token, Instant::now()));
            }
            Action::Interrupt if self.view.running && self.stopping.is_none() => {
                self.reset_steering();
                self.stopping = Some(Stop::Requested);
                self.cancel = true;
                self.view.status = "Stopping…".into();
                while let Some(p) = self.approvals.pop_front() {
                    self.reply(p.id, false)?
                }
            }
            Action::Decide(token, allow)
                if self.approvals.front().is_some_and(|a| a.ui.token == token) =>
            {
                if let Some(p) = self.approvals.pop_front() {
                    self.reply(p.id, allow)?
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn settings(&self, id: Option<&str>) -> Value {
        let permission = if id.is_some() {
            self.view.permission.on_switch()
        } else {
            self.view.permission
        };
        let (sandbox, _, approval) = permission.policy();
        let mut value = json!({"cwd":self.view.root,"sandbox":sandbox,"approvalPolicy":approval,"approvalsReviewer":"user"});
        if let Some(id) = id {
            value["threadId"] = json!(id);
        }
        if let Some(model) = &self.view.selected_model {
            value["model"] = json!(model);
        }
        value
    }

    fn send_turn(&mut self, text: &str, images: &[Attachment]) -> Result<(), String> {
        let mut input = Vec::new();
        if !text.trim().is_empty() {
            input.push(json!({"type":"text","text":text,"text_elements":[]}));
        }
        for image in images {
            input.push(match image {
                Attachment::File(path) => json!({"type":"localImage","path":path}),
                Attachment::Pasted(image) => json!({"type":"image","url":image.url}),
            });
        }
        let (_, sandbox, approval) = self.view.permission.policy();
        let mut params = json!({"threadId": self.view.thread_id, "sandboxPolicy":{"type":sandbox},
            "approvalPolicy":approval,"approvalsReviewer":"user"});
        params["input"] = Value::Array(input);
        if let Some(model) = &self.view.selected_model {
            params["model"] = json!(model);
        }
        if let Some(effort) = &self.view.selected_effort {
            params["effort"] = json!(effort);
        }
        self.rpc(Request::Turn, "turn/start", params)
    }

    fn reply(&mut self, id: Value, allow: bool) -> Result<(), String> {
        self.enqueue(json!({"id":id,"result":{"decision":if allow{"accept"}else{"decline"}}}))
    }
}

impl Session {
    // A pending approval binds to the complete patch, including content
    // beyond the transcript preview. Identical retransmissions are harmless.
    fn invalidate_changed_patch(
        &mut self,
        key: &str,
        id: &str,
        changes: &Value,
    ) -> Result<(), String> {
        if self.file_changes.get(key) == Some(changes) {
            return Ok(());
        }
        while let Some(index) = self
            .approvals
            .iter()
            .position(|a| a.item == id && a.ui.kind == "file")
        {
            let request = self.approvals.remove(index).unwrap();
            self.decline_with_notice(
                request.id,
                "File change updated. Declined the previous approval request.",
            )?;
        }
        Ok(())
    }

    fn receive(&mut self, mut v: Value) -> Result<(), String> {
        if let Some(method) = v["method"].as_str() {
            let p = &v["params"];
            if !v["id"].is_null() {
                return self.server_request(v["id"].clone(), method, p);
            }
            if self.view.thread_id.as_deref() != Some(s(p, "threadId")) {
                return Ok(());
            }
            if method == "serverRequest/resolved" {
                self.approvals.retain(|a| a.id != p["requestId"]);
                self.changed = true;
                return Ok(());
            }
            if method == "thread/tokenUsage/updated" {
                if let Some(summary) = format_token_usage(p) {
                    self.view.token_summary = Some(summary);
                    self.changed = true;
                }
                return Ok(());
            }
            if method == "turn/plan/updated" {
                // Older servers omit turnId. Even those plans are only
                // meaningful while a turn has actually been established.
                let Some(active) = self.turn.as_deref() else {
                    return Ok(());
                };
                if !p["turnId"].is_null() && s(p, "turnId") != active {
                    return Ok(());
                }
                self.view.active_plan = format_plan_update(p);
                self.changed = true;
                return Ok(());
            }
            let turn_id = s(&p["turn"], "id");
            if method == "turn/started"
                && self.view.running
                && self.turn.is_none()
                && matches!(self.request, Some((Request::Turn, _, _)))
                && !turn_id.is_empty()
            {
                self.turn = Some(turn_id.into());
            }
            if method == "error"
                && p["willRetry"] != true
                && self.turn.is_none()
                && s(p, "turnId").is_empty()
            {
                self.view.error = Some(bounded_text(s(&p["error"], "message"), 4096));
                if self.view.running && self.request.is_none() {
                    self.idle();
                } else {
                    self.changed = true;
                }
                return Ok(());
            }
            let Some(turn) = self.turn.clone() else {
                return Ok(());
            };
            if method == "turn/completed" && turn_id == turn {
                // Completion can overtake the start or interrupt response.
                // Retire only the finished turn's RPC before publishing Ready,
                // so a newly queued message cannot be silently discarded.
                if matches!(
                    self.request,
                    Some((Request::Turn | Request::Interrupt, _, _))
                ) {
                    self.request = None;
                }
                let info = &p["turn"];
                if let Some(items) = info["items"].as_array() {
                    for item in items {
                        self.item(&turn, item);
                    }
                }
                self.idle();
                self.view.status = match s(info, "status") {
                    "interrupted" => "Stopped",
                    "failed" => {
                        self.view.error = Some(bounded_text(s(&info["error"], "message"), 4096));
                        "Failed"
                    }
                    _ => "Ready",
                }
                .into();
                return Ok(());
            }
            if s(p, "turnId") != turn {
                return Ok(());
            }
            match method {
                "item/started" | "item/completed" => {
                    let item = &p["item"];
                    let id = s(item, "id");
                    if method == "item/completed" {
                        self.approvals.retain(|a| a.item != id);
                    } else if s(item, "type") == "userMessage"
                        && item["content"].as_array().is_none_or(|chunks| {
                            chunks.iter().take(128).all(|chunk| {
                                s(chunk, "type") == "text" && s(chunk, "text").trim().is_empty()
                            })
                        })
                    {
                        // An empty start is not a receipt. Keep the draft
                        // recoverable until the actual user item arrives.
                        return Ok(());
                    } else if s(item, "type") == "fileChange" {
                        self.invalidate_changed_patch(
                            &format!("{turn}:{id}"),
                            id,
                            &item["changes"],
                        )?;
                    }
                    self.item(&turn, item);
                }
                "item/fileChange/patchUpdated" => {
                    let id = s(p, "itemId");
                    if id.is_empty() || id.len() > 256 {
                        return Ok(());
                    }
                    let key = format!("{turn}:{id}");
                    self.invalidate_changed_patch(&key, id, &p["changes"])?;
                    // Never resurrect completed, evicted or unrelated items.
                    if !self.records.iter().rev().any(|r| {
                        r.key == key
                            && r.item.item_type == "fileChange"
                            && r.item.status == "inProgress"
                    }) {
                        return Ok(());
                    }
                    let mut item = json!({"type":"fileChange","id":id,"status":"inProgress"});
                    item["changes"] = v["params"]["changes"].take();
                    self.item(&turn, &item);
                }
                "item/agentMessage/delta"
                | "item/commandExecution/outputDelta"
                | "item/fileChange/outputDelta"
                | "item/plan/delta" => {
                    let item_id = s(p, "itemId");
                    if item_id.is_empty() {
                        return Ok(());
                    }
                    let key = format!("{turn}:{item_id}");
                    let is_output = method.contains("outputDelta");
                    let delta = s(p, "delta");
                    if is_output {
                        let stream = self.streamed_outputs.entry(key.clone()).or_default();
                        append(stream, delta, MAX_DETAIL);
                    }
                    if let Some(record) = self.records.iter_mut().rev().find(|r| r.key == key) {
                        record.append_delta(delta, is_output);
                        self.changed = true;
                    } else if method == "item/commandExecution/outputDelta" {
                        self.item(
                            &turn,
                            &json!({"type":"commandExecution","status":"inProgress","command":"","aggregatedOutput":delta,"id":item_id}),
                        );
                    } else if method == "item/fileChange/outputDelta" {
                        self.item(
                            &turn,
                            &json!({"type":"fileChange","status":"inProgress","changes":[],"id":item_id}),
                        );
                        // item() already uses the buffered first delta.
                    } else if method == "item/plan/delta" {
                        self.item(&turn, &json!({"type":"plan","text":delta,"id":item_id}));
                    } else {
                        self.item(
                            &turn,
                            &json!({"type":"agentMessage","text":delta,"id":item_id}),
                        );
                    }
                }
                "item/reasoning/summaryTextDelta" => {
                    let delta = s(p, "delta");
                    if !delta.is_empty() {
                        let summary = self.view.reasoning_summary.get_or_insert_with(String::new);
                        append(summary, delta, MAX_REASONING_SUMMARY);
                        self.changed = true;
                    }
                }
                "error" if p["willRetry"] != true => {
                    self.view.error = Some(bounded_text(s(&p["error"], "message"), 4096));
                    self.changed = true;
                }
                _ => {}
            }
            return Ok(());
        }
        if let Some((id, token, _)) = self.steering {
            if v["id"].as_u64() == Some(id) {
                self.steering = None;
                self.changed = true;
                let result_turn = v["result"]["turnId"].as_str();
                if !v["error"].is_null() {
                    let detail = bounded_text(s(&v["error"], "message"), 512);
                    self.view.error = Some(format!("Follow-up rejected: {detail}"));
                } else if result_turn.is_some() && result_turn == self.turn.as_deref() {
                    self.view.steer_accepted = Some(token);
                } else {
                    self.view.error = Some("Follow-up not confirmed for this turn.".into());
                }
                return Ok(());
            }
        }
        let Some((_, id, _)) = self.request.as_ref() else {
            return Ok(());
        };
        if v["id"].as_u64() != Some(*id) {
            return Ok(());
        }
        let (req, _, _) = self.request.take().unwrap();
        if !v["error"].is_null() {
            let error = bounded_text(s(&v["error"], "message"), 4096);
            if matches!(req, Request::Init) {
                return Err(error);
            }
            if matches!(req, Request::Models) {
                // Older servers may not implement model/list; stay ready without error.
                self.idle();
                return Ok(());
            }
            if matches!(req, Request::Start(..) | Request::Turn) {
                self.preserve_unconfirmed_input();
            }
            self.idle();
            self.view.error = Some(error);
            self.changed = true;
            return Ok(());
        }
        let result = &v["result"];
        self.changed = true;
        match req {
            Request::Init => {
                if s(result, "userAgent").is_empty() {
                    return Err(invalid("missing server identity"));
                }
                self.enqueue(json!({"method":"initialized"}))?;
                self.rpc(
                    Request::List { fetch_models: true },
                    "thread/list",
                    json!({"cwd":self.view.root,"limit":MAX_THREADS,"archived":false}),
                )?;
            }
            Request::List { fetch_models } => {
                let mut threads = Vec::new();
                for row in result["data"]
                    .as_array()
                    .ok_or_else(|| invalid("invalid thread list"))?
                    .iter()
                    .take(MAX_THREADS)
                {
                    let id = s(row, "id");
                    if !same_project_cwd(&self.view.root, s(row, "cwd"))
                        || id.is_empty()
                        || id.len() > 128
                        || s(&row["status"], "type") == "active"
                    {
                        continue;
                    }
                    let title = server_title(row);
                    if title.is_some() {
                        self.unnamed_threads.remove(id);
                    }
                    threads.push(Thread {
                        id: id.into(),
                        title: bounded_text(title.unwrap_or(id), 120),
                    });
                }
                self.view.threads = threads;
                self.retain_listed_placeholders();
                if fetch_models {
                    self.rpc(Request::Models, "model/list", json!({}))?;
                } else {
                    self.idle();
                }
            }
            Request::Models => {
                let models = parse_models(result);
                if self.view.selected_model.is_none() {
                    if let Some(default_row) = result["data"]
                        .as_array()
                        .or_else(|| result["models"].as_array())
                        .and_then(|rows| rows.iter().find(|r| r["isDefault"] == true))
                    {
                        let id = s(default_row, "model");
                        let id = if id.is_empty() {
                            s(default_row, "id")
                        } else {
                            id
                        };
                        if !id.is_empty() {
                            self.view.selected_model = Some(bounded_text(id, 128));
                        }
                        if self.view.selected_effort.is_none() {
                            self.view.selected_effort =
                                models.iter().find(|m| m.id == id).and_then(|m| {
                                    m.default_effort
                                        .clone()
                                        .or_else(|| m.efforts.first().cloned())
                                });
                        }
                    }
                }
                self.view.models = models;
                self.idle();
            }
            Request::Archive(archived_id) => {
                self.view.threads.retain(|t| t.id != archived_id);
                self.unnamed_threads.remove(&archived_id);
                if self.view.thread_id.as_deref() == Some(archived_id.as_str()) {
                    self.clear();
                }
                self.idle();
            }
            Request::Start(_, _) | Request::Resume(_) => {
                let thread = &result["thread"];
                let id = s(thread, "id");
                let permission = if matches!(req, Request::Resume(_)) {
                    self.view.permission.on_switch()
                } else {
                    self.view.permission
                };
                let (_, sandbox, approval) = permission.policy();
                let reviewer_ok =
                    result["approvalsReviewer"].is_null() || result["approvalsReviewer"] == "user";
                if id.is_empty()
                    || id.len() > 128
                    || !same_project_cwd(&self.view.root, s(result, "cwd"))
                    || !same_project_cwd(&self.view.root, s(thread, "cwd"))
                    || result["approvalPolicy"] != approval
                    || !reviewer_ok
                    || s(&result["sandbox"], "type") != sandbox
                {
                    return Err(invalid("unexpected project, approval or sandbox scope"));
                }
                if self.view.selected_model.is_none() {
                    let model = s(result, "model");
                    if !model.is_empty() {
                        self.view.selected_model = Some(bounded_text(model, 128));
                    }
                }
                if self.view.selected_effort.is_none() {
                    let effort = s(result, "reasoningEffort");
                    if effort_id(effort) {
                        self.view.selected_effort = Some(effort.to_owned());
                    }
                }
                if let Request::Resume(wanted) = &req {
                    if wanted != id {
                        return Err(invalid("wrong thread resumed"));
                    }
                    self.clear();
                }
                if let Request::Start(text, images) = req {
                    if self.cancel {
                        self.idle();
                        return Ok(());
                    }
                    self.view.thread_id = Some(id.into());
                    let title = server_title(thread);
                    self.view.threads.retain(|t| t.id != id);
                    self.view.threads.insert(
                        0,
                        Thread {
                            id: id.into(),
                            title: bounded_text(title.unwrap_or(id), 120),
                        },
                    );
                    self.view.threads.truncate(MAX_THREADS);
                    self.retain_listed_placeholders();
                    if title.is_none() {
                        self.unnamed_threads.insert(id.into());
                    } else {
                        self.unnamed_threads.remove(id);
                    }
                    self.send_turn(&text, &images)?;
                } else {
                    self.view.thread_id = Some(id.into());
                    if let Some(title) = server_title(thread) {
                        self.resolve_local_title(Some(title));
                    }
                    if s(thread, "historyMode") == "paginated"
                        || thread["turns"].as_array().is_none_or(Vec::is_empty)
                    {
                        self.rpc(
                            Request::History,
                            "thread/turns/list",
                            json!({"threadId":id,"limit":16,"itemsView":"full","sortDirection":"desc"}),
                        )?;
                    } else {
                        self.history_cursor = None;
                        self.view.has_more_turns = false;
                        self.restore(&thread["turns"], false, false);
                    }
                }
            }
            Request::History => {
                self.history_cursor = result["nextCursor"]
                    .as_str()
                    .filter(|c| !c.is_empty())
                    .map(str::to_owned);
                self.view.has_more_turns = self.history_cursor.is_some();
                self.restore(&result["data"], true, false);
            }
            Request::OlderHistory => {
                self.history_cursor = result["nextCursor"]
                    .as_str()
                    .filter(|c| !c.is_empty())
                    .map(str::to_owned);
                self.view.has_more_turns = self.history_cursor.is_some();
                self.restore(&result["data"], true, true);
            }
            Request::Turn => {
                let id = s(&result["turn"], "id");
                if id.is_empty() || self.turn.as_ref().is_some_and(|t| t != id) {
                    return Err(invalid("wrong turn started"));
                }
                if self.view.running {
                    self.turn = Some(id.into());
                }
            }
            Request::Interrupt => self.stopping = Some(Stop::Acknowledged(Instant::now())),
        }
        Ok(())
    }

    fn restore(&mut self, rows: &Value, reversed: bool, prepend: bool) {
        self.idle();
        let Some(rows) = rows.as_array() else {
            return;
        };
        let mut turns = rows.iter().collect::<Vec<_>>();
        if reversed {
            turns.reverse();
        }
        if !prepend {
            for turn in turns {
                let id = s(turn, "id");
                for item in turn["items"].as_array().into_iter().flatten() {
                    self.item(id, item);
                }
            }
            return;
        }
        let tail = std::mem::take(&mut self.records);
        let existing_keys: HashSet<_> = tail.iter().map(|r| r.key.as_str()).collect();
        for turn in turns {
            let id = s(turn, "id");
            for item in turn["items"].as_array().into_iter().flatten() {
                let item_id = s(item, "id");
                if existing_keys.contains(format!("{id}:{item_id}").as_str()) {
                    continue;
                }
                self.item(id, item);
            }
        }
        self.records.extend(tail);
        self.trim();
        self.changed = true;
    }

    fn decline_with_notice(&mut self, id: Value, notice: &str) -> Result<(), String> {
        self.view.error = Some(bounded_text(notice, 512));
        self.changed = true;
        self.reply(id, false)
    }

    fn server_request(&mut self, id: Value, method: &str, p: &Value) -> Result<(), String> {
        let kind = match method {
            "item/commandExecution/requestApproval" => "command",
            "item/fileChange/requestApproval" => "file",
            _ => {
                self.view.error = Some(format!(
                    "Unsupported Codex request: {}",
                    bounded_text(method, 128)
                ));
                self.changed = true;
                return self.enqueue(
                    json!({"id":id,"error":{"code":-32601,"message":"Unsupported request"}}),
                );
            }
        };
        if self.view.thread_id.as_deref() != Some(s(p, "threadId"))
            || self.turn.as_deref() != Some(s(p, "turnId"))
            || !self.view.running
            || self.cancel
            || self.stopping.is_some()
            || self.approvals.len() >= 8
            || s(p, "itemId").is_empty()
            || self.approvals.iter().any(|a| a.id == id)
        {
            return self.reply(id, false);
        }
        // Freeze the exact action while it is awaiting a one-shot decision.
        // Never substitute a truncated preview or accept blanket permissions.
        let mut evidence = p.clone();
        let (summary, cwd, command, diff, paths) = if kind == "command" {
            let cmd = s(p, "command");
            let dir = s(p, "cwd");
            if !p["networkApprovalContext"].is_null() {
                return self.decline_with_notice(
                    id,
                    "Auto-declined network approval request (not enabled in desktop Codex IDE).",
                );
            }
            if cmd.is_empty() || dir.is_empty() {
                return self
                    .decline_with_notice(id, "Auto-declined incomplete command approval request.");
            }
            let preview = first_line_preview(cmd, 80);
            (
                format!("运行命令 · {preview}"),
                bounded_text(dir, 512),
                bounded_text(cmd, 4096),
                String::new(),
                Vec::new(),
            )
        } else {
            if !p["grantRoot"].is_null() {
                return self.decline_with_notice(
                    id,
                    "Auto-declined blanket root permission request (single-action approvals only).",
                );
            }
            let key = format!("{}:{}", s(p, "turnId"), s(p, "itemId"));
            let Some(raw_changes) = self.file_changes.get(&key).cloned() else {
                return self.decline_with_notice(
                    id,
                    "Auto-declined file change approval because exact diff details were unavailable.",
                );
            };
            if raw_changes.as_array().is_none_or(Vec::is_empty) {
                return self
                    .decline_with_notice(id, "Auto-declined empty file change approval request.");
            }
            let (formatted_diff, added, removed, file_paths) =
                format_file_changes(&raw_changes, MAX_APPROVAL);
            let file_count = raw_changes.as_array().map_or(0, Vec::len);
            let summary = if added > 0 || removed > 0 {
                format!("修改 {file_count} 个文件 (+{added} -{removed})")
            } else {
                format!("修改 {file_count} 个文件")
            };
            let summary = if file_count > 24 {
                format!("{summary} · 仅统计前 24 项，请核对完整请求")
            } else {
                summary
            };
            evidence["changes"] = raw_changes;
            (
                summary,
                self.view.root.clone(),
                String::new(),
                formatted_diff,
                file_paths,
            )
        };
        let text = serde_json::to_string_pretty(&evidence).map_err(|e| e.to_string())?;
        if text.len() > MAX_APPROVAL {
            return self.decline_with_notice(
                id,
                "Auto-declined approval exceeding 64 KiB safety review limit.",
            );
        }
        if contains_unsafe_char(&text) {
            return self.decline_with_notice(
                id,
                "Auto-declined approval containing unsafe control or bidi characters.",
            );
        }
        // An old dialog from a closed client must not approve a new one.
        // Keep the random capability exactly representable by WebView JS.
        let token = (uuid::Uuid::new_v4().as_u128() as u64) & ((1_u64 << 53) - 1);
        self.view.steer_token = None;
        self.approvals.push_back(Pending {
            id,
            item: s(p, "itemId").to_owned(),
            ui: Approval {
                token,
                kind: kind.into(),
                text,
                summary,
                cwd,
                command,
                diff,
                paths,
            },
        });
        self.changed = true;
        Ok(())
    }

    fn item(&mut self, turn: &str, v: &Value) {
        let id = s(v, "id");
        if id.is_empty() || id.len() > 256 || turn.len() > 256 {
            return;
        }
        let key = format!("{turn}:{id}");
        let item_type = s(v, "type");
        let status = s(v, "status");
        let mut clipped_patch = None;
        let mut data = Entry {
            id: 0,
            kind: "activity".into(),
            item_type: item_type.into(),
            status: bounded_text(status, 32),
            text: String::new(),
            details: String::new(),
            paths: Vec::new(),
        };
        match item_type {
            "userMessage" => {
                data.kind = "user".into();
                self.pending_user = None;
                for chunk in v["content"].as_array().into_iter().flatten().take(128) {
                    match s(chunk, "type") {
                        "text" => append(&mut data.text, s(chunk, "text"), MAX_TEXT),
                        "localImage" => add_path(&mut data, s(chunk, "path")),
                        "image" => append(&mut data.text, "[Image]", MAX_TEXT),
                        _ => {}
                    }
                }
                // An image-only message still counts. A restored user item
                // also retires the placeholder, but a history page may start
                // midway through a conversation and cannot supply its title.
                self.resolve_local_title(self.view.running.then_some(data.text.as_str()));
            }
            "agentMessage" | "plan" => {
                data.kind = "assistant".into();
                data.text = bounded_text(s(v, "text"), MAX_TEXT);
            }
            "commandExecution" => {
                let mut read = false;
                for a in v["commandActions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(24)
                {
                    if s(a, "type") == "read" {
                        read = true;
                        add_path(&mut data, s(a, "path"))
                    }
                }
                let cmd = s(v, "command");
                let label = if read { "浏览文件" } else { "命令" };
                let cmd_preview = first_line_preview(cmd, 64);
                data.text = match (cmd_preview.is_empty(), status.is_empty()) {
                    (false, false) => format!("{label} · {cmd_preview} · {status}"),
                    (false, true) => format!("{label} · {cmd_preview}"),
                    (true, false) => format!("{label} · {status}"),
                    (true, true) => label.into(),
                };
                data.details = bounded_text(cmd, MAX_DETAIL);
                data.details.push('\n');
                let aggregated = s(v, "aggregatedOutput");
                if !aggregated.is_empty() {
                    append(&mut data.details, aggregated, MAX_DETAIL);
                } else if let Some(streamed) = self.streamed_outputs.get(&key) {
                    append(&mut data.details, streamed, MAX_DETAIL);
                }
                if let Some(code) = v["exitCode"].as_i64() {
                    data.details.push_str(&format!("\nexit {code}"))
                }
            }
            "fileChange" => {
                let changes_val = &v["changes"];
                let changes = changes_val.as_array().map_or(0, Vec::len);
                let (formatted, added, removed, file_paths) =
                    format_file_changes(changes_val, MAX_DETAIL);
                for path in &file_paths {
                    add_path(&mut data, path);
                }
                // Raw approval evidence may be much larger than the
                // transcript. Never retain it for history or finished items.
                if self.turn.as_deref() == Some(turn)
                    && status == "inProgress"
                    && changes_val.as_array().is_some_and(|a| !a.is_empty())
                    // Large requests cannot be approved. Bound retained JSON
                    // before cloning any potentially multi-megabyte patch.
                    && serde_json::to_writer(&mut [0u8; MAX_APPROVAL][..], changes_val).is_ok()
                {
                    self.file_changes.insert(key.clone(), changes_val.clone());
                } else {
                    self.file_changes.remove(&key);
                }
                let diff_stat = if added > 0 || removed > 0 {
                    format!(" (+{added} -{removed})")
                } else {
                    String::new()
                };
                data.text = if status.is_empty() {
                    format!("文件 {changes}{diff_stat}")
                } else {
                    format!("文件 {changes}{diff_stat} · {status}")
                };
                if changes > 24 {
                    data.text.push_str(" · 仅统计前 24 项");
                }
                if file_paths.len() > data.paths.len() {
                    data.text.push_str(" · 仅索引前 24 个路径");
                }
                if formatted.len() >= MAX_DETAIL {
                    data.text.push_str(" · 差异预览已达上限");
                }
                if changes > 24 || formatted.len() >= MAX_DETAIL {
                    use std::hash::{DefaultHasher, Hash, Hasher};
                    let mut hasher = DefaultHasher::new();
                    changes_val.hash(&mut hasher);
                    clipped_patch = Some((hasher.finish(), 1u64));
                }
                if !formatted.is_empty() {
                    data.details = formatted;
                } else if let Some(streamed) = self.streamed_outputs.get(&key) {
                    data.details = bounded_text(streamed, MAX_DETAIL);
                }
            }
            "imageView" | "imageGeneration" => {
                data.text = "图片".into();
                add_path(&mut data, s(v, "path"));
                add_path(&mut data, s(v, "savedPath"));
                data.details = data.paths.join("\n");
            }
            "webSearch" => {
                let query = first_line_preview(s(v, "query"), 80);
                data.text = if query.is_empty() {
                    format!("搜索 · {status}")
                } else if status.is_empty() {
                    format!("搜索 · {query}")
                } else {
                    format!("搜索 · {query} · {status}")
                };
                data.details = bounded_text(s(v, "query"), 2048);
            }
            "mcpToolCall" | "dynamicToolCall" | "collabAgentToolCall" | "subAgentActivity" => {
                let server = s(v, "server");
                let tool = s(v, "tool");
                let target = match (server.is_empty(), tool.is_empty()) {
                    (false, false) => format!("{server}/{tool}"),
                    (false, true) => server.into(),
                    (true, false) => tool.into(),
                    (true, true) => item_type.into(),
                };
                data.text = if status.is_empty() {
                    format!("工具 · {target}")
                } else {
                    format!("工具 · {target} · {status}")
                };
                let mut detail_parts = vec![format!("{item_type} {target} {status}")];
                if !v["arguments"].is_null() {
                    detail_parts.push(bounded_text(&v["arguments"].to_string(), 1024));
                }
                if !v["error"].is_null() {
                    let err_msg = s(&v["error"], "message");
                    if !err_msg.is_empty() {
                        detail_parts.push(format!("error: {}", bounded_text(err_msg, 1024)));
                    }
                }
                data.details = bounded_text(&detail_parts.join("\n"), 4096);
            }
            // Private reasoning and raw model/tool payloads never enter the view.
            _ => return,
        }
        data.text = bounded_text(&data.text, MAX_TEXT);
        data.details = bounded_text(&data.details, MAX_DETAIL);
        if let Some(record) = self.records.iter_mut().rev().find(|r| r.key == key) {
            // Let clients invalidate read marks even if only the hidden
            // tail changed, while preserving the same message anchor.
            if let (Some((old, version)), Some((new, next))) =
                (record.clipped_patch, clipped_patch.as_mut())
            {
                *next = version.saturating_add(u64::from(old != *new));
                if *next > 1 {
                    data.text.push_str(&format!(" · 第 {next} 版"));
                }
            }
            record.clipped_patch = clipped_patch;
            let prev = &mut record.item;
            if data.kind == "activity"
                && data.item_type != "fileChange"
                && data.details.ends_with('\n')
                && prev.details.starts_with(&data.details)
            {
                data.details.clone_from(&prev.details);
            }
            data.id = prev.id;
            *prev = data;
            record.assistant_paths = Default::default();
        } else {
            data.id = self.next();
            self.records.push_back(Record {
                key,
                item: data,
                clipped_patch,
                assistant_paths: Default::default(),
            });
        }
        self.trim();
        self.changed = true;
    }

    fn trim(&mut self) {
        let mut used = 0;
        let keep = self
            .records
            .iter()
            .rev()
            .take(MAX_ITEMS)
            .take_while(|record| {
                let e = &record.item;
                used +=
                    e.text.len() + e.details.len() + e.paths.iter().map(String::len).sum::<usize>();
                used <= MAX_HISTORY
            })
            .count();
        let drop_count = self.records.len().saturating_sub(keep);
        if drop_count > 0 {
            for record in self.records.drain(..drop_count) {
                self.file_changes.remove(&record.key);
                self.streamed_outputs.remove(&record.key);
            }
        }
    }

    fn publish(&mut self, output: &Mutex<Arc<Snapshot>>, busy: &AtomicBool) {
        self.trim();
        if self.can_steer() {
            self.view.steer_token.get_or_insert_with(|| {
                // Exact in JavaScript and unrelated to row IDs or RPC IDs.
                (uuid::Uuid::new_v4().as_u128() as u64) % ((1_u64 << 53) - 1) + 1
            });
        } else {
            self.view.steer_token = None;
        }
        self.view.revision += 1;
        // The session stores metadata and raw records. Build the published
        // entries once, directly in the immutable snapshot given to the UI.
        let mut snapshot = self.view.clone();
        snapshot.entries =
            Vec::with_capacity(self.records.len() + usize::from(self.pending_user.is_some()));
        snapshot.approval = self.approvals.front().map(|a| a.ui.clone());
        snapshot.approvals_pending = self.approvals.len();
        let mut records = self.records.iter_mut().peekable();
        while let Some(record) = records.next() {
            let mut entry = record.project();
            // Keep each change's id, diff, status and paths together. Merging
            // it into a run of reads would erase which paths were changes
            // and share the group's 24-path budget with unrelated commands.
            if entry.kind == "activity" && entry.item_type != "fileChange" {
                // Build one group at a time. Format its label only once,
                // after the size limit or a non-activity ends the group.
                let mut count = 1;
                while let Some(next) = records.next_if(|next| {
                    let item = &next.item;
                    item.kind == "activity"
                        && item.item_type != "fileChange"
                        && entry.details.len() + item.details.len() + item.text.len()
                            < 4 * MAX_DETAIL
                }) {
                    let item = &next.item;
                    entry.details.push_str("\n\n");
                    entry.details.push_str(&item.text);
                    entry.details.push('\n');
                    entry.details.push_str(&item.details);
                    for path in &item.paths {
                        add_path(&mut entry, path)
                    }
                    if item.status == "inProgress" && entry.status != "inProgress" {
                        entry.status = "inProgress".into();
                    }
                    count += 1;
                }
                if count > 1 {
                    entry.item_type = "activityGroup".into();
                    entry.text = format!("{count} 项操作");
                }
            }
            snapshot.entries.push(entry);
        }
        if let Some(input) = &self.pending_user {
            let mut text = input.text.clone();
            for _ in 0..input.pasted_images {
                text.push_str(" [Image]");
            }
            snapshot.entries.push(Entry {
                id: 0,
                kind: "user".into(),
                item_type: "userMessage".into(),
                status: String::new(),
                text,
                details: String::new(),
                paths: input.paths.clone(),
            });
        }
        let snapshot = Arc::new(snapshot);
        // The last reader of a long transcript may be this publisher. Free
        // the old copy after releasing the lock used by Client::snapshot.
        let previous = {
            let mut slot = output.lock().unwrap_or_else(|p| p.into_inner());
            let previous = std::mem::replace(&mut *slot, snapshot);
            if self.owns_idle_gate
                && self.view.ready
                && !self.view.running
                && self.request.is_none()
            {
                self.owns_idle_gate = false;
                busy.store(false, Ordering::Release);
            }
            previous
        };
        drop(previous);
        self.changed = false;
    }
}

fn add_path(entry: &mut Entry, path: &str) {
    if !path.is_empty()
        && path.len() <= 2048
        && entry.paths.len() < 24
        && !entry.paths.iter().any(|p| p == path)
        && !contains_unsafe_char(path)
    {
        entry.paths.push(path.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn running() -> Session {
        let mut c = Session::new(Snapshot {
            root: "/work".into(),
            thread_id: Some("a".into()),
            ready: true,
            running: true,
            ..Default::default()
        });
        c.turn = Some("turn".into());
        c
    }

    fn snapshot(c: &mut Session) -> Arc<Snapshot> {
        let shared = Mutex::new(Arc::default());
        c.publish(&shared, &AtomicBool::new(false));
        shared.into_inner().unwrap()
    }

    fn approval(id: u64) -> Value {
        json!({"id":id,"method":"item/commandExecution/requestApproval","params":{"threadId":"a","turnId":"turn","itemId":"shell","command":"cargo test","cwd":"/work"}})
    }

    #[test]
    fn text_steering_is_one_shot_and_acknowledged_only_by_the_active_turn() {
        let mut c = running();
        let token = snapshot(&mut c).steer_token.unwrap();
        assert!((1..(1u64 << 53)).contains(&token));
        assert_eq!(snapshot(&mut c).steer_token, Some(token));
        c.action(Action::Steer(token + 1, "wrong turn".into()))
            .unwrap();
        assert!(c.write.is_empty());
        c.action(Action::Steer(token, "请保留接口\n先跑测试".into()))
            .unwrap();
        c.action(Action::Steer(token, "double click".into()))
            .unwrap();
        let req: Value = serde_json::from_slice(&c.write).unwrap();
        assert_eq!(req["method"], "turn/steer");
        assert_eq!(
            req["params"],
            json!({"threadId":"a","expectedTurnId":"turn",
            "input":[{"type":"text","text":"请保留接口\n先跑测试","text_elements":[]}]})
        );
        assert!(c.request.is_none());
        let waiting = snapshot(&mut c);
        assert!(
            waiting.running && waiting.steer_token.is_none() && waiting.steer_accepted.is_none()
        );
        assert!(waiting.entries.is_empty());
        c.receive(json!({"id":999,"result":{"turnId":"turn"}}))
            .unwrap();
        assert!(snapshot(&mut c).steer_accepted.is_none());
        c.receive(json!({"id":req["id"],"result":{"turnId":"turn"}}))
            .unwrap();
        let accepted = snapshot(&mut c);
        assert_eq!(accepted.steer_accepted, Some(token));
        assert_ne!(accepted.steer_token.unwrap(), token);
        c.write.clear();
        c.action(Action::Steer(token, "replay".into())).unwrap();
        assert!(c.write.is_empty());
        c.idle();
        assert_eq!(snapshot(&mut c).steer_accepted, Some(token));
        c.clear();
        assert!(snapshot(&mut c).steer_accepted.is_none());
    }

    #[test]
    fn steering_errors_and_timeouts_keep_the_active_turn_alive() {
        let mut c = running();
        for response in [
            json!({"error":{"code":-32601,"message":"unsupported"}}),
            json!({"result":{"turnId":"other"}}),
            json!({"result":{}}),
            Value::Null,
        ] {
            let token = snapshot(&mut c).steer_token.unwrap();
            c.action(Action::Steer(token, "test".into())).unwrap();
            let id = c.steering.unwrap().0;
            c.write.clear();
            if response.is_null() {
                c.steering.as_mut().unwrap().2 -= Duration::from_secs(46);
                c.expire_steering();
                c.receive(json!({"id":id,"result":{"turnId":"turn"}}))
                    .unwrap();
            } else {
                let mut reply = response;
                reply["id"] = id.into();
                c.receive(reply).unwrap();
            }
            let snap = snapshot(&mut c);
            assert!(snap.running && snap.error.is_some() && snap.steer_accepted.is_none());
            assert_ne!(snap.steer_token.unwrap(), token);
            assert_eq!(c.turn.as_deref(), Some("turn"));
            assert!(c.write.is_empty());
        }
    }

    #[test]
    fn approval_and_interrupt_take_priority_over_steering() {
        let mut c = running();
        c.request = Some((Request::Turn, 100, Instant::now()));
        assert!(snapshot(&mut c).steer_token.is_none());
        c.request = None;
        let stale = snapshot(&mut c).steer_token.unwrap();
        c.receive(approval(101)).unwrap();
        c.action(Action::Steer(stale, "after request".into()))
            .unwrap();
        let s = snapshot(&mut c);
        assert!(s.steer_token.is_none() && c.write.is_empty());
        c.action(Action::Decide(s.approval.as_ref().unwrap().token, false))
            .unwrap();
        c.write.clear();
        let token = snapshot(&mut c).steer_token.unwrap();
        assert_ne!(stale, token);
        c.action(Action::Steer(token, "still running".into()))
            .unwrap();
        let id = c.steering.unwrap().0;
        c.write.clear();
        c.action(Action::Interrupt).unwrap();
        assert!(c.cancel && c.request.is_none());
        c.cancel = false;
        c.receive(json!({"id":id,"result":{"turnId":"turn"}}))
            .unwrap();
        let state = snapshot(&mut c);
        assert!(state.steer_token.is_none() && state.steer_accepted.is_none());
    }

    #[test]
    fn late_steering_does_not_cross_turns() {
        let mut c = running();
        let token = snapshot(&mut c).steer_token.unwrap();
        c.action(Action::Steer(token, "first".into())).unwrap();
        let id = c.steering.unwrap().0;
        c.write.clear();
        c.receive(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"turn","status":"completed"}}})).unwrap();
        assert!(!snapshot(&mut c).running);
        c.turn = Some("new".into());
        c.view.running = true;
        let current = snapshot(&mut c).steer_token.unwrap();
        c.action(Action::Steer(token, "late".into())).unwrap();
        c.receive(json!({"id":id,"result":{"turnId":"turn"}}))
            .unwrap();
        assert!(c.write.is_empty());
        assert_eq!(snapshot(&mut c).steer_token, Some(current));
        assert!(snapshot(&mut c).steer_accepted.is_none());
    }

    #[test]
    fn intervening_ready_snapshots_do_not_unlock_a_queued_send() {
        let mut c = running();
        c.idle();
        let (commands, rx) = bounded(4);
        let client = Client {
            state: Arc::new(Mutex::new(snapshot(&mut c))),
            commands,
            busy: Arc::new(AtomicBool::new(false)),
            queued_steer: Mutex::new(None),
        };
        client.send("first").unwrap();
        c.receive(json!({"method":"thread/tokenUsage/updated","params":{
            "threadId":"a","tokenUsage":{"total":{"totalTokens":24000},"modelContextWindow":200000}
        }}))
        .unwrap();
        c.publish(&client.state, &client.busy);
        assert!(client.snapshot().token_summary.is_some());
        assert!(client.send("too soon").is_err());
        c.action(Action::Interrupt).unwrap();
        c.publish(&client.state, &client.busy);
        assert!(client.send("still too soon").is_err());
        c.action(rx.try_recv().unwrap()).unwrap();
        assert!(rx.is_empty());
        c.publish(&client.state, &client.busy);
        assert!(client.send("busy").is_err());
        let req = c.request.as_ref().unwrap().1;
        c.receive(json!({"id":req,"result":{"turn":{"id":"first"}}}))
            .unwrap();
        c.receive(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"first","status":"completed"}}})).unwrap();
        c.publish(&client.state, &client.busy);
        client.send("next").unwrap();
        c.publish(&client.state, &client.busy);
        assert!(client.send("duplicate").is_err());
        assert_eq!(rx.len(), 1);
    }

    #[test]
    fn public_steer_validates_the_snapshot_and_utf8_byte_limit() {
        let mut c = running();
        let state = snapshot(&mut c);
        let token = state.steer_token.unwrap();
        let (commands, rx) = bounded(2);
        let client = Client {
            state: Arc::new(Mutex::new(state)),
            commands,
            busy: Arc::new(AtomicBool::new(true)),
            queued_steer: Mutex::new(None),
        };
        let text = "界".repeat(MAX_STEER / 3) + "a";
        assert!(client.steer(token + 1, "wrong").is_err());
        assert!(client.steer(token, " \n\t").is_err());
        assert!(client.steer(token, &(text.clone() + "b")).is_err());
        assert!(rx.is_empty());
        client.steer(token, &text).unwrap();
        assert!(client.steer(token, "different text").is_err());
        assert!(matches!(rx.recv().unwrap(), Action::Steer(t,s) if t==token && s==text));
        assert!(client.steer(token, "after dequeue").is_err());
        assert!(rx.is_empty());
    }

    #[test]
    fn failed_steer_queue_does_not_consume_the_token() {
        let mut c = running();
        let state = snapshot(&mut c);
        let token = state.steer_token.unwrap();
        let (commands, rx) = bounded(1);
        let client = Client {
            state: Arc::new(Mutex::new(state)),
            commands,
            busy: Arc::new(AtomicBool::new(true)),
            queued_steer: Mutex::new(None),
        };
        client.queue(Action::RefreshThreads).unwrap();
        assert!(client.steer(token, "queue full").is_err());
        assert!(matches!(rx.recv().unwrap(), Action::RefreshThreads));
        client.steer(token, "retry").unwrap();
        assert!(matches!(rx.recv().unwrap(), Action::Steer(t,s) if t==token && s=="retry"));
    }

    #[test]
    fn approval_is_one_shot_correlated_and_never_automatic() {
        let mut c = running();
        c.receive(approval(12)).unwrap();
        let snap = snapshot(&mut c);
        assert_eq!(snap.approvals_pending, 1);
        let ui_approval = snap.approval.as_ref().unwrap();
        assert_eq!(ui_approval.command, "cargo test");
        assert_eq!(ui_approval.cwd, "/work");
        let token = ui_approval.token;
        c.action(Action::Decide(token + 1, true)).unwrap();
        assert!(c.write.is_empty());
        c.action(Action::Decide(token, true)).unwrap();
        c.action(Action::Decide(token, false)).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&c.write).unwrap(),
            json!({"id":12,"result":{"decision":"accept"}})
        );
        c.write.clear();
        let mut other = approval(23);
        other["params"]["threadId"] = json!("different");
        c.receive(other).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&c.write).unwrap()["result"]["decision"],
            "decline"
        );
        assert!(snapshot(&mut c).approval.is_none());
    }

    #[test]
    fn file_change_approval_accepts_literal_ellipsis_and_formats_diff() {
        let mut c = running();
        c.item(
            "turn",
            &json!({
                "type": "fileChange",
                "id": "fc1",
                "status": "inProgress",
                "changes": [{"path": "src/ui.rs", "kind": "update", "diff": "@@ -1 +1 @@\n-old\n+Connecting…"}]
            }),
        );
        c.receive(json!({
            "id": 99,
            "method": "item/fileChange/requestApproval",
            "params": {"threadId": "a", "turnId": "turn", "itemId": "fc1"}
        }))
        .unwrap();
        let snap = snapshot(&mut c);
        let req = snap
            .approval
            .as_ref()
            .expect("ellipsis diff must not auto-decline");
        assert_eq!(req.kind, "file");
        assert_eq!(req.paths, ["src/ui.rs"]);
        assert!(req.summary.contains("+1 -1"));
        assert!(req.diff.contains("+Connecting…"));
        assert!(snap.entries[0].details.contains("--- src/ui.rs"));
    }

    #[test]
    fn tagged_patch_kinds_preserve_moves_and_count_actual_source_lines() {
        let mut c = running();
        let changes = json!([
            {"path":"src/old.rs","kind":{"type":"update","move_path":"src/new.rs"},
                "diff":"--- a/src/old.rs\n+++ b/src/new.rs\n@@ -1 +1 @@\n--- old\n+++ new"},
            {"path":"doc.md","kind":{"type":"add"},"diff":"title\nbody\n"},
            {"path":"obsolete","kind":{"type":"delete"},"diff":"old contents"}
        ]);
        c.item(
            "turn",
            &json!({"type":"fileChange","id":"move","status":"inProgress","changes":changes}),
        );
        let v = snapshot(&mut c);
        assert_eq!(
            v.entries[0].paths,
            ["src/old.rs", "src/new.rs", "doc.md", "obsolete"]
        );
        assert!(v.entries[0]
            .details
            .contains("src/old.rs → src/new.rs [update]"));
        assert!(v.entries[0].text.contains("+3 -2"));
        c.receive(json!({"id":2, "method":"item/fileChange/requestApproval",
            "params":{"threadId":"a","turnId":"turn","itemId":"move"}}))
            .unwrap();
        let frozen = snapshot(&mut c).approval.clone().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&frozen.text).unwrap()["changes"],
            changes
        );
        c.receive(
            json!({"method":"item/completed","params":{"threadId":"a","turnId":"turn",
            "item":{"type":"fileChange","id":"move","status":"completed","changes":changes}}}),
        )
        .unwrap();
        assert!(c.file_changes.is_empty());
        assert!(snapshot(&mut c).approval.is_none());
        assert_eq!(snapshot(&mut c).entries[0].id, v.entries[0].id);
    }

    fn patch_item(method: &str, changes: &Value) -> Value {
        let status = if method == "item/started" {
            "inProgress"
        } else {
            "completed"
        };
        json!({"method":method,"params":{"threadId":"a","turnId":"turn","item":{
            "id":"edit","type":"fileChange","status":status,"changes":changes
        }}})
    }

    fn patch_update(changes: &Value) -> Value {
        json!({"method":"item/fileChange/patchUpdated","params":{
            "threadId":"a","turnId":"turn","itemId":"edit","changes":changes
        }})
    }

    fn patch_approval(id: u64) -> Value {
        json!({"id":id,"method":"item/fileChange/requestApproval","params":{
            "threadId":"a","turnId":"turn","itemId":"edit"
        }})
    }

    #[test]
    fn patch_updated_populates_empty_item_and_identical_replays_keep_approval() {
        let mut c = running();
        let changes = json!([{"path":"src/a.rs","kind":{"type":"update"},"diff":"-a\n+b"}]);
        c.receive(patch_item("item/started", &json!([]))).unwrap();
        let id = snapshot(&mut c).entries[0].id;
        c.receive(patch_update(&changes)).unwrap();
        c.receive(patch_approval(42)).unwrap();
        let view = snapshot(&mut c);
        assert_eq!(view.entries.len(), 1);
        assert_eq!(view.entries[0].id, id);
        assert_eq!(view.entries[0].paths, ["src/a.rs"]);
        assert!(view.entries[0].details.contains("-a\n+b"));
        let card = view.approval.as_ref().unwrap();
        assert!(card.diff.contains("-a\n+b"));
        assert_eq!(
            serde_json::from_str::<Value>(&card.text).unwrap()["changes"],
            changes
        );
        c.receive(patch_update(&changes)).unwrap();
        c.receive(patch_item("item/started", &changes)).unwrap();
        assert_eq!(
            snapshot(&mut c).approval.as_ref().unwrap().token,
            card.token
        );
        assert!(c.write.is_empty());
    }

    #[test]
    fn changed_patch_or_restart_declines_frozen_request_and_rejects_stale_token() {
        let before = json!([{"path":"foo","kind":{"type":"add"},"diff":"old"}]);
        let after = json!([{"path":"foo","kind":{"type":"add"},"diff":"new"}]);
        for (update, cleared) in [
            (patch_update(&after), false),
            (patch_update(&json!([])), true),
            (patch_item("item/started", &after), false),
        ] {
            let mut c = running();
            c.receive(patch_item("item/started", &before)).unwrap();
            c.receive(patch_approval(42)).unwrap();
            let token = snapshot(&mut c).approval.as_ref().unwrap().token;
            c.receive(update).unwrap();
            assert!(snapshot(&mut c).approval.is_none());
            assert_eq!(
                serde_json::from_slice::<Value>(&c.write).unwrap(),
                json!({"id":42,"result":{"decision":"decline"}})
            );
            c.write.clear();
            if cleared {
                c.receive(patch_approval(43)).unwrap();
                assert!(snapshot(&mut c).approval.is_none());
                assert_eq!(
                    serde_json::from_slice::<Value>(&c.write).unwrap(),
                    json!({"id":43,"result":{"decision":"decline"}})
                );
                c.write.clear();
                c.receive(patch_update(&after)).unwrap();
            }
            c.receive(patch_approval(44)).unwrap();
            c.action(Action::Decide(token, true)).unwrap();
            assert!(c.write.is_empty());
            let view = snapshot(&mut c);
            let card = view.approval.as_ref().unwrap();
            assert!(card.diff.contains("new") && !card.diff.contains("old"));
            assert_eq!(
                serde_json::from_str::<Value>(&card.text).unwrap()["changes"],
                after
            );
            c.action(Action::Decide(card.token, true)).unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&c.write).unwrap(),
                json!({"id":44,"result":{"decision":"accept"}})
            );
        }
    }

    #[test]
    fn patch_updates_ignore_unknown_wrong_source_and_completed_items() {
        let mut c = running();
        let changes = json!([{"path":"ok","kind":{"type":"add"},"diff":"ok"}]);
        let foreign = patch_update(&json!([{"path":"other","kind":{"type":"add"},"diff":"other"}]));
        c.receive(foreign.clone()).unwrap();
        assert!(snapshot(&mut c).entries.is_empty());
        c.receive(patch_item("item/started", &changes)).unwrap();
        c.receive(patch_approval(42)).unwrap();
        let token = snapshot(&mut c).approval.as_ref().unwrap().token;
        for field in ["turnId", "threadId", "itemId"] {
            let mut event = foreign.clone();
            event["params"][field] = json!("other");
            c.receive(event).unwrap();
        }
        let view = snapshot(&mut c);
        assert_eq!(view.entries.len(), 1);
        assert_eq!(view.entries[0].paths, ["ok"]);
        assert_eq!(view.approval.as_ref().unwrap().token, token);
        assert!(c.write.is_empty());
        c.receive(patch_item("item/completed", &changes)).unwrap();
        c.receive(foreign).unwrap();
        let view = snapshot(&mut c);
        assert_eq!(view.entries.len(), 1);
        assert_eq!(view.entries[0].status, "completed");
        assert_eq!(view.entries[0].paths, ["ok"]);
        assert!(view.approval.is_none());
        assert!(c.file_changes.is_empty());
    }

    #[test]
    fn hidden_patch_edits_change_the_visible_revision_and_expire_approval() {
        let mut c = running();
        let patch = |suffix| {
            json!([{"path":"a","kind":{"type":"add"},
            "diff":format!("{}{suffix}", "a".repeat(MAX_DETAIL))}])
        };
        c.receive(patch_item("item/started", &patch('x'))).unwrap();
        c.receive(patch_approval(42)).unwrap();
        let old = snapshot(&mut c);
        assert!(old.approval.is_some());
        c.receive(patch_update(&patch('y'))).unwrap();
        let new = snapshot(&mut c);
        assert!(new.approval.is_none());
        assert_eq!(old.entries[0].id, new.entries[0].id);
        // Published activity details start with the (now changed) title.
        let preview = |entry: &Entry| entry.details.lines().skip(1).collect::<Vec<_>>().join("\n");
        assert_eq!(preview(&old.entries[0]), preview(&new.entries[0]));
        assert_ne!(old.entries[0].text, new.entries[0].text);
        c.receive(patch_update(&patch('y'))).unwrap();
        assert_eq!(snapshot(&mut c).entries[0].text, new.entries[0].text);
    }

    #[test]
    fn shorter_patch_replaces_the_entire_preview_and_large_patches_are_not_cached() {
        let mut c = running();
        let changes = |diff: &str| json!([{"path":"a","kind":{"type":"update"},"diff":diff}]);
        c.receive(patch_item(
            "item/started",
            &changes("+new\n stale context\n"),
        ))
        .unwrap();
        c.receive(patch_update(&changes("+new\n"))).unwrap();
        let view = snapshot(&mut c);
        assert!(view.entries[0].details.ends_with("+new\n"));
        let oversized = changes(&"x".repeat(MAX_APPROVAL + 1));
        c.receive(patch_update(&oversized)).unwrap();
        assert!(c.file_changes.is_empty());
        assert!(snapshot(&mut c).entries[0]
            .text
            .contains("差异预览已达上限"));
        c.receive(patch_approval(42)).unwrap();
        assert!(snapshot(&mut c).approval.is_none());
        assert_eq!(
            serde_json::from_slice::<Value>(&c.write).unwrap()["result"]["decision"],
            "decline"
        );
        assert_eq!(count_diff_lines("--- a\n+++ b\nbody", "add"), (3, 0));
    }

    #[test]
    fn first_change_output_is_shown_once_and_history_holds_no_approval_cache() {
        let mut c = running();
        for delta in ["first", " second"] {
            c.receive(json!({"method":"item/fileChange/outputDelta",
                "params":{"threadId":"a","turnId":"turn","itemId":"diff","delta":delta}}))
                .unwrap();
        }
        assert!(snapshot(&mut c).entries[0]
            .details
            .ends_with("\nfirst second"));
        let item = json!({"type":"fileChange","id":"later","status":"inProgress",
            "changes":[{"path":"x","kind":{"type":"update","move_path":null},"diff":"+ line"}]});
        c.item("older", &item);
        assert!(c.file_changes.is_empty());
        c.item("turn", &item);
        assert_eq!(c.file_changes.len(), 1);
        c.idle();
        assert!(c.file_changes.is_empty() && c.streamed_outputs.is_empty());
    }

    #[test]
    fn auto_declined_network_or_grant_root_approval_reports_error() {
        let mut c = running();
        c.receive(json!({
            "id": 77,
            "method": "item/commandExecution/requestApproval",
            "params": {"threadId": "a", "turnId": "turn", "itemId": "net", "command": "curl example.com", "cwd": "/work", "networkApprovalContext": {"host": "example.com"}}
        }))
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&c.write).unwrap()["result"]["decision"],
            "decline"
        );
        let snap = snapshot(&mut c);
        assert!(snap.approval.is_none());
        assert!(snap.error.as_deref().unwrap_or("").contains("network"));
    }

    #[test]
    fn streamed_command_output_survives_completion_with_exit_code() {
        let mut c = running();
        c.receive(json!({
            "method": "item/started",
            "params": {"threadId": "a", "turnId": "turn", "item": {"type": "commandExecution", "id": "cmd1", "status": "inProgress", "command": "cargo test"}}
        }))
        .unwrap();
        c.receive(json!({
            "method": "item/commandExecution/outputDelta",
            "params": {"threadId": "a", "turnId": "turn", "itemId": "cmd1", "delta": "running 3 tests\nall passed"}
        }))
        .unwrap();
        c.receive(json!({
            "method": "item/completed",
            "params": {"threadId": "a", "turnId": "turn", "item": {"type": "commandExecution", "id": "cmd1", "status": "completed", "command": "cargo test", "exitCode": 0}}
        }))
        .unwrap();
        let snap = snapshot(&mut c);
        assert!(snap.entries[0].details.contains("all passed"));
        assert!(snap.entries[0].details.contains("exit 0"));
    }

    #[test]
    fn interrupt_ack_waits_for_completion_with_a_separate_deadline() {
        let mut c = running();
        c.action(Action::Interrupt).unwrap();
        assert!(matches!(c.stopping, Some(Stop::Requested)));
        c.cancel = false;
        c.rpc(Request::Interrupt, "turn/interrupt", json!({}))
            .unwrap();
        c.receive(json!({"id":1,"result":{}})).unwrap();
        assert!(matches!(c.stopping, Some(Stop::Acknowledged(_))));
        c.check_stop_timeout().unwrap();
        assert!(snapshot(&mut c).steer_token.is_none());
        c.stopping = Some(Stop::Acknowledged(Instant::now() - Duration::from_secs(46)));
        assert!(c
            .check_stop_timeout()
            .unwrap_err()
            .contains("Stop unconfirmed"));
        c.receive(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"turn","status":"interrupted"}}})).unwrap();
        assert!(c.stopping.is_none());
        c.check_stop_timeout().unwrap();
        assert!(!snapshot(&mut c).running);
    }

    #[test]
    fn interrupt_error_recovers_to_idle_instead_of_wedging() {
        let mut c = running();
        c.rpc(Request::Interrupt, "turn/interrupt", json!({}))
            .unwrap();
        c.receive(json!({"id": 1, "error": {"message": "turn already completed"}}))
            .unwrap();
        let snap = snapshot(&mut c);
        assert!(!snap.running);
        assert!(snap.ready);
        assert_eq!(snap.error.as_deref(), Some("turn already completed"));
    }

    #[test]
    fn thread_and_turn_identity_bound_every_delta() {
        let mut c = running();
        for (id, turn, chunk) in [
            ("a", "wrong", "ignore"),
            ("b", "turn", "ignore"),
            ("a", "turn", "中文"),
            ("a", "turn", "消息"),
        ] {
            c.receive(json!({"method":"item/agentMessage/delta","params":{"threadId":id,"turnId":turn,"itemId":"x","delta":chunk}})).unwrap();
        }
        assert_eq!(snapshot(&mut c).entries[0].text, "中文消息");
        c.receive(approval(44)).unwrap();
        c.receive(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"turn","status":"completed"}}})).unwrap();
        assert!(!c.view.running);
        assert!(snapshot(&mut c).approval.is_none());
    }

    #[test]
    fn assistant_paths_follow_streamed_edits_without_mutating_older_snapshots() {
        let mut c = running();
        let chunk = |delta: &str| {
            json!({
                "method":"item/agentMessage/delta",
                "params":{"threadId":"a","turnId":"turn","itemId":"msg","delta":delta}
            })
        };
        c.receive(chunk("src/lib.")).unwrap();
        assert!(snapshot(&mut c).entries[0].paths.is_empty());
        c.receive(chunk("r")).unwrap();
        assert_eq!(snapshot(&mut c).entries[0].paths, ["src/lib.r"]);
        c.receive(chunk("s")).unwrap();
        let first = snapshot(&mut c);
        assert_eq!(first.entries[0].paths, ["src/lib.rs"]);
        assert_eq!(snapshot(&mut c).entries, first.entries);

        c.receive(chunk("x")).unwrap();
        assert!(snapshot(&mut c).entries[0].paths.is_empty());
        for path in ["src/one.rs", "src/two.rs"] {
            c.item(
                "turn",
                &json!({"type":"agentMessage","id":"msg","text":path}),
            );
            let after = snapshot(&mut c);
            assert_eq!(after.entries[0].id, first.entries[0].id);
            assert_eq!(after.entries[0].paths, [path]);
        }
        assert_eq!(first.entries[0].text, "src/lib.rs");
        assert_eq!(first.entries[0].paths, ["src/lib.rs"]);
    }

    #[test]
    fn publishing_derived_assistant_paths_does_not_consume_the_source_history_budget() {
        let mut c = running();
        let count = MAX_HISTORY.div_ceil(MAX_TEXT);
        for i in 0..count {
            let size = MAX_TEXT.min(MAX_HISTORY - i * MAX_TEXT);
            let text = format!("a.rs {}", "x".repeat(size - 5));
            c.item(
                "turn",
                &json!({"type":"agentMessage","id":i.to_string(),"text":text}),
            );
        }
        let first = snapshot(&mut c);
        assert_eq!(first.entries.len(), count);
        assert!(first.entries.iter().all(|e| e.paths == ["a.rs"]));
        assert_eq!(snapshot(&mut c).entries, first.entries);
        c.item(
            "turn",
            &json!({"type":"agentMessage","id":"extra","text":"!"}),
        );
        assert_eq!(snapshot(&mut c).entries[0].id, first.entries[1].id);
    }

    #[test]
    fn structured_activity_group_keeps_output_and_attachment_paths() {
        let mut c = running();
        for row in [
            json!({"type":"userMessage","id":"u","content":[{"type":"text","text":"go"}]}),
            json!({"type":"commandExecution","id":"a","command":"ls","aggregatedOutput":"foo.txt"}),
            json!({"type":"fileChange","id":"b","changes":[{"path":"src/lib.rs","diff":"+ fn foo()"}]}),
            json!({"type":"imageView","id":"c","path":"a.png"}),
            json!({"type":"webSearch","id":"w","query":"rust gtk4","status":"completed"}),
            json!({"type":"agentMessage","id":"r","text":"[test](demo.md)"}),
        ] {
            c.item("t", &row);
            c.item("t", &row)
        }
        let v = snapshot(&mut c);
        assert_eq!(v.entries.len(), 5);
        assert!(v.entries[1].paths.is_empty());
        assert!(v.entries[1].details.contains("foo.txt"));
        assert_eq!(v.entries[2].item_type, "fileChange");
        assert_eq!(v.entries[2].paths, ["src/lib.rs"]);
        assert!(v.entries[2].details.contains("+ fn foo()"));
        assert_eq!(v.entries[3].paths, ["a.png"]);
        assert_eq!(v.entries[3].item_type, "activityGroup");
        assert_eq!(v.entries[3].text, "2 项操作");
        assert!(v.entries[3].details.contains("搜索 · rust gtk4"));
        assert_eq!(v.entries[4].paths, ["demo.md"]);
    }

    #[test]
    fn change_references_survive_a_full_read_group_and_streamed_completion() {
        let mut c = running();
        let reads: Vec<_> = (0..24)
            .map(|i| json!({"type":"read","path":format!("{i}.rs")}))
            .collect();
        c.item(
            "t",
            &json!({"type":"commandExecution","id":"r","commandActions":reads}),
        );
        c.item(
            "t",
            &json!({"type":"commandExecution","id":"s","command":"pwd"}),
        );
        c.item(
            "t",
            &json!({"type":"fileChange","id":"f","status":"inProgress","changes":[]}),
        );
        let initial = snapshot(&mut c);
        assert_eq!(initial.entries[0].paths.len(), 24);
        assert_eq!(initial.entries[0].item_type, "activityGroup");
        let first_id = initial.entries[1].id;
        for (id, path, status) in [("f", "a.rs", "completed"), ("g", "b.rs", "failed")] {
            c.item(
                "t",
                &json!({"type":"fileChange","id":id,"status":status,
                "changes":[{"path":path,"diff":"+ foo"}]}),
            );
        }
        let result = snapshot(&mut c);
        assert_eq!(result.entries.len(), 3);
        assert_eq!(result.entries[1].id, first_id);
        assert_ne!(result.entries[2].id, first_id);
        assert_eq!(result.entries[1].paths, ["a.rs"]);
        assert_eq!(result.entries[2].paths, ["b.rs"]);
        assert_eq!(result.entries[2].status, "failed");
    }

    #[test]
    fn activity_groups_reset_after_size_limits_and_messages() {
        let mut c = running();
        for i in 0..5 {
            c.item(
                "t",
                &json!({
                    "type":"commandExecution", "id":i.to_string(), "command":"cmd",
                    "aggregatedOutput":"x".repeat(MAX_DETAIL),
                    "status": if i == 2 { "inProgress" } else { "completed" }
                }),
            );
        }
        c.item(
            "t",
            &json!({"type":"agentMessage","id":"response","text":"done"}),
        );
        c.item(
            "t",
            &json!({"type":"imageView","id":"image","path":"pic.png"}),
        );
        let v = snapshot(&mut c);
        assert_eq!(v.entries.len(), 4);
        assert_eq!(v.entries[0].text, "3 项操作");
        assert_eq!(v.entries[0].status, "inProgress");
        assert_eq!(v.entries[1].text, "2 项操作");
        assert_eq!(v.entries[1].status, "completed");
        assert_eq!(v.entries[2].text, "done");
        assert_eq!(v.entries[3].item_type, "imageView");
        assert_eq!(v.entries[3].text, "图片");
    }

    #[test]
    fn resume_only_offers_exact_project_and_replays_in_order_with_pagination() {
        let mut c = Session::new(Snapshot {
            root: "/work".into(),
            ..Default::default()
        });
        c.rpc(
            Request::List {
                fetch_models: false,
            },
            "thread/list",
            json!({}),
        )
        .unwrap();
        c.receive(json!({"id":1,"result":{"data":[{"id":"other","cwd":"/other"},{"id":"a","cwd":"/work"}]}})).unwrap();
        assert_eq!(c.view.threads.len(), 1);
        c.action(Action::Resume("other".into())).unwrap();
        assert!(c.request.is_none());
        c.action(Action::Resume("a".into())).unwrap();
        c.receive(json!({"id":2,"result":{"thread":{"id":"a","cwd":"/work","historyMode":"paginated"},"cwd":"/work","sandbox":{"type":"workspaceWrite"},"approvalPolicy":"on-request","approvalsReviewer":"user"}})).unwrap();
        c.receive(json!({"id":3,"result":{"nextCursor":"cur1","data":[{"id":"t2","items":[{"type":"agentMessage","id":"r","text":"two"}]},{"id":"t1","items":[{"type":"agentMessage","id":"r","text":"one"}]}]}})).unwrap();
        let v = snapshot(&mut c);
        assert!(v.has_more_turns);
        assert_eq!(v.entries[0].text, "one");
        assert_eq!(v.entries[1].text, "two");
        c.action(Action::LoadOlderTurns).unwrap();
        let older_id = c.request.as_ref().unwrap().1;
        c.receive(json!({"id":older_id,"result":{"nextCursor":null,"data":[{"id":"t0","items":[{"type":"agentMessage","id":"r","text":"zero"}]}]}})).unwrap();
        let v2 = snapshot(&mut c);
        assert!(!v2.has_more_turns);
        assert_eq!(v2.entries[0].text, "zero");
        assert_eq!(v2.entries[1].text, "one");
        assert_eq!(v2.entries[2].text, "two");
    }

    #[test]
    fn plan_and_token_usage_notifications_update_snapshot() {
        let mut c = running();
        c.receive(json!({
            "method": "turn/plan/updated",
            "params": {"threadId": "a", "explanation": "Step plan", "plan": [{"step": "Fix core", "status": "completed"}, {"step": "Update UI", "status": "inProgress"}]}
        }))
        .unwrap();
        c.receive(json!({
            "method": "thread/tokenUsage/updated",
            "params": {"threadId": "a", "tokenUsage": {"total": {"totalTokens": 24500}, "modelContextWindow": 200000}}
        }))
        .unwrap();
        let snap = snapshot(&mut c);
        assert!(snap
            .active_plan
            .as_deref()
            .unwrap_or("")
            .contains("✓ Fix core"));
        assert!(snap
            .active_plan
            .as_deref()
            .unwrap_or("")
            .contains("▸ Update UI"));
        assert_eq!(
            snap.token_summary.as_deref(),
            Some("上下文 24.5k / 200.0k (12%)")
        );
    }

    #[test]
    fn plan_and_errors_are_scoped_to_the_active_turn_even_between_rpc_replies() {
        let mut c = running();
        let plan = |id: &str, step: &str| {
            json!({
                "method": "turn/plan/updated",
                "params": {"threadId":"a","turnId":id,"plan":[{"step":step,"status":"inProgress"}]}
            })
        };
        let error = |id: &str| {
            json!({
                "method":"error", "params":{"threadId":"a","turnId":id,"willRetry":false,
                "error":{"message":"rejected"}}
            })
        };
        c.receive(plan("turn", "first")).unwrap();
        assert_eq!(snapshot(&mut c).active_plan.as_deref(), Some("▸ first"));
        c.receive(json!({"method":"turn/completed","params":{"threadId":"a","turn":{"id":"turn","status":"completed"}}})).unwrap();
        c.receive(error("turn")).unwrap();
        assert!(snapshot(&mut c).error.is_none());
        c.action(Action::Send("continue".into(), vec![])).unwrap();
        let req = c.request.as_ref().unwrap().1;
        c.receive(plan("turn", "obsolete")).unwrap();
        c.receive(error("turn")).unwrap();
        let gap = snapshot(&mut c);
        assert!(gap.running && gap.error.is_none() && gap.active_plan.is_none());
        c.receive(json!({"id":req,"result":{"turn":{"id":"next"}}}))
            .unwrap();
        c.receive(plan("next", "second")).unwrap();
        c.receive(plan("turn", "obsolete")).unwrap();
        c.receive(error("turn")).unwrap();
        let current = snapshot(&mut c);
        assert_eq!(current.active_plan.as_deref(), Some("▸ second"));
        assert!(current.error.is_none());
        c.receive(error("next")).unwrap();
        assert_eq!(snapshot(&mut c).error.as_deref(), Some("rejected"));
    }

    fn new_thread_before_first_message() -> Session {
        let mut c = Session::new(Snapshot {
            root: "/work".into(),
            ready: true,
            ..Default::default()
        });
        c.action(Action::Send("private draft".into(), vec![]))
            .unwrap();
        c.receive(json!({"id":1,"result":{
            "thread":{"id":"new","cwd":"/work"},"cwd":"/work",
            "sandbox":{"type":"workspaceWrite"},"approvalPolicy":"on-request"
        }}))
        .unwrap();
        let pending = snapshot(&mut c);
        assert_eq!(pending.threads[0].title, "new");
        assert_eq!(pending.entries[0].id, 0);
        c
    }

    fn reply_ok(c: &mut Session, result: Value) {
        let id = c.request.as_ref().unwrap().1;
        c.receive(json!({"id":id,"result":result})).unwrap();
    }

    fn thread_result(id: &str, preview: &str) -> Value {
        json!({"thread":{"id":id,"cwd":"/work","historyMode":"paginated","preview":preview},
            "cwd":"/work","sandbox":{"type":"workspaceWrite"},"approvalPolicy":"on-request"})
    }

    #[test]
    fn searchable_title_uses_only_the_first_confirmed_user_message() {
        let mut c = new_thread_before_first_message();
        c.receive(json!({"id":2,"error":{"message":"rejected"}}))
            .unwrap();
        let failed = snapshot(&mut c);
        assert_eq!(failed.threads[0].title, "new");
        assert_eq!(failed.entries[0].item_type, "unconfirmedInput");
        assert_eq!(failed.entries[0].text, "private draft");

        c.action(Action::Send("edited retry".into(), vec![]))
            .unwrap();
        let request = c.request.as_ref().unwrap().1;
        c.receive(json!({"id":request,"result":{"turn":{"id":"retry"}}}))
            .unwrap();
        assert_eq!(snapshot(&mut c).threads[0].title, "new");
        let message = |id: &str, text: &str| {
            json!({
                "method":"item/completed","params":{"threadId":"new","turnId":"retry",
                "item":{"type":"userMessage","id":id,"content":[{"type":"text","text":text}]}}
            })
        };
        c.receive(message("first", "confirmed text")).unwrap();
        c.receive(message("next", "later instruction")).unwrap();
        assert_eq!(snapshot(&mut c).threads[0].title, "confirmed text");
    }

    #[test]
    fn interrupted_first_turn_cannot_rename_an_existing_thread() {
        let mut c = new_thread_before_first_message();
        c.receive(json!({"id":2,"result":{"turn":{"id":"t"}}}))
            .unwrap();
        c.receive(json!({"method":"turn/completed","params":{
            "threadId":"new","turn":{"id":"t","status":"interrupted","items":[]}
        }}))
        .unwrap();
        assert_eq!(snapshot(&mut c).threads[0].title, "new");
        c.action(Action::RefreshThreads).unwrap();
        let request = c.request.as_ref().unwrap().1;
        c.receive(json!({"id":request,"result":{"data":[
            {"id":"new","cwd":"/work","name":"Saved name"}
        ]}}))
        .unwrap();
        c.action(Action::Send("retry".into(), vec![])).unwrap();
        c.item(
            "turn",
            &json!({"type":"userMessage","id":"u","content":[
                {"type":"text","text":"retry"}
            ]}),
        );
        assert_eq!(snapshot(&mut c).threads[0].title, "Saved name");
    }

    #[test]
    fn unnamed_local_thread_survives_blank_refresh_and_resume_until_confirmed() {
        let mut c = new_thread_before_first_message();
        c.receive(json!({"id":2,"error":{"message":"rejected"}}))
            .unwrap();
        c.action(Action::RefreshThreads).unwrap();
        reply_ok(
            &mut c,
            json!({"data":[
                {"id":"new","cwd":"/work","name":"","preview":""},
                {"id":"other","cwd":"/work","preview":""}
            ]}),
        );
        for id in ["other", "new"] {
            c.action(Action::Resume(id.into())).unwrap();
            reply_ok(&mut c, thread_result(id, ""));
            reply_ok(&mut c, json!({"data":[]}));
        }
        c.action(Action::Send("retry".into(), vec![])).unwrap();
        reply_ok(&mut c, json!({"turn":{"id":"t"}}));
        let event = |method: &str, thread: &str, content: Value| {
            json!({
                "method":method,"params":{"threadId":thread,"turnId":"t",
                    "item":{"type":"userMessage","id":"u","content":content}}
            })
        };
        c.receive(event("item/started", "new", json!([]))).unwrap();
        c.receive(event(
            "item/completed",
            "other",
            json!([{"type":"text","text":"foreign"}]),
        ))
        .unwrap();
        assert_eq!(snapshot(&mut c).entries[0].id, 0);
        assert_eq!(c.unnamed_threads, HashSet::from(["new".into()]));
        c.receive(event(
            "item/completed",
            "new",
            json!([{"type":"text","text":"confirmed"}]),
        ))
        .unwrap();
        assert_eq!(c.view.threads[0].title, "confirmed");
        assert_eq!(c.view.threads[1].title, "other");
        assert!(c.unnamed_threads.is_empty());
    }

    #[test]
    fn first_image_or_server_preview_prevents_later_renaming() {
        for preview in ["", "Server preview"] {
            let mut c = new_thread_before_first_message();
            if preview.is_empty() {
                c.item(
                    "t",
                    &json!({"type":"userMessage","id":"image",
                    "content":[{"type":"localImage","path":"/work/pic.png"}]}),
                );
            } else {
                c.receive(json!({"id":2,"error":{"message":"rejected"}}))
                    .unwrap();
                c.action(Action::Resume("new".into())).unwrap();
                reply_ok(&mut c, thread_result("new", preview));
                reply_ok(&mut c, json!({"data":[]}));
                c.action(Action::Send("later".into(), vec![])).unwrap();
            }
            c.item(
                "t",
                &json!({"type":"userMessage","id":"text",
                "content":[{"type":"text","text":"later"}]}),
            );
            assert_eq!(
                c.view.threads[0].title,
                if preview.is_empty() { "new" } else { preview }
            );
            assert!(c.unnamed_threads.is_empty());
        }
    }

    #[test]
    fn provisional_titles_follow_the_thread_limit_archive_and_removal() {
        let mut c = Session::new(Snapshot {
            root: "/work".into(),
            ready: true,
            ..Default::default()
        });
        for i in 0..=MAX_THREADS {
            c.action(Action::New).unwrap();
            c.action(Action::Send("draft".into(), vec![])).unwrap();
            reply_ok(&mut c, thread_result(&i.to_string(), ""));
            let id = c.request.as_ref().unwrap().1;
            c.receive(json!({"id":id,"error":{"message":"rejected"}}))
                .unwrap();
        }
        assert_eq!(c.unnamed_threads.len(), MAX_THREADS);
        assert!(!c.unnamed_threads.contains("0"));
        c.action(Action::ArchiveThread("1".into())).unwrap();
        reply_ok(&mut c, json!({}));
        assert!(!c.unnamed_threads.contains("1"));
        c.action(Action::RefreshThreads).unwrap();
        reply_ok(
            &mut c,
            json!({"data":[
                {"id":"2","cwd":"/work","name":"","preview":"Named by server"},
                {"id":"3","cwd":"/work","preview":""}
            ]}),
        );
        assert_eq!(c.view.threads[0].title, "Named by server");
        assert_eq!(c.unnamed_threads, HashSet::from(["3".into()]));
    }

    #[test]
    fn unconfirmed_input_is_recoverable_but_never_published_as_a_sent_message() {
        for (new_thread, disconnect) in [(false, true), (true, true), (false, false), (true, false)]
        {
            let mut c = running();
            c.idle();
            if new_thread {
                c.clear();
            }
            let path = "/work/image.png";
            c.action(Action::Send(
                "保留这段文字".into(),
                vec![Attachment::File(path.into())],
            ))
            .unwrap();
            assert_eq!(snapshot(&mut c).entries[0].id, 0);
            c.write.clear();
            if disconnect {
                c.disconnect("gone".into());
            } else {
                let req = c.request.as_ref().unwrap().1;
                c.receive(json!({"id":req,"error":{"message":"rejected"}}))
                    .unwrap();
            }
            let view = snapshot(&mut c);
            assert!(!view.running && view.error.is_some());
            assert_eq!(view.entries.len(), 1);
            let entry = &view.entries[0];
            assert_eq!(entry.kind, "status");
            assert_eq!(entry.item_type, "unconfirmedInput");
            assert_eq!(entry.paths, [path]);
            assert_eq!(entry.text, "保留这段文字");
            assert!(entry.details.contains("核对会话"));
            assert!(c.pending_user.is_none() && c.write.is_empty());
            c.disconnect("gone".into());
            assert_eq!(snapshot(&mut c).entries, view.entries);
            c.clear();
            assert!(snapshot(&mut c).entries.is_empty());
        }
    }

    #[test]
    fn disconnect_does_not_duplicate_echoed_user_input() {
        let mut c = running();
        c.pending_user = Some(PendingInput {
            text: "confirmed".into(),
            paths: vec![],
            pasted_images: 0,
        });
        c.item(
            "turn",
            &json!({"type":"userMessage","id":"1","content":[{"type":"text","text":"confirmed"}]}),
        );
        c.disconnect("gone".into());
        let view = snapshot(&mut c);
        assert_eq!(view.entries.len(), 1);
        assert_eq!(view.entries[0].kind, "user");
        assert_eq!(view.entries[0].text, "confirmed");
    }

    #[test]
    fn disconnect_removes_unactionable_approvals_from_the_last_snapshot() {
        let mut c = running();
        c.receive(approval(17)).unwrap();
        assert!(snapshot(&mut c).approval.is_some());
        c.disconnect("server exited".into());
        let view = snapshot(&mut c);
        assert!(!view.ready && !view.running);
        assert!(view.approval.is_none() && view.steer_token.is_none());
        assert_eq!(view.approvals_pending, 0);
        assert_eq!(view.error.as_deref(), Some("server exited"));
    }

    #[test]
    fn completion_before_rpc_reply_allows_the_next_send() {
        for request in [Request::Turn, Request::Interrupt] {
            let mut c = running();
            c.rpc(request, "test", json!({})).unwrap();
            let old_id = c.request.as_ref().unwrap().1;
            c.write.clear();
            c.receive(json!({"method":"turn/completed","params":{
                "threadId":"a","turn":{"id":"turn","status":"completed"}
            }}))
            .unwrap();
            let view = snapshot(&mut c);
            assert!(view.ready && !view.running);
            c.action(Action::Send("next message".into(), vec![]))
                .unwrap();
            let next: Value = serde_json::from_slice(&c.write).unwrap();
            assert_eq!(next["method"], "turn/start");
            assert_eq!(next["params"]["input"][0]["text"], "next message");
            c.receive(json!({"id":old_id,"error":{"message":"late reply"}}))
                .unwrap();
            assert_eq!(c.request.as_ref().unwrap().1, next["id"]);
            assert!(c.view.running && c.view.error.is_none());
        }
    }

    #[test]
    fn interrupt_declines_late_approval_until_turn_completion() {
        let mut c = running();
        c.action(Action::Interrupt).unwrap();
        c.cancel = false; // The interrupt RPC was sent, the turn is still stopping.
        c.action(Action::Interrupt).unwrap();
        assert!(!c.cancel);
        c.receive(approval(13)).unwrap();
        let view = snapshot(&mut c);
        assert!(view.running && view.approval.is_none());
        assert_eq!(view.approvals_pending, 0);
        let reply: Value = serde_json::from_slice(&c.write).unwrap();
        assert_eq!(reply["id"], 13);
        assert_eq!(reply["result"]["decision"], "decline");
    }

    #[test]
    fn interrupt_declines_pending_approval_before_stopping_the_turn() {
        let mut c = running();
        c.receive(approval(12)).unwrap();
        c.action(Action::Interrupt).unwrap();
        assert!(c.cancel);
        assert!(c.approvals.is_empty());
        assert_eq!(
            serde_json::from_slice::<Value>(&c.write).unwrap()["result"]["decision"],
            "decline"
        );
    }

    #[test]
    fn model_list_populates_options_and_gracefully_handles_missing_method() {
        let mut c = Session::new(Snapshot {
            root: "/work".into(),
            ..Default::default()
        });
        c.rpc(Request::Models, "model/list", json!({})).unwrap();
        c.receive(json!({
            "id": 1,
            "result": {
                "data": [
                    {
                        "id": "gpt-5.4",
                        "displayName": "GPT-5.4",
                        "isDefault": true,
                        "supportedReasoningEfforts": [{"reasoningEffort": "low"}, {"reasoningEffort": "high"}],
                        "defaultReasoningEffort": "high"
                    }
                ]
            }
        }))
        .unwrap();
        let snap = snapshot(&mut c);
        assert!(snap.ready);
        assert_eq!(snap.models.len(), 1);
        assert_eq!(snap.models[0].id, "gpt-5.4");
        assert_eq!(snap.models[0].efforts, ["low", "high"]);
        assert_eq!(snap.selected_model.as_deref(), Some("gpt-5.4"));
        assert_eq!(snap.selected_effort.as_deref(), Some("high"));

        // Older server error on model/list should leave session ready with no error.
        let mut legacy = Session::new(Snapshot {
            root: "/work".into(),
            ..Default::default()
        });
        legacy
            .rpc(Request::Models, "model/list", json!({}))
            .unwrap();
        legacy
            .receive(json!({"id": 1, "error": {"code": -32601, "message": "Method not found"}}))
            .unwrap();
        let snap2 = snapshot(&mut legacy);
        assert!(snap2.ready);
        assert!(snap2.error.is_none());
    }

    #[test]
    fn effort_choices_are_scoped_to_the_advertised_model() {
        let state = Snapshot {
            models: parse_models(&json!({"data":[
                {"model":"astra","supportedReasoningEfforts":["low","high","xhigh","max",{"reasoningEffort":"ultra"},"persistent","future-mode","bad value"]},
                {"model":"luna","supportedReasoningEfforts":["low","max"]}
            ]})),
            selected_model: Some("astra".into()),
            ..Default::default()
        };
        for effort in ["max", "ultra", "persistent", "future-mode"] {
            assert_eq!(
                normalize_effort_choice(&state, None, Some(effort.to_uppercase()))
                    .unwrap()
                    .as_deref(),
                Some(effort)
            );
        }
        assert!(normalize_effort_choice(&state, Some("luna"), Some("ultra".into())).is_err());
        assert!(normalize_effort_choice(&state, None, Some("bad value".into())).is_err());
        assert!(normalize_effort_choice(&state, None, Some("unknown".into())).is_err());
    }

    #[test]
    fn permission_applies_to_start_and_live_turns_without_inheriting_full_access() {
        for (mode, start, turn, approval) in [
            (Permission::ReadOnly, "read-only", "readOnly", "never"),
            (
                Permission::Workspace,
                "workspace-write",
                "workspaceWrite",
                "on-request",
            ),
            (
                Permission::Full,
                "danger-full-access",
                "dangerFullAccess",
                "never",
            ),
        ] {
            let mut c = Session::new(Snapshot {
                root: "/work".into(),
                ready: true,
                ..Default::default()
            });
            c.action(Action::Permission(mode)).unwrap();
            assert_eq!(c.settings(None)["sandbox"], start);
            assert_eq!(c.settings(None)["approvalPolicy"], approval);
            assert_ne!(c.settings(Some("other"))["sandbox"], "danger-full-access");
            c.action(Action::Send("hello".into(), vec![])).unwrap();
            c.write.clear();
            c.receive(
                json!({"id":1,"result":{"thread":{"id":"a","cwd":"/work"},"cwd":"/work",
                "sandbox":{"type":turn},"approvalPolicy":approval,"approvalsReviewer":"user"}}),
            )
            .unwrap();
            let request: Value = serde_json::from_slice(&c.write).unwrap();
            assert_eq!(request["params"]["approvalPolicy"], approval);
            assert_eq!(request["params"]["sandboxPolicy"]["type"], turn);
            c.request = None;
            c.idle();
            c.action(Action::New).unwrap();
            assert_ne!(c.view.permission, Permission::Full);
        }
    }

    #[test]
    fn unexpected_full_access_is_never_accepted() {
        let mut c = Session::new(Snapshot {
            root: "/work".into(),
            ready: true,
            ..Default::default()
        });
        c.action(Action::Send("hello".into(), vec![])).unwrap();
        assert!(c
            .receive(
                json!({"id":1,"result":{"thread":{"id":"a","cwd":"/work"},"cwd":"/work",
            "sandbox":{"type":"dangerFullAccess"},"approvalPolicy":"never"}})
            )
            .is_err());
    }

    #[test]
    fn clipboard_uses_inline_image_without_exposing_payload_in_state() {
        let url = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let image = PastedImage::from_data_url(url).unwrap();
        for bad in [
            "https://example.org/x.png",
            "file:///etc/passwd",
            "data:image/png;base64,aGk=",
        ] {
            assert!(PastedImage::from_data_url(bad).is_err());
        }
        assert!(PastedImage::from_data_url(&url.replace("png", "jpeg")).is_err());
        assert!(!format!("{image:?}").contains("base64"));
        let mut images: Vec<Attachment> = vec![];
        Attachment::paste_into(&mut images, image.clone()).unwrap();
        assert!(Attachment::paste_into(&mut images, image.clone()).is_err());
        assert_eq!(images.len(), 1);
        let mut c = Session::new(Snapshot {
            ready: true,
            thread_id: Some("t".into()),
            ..Default::default()
        });
        c.action(Action::Send(String::new(), vec![Attachment::Pasted(image)]))
            .unwrap();
        let request: Value = serde_json::from_slice(&c.write).unwrap();
        assert_eq!(
            request["params"]["input"],
            json!([{"type":"image","url":url}])
        );
        let snap = snapshot(&mut c);
        assert!(!serde_json::to_string(&snap).unwrap().contains("base64"));
        assert!(snap.entries[0].paths.is_empty());
        assert_eq!(snap.entries[0].text, " [Image]");
        c.disconnect("gone".into());
        let local = snapshot(&mut c);
        assert_eq!(local.entries[0].item_type, "unconfirmedInput");
        assert!(local.entries[0].text.is_empty());
        assert!(!serde_json::to_string(&local).unwrap().contains("base64"));
    }

    #[test]
    fn set_model_and_local_images_propagate_to_turn_start_and_enforce_root() {
        assert!(validate_workspace_image(Path::new("/work"), "images/ui.png").is_ok());
        assert!(validate_workspace_image(Path::new("/work"), "/work/docs/a.webp").is_ok());
        for bad in [
            "../outside.png",
            "/etc/passwd.png",
            "~/.ssh/key.png",
            ".git/a.png",
            "src/main.rs",
        ] {
            assert!(
                validate_workspace_image(Path::new("/work"), bad).is_err(),
                "{bad}"
            );
        }
        let mut c = Session::new(Snapshot {
            root: "/work".into(),
            thread_id: Some("t1".into()),
            ready: true,
            ..Default::default()
        });
        c.action(Action::SetModel(
            Some("gpt-5.4".into()),
            Some("high".into()),
        ))
        .unwrap();
        c.write.clear();
        c.action(Action::Send(
            "Check screenshot".into(),
            vec!["/work/ui.png".into()],
        ))
        .unwrap();
        let req: Value = serde_json::from_slice(&c.write).unwrap();
        assert_eq!(req["method"], "turn/start");
        assert_eq!(req["params"]["model"], "gpt-5.4");
        assert_eq!(req["params"]["effort"], "high");
        assert_eq!(req["params"]["input"][1]["type"], "localImage");
        assert_eq!(req["params"]["input"][1]["path"], "/work/ui.png");
    }

    #[test]
    fn archive_thread_removes_thread_and_clears_active_conversation() {
        let mut c = Session::new(Snapshot {
            root: "/work".into(),
            thread_id: Some("t1".into()),
            threads: vec![
                Thread {
                    id: "t1".into(),
                    title: "First".into(),
                },
                Thread {
                    id: "t2".into(),
                    title: "Second".into(),
                },
            ],
            ready: true,
            ..Default::default()
        });
        c.action(Action::ArchiveThread("t1".into())).unwrap();
        let req_id = c.request.as_ref().unwrap().1;
        c.receive(json!({"id": req_id, "result": {}})).unwrap();
        let snap = snapshot(&mut c);
        assert!(snap.thread_id.is_none());
        assert_eq!(snap.threads.len(), 1);
        assert_eq!(snap.threads[0].id, "t2");
    }

    #[test]
    fn reasoning_summary_streams_during_turn_and_clears_on_completion() {
        let mut c = running();
        c.receive(json!({
            "method": "item/reasoning/summaryTextDelta",
            "params": {"threadId": "a", "turnId": "turn", "itemId": "r1", "delta": "Inspecting parser…"}
        }))
        .unwrap();
        assert_eq!(
            snapshot(&mut c).reasoning_summary.as_deref(),
            Some("Inspecting parser…")
        );
        c.receive(json!({
            "method": "turn/completed",
            "params": {"threadId": "a", "turn": {"id": "turn", "status": "completed"}}
        }))
        .unwrap();
        assert!(snapshot(&mut c).reasoning_summary.is_none());
    }
}
