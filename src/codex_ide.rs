//! Desktop, local-project Codex App Server sessions. Launched only from an
//! explicit IDE action, separate from the unattended task execution driver.
//! The child owns authentication and its sandbox. The UI never receives keys.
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

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Snapshot {
    pub revision: u64,
    pub ready: bool,
    pub running: bool,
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
const MAX_PACKET: usize = 16 * 1024 * 1024;
const MAX_TEXT: usize = 192 * 1024;
const MAX_DETAIL: usize = 24 * 1024;
const MAX_HISTORY: usize = 2 * 1024 * 1024;
const MAX_ITEMS: usize = 256;
const MAX_APPROVAL: usize = 64 * 1024;
const MAX_STDERR_TAIL: usize = 4096;

#[derive(Debug)]
pub struct Client {
    state: Arc<Mutex<Arc<Snapshot>>>,
    commands: Sender<Action>,
    busy: Arc<AtomicBool>,
}

enum Action {
    Send(String),
    Interrupt,
    Decide(u64, bool),
    New,
    Resume(String),
    RefreshThreads,
    LoadOlderTurns,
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
        let program = crate::host::find_executable_in_path("codex")
            .ok_or("Codex CLI was not found on PATH")?;
        let root = root
            .to_str()
            .ok_or("Codex needs a UTF-8 project path")?
            .to_owned();
        let mut command = Command::new(program);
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
                    session.view.running = false;
                    session.view.ready = false;
                    session.view.approval = None;
                    session.view.approvals_pending = 0;
                    session.view.status = "Codex disconnected".into();
                    session.view.error = Some(error);
                    session.publish(&publish, &gate);
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            state,
            commands: tx,
            busy,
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
        if text.trim().is_empty() || text.len() > MAX_PROMPT {
            return Err("Enter a message of up to 128 KiB".into());
        }
        self.idle(Action::Send(text.to_owned()))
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
    List,
    Start(String),
    Resume(String),
    History,
    OlderHistory,
    Turn,
    Interrupt,
}

struct Pending {
    id: Value,
    item: String,
    ui: Approval,
}

struct Session {
    view: Snapshot,
    seq: u64,
    request: Option<(Request, u64, Instant)>,
    write: Vec<u8>,
    written: usize,
    turn: Option<String>,
    cancel: bool,
    approvals: VecDeque<Pending>,
    records: VecDeque<(String, Entry)>,
    file_changes: HashMap<String, Value>,
    streamed_outputs: HashMap<String, String>,
    history_cursor: Option<String>,
    pending_user: Option<String>,
    changed: bool,
}

fn s<'a>(obj: &'a Value, k: &str) -> &'a str {
    obj[k].as_str().unwrap_or_default()
}

fn bounded_text(text: &str, max: usize) -> String {
    let mut n = max.min(text.len());
    while !text.is_char_boundary(n) {
        n -= 1
    }
    let mut value = text[..n].replace(
        |c: char| {
            (c.is_control() && !matches!(c, '\t' | '\n'))
                || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        },
        "",
    );
    if n < text.len() {
        value.push('…')
    }
    value
}

fn contains_unsafe_char(text: &str) -> bool {
    text.chars().any(|c| {
        (c.is_control() && !matches!(c, '\t' | '\n'))
            || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    })
}

fn append(out: &mut String, text: &str, max: usize) {
    if out.len() < max {
        out.push_str(&bounded_text(text, max - out.len()))
    }
}

