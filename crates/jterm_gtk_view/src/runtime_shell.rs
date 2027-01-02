use std::{
    cell::OnceCell,
    ffi::{CString, OsString},
    os::fd::{BorrowedFd, RawFd},
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    sync::{Arc, Mutex, MutexGuard, TryLockError, Weak},
    thread::{self, Thread},
    time::{Duration, Instant},
};

use futures_channel::mpsc::{self, Receiver, Sender};
use jterm_engine::{
    colors::TerminalDefaultColors,
    frame_retention::process_frame_budget,
    hyperlink::HyperlinkPolicy,
    retained_bytes::{RetainedBytes, RetainedBytesBudget},
    terminal::{Terminal, WindowUpdates},
};
use jterm_runtime::{exit_status::PtyExit, pty_session::Session, runtime_wake::WakeSink};

use crate::pane::{INITIAL_COLUMNS, INITIAL_ROWS};

use crate::runtime_launch::{
    admit_configured_shell, admit_local_argv, candidate_program, runtime_environment,
    with_jsh_session, RUNTIME_OVERRIDE,
};
use crate::runtime_timing::{RuntimeTiming, Stage};
use crate::viewport::{ViewportFrame, ViewportRequest};

/// Main-context handle for the common runtime's sole PTY and terminal owner.
/// A window can retain it past widget removal while the child is being reaped.
pub struct RuntimeShell {
    state: Arc<Mutex<State>>,
    updates: Arc<Mutex<Update>>,
    live_viewport: Arc<AtomicBool>,
    frontend_waiters: Arc<AtomicUsize>,
    worker: OnceCell<Thread>,
    timing: Option<Arc<RuntimeTiming>>,
    #[cfg(test)]
    pending_stale: std::cell::Cell<u64>,
    observers: Arc<crate::runtime_observer::ObserverHub>,
}

struct State {
    session: Session,
    attachment: Option<crate::attachment::ViewAttachment>,
    closed: bool,
    shutdown: bool,
    write_error_reported: bool,
    view_revision: u64,
    clipboard_revision: u64,
    clipboard_allowed: bool,
    clipboard_mapped: bool,
    viewport_request: Option<ViewportRequest>,
    captured_viewport: Option<CapturedViewport>,
    viewport_budget: Arc<RetainedBytesBudget>,
    viewport_retry_at: Option<Instant>,
    // A new input may authorize one refresh. Repeated inputs cannot
    // accumulate credits or allocate a second queue slot.
    refresh_live_once: bool,
    live_refresh_interval: Duration,
    #[cfg(test)]
    counts: ViewportCounts,
}

#[cfg(test)]
#[derive(Default)]
struct ViewportCounts {
    captures: u64,
    replacements: u64,
    consumed: u64,
}

// Let a short input burst update an outstanding live frame. Once the
// limit is reached only GTK can request more work for this slot.
const MAX_INPUT_REPLACEMENTS: u8 = 2;
const LIVE_REFRESH_INTERVAL: Duration = Duration::from_millis(2);

// GTK budgets half a refresh period for preparation. Allow a quarter
// of that budget for coalescing output on faster monitors. Cap extra
// capture work at one replacement per millisecond on this path. The
// initial response, explicit requests and input hints keep their rules.
fn live_refresh_interval(paint_budget: Option<Duration>) -> Duration {
    paint_budget.map_or(LIVE_REFRESH_INTERVAL, |budget| {
        (budget / 4).clamp(Duration::from_millis(1), LIVE_REFRESH_INTERVAL)
    })
}

#[cfg(test)]
#[test]
fn live_refresh_pacing_is_bounded_at_high_refresh_and_unchanged_at_60hz() {
    use crate::runtime_timing::preparation_budget;
    let interval = |rate| live_refresh_interval(Some(preparation_budget(rate)));
    assert_eq!(live_refresh_interval(None), Duration::from_millis(2));
    assert_eq!(interval(0), Duration::from_millis(2));
    assert_eq!(interval(60_000), Duration::from_millis(2));
    assert_eq!(interval(120_000), Duration::from_nanos(1_041_666));
    assert_eq!(interval(144_000), Duration::from_millis(1));
    assert_eq!(interval(360_000), Duration::from_millis(1));
}

struct CapturedViewport {
    live_replacements: u8,
    refresh_after: Option<Instant>,
    request: ViewportRequest,
    revision: u64,
    frame: Result<(ViewportFrame, RetainedBytes), String>,
}

type ViewportDelivery = (ViewportFrame, bool, RetainedBytes);

#[expect(
    clippy::large_enum_variant,
    reason = "The frame clock consumes this return value immediately. Keep delivery allocation-free."
)]
pub(crate) enum ViewportPoll {
    Busy,
    Pending,
    Ready(ViewportDelivery),
}

const LIVE_VIEWPORT: ViewportRequest = ViewportRequest {
    top: None,
    painted_history: None,
};

pub(crate) struct ClipboardWrite {
    attachment: crate::Attachment,
    revision: u64,
    text: String,
}

#[derive(Default)]
pub(crate) struct Update {
    pub output_changed: bool,
    pub(crate) viewport_ready: bool,
    pub exit_status: Option<PtyExit>,
    pub failure: Option<String>,
    pub stopped: bool,
    pub window: WindowUpdates,
    pub clipboard: Option<ClipboardWrite>,
}

impl Update {
    fn has_activity(&self) -> bool {
        self.output_changed
            || self.viewport_ready
            || self.exit_status.is_some()
            || self.failure.is_some()
            || self.stopped
            || self.window.title.is_some()
            || self.window.bell
            || self.clipboard.is_some()
    }

    fn merge(&mut self, update: Self) {
        self.output_changed |= update.output_changed;
        self.viewport_ready |= update.viewport_ready;
        self.exit_status = update.exit_status.or(self.exit_status);
        if let Some(failure) = update.failure {
            self.failure = Some(failure);
        }
        self.stopped |= update.stopped;
        if let Some(title) = update.window.title {
            self.window.title = Some(title);
        }
        self.window.bell |= update.window.bell;
        if update.clipboard.is_some() {
            self.clipboard = update.clipboard;
        }
    }
}

impl RuntimeShell {
    /// Whether the frontend's resolved, configured shell can use the ordinary
    /// shared pane. Standalone previews use the narrower candidate profile.
    pub fn supports_local_shell(argv: &[String], host_bridge: bool) -> bool {
        admit_configured_shell(argv, host_bridge, None)
    }

