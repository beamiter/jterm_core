//! Toolkit-independent controller for the JWM native viewer.
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    num::NonZeroU32,
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

mod event_decode;
#[cfg(unix)]
mod helper_io;

const MAX_EVENT_BYTES: u64 = 64 * 1024;
pub const TICK: Duration = Duration::from_millis(100);
pub const CLIPBOARD_FILE_LIMIT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct ConnectionOptions {
    pub address: String,
    pub key_file: String,
    pub backend: Viewer,
    pub scaling: Scaling,
    pub control: bool,
    pub reconnect_automatically: bool,
    pub wayland_gestures: bool,
    pub clipboard: Option<ClipboardOptions>,
    pub x11_embed: Option<X11EmbedTarget>,
}

impl ConnectionOptions {
    pub fn validate_reconnect(&self) -> Result<(), &'static str> {
        if self.reconnect_automatically
            && !self
                .backend
                .allows_reconnect(self.control, self.clipboard.is_some())
        {
            return Err("Automatic reconnect requires view-only X11 with clipboard sharing off.");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClipboardMode {
    Text,
    TextImages,
    All,
}

impl ClipboardMode {
    pub const CHOICES: [Self; 3] = [Self::Text, Self::TextImages, Self::All];

    fn as_arg(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::TextImages => "text-images",
            Self::All => "all",
        }
    }
}

impl std::fmt::Display for ClipboardMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Text => "Text",
            Self::TextImages => "Text and images",
            Self::All => "Text, images and files",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClipboardDirection {
    Both,
    ToHost,
    FromHost,
}

impl ClipboardDirection {
    pub const CHOICES: [Self; 3] = [Self::FromHost, Self::ToHost, Self::Both];

    fn as_arg(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::ToHost => "to-host",
            Self::FromHost => "from-host",
        }
    }
}

impl std::fmt::Display for ClipboardDirection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::FromHost => "From host",
            Self::ToHost => "To host",
            Self::Both => "Both ways",
        })
    }
}

// Keep the full u64 range across JSON IPC even on a JavaScript reader.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
struct ClipboardBytes(u64);

impl TryFrom<String> for ClipboardBytes {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err("Clipboard byte counts must be decimal strings.");
        }
        value
            .parse()
            .map(Self)
            .map_err(|_| "Clipboard byte count exceeds the supported range.")
    }
}