fn invalid(msg: &str) -> String {
    format!("Codex protocol: {msg}")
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

fn count_diff_lines(diff: &str) -> (usize, usize) {
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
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
        let kind = s(change, "kind");
        let diff = s(change, "diff");
        if !path.is_empty() && !paths.iter().any(|p| p == path) {
            paths.push(path.to_owned());
        }
        let (added, removed) = count_diff_lines(diff);
        total_added += added;
        total_removed += removed;
        if index > 0 {
            append(&mut out, "\n\n", max_len);
        }
        let mut header = format!("--- {}", if path.is_empty() { "(file)" } else { path });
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
            seq: 0,
            request: None,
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
        self.enqueue(json!({"id":id,"method":method,"params":params}))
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
            let wait = if read {
                0
            } else if self.view.running || self.request.is_some() || !self.write.is_empty() {
                8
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

    fn clear(&mut self) {
        self.records.clear();
        self.file_changes.clear();
        self.streamed_outputs.clear();
        self.approvals.clear();
        self.history_cursor = None;
        self.pending_user = None;
        self.turn = None;
        self.cancel = false;
        self.view.thread_id = None;
        self.view.has_more_turns = false;
        self.view.active_plan = None;
        self.view.token_summary = None;
        self.view.error = None;
        self.changed = true;
    }

    fn idle(&mut self) {
        self.view.running = false;
        self.view.ready = true;
        self.cancel = false;
        self.turn = None;
        self.pending_user = None;
        self.approvals.clear();
        self.changed = true;
        self.view.status = "Ready".into();
    }

    fn action(&mut self, cmd: Action) -> Result<(), String> {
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
                    Request::List,
                    "thread/list",
                    json!({"cwd":self.view.root,"limit":32,"archived":false}),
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
            Action::Send(text) if idle => {
                self.view.error = None;
                self.view.running = true;
                self.view.status = "Working…".into();
                self.pending_user = Some(text.clone());
                if self.view.thread_id.is_some() {
                    self.send_turn(&text)?
                } else {
                    self.rpc(Request::Start(text), "thread/start", self.settings(None))?
                }
            }
            Action::Interrupt if self.view.running => {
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
        let mut value = json!({"cwd":self.view.root,"sandbox":"workspace-write","approvalPolicy":"on-request","approvalsReviewer":"user"});
        if let Some(id) = id {
            value["threadId"] = json!(id);
        }
        value
    }

    fn send_turn(&mut self, text: &str) -> Result<(), String> {
        self.rpc(
            Request::Turn,
            "turn/start",
            json!({"threadId":self.view.thread_id,"input":[{"type":"text","text":text,"text_elements":[]}]}),
        )
    }

    fn reply(&mut self, id: Value, allow: bool) -> Result<(), String> {
        self.enqueue(json!({"id":id,"result":{"decision":if allow{"accept"}else{"decline"}}}))
    }
}

impl Session {
    fn receive(&mut self, v: Value) -> Result<(), String> {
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
            if method == "error" && p["willRetry"] != true && self.turn.is_none() {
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
                    if method == "item/completed" {
                        self.approvals.retain(|a| a.item != s(item, "id"));
                    }
                    self.item(&turn, item);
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
                    if let Some((_, entry)) = self.records.iter_mut().rev().find(|(k, _)| *k == key)
                    {
                        if is_output {
                            append(&mut entry.details, delta, MAX_DETAIL)
                        } else {
                            append(&mut entry.text, delta, MAX_TEXT)
                        }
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
                        if let Some((_, entry)) =
                            self.records.iter_mut().rev().find(|(k, _)| *k == key)
                        {
                            append(&mut entry.details, delta, MAX_DETAIL);
                            self.changed = true;
                        }
                    } else if method == "item/plan/delta" {
                        self.item(&turn, &json!({"type":"plan","text":delta,"id":item_id}));
                    } else {
                        self.item(
                            &turn,
                            &json!({"type":"agentMessage","text":delta,"id":item_id}),
                        );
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
                    Request::List,
                    "thread/list",
                    json!({"cwd":self.view.root,"limit":32,"archived":false}),
                )?;
            }
            Request::List => {
                let mut threads = Vec::new();
                for row in result["data"]
                    .as_array()
                    .ok_or_else(|| invalid("invalid thread list"))?
                    .iter()
                    .take(32)
                {
                    let id = s(row, "id");
                    if !same_project_cwd(&self.view.root, s(row, "cwd"))
                        || id.is_empty()
                        || id.len() > 128
                        || s(&row["status"], "type") == "active"
                    {
                        continue;
                    }
                    let title = row["name"].as_str().unwrap_or_else(|| s(row, "preview"));
                    threads.push(Thread {
                        id: id.into(),
                        title: bounded_text(if title.is_empty() { id } else { title }, 120),
                    });
                }
                self.view.threads = threads;
                self.idle();
            }
            Request::Start(_) | Request::Resume(_) => {
                let thread = &result["thread"];
                let id = s(thread, "id");
                let reviewer_ok =
                    result["approvalsReviewer"].is_null() || result["approvalsReviewer"] == "user";
                if id.is_empty()
                    || id.len() > 128
                    || !same_project_cwd(&self.view.root, s(result, "cwd"))
                    || !same_project_cwd(&self.view.root, s(thread, "cwd"))
                    || result["approvalPolicy"] != "on-request"
                    || !reviewer_ok
                    || !matches!(s(&result["sandbox"], "type"), "workspaceWrite" | "readOnly")
                {
                    return Err(invalid("unexpected project, approval or sandbox scope"));
                }
                if let Request::Resume(wanted) = &req {
                    if wanted != id {
                        return Err(invalid("wrong thread resumed"));
                    }
                    self.clear();
                }
                if let Request::Start(text) = req {
                    if self.cancel {
                        self.idle();
                        return Ok(());
                    }
                    self.view.thread_id = Some(id.into());
                    self.view.threads.retain(|t| t.id != id);
                    self.view.threads.insert(
                        0,
                        Thread {
                            id: id.into(),
                            title: bounded_text(&text, 120),
                        },
                    );
                    self.view.threads.truncate(32);
                    self.send_turn(&text)?;
                } else {
                    self.view.thread_id = Some(id.into());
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
            Request::Interrupt => {}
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
        let existing_keys: HashSet<String> = self.records.iter().map(|(k, _)| k.clone()).collect();
        let tail = std::mem::take(&mut self.records);
        for turn in turns {
            let id = s(turn, "id");
            for item in turn["items"].as_array().into_iter().flatten() {
                let item_id = s(item, "id");
                if existing_keys.contains(&format!("{id}:{item_id}")) {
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
                if changes_val.as_array().is_some_and(|a| !a.is_empty()) {
                    self.file_changes.insert(key.clone(), changes_val.clone());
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
        if let Some((_, prev)) = self.records.iter_mut().rev().find(|(k, _)| *k == key) {
            if data.kind == "activity"
                && data.details.ends_with('\n')
                && prev.details.starts_with(&data.details)
            {
                data.details.clone_from(&prev.details);
            }
            data.id = prev.id;
            *prev = data;
        } else {
            data.id = self.next();
            self.records.push_back((key, data));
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
            .take_while(|(_, e)| {
                used +=
                    e.text.len() + e.details.len() + e.paths.iter().map(String::len).sum::<usize>();
                used <= MAX_HISTORY
            })
            .count();
        let drop_count = self.records.len().saturating_sub(keep);
        if drop_count > 0 {
            for (k, _) in self.records.drain(..drop_count) {
                self.file_changes.remove(&k);
                self.streamed_outputs.remove(&k);
            }
        }
    }

    fn publish(&mut self, output: &Mutex<Arc<Snapshot>>, busy: &AtomicBool) {
        self.trim();
        self.view.revision += 1;
        self.view.entries.clear();
        self.view.approval = self.approvals.front().map(|a| a.ui.clone());
        self.view.approvals_pending = self.approvals.len();
        for (_, item) in &self.records {
            if item.kind == "activity" {
                if let Some(prev) = self.view.entries.last_mut().filter(|e| {
                    e.kind == "activity"
                        && e.details.len() + item.details.len() + item.text.len() < 4 * MAX_DETAIL
                }) {
                    prev.details
                        .push_str(&format!("\n\n{}\n{}", item.text, item.details));
                    for path in &item.paths {
                        add_path(prev, path)
                    }
                    let count = prev
                        .text
                        .strip_suffix(" 项操作")
                        .and_then(|n| n.parse::<usize>().ok())
                        .unwrap_or(1)
                        + 1;
                    prev.item_type = "activityGroup".into();
                    if item.status == "inProgress" {
                        prev.status = "inProgress".into();
                    }
                    prev.text = format!("{count} 项操作");
                    continue;
                }
            }
            let mut entry = item.clone();
            if entry.kind == "activity" {
                entry.details = format!("{}\n{}", entry.text, entry.details);
            }
            if entry.kind == "assistant" {
                for link in crate::codex_conversation::links(&entry.text) {
                    add_path(&mut entry, &link.target)
                }
            }
            self.view.entries.push(entry);
        }
        if let Some(text) = &self.pending_user {
            self.view.entries.push(Entry {
                id: 0,
                kind: "user".into(),
                item_type: "userMessage".into(),
                status: String::new(),
                text: text.clone(),
                details: String::new(),
                paths: vec![],
            });
        }
        *output.lock().unwrap_or_else(|p| p.into_inner()) = Arc::new(self.view.clone());
        if self.view.ready && !self.view.running {
            busy.store(false, Ordering::Release)
        }
        self.changed = false;
    }
}

fn add_path(entry: &mut Entry, path: &str) {
    if !path.is_empty()
        && path.len() <= 2048
        && entry.paths.len() < 24
        && !entry.paths.iter().any(|p| p == path)
        && bounded_text(path, 2048) == path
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
        assert_eq!(v.entries.len(), 3);
        assert_eq!(v.entries[1].paths, ["src/lib.rs", "a.png"]);
        assert!(v.entries[1].details.contains("foo.txt"));
        assert!(v.entries[1].details.contains("搜索 · rust gtk4"));
        assert_eq!(v.entries[2].paths, ["demo.md"]);
    }

    #[test]
    fn resume_only_offers_exact_project_and_replays_in_order_with_pagination() {
        let mut c = Session::new(Snapshot {
            root: "/work".into(),
            ..Default::default()
        });
        c.rpc(Request::List, "thread/list", json!({})).unwrap();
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
}