    /// Preserve the pane's saved jsh session before the frontend applies a
    /// host bridge that changes the outer executable and its argument list.
    pub fn configured_shell_argv<'a>(
        argv: &'a [String],
        session_id: &str,
    ) -> Option<std::borrow::Cow<'a, [String]>> {
        with_jsh_session(argv, session_id)
    }

    pub fn admits_candidate(argv: &[String], host_bridge: bool) -> bool {
        admit_local_argv(
            argv,
            host_bridge,
            std::env::var_os(RUNTIME_OVERRIDE).as_deref(),
        )
    }

    pub fn spawn_candidate(
        argv: &[String],
        cwd: Option<&str>,
        host_bridge: bool,
        directory_available: fn(&str) -> bool,
        prepare_environment: impl FnOnce() -> Result<Vec<CString>, String>,
    ) -> Result<Option<Rc<Self>>, String> {
        if !Self::admits_candidate(argv, host_bridge) {
            return Ok(None);
        }
        Self::spawn_interactive(argv, cwd, directory_available, prepare_environment).map(Some)
    }

    fn spawn_interactive(
        argv: &[String],
        cwd: Option<&str>,
        directory_available: fn(&str) -> bool,
        prepare_environment: impl FnOnce() -> Result<Vec<CString>, String>,
    ) -> Result<Rc<Self>, String> {
        let cwd = local_directory(cwd, directory_available)?;
        let runtime = Self::spawn_program(argv, &cwd, prepare_environment()?)?;
        runtime.enable_primary_reflow()?;
        Ok(runtime)
    }

    /// Start an ordinary local shell in the shared runtime. Executable lookup
    /// uses the prepared child PATH and directory. Preserve a valid jsh session
    /// identity when the caller supplies one.
    pub fn spawn_configured_shell(
        argv: &[String],
        cwd: Option<&str>,
        session_id: Option<&str>,
        directory_available: fn(&str) -> bool,
        prepare_environment: impl FnOnce() -> Result<Vec<CString>, String>,
    ) -> Result<Rc<Self>, String> {
        let argv = match session_id {
            Some(id) => with_jsh_session(argv, id).ok_or_else(|| {
                "configured jsh session identity is invalid or conflicts with its arguments"
                    .to_owned()
            })?,
            None => std::borrow::Cow::Borrowed(argv),
        };
        Self::spawn_interactive(&argv, cwd, directory_available, prepare_environment)
    }

    /// Open a new ordinary pane with the host's saved or freshly minted jsh id.
    pub fn spawn_session_candidate(
        argv: &[String],
        cwd: Option<&str>,
        session_id: &str,
        host_bridge: bool,
        directory_available: fn(&str) -> bool,
        prepare_environment: impl FnOnce() -> Result<Vec<CString>, String>,
    ) -> Result<Option<Rc<Self>>, String> {
        if !admit_configured_shell(
            argv,
            host_bridge,
            std::env::var_os(RUNTIME_OVERRIDE).as_deref(),
        ) {
            return Ok(None);
        }
        let Some(argv) = with_jsh_session(argv, session_id) else {
            return Ok(None);
        };
        Self::spawn_interactive(&argv, cwd, directory_available, prepare_environment).map(Some)
    }

    /// The image expected at the prompt after any admitted shell bootstrap.
    pub fn candidate_program(argv: &[String]) -> Option<&Path> {
        candidate_program(argv)
    }

    /// Start a host-selected program in a fresh PTY. File and project arguments
    /// are passed verbatim to the executable by the owning application.
    pub fn spawn_program(
        argv: &[String],
        cwd: &Path,
        environment: Vec<CString>,
    ) -> Result<Rc<Self>, String> {
        let argv = argv.iter().map(OsString::from).collect::<Vec<_>>();
        let env = runtime_environment(environment)?;
        let session =
            Session::spawn_command(INITIAL_ROWS, INITIAL_COLUMNS, &argv, Some(cwd), &env)?;
        Ok(Self::new(session))
    }

    pub fn admits_explicit_command(host_bridge: bool) -> bool {
        !host_bridge && std::env::var_os(RUNTIME_OVERRIDE).is_none_or(|value| value == "1")
    }

    /// Open the prepared command with a local GTK viewport. The argument list
    /// is already complete and the directory is the command's lookup base.
    pub fn spawn_explicit_command(
        argv: &[String],
        cwd: Option<&str>,
        host_bridge: bool,
        prepare_environment: impl FnOnce() -> Result<Vec<CString>, String>,
    ) -> Result<Option<Rc<Self>>, String> {
        if !Self::admits_explicit_command(host_bridge) {
            return Ok(None);
        }
        Self::spawn_pane_command(argv, cwd, None, prepare_environment()?).map(Some)
    }

    /// Launch the command approved by the application in its own PTY. An
    /// open directory takes precedence over the path used for pane metadata.
    pub fn spawn_pane_command(
        argv: &[String],
        cwd: Option<&str>,
        pinned_directory: Option<BorrowedFd<'_>>,
        environment: Vec<CString>,
    ) -> Result<Rc<Self>, String> {
        let argv = argv.iter().map(OsString::from).collect::<Vec<_>>();
        let env = runtime_environment(environment)?;
        let mut session = match pinned_directory {
            Some(directory) => {
                Session::spawn_pinned_command(INITIAL_ROWS, INITIAL_COLUMNS, &argv, directory, &env)
            }
            None => Session::spawn_command(
                INITIAL_ROWS,
                INITIAL_COLUMNS,
                &argv,
                cwd.map(Path::new),
                &env,
            ),
        }?;
        session.enable_primary_reflow();
        Ok(Self::new(session))
    }

    /// Open the shared PTY for a host bridge that forwards one directory fd.
    pub fn spawn_forwarded_pane_command(
        argv: &[String],
        directory: BorrowedFd<'_>,
        child_fd: RawFd,
        environment: Vec<CString>,
    ) -> Result<Rc<Self>, String> {
        let argv = argv.iter().map(OsString::from).collect::<Vec<_>>();
        let env = runtime_environment(environment)?;
        let mut session = Session::spawn_command_with_forwarded_fd(
            INITIAL_ROWS,
            INITIAL_COLUMNS,
            &argv,
            directory,
            child_fd,
            &env,
        )?;
        session.enable_primary_reflow();
        Ok(Self::new(session))
    }

    /// Start the frontend's host-approved attachment relay in a local PTY.
    /// The Session Host continues to own the provider or validation process.
    pub fn spawn_hosted_attachment(
        argv: &[String],
        cwd: &Path,
        prepare_environment: impl FnOnce() -> Result<Vec<CString>, String>,
    ) -> Result<Option<Rc<Self>>, String> {
        if std::env::var_os(RUNTIME_OVERRIDE).is_some_and(|value| value != "1") {
            return Ok(None);
        }
        Self::spawn_program(argv, cwd, prepare_environment()?).map(Some)
    }

    pub fn spawn_anvil_bash_candidate(
        argv: &[String],
        cwd: Option<&str>,
        host_bridge: bool,
        directory_available: fn(&str) -> bool,
        startup_script: &[u8],
        prepare_environment: impl FnOnce() -> Result<Vec<CString>, String>,
    ) -> Result<Option<Rc<Self>>, String> {
        let [program] = argv else {
            return Ok(None);
        };
        if host_bridge
            || std::env::var_os(RUNTIME_OVERRIDE).as_deref() != Some(std::ffi::OsStr::new("1"))
            || !matches!(program.as_str(), "/bin/bash" | "/usr/bin/bash")
        {
            return Ok(None);
        }
        Self::spawn_bundled_bash(
            Path::new(program),
            cwd,
            directory_available,
            startup_script,
            prepare_environment,
        )
        .map(Some)
    }

    /// Launch the application's bundled Bash startup script under the shared
    /// runtime, retaining its private shell identity channel.
    pub fn spawn_bundled_bash(
        program: &Path,
        cwd: Option<&str>,
        directory_available: fn(&str) -> bool,
        startup_script: &[u8],
        prepare_environment: impl FnOnce() -> Result<Vec<CString>, String>,
    ) -> Result<Rc<Self>, String> {
        let cwd = local_directory(cwd, directory_available)?
            .canonicalize()
            .map_err(|error| format!("invalid PTY working directory: {error}"))?;
        let env = runtime_environment(prepare_environment()?)?;
        let mut session = Session::spawn_anvil_bash(
            INITIAL_ROWS,
            INITIAL_COLUMNS,
            program,
            startup_script,
            &cwd,
            &env,
        )?;
        session.enable_primary_reflow();
        Ok(Self::new(session))
    }

    fn new(session: Session) -> Rc<Self> {
        let attachment = session
            .terminal()
            .frame()
            .ok()
            .and_then(|frame| u32::try_from(frame.stamp().epoch).ok())
            .map(crate::attachment::ViewAttachment::new);
        Rc::new(Self {
            state: Arc::new(Mutex::new(State {
                session,
                attachment,
                closed: false,
                shutdown: false,
                write_error_reported: false,
                view_revision: 0,
                clipboard_revision: 0,
                clipboard_allowed: false,
                clipboard_mapped: false,
                viewport_request: None,
                captured_viewport: None,
                viewport_budget: Arc::clone(process_frame_budget()),
                viewport_retry_at: None,
                refresh_live_once: false,
                live_refresh_interval: LIVE_REFRESH_INTERVAL,
                #[cfg(test)]
                counts: ViewportCounts::default(),
            })),
            updates: Arc::new(Mutex::new(Update::default())),
            live_viewport: Arc::new(AtomicBool::new(false)),
            frontend_waiters: Arc::new(AtomicUsize::new(0)),
            worker: OnceCell::new(),
            timing: RuntimeTiming::configured(),
            #[cfg(test)]
            pending_stale: std::cell::Cell::new(0),
            observers: Arc::default(),
        })
    }

    /// Identity of the current view; detach preserves its session and actor epoch.
    pub fn view_attachment(&self) -> Result<crate::Attachment, String> {
        self.lock()?
            .attachment
            .as_ref()
            .map(|view| view.ticket())
            .ok_or_else(|| "terminal epoch cannot be represented".into())
    }

    pub fn view_is_attached(&self) -> bool {
        self.lock().ok().is_some_and(|state| {
            state
                .attachment
                .as_ref()
                .is_some_and(|view| view.attached())
        })
    }

    pub(crate) fn switch_view(
        &self,
        expected: &crate::Attachment,
        attach: bool,
    ) -> Result<crate::Attachment, String> {
        let mut state = self.lock()?;
        if state.shutdown || state.closed {
            return Err("terminal session is closed".into());
        }
        let ticket = state
            .attachment
            .as_mut()
            .ok_or("terminal attachment unavailable")?
            .switch(expected, attach)?;
        state.clipboard_allowed = false;
        state.clipboard_revision = state.clipboard_revision.wrapping_add(1);
        state.session.set_remote_clipboard_write(false, |_| false);
        state.refresh_live_once = false;
        state.viewport_request = None;
        state.captured_viewport = None;
        state.viewport_retry_at = None;
        self.live_viewport.store(false, Ordering::Relaxed);
        Ok(ticket)
    }

    /// Host authorization belongs to this exact writable view generation. Refreshing
    /// it always invalidates queued effects and partial OSCs, including same-value refreshes.
    pub fn set_remote_clipboard_write_for(
        &self,
        expected: &crate::Attachment,
        allowed: bool,
        is_visual_spoofing: fn(char) -> bool,
    ) -> Result<(), String> {
        let mut state = self.lock()?;
        if state.closed
            || !state
                .attachment
                .as_ref()
                .is_some_and(|view| view.admits(expected))
        {
            return Err("stale terminal clipboard authorization".into());
        }
        state.clipboard_revision = state
            .clipboard_revision
            .checked_add(1)
            .ok_or("clipboard authorization exhausted")?;
        state.clipboard_allowed = allowed;
        state
            .session
            .set_remote_clipboard_write(allowed, is_visual_spoofing);
        Ok(())
    }

    pub(crate) fn set_clipboard_view_mapped(&self, mapped: bool) {
        if let Ok(mut state) = self.lock() {
            if state.clipboard_mapped != mapped {
                state.clipboard_mapped = mapped;
                state.clipboard_revision = state.clipboard_revision.wrapping_add(1);
                state.session.retire_remote_clipboard_writes();
            }
        }
    }

    pub(crate) fn deliver_remote_clipboard_write(
        &self,
        effect: ClipboardWrite,
        deliver: impl FnOnce(&str),
    ) -> bool {
        let Ok(state) = self.lock() else { return false };
        if state.closed
            || !state.clipboard_allowed
            || !state.clipboard_mapped
            || state.clipboard_revision != effect.revision
            || !state
                .attachment
                .as_ref()
                .is_some_and(|view| view.admits(&effect.attachment))
        {
            return false;
        }
        // This Rc-owned API and host policy changes run on the same UI context.
        // Validation is the delivery linearization point; release the worker mutex
        // before GDK can synchronously emit reentrant clipboard changed callbacks.
        drop(state);
        deliver(&effect.text);
        true
    }

    pub(crate) fn input_for(
        &self,
        expected: &crate::Attachment,
        bytes: Vec<u8>,
    ) -> Result<bool, String> {
        self.input_for_screen(expected, None, bytes)
    }

    pub(crate) fn input_for_screen(
        &self,
        expected: &crate::Attachment,
        alternate: Option<bool>,
        bytes: Vec<u8>,
    ) -> Result<bool, String> {
        let mut state = self.lock()?;
        if !state
            .attachment
            .as_ref()
            .is_some_and(|view| view.admits(expected))
        {
            return Err("stale terminal view attachment".into());
        }
        // Check the actual buffer under the same lock as submit_input.
        // A retained phone frame can outlive a full-screen application.
        if let Some(alternate) = alternate {
            let terminal = state.session.terminal();
            if state.closed || state.shutdown || terminal.publication_held() {
                return Err("terminal screen is unavailable".into());
            }
            if terminal.alternate_screen_active() != alternate {
                return Ok(false);
            }
        }
        self.submit_attached(&mut state, bytes)
    }

    fn submit_attached(&self, state: &mut State, bytes: Vec<u8>) -> Result<bool, String> {
        if bytes.len() > jterm_engine::terminal::MAX_INPUT_BYTES {
            return Err("terminal input byte limit".into());
        }
        if bytes.is_empty() {
            return Ok(false);
        }
        state.session.submit_input(bytes)?;
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
        Ok(true)
    }

    pub fn child_pid(&self) -> Option<i32> {
        self.lock().ok()?.session.child_pid()
    }

    fn attached_for_input(&self, expected: &crate::Attachment) -> Option<MutexGuard<'_, State>> {
        let state = self.lock().ok()?;
        if state.closed
            || state.shutdown
            || !state
                .attachment
                .as_ref()
                .is_some_and(|view| view.admits(expected))
        {
            return None;
        }
        Some(state)
    }

    /// Encode a named key using this pane's negotiated keyboard protocol,
    /// cursor mode and backarrow setting, even while another tab has focus.
    pub fn attached_key_bytes(
        &self,
        expected: &crate::Attachment,
        name: &str,
        shift: bool,
        ctrl: bool,
    ) -> Option<Vec<u8>> {
        self.attached_key_with_base(
            expected,
            name,
            None,
            jterm_engine::input::Modifiers {
                shift,
                ctrl,
                ..Default::default()
            },
        )
    }

    /// Encode a layout-resolved chord using only the admitted pane's modes.
    pub fn attached_key_with_base(
        &self,
        expected: &crate::Attachment,
        name: &str,
        base: Option<char>,
        modifiers: jterm_engine::input::Modifiers,
    ) -> Option<Vec<u8>> {
        self.attached_for_input(expected)?
            .session
            .terminal()
            .encode_key_with_base(name, base, modifiers.shift, modifiers.alt, modifiers.ctrl)
            .ok()
    }

    fn attached_codex(&self, expected: &crate::Attachment) -> Option<MutexGuard<'_, State>> {
        let state = self.attached_for_input(expected)?;
        let t = state.session.terminal();
        if t.publication_held()
            || t.bracketed_paste_framing().is_none()
            || !state.session.foreground_is_codex()
        {
            return None;
        }
        Some(state)
    }

    /// Check the current application and mouse protocol against a retained view.
    pub fn inspect_attached_codex<R>(
        &self,
        expected: &crate::Attachment,
        read: impl FnOnce(&jterm_engine::terminal::Terminal) -> R,
    ) -> Option<R> {
        let state = self.attached_codex(expected)?;
        Some(read(state.session.terminal()))
    }

    /// Revalidate the live grid and encode an action under the same runtime
    /// lock that admits the bytes. A published row may already have moved.
    pub(crate) fn input_for_codex(
        &self,
        expected: &crate::Attachment,
        alternate: bool,
        encode: impl FnOnce(&jterm_engine::terminal::Terminal) -> Option<Vec<u8>>,
    ) -> Result<bool, String> {
        let Some(mut state) = self.attached_codex(expected) else {
            return Ok(false);
        };
        let t = state.session.terminal();
        if t.alternate_screen_active() != alternate {
            return Ok(false);
        }
        let Some(bytes) = encode(t) else {
            return Ok(false);
        };
        self.submit_attached(&mut state, bytes)
    }

    /// Return the framing requested by a foreground Codex instance. A
    /// detached view cannot use this to inspect a replacement child.
    pub fn attached_codex_paste(
        &self,
        expected: &crate::Attachment,
    ) -> Option<jterm_engine::terminal::BracketedPasteFraming> {
        let state = self.attached_for_input(expected)?;
        state
            .session
            .terminal()
            .bracketed_paste_framing()
            .filter(|_| state.session.foreground_is_codex())
    }

    /// Observe a live child while its lifecycle is retained by this session.
    pub fn inspect_child<T>(&self, read: impl FnOnce(i32) -> Option<T>) -> Option<T> {
        let state = self.lock().ok()?;
        let pid = state.session.child_pid()?;
        let value = read(pid)?;
        (state.session.child_pid() == Some(pid)).then_some(value)
    }

    pub(crate) fn foreground_is_inline_codex(&self) -> bool {
        self.state.try_lock().is_ok_and(|state| {
            !state.session.terminal().alternate_screen_active()
                && state.session.foreground_is_codex()
        })
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.lock().ok()?.session.exit_code()
    }

    /// Subscribe without acquiring input, geometry, or lifecycle authority.
    pub fn observe(&self) -> Result<crate::RuntimeObserver, String> {
        if self.worker.get().is_none() {
            return Err("The terminal owner is not attached".into());
        }
        let observer = self.observers.subscribe()?;
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
        Ok(observer)
    }

    /// Read up to 128 retained primary rows ending immediately before the
    /// given physical ordinal. This is independent of the desktop's selected
    /// viewport and does not request, consume or advance a frame delivery.
    /// A stale attachment or evicted boundary returns `Ok(None)`; a busy
    /// owner or synchronized publication can be retried on a later UI turn.
    pub fn observed_history_page(
        &self,
        owner: &crate::Attachment,
        before: u64,
        limit: usize,
    ) -> Result<Option<(u64, jterm_engine::terminal::HistoryPage)>, String> {
        let state = self.state.try_lock().map_err(|_| "terminal owner busy")?;
        if state.closed
            || state.shutdown
            || !state
                .attachment
                .as_ref()
                .is_some_and(|view| view.admits(owner))
        {
            return Ok(None);
        }
        let terminal = state.session.terminal();
        if terminal.publication_held() {
            return Err("terminal publication held".into());
        }
        let extent = terminal.history_extent();
        if before <= extent.start || before > extent.end {
            return Ok(None);
        }
        let page = terminal.history_page((extent.end - before) as usize, limit)?;
        Ok(Some((extent.start, page)))
    }

    pub fn close(&self) {
        if let Ok(mut state) = self.lock() {
            state.shutdown = true;
            state.refresh_live_once = false;
            state.viewport_request = None;
            state.captured_viewport = None;
            state.close();
            if self.observers.active() {
                if let Ok(Some(frame)) = LIVE_VIEWPORT.capture(state.session.terminal(), true) {
                    self.observers
                        .publish(frame, true, state.session.exit_code());
                }
            }
            self.observers.close(state.session.exit_code());
        } else {
            self.observers.close(None);
        }
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
    }

    pub fn ready_to_discard(&self) -> bool {
        self.lock().is_ok_and(|state| {
            (state.closed || state.session.is_drained()) && !state.session.cleanup_pending()
        })
    }

    pub(crate) fn enable_primary_reflow(&self) -> Result<(), String> {
        self.lock()?.session.enable_primary_reflow();
        Ok(())
    }

    pub(crate) fn enable_inline_graphics(&self, cell_pixels: (u16, u16)) -> Result<(), String> {
        let mut state = self.lock()?;
        state
            .session
            .enable_inline_graphics(cell_pixels, jterm_media::decode_kitty_png);
        state.session.enable_sixel(cell_pixels);
        state
            .session
            .enable_inline_media(cell_pixels, jterm_media::decode_extended);
        Ok(())
    }

    pub(crate) fn configure_view(
        &self,
        hyperlinks: HyperlinkPolicy,
        colors: TerminalDefaultColors,
        pixel_mouse: bool,
    ) -> Result<Receiver<()>, String> {
        let mut state = self.lock()?;
        if state.closed || self.worker.get().is_some() {
            return Err("terminal runtime already attached or closed".into());
        }
        state.session.enable_underline_colors();
        state.session.enable_grapheme_clusters();
        state.session.enable_hyperlinks(hyperlinks);
        state.session.enable_window_updates();
        state.session.set_remote_clipboard_write(false, |_| false);
        if pixel_mouse {
            state.session.enable_pixel_mouse();
        }
        state.session.set_color_defaults(colors);
        state.session.enable_native_keyboard_reporting();
        state.session.enable_history_preserving_resize();
        let owner = Arc::downgrade(&self.state);
        let pending = self.updates.clone();
        let live_viewport = self.live_viewport.clone();
        let frontend_waiters = self.frontend_waiters.clone();
        let observers = self.observers.clone();
        let timing = self.timing.clone();
        // A single producer always has one reserved slot. Wakes coalesce while
        // GTK is busy because State owns the actual presentation status.
        let (updates, receiver) = mpsc::channel(0);
        let worker = thread::Builder::new()
            .name("gtk-terminal-runtime".into())
            .spawn(move || {
                drive(
                    owner,
                    pending,
                    updates,
                    live_viewport,
                    frontend_waiters,
                    observers,
                    timing,
                )
            })
            .map_err(|error| format!("terminal worker unavailable: {error}"))?
            .thread()
            .clone();
        self.worker
            .set(worker.clone())
            .map_err(|_| "terminal worker already installed".to_owned())?;
        state
            .session
            .set_output_wake(WakeSink::new(move || worker.unpark()))?;
        Ok(receiver)
    }

    pub(crate) fn timing(&self) -> Option<&RuntimeTiming> {
        self.timing.as_deref()
    }

    pub(crate) fn inspect<T>(&self, read: impl FnOnce(&Terminal) -> T) -> Result<T, String> {
        self.with_frontend_lock(Stage::InspectLockWait, Stage::InspectLockHeld, |state| {
            Ok(read(state.session.terminal()))
        })
    }

    pub(crate) async fn history_search_budget_step(
        &self,
        search: crate::history_search::SearchCursor,
    ) -> crate::history_search::StepResult {
        let owner = Arc::downgrade(&self.state);
        gtk4::gio::spawn_blocking(move || {
            let owner = owner.upgrade().ok_or("terminal pane is closed")?;
            let state = owner
                .lock()
                .map_err(|_| "terminal runtime lost its owner")?;
            if state.shutdown {
                return Err("terminal pane is closed".into());
            }
            search.step(state.session.terminal())
        })
        .await
        .map_err(|_| "terminal history search failed".to_owned())?
    }

    pub(crate) fn input(
        &self,
        encode: impl FnOnce(&Terminal) -> Result<Vec<u8>, String>,
    ) -> Result<bool, String> {
        self.input_with_refresh(encode, false)
    }

    pub(crate) fn input_with_refresh(
        &self,
        encode: impl FnOnce(&Terminal) -> Result<Vec<u8>, String>,
        refresh: bool,
    ) -> Result<bool, String> {
        let submitted =
            self.with_frontend_lock(Stage::InputLockWait, Stage::InputLockHeld, |state| {
                if !state
                    .attachment
                    .as_ref()
                    .is_some_and(|view| view.attached())
                {
                    return Err("terminal view is detached".into());
                }
                let bytes = encode(state.session.terminal())?;
                if bytes.is_empty() {
                    return Ok(false);
                }
                state.session.submit_input(bytes)?;
                state.refresh_live_once = refresh
                    && self.live_viewport.load(Ordering::Relaxed)
                    && !state.closed
                    && state.viewport_request.is_none()
                    && state.viewport_retry_at.is_none()
                    && state.captured_viewport.as_ref().is_none_or(|old| {
                        old.request == LIVE_VIEWPORT
                            && old.frame.is_ok()
                            && old.live_replacements < MAX_INPUT_REPLACEMENTS
                    });
                Ok(true)
            })?;
        // The worker needs the session lock on its first turn after wake.
        if submitted {
            if let Some(worker) = self.worker.get() {
                worker.unpark();
            }
        }
        Ok(submitted)
    }

    pub(crate) fn paste(&self, text: &str) -> Result<bool, String> {
        let mut state = self.lock()?;
        if !state
            .attachment
            .as_ref()
            .is_some_and(|view| view.attached())
        {
            return Err("terminal view is detached".into());
        }
        let accepted = state.session.submit_native_paste(text)?;
        drop(state);
        if accepted {
            if let Some(worker) = self.worker.get() {
                worker.unpark();
            }
        }
        Ok(accepted)
    }

    pub(crate) fn resize(
        &self,
        rows: usize,
        columns: usize,
        pixels: Option<(u16, u16)>,
    ) -> Result<(), String> {
        let mut state = self.lock()?;
        if !state
            .attachment
            .as_ref()
            .is_some_and(|view| view.attached())
        {
            return Err("terminal view is detached".into());
        }
        let pixels = pixels.map(|(width, height)| {
            jterm_engine::native_window_ops::NativeWindowPixels::Viewport {
                width: u32::from(width),
                height: u32::from(height),
            }
        });
        let grid_changed = pixels.is_none()
            || state
                .session
                .terminal()
                .window_geometry()
                .is_none_or(|old| (old.rows, old.columns) != (rows, columns));
        state
            .session
            .resize_with_window_pixels(rows, columns, pixels)?;
        if grid_changed {
            state.view_revision = state.view_revision.wrapping_add(1);
            state.captured_viewport = None;
            state.refresh_live_once = false;
            self.observers.request_refresh();
        }
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
        Ok(())
    }

    pub(crate) fn set_history_row_limit(&self, rows: usize) -> Result<(), String> {
        let mut state = self.lock()?;
        state.session.set_history_row_limit(rows);
        state.view_revision = state.view_revision.wrapping_add(1);
        state.captured_viewport = None;
        state.refresh_live_once = false;
        self.observers.request_refresh();
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
        Ok(())
    }

    pub(crate) fn set_color_defaults(&self, defaults: TerminalDefaultColors) -> Result<(), String> {
        let mut state = self.lock()?;
        state.session.set_color_defaults(defaults);
        state.view_revision = state.view_revision.wrapping_add(1);
        state.captured_viewport = None;
        state.refresh_live_once = false;
        self.observers.request_refresh();
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
        Ok(())
    }

    /// The frame clock never waits for parsing or history decompression. Keep
    /// only the latest request and one immutable, coalesced response.
    pub(crate) fn poll_viewport(&self, request: ViewportRequest) -> Result<ViewportPoll, String> {
        let mut state = match self.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::WouldBlock) => {
                if let Some(timing) = self.timing() {
                    timing.viewport_busy();
                }
                return Ok(ViewportPoll::Busy);
            }
            Err(TryLockError::Poisoned(_)) => return Err("terminal runtime lost its owner".into()),
        };
        if state.shutdown {
            return Ok(ViewportPoll::Pending);
        }
        state.refresh_live_once = false;
        if let Some(captured) = state
            .captured_viewport
            .take()
            .filter(|captured| captured.request == request)
        {
            #[cfg(test)]
            if captured.frame.is_ok() {
                state.counts.consumed += 1;
            }
            let newer_output = captured.revision != state.view_revision;
            if newer_output {
                // Taking the slot cancels any live refresh delay. Wake
                // the worker even if that same request was already queued.
                self.request_viewport(&mut state, request);
            }
            return captured
                .frame
                .map(|(frame, delivery)| ViewportPoll::Ready((frame, newer_output, delivery)));
        }
        self.queue_viewport(&mut state, request, false);
        Ok(ViewportPoll::Pending)
    }

    #[cfg(test)]
    pub(crate) fn viewport_counts(&self) -> (u64, u64, u64) {
        let state = self.lock().unwrap();
        let counts = &state.counts;
        (counts.captures, counts.replacements, counts.consumed)
    }

    #[cfg(test)]
    pub(crate) fn pending_stale_count(&self) -> u64 {
        self.pending_stale.get()
    }

    pub(crate) fn prepare_viewport(
        &self,
        request: ViewportRequest,
        refresh_budget: Option<Duration>,
    ) {
        if let Ok(mut state) = self.state.try_lock() {
            // Only affect future captures: a busy stream cannot postpone
            // the existing deadline when moving between monitors.
            state.live_refresh_interval = live_refresh_interval(refresh_budget);
            self.queue_viewport(&mut state, request, refresh_budget.is_some());
            #[cfg(test)]
            if state.pending_stale_viewport(request) {
                self.pending_stale
                    .set(self.pending_stale.get().saturating_add(1));
            }
        }
    }

    /// A mapped, unselected pane at the live edge can use a snapshot captured
    /// in the same worker turn as its child output. This is a hint; explicit
    /// viewport requests still own resize, scroll and selection transitions.
    pub(crate) fn set_live_viewport(&self, visible: bool) {
        self.live_viewport.store(visible, Ordering::Relaxed);
    }

    fn queue_viewport(&self, state: &mut State, request: ViewportRequest, refresh_stale: bool) {
        if state.shutdown
            || state.viewport_request == Some(request)
            || state.captured_viewport.as_ref().is_some_and(|captured| {
                captured.request == request
                    && (!refresh_stale
                        || request != LIVE_VIEWPORT
                        || captured.revision == state.view_revision)
            })
        {
            return;
        }
        self.request_viewport(state, request);
    }

    fn request_viewport(&self, state: &mut State, request: ViewportRequest) {
        state.viewport_request = Some(request);
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
    }

    pub(crate) fn take_update(&self) -> Result<Update, String> {
        let mut pending = self
            .updates
            .lock()
            .map_err(|_| "terminal runtime lost its notifications")?;
        Ok(std::mem::take(&mut *pending))
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>, String> {
        match self.state.try_lock() {
            Ok(state) => Ok(state),
            Err(TryLockError::Poisoned(_)) => Err("terminal runtime lost its owner".into()),
            Err(TryLockError::WouldBlock) => {
                self.frontend_waiters.fetch_add(1, Ordering::AcqRel);
                let state = self.state.lock();
                self.frontend_waiters.fetch_sub(1, Ordering::Release);
                state.map_err(|_| "terminal runtime lost its owner".into())
            }
        }
    }

    fn with_frontend_lock<T>(
        &self,
        wait_stage: Stage,
        held_stage: Stage,
        action: impl FnOnce(&mut State) -> Result<T, String>,
    ) -> Result<T, String> {
        let Some(timing) = self.timing() else {
            let mut state = self.lock()?;
            return action(&mut state);
        };
        let started = Instant::now();
        let mut state = self.lock()?;
        let acquired = Instant::now();
        let result = action(&mut state);
        let held = acquired.elapsed();
        drop(state);
        timing.observe_frontend_lock(wait_stage, held_stage, acquired - started, held);
        result
    }
}