impl From<ClipboardBytes> for String {
    fn from(value: ClipboardBytes) -> Self {
        value.0.to_string()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClipboardOptions {
    mode: ClipboardMode,
    direction: ClipboardDirection,
    file_limit_bytes: ClipboardBytes,
}

impl ClipboardOptions {
    pub fn new(mode: ClipboardMode, direction: ClipboardDirection, file_limit_bytes: u64) -> Self {
        Self {
            mode,
            direction,
            file_limit_bytes: ClipboardBytes(file_limit_bytes),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ClipboardStatus {
    mode: Option<ClipboardMode>,
    direction: Option<ClipboardDirection>,
    file_limit_bytes: ClipboardBytes,
    transfer: Option<ClipboardTransfer>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct ClipboardTransfer {
    direction: ClipboardTransferDirection,
    kind: ClipboardTransferKind,
    bytes_processed: ClipboardBytes,
    total_bytes: ClipboardBytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum ClipboardTransferDirection {
    ToHost,
    FromHost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum ClipboardTransferKind {
    Image,
    Files,
}

#[derive(Clone)]
pub struct X11EmbedTarget {
    pub display: String,
    pub parent: NonZeroU32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Viewer {
    #[default]
    X11,
    Wayland,
}

impl Viewer {
    pub const CHOICES: [Self; 2] = [Self::X11, Self::Wayland];

    pub fn allows_reconnect(self, control: bool, clipboard: bool) -> bool {
        self == Self::X11 && !control && !clipboard
    }
}

impl std::fmt::Display for Viewer {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(match self {
            Self::X11 => "X11",
            Self::Wayland => "Wayland",
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scaling {
    #[default]
    Auto,
    Gpu,
    Cpu,
}

impl Scaling {
    pub const CHOICES: [Self; 3] = [Self::Auto, Self::Gpu, Self::Cpu];
}

impl std::fmt::Display for Scaling {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(match self {
            Self::Auto => "Auto",
            Self::Gpu => "GPU",
            Self::Cpu => "CPU",
        })
    }
}

#[derive(Deserialize)]
struct Catalog {
    session_id: String,
    source_epoch: String,
    source_id: u32,
    entries: Vec<Source>,
}

#[derive(Deserialize)]
struct Source {
    source_id: u32,
    label: String,
}

#[derive(Deserialize)]
struct Snapshot {
    protocol: u32,
    state: String,
    failure: Option<Failure>,
    catalog: Option<Catalog>,
    metrics: Option<Metrics>,
    input_grabbed: Option<bool>,
    wayland_input: Option<WaylandInput>,
    #[serde(default)]
    wayland_source_control: bool,
    wayland_gestures: Option<WaylandGestures>,
    #[serde(default)]
    clipboard: Option<ClipboardStatus>,
}

impl Snapshot {
    fn live(&self) -> bool {
        self.failure.is_none()
            && matches!(self.state.as_str(), "viewing" | "waiting_for_presentation")
    }

    fn source_control(&self) -> bool {
        self.wayland_input.is_none() || self.wayland_source_control
    }

    fn can_release_input(&self) -> bool {
        self.failure.is_none()
            && self.state == "viewing"
            && (self.input_grabbed == Some(true)
                || self.wayland_input == Some(WaylandInput::Active))
    }

    fn can_request_input(&self) -> bool {
        self.failure.is_none()
            && self.state == "viewing"
            && self.wayland_input == Some(WaylandInput::Available)
            && self.wayland_source_control
            && self.catalog.as_ref().is_some_and(|catalog| {
                catalog
                    .entries
                    .iter()
                    .any(|entry| entry.source_id == catalog.source_id)
            })
    }

    fn accepts(&self, request: &Request) -> bool {
        let catalog_for = |selection: &Selection| {
            self.catalog.as_ref().filter(|catalog| {
                selection.session_id.as_ref() == catalog.session_id
                    && selection.source_epoch.as_ref() == catalog.source_epoch
            })
        };
        match request {
            Request::ReleaseInput { .. } => self.can_release_input(),
            Request::EnableInput { selection, .. } => {
                self.can_request_input()
                    && catalog_for(selection).is_some_and(|c| selection.source_id == c.source_id)
            }
            Request::SelectSource { selection, .. } => {
                self.live()
                    && self.source_control()
                    && catalog_for(selection).is_some_and(|c| {
                        selection.source_id != c.source_id
                            && c.entries
                                .iter()
                                .any(|entry| entry.source_id == selection.source_id)
                    })
            }
        }
    }
}

#[derive(Deserialize)]
struct WaylandGestures {
    ready_frame: Option<u64>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum WaylandInput {
    Available,
    Pending,
    Active,
    Releasing,
    Released,
    Unavailable,
}

#[derive(Deserialize)]
struct Failure {
    stage: Option<String>,
    category: String,
}

#[derive(Deserialize)]
struct Metrics {
    session_id: String,
    window_ms: f64,
    presented_frames: u64,
    last_decoded_frame: Option<Frame>,
    decode_ms: Timing,
    presentation_completion_ms: Timing,
    last_presentation_path: Option<String>,
}

#[derive(Deserialize)]
struct Frame {
    source_epoch: u64,
    codec: String,
    encoded_dimensions: [u32; 2],
}

#[derive(Deserialize)]
struct Timing {
    mean: Option<f64>,
}

impl std::fmt::Display for Timing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.mean {
            Some(ms) => write!(f, "{ms:.1} ms"),
            None => f.write_str("—"),
        }
    }
}

#[derive(Deserialize)]
struct CommandResult {
    protocol: u32,
    accepted: bool,
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Snapshot(Box<Snapshot>),
    CommandResult(CommandResult),
}

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "command", rename_all = "snake_case")]
enum Request {
    ReleaseInput {
        request: u32,
    },
    SelectSource {
        request: u32,
        selection: Selection,
    },
    #[serde(rename = "request_input")]
    EnableInput {
        request: u32,
        selection: Selection,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    session_id: Arc<str>,
    source_epoch: Arc<str>,
    source_id: u32,
}

#[derive(Default)]
struct Updates {
    latest: Option<Box<Snapshot>>,
    // The channel is bounded. Keep only the queued requests that remain
    // valid, sharing the selection strings instead of retaining a catalog.
    pending: Vec<Request>,
    message: Option<String>,
    failed: bool,
    events_closed: bool,
    complete: bool,
    ending: bool,
}

impl Updates {
    fn stopping(&self) -> bool {
        self.ending || self.events_closed || self.complete
    }

    // A snapshot can arrive between painting a choice, submitting it and
    // the controller starting the write. Keep valid metrics-only updates
    // transparent while rejecting a retired selection or control state.
    fn accepts(&self, request: &Request) -> bool {
        !self.stopping()
            && !self.failed
            && self
                .latest
                .as_ref()
                .is_none_or(|snapshot| snapshot.accepts(request))
    }

    // Command feedback is transient. A session error must survive refresh()
    // consuming the message before the helper's exit status is available.
    fn fail(&mut self, message: String) {
        self.failed = true;
        self.message = Some(message);
    }
}

struct Adapter {
    commands: mpsc::SyncSender<Request>,
    updates: Arc<Mutex<Updates>>,
}

impl Drop for Adapter {
    fn drop(&mut self) {
        // A panic while holding the UI lock must not trigger another one
        // during unwinding. We only publish cancellation in Drop.
        self.updates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ending = true;
    }
}

impl Adapter {
    fn start(command: Command) -> io::Result<Self> {
        let (commands, receiver) = mpsc::sync_channel(4);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let worker = Arc::clone(&updates);
        std::thread::Builder::new()
            .name("jwm-remote-controller".into())
            .spawn(move || {
                let result = run_helper(command, receiver, Arc::clone(&worker));
                let mut update = worker.lock().unwrap();
                if let Err(error) = result {
                    update.fail(if error.kind() == io::ErrorKind::NotFound {
                        "jwm-remote was not found on PATH.".into()
                    } else {
                        format!("Could not run jwm-remote: {error}")
                    });
                }
                update.complete = true;
            })?;
        Ok(Self { commands, updates })
    }
}

fn helper_command(options: &ConnectionOptions) -> Command {
    let mut command = Command::new("jwm-remote");
    command.args([
        "session",
        "--viewer-backend",
        match options.backend {
            Viewer::X11 => "x11",
            Viewer::Wayland => "wayland",
        },
        "--scaling",
        match options.scaling {
            Scaling::Auto => "auto",
            Scaling::Gpu => "gpu",
            Scaling::Cpu => "cpu",
        },
    ]);
    if !options.key_file.is_empty() {
        command.arg("--key-file").arg(&options.key_file);
    }
    if options.control {
        command.arg("--control");
    }
    if options.reconnect_automatically {
        command.args(["--reconnect-attempts", "3"]);
    }
    if options.wayland_gestures {
        command.arg("--wayland-gestures");
    }
    if let Some(clipboard) = &options.clipboard {
        let file_limit = if clipboard.mode == ClipboardMode::All {
            clipboard.file_limit_bytes.0
        } else {
            0
        };
        command.args([
            "--clipboard",
            "--clipboard-mode",
            clipboard.mode.as_arg(),
            "--clipboard-direction",
            clipboard.direction.as_arg(),
            "--clipboard-file-limit",
        ]);
        command.arg(file_limit.to_string());
    }
    if let Some(target) = &options.x11_embed {
        command.args(["--display", &target.display, "--x11-parent-window"]);
        command.arg(target.parent.to_string());
    }
    command.arg("--").arg(&options.address);
    command
}

fn run_helper(
    mut command: Command,
    receiver: mpsc::Receiver<Request>,
    updates: Arc<Mutex<Updates>>,
) -> io::Result<()> {
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    supervise_helper(child, receiver, updates)
}

fn supervise_helper(
    mut child: Child,
    receiver: mpsc::Receiver<Request>,
    updates: Arc<Mutex<Updates>>,
) -> io::Result<()> {
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    #[cfg(unix)]
    let (output, stop_reader) = match helper_io::configure(&input, output) {
        Ok(pipes) => pipes,
        Err(error) => {
            drop(input);
            reap_helper(&mut child);
            return Err(error);
        }
    };
    let reader_updates = Arc::clone(&updates);
    let reader = std::thread::Builder::new()
        .name("jwm-remote-controller-events".into())
        .spawn(move || {
            let result = read_helper(BufReader::new(output), &reader_updates);
            let mut view = reader_updates.lock().unwrap();
            view.events_closed = true;
            if result.is_err() {
                view.fail("The installed jwm-remote uses an incompatible session protocol.".into());
            }
        });
    let reader = match reader {
        Ok(reader) => reader,
        Err(error) => {
            drop(input);
            reap_helper(&mut child);
            return Err(error);
        }
    };
    let status = forward_requests(&mut child, input, receiver, &updates);
    if status.is_err() {
        reap_helper(&mut child);
    }
    #[cfg(unix)]
    drop(stop_reader);
    let joined = reader.join();
    let status = status?;
    joined.map_err(|_| io::Error::other("jwm-remote event worker stopped unexpectedly"))?;
    let mut view = updates.lock().unwrap();
    if !status.success() && !view.ending && !view.failed {
        view.fail("The jwm-remote helper exited before the session closed.".into());
    }
    Ok(())
}

fn reap_helper(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

// None skips a retired command. Once any bytes have entered the pipe,
// finish the same JSON line even if a newer snapshot changes the selection.
fn write_if_current(
    updates: &Mutex<Updates>,
    unstarted: &mut Option<Request>,
    write: impl FnOnce() -> io::Result<usize>,
) -> io::Result<Option<usize>> {
    let Some(request) = unstarted.as_ref() else {
        return write().map(Some);
    };
    let mut view = updates.lock().unwrap();
    let Some(index) = view.pending.iter().position(|pending| pending == request) else {
        return Ok(None);
    };
    if view.stopping() || view.failed {
        view.pending.swap_remove(index);
        return Ok(None);
    }
    // The Unix pipe is nonblocking. Order only its first write with snapshot
    // publication. Interrupted and WouldBlock keep the request revocable,
    // and the caller waits for space after dropping this lock.
    #[cfg(unix)]
    let written = write()?;
    view.pending.swap_remove(index);
    drop(view);
    *unstarted = None;
    // Never hold the UI lock over a blocking write on other targets.
    #[cfg(not(unix))]
    let written = write()?;
    Ok(Some(written))
}

fn forward_requests(
    child: &mut Child,
    mut input: ChildStdin,
    receiver: mpsc::Receiver<Request>,
    updates: &Mutex<Updates>,
) -> io::Result<ExitStatus> {
    let closing = || updates.lock().unwrap().stopping();
    let mut bytes = Vec::new();
    let mut written = 0;
    let mut unstarted = None;
    while !closing() {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if written == bytes.len() {
            match receiver.recv_timeout(TICK) {
                Ok(request) => {
                    bytes.clear();
                    serde_json::to_writer(&mut bytes, &request).map_err(io::Error::other)?;
                    bytes.push(b'\n');
                    written = 0;
                    unstarted = Some(request);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if closing() {
                break;
            }
        }
        // Keep exactly one command in flight. A short write never admits a
        // later command ahead of its suffix or restarts its JSON framing.
        match write_if_current(updates, &mut unstarted, || input.write(&bytes[written..])) {
            Ok(None) => {
                unstarted = None;
                written = bytes.len();
            }
            Ok(Some(0)) => break,
            Ok(Some(n)) => written += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            #[cfg(unix)]
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                helper_io::wait_writable(&input)?;
            }
            Err(_) => break,
        }
    }

    // Some helpers close their event stream and wait for stdin EOF before
    // exiting. Keep this separate from an explicit disconnect so a failure
    // exit still reaches the caller.
    drop(input);
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let remaining = Duration::from_secs(8).saturating_sub(start.elapsed());
        if remaining.is_zero() {
            let _ = child.kill();
            return child.wait();
        }
        std::thread::sleep(TICK.min(remaining));
    }
}

fn read_helper(mut output: impl BufRead, updates: &Mutex<Updates>) -> io::Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let size = output
            .by_ref()
            .take(MAX_EVENT_BYTES + 1)
            .read_until(b'\n', &mut line)?;
        if size == 0 {
            return Ok(());
        }
        if size as u64 > MAX_EVENT_BYTES || !line.ends_with(b"\n") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let event = Event::decode(&line)?;
        let mut update = updates.lock().unwrap();
        match event {
            Event::Snapshot(snapshot) => {
                if let Some(failure) = &snapshot.failure {
                    update.fail(match failure.category.as_str() {
                        "wayland_release_confirmation_unavailable" => {
                            "Update jwm-remote on the host to use managed Wayland control.".into()
                        }
                        "managed_wayland_gestures_unavailable" => {
                            "Update jwm-remote on the host to use managed Wayland gestures.".into()
                        }
                        "wayland_gestures_permission_required" => {
                            "The host needs explicit --allow-wayland-gestures permission.".into()
                        }
                        "native_wayland_gestures_unavailable" => {
                            "The host compositor needs Wayland source control version 6.".into()
                        }
                        category => {
                            let stage = failure.stage.as_deref().unwrap_or("session");
                            format!(
                                "Remote session failed during {stage}: {}.",
                                category.replace('_', " ")
                            )
                        }
                    });
                } else if snapshot.state == "failed" && !update.failed {
                    update.fail("The remote session failed.".into());
                } else if update.failed
                    && matches!(
                        snapshot.state.as_str(),
                        "viewing" | "waiting_for_presentation"
                    )
                {
                    update.failed = false;
                    update.message = Some(String::new());
                }
                // refresh() takes the snapshot, so invalidate queued commands
                // now, even when the UI paints before the writer resumes.
                update.pending.retain(|request| snapshot.accepts(request));
                // Drop a superseded catalog outside the UI's update lock.
                let previous = update.latest.replace(snapshot);
                drop(update);
                drop(previous);
            }
            Event::CommandResult(CommandResult {
                accepted: false,
                error,
                ..
            }) if !update.failed => {
                let message = match error.as_deref() {
                    Some("invalid_or_stale_selection") => {
                        "The source list changed. Select a current source."
                    }
                    Some("not_ready") => "Wait for the current source to finish presenting.",
                    Some("input_not_granted" | "not_supported") => "Remote input is unavailable.",
                    _ => "The viewer rejected the command.",
                };
                update.message = Some(message.into());
            }
            Event::CommandResult(_) => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SourceChoice {
    pub selection: Selection,
    pub label: String,
}

impl std::fmt::Display for SourceChoice {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.label)
    }
}

#[derive(Default)]
pub struct RemoteDesktop {
    adapter: Option<Adapter>,
    status: Option<&'static str>,
    feedback: String,
    metrics: String,
    clipboard_requested: bool,
    clipboard: Option<ClipboardStatus>,
    release_available: bool,
    request_available: bool,
    closing: bool,
    request_id: u32,
    current_source_id: Option<u32>,
    sources: Vec<SourceChoice>,
}

impl RemoteDesktop {
    pub fn active(&self) -> bool {
        self.adapter.is_some()
    }

    pub fn closing(&self) -> bool {
        self.closing
    }

    pub fn status(&self) -> &'static str {
        self.status.unwrap_or("Disconnected")
    }

    pub fn feedback(&self) -> &str {
        &self.feedback
    }

    pub fn metrics(&self) -> &str {
        &self.metrics
    }

    pub fn clipboard_requested(&self) -> bool {
        self.clipboard_requested
    }

    pub fn clipboard(&self) -> Option<&ClipboardStatus> {
        self.clipboard.as_ref()
    }

    pub fn clipboard_summary(&self) -> String {
        use std::fmt::Write as _;

        let Some(clipboard) = self.clipboard() else {
            return if self.clipboard_requested() && self.active() && !self.closing {
                "Clipboard status unavailable".into()
            } else {
                String::new()
            };
        };
        let (Some(mode), Some(direction)) = (clipboard.mode, clipboard.direction) else {
            return "Clipboard off".into();
        };
        let mut summary = format!("Clipboard · {mode} · {direction}");
        if mode == ClipboardMode::All {
            match clipboard.file_limit_bytes.0 {
                CLIPBOARD_FILE_LIMIT_BYTES => summary.push_str(" · File limit 2 GiB"),
                bytes => {
                    let _ = write!(summary, " · File limit {bytes} bytes");
                }
            }
        }
        if let Some(transfer) = &clipboard.transfer {
            let verb = match transfer.direction {
                ClipboardTransferDirection::ToHost => "Sending",
                ClipboardTransferDirection::FromHost => "Receiving",
            };
            let kind = match transfer.kind {
                ClipboardTransferKind::Image => "image",
                ClipboardTransferKind::Files => "files",
            };
            let _ = write!(
                summary,
                "\n{verb} {kind} · {} / {} bytes processed",
                transfer.bytes_processed.0, transfer.total_bytes.0,
            );
        }
        summary
    }

    pub fn can_release_input(&self) -> bool {
        self.release_available && !self.closing
    }

    pub fn can_request_input(&self) -> bool {
        self.request_available && !self.closing
    }

    pub fn sources(&self) -> &[SourceChoice] {
        &self.sources
    }

    pub fn current_source(&self) -> Option<&SourceChoice> {
        let current = self.current_source_id?;
        self.sources
            .iter()
            .find(|source| source.selection.source_id == current)
    }

    pub fn connect(&mut self, mut options: ConnectionOptions) {
        if self.active() {
            return;
        }
        options.address = options.address.trim().to_owned();
        if options.address.is_empty() {
            self.feedback = "Enter a host name or address.".into();
            return;
        }
        if options.wayland_gestures && (options.backend != Viewer::Wayland || !options.control) {
            self.feedback =
                "Gestures require the Wayland viewer and keyboard and pointer control.".into();
            return;
        }
        if options.clipboard.is_some() && options.backend != Viewer::X11 {
            self.feedback = "Clipboard sharing requires the X11 viewer.".into();
            return;
        }
        if let Err(message) = options.validate_reconnect() {
            self.feedback = message.into();
            return;
        }
        self.feedback.clear();
        self.metrics.clear();
        self.clipboard = None;
        let clipboard_requested = options.clipboard.is_some();
        match Adapter::start(helper_command(&options)) {
            Ok(adapter) => {
                self.adapter = Some(adapter);
                self.clipboard_requested = clipboard_requested;
                self.status = Some("Connecting…");
            }
            Err(error) => self.feedback = error.to_string(),
        }
    }

    pub fn select_source(&mut self, source: &SourceChoice) {
        if self.closing || !self.sources.contains(source) || self.current_source() == Some(source) {
            return;
        }
        let request = self.next_request();
        self.send(Request::SelectSource {
            request,
            selection: source.selection.clone(),
        });
    }

    pub fn release_input(&mut self) {
        if self.can_release_input() {
            let request = self.next_request();
            self.send(Request::ReleaseInput { request });
        }
    }

    pub fn request_input(&mut self, selection: &Selection) {
        if self.can_request_input()
            && self
                .current_source()
                .is_some_and(|source| &source.selection == selection)
        {
            let request = self.next_request();
            self.send(Request::EnableInput {
                request,
                selection: selection.clone(),
            });
        }
    }

    pub fn disconnect(&mut self) {
        if let Some(adapter) = self.adapter.as_ref() {
            adapter.updates.lock().unwrap().ending = true;
            self.closing = true;
            self.clear_view();
            self.feedback.clear();
            self.status = Some("Disconnecting…");
        }
    }

    fn clear_view(&mut self) {
        self.current_source_id = None;
        self.sources.clear();
        self.metrics.clear();
        self.clipboard = None;
        self.release_available = false;
        self.request_available = false;
    }

    fn next_request(&mut self) -> u32 {
        self.request_id = self.request_id.wrapping_add(1);
        self.request_id
    }

    fn send(&mut self, request: Request) {
        if let Some(adapter) = self.adapter.as_ref() {
            let mut updates = adapter.updates.lock().unwrap();
            if !updates.accepts(&request) {
                return;
            }
            self.feedback.clear();
            if adapter.commands.try_send(request.clone()).is_ok() {
                updates.pending.push(request);
            } else {
                self.feedback = "The viewer is busy or closing.".into();
            }
        }
    }

    pub fn refresh(&mut self) {
        let (latest, message, stopping, complete, failed) = {
            let Some(adapter) = self.adapter.as_ref() else {
                return;
            };
            let mut updates = adapter.updates.lock().unwrap();
            (
                updates.latest.take(),
                updates.message.take(),
                updates.stopping(),
                updates.complete,
                updates.failed && !updates.ending,
            )
        };
        if stopping {
            self.clear_view();
            self.closing = !complete;
            self.status = Some(if failed {
                "Connection failed"
            } else if complete {
                "Disconnected"
            } else {
                "Disconnecting…"
            });
            if !failed {
                self.feedback.clear();
            } else if let Some(message) = message {
                self.feedback = message;
            }
            if complete {
                self.adapter = None;
                self.clipboard_requested = false;
            }
            return;
        }
        if let Some(snapshot) = latest {
            self.release_available = snapshot.can_release_input();
            self.request_available = snapshot.can_request_input();
            self.status = Some(
                match (
                    snapshot.state.as_str(),
                    snapshot.input_grabbed,
                    snapshot.wayland_input,
                ) {
                    ("viewing" | "waiting_for_presentation", _, _) if failed => "Connection failed",
                    ("connecting", _, _) => "Connecting…",
                    ("waiting_for_presentation", _, _) => "Waiting for the selected source…",
                    ("viewing", _, Some(WaylandInput::Pending)) => {
                        "Waiting for Wayland input authorization…"
                    }
                    ("viewing", _, Some(WaylandInput::Available)) if self.request_available => {
                        "Viewing only · Request input for this source"
                    }
                    ("viewing", _, Some(WaylandInput::Available)) => "Viewing only",
                    ("viewing", _, Some(WaylandInput::Active))
                        if snapshot
                            .wayland_gestures
                            .as_ref()
                            .is_some_and(|gestures| gestures.ready_frame.is_some()) =>
                    {
                        "Wayland gestures active · Ready to drag"
                    }
                    ("viewing", _, Some(WaylandInput::Active))
                        if snapshot.wayland_gestures.is_some() =>
                    {
                        "Wayland gestures active"
                    }
                    ("viewing", _, Some(WaylandInput::Active))
                        if snapshot.wayland_source_control =>
                    {
                        "Wayland input authorized"
                    }
                    ("viewing", _, Some(WaylandInput::Active)) => {
                        "Wayland input authorized · Fixed source"
                    }
                    ("viewing", _, Some(WaylandInput::Releasing)) => "Releasing Wayland input…",
                    ("viewing", _, Some(WaylandInput::Released)) => "Input released · Viewing only",
                    ("viewing", _, Some(WaylandInput::Unavailable)) => {
                        "Wayland input unavailable · Viewing only"
                    }
                    ("viewing", Some(true), None) => {
                        "Input captured · Move out of the image to release"
                    }
                    ("viewing", Some(false), None) => "Click the viewer to take control",
                    ("viewing", None, None) => "Viewing only",
                    ("waiting_to_retry", _, _) => "Waiting to reconnect…",
                    ("closing", _, _) => "Disconnecting…",
                    ("failed", _, _) => "Connection failed",
                    _ => "Disconnected",
                },
            );
            // A retry or closing snapshot can still describe the previous
            // session. Never expose those choices or their frame metrics.
            let live = snapshot.live();
            let source_control = snapshot.source_control();
            // Source control can change without a new catalog or epoch. Cache
            // only the choices this snapshot allows select_source() to use.
            let catalog = snapshot.catalog.filter(|_| live).map(|mut catalog| {
                if !source_control {
                    catalog
                        .entries
                        .retain(|source| source.source_id == catalog.source_id);
                }
                catalog
            });
            format_metrics(&mut self.metrics, snapshot.metrics, catalog.as_ref());
            self.refresh_sources(catalog);
            self.clipboard = if self.clipboard_requested && live {
                snapshot.clipboard
            } else {
                None
            };
        }
        if let Some(message) = message {
            self.feedback = message;
        }
    }

    fn refresh_sources(&mut self, catalog: Option<Catalog>) {
        self.current_source_id = catalog.as_ref().map(|catalog| catalog.source_id);
        let Some(catalog) = catalog.filter(|c| !c.entries.is_empty()) else {
            self.sources.clear();
            return;
        };
        // A source switch alone leaves the allowed choices intact. Use the
        // choices themselves as the cache instead of retaining another list
        // of labels and identifiers alongside the display list.
        if self.sources.len() == catalog.entries.len()
            && self.sources[0].selection.session_id.as_ref() == catalog.session_id
            && self.sources[0].selection.source_epoch.as_ref() == catalog.source_epoch
            && self
                .sources
                .iter()
                .zip(&catalog.entries)
                .all(|(choice, entry)| {
                    choice.selection.source_id == entry.source_id && choice.label == entry.label
                })
        {
            return;
        }

        let session_id = Arc::from(catalog.session_id);
        let source_epoch = Arc::from(catalog.source_epoch);
        self.sources.clear();
        self.sources
            .extend(catalog.entries.into_iter().map(|source| SourceChoice {
                selection: Selection {
                    session_id: Arc::clone(&session_id),
                    source_epoch: Arc::clone(&source_epoch),
                    source_id: source.source_id,
                },
                label: source.label,
            }));
    }
}

fn format_metrics(output: &mut String, metrics: Option<Metrics>, catalog: Option<&Catalog>) {
    use std::fmt::Write as _;

    output.clear();
    let Some((metrics, catalog)) = metrics.zip(catalog) else {
        return;
    };
    let Some(frame) = metrics.last_decoded_frame.filter(|frame| {
        metrics.session_id == catalog.session_id
            && Some(frame.source_epoch) == catalog.source_epoch.parse().ok()
    }) else {
        return;
    };
    let fps = metrics.presented_frames as f64 * 1000.0 / metrics.window_ms.max(1.0);
    let _ = write!(
        output,
        "{} · {}×{} · {:.1} fps\nDecode {} · Display {}\n{}",
        frame.codec,
        frame.encoded_dimensions[0],
        frame.encoded_dimensions[1],
        fps,
        metrics.decode_ms,
        metrics.presentation_completion_ms,
        metrics.last_presentation_path.as_deref().unwrap_or(""),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn argv(options: &ConnectionOptions) -> Vec<String> {
        helper_command(options)
            .get_args()
            .map(|item| item.to_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn managed_reconnect_is_explicit_and_requires_view_only_x11() {
        let mut options = ConnectionOptions {
            address: "127.0.0.1".into(),
            ..ConnectionOptions::default()
        };
        assert!(!argv(&options)
            .iter()
            .any(|arg| arg == "--reconnect-attempts"));
        options.reconnect_automatically = true;
        options.x11_embed = Some(X11EmbedTarget {
            display: ":9".into(),
            parent: NonZeroU32::new(42).unwrap(),
        });
        assert_eq!(options.validate_reconnect(), Ok(()));
        assert_eq!(
            &argv(&options)[5..],
            [
                "--reconnect-attempts",
                "3",
                "--display",
                ":9",
                "--x11-parent-window",
                "42",
                "--",
                "127.0.0.1"
            ]
        );
        for (backend, control, clipboard) in [
            (Viewer::X11, true, false),
            (Viewer::X11, false, true),
            (Viewer::Wayland, false, false),
        ] {
            let mut session = RemoteDesktop::default();
            session.connect(ConnectionOptions {
                backend,
                control,
                clipboard: clipboard.then(|| {
                    ClipboardOptions::new(ClipboardMode::Text, ClipboardDirection::FromHost, 0)
                }),
                x11_embed: None,
                ..options.clone()
            });
            assert!(!session.active());
            assert_eq!(
                session.feedback(),
                "Automatic reconnect requires view-only X11 with clipboard sharing off."
            );
        }
    }

    #[test]
    fn clipboard_cli_is_explicit_and_preserves_the_selected_byte_limit() {
        let mut options = ConnectionOptions {
            address: "127.0.0.1".into(),
            ..ConnectionOptions::default()
        };
        assert_eq!(
            argv(&options),
            [
                "session",
                "--viewer-backend",
                "x11",
                "--scaling",
                "auto",
                "--",
                "127.0.0.1"
            ]
        );
        options.clipboard = Some(
            serde_json::from_value(json!({
                "mode":"all", "direction":"to-host", "fileLimitBytes":"9007199254740993"
            }))
            .unwrap(),
        );
        assert_eq!(
            &argv(&options)[5..],
            [
                "--clipboard",
                "--clipboard-mode",
                "all",
                "--clipboard-direction",
                "to-host",
                "--clipboard-file-limit",
                "9007199254740993",
                "--",
                "127.0.0.1"
            ]
        );
        options.clipboard = Some(ClipboardOptions::new(
            ClipboardMode::TextImages,
            ClipboardDirection::ToHost,
            CLIPBOARD_FILE_LIMIT_BYTES,
        ));
        assert_eq!(
            &argv(&options)[5..],
            [
                "--clipboard",
                "--clipboard-mode",
                "text-images",
                "--clipboard-direction",
                "to-host",
                "--clipboard-file-limit",
                "0",
                "--",
                "127.0.0.1"
            ]
        );
    }

    #[test]
    fn enabling_input_keeps_the_request_input_wire_command() {
        let value = serde_json::to_value(Request::EnableInput {
            request: 42,
            selection: Selection {
                session_id: "0123456789abcdef0123456789abcdef".into(),
                source_epoch: "3".into(),
                source_id: 7,
            },
        })
        .unwrap();
        assert_eq!(
            value,
            json!({"command":"request_input","request":42,
                   "selection":{"session_id":"0123456789abcdef0123456789abcdef",
                                "source_epoch":"3","source_id":7}})
        );
    }

    #[cfg(unix)]
    #[test]
    fn helper_process_receives_request_input_and_shuts_down_on_disconnect() {
        let expected = r#"{"command":"request_input","request":42,"selection":{"session_id":"session","source_epoch":"3","source_id":7}}"#;
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            r#"
IFS= read -r request || exit 10
[ "$request" = "$1" ] || exit 11
printf '%s\n' '{"protocol":1,"event":"command_result","accepted":false,"error":"not_ready"}'
while IFS= read -r request; do :; done
"#,
            "jwm-test-helper",
            expected,
        ]);
        let adapter = Adapter::start(command).unwrap();
        let updates = Arc::clone(&adapter.updates);
        let mut session = RemoteDesktop {
            adapter: Some(adapter),
            ..RemoteDesktop::default()
        };
        session.send(Request::EnableInput {
            request: 42,
            selection: Selection {
                session_id: "session".into(),
                source_epoch: "3".into(),
                source_id: 7,
            },
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            session.refresh();
            if session.feedback() == "Wait for the current source to finish presenting." {
                break;
            }
            assert!(session.active(), "helper exited: {}", session.feedback());
            assert!(Instant::now() < deadline, "helper did not reply");
            std::thread::sleep(Duration::from_millis(10));
        }

        session.disconnect();
        assert!(session.closing());
        let deadline = Instant::now() + Duration::from_secs(5);
        while session.active() {
            session.refresh();
            assert!(Instant::now() < deadline, "helper did not exit on pipe EOF");
            std::thread::sleep(Duration::from_millis(10));
        }
        let update = updates.lock().unwrap();
        assert!(update.ending);
        assert!(update.complete);
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_can_revoke_a_blocked_command_until_its_first_byte() {
        for prefix in [0, 1] {
            let request = Request::ReleaseInput { request: 2 };
            let mut line = serde_json::to_vec(&request).unwrap();
            line.push(b'\n');
            let updates = Mutex::new(Updates {
                pending: vec![request.clone()],
                ..Updates::default()
            });
            let mut unstarted = Some(request);
            let mut output = Vec::new();
            if prefix > 0 {
                let accepted =
                    write_if_current(&updates, &mut unstarted, || output.write(&line[..prefix]));
                assert_eq!(accepted.unwrap(), Some(prefix));
            }
            for kind in [io::ErrorKind::Interrupted, io::ErrorKind::WouldBlock] {
                let blocked = write_if_current(&updates, &mut unstarted, || Err(kind.into()));
                assert_eq!(blocked.unwrap_err().kind(), kind);
            }

            let retired = b"{\"protocol\":1,\"event\":\"snapshot\",\"state\":\"viewing\",\"input_grabbed\":false}\n";
            read_helper(&retired[..], &updates).unwrap();
            updates.lock().unwrap().latest.take(); // the UI already painted it
            let accepted =
                write_if_current(&updates, &mut unstarted, || output.write(&line[prefix..]));
            if prefix == 0 {
                assert_eq!(accepted.unwrap(), None);
                assert!(output.is_empty());
            } else {
                assert_eq!(accepted.unwrap(), Some(line.len() - prefix));
                assert_eq!(output, line);
            }
            assert!(updates.lock().unwrap().pending.is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn helper_backpressure_preserves_complete_command_lines_in_order() {
        let first = Request::SelectSource {
            request: 17,
            selection: Selection {
                session_id: "s".repeat(256 * 1024).into(),
                source_epoch: "3".into(),
                source_id: 7,
            },
        };
        let second = Request::ReleaseInput { request: 18 };
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            r#"
IFS= read -r first || exit 11
[ "${#first}" = "$1" ] || exit 12
case "$first" in
    '{"command":"select_source","request":17,'*'"source_epoch":"3","source_id":7}}') ;;
    *) exit 13 ;;
esac
IFS= read -r second || exit 14
[ "$second" = "$2" ] || exit 15
"#,
            "jwm-test-helper",
            &serde_json::to_vec(&first).unwrap().len().to_string(),
            &serde_json::to_string(&second).unwrap(),
        ]);
        let mut session = RemoteDesktop {
            adapter: Some(Adapter::start(command).unwrap()),
            ..RemoteDesktop::default()
        };
        session.send(first);
        session.send(second);
        let deadline = Instant::now() + Duration::from_secs(8);
        while session.active() {
            session.refresh();
            assert!(
                Instant::now() < deadline,
                "helper did not receive both commands"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(session.feedback(), "");
        assert_eq!(session.status(), "Disconnected");
    }

    #[cfg(unix)]
    #[test]
    fn blocked_helper_stdin_is_cancelled_on_event_eof_or_disconnect() {
        for mode in ["eof", "disconnect"] {
            let mut command = Command::new("/bin/sh");
            command.args([
                "-c",
                r#"
dd bs=1 count=1 of=/dev/null 2>/dev/null || exit 11
if [ "$1" = "eof" ]; then
    exec 1>&-
else
    printf '%s\n' '{"protocol":1,"event":"snapshot","state":"viewing"}'
fi
sleep 1
# A cancelled command must end in EOF before its newline.
if IFS= read -r request; then printf 'late command\n'; exit 12; fi
exit 0
"#,
                "jwm-test-helper",
                mode,
            ]);
            let adapter = Adapter::start(command).unwrap();
            let updates = Arc::clone(&adapter.updates);
            let mut session = RemoteDesktop {
                adapter: Some(adapter),
                ..RemoteDesktop::default()
            };
            // Force backpressure in a single request instead of issuing a
            // stream of small commands until the helper's pipe fills.
            session.send(Request::SelectSource {
                request: 1,
                selection: Selection {
                    session_id: "s".repeat(512 * 1024).into(),
                    source_epoch: "3".into(),
                    source_id: 7,
                },
            });
            let deadline = Instant::now() + Duration::from_secs(8);
            let mut disconnected = false;
            while session.active() {
                session.refresh();
                if mode == "disconnect" && session.status() == "Viewing only" {
                    disconnected = true;
                    session.disconnect();
                }
                assert!(Instant::now() < deadline, "helper stdin was never closed");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(disconnected, mode == "disconnect");
            assert!(!updates.lock().unwrap().failed);
            assert_eq!(session.feedback(), "");
            assert_eq!(session.status(), "Disconnected");
        }
    }

    #[cfg(unix)]
    #[test]
    fn inherited_stdout_does_not_delay_helper_exit_or_replace_final_status() {
        use std::{os::fd::OwnedFd, process::ChildStdout};
        // Keep a second writer in the test process to model a descendant
        // without leaving background processes or racing a sleep deadline.
        let (output, inherited) = io::pipe().unwrap();
        let mut child = Command::new("/bin/sh")
            .args(["-c", r#"
i=0
while [ "$i" -lt 256 ]; do
    printf '%s\n' '{"protocol":1,"event":"snapshot","state":"viewing"}'
    i=$((i+1))
done
printf '%s\n' '{"protocol":1,"event":"snapshot","state":"failed","failure":{"category":"host_unreachable"}}'
exit 7
"#])
            .stdin(Stdio::piped())
            .stdout(inherited.try_clone().unwrap())
            .spawn().unwrap();
        child.stdout = Some(ChildStdout::from(OwnedFd::from(output)));
        let (_commands, receiver) = mpsc::sync_channel(4);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let view = Arc::clone(&updates);
        let (done, completed) = mpsc::channel();
        let controller = std::thread::spawn(move || {
            done.send(supervise_helper(child, receiver, updates))
                .unwrap();
        });
        let result = completed.recv_timeout(Duration::from_secs(5));
        drop(inherited);
        controller.join().unwrap();
        result.expect("waited for an inherited event pipe").unwrap();
        let update = view.lock().unwrap();
        assert!(update.failed && update.events_closed);
        assert_eq!(
            update.message.as_deref(),
            Some("Remote session failed during session: host unreachable.")
        );
    }

    #[cfg(unix)]
    #[test]
    fn event_eof_closes_helper_stdin_and_preserves_exit_status() {
        let viewing = r#"{"protocol":1,"event":"snapshot","state":"viewing"}"#;
        let failed = r#"{"protocol":1,"event":"snapshot","state":"failed","failure":{"category":"host_unreachable"}}"#;
        for (snapshot, code, feedback) in [
            (viewing, "0", ""),
            (
                viewing,
                "7",
                "The jwm-remote helper exited before the session closed.",
            ),
            (
                failed,
                "0",
                "Remote session failed during session: host unreachable.",
            ),
            (
                "{}",
                "7",
                "The installed jwm-remote uses an incompatible session protocol.",
            ),
        ] {
            let mut command = Command::new("/bin/sh");
            command.args([
                "-c",
                r#"
printf '%s\n' '{"protocol":1,"event":"command_result","accepted":false,"error":"not_ready"}' "$1"
exec 1>&-
while IFS= read -r request; do :; done
exit "$2"
"#,
                "jwm-test-helper",
                snapshot,
                code,
            ]);
            let mut session = RemoteDesktop {
                adapter: Some(Adapter::start(command).unwrap()),
                ..RemoteDesktop::default()
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            while session.active() {
                session.refresh();
                assert!(
                    Instant::now() < deadline,
                    "helper still waiting for stdin EOF"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(session.feedback(), feedback);
            assert_eq!(
                session.status(),
                if feedback.is_empty() {
                    "Disconnected"
                } else {
                    "Connection failed"
                }
            );
        }
    }

    fn snapshot(session: &mut RemoteDesktop, updates: &Mutex<Updates>, event: Value) {
        let mut line = serde_json::to_vec(&event).unwrap();
        line.push(b'\n');
        read_helper(&line[..], updates).unwrap();
        session.refresh();
    }

    #[test]
    fn dropping_the_adapter_after_a_panic_still_requests_cancellation() {
        let (commands, _receiver) = mpsc::sync_channel(4);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let adapter = Adapter {
            commands,
            updates: Arc::clone(&updates),
        };
        let _ = std::panic::catch_unwind(|| {
            let _guard = updates.lock().unwrap();
            panic!("simulated UI failure");
        });
        drop(adapter);
        assert!(updates.lock().unwrap_or_else(|e| e.into_inner()).ending);
    }

    #[test]
    fn commands_check_an_unpainted_catalog_and_control_state() {
        let (commands, receiver) = mpsc::sync_channel(4);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let mut session = RemoteDesktop {
            adapter: Some(Adapter {
                commands,
                updates: Arc::clone(&updates),
            }),
            ..RemoteDesktop::default()
        };
        let event = |state: &str, epoch: &str, input: &str, control: bool| {
            json!({
                "protocol":1, "event":"snapshot", "state":state,
                "wayland_input":input,"wayland_source_control":control,
                "catalog":{"session_id":"session","source_epoch":epoch,"source_id":1,
                    "entries":[{"source_id":1,"label":"Current"},{"source_id":2,"label":"Other"}]}
            })
        };
        let initial = event("viewing", "1", "available", true);
        snapshot(&mut session, &updates, initial.clone());
        let current = session.current_source().unwrap().selection.clone();
        let other = session.sources()[1].clone();
        let publish = |event: Value| {
            let line = format!("{event}\n");
            read_helper(line.as_bytes(), &updates).unwrap();
        };
        for stale in [
            event("waiting_to_retry", "1", "available", true),
            event("viewing", "2", "available", true),
            event("viewing", "1", "available", false),
        ] {
            // The worker has already observed this transition but the UI
            // still displays the previous snapshot until its next tick.
            publish(stale);
            session.select_source(&other);
            session.request_input(&current);
            assert!(matches!(
                receiver.try_recv(),
                Err(mpsc::TryRecvError::Empty)
            ));
        }
        // A newer metrics-only snapshot must not block valid commands.
        publish(initial);
        session.select_source(&other);
        session.request_input(&current);
        let selected = receiver.try_recv().unwrap();
        let enabled = receiver.try_recv().unwrap();
        assert!(matches!(selected, Request::SelectSource { .. }));
        assert!(matches!(enabled, Request::EnableInput { .. }));
        session.refresh();
        publish(event("viewing", "1", "available", true));
        let claim = |request| {
            write_if_current(&updates, &mut Some(request), || Ok(1))
                .unwrap()
                .is_some()
        };
        assert!(claim(selected));
        assert!(claim(enabled));
        session.select_source(&other);
        session.request_input(&current);
        // Keep both requests queued until a newer snapshot has reached the UI.
        // Losing the selection is permanent, even if a later retry reuses it.
        snapshot(
            &mut session,
            &updates,
            event("viewing", "2", "available", true),
        );
        snapshot(
            &mut session,
            &updates,
            event("viewing", "1", "active", true),
        );
        session.release_input();
        let claim_next = || claim(receiver.try_recv().unwrap());
        assert!(!claim_next());
        assert!(!claim_next());
        assert!(claim_next());
        publish(event("viewing", "1", "released", true));
        session.release_input();
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
    }

    #[test]
    fn input_controls_require_a_live_snapshot_and_a_known_request_destination() {
        let (commands, _receiver) = mpsc::sync_channel(4);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let mut session = RemoteDesktop {
            adapter: Some(Adapter {
                commands,
                updates: Arc::clone(&updates),
            }),
            ..RemoteDesktop::default()
        };
        let mut event = json!({
            "protocol":1, "event":"snapshot", "state":"viewing",
            "wayland_input":"available", "wayland_source_control":true,
            "catalog":{"session_id":"s","source_epoch":"7","source_id":3,
                "entries":[{"source_id":1,"label":"First"}]}
        });
        snapshot(&mut session, &updates, event.clone());
        assert!(session.current_source().is_none());
        assert!(!session.can_request_input());
        event["catalog"]["source_id"] = json!(1);
        snapshot(&mut session, &updates, event.clone());
        assert!(session.can_request_input());
        event["failure"] = json!({"category":"host_unreachable"});
        event["wayland_input"] = json!("active");
        snapshot(&mut session, &updates, event);
        assert_eq!(session.status(), "Connection failed");
        assert!(session.sources().is_empty());
        assert!(!session.can_release_input());
        assert!(!session.can_request_input());
    }

    #[test]
    fn event_size_limit_includes_the_final_newline_across_short_reads() {
        let prefix = r#"{"protocol":1,"event":"snapshot","state":"viewing","note":""#;
        let mut line = prefix.as_bytes().to_vec();
        line.resize(MAX_EVENT_BYTES as usize - 4, b'x');
        line.extend_from_slice(b"\"}\r\n");
        let updates = Mutex::new(Updates::default());
        read_helper(BufReader::with_capacity(3, &line[..]), &updates).unwrap();
        assert_eq!(
            updates.lock().unwrap().latest.take().unwrap().state,
            "viewing"
        );
        for bad in [&line[..line.len() - 1], &[b" ".as_slice(), &line].concat()] {
            let result = read_helper(BufReader::with_capacity(3, bad), &updates);
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
            assert!(updates.lock().unwrap().latest.is_none());
        }
    }

    #[test]
    fn snapshot_and_result_tags_keep_the_v1_envelope_and_legacy_indices() {
        for (snapshot, result) in [("\"snapshot\"", "\"command_result\""), ("0", "1")] {
            let wire = format!(
                " \t\r{{\"state\":\"viewing\",\"future\":[1,2],\"protocol\":1,\"event\":{snapshot}}}\n\
                 {{\"accepted\":false,\"event\":{result},\"error\":\"not_ready\",\"protocol\":1}}\n"
            );
            let updates = Mutex::new(Updates::default());
            read_helper(BufReader::with_capacity(3, wire.as_bytes()), &updates).unwrap();
            let updates = updates.into_inner().unwrap();
            assert_eq!(updates.latest.unwrap().state, "viewing");
            assert_eq!(
                updates.message.as_deref(),
                Some("Wait for the current source to finish presenting.")
            );
        }
        for line in [
            r#"["command_result",1,false,"not_ready"]"#,
            r#"["snapshot",1,"viewing",null,null,null,null,null,false,null,null]"#,
            r#"{"event":"snapshot","state":"viewing"}"#,
            r#"{"event":"snapshot","protocol":1,"protocol":1,"state":"viewing"}"#,
            r#"{"event":0,"event":0,"protocol":1,"state":"viewing"}"#,
            r#"{"event":0,"protocol":2,"state":"viewing"}"#,
            r#"{"event":"command_result","protocol":2,"accepted":false}"#,
            r#"{"event":1,"protocol":1,"accepted":"false"}"#,
            r#"{"event":2,"protocol":1,"state":"viewing"}"#,
        ] {
            let updates = Mutex::new(Updates::default());
            assert!(
                read_helper(format!("{line}\n").as_bytes(), &updates).is_err(),
                "{line}"
            );
            let updates = updates.into_inner().unwrap();
            assert!(updates.latest.is_none() && updates.message.is_none());
        }
    }

    #[test]
    fn source_switch_keeps_decoded_labels_and_updates_the_current_choice() {
        let (commands, receiver) = mpsc::sync_channel(4);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let mut session = RemoteDesktop {
            adapter: Some(Adapter {
                commands,
                updates: Arc::clone(&updates),
            }),
            ..RemoteDesktop::default()
        };
        let event = |current, label: &str| {
            json!({
                "protocol":1, "event":"snapshot", "state":"viewing",
                "catalog":{"session_id":"viewer","source_epoch":"7","source_id":current,
                    "entries":[{"source_id":1,"label":label},{"source_id":2,"label":"Second"}]}
            })
        };
        let line = format!("{}\n", event(1, "First"));
        read_helper(line.as_bytes(), &updates).unwrap();
        let decoded = {
            let updates = updates.lock().unwrap();
            let catalog = updates.latest.as_ref().unwrap().catalog.as_ref().unwrap();
            catalog.entries[0].label.as_ptr()
        };
        session.refresh();
        assert_eq!(session.sources()[0].label.as_ptr(), decoded);
        let first = session.current_source().unwrap().clone();
        snapshot(&mut session, &updates, event(2, "First"));
        assert_eq!(session.current_source().unwrap().label, "Second");
        assert_eq!(session.sources()[0].label.as_ptr(), decoded);
        assert!(Arc::ptr_eq(
            &first.selection.session_id,
            &session.sources()[0].selection.session_id
        ));

        snapshot(&mut session, &updates, event(2, "Renamed"));
        assert_eq!(session.sources()[0].label, "Renamed");
        session.select_source(&first);
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        snapshot(&mut session, &updates, event(3, "Renamed"));
        assert!(session.current_source().is_none());
    }

    #[test]
    fn choices_share_catalog_ids_and_keep_their_wire_identity_after_refresh() {
        let (commands, receiver) = mpsc::sync_channel(4);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let mut session = RemoteDesktop {
            adapter: Some(Adapter {
                commands,
                updates: Arc::clone(&updates),
            }),
            ..RemoteDesktop::default()
        };
        let event = |epoch: &str| {
            json!({
                "protocol":1,"event":"snapshot","state":"viewing",
                "catalog":{"session_id":"session","source_epoch":epoch,"source_id":1,
                    "entries":[{"source_id":1,"label":"Current"},{"source_id":2,"label":"Other"}]}
            })
        };
        snapshot(&mut session, &updates, event("9007199254740993"));
        let first = &session.sources()[0].selection;
        let other = session.sources()[1].clone();
        assert!(Arc::ptr_eq(&first.session_id, &other.selection.session_id));
        assert!(Arc::ptr_eq(
            &first.source_epoch,
            &other.selection.source_epoch
        ));
        session.select_source(&other);

        snapshot(&mut session, &updates, event("9007199254740994"));
        let wire = json!({"session_id":"session","source_epoch":"9007199254740993","source_id":2});
        assert_eq!(
            serde_json::from_value::<Selection>(wire.clone()).unwrap(),
            other.selection
        );
        assert_eq!(
            serde_json::to_value(receiver.try_recv().unwrap()).unwrap()["selection"],
            wire
        );
        session.select_source(&other);
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
    }

    #[test]
    fn source_choices_follow_wayland_control_even_with_the_same_catalog() {
        let (commands, receiver) = mpsc::sync_channel(4);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let mut session = RemoteDesktop {
            adapter: Some(Adapter {
                commands,
                updates: Arc::clone(&updates),
            }),
            ..RemoteDesktop::default()
        };
        let event = |input: Option<&str>, control| {
            json!({
                "protocol":1, "event":"snapshot", "state":"viewing",
                "wayland_input":input, "wayland_source_control":control,
                "catalog":{"session_id":"session","source_epoch":"7","source_id":2,
                    "entries":[{"source_id":1,"label":"Other"},{"source_id":2,"label":"Current"}]}
            })
        };
        snapshot(&mut session, &updates, event(Some("active"), true));
        assert_eq!(session.sources().len(), 2);
        let other = session.sources()[0].clone();
        let current = session.current_source().unwrap().clone();
        for (input, control) in [(Some("active"), true), (None, false)] {
            snapshot(&mut session, &updates, event(Some("active"), false));
            assert_eq!(session.sources(), std::slice::from_ref(&current));
            session.select_source(&other);
            assert!(matches!(
                receiver.try_recv(),
                Err(mpsc::TryRecvError::Empty)
            ));

            snapshot(&mut session, &updates, event(input, control));
            assert_eq!(session.sources().len(), 2);
            assert_eq!(session.current_source(), Some(&current));
            session.select_source(&other);
            assert!(matches!(
                receiver.try_recv(),
                Ok(Request::SelectSource { selection, .. }) if selection == other.selection
            ));
        }
    }

    #[test]
    fn retry_snapshots_cannot_reactivate_stale_source_choices() {
        let (commands, receiver) = mpsc::sync_channel(4);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let mut session = RemoteDesktop {
            adapter: Some(Adapter {
                commands,
                updates: Arc::clone(&updates),
            }),
            ..RemoteDesktop::default()
        };
        let event = |state: &str, id: &str| {
            json!({
                "protocol":1, "event":"snapshot", "state":state,
                "catalog":{"session_id":id,"source_epoch":"1","source_id":1,
                    "entries":[{"source_id":1,"label":"Current"},{"source_id":2,"label":"Other"}]}
            })
        };
        snapshot(&mut session, &updates, event("viewing", "previous"));
        let stale = session.sources()[1].clone();
        for state in [
            "waiting_to_retry",
            "connecting",
            "closing",
            "failed",
            "unknown",
        ] {
            snapshot(&mut session, &updates, event(state, "previous"));
            session.select_source(&stale);
            assert!(
                matches!(receiver.try_recv(), Err(mpsc::TryRecvError::Empty)),
                "{state}"
            );
            assert!(session.sources().is_empty());
            assert!(session.current_source().is_none());
        }
        snapshot(
            &mut session,
            &updates,
            event("waiting_for_presentation", "next"),
        );
        let other = session.sources()[1].clone();
        snapshot(&mut session, &updates, event("viewing", "next"));
        session.select_source(&stale);
        session.select_source(&other);
        assert!(matches!(
            receiver.try_recv(),
            Ok(Request::SelectSource { selection, .. }) if selection == other.selection
        ));
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
    }

    #[test]
    fn closed_event_stream_disables_commands_before_the_helper_exits() {
        let (commands, receiver) = mpsc::sync_channel(4);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let mut session = RemoteDesktop {
            adapter: Some(Adapter {
                commands,
                updates: Arc::clone(&updates),
            }),
            ..RemoteDesktop::default()
        };
        snapshot(
            &mut session,
            &updates,
            json!({
                "protocol":1, "event":"snapshot", "state":"viewing", "input_grabbed":true,
                "catalog":{"session_id":"session","source_epoch":"1","source_id":1,
                    "entries":[{"source_id":1,"label":"Current"},{"source_id":2,"label":"Other"}]}
            }),
        );
        assert!(session.can_release_input());
        let other = session.sources()[1].clone();
        updates.lock().unwrap().events_closed = true;
        // Input can arrive between reader shutdown and the next UI tick.
        session.release_input();
        session.select_source(&other);
        assert!(matches!(
            receiver.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        session.refresh();
        assert!(session.active() && session.closing());
        assert_eq!(session.status(), "Disconnecting…");
        assert!(session.sources().is_empty());
        assert!(!session.can_release_input());
        assert!(!session.can_request_input());
        updates.lock().unwrap().complete = true;
        session.refresh();
        assert_eq!(session.status(), "Disconnected");
    }

    #[test]
    fn clipboard_snapshot_legacy_effective_progress_and_cleanup() {
        let (commands, _receiver) = mpsc::sync_channel(4);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let mut session = RemoteDesktop {
            adapter: Some(Adapter {
                commands,
                updates: Arc::clone(&updates),
            }),
            clipboard_requested: true,
            ..RemoteDesktop::default()
        };
        snapshot(
            &mut session,
            &updates,
            json!({"protocol":1,"event":"snapshot","state":"viewing"}),
        );
        assert_eq!(session.status(), "Viewing only");
        assert_eq!(session.clipboard(), None);
        assert_eq!(session.clipboard_summary(), "Clipboard status unavailable");
        let current = json!({
            "mode":"all","direction":"from-host","file_limit_bytes":"18446744073709551615",
            "transfer":{"direction":"from-host","kind":"files",
                        "bytes_processed":"9007199254740993","total_bytes":"9007199254741000"}
        });
        let catalog = json!({
            "session_id":"0123456789abcdef0123456789abcdef", "source_epoch":"1", "source_id":1,
            "entries":[{"source_id":1,"label":"Root"}]
        });
        let metrics = json!({
            "session_id":"0123456789abcdef0123456789abcdef", "window_ms":5000,
            "presented_frames":140,
            "last_decoded_frame":{"source_epoch":1,"codec":"JPEG","encoded_dimensions":[800,600]},
            "decode_ms":{"mean":1.0}, "presentation_completion_ms":{"mean":2.0},
            "last_presentation_path":"rgb"
        });
        snapshot(
            &mut session,
            &updates,
            json!({"protocol":1,"event":"snapshot","state":"viewing","clipboard":current,
                   "catalog":catalog,"metrics":metrics}),
        );
        assert_eq!(session.sources().len(), 1);
        assert_eq!(
            session.metrics(),
            "JPEG · 800×600 · 28.0 fps\nDecode 1.0 ms · Display 2.0 ms\nrgb"
        );
        let buffer = session.metrics().as_ptr();
        let mut partial = metrics.clone();
        partial["decode_ms"]["mean"] = Value::Null;
        snapshot(
            &mut session,
            &updates,
            json!({"protocol":1,"event":"snapshot","state":"viewing","clipboard":current,
                   "catalog":catalog,"metrics":partial}),
        );
        assert_eq!(session.metrics().as_ptr(), buffer);
        assert_eq!(
            session.metrics(),
            "JPEG · 800×600 · 28.0 fps\nDecode — · Display 2.0 ms\nrgb"
        );
        partial["last_decoded_frame"]["source_epoch"] = json!(2);
        snapshot(
            &mut session,
            &updates,
            json!({"protocol":1,"event":"snapshot","state":"viewing","clipboard":current,
                   "catalog":catalog,"metrics":partial}),
        );
        assert!(session.metrics().is_empty());
        assert_eq!(serde_json::to_value(session.clipboard()).unwrap(), current);
        assert_eq!(
            session.clipboard_summary(),
            "Clipboard · Text, images and files · From host · File limit 18446744073709551615 bytes\nReceiving files · 9007199254740993 / 9007199254741000 bytes processed"
        );
        snapshot(
            &mut session,
            &updates,
            json!({"protocol":1,"event":"snapshot","state":"waiting_to_retry","clipboard":current,
                   "catalog":catalog,"metrics":metrics}),
        );
        assert!(session.active());
        assert_eq!(session.status(), "Waiting to reconnect…");
        assert!(!session.can_release_input());
        assert!(!session.can_request_input());
        assert!(session.sources().is_empty());
        assert!(session.metrics().is_empty());
        assert_eq!(session.clipboard(), None);
        snapshot(
            &mut session,
            &updates,
            json!({"protocol":1,"event":"snapshot","state":"viewing","clipboard":current,
                   "catalog":catalog,"metrics":metrics}),
        );
        assert!(session.clipboard().is_some());
        assert!(!session.metrics().is_empty());
        session.disconnect();
        assert!(session.sources().is_empty());
        assert!(session.metrics().is_empty());
        assert_eq!(session.clipboard(), None);
        assert!(session.clipboard_summary().is_empty());
        snapshot(
            &mut session,
            &updates,
            json!({"protocol":1,"event":"snapshot","state":"viewing","clipboard":current}),
        );
        assert_eq!(session.clipboard(), None);
        updates.lock().unwrap().complete = true;
        session.refresh();
        assert!(!session.clipboard_requested());
        assert_eq!(session.clipboard(), None);
    }
}
