//! Desktop, local-project Codex App Server sessions. Launched only from an
//! explicit IDE action, separate from the unattended task execution driver.
//! The child owns authentication and its sandbox. The UI never receives keys.
use crossbeam_channel::{bounded, Receiver, Sender};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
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
#[derive(Debug, Default, Clone, Serialize)]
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
}
#[derive(Debug, Clone, Serialize)]
pub struct Thread {
    pub id: String,
    pub title: String,
}
#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub id: u64,
    pub kind: String,
    pub text: String,
    pub details: String,
    pub paths: Vec<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct Approval {
    pub token: u64,
    pub kind: String,
    pub text: String,
}

const MAX_PROMPT: usize = 128 * 1024;
const MAX_PACKET: usize = 16 * 1024 * 1024;
const MAX_TEXT: usize = 192 * 1024;
const MAX_DETAIL: usize = 24 * 1024;
const MAX_HISTORY: usize = 2 * 1024 * 1024;
const MAX_ITEMS: usize = 256;
const MAX_APPROVAL: usize = 32 * 1024;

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
            .stderr(Stdio::null())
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
        let (tx, rx) = bounded(8);
        std::thread::Builder::new()
            .name("codex-ide".into())
            .spawn(move || {
                let mut session = Session::new(initial);
                if let Err(error) = session.run(&mut command, rx, &publish, &gate) {
                    session.view.running = false;
                    session.view.ready = false;
                    session.view.approval = None;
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
        "�",
    );
    if n < text.len() {
        value.push('…')
    }
    value
}
fn append(out: &mut String, text: &str, max: usize) {
    if out.len() < max {
        out.push_str(&bounded_text(text, max - out.len()))
    }
}
fn invalid(msg: &str) -> String {
    format!("Codex protocol: {msg}")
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
        for fd in [stdin.as_raw_fd(), stdout.as_raw_fd()] {
            nonblocking(fd).map_err(|e| e.to_string())?
        }
        self.rpc(Request::Init,"initialize",json!({"clientInfo":{"name":"jterm_ide","version":env!("CARGO_PKG_VERSION"),"title":"Codex IDE"},"capabilities":{"experimentalApi":false}}))?;
        let mut partial = Vec::new();
        let mut buf = [0; 32768];
        let mut last = Instant::now();
        loop {
            if self
                .request
                .as_ref()
                .is_some_and(|(_, _, at)| at.elapsed() > Duration::from_secs(45))
            {
                return Err(invalid("request timed out"));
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
                        return Err(
                            "Codex server exited. Check your CLI installation and account.".into(),
                        )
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
                6
            } else {
                100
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
        self.approvals.clear();
        self.pending_user = None;
        self.turn = None;
        self.cancel = false;
        self.view.thread_id = None;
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
        self.rpc(Request::Turn,"turn/start",json!({"threadId":self.view.thread_id,"input":[{"type":"text","text":text,"text_elements":[]}]}))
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
            let turn_id = s(&p["turn"], "id");
            if method == "turn/started"
                && self.view.running
                && self.turn.is_none()
                && matches!(self.request, Some((Request::Turn, _, _)))
                && !turn_id.is_empty()
            {
                self.turn = Some(turn_id.into());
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
                | "item/plan/delta" => {
                    let key = format!("{}:{}", turn, s(p, "itemId"));
                    let command = method.contains("commandExecution");
                    let delta = s(p, "delta");
                    if let Some((_, entry)) = self.records.iter_mut().rev().find(|(k, _)| *k == key)
                    {
                        if command {
                            append(&mut entry.details, delta, MAX_DETAIL)
                        } else {
                            append(&mut entry.text, delta, MAX_TEXT)
                        }
                        self.changed = true;
                    } else if !command && !s(p, "itemId").is_empty() {
                        self.item(
                            &turn,
                            &json!({"type":"agentMessage","text":delta,"id":p["itemId"]}),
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
            if !matches!(req, Request::Interrupt) {
                self.idle();
            }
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
                for row in result["data"]
                    .as_array()
                    .ok_or_else(|| invalid("invalid thread list"))?
                    .iter()
                    .take(32)
                {
                    let id = s(row, "id");
                    if s(row, "cwd") != self.view.root
                        || id.is_empty()
                        || id.len() > 128
                        || s(&row["status"], "type") == "active"
                    {
                        continue;
                    }
                    let title = row["name"].as_str().unwrap_or_else(|| s(row, "preview"));
                    self.view.threads.push(Thread {
                        id: id.into(),
                        title: bounded_text(if title.is_empty() { id } else { title }, 120),
                    });
                }
                self.idle();
            }
            Request::Start(_) | Request::Resume(_) => {
                let thread = &result["thread"];
                let id = s(thread, "id");
                if id.is_empty()
                    || id.len() > 128
                    || s(result, "cwd") != self.view.root
                    || s(thread, "cwd") != self.view.root
                    || result["approvalPolicy"] != "on-request"
                    || result["approvalsReviewer"] != "user"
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
                self.view.thread_id = Some(id.into());
                if let Request::Start(text) = req {
                    self.view.threads.insert(
                        0,
                        Thread {
                            id: id.into(),
                            title: bounded_text(&text, 120),
                        },
                    );
                    self.view.threads.truncate(32);
                    if self.cancel {
                        self.idle()
                    } else {
                        self.send_turn(&text)?
                    }
                } else if s(thread, "historyMode") == "paginated"
                    || thread["turns"].as_array().is_none_or(Vec::is_empty)
                {
                    self.rpc(
                        Request::History,
                        "thread/turns/list",
                        json!({"threadId":id,"limit":16,"itemsView":"full","sortDirection":"desc"}),
                    )?;
                } else {
                    self.restore(&thread["turns"], false);
                }
            }
            Request::History => self.restore(&result["data"], true),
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

    fn restore(&mut self, rows: &Value, reversed: bool) {
        self.idle();
        if let Some(rows) = rows.as_array() {
            let mut turns = rows.iter().collect::<Vec<_>>();
            if reversed {
                turns.reverse();
            }
            for turn in turns {
                let id = s(turn, "id");
                for item in turn["items"].as_array().into_iter().flatten() {
                    self.item(id, item);
                }
            }
        }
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
        if kind == "command" {
            if s(p, "command").is_empty()
                || s(p, "cwd").is_empty()
                || !p["networkApprovalContext"].is_null()
            {
                return self.reply(id, false);
            }
        } else {
            let key = format!("{}:{}", s(p, "turnId"), s(p, "itemId"));
            let Some((_, e)) = self
                .records
                .iter()
                .find(|(k, e)| *k == key && e.text.starts_with("文件"))
            else {
                return self.reply(id, false);
            };
            if !p["grantRoot"].is_null()
                || e.details.is_empty()
                || e.details == "null"
                || e.details == "[]"
                || e.details.contains('�')
                || e.details.len() >= MAX_DETAIL
                || e.details.contains('…')
            {
                return self.reply(id, false);
            }
            evidence["changes"] =
                serde_json::from_str(&e.details).map_err(|_| invalid("invalid change evidence"))?;
        }
        let text = serde_json::to_string_pretty(&evidence).map_err(|e| e.to_string())?;
        if text.len() > MAX_APPROVAL || bounded_text(&text, MAX_APPROVAL) != text {
            return self.reply(id, false);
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
        let mut data = Entry {
            id: 0,
            kind: "activity".into(),
            text: String::new(),
            details: String::new(),
            paths: Vec::new(),
        };
        let status = s(v, "status");
        match s(v, "type") {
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
                let label = if read { "浏览文件" } else { "命令" };
                data.text = format!("{label} · {status}");
                data.details = bounded_text(s(v, "command"), MAX_DETAIL);
                data.details.push('\n');
                append(&mut data.details, s(v, "aggregatedOutput"), MAX_DETAIL);
                if let Some(code) = v["exitCode"].as_i64() {
                    data.details.push_str(&format!("\nexit {code}"))
                }
            }
            "fileChange" => {
                let changes = v["changes"].as_array().map_or(0, Vec::len);
                data.text = format!("文件 {changes} · {status}");
                for c in v["changes"].as_array().into_iter().flatten().take(24) {
                    add_path(&mut data, s(c, "path"));
                }
                data.details = bounded_text(&v["changes"].to_string(), MAX_DETAIL);
            }
            "imageView" | "imageGeneration" => {
                data.text = "图片".into();
                add_path(&mut data, s(v, "path"));
                add_path(&mut data, s(v, "savedPath"));
                data.details = data.paths.join("\n");
            }
            "mcpToolCall"
            | "dynamicToolCall"
            | "webSearch"
            | "collabAgentToolCall"
            | "subAgentActivity" => {
                data.text = format!("工具 · {}", s(v, "tool"));
                data.details = bounded_text(
                    &format!(
                        "{} {} {} {}",
                        s(v, "type"),
                        s(v, "server"),
                        s(v, "query"),
                        status
                    ),
                    2048,
                );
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
        self.records.drain(..self.records.len() - keep);
    }
    fn publish(&mut self, output: &Mutex<Arc<Snapshot>>, busy: &AtomicBool) {
        self.trim();
        self.view.revision += 1;
        self.view.entries.clear();
        self.view.approval = self.approvals.front().map(|a| a.ui.clone());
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
    #[test]
    fn synthetic_stdio_two_project_lifecycle() {
        use std::fs;
        let root = std::path::PathBuf::from(std::env::var_os("JTERM_SYNTHETIC_ROOT").unwrap());
        let a = root.join("one");
        let b = root.join("two");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let stub = r#"
import json, os, pathlib, select, signal, sys, time
root = pathlib.Path.cwd()
def reply(msg, result):
    wire = json.dumps({"id":msg["id"],"result":result}) + "\n"
    split = len(wire) // 2
    sys.stdout.write(wire[:split]); sys.stdout.flush(); time.sleep(0.015)
    sys.stdout.write(wire[split:]); sys.stdout.flush()
def stopped(*args):
    (root/"terminated").write_text("TERM")
    sys.exit(0)
signal.signal(signal.SIGTERM, stopped)
buffer = b""
while True:
    if (root/"close-stdout").exists():
        break
    if b"\n" not in buffer:
        if not select.select([0], [], [], 0.04)[0]:
            continue
        chunk = os.read(0, 8192)
        if not chunk:
            break
        buffer += chunk
        continue
    line, buffer = buffer.split(b"\n", 1)
    msg = json.loads(line)
    if msg["method"] == "initialize":
        reply(msg, {"userAgent":"local-fixture"})
    elif msg["method"] == "initialized":
        continue
    elif msg["method"] == "thread/list":
        assert msg["params"]["cwd"] == str(root)
        own = dict(cwd=str(root), id=root.name+"-owned", name="Exact")
        peer = root.with_name("two" if root.name == "one" else "one")
        foreign = dict(cwd=str(peer), id=peer.name+"-owned", name="Foreign")
        reply(msg, {"data":[foreign, own]})
    else:
        (root/"unexpected").write_text(msg["method"])
        sys.exit(50)
"#;
        let start = |project: &std::path::Path| {
            let mut command = Command::new("/usr/bin/python3");
            command
                .args(["-u", "-c", stub])
                .current_dir(project)
                .env_clear()
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .process_group(0);
            Client::spawn(command, project.to_str().unwrap().to_owned()).unwrap()
        };
        fn wait(label: &str, predicate: impl Fn() -> bool) {
            let deadline = Instant::now() + Duration::from_secs(8);
            while !predicate() {
                assert!(Instant::now() < deadline, "{label}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let first = start(&a);
        let second = start(&b);
        wait("both projects initialize", || first.snapshot().ready && second.snapshot().ready);
        for (client, folder, own, foreign) in [
            (&first, &a, "one-owned", "two-owned"),
            (&second, &b, "two-owned", "one-owned"),
        ] {
            let view = client.snapshot();
            assert_eq!(view.root, folder.to_str().unwrap());
            assert_eq!(view.threads.len(), 1);
            assert_eq!(view.threads[0].id, own);
            assert!(client.resume(foreign).is_err());
        }
        fs::write(a.join("close-stdout"), "").unwrap();
        wait("first process disconnects", || {
            let view = first.snapshot();
            !view.ready && !view.running && view.approval.is_none() && view.error.is_some()
        });
        assert!(first.send("fixture-only").is_err());
        assert!(second.snapshot().ready);
        drop(second);
        wait("second subprocess group receives TERM", || b.join("terminated").is_file());
        assert!(!a.join("unexpected").exists() && !b.join("unexpected").exists());
        println!("SYNTHETIC_STDIO ready=2 exact_roots=2 cross_resume_refused=2 peer_survives=true term_observed=true");
    }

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
        let token = snapshot(&mut c).approval.as_ref().unwrap().token;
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
            json!({"type":"agentMessage","id":"r","text":"[test](demo.md)"}),
        ] {
            c.item("t", &row);
            c.item("t", &row)
        }
        let v = snapshot(&mut c);
        assert_eq!(v.entries.len(), 3);
        assert_eq!(v.entries[1].paths, ["src/lib.rs", "a.png"]);
        assert!(v.entries[1].details.contains("foo.txt"));
        assert_eq!(v.entries[2].paths, ["demo.md"]);
    }
    #[test]
    fn resume_only_offers_exact_project_and_replays_in_order() {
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
        c.receive(json!({"id":3,"result":{"data":[{"id":"t2","items":[{"type":"agentMessage","id":"r","text":"two"}]},{"id":"t1","items":[{"type":"agentMessage","id":"r","text":"one"}]}]}})).unwrap();
        let v = snapshot(&mut c);
        assert_eq!(v.entries[0].text, "one");
        assert_eq!(v.entries[1].text, "two");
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