impl State {
    fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            self.clipboard_allowed = false;
            self.session.set_remote_clipboard_write(false, |_| false);
            self.view_revision = self.view_revision.wrapping_add(1);
            let _ = self.session.close();
        }
    }

    fn poll_session(&mut self) -> (usize, Update) {
        let mut update = Update::default();
        if self.closed {
            return (0, update);
        }
        let read = match self.session.drive() {
            Ok(read) => read,
            Err(error) => {
                update.failure = Some(error);
                update.stopped = true;
                self.close();
                0
            }
        };
        if read != 0 {
            update.output_changed = true;
            self.view_revision = self.view_revision.wrapping_add(1);
        }
        update.window = self.session.take_window_updates();
        if let Some(text) = self.session.take_remote_clipboard_write() {
            if self.clipboard_allowed && self.clipboard_mapped {
                if let Some(view) = self.attachment.as_ref().filter(|view| view.attached()) {
                    update.clipboard = Some(ClipboardWrite {
                        attachment: view.ticket(),
                        revision: self.clipboard_revision,
                        text,
                    });
                }
            }
        }
        if !self.write_error_reported {
            if let Some(error) = self.session.write_error() {
                update.failure.get_or_insert_with(|| error.to_owned());
                self.write_error_reported = true;
            }
        }
        if self.session.is_drained() {
            update.exit_status = self.session.exit_status();
            self.close();
        }
        (read, update)
    }

    #[cfg(test)]
    fn pending_stale_viewport(&self, request: ViewportRequest) -> bool {
        request == LIVE_VIEWPORT
            && !self.closed
            && !self.shutdown
            && self.viewport_request == Some(request)
            && self.viewport_retry_at.is_none()
            && self.captured_viewport.as_ref().is_some_and(|captured| {
                captured.request == request
                    && captured.frame.is_ok()
                    && captured.revision != self.view_revision
            })
    }

    // Only coalesce repeated GTK refreshes of an occupied live slot.
    // The first capture, input hints, scroll requests and a closed
    // session bypass this delay. More output never moves the deadline.
    fn viewport_deadline(&self) -> Option<Instant> {
        if !self.closed && self.viewport_request == Some(LIVE_VIEWPORT) {
            self.viewport_retry_at
                .or_else(|| self.captured_viewport.as_ref()?.refresh_after)
        } else {
            self.viewport_retry_at
        }
    }

    fn capture_viewport(&mut self, prefetch_live: bool, timing: Option<&RuntimeTiming>) -> bool {
        // Input can refresh a successful live capture. Never override an
        // explicit request, retry, held publication, error or closed view.
        let refresh = prefetch_live
            && self.refresh_live_once
            && self.viewport_request.is_none()
            && self.viewport_retry_at.is_none()
            && !self.closed
            && self.captured_viewport.as_ref().is_some_and(|old| {
                old.request == LIVE_VIEWPORT
                    && old.revision != self.view_revision
                    && old.frame.is_ok()
            });
        if refresh || self.viewport_request.is_some() {
            self.refresh_live_once = false;
        }
        let request = self.viewport_request.or_else(|| {
            (prefetch_live && (self.captured_viewport.is_none() || refresh))
                .then_some(LIVE_VIEWPORT)
        });
        let Some(request) = request else {
            return false;
        };
        let now = Instant::now();
        if self.viewport_deadline().is_some_and(|retry| now < retry) {
            return false;
        }
        let frame = match request.capture_for_canvas(self.session.terminal(), self.closed) {
            Ok(Some(frame)) => {
                let Some(delivery) = frame.reserve_delivery(&self.viewport_budget) else {
                    if let Some(timing) = timing {
                        timing.viewport_budget_deferral();
                    }
                    if request == LIVE_VIEWPORT
                        && self
                            .captured_viewport
                            .as_ref()
                            .is_some_and(|captured| captured.request == request)
                    {
                        // Let GTK take the admitted frame under pressure. It
                        // can request a fresh capture once the slot is free.
                        self.viewport_request = None;
                        self.viewport_retry_at = None;
                    } else {
                        // The PTY keeps advancing while this request waits for space.
                        self.viewport_retry_at = Some(Instant::now() + Duration::from_millis(64));
                    }
                    return false;
                };
                Ok((frame, delivery))
            }
            Ok(None) => return false,
            // An optional refresh must not evict an already admitted frame.
            // The ordinary stale poll will request a fresh capture.
            Err(_) if refresh => return false,
            Err(error) => Err(error),
        };
        #[cfg(test)]
        if frame.is_ok() {
            self.counts.captures += 1;
            if self
                .captured_viewport
                .as_ref()
                .is_some_and(|old| old.frame.is_ok())
            {
                self.counts.replacements += 1;
            }
        }
        let live_replacements = self
            .captured_viewport
            .as_ref()
            .filter(|old| {
                request == LIVE_VIEWPORT
                    && old.request == request
                    && old.frame.is_ok()
                    && frame.is_ok()
            })
            .map_or(0, |old| old.live_replacements.saturating_add(1));
        self.captured_viewport = Some(CapturedViewport {
            live_replacements,
            refresh_after: (live_replacements != 0).then_some(now + self.live_refresh_interval),
            request,
            revision: self.view_revision,
            frame,
        });
        self.viewport_request = None;
        self.viewport_retry_at = None;
        true
    }
}

impl Drop for RuntimeShell {
    fn drop(&mut self) {
        self.close();
    }
}

fn drive(
    owner: Weak<Mutex<State>>,
    pending: Arc<Mutex<Update>>,
    mut notifications: Sender<()>,
    live_viewport: Arc<AtomicBool>,
    frontend_waiters: Arc<AtomicUsize>,
    observers: Arc<crate::runtime_observer::ObserverHub>,
    timing: Option<Arc<RuntimeTiming>>,
) {
    struct CloseObservers(Arc<crate::runtime_observer::ObserverHub>);
    impl Drop for CloseObservers {
        fn drop(&mut self) {
            self.0.close(None);
        }
    }
    // A disconnected/poisoned owner must not leave live-looking observers.
    let _close_observers = CloseObservers(observers.clone());
    let mut observer_dirty = false;
    let mut observer_deadline = Instant::now();
    loop {
        let wait_started = timing.as_ref().map(|_| Instant::now());
        let (read, retry_at, update) = {
            let Some(owner) = owner.upgrade() else { return };
            let Ok(mut state) = owner.lock() else { return };
            let acquired = wait_started.map(|_| Instant::now());
            if state.shutdown {
                return;
            }
            let (read, mut update) = state.poll_session();
            let driven = wait_started.map(|_| Instant::now());
            let backlog = wait_started.and_then(|_| state.session.output_backlog());
            let live = live_viewport.load(Ordering::Relaxed);
            if !live {
                state.refresh_live_once = false;
            }
            let prefetch_live =
                live && (update.output_changed || update.exit_status.is_some() || update.stopped);
            // Compare retry deadlines with the start of this attempt.
            // If a live deadline expires during observer work, wake on
            // return instead of adding the 8 ms held-publication retry.
            let retry_base = Instant::now();
            update.viewport_ready = state.capture_viewport(prefetch_live, timing.as_deref());
            let captured = wait_started.map(|_| Instant::now());
            observer_dirty |=
                update.output_changed || update.exit_status.is_some() || update.stopped;
            if observers.active()
                && (observers.requested() || observer_dirty)
                && ((state.closed && !observers.is_closed()) || Instant::now() >= observer_deadline)
            {
                match LIVE_VIEWPORT.capture(state.session.terminal(), state.closed) {
                    Ok(Some(frame)) => {
                        let published =
                            observers.publish(frame, state.closed, state.session.exit_code());
                        observer_dirty = !published;
                        observer_deadline =
                            Instant::now() + Duration::from_millis(if published { 16 } else { 64 });
                    }
                    Ok(None) => observers.request_refresh(),
                    Err(error) => {
                        observers.report_failure(&error);
                        observer_dirty = false;
                    }
                }
            }
            let retry_at = runtime_retry_at(
                retry_base,
                state.session.needs_write_retry(),
                state
                    .viewport_request
                    .map(|_| state.viewport_deadline().unwrap_or(retry_base)),
                (observers.active() && (observer_dirty || observers.requested()))
                    .then_some(observer_deadline),
            );
            let unlocked = wait_started.map(|_| Instant::now());
            drop(state);
            if let (
                Some(timing),
                Some(start),
                Some(acquired),
                Some(driven),
                Some(captured),
                Some(unlocked),
            ) = (&timing, wait_started, acquired, driven, captured, unlocked)
            {
                timing.worker_cycle(start, acquired, driven, captured, unlocked, read);
                if let Some(backlog) = backlog {
                    timing.observe_output_queue(backlog);
                }
            }
            (read, retry_at, update)
        };
        if update.has_activity() {
            let Ok(mut pending) = pending.lock() else {
                return;
            };
            pending.merge(update);
            drop(pending);
            let _ = notifications.try_send(());
        }
        if read != 0 {
            // During continuous output the reader regularly returns here
            // with more bytes ready. Give a queued frontend operation a
            // bounded chance to acquire the state before the next drive.
            if frontend_waiters.load(Ordering::Acquire) != 0 {
                thread::sleep(Duration::from_micros(250));
            } else {
                thread::yield_now();
            }
        } else if let Some(deadline) = retry_at {
            thread::park_timeout(deadline.saturating_duration_since(Instant::now()));
        } else {
            thread::park();
        }
    }
}

fn runtime_retry_at(
    now: Instant,
    write_retry: bool,
    viewport_retry: Option<Instant>,
    observer_retry: Option<Instant>,
) -> Option<Instant> {
    let fallback = now + Duration::from_millis(8);
    // Capture can be held by synchronized output or observer contention.
    // Preserve the bounded retry in those cases without polling future
    // budget/publication deadlines every eight milliseconds.
    [
        write_retry.then_some(fallback),
        viewport_retry,
        observer_retry,
    ]
    .into_iter()
    .flatten()
    .map(|deadline| if deadline <= now { fallback } else { deadline })
    .min()
}

#[cfg(test)]
#[test]
fn runtime_wait_uses_pending_deadlines_and_keeps_write_and_held_capture_retries() {
    let now = Instant::now();
    let short = now + Duration::from_millis(16);
    let budget = now + Duration::from_millis(64);
    let fallback = now + Duration::from_millis(8);
    assert_eq!(runtime_retry_at(now, false, None, None), None);
    let live = now + LIVE_REFRESH_INTERVAL;
    let wake = runtime_retry_at(now, false, Some(live), Some(short)).unwrap();
    assert_eq!(wake, live);
    // An observer finishing after the live deadline leaves no park time.
    assert!(wake
        .saturating_duration_since(live + Duration::from_millis(1))
        .is_zero());
    assert_eq!(
        runtime_retry_at(now, false, Some(budget), None),
        Some(budget)
    );
    assert_eq!(
        runtime_retry_at(now, false, Some(budget), Some(short)),
        Some(short)
    );
    assert_eq!(
        runtime_retry_at(now, true, Some(budget), Some(short)),
        Some(fallback)
    );
    assert_eq!(
        runtime_retry_at(now, false, None, Some(now)),
        Some(fallback)
    );
    assert_eq!(
        runtime_retry_at(now, false, Some(now), None),
        Some(fallback)
    );
}

fn local_directory(cwd: Option<&str>, available: fn(&str) -> bool) -> Result<PathBuf, String> {
    match cwd.filter(|directory| available(directory)) {
        Some(cwd) => Ok(PathBuf::from(cwd)),
        None => std::env::current_dir().map_err(|error| error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attached_keys_use_the_current_protocol_and_reject_detached_views() {
        let args = ["/bin/sh", "-c", r"printf '\033[?1h\033[?67h'; read x"].map(OsString::from);
        let shell = RuntimeShell::new(Session::spawn_command(3, 12, &args, None, &[]).unwrap());
        let ticket = shell.view_attachment().unwrap();
        let up = |owner| shell.attached_key_bytes(owner, "ArrowUp", false, false);
        let select_left = |owner| {
            shell.attached_key_with_base(
                owner,
                "ArrowLeft",
                None,
                jterm_engine::input::Modifiers {
                    shift: true,
                    ..Default::default()
                },
            )
        };
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            shell.lock().unwrap().poll_session();
            if up(&ticket).as_deref() == Some(b"\x1bOA") {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "application cursor mode not observed"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            shell.attached_key_bytes(&ticket, "Backspace", false, false),
            Some(vec![8])
        );
        assert_eq!(
            shell.attached_key_bytes(&ticket, "c", false, true),
            Some(vec![3])
        );
        let detached = shell.switch_view(&ticket, false).unwrap();
        assert!(up(&ticket).is_none());
        assert!(select_left(&ticket).is_none());
        assert!(up(&detached).is_none());
        let replacement = shell.switch_view(&detached, true).unwrap();
        assert!(up(&ticket).is_none());
        assert_eq!(up(&replacement).unwrap(), b"\x1bOA");
        assert_eq!(select_left(&replacement).unwrap(), b"\x1b[1;2D");
        shell.close();
        assert!(up(&replacement).is_none());
    }

    #[test]
    fn delayed_enter_cannot_cross_the_alternate_screen_boundary() {
        let args = [
            "/bin/sh",
            "-c",
            r"printf '\033[?1049h'; read x; printf '\033[?1049l'; read y",
        ]
        .map(OsString::from);
        let shell = RuntimeShell::new(Session::spawn_command(3, 12, &args, None, &[]).unwrap());
        let ticket = shell.view_attachment().unwrap();
        let wait_for = |alternate| {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let mut state = shell.lock().unwrap();
                state.poll_session();
                if state.session.terminal().alternate_screen_active() == alternate {
                    break;
                }
                drop(state);
                assert!(Instant::now() < deadline, "screen change did not arrive");
                thread::sleep(Duration::from_millis(5));
            }
        };
        let enter = |alternate| shell.input_for_screen(&ticket, Some(alternate), vec![b'\r']);
        wait_for(true);
        assert!(!enter(false).unwrap());
        assert!(enter(true).unwrap());
        wait_for(false);
        assert!(!enter(true).unwrap());
        let next = shell.switch_view(&ticket, false).unwrap();
        assert!(enter(false).is_err());
        assert!(shell
            .input_for_screen(&next, Some(false), vec![b'\r'])
            .is_err());
        shell.close();
    }

    #[test]
    fn observed_history_uses_the_captured_end_and_does_not_scroll_the_owner() {
        let args = [
            "/bin/sh",
            "-c",
            r"stty -echo; printf '1\n2\n3\n4\n5\n'; read x; printf '6\n7\n8\n'; read x",
        ]
        .map(OsString::from);
        let shell = RuntimeShell::new(Session::spawn_command(3, 12, &args, None, &[]).unwrap());
        let ticket = shell.view_attachment().unwrap();
        let wait_for = |end| {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let mut state = shell.lock().unwrap();
                state.poll_session();
                let extent = state.session.terminal().history_extent();
                if extent.end >= end {
                    break extent;
                }
                drop(state);
                assert!(Instant::now() < deadline, "PTY output did not arrive");
                thread::sleep(Duration::from_millis(5));
            }
        };
        let extent = wait_for(3);
        let before = extent.end;
        let read = |ticket| shell.observed_history_page(ticket, before, 2);
        let request = ViewportRequest {
            top: Some(crate::viewport::ScrollTarget::FromTail(1)),
            painted_history: None,
        };
        {
            let mut state = shell.lock().unwrap();
            state.viewport_request = Some(request);
            // A busy owner must never block the GTK main loop.
            assert!(read(&ticket).is_err());
        }
        let (oldest, first) = read(&ticket).unwrap().unwrap();
        assert_eq!(oldest, extent.start);
        assert_eq!(first.text, "2\n3");
        assert!(shell.lock().unwrap().viewport_request == Some(request));
        assert!(shell
            .observed_history_page(&ticket, before, usize::MAX)
            .is_err());
        assert!(shell
            .observed_history_page(&ticket, before + 1, 2)
            .unwrap()
            .is_none());
        shell
            .lock()
            .unwrap()
            .session
            .submit_input(vec![b'\r'])
            .unwrap();
        wait_for(before + 3);
        let (_, second) = read(&ticket).unwrap().unwrap();
        assert_eq!(first.text, second.text);
        assert_eq!(second.offset, 3);
        let detached = shell.switch_view(&ticket, false).unwrap();
        assert!(read(&ticket).unwrap().is_none());
        assert!(read(&detached).unwrap().is_none());
        let replacement = shell.switch_view(&detached, true).unwrap();
        assert!(read(&ticket).unwrap().is_none());
        assert!(read(&replacement).unwrap().is_some());
        shell.set_history_row_limit(1).unwrap();
        assert!(read(&replacement).unwrap().is_none());
        shell.close();
    }

    #[test]
    fn osc52_clipboard_effects_reject_peer_stale_policy_detached_and_closed_views() {
        fn owner() -> Rc<RuntimeShell> {
            let args = ["/bin/sh", "-c", "sleep 30"].map(OsString::from);
            RuntimeShell::new(Session::spawn_command(3, 20, &args, None, &[]).unwrap())
        }
        let a = owner();
        let b = owner();
        a.set_clipboard_view_mapped(true);
        let first = a.view_attachment().unwrap();
        assert!(b
            .set_remote_clipboard_write_for(&first, true, |_| false)
            .is_err());
        a.set_remote_clipboard_write_for(&first, true, |_| false)
            .unwrap();
        let effect = || ClipboardWrite {
            attachment: first.clone(),
            revision: 2,
            text: "selected".into(),
        };
        let mut selected = String::new();
        assert!(a.deliver_remote_clipboard_write(effect(), |text| {
            assert!(
                a.state.try_lock().is_ok(),
                "GDK callbacks may reenter the runtime"
            );
            selected = text.into();
        }));
        assert_eq!(selected, "selected");
        a.set_remote_clipboard_write_for(&first, true, |_| false)
            .unwrap();
        assert!(!a.deliver_remote_clipboard_write(effect(), |_| panic!("old policy delivered")));
        let current = ClipboardWrite {
            attachment: first.clone(),
            revision: 3,
            text: "old".into(),
        };
        let detached = a.switch_view(&first, false).unwrap();
        assert!(!a.deliver_remote_clipboard_write(current, |_| panic!("detached write")));
        assert!(a
            .set_remote_clipboard_write_for(&first, true, |_| false)
            .is_err());
        let resumed = a.switch_view(&detached, true).unwrap();
        assert!(!a.lock().unwrap().clipboard_allowed);
        assert!(a
            .set_remote_clipboard_write_for(&first, true, |_| false)
            .is_err());
        a.set_remote_clipboard_write_for(&resumed, true, |_| false)
            .unwrap();
        let hidden = ClipboardWrite {
            attachment: resumed.clone(),
            revision: a.lock().unwrap().clipboard_revision,
            text: "hidden".into(),
        };
        a.set_clipboard_view_mapped(false);
        a.set_clipboard_view_mapped(true);
        assert!(!a.deliver_remote_clipboard_write(hidden, |_| panic!("remapped stale write")));
        let current = ClipboardWrite {
            attachment: resumed,
            revision: a.lock().unwrap().clipboard_revision,
            text: "closed".into(),
        };
        a.close();
        assert!(!a.deliver_remote_clipboard_write(current, |_| panic!("closed write")));
        b.close();
    }

    #[test]
    fn osc52_real_pty_empty_reads_and_opt_in_write_effects_are_independent() {
        for allowed in [false, true] {
            let args = ["/bin/sh", "-c", "stty raw -echo; printf '\\033]52;c;aGk=\\007\\033]52;p;?\\007\\033[5n'; head -c 13 | od -An -tx1; sleep 30"].map(OsString::from);
            let a = RuntimeShell::new(Session::spawn_command(3, 40, &args, None, &[]).unwrap());
            a.set_clipboard_view_mapped(true);
            let ticket = a.view_attachment().unwrap();
            a.set_remote_clipboard_write_for(&ticket, allowed, |_| false)
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut selected = None;
            let mut replied = false;
            while Instant::now() < deadline {
                let (_, update) = a.lock().unwrap().poll_session();
                if let Some(effect) = update.clipboard {
                    assert!(a.deliver_remote_clipboard_write(effect, |text| selected =
                        Some(text.to_owned())));
                }
                replied = a
                    .inspect(|terminal| {
                        terminal
                            .frame()
                            .unwrap()
                            .rows()
                            .iter()
                            .flat_map(|row| row.cells.iter())
                            .map(|cell| cell.character)
                            .collect::<String>()
                            .contains("1b 5d 35 32 3b 63 3b 1b 5c 1b 5b 30 6e")
                    })
                    .unwrap_or(false);
                if replied {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert!(
                replied,
                "literal empty OSC52 and DSR must reach the same child"
            );
            assert_eq!(selected.as_deref(), allowed.then_some("hi"));
            a.close();
        }
    }

    #[test]
    fn updating_pixels_keeps_the_current_grid_snapshot() {
        let owner = RuntimeShell::spawn_pane_command(
            &["/bin/sh".into(), "-c".into(), "read line".into()],
            None,
            None,
            Vec::new(),
        )
        .unwrap();
        owner.resize(12, 40, Some((379, 204))).unwrap();
        let revision = owner.lock().unwrap().view_revision;
        owner.resize(12, 40, Some((758, 408))).unwrap();
        let state = owner.lock().unwrap();
        assert_eq!(state.view_revision, revision);
        let geometry = state.session.terminal().window_geometry().unwrap();
        assert_eq!((geometry.rows, geometry.columns), (12, 40));
        assert_eq!(geometry.text_pixels(), (408, 758));
        drop(state);
        owner.resize(12, 41, Some((778, 408))).unwrap();
        assert_ne!(owner.lock().unwrap().view_revision, revision);
    }

    #[test]
    fn two_detached_views_keep_real_actors_drain_replies_and_reject_stale_input() {
        use std::os::unix::fs::DirBuilderExt;
        let root = std::env::temp_dir().join(format!(
            "gtk-view-attachment-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let program = r#"stty raw -echo
printf '\033[6;12H\033[5n\033[6n'
head -c 11 > "$1/$2.first"
printf 'READY'
while [ ! -f "$1/advance" ]; do sleep .01; done
yes detached | head -c 262144
printf '\r\nDETACHEDTAIL-%s\r\n\033[6;12H\033[5n\033[6n' "$2"
head -c 11 > "$1/$2.detached"
head -c 1 > "$1/$2.input"
printf '\r\nFINALTAIL-%s\r\n' "$2"
exit 17"#;
        let mut owners = Vec::new();
        let mut notices = Vec::new();
        for role in ["A", "B"] {
            let argv = [
                OsString::from("/bin/sh"),
                "-c".into(),
                program.into(),
                "fixture".into(),
                root.as_os_str().to_owned(),
                role.into(),
            ];
            let session = Session::spawn_command(
                INITIAL_ROWS,
                INITIAL_COLUMNS,
                &argv,
                None,
                &[("PATH".into(), "/usr/bin:/bin".into())],
            )
            .unwrap();
            let owner = RuntimeShell::new(session);
            notices.push(
                owner
                    .configure_view(|_, _| false, TerminalDefaultColors::default(), false)
                    .unwrap(),
            );
            owners.push(owner);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        let wait_file = |path: &Path| {
            while std::fs::metadata(path).map_or(true, |m| m.len() != 11) {
                assert!(Instant::now() < deadline, "missing query reply {path:?}");
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(std::fs::read(path).unwrap(), b"\x1b[0n\x1b[6;12R");
        };
        for role in ["A", "B"] {
            wait_file(&root.join(format!("{role}.first")));
        }
        let pids: Vec<_> = owners
            .iter()
            .map(|owner| owner.child_pid().unwrap())
            .collect();
        assert_ne!(pids[0], pids[1]);
        let initial: Vec<_> = owners
            .iter()
            .map(|owner| owner.view_attachment().unwrap())
            .collect();
        assert_ne!(initial[0].session, initial[1].session);
        let detached: Vec<_> = owners
            .iter()
            .zip(&initial)
            .map(|(owner, ticket)| owner.switch_view(ticket, false).unwrap())
            .collect();
        for (owner, ticket) in owners.iter().zip(&initial) {
            assert!(owner.input_for(ticket, b"stale".to_vec()).is_err());
            assert!(owner.input(|_| Ok(b"detached".to_vec())).is_err());
            assert!(owner.paste("detached").is_err());
            assert!(owner.resize(10, 10, None).is_err());
        }
        std::fs::write(root.join("advance"), b"go").unwrap();
        for role in ["A", "B"] {
            wait_file(&root.join(format!("{role}.detached")));
        }
        for (i, owner) in owners.iter().enumerate() {
            assert_eq!(owner.child_pid(), Some(pids[i]));
            let resumed = owner.switch_view(&detached[i], true).unwrap();
            assert_eq!(resumed.session, initial[i].session);
            assert_eq!(resumed.epoch, initial[i].epoch);
            assert!(owner.input_for(&initial[i], b"stale".to_vec()).is_err());
            assert!(owner.input_for(&detached[i], b"stale".to_vec()).is_err());
            assert!(owner
                .input_for(&owners[1 - i].view_attachment().unwrap(), b"peer".to_vec())
                .is_err());
            assert!(owner.input_for(&resumed, b"X".to_vec()).unwrap());
        }
        for (i, owner) in owners.iter().enumerate() {
            loop {
                let update = owner.take_update().unwrap();
                if let Some(status) = update.exit_status {
                    assert_eq!(status.code, 17);
                    break;
                }
                assert!(Instant::now() < deadline, "child did not finish");
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                std::fs::read(root.join(format!("{}.input", ["A", "B"][i]))).unwrap(),
                b"X"
            );
        }
    }

    #[test]
    fn configured_shell_resolves_child_path_and_recovers_an_unavailable_directory() {
        let cwd = std::env::current_dir().unwrap();
        let argv = vec![
            "bash".to_owned(),
            "--noprofile".to_owned(),
            "--norc".to_owned(),
            "-c".to_owned(),
            "test -t 0 && test \"$PWD\" = \"$1\" && test \"$2\" = 'two words' || exit 18; exit 17"
                .to_owned(),
            "configured-fixture".to_owned(),
            cwd.to_str().unwrap().to_owned(),
            "two words".to_owned(),
        ];
        assert!(!RuntimeShell::supports_local_shell(&argv, false));
        let owner = RuntimeShell::spawn_configured_shell(
            &argv,
            Some("/unavailable-restored-directory"),
            None,
            |_| false,
            || Ok(vec![CString::new("PATH=/usr/bin:/bin").unwrap()]),
        )
        .expect("start the configured relative shell in the shared PTY");
        owner
            .configure_view(|_, _| false, TerminalDefaultColors::default(), false)
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut update = Update::default();
        while update.exit_status.is_none() && std::time::Instant::now() < deadline {
            update.merge(owner.take_update().unwrap());
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            update.exit_status,
            Some(PtyExit::from(17)),
            "{:?}",
            update.failure
        );
        assert!(owner.child_pid().is_none());
    }

    #[test]
    fn hosted_attachment_uses_the_prepared_argv_and_local_directory() {
        let program = [
            "/bin/sh",
            "-c",
            "test \"$PWD\" = / && test \"$1\" = '--directory=/host project' && test -t 0 || exit 18; \
             stty raw -echo; printf '\\033[5n'; reply=$(head -c 4); stty sane; \
             test \"$reply\" = \"$(printf '\\033[0n')\" || exit 19; exit 17",
            "bridge-fixture",
            "--directory=/host project",
        ]
        .map(str::to_owned);
        let owner = RuntimeShell::spawn_hosted_attachment(&program, Path::new("/"), || {
            Ok(vec![CString::new("PATH=/usr/bin:/bin").unwrap()])
        })
        .expect("start prepared attachment PTY");
        if std::env::var_os(RUNTIME_OVERRIDE).is_some_and(|value| value != "1") {
            assert!(owner.is_none());
            return;
        }
        let owner = owner.expect("shared hosted attachment");
        owner
            .configure_view(|_, _| false, TerminalDefaultColors::default(), false)
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut update = Update::default();
        while update.exit_status.is_none() && std::time::Instant::now() < deadline {
            update.merge(owner.take_update().unwrap());
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            update.exit_status,
            Some(PtyExit::from(17)),
            "{:?}",
            update.failure
        );
        assert!(owner.child_pid().is_none());
    }

    #[test]
    fn background_runtime_processes_query_then_drains_exit_without_gtk() {
        let program = [
            "/bin/sh",
            "-c",
            "stty raw -echo; printf '\\033[5n'; reply=$(head -c 4); stty sane; \
             test \"$reply\" = \"$(printf '\\033[0n')\" || exit 18; \
             yes active | head -c 524288; printf '\\r\\nFINAL GTK PTY TAIL\\r\\n'; exit 17",
        ]
        .map(OsString::from);
        let env = [
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("TERM".into(), "dumb".into()),
        ];
        let session = Session::spawn_command(INITIAL_ROWS, INITIAL_COLUMNS, &program, None, &env)
            .expect("real PTY");
        let owner = RuntimeShell::new(session);
        owner
            .configure_view(|_, _| false, TerminalDefaultColors::default(), false)
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut update = Update::default();
        while update.exit_status.is_none() && std::time::Instant::now() < deadline {
            update.merge(owner.take_update().unwrap());
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            update.exit_status,
            Some(PtyExit::from(17)),
            "{:?}",
            update.failure
        );
        assert!(update.output_changed);
        let request = ViewportRequest {
            top: None,
            painted_history: None,
        };
        let (viewport, newer_output, _delivery) = loop {
            if let ViewportPoll::Ready(captured) = owner.poll_viewport(request).unwrap() {
                break captured;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "final viewport unavailable"
            );
            thread::sleep(Duration::from_millis(10));
        };
        assert!(!newer_output);
        assert!(viewport.frame.rows().iter().any(|row| {
            row.cells
                .iter()
                .map(|cell| cell.character)
                .collect::<String>()
                .contains("FINAL GTK PTY TAIL")
        }));
    }

    #[test]
    fn full_viewport_budget_defers_paint_but_drains_the_real_pty_reply() {
        let command = "stty raw -echo; printf '\\033[5n'; head -c 4 >/dev/null; printf 'VIEWPORT-AFTER-REPLY'; head -c 1 >/dev/null";
        let arguments = ["/bin/sh", "-c", command].map(OsString::from);
        let env = [("PATH".into(), "/usr/bin:/bin".into())];
        let session = Session::spawn_command(INITIAL_ROWS, INITIAL_COLUMNS, &arguments, None, &env)
            .expect("real PTY");
        let owner = RuntimeShell::new(session);
        let capacity = 1024 * 1024;
        let budget = Arc::new(RetainedBytesBudget::new(capacity));
        let busy = budget.reserve(capacity).unwrap();
        owner.lock().unwrap().viewport_budget = Arc::clone(&budget);
        let pid = owner.child_pid();
        let _notifications = owner
            .configure_view(|_, _| false, TerminalDefaultColors::default(), false)
            .unwrap();
        let has_marker = |frame: &jterm_engine::frame::CellFrame| {
            frame.rows().iter().any(|row| {
                row.cells
                    .iter()
                    .map(|cell| cell.character)
                    .collect::<String>()
                    .contains("VIEWPORT-AFTER-REPLY")
            })
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(!matches!(
                owner.poll_viewport(LIVE_VIEWPORT).unwrap(),
                ViewportPoll::Ready(_)
            ));
            let state = owner.lock().unwrap();
            if state.viewport_retry_at.is_some()
                && has_marker(&state.session.terminal().frame().unwrap())
            {
                break;
            }
            drop(state);
            assert!(
                Instant::now() < deadline,
                "PTY did not receive the reply while paint waited"
            );
            thread::sleep(Duration::from_millis(4));
        }
        drop(busy);
        let (viewport, stale, delivery) = loop {
            if let ViewportPoll::Ready(captured) = owner.poll_viewport(LIVE_VIEWPORT).unwrap() {
                break captured;
            }
            assert!(Instant::now() < deadline, "viewport did not recover");
            thread::sleep(Duration::from_millis(4));
        };
        assert!(!stale && has_marker(&viewport.frame));
        assert_eq!(owner.child_pid(), pid);
        assert_eq!(
            budget.usage().retained_bytes,
            viewport.frame.retained_delivery_bytes()
        );
        drop(viewport);
        drop(delivery);
        assert_eq!(budget.usage().retained_bytes, 0);
        owner.close();
    }

    #[test]
    fn visible_output_prefetch_is_bounded_and_hidden_output_needs_a_request() {
        let arguments = [
            "/bin/sh",
            "-c",
            "stty -echo; printf 'fixture ready\\r\\n'; while IFS= read -r line; do printf 'paint-%s\\r\\n' \"$line\"; done",
        ]
        .map(OsString::from);
        let env = [("PATH".into(), "/usr/bin:/bin".into())];
        let session = Session::spawn_command(INITIAL_ROWS, INITIAL_COLUMNS, &arguments, None, &env)
            .expect("real PTY");
        let owner = RuntimeShell::new(session);
        let budget = Arc::new(RetainedBytesBudget::new(1024 * 1024));
        owner.lock().unwrap().viewport_budget = Arc::clone(&budget);
        let _notifications = owner
            .configure_view(|_, _| false, TerminalDefaultColors::default(), false)
            .unwrap();
        let contains = |frame: &jterm_engine::frame::CellFrame, text: &str| {
            frame.rows().iter().any(|row| {
                row.cells
                    .iter()
                    .map(|cell| cell.character)
                    .collect::<String>()
                    .contains(text)
            })
        };
        let wait_for_marker = |marker: &str| {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                let state = owner.lock().unwrap();
                if contains(&state.session.terminal().frame().unwrap(), marker) {
                    break;
                }
                drop(state);
                assert!(std::time::Instant::now() < deadline, "missing {marker}");
                thread::sleep(Duration::from_millis(4));
            }
        };
        let send = |line: &str| {
            owner
                .input(|_| Ok(format!("{line}\n").into_bytes()))
                .unwrap();
            wait_for_marker(&format!("paint-{line}"));
        };
        let receive = || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let ViewportPoll::Ready(snapshot) = owner.poll_viewport(LIVE_VIEWPORT).unwrap() {
                    break snapshot;
                }
                assert!(std::time::Instant::now() < deadline, "viewport unavailable");
                thread::sleep(Duration::from_millis(4));
            }
        };

        wait_for_marker("fixture ready");
        owner.set_live_viewport(true);
        send("first");
        assert!(owner.lock().unwrap().captured_viewport.is_some());
        send("second");
        {
            let mut state = owner.lock().unwrap();
            owner.queue_viewport(&mut state, LIVE_VIEWPORT, false);
            assert!(state.viewport_request.is_none());
        }
        let (first, stale, delivery) = receive();
        assert!(stale);
        assert!(contains(&first.frame, "paint-first"));
        assert!(!contains(&first.frame, "paint-second"));
        drop(delivery);
        let (second, stale, delivery) = receive();
        assert!(!stale);
        assert!(contains(&second.frame, "paint-second"));
        drop(delivery);

        send("third");
        send("fourth");
        assert!({
            let state = owner.lock().unwrap();
            state.captured_viewport.as_ref().unwrap().revision != state.view_revision
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            owner.prepare_viewport(LIVE_VIEWPORT, Some(Duration::from_millis(8)));
            let state = owner.lock().unwrap();
            if state
                .captured_viewport
                .as_ref()
                .is_some_and(|captured| captured.revision == state.view_revision)
            {
                break;
            }
            drop(state);
            assert!(Instant::now() < deadline, "live viewport did not refresh");
            thread::sleep(Duration::from_millis(4));
        }
        let (refreshed, stale, delivery) = receive();
        assert!(!stale && contains(&refreshed.frame, "paint-fourth"));
        drop(delivery);

        send("fifth");
        send("sixth");
        let blocked = {
            let mut state = owner.lock().unwrap();
            let admitted = state.captured_viewport.as_ref().unwrap().revision;
            assert_ne!(admitted, state.view_revision);
            let usage = budget.usage();
            let blocked = budget
                .reserve(usage.capacity_bytes - usage.retained_bytes)
                .unwrap();
            state.viewport_request = Some(LIVE_VIEWPORT);
            assert!(!state.capture_viewport(false, None));
            assert!(state.viewport_request.is_none() && state.viewport_retry_at.is_none());
            assert_eq!(state.captured_viewport.as_ref().unwrap().revision, admitted);
            blocked
        };
        let (fallback, stale, delivery) = receive();
        assert!(stale && contains(&fallback.frame, "paint-fifth"));
        assert!(!contains(&fallback.frame, "paint-sixth"));
        drop(delivery);
        drop(blocked);
        let (latest, stale, delivery) = receive();
        assert!(!stale && contains(&latest.frame, "paint-sixth"));
        drop(delivery);

        owner.set_live_viewport(false);
        send("hidden");
        assert!(owner.lock().unwrap().captured_viewport.is_none());
        let (explicit, stale, _delivery) = receive();
        assert!(!stale);
        assert!(contains(&explicit.frame, "paint-hidden"));
    }
}

#[cfg(test)]
#[test]
fn single_live_input_allows_only_one_unconsumed_replacement() {
    // No worker thread. Advance the same state transitions explicitly so
    // packet scheduling cannot turn two responses into a single read.
    let args = ["/bin/sh", "-c", "exec sleep 30"].map(OsString::from);
    let shell = RuntimeShell::new(Session::spawn_command(3, 20, &args, None, &[]).unwrap());
    let budget = Arc::new(RetainedBytesBudget::new(1024 * 1024));
    shell.lock().unwrap().viewport_budget = Arc::clone(&budget);
    let send = || shell.input_with_refresh(|_| Ok(vec![b'x']), true).unwrap();
    assert!(send());
    assert!(!shell.lock().unwrap().refresh_live_once, "hidden input");
    shell.set_live_viewport(true);
    assert!(!shell.input_with_refresh(|_| Ok(Vec::new()), true).unwrap());
    assert!(!shell.lock().unwrap().refresh_live_once, "empty input");

    assert!(send());
    {
        let mut state = shell.lock().unwrap();
        state.view_revision += 1;
        assert!(state.capture_viewport(true, None));
        assert!(!state.capture_viewport(true, None), "no new output");
        let retained = budget.usage().retained_bytes;
        state.view_revision += 1;
        assert!(state.capture_viewport(true, None), "second packet");
        assert_eq!(budget.usage().retained_bytes, retained);
        state.view_revision += 1;
        assert!(!state.capture_viewport(true, None), "bounded under load");
        assert_eq!(state.captured_viewport.as_ref().unwrap().revision, 2);
    }
    assert!(matches!(
        shell.poll_viewport(LIVE_VIEWPORT).unwrap(),
        ViewportPoll::Ready((_, true, _))
    ));
    {
        let mut state = shell.lock().unwrap();
        assert!(state.viewport_request == Some(LIVE_VIEWPORT));
        assert!(state.capture_viewport(false, None));
    }
    assert!(matches!(
        shell.poll_viewport(LIVE_VIEWPORT).unwrap(),
        ViewportPoll::Ready((_, false, _))
    ));
    assert_eq!(budget.usage().retained_bytes, 0);

    assert!(send());
    {
        let mut state = shell.lock().unwrap();
        state.view_revision += 1;
        assert!(state.capture_viewport(true, None));
        let original = state.view_revision;
        let usage = budget.usage();
        let blocked = budget
            .reserve(usage.capacity_bytes - usage.retained_bytes)
            .unwrap();
        state.view_revision += 1;
        assert!(!state.capture_viewport(true, None));
        assert_eq!(state.captured_viewport.as_ref().unwrap().revision, original);
        drop(blocked);
        assert!(
            !state.capture_viewport(true, None),
            "do not spin on a rejected refresh"
        );
    }
    assert!(matches!(
        shell.poll_viewport(LIVE_VIEWPORT).unwrap(),
        ViewportPoll::Ready((_, true, _))
    ));
    assert_eq!(budget.usage().retained_bytes, 0);
    shell.close();
}

#[cfg(test)]
#[test]
fn live_replacement_preserves_held_output_and_admitted_delivery() {
    // The child sends one packet at a time. Driving the session manually
    // separates PTY reads without depending on thread or repaint timing.
    let command = r#"stty -echo
        printf 'ready'
        while read -r step; do
            case "$step" in
                hold) printf '\033[?2026hH';;
                release) printf 'R\033[?2026l';;
                *) printf '%s' "$step";;
            esac
        done"#;
    let argv = ["/bin/sh", "-c", command].map(OsString::from);
    let session = Session::spawn_command(
        3,
        40,
        &argv,
        None,
        &[("PATH".into(), "/usr/bin:/bin".into())],
    )
    .unwrap();
    let shell = RuntimeShell::new(session);
    let budget = Arc::new(RetainedBytesBudget::new(1024 * 1024));
    shell.lock().unwrap().viewport_budget = budget.clone();
    let read = || {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let (n, update) = shell.lock().unwrap().poll_session();
            assert!(update.failure.is_none());
            if n != 0 {
                break;
            }
            assert!(Instant::now() < deadline, "waiting for PTY response");
            thread::sleep(Duration::from_millis(1));
        }
    };
    let next_packet = |text: &str| {
        shell
            .lock()
            .unwrap()
            .session
            .submit_input(format!("{text}\n").into_bytes())
            .unwrap();
        read();
    };
    let take = |expected: &str, stale: bool| {
        let ViewportPoll::Ready((viewport, newer, _delivery)) =
            shell.poll_viewport(LIVE_VIEWPORT).unwrap()
        else {
            panic!("missing admitted frame")
        };
        let line: String = viewport.frame.rows()[0]
            .cells
            .iter()
            .map(|c| c.character)
            .collect();
        assert_eq!(line.trim_end(), expected);
        assert_eq!(newer, stale);
    };
    read();
    shell.set_live_viewport(true);
    let begin = || {
        assert!(shell
            .input_with_refresh(|_| Ok(b"A\n".to_vec()), true)
            .unwrap());
        read();
        assert!(shell.lock().unwrap().capture_viewport(true, None));
    };
    begin();
    next_packet("B");
    assert!(shell.lock().unwrap().capture_viewport(true, None));
    take("readyAB", false);

    begin();
    next_packet("hold");
    {
        let mut state = shell.lock().unwrap();
        assert!(state.session.terminal().publication_held());
        assert!(!state.capture_viewport(true, None));
    }
    take("readyABA", true);
    next_packet("release");
    assert!(shell.lock().unwrap().capture_viewport(true, None));
    take("readyABAHR", false);

    begin();
    let usage = budget.usage();
    let full = budget
        .reserve(usage.capacity_bytes - usage.retained_bytes)
        .unwrap();
    next_packet("B");
    assert!(!shell.lock().unwrap().capture_viewport(true, None));
    take("readyABAHRA", true);
    drop(full);
    assert!(shell.lock().unwrap().capture_viewport(false, None));
    take("readyABAHRAB", false);
    assert_eq!(budget.usage().retained_bytes, 0);
    shell.close();
}

#[cfg(test)]
#[test]
fn input_burst_refreshes_the_same_slot_with_a_hard_limit() {
    let args = ["/bin/sh", "-c", "exec sleep 30"].map(OsString::from);
    let shell = RuntimeShell::new(Session::spawn_command(3, 20, &args, None, &[]).unwrap());
    shell.set_live_viewport(true);
    let send = || assert!(shell.input_with_refresh(|_| Ok(vec![b'x']), true).unwrap());
    for _ in 0..2 {
        for key in 0..6 {
            send();
            let mut state = shell.lock().unwrap();
            state.view_revision += 1;
            assert_eq!(state.capture_viewport(true, None), key <= 2);
            if key == 2 {
                assert_eq!(
                    state.captured_viewport.as_ref().unwrap().revision,
                    state.view_revision
                );
            }
        }
        assert!(matches!(
            shell.poll_viewport(LIVE_VIEWPORT).unwrap(),
            ViewportPoll::Ready((_, true, _))
        ));
        send();
        {
            let mut state = shell.lock().unwrap();
            assert!(!state.refresh_live_once, "explicit catch-up has priority");
            assert!(state.capture_viewport(false, None));
        }
        assert!(matches!(
            shell.poll_viewport(LIVE_VIEWPORT).unwrap(),
            ViewportPoll::Ready((_, false, _))
        ));
    }
    assert_eq!(shell.viewport_counts(), (8, 4, 4));
    {
        let mut state = shell.lock().unwrap();
        assert!(state.capture_viewport(true, None));
        state.captured_viewport.as_mut().unwrap().frame = Err("capture failed".into());
    }
    send();
    assert!(!shell.lock().unwrap().refresh_live_once);
    assert!(matches!(shell.poll_viewport(LIVE_VIEWPORT), Err(error) if error == "capture failed"));
    shell.close();
}

#[cfg(test)]
#[test]
fn repeated_live_refreshes_share_a_deadline_until_the_slot_is_taken() {
    let args = ["/bin/sh", "-c", "exec sleep 30"].map(OsString::from);
    let shell = RuntimeShell::new(Session::spawn_command(3, 20, &args, None, &[]).unwrap());
    let queue = |state: &mut State| {
        state.view_revision += 1;
        shell.queue_viewport(state, LIVE_VIEWPORT, true);
    };
    {
        let mut state = shell.lock().unwrap();
        assert!(state.capture_viewport(true, None));
        queue(&mut state);
        assert_eq!(state.viewport_deadline(), None);
        assert!(state.capture_viewport(false, None));
        assert!(state
            .captured_viewport
            .as_ref()
            .unwrap()
            .refresh_after
            .is_some());
        // Move the deadline away from the test itself. No wall-clock
        // sleeps or assumptions about how fast a worker turn runs.
        let later = Instant::now() + Duration::from_secs(60);
        state.captured_viewport.as_mut().unwrap().refresh_after = Some(later);
        for _ in 0..32 {
            queue(&mut state);
            assert!(!state.capture_viewport(true, None));
            assert_eq!(state.viewport_deadline(), Some(later));
        }
        state.captured_viewport.as_mut().unwrap().refresh_after = Some(Instant::now());
        assert!(state.capture_viewport(false, None), "quiet tail");
        assert_eq!(
            state.captured_viewport.as_ref().unwrap().revision,
            state.view_revision
        );
        state.captured_viewport.as_mut().unwrap().refresh_after = Some(later);
        queue(&mut state);
        assert!(!state.capture_viewport(true, None));
    }
    assert!(matches!(
        shell.poll_viewport(LIVE_VIEWPORT).unwrap(),
        ViewportPoll::Ready((_, true, _))
    ));
    {
        let mut state = shell.lock().unwrap();
        assert_eq!(state.viewport_deadline(), None);
        assert!(state.capture_viewport(false, None), "empty slot");
        queue(&mut state);
        assert!(state.capture_viewport(false, None));
        let later = Instant::now() + Duration::from_secs(60);
        state.captured_viewport.as_mut().unwrap().refresh_after = Some(later);
        queue(&mut state);
        let history = ViewportRequest {
            top: Some(jterm_runtime::viewport::ScrollTarget::FromTail(1)),
            ..LIVE_VIEWPORT
        };
        shell.queue_viewport(&mut state, history, false);
        assert_eq!(state.viewport_deadline(), None, "scroll takes priority");
        assert!(state.capture_viewport(false, None));
        assert!(state.captured_viewport.as_ref().unwrap().request == history);

        shell.queue_viewport(&mut state, LIVE_VIEWPORT, false);
        assert!(state.capture_viewport(false, None));
        queue(&mut state);
        assert!(state.capture_viewport(false, None));
        state.captured_viewport.as_mut().unwrap().refresh_after = Some(later);
        queue(&mut state);
        assert_eq!(state.viewport_deadline(), Some(later));
        state.close();
        assert_eq!(state.viewport_deadline(), None, "child exit");
        assert!(state.capture_viewport(false, None));
        assert_eq!(
            state.captured_viewport.as_ref().unwrap().revision,
            state.view_revision
        );
    }
    shell.close();
}
