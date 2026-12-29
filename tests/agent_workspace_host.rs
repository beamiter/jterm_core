#![cfg(target_os = "linux")]
//! Real cross-process tests: the standalone binary owns a real PTY and
//! providers; terminal attachments are separately spawned client processes.
use jterm_core::agent_sessions::{
    AgentSession, SessionBatchAction, SessionCatalog, SessionLibrarySnapshot, SessionProvider,
    SessionStatus,
};
use jterm_core::agent_workspace::controllers::cli_sessions::WorkspaceSessions;
use jterm_core::agent_workspace::*;
use jterm_core::supervised::SupervisedChild;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const HOST: &str = env!("CARGO_BIN_EXE_jterm-sessiond");

#[test]
fn missions_are_shared_revisioned_plans_without_execution() {
    let harness = Harness::new();
    let first = harness.client();
    let second = harness.client();
    let plan = WorkspaceMission::new("Coordinated release", "Verify each declared candidate");
    let WorkspaceReply::Mission {
        mission: saved,
        report,
    } = request(
        &first,
        WorkspaceCommand::SaveMission {
            expected_revision: 0,
            mission: plan.clone(),
        },
    )
    .unwrap()
    else {
        panic!("Mission reply");
    };
    assert_eq!(saved.revision, 1);
    assert!(report.is_none());
    assert!(request(
        &second,
        WorkspaceCommand::SaveMission {
            expected_revision: 0,
            mission: plan,
        }
    )
    .is_err());
    let WorkspaceReply::Mission { mission, .. } = request(
        &second,
        WorkspaceCommand::ReadMission {
            id: saved.id.clone(),
        },
    )
    .unwrap() else {
        panic!("shared Mission");
    };
    assert_eq!(mission, saved);
    let WorkspaceReply::Mission {
        report: Some(report),
        ..
    } = request(&second, WorkspaceCommand::InspectMission { id: saved.id }).unwrap()
    else {
        panic!("inspected Mission");
    };
    assert_eq!(report.state, WorkspaceMissionState::Draft);
    let WorkspaceReply::Catalog { rows } = request(&first, WorkspaceCommand::Refresh).unwrap()
    else {
        panic!("catalog");
    };
    assert!(
        rows.is_empty(),
        "Mission reads must not create or start a task"
    );
    assert!(
        !harness.trace.exists(),
        "Mission inspection launched a provider"
    );
}

fn host_executable() -> PathBuf {
    // A root-owned checkout may be inaccessible to the unprivileged UID used
    // to exercise automatic-helper trust policy. Test runners may copy this
    // exact built helper to an accessible fixture directory.
    std::env::var_os("JTERM_TEST_HOST_EXECUTABLE")
        .map(PathBuf::from)
        .unwrap_or_else(|| HOST.into())
}

struct Harness {
    root: PathBuf,
    state: PathBuf,
    host: Child,
    session: AgentSession,
    trace: PathBuf,
}
impl Harness {
    fn new() -> Self {
        Self::with_host(host_executable())
    }

    fn with_host(executable: PathBuf) -> Self {
        let root = std::env::temp_dir().join(format!("jw-{}", uuid::Uuid::new_v4().simple()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let state = root.join("state");
        let bin = root.join("bin");
        let profile = root.join("profile space/.codex");
        let cwd = root.join("project space");
        for dir in [&bin, &cwd, &profile.join("sessions/2026/11/01")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let id = uuid::Uuid::new_v4().to_string();
        let source = profile
            .join("sessions/2026/11/01")
            .join(format!("{id}.jsonl"));
        std::fs::write(&source, b"{}\n").unwrap();
        let fake = bin.join("codex");
        std::fs::write(&fake,b"#!/bin/sh\ntrap 'exit 0' TERM\nsh -c 'trap \"\" TERM; while :; do sleep 1; done' &\ntool=$!\nprintf 'boot %s %s\\n' \"$$\" \"$tool\" >> \"$JTERM_TEST_TRACE\"\nprintf 'HOME=%s CWD=%s\\n' \"$CODEX_HOME\" \"$PWD\"\nprintf 'READY %s\\n' \"$$\"\nwhile IFS= read -r line; do printf 'REPLY:%s\\n' \"$line\"; done\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
        let trace = root.join("trace");
        let path = format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let host = Command::new(executable)
            .arg("--jterm-session-host")
            .env("JTERM_WORKSPACE_STATE_DIR", &state)
            .env("JTERM_TEST_TRACE", &trace)
            .env("PATH", path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(File::create(root.join("host-errors")).unwrap()))
            .spawn()
            .unwrap();
        let session = AgentSession {
            provider: SessionProvider::Codex,
            id,
            title: "Persistent test".into(),
            cwd,
            updated_at_ms: 0,
            status: SessionStatus::Unknown,
            preview: String::new(),
            branch: None,
            source,
            archived: false,
        };
        let h = Self {
            root,
            state,
            host,
            session,
            trace,
        };
        let client = h.client();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let result = request(&client, WorkspaceCommand::Refresh);
            if result.is_ok() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "host did not start: {:?}, {}",
                result,
                std::fs::read_to_string(h.root.join("host-errors")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        h
    }
    fn client(&self) -> WorkspaceClient {
        WorkspaceClient::for_state_dir(&self.state)
    }
    fn other_profile(&self, title: &str) -> AgentSession {
        let first = &self.session;
        let second_source = self
            .root
            .join("other-profile/.codex/sessions/2026/11/01")
            .join(first.source.file_name().unwrap());
        std::fs::create_dir_all(second_source.parent().unwrap()).unwrap();
        std::fs::copy(&first.source, &second_source).unwrap();
        AgentSession {
            source: second_source,
            title: title.into(),
            ..first.clone()
        }
    }
    fn attach(&self) -> Terminal {
        self.attach_session(&self.session)
    }
    fn attach_session(&self, session: &AgentSession) -> Terminal {
        let launch = managed_launch(session).unwrap();
        let mut command = Command::new(host_executable());
        command
            .args(launch.args)
            .current_dir(launch.cwd)
            .env("JTERM_WORKSPACE_STATE_DIR", &self.state);
        Terminal::spawn(command)
    }
    fn reattach(&self, epoch: &str) -> Terminal {
        let mut command = Command::new(host_executable());
        command
            .args(["--jterm-reattach", epoch])
            .env("JTERM_WORKSPACE_STATE_DIR", &self.state);
        Terminal::spawn(command)
    }
    fn live_sessions(&self) -> Vec<LiveTerminalSession> {
        let result = Command::new(host_executable())
            .arg("--jterm-live-sessions")
            .env("JTERM_WORKSPACE_STATE_DIR", &self.state)
            .output()
            .unwrap();
        assert!(result.status.success(), "{:?}", result.stderr);
        serde_json::from_slice(&result.stdout).unwrap()
    }
    fn detached_pair(&self) -> Vec<LiveTerminalSession> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let sessions = self.live_sessions();
            if sessions.len() == 2
                && sessions
                    .iter()
                    .all(|row| row.state == RuntimeState::Running)
            {
                break sessions;
            }
            assert!(Instant::now() < deadline, "both terminals must detach");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn native_device(&self) -> Command {
        // The optional runner may transport these exact commands over a
        // separate authenticated SSH connection to the owning OS account.
        if let Some(runner) = std::env::var_os("JTERM_TEST_NATIVE_DEVICE") {
            let mut command = Command::new(runner);
            command.arg(host_executable()).arg(&self.state);
            command
        } else {
            let mut command = Command::new(host_executable());
            command.env("JTERM_WORKSPACE_STATE_DIR", &self.state);
            command
        }
    }
    fn runtime(&self) -> RuntimeSnapshot {
        self.runtime_for(&session_id(&self.session).unwrap())
    }
    fn runtime_for(&self, id: &ConversationId) -> RuntimeSnapshot {
        match request(&self.client(), WorkspaceCommand::Runtime { id: id.clone() }).unwrap() {
            WorkspaceReply::Runtime { snapshot } => snapshot,
            _ => panic!("expected runtime"),
        }
    }
}
impl Drop for Harness {
    fn drop(&mut self) {
        if let Ok(trace) = std::fs::read_to_string(&self.trace) {
            for line in trace.lines() {
                if let Some(pid) = line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|s| s.parse::<i32>().ok())
                {
                    // Test providers use a unique fixture path; never signal a PID
                    // after it no longer identifies that fixture process.
                    if let Ok(args) = std::fs::read(format!("/proc/{pid}/cmdline")) {
                        if String::from_utf8_lossy(&args)
                            .contains(self.root.to_string_lossy().as_ref())
                        {
                            unsafe {
                                libc::kill(-pid, libc::SIGKILL);
                            }
                        }
                    }
                }
            }
        }
        let _ = self.host.kill();
        let _ = self.host.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

struct Terminal {
    master: File,
    child: SupervisedChild,
    output: Vec<u8>,
}
impl Terminal {
    fn spawn(command: Command) -> Self {
        Self::spawn_at_size(command, 100, 30)
    }
    fn spawn_at_size(mut command: Command, cols: u16, rows: u16) -> Self {
        let mut master = -1;
        let mut slave = -1;
        let size = libc::winsize {
            ws_col: cols,
            ws_row: rows,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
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
        let master = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { File::from_raw_fd(slave) };
        for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
            unsafe {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
        }
        command
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave));
        let child = SupervisedChild::spawn_pty_session(&mut command).unwrap();
        unsafe {
            libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK);
        }
        Self {
            master,
            child,
            output: Vec::new(),
        }
    }
    fn wait_for(&mut self, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut bytes = [0; 8192];
        loop {
            match self.master.read(&mut bytes) {
                Ok(n) if n > 0 => self.output.extend_from_slice(&bytes[..n]),
                _ => {}
            }
            if String::from_utf8_lossy(&self.output).contains(text) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "did not see {text:?} in {:?}",
                String::from_utf8_lossy(&self.output)
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn input(&mut self, bytes: &[u8]) {
        self.master.write_all(bytes).unwrap();
    }
    fn wait_exit(&mut self) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !self.child.root_has_exited().unwrap() {
            assert!(Instant::now() < deadline, "attachment did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
        self.child
            .reap_after_group_kill()
            .unwrap()
            .code()
            .unwrap_or(-1)
    }
}

fn request(client: &WorkspaceClient, command: WorkspaceCommand) -> Result<WorkspaceReply, String> {
    let id = client.send(command)?;
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        for event in client.poll() {
            let WorkspaceEvent::Reply { request_id, result } = event;
            if request_id == id {
                return result;
            }
        }
        if Instant::now() > deadline {
            return Err("request timeout".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn process_live(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| {
            s.rsplit_once(')')
                .map(|(_, rest)| !rest.trim_start().starts_with('Z'))
        })
        .unwrap_or(false)
}

#[test]
fn workspace_cli_controller_keeps_duplicate_provider_ids_source_qualified() {
    let harness = Harness::new();
    let first = &harness.session;
    let second = harness.other_profile("Same provider ID in a second profile");
    let catalog = SessionCatalog {
        sessions: vec![first.clone(), second.clone()],
        ..SessionCatalog::default()
    };
    let legacy = SessionLibrarySnapshot::default();
    let mut controller = WorkspaceSessions::with_client(harness.client());
    let wait_for_sync = |controller: &mut WorkspaceSessions,
                         ready: &dyn Fn(&WorkspaceSessions) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            controller.sync(&catalog, &legacy);
            if ready(controller) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "CLI controller did not converge: {:?}",
                controller.notice
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };

    wait_for_sync(&mut controller, &|controller| {
        controller.row(first).is_some() && controller.row(&second).is_some()
    });
    let first_id = controller.row(first).unwrap().id.clone();
    let second_id = controller.row(&second).unwrap().id.clone();
    assert_ne!(first_id, second_id);

    controller
        .set_details(first, "First profile alias", "reviewed, reviewed")
        .unwrap();
    assert_eq!(
        controller
            .apply_batch(std::slice::from_ref(first), &SessionBatchAction::Pin(true))
            .unwrap(),
        1
    );
    wait_for_sync(&mut controller, &|controller| {
        controller.title(first) == "First profile alias" && controller.pinned(first)
    });
    assert_eq!(controller.row(first).unwrap().tags, ["reviewed"]);
    assert_eq!(controller.title(&second), second.title);
    assert!(!controller.pinned(&second));
    assert!(
        !controller
            .projection(&catalog, &legacy)
            .facts(first.provider, &first.id)
            .pinned
    );
    assert!(controller.delete(second_id, first.clone()).is_err());
    assert!(first.source.is_file() && second.source.is_file());
    assert!(!harness.trace.exists(), "catalog edits started a provider");
}

#[test]
fn cli_deletion_checks_identity_and_refuses_a_running_runtime() {
    let h = Harness::new();
    let client = h.client();
    let row = WorkspaceRow::from_agent(&h.session).unwrap();
    let delete = |id| WorkspaceCommand::DeleteCliSession {
        id,
        session: Box::new(h.session.clone()),
    };
    request(
        &client,
        WorkspaceCommand::IndexSessions {
            sessions: vec![row.clone()],
        },
    )
    .unwrap();
    assert!(request(&client, delete(ConversationId("different source".into()))).is_err());
    let mut terminal = h.attach();
    terminal.wait_for("READY");
    assert!(request(&client, delete(row.id.clone()))
        .unwrap_err()
        .contains("running CLI session"));
    request(&client, WorkspaceCommand::Stop { id: row.id.clone() }).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    while h.runtime().state.is_live() {
        assert!(Instant::now() < deadline, "runtime did not stop");
        std::thread::sleep(Duration::from_millis(20));
    }
    terminal.wait_exit();
    assert!(matches!(
        request(&client, delete(row.id)).unwrap(),
        WorkspaceReply::Ack
    ));
    let mut stale = h.attach();
    stale.wait_for("deleted from Agent Workspace");
    assert_ne!(stale.wait_exit(), 0);
    assert_eq!(std::fs::read(&h.session.source).unwrap(), b"{}\n");
}

#[test]
#[ignore = "requires four built Linux frontends in JTERM_TEST_FRONTENDS"]
fn four_frontends_transfer_one_live_terminal_without_restarting_it() {
    transfer_between_frontends(
        ["anvil", "forge", "ember", "frost"],
        [[0, 1, 2, 3], [1, 0, 3, 2], [2, 0, 1, 3], [3, 1, 0, 2]],
        None,
    );
}

#[test]
#[ignore = "requires five built Linux frontends in JTERM_TEST_FRONTENDS"]
fn five_frontends_transfer_one_live_terminal_without_restarting_it() {
    transfer_between_five_frontends(None);
}

#[test]
#[ignore = "requires five Linux frontends with --filter in JTERM_TEST_FRONTENDS"]
fn five_frontends_filter_and_transfer_one_live_terminal_without_restarting_it() {
    transfer_between_five_frontends(Some("coDeX persistent"));
}

const FRONTENDS: [&str; 5] = ["anvil", "forge", "ember", "frost", "aether"];

fn transfer_between_five_frontends(filter: Option<&str>) {
    // Steps of +1, +2, -2 and -1 around the ring exercise every directed
    // pair. One more traversal lets the fifth binary also own the host.
    transfer_between_frontends(
        FRONTENDS,
        [
            [0, 1, 2, 3, 4],
            [1, 3, 0, 2, 4],
            [2, 0, 3, 1, 4],
            [3, 2, 1, 0, 4],
            [4, 0, 2, 3, 1],
        ],
        filter,
    );
}

fn frontend_directory<const N: usize>(frontends: [&str; N]) -> PathBuf {
    let bin = PathBuf::from(std::env::var_os("JTERM_TEST_FRONTENDS").unwrap())
        .canonicalize()
        .unwrap();
    let executables = frontends.map(|name| bin.join(name).canonicalize().unwrap());
    assert_eq!(
        executables
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        N
    );

    bin
}

fn transfer_between_frontends<const N: usize>(
    frontends: [&str; N],
    routes: [[usize; N]; N],
    filter: Option<&str>,
) {
    let bin = frontend_directory(frontends);
    let mut handoffs = std::collections::HashSet::new();
    for (host, order) in routes.into_iter().enumerate() {
        assert_eq!(order[0], host);
        assert_eq!(
            order
                .into_iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            N
        );
        let apps = order.map(|index| frontends[index]);
        let h = Harness::with_host(bin.join(apps[0]));
        let command = |name: &str| {
            let mut cmd = Command::new(bin.join(name));
            cmd.env("JTERM_WORKSPACE_STATE_DIR", &h.state);
            cmd
        };
        let launch = managed_launch(&h.session).unwrap();
        let mut start = command(apps[0]);
        start.args(launch.args).current_dir(launch.cwd);
        let mut writer = Terminal::spawn(start);
        writer.wait_for("READY");
        let original = h.runtime();
        let resume = |name: &str| {
            let mut cmd = command(name);
            cmd.args(["--jterm-reattach", &original.epoch]);
            Terminal::spawn(cmd)
        };
        for (index, app) in apps.iter().enumerate() {
            let marker = format!("REPLY:written-by-{app}");
            writer.input(format!("written-by-{app}\n").as_bytes());
            writer.wait_for(&marker);
            let next = apps[(index + 1) % apps.len()];
            let mut duplicate = resume(next);
            duplicate.wait_for("attached to another terminal");
            assert_ne!(duplicate.wait_exit(), 0);
            writer.input(&[0x1d]);
            assert_eq!(writer.wait_exit(), 0);
            let deadline = Instant::now() + Duration::from_secs(5);
            while h.runtime().state == RuntimeState::Attached {
                assert!(Instant::now() < deadline, "{app} did not detach");
                std::thread::sleep(Duration::from_millis(10));
            }
            let listed = command(next).arg("--jterm-live-sessions").output().unwrap();
            assert!(listed.status.success(), "{next}: {:?}", listed.stderr);
            let live: Vec<LiveTerminalSession> = serde_json::from_slice(&listed.stdout).unwrap();
            assert_eq!(live.len(), 1);
            assert_eq!(live[0].epoch, original.epoch);
            assert_eq!(live[0].id, original.id);
            assert_eq!(live[0].state, RuntimeState::Running);
            // In the unfiltered route the last hop returns to the host
            // by picker. The filtered route uses a picker at every hop.
            writer = if filter.is_some() || (N == 5 && index + 1 == N) {
                let options = filter.map(|text| ["--filter", text]);
                let table = command(next)
                    .args(["--jterm-live-sessions", "--table"])
                    .args(options.into_iter().flatten())
                    .output()
                    .unwrap();
                assert!(table.status.success(), "{next}: {:?}", table.stderr);
                let text = String::from_utf8(table.stdout).unwrap();
                assert!(text.contains(&original.epoch) && text.contains("detached"));
                let mut cmd = command(next);
                cmd.args(["--jterm-reattach", "--pick"])
                    .args(options.into_iter().flatten());
                let mut menu = Terminal::spawn(cmd);
                menu.wait_for("Choose a terminal");
                menu.input(b"1\r");
                menu
            } else {
                resume(next)
            };
            writer.wait_for(&marker);
            assert_eq!(h.runtime().pid, original.pid);
            handoffs.insert((*app, next));
        }
        assert_eq!(
            std::fs::read_to_string(&h.trace).unwrap().lines().count(),
            1
        );
        request(&h.client(), WorkspaceCommand::Stop { id: original.id }).unwrap();
        writer.wait_exit();
        let deadline = Instant::now() + Duration::from_secs(8);
        while h.runtime().state.is_live() {
            assert!(Instant::now() < deadline, "runtime did not stop");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(h.runtime().state, RuntimeState::Exited);
        assert!(!process_live(original.pid));
    }
    assert_eq!(handoffs.len(), frontends.len() * (frontends.len() - 1));
}

#[test]
fn live_picker_transfers_the_reviewed_runtime_and_discards_menu_typeahead() {
    let h = Harness::new();
    let command = |args: &[&str]| {
        let mut cmd = Command::new(host_executable());
        cmd.args(args).env("JTERM_WORKSPACE_STATE_DIR", &h.state);
        cmd
    };
    let table = || {
        let listed = command(&["--jterm-live-sessions", "--table"])
            .output()
            .unwrap();
        assert!(listed.status.success(), "{:?}", listed.stderr);
        String::from_utf8(listed.stdout).unwrap()
    };
    let pick = || Terminal::spawn(command(&["--jterm-reattach", "--pick"]));
    assert!(table().contains("No live Workspace terminals"));
    let mut first = h.attach();
    first.wait_for("READY");
    let original = h.runtime();
    let listed = table();
    assert!(listed.contains(&original.epoch));
    assert!(listed.contains(&h.session.title));
    assert!(listed.contains("attached"));
    let mut busy = pick();
    busy.wait_for("No detached Workspace terminals");
    assert_ne!(busy.wait_exit(), 0);
    first.input(b"visible before handoff\n");
    first.wait_for("REPLY:visible before handoff");
    first.input(&[0x1d]);
    assert_eq!(first.wait_exit(), 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.runtime().state == RuntimeState::Attached {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(table().contains("detached"));

    for cancel in [b"q".as_slice(), b"\x03", b"\x1b", b"\r"] {
        let mut menu = pick();
        menu.wait_for("Choose a terminal");
        menu.input(cancel);
        assert_eq!(menu.wait_exit(), 0);
        assert_eq!(h.runtime().state, RuntimeState::Running);
    }
    // A replacement with the same matching title must not be chosen by
    // running the filter again after the user presses Enter.
    let mut stale = Terminal::spawn(command(&[
        "--jterm-reattach",
        "--pick",
        "--filter",
        "persistent",
    ]));
    stale.wait_for("Choose a terminal");
    let mut concurrent = pick();
    concurrent.wait_for("Choose a terminal");
    let mut menu = pick();
    menu.wait_for("Choose a terminal");
    menu.wait_for(&h.session.title);
    menu.wait_for(&original.epoch[..8]);
    menu.input(b"9\r");
    menu.wait_for("Invalid selection");
    assert_eq!(h.runtime().state, RuntimeState::Running);
    menu.input(b"2\x7f1\rmenu-input-must-not-arrive\r");
    menu.wait_for("REPLY:visible before handoff");
    concurrent.input(b"1\r");
    concurrent.wait_for("attached to another terminal");
    assert_ne!(concurrent.wait_exit(), 0);
    menu.input(b"continued\n");
    menu.wait_for("REPLY:continued");
    assert!(!String::from_utf8_lossy(&menu.output).contains("menu-input-must-not-arrive"));
    assert_eq!(h.runtime().pid, original.pid);
    assert_eq!(h.runtime().epoch, original.epoch);
    assert_eq!(
        std::fs::read_to_string(&h.trace).unwrap().lines().count(),
        1
    );
    request(
        &h.client(),
        WorkspaceCommand::Stop {
            id: original.id.clone(),
        },
    )
    .unwrap();
    menu.wait_exit();
    let deadline = Instant::now() + Duration::from_secs(8);
    while h.runtime().state.is_live() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    // A replacement session with the same title and conversation cannot
    // inherit an open menu's choice. Its runtime has a different epoch.
    let mut replacement = h.attach();
    replacement.wait_for("READY");
    let next = h.runtime();
    assert_eq!(next.id, original.id);
    assert_ne!(next.epoch, original.epoch);
    replacement.input(&[0x1d]);
    assert_eq!(replacement.wait_exit(), 0);
    stale.input(b"1\r");
    stale.wait_for("No live provider terminal matches this runtime epoch");
    assert_ne!(stale.wait_exit(), 0);
    assert_eq!(h.runtime().epoch, next.epoch);
    request(&h.client(), WorkspaceCommand::Stop { id: next.id }).unwrap();
}

#[test]
fn two_open_pickers_keep_duplicate_titles_on_distinct_live_processes() {
    pick_detached_pair(&[host_executable(), host_executable()]);
}

#[test]
#[ignore = "requires five Linux frontends with paged pickers in JTERM_TEST_FRONTENDS"]
fn five_frontends_keep_both_paged_terminals_on_their_original_processes() {
    let bin = frontend_directory(FRONTENDS);
    pick_detached_pair(&FRONTENDS.map(|app| bin.join(app)));
}

fn pick_detached_pair(frontends: &[PathBuf]) {
    let h = Harness::with_host(frontends[0].clone());
    let other = h.other_profile(&h.session.title);
    for session in [&h.session, &other] {
        let mut writer = h.attach_session(session);
        writer.wait_for("READY");
        writer.input(&[0x1d]);
        assert_eq!(writer.wait_exit(), 0);
    }
    let rows = h.detached_pair();
    assert_eq!(rows[0].title, rows[1].title);
    assert_ne!(rows[0].id, rows[1].id);
    let originals: Vec<_> = rows.iter().map(|row| h.runtime_for(&row.id)).collect();
    assert_ne!(originals[0].pid, originals[1].pid);
    let mut replies = originals
        .iter()
        .map(|r| format!("READY {}", r.pid))
        .collect::<Vec<_>>();
    for (hop, app) in frontends.iter().enumerate() {
        let open = || {
            let mut command = Command::new(app);
            command
                .args(["--jterm-reattach", "--pick", "--filter", "codex persistent"])
                .env("JTERM_WORKSPACE_STATE_DIR", &h.state);
            let mut menu = Terminal::spawn_at_size(command, 38, 3);
            menu.wait_for("> ");
            assert!(
                String::from_utf8_lossy(&menu.output).contains("1-1/2"),
                "{app:?}"
            );
            menu
        };
        // Open both menus before attaching either writer. The other menu
        // must not renumber the remaining session after the first claim.
        let mut menus = [open(), open()];
        for (slot, (menu, original)) in menus.iter_mut().zip(&originals).enumerate() {
            if slot == 1 {
                menu.input(b"n");
                menu.wait_for("2-2/2");
            }
            menu.wait_for(&original.epoch[..8]);
            menu.input(format!("{}\r", slot + 1).as_bytes());
            menu.wait_for(&replies[slot]);
            let current = h.runtime_for(&original.id);
            assert_eq!(current.state, RuntimeState::Attached);
            assert_eq!(current.pid, original.pid);
            assert_eq!(current.process_start, original.process_start);
            assert_eq!(current.epoch, original.epoch);
        }
        for (slot, menu) in menus.iter_mut().enumerate() {
            let marker = format!("pair-{hop}-{slot}");
            replies[slot] = format!("REPLY:{marker}");
            menu.input(format!("{marker}\n").as_bytes());
        }
        for (slot, menu) in menus.iter_mut().enumerate() {
            menu.wait_for(&replies[slot]);
            assert!(!String::from_utf8_lossy(&menu.output).contains(&replies[1 - slot]));
            menu.input(&[0x1d]);
            assert_eq!(menu.wait_exit(), 0);
        }
        let detached = h.detached_pair();
        for (row, original) in detached.iter().zip(&originals) {
            assert_eq!(row.id, original.id);
            assert_eq!(row.epoch, original.epoch);
        }
    }
    assert_eq!(
        std::fs::read_to_string(&h.trace).unwrap().lines().count(),
        2
    );
    for original in &originals {
        request(
            &h.client(),
            WorkspaceCommand::Stop {
                id: original.id.clone(),
            },
        )
        .unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    for original in &originals {
        while h.runtime_for(&original.id).state.is_live() {
            assert!(Instant::now() < deadline, "runtime did not stop");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!process_live(original.pid));
    }
}

#[test]
fn small_picker_keeps_numbers_stable_and_only_accepts_the_visible_page() {
    let h = Harness::new();
    let other = h.other_profile("第二个项目 ÜBER 这是一个超过一行的长标题");
    for session in [&h.session, &other] {
        let mut writer = h.attach_session(session);
        writer.wait_for("READY");
        writer.input(&[0x1d]);
        assert_eq!(writer.wait_exit(), 0);
    }
    let detached = h.detached_pair();
    let mut command = Command::new(host_executable());
    command
        .args(["--jterm-reattach", "--pick", "--filter", "codex"])
        .env("JTERM_WORKSPACE_STATE_DIR", &h.state);
    let mut menu = Terminal::spawn_at_size(command, 36, 3);
    menu.wait_for("> ");
    let first = &detached[0].epoch[..8];
    let last = &detached[1].epoch[..8];
    let visible = String::from_utf8_lossy(&menu.output);
    assert!(
        visible.contains(first) && !visible.contains(last),
        "{visible}"
    );
    assert!(visible.contains("1-1/2") && visible.contains("n/p"));
    assert!(visible
        .lines()
        .all(|s| unicode_width::UnicodeWidthStr::width(s) <= 36));
    menu.input(b"2\r");
    menu.wait_for("Invalid selection");
    assert!(h
        .live_sessions()
        .iter()
        .all(|row| row.state == RuntimeState::Running));
    menu.input(b"n");
    menu.wait_for(last);
    menu.output.clear();
    menu.input(b"p");
    menu.wait_for(first);
    menu.output.clear();
    menu.input(b"n");
    menu.wait_for(last);
    menu.input(b"2\rdo-not-forward\r");
    menu.wait_for("READY");
    menu.input(b"paged\n");
    menu.wait_for("REPLY:paged");
    assert!(!String::from_utf8_lossy(&menu.output).contains("do-not-forward"));
    let now = h.live_sessions();
    assert!(now
        .iter()
        .any(|row| row.epoch == detached[1].epoch && row.state == RuntimeState::Attached));
    assert!(now
        .iter()
        .any(|row| row.epoch == detached[0].epoch && row.state == RuntimeState::Running));
    menu.input(&[0x1d]);
    assert_eq!(menu.wait_exit(), 0);
}

#[test]
fn filtered_picker_numbers_only_the_matching_profile_without_selecting_it_automatically() {
    let h = Harness::new();
    let other = h.other_profile("第二个项目 Über");
    let command = |args: &[&str]| {
        let mut cmd = Command::new(host_executable());
        cmd.args(args).env("JTERM_WORKSPACE_STATE_DIR", &h.state);
        cmd
    };
    for session in [&h.session, &other] {
        let mut writer = h.attach_session(session);
        writer.wait_for("READY");
        writer.input(b"transcript-only-marker\n");
        writer.wait_for("REPLY:transcript-only-marker");
        writer.input(&[0x1d]);
        assert_eq!(writer.wait_exit(), 0);
    }
    let sessions = h.detached_pair();
    let other_id = session_id(&other).unwrap();
    let selected = sessions.iter().find(|row| row.id == other_id).unwrap();
    let query = "CODEX 项目 ÜBER";
    let json = command(&["--jterm-live-sessions", "--filter", query])
        .output()
        .unwrap();
    assert!(json.status.success());
    let rows: Vec<LiveTerminalSession> = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, other_id);
    assert_eq!(rows[0].epoch, selected.epoch);
    let table = command(&[
        "--jterm-live-sessions",
        "--filter",
        &selected.epoch[..8],
        "--table",
    ])
    .output()
    .unwrap();
    assert!(table.status.success());
    let output = String::from_utf8(table.stdout).unwrap();
    assert!(output.contains(&selected.epoch) && output.contains(&other.title));
    assert!(!output.contains(&h.session.title));
    let missing = "transcript-only-marker";
    let empty = command(&["--jterm-live-sessions", "--filter", missing])
        .output()
        .unwrap();
    assert!(empty.status.success());
    assert_eq!(empty.stdout, b"[]\n");
    let message = command(&["--jterm-live-sessions", "--table", "--filter", missing])
        .output()
        .unwrap();
    assert!(message.status.success());
    assert_eq!(
        message.stdout,
        b"No live Workspace terminals match the filter.\n"
    );
    let mut unmatched = Terminal::spawn(command(&[
        "--jterm-reattach",
        "--pick",
        "--filter",
        missing,
    ]));
    unmatched.wait_for("No detached Workspace terminals match");
    assert_ne!(unmatched.wait_exit(), 0);
    let mut menu = Terminal::spawn(command(&["--jterm-reattach", "--pick", "--filter", query]));
    menu.wait_for("Choose a terminal");
    let prompt = String::from_utf8_lossy(&menu.output);
    assert!(prompt.contains(&other.title));
    assert!(!prompt.contains(&h.session.title));
    menu.input(b"2\r");
    menu.wait_for("Invalid selection");
    assert!(h
        .live_sessions()
        .iter()
        .all(|row| row.state == RuntimeState::Running));
    menu.input(b"1\r");
    menu.wait_for("REPLY:transcript-only-marker");
    menu.input(b"filtered-choice\n");
    menu.wait_for("REPLY:filtered-choice");
    assert!(h.live_sessions().iter().any(|row| row.id == other_id
        && row.epoch == selected.epoch
        && row.state == RuntimeState::Attached));
    assert_eq!(h.runtime().state, RuntimeState::Running);
    assert_eq!(
        std::fs::read_to_string(&h.trace).unwrap().lines().count(),
        2
    );
    for row in sessions {
        request(&h.client(), WorkspaceCommand::Stop { id: row.id }).unwrap();
    }
    menu.wait_exit();
}

#[test]
fn live_picker_and_table_do_not_create_state_or_accept_ambiguous_arguments() {
    let h = Harness::new();
    let absent = h.root.join("missing");
    for (args, code) in [
        (vec!["--jterm-live-sessions", "--table"], 1),
        (vec!["--jterm-live-sessions", "--table", "extra"], 2),
        (vec!["--jterm-live-sessions", "--pick"], 2),
        (vec!["--jterm-live-sessions", "--filter", "x"], 1),
        (vec!["--jterm-live-sessions", "--filter"], 2),
        (vec!["--jterm-live-sessions", "--filter", "--table"], 2),
        (vec!["--jterm-live-sessions", "--table", "--table"], 2),
        (
            vec!["--jterm-live-sessions", "--filter", "x", "--filter", "y"],
            2,
        ),
        (vec!["--jterm-live-sessions", "--filter", "  "], 2),
        (vec!["--jterm-reattach", "--pick", "--table"], 2),
        (vec!["--jterm-reattach", "--pick", "--filter", ""], 2),
        (
            vec![
                "--jterm-reattach",
                "5bcc3c68-2097-46ec-90e4-c33bd8bf7301",
                "--filter",
                "x",
            ],
            2,
        ),
        (vec!["--jterm-reattach", "--pick", "extra"], 2),
        (vec!["--jterm-reattach", "--table"], 2),
        (vec!["--jterm-reattach", "12345678"], 2),
        (vec!["--jterm-reattach", "--pick"], 1),
    ] {
        let output = Command::new(host_executable())
            .args(&args)
            .env("JTERM_WORKSPACE_STATE_DIR", &absent)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?}");
        if args == ["--jterm-reattach", "--pick"] {
            assert!(String::from_utf8_lossy(&output.stderr).contains("interactive terminal"));
        }
        assert!(!absent.exists());
    }
}

#[test]
fn real_host_survives_client_exit_reattaches_once_and_stops_descendants() {
    let h = Harness::new();
    let absent = h.root.join("new-state");
    let no_host = Command::new(host_executable())
        .arg("--jterm-live-sessions")
        .env("JTERM_WORKSPACE_STATE_DIR", &absent)
        .output()
        .unwrap();
    assert!(!no_host.status.success());
    assert!(!absent.exists(), "inspection created workspace state");
    assert!(h.live_sessions().is_empty());
    let mut first = h.attach();
    first.wait_for("READY");
    let original = h.runtime();
    assert_eq!(original.state, RuntimeState::Attached);
    let live = h.live_sessions();
    let [live] = live.as_slice() else {
        panic!("expected the one real live terminal");
    };
    assert_eq!(live.id, original.id);
    assert_eq!(live.epoch, original.epoch);
    assert_eq!(live.title, h.session.title);
    assert_eq!(live.state, RuntimeState::Attached);
    first.wait_for("profile space/.codex");
    first.wait_for("project space");
    first.input(b"hello from first terminal\n");
    first.wait_for("REPLY:hello from first terminal");
    assert!(NativeSessionLease::acquire_at(
        &h.state,
        SessionProvider::Codex,
        &h.session.provider_home().unwrap(),
        &h.session.id
    )
    .is_err());
    let mut duplicate = h.attach();
    duplicate.wait_for("attached to another terminal");
    assert_ne!(duplicate.wait_exit(), 0);
    let mut competing_device = h.reattach(&live.epoch);
    competing_device.wait_for("attached to another terminal");
    assert_ne!(competing_device.wait_exit(), 0);
    assert_eq!(
        std::fs::read_to_string(&h.trace).unwrap().lines().count(),
        1,
        "second attachment started another provider"
    );
    // Simulate closing the frontend's terminal without a graceful detach.
    first.child.reap_after_group_kill().unwrap();
    drop(first);
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.runtime().state == RuntimeState::Attached {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(h.runtime().pid, original.pid);
    assert!(process_live(original.pid));
    assert_eq!(h.live_sessions()[0].state, RuntimeState::Running);
    let mut resumed = h.reattach(&live.epoch);
    resumed.wait_for("REPLY:hello from first terminal");
    resumed.input(b"second connection\n");
    resumed.wait_for("REPLY:second connection");
    resumed.input(&[0x1d]);
    assert_eq!(resumed.wait_exit(), 0);
    assert!(process_live(original.pid));
    let mut last = h.attach();
    last.wait_for("REPLY:second connection");
    let trace = std::fs::read_to_string(&h.trace).unwrap();
    let tool: u32 = trace.split_whitespace().nth(2).unwrap().parse().unwrap();
    request(
        &h.client(),
        WorkspaceCommand::Stop {
            id: original.id.clone(),
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    while h.runtime().state.is_live() {
        assert!(Instant::now() < deadline, "runtime did not stop");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(h.runtime().state, RuntimeState::Exited);
    assert!(
        h.live_sessions().is_empty(),
        "an exited process was advertised as live"
    );
    let mut stale = h.reattach(&live.epoch);
    stale.wait_for("No live provider terminal matches this runtime epoch");
    assert_ne!(stale.wait_exit(), 0);
    assert_eq!(
        std::fs::read_to_string(&h.trace).unwrap().lines().count(),
        1
    );
    assert!(!process_live(original.pid));
    assert!(!process_live(tool), "TERM-ignoring tool survived Stop");
    last.wait_exit();
    assert!(NativeSessionLease::acquire_at(
        &h.state,
        SessionProvider::Codex,
        &h.session.provider_home().unwrap(),
        &h.session.id
    )
    .is_ok());
}

#[test]
fn two_clients_share_store_and_enforce_exact_submission_receipts() {
    let h = Harness::new();
    let a = h.client();
    let b = h.client();
    let chat = match request(
        &a,
        WorkspaceCommand::CreateChat {
            title: "Cross-client API".into(),
        },
    )
    .unwrap()
    {
        WorkspaceReply::Chat { chat } => chat,
        _ => panic!(),
    };
    let receipt = match request(
        &a,
        WorkspaceCommand::BeginSubmission {
            id: chat.row.id.clone(),
            expected_revision: chat.revision,
            draft_revision: chat.draft_revision,
            text: "question".into(),
        },
    )
    .unwrap()
    {
        WorkspaceReply::Submission { receipt } => receipt,
        _ => panic!(),
    };
    assert!(request(
        &b,
        WorkspaceCommand::BeginSubmission {
            id: chat.row.id.clone(),
            expected_revision: chat.revision,
            draft_revision: chat.draft_revision,
            text: "duplicate".into()
        }
    )
    .is_err());
    request(
        &b,
        WorkspaceCommand::SetDraft {
            id: chat.row.id.clone(),
            expected_revision: 0,
            text: "next draft from another window".into(),
        },
    )
    .unwrap();
    request(
        &a,
        WorkspaceCommand::CompleteSubmission {
            receipt: receipt.clone(),
            text: "answer".into(),
        },
    )
    .unwrap();
    assert!(request(
        &a,
        WorkspaceCommand::CompleteSubmission {
            receipt,
            text: "late duplicate".into()
        }
    )
    .is_err());
    let loaded = match request(&b, WorkspaceCommand::LoadChat { id: chat.row.id }).unwrap() {
        WorkspaceReply::Chat { chat } => chat,
        _ => panic!(),
    };
    let snapshot = jterm_core::ai::ConversationSnapshot::from_json(&loaded.snapshot_json).unwrap();
    assert_eq!(snapshot.turns().len(), 2);
    assert_eq!(
        snapshot.active_chat().unwrap().draft(),
        "next draft from another window"
    );
}

#[test]
fn restarted_host_cannot_duplicate_or_stop_a_surviving_runtime() {
    let mut h = Harness::new();
    // Deliberately survive PTY hangup, so the old inherited lease remains
    // authoritative after SIGKILL of its supervising host.
    std::fs::write(h.root.join("bin/codex"), b"#!/bin/sh\ntrap '' HUP TERM\nprintf 'boot %s %s\\n' \"$$\" \"$$\" >> \"$JTERM_TEST_TRACE\"\nprintf 'READY %s\\n' \"$$\"\nwhile :; do sleep 1; done\n").unwrap();
    let mut first = h.attach();
    first.wait_for("READY");
    let original = h.runtime();
    h.host.kill().unwrap();
    h.host.wait().unwrap();
    first.wait_exit();
    assert!(process_live(original.pid));

    h.host = Command::new(host_executable())
        .arg("--jterm-session-host")
        .env("JTERM_WORKSPACE_STATE_DIR", &h.state)
        .env("JTERM_TEST_TRACE", &h.trace)
        .env(
            "PATH",
            format!(
                "{}:{}",
                h.root.join("bin").display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(
            File::create(h.root.join("restarted-host-errors")).unwrap(),
        ))
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let refresh = request(&h.client(), WorkspaceCommand::Refresh);
        if let Ok(WorkspaceReply::Catalog { rows }) = &refresh {
            if rows
                .iter()
                .any(|row| row.id == original.id && row.runtime == RuntimeState::Conflict)
            {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "surviving runtime {} was not reported as a conflict: {refresh:?}; restarted host: {}",
            original.pid,
            std::fs::read_to_string(h.root.join("restarted-host-errors")).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut duplicate = h.attach();
    assert_ne!(duplicate.wait_exit(), 0);
    assert_eq!(
        std::fs::read_to_string(&h.trace).unwrap().lines().count(),
        1
    );
    assert!(request(
        &h.client(),
        WorkspaceCommand::Stop {
            id: original.id.clone()
        }
    )
    .is_err());
    assert!(
        process_live(original.pid),
        "new host signalled a process it does not supervise"
    );
    // Kill only our still-identical synthetic provider group.
    let args = std::fs::read(format!("/proc/{}/cmdline", original.pid)).unwrap();
    assert!(String::from_utf8_lossy(&args).contains(h.root.to_string_lossy().as_ref()));
    unsafe {
        libc::kill(-(original.pid as i32), libc::SIGKILL);
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_live(original.pid) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn native_profile_owner_excludes_cli_and_requires_explicit_access_grant_after_stop() {
    let h = Harness::new();
    let home = h.session.provider_home().unwrap();
    std::fs::write(home.join("jterm-native-profile.json"), b"{}").unwrap();
    let guard =
        NativeSessionLease::acquire_at(&h.state, SessionProvider::Codex, &home, "native-profile")
            .unwrap();
    let mut denied = h.attach();
    denied.wait_for("live input owner");
    assert_ne!(denied.wait_exit(), 0);
    assert!(!h.trace.exists());
    drop(guard);
    let mut explicit = h.attach();
    explicit.wait_for("fresh access grant");
    assert_ne!(explicit.wait_exit(), 0);
    assert!(
        !h.trace.exists(),
        "an unauthenticated legacy CLI was started"
    );
}

struct MockApi {
    url: String,
    requests: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    gate: Arc<(Mutex<bool>, Condvar)>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl MockApi {
    fn new(answer: String) -> Self {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let requests = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (count, closed, opened) = (requests.clone(), stop.clone(), gate.clone());
        let worker = std::thread::spawn(move || {
            let mut children = Vec::new();
            while !closed.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let (count, closed, opened, answer) = (
                            count.clone(),
                            closed.clone(),
                            opened.clone(),
                            answer.clone(),
                        );
                        children.push(std::thread::spawn(move||{
                            stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                            stream.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
                            let mut request=Vec::new();
                            let mut chunk=[0u8;4096];
                            loop {
                                let Ok(n)=stream.read(&mut chunk) else {return;};
                                if n==0 {return;}
                                request.extend_from_slice(&chunk[..n]);
                                if let Some(boundary)=request.windows(4).position(|w|w==b"\r\n\r\n") {
                                    let header=String::from_utf8_lossy(&request[..boundary]).to_lowercase();
                                    let length=header.lines().find_map(|line|line.strip_prefix("content-length:").and_then(|s|s.trim().parse::<usize>().ok())).unwrap_or(0);
                                    if request.len()>=boundary+4+length {break;}
                                }
                                assert!(request.len()<2*1024*1024);
                            }
                            count.fetch_add(1,Ordering::SeqCst);
                            let mut open=opened.0.lock().unwrap();
                            while !*open && !closed.load(Ordering::SeqCst) {open=opened.1.wait_timeout(open,Duration::from_millis(20)).unwrap().0;}
                            drop(open);
                            let body=serde_json::json!({"message":{"role":"assistant","content":answer},"done":true}).to_string();
                            let response=format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body);
                            let _=stream.write_all(response.as_bytes());
                        }));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("local mock accept failed: {e}"),
                }
            }
            for child in children {
                child.join().unwrap();
            }
        });
        Self {
            url,
            requests,
            stop,
            gate,
            worker: Some(worker),
        }
    }
    fn wait_request(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.requests.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "local mock received no request");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn release(&self) {
        *self.gate.0.lock().unwrap() = true;
        self.gate.1.notify_all();
    }
}
impl Drop for MockApi {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.release();
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}
struct ApiFrontend {
    child: Child,
    record: serde_json::Value,
}
impl ApiFrontend {
    fn new(h: &Harness, url: &str) -> Self {
        let config = h.root.join("api-frontend-config.json");
        let output = h.root.join("api-frontend-record.json");
        std::fs::write(
            &config,
            serde_json::json!({"state":h.state,"url":url,"output":output}).to_string(),
        )
        .unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "api_frontend_fixture",
                "--ignored",
                "--nocapture",
            ])
            .env("JTERM_TEST_API_FRONTEND", &config)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let record = loop {
            if let Ok(bytes) = std::fs::read(&output) {
                if let Ok(record) = serde_json::from_slice(&bytes) {
                    break record;
                }
            }
            assert!(
                child.try_wait().unwrap().is_none(),
                "frontend fixture ended before admission"
            );
            assert!(
                Instant::now() < deadline,
                "frontend fixture was not admitted"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        Self { child, record }
    }
    fn receipt(&self) -> SubmissionReceipt {
        serde_json::from_value(self.record["receipt"].clone()).unwrap()
    }
    fn control(&self) -> ApiControlLease {
        serde_json::from_value(self.record["control"].clone()).unwrap()
    }
    fn exit(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Drop for ApiFrontend {
    fn drop(&mut self) {
        self.exit();
    }
}

#[test]
#[ignore = "internal RPC fixture invoked by API lifecycle tests"]
fn api_frontend_fixture() {
    let path = std::env::var_os("JTERM_TEST_API_FRONTEND").expect("fixture configuration required");
    let config: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let client = WorkspaceClient::for_state_dir(config["state"].as_str().unwrap());
    let receipt = begin_api(&client);
    let launch = api_launch(receipt.clone(), config["url"].as_str().unwrap());
    let WorkspaceReply::Api {
        control: Some(control),
        ..
    } = request(
        &client,
        WorkspaceCommand::StartApi {
            launch: Box::new(launch),
        },
    )
    .unwrap()
    else {
        panic!("controller required")
    };
    std::fs::write(
        config["output"].as_str().unwrap(),
        serde_json::json!({"receipt":receipt,"control":control}).to_string(),
    )
    .unwrap();
    loop {
        std::thread::sleep(Duration::from_millis(100));
    }
}
fn begin_api(client: &WorkspaceClient) -> SubmissionReceipt {
    let WorkspaceReply::Chat { chat } = request(
        client,
        WorkspaceCommand::CreateChat {
            title: "Detached API fixture".into(),
        },
    )
    .unwrap() else {
        panic!("chat required")
    };
    let WorkspaceReply::Chat { chat } = request(
        client,
        WorkspaceCommand::SetDraft {
            id: chat.row.id.clone(),
            expected_revision: chat.draft_revision,
            text: "persist after GUI exit".into(),
        },
    )
    .unwrap() else {
        panic!("chat required")
    };
    let WorkspaceReply::Submission { receipt } = request(
        client,
        WorkspaceCommand::BeginSubmission {
            id: chat.row.id,
            expected_revision: chat.revision,
            draft_revision: chat.draft_revision,
            text: "persist after GUI exit".into(),
        },
    )
    .unwrap() else {
        panic!("receipt required")
    };
    receipt
}
fn api_launch(receipt: SubmissionReceipt, url: &str) -> ApiLaunch {
    let client = jterm_core::ai::AiClient::new(
        jterm_core::ai::Provider::Ollama,
        None,
        "fixture",
        url,
        64,
        None,
        false,
    )
    .unwrap();
    ApiLaunch::new(
        receipt,
        &client,
        None,
        &[jterm_core::ai::Turn {
            role: jterm_core::ai::Role::User,
            text: "persist after GUI exit".into(),
        }],
        false,
    )
    .unwrap()
}
fn api_snapshot(h: &Harness, id: &ConversationId) -> ApiSnapshot {
    let WorkspaceReply::Api { snapshot, .. } =
        request(&h.client(), WorkspaceCommand::InspectApi { id: id.clone() }).unwrap()
    else {
        panic!("API snapshot required")
    };
    snapshot
}
fn wait_api(h: &Harness, id: &ConversationId, state: ApiState) -> ApiSnapshot {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let snapshot = api_snapshot(h, id);
        if snapshot.state == state {
            return snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "expected {state:?}, got {snapshot:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
#[test]
fn api_survives_frontend_exit_hands_control_over_and_keeps_full_history() {
    let h = Harness::new();
    let answer = "durable answer ".repeat(10_000);
    let server = MockApi::new(answer.clone());
    let mut frontend = ApiFrontend::new(&h, &server.url);
    let receipt = frontend.receipt();
    let old_control = frontend.control();
    server.wait_request();
    assert!(request(
        &h.client(),
        WorkspaceCommand::AttachApi {
            id: receipt.id.clone(),
            epoch: receipt.epoch,
            view: "second-view".into()
        }
    )
    .is_err());
    assert!(request(
        &h.client(),
        WorkspaceCommand::CancelApi {
            control: old_control.clone()
        }
    )
    .is_err());
    request(
        &h.client(),
        WorkspaceCommand::StartApi {
            launch: Box::new(api_launch(receipt.clone(), &server.url)),
        },
    )
    .unwrap();
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
    frontend.exit();
    let WorkspaceReply::Api {
        control: Some(control),
        ..
    } = request(
        &h.client(),
        WorkspaceCommand::AttachApi {
            id: receipt.id.clone(),
            epoch: receipt.epoch,
            view: "second-view".into(),
        },
    )
    .unwrap()
    else {
        panic!("new control required")
    };
    assert_ne!(control.generation, old_control.generation);
    assert!(request(
        &h.client(),
        WorkspaceCommand::CancelApi {
            control: old_control
        }
    )
    .is_err());
    let WorkspaceReply::Chat { chat } = request(
        &h.client(),
        WorkspaceCommand::LoadChat {
            id: receipt.id.clone(),
        },
    )
    .unwrap() else {
        panic!("chat required")
    };
    request(
        &h.client(),
        WorkspaceCommand::SetDraft {
            id: receipt.id.clone(),
            expected_revision: chat.draft_revision,
            text: "a newer independent draft".into(),
        },
    )
    .unwrap();
    server.release();
    assert_eq!(
        wait_api(&h, &receipt.id, ApiState::Completed)
            .result
            .as_deref(),
        Some(answer.as_str())
    );
    request(
        &h.client(),
        WorkspaceCommand::CompleteSubmission {
            receipt: receipt.clone(),
            text: "late GUI text must not replace the durable answer".into(),
        },
    )
    .unwrap();
    let WorkspaceReply::Messages { messages, .. } = request(
        &h.client(),
        WorkspaceCommand::History {
            id: receipt.id.clone(),
            before: None,
            limit: 2,
        },
    )
    .unwrap() else {
        panic!("history required")
    };
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].text, answer);
    let WorkspaceReply::Chat { chat } = request(
        &h.client(),
        WorkspaceCommand::LoadChat {
            id: receipt.id.clone(),
        },
    )
    .unwrap() else {
        panic!("chat required")
    };
    assert!(chat.snapshot_json.contains("a newer independent draft"));
    assert!(chat.snapshot_json.contains(&answer));
    assert!(!chat.has_older, "the complete pair fits in the active view");
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
}

#[test]
fn api_detach_invalidates_control_and_explicit_cancel_restores_draft() {
    let h = Harness::new();
    let server = MockApi::new("must not commit after cancellation".into());
    let mut frontend = ApiFrontend::new(&h, &server.url);
    let receipt = frontend.receipt();
    server.wait_request();
    frontend.exit();
    let WorkspaceReply::Api {
        control: Some(first),
        ..
    } = request(
        &h.client(),
        WorkspaceCommand::AttachApi {
            id: receipt.id.clone(),
            epoch: receipt.epoch,
            view: "first-view".into(),
        },
    )
    .unwrap()
    else {
        panic!("control required")
    };
    request(
        &h.client(),
        WorkspaceCommand::DetachApi {
            control: first.clone(),
        },
    )
    .unwrap();
    let WorkspaceReply::Api {
        control: Some(second),
        ..
    } = request(
        &h.client(),
        WorkspaceCommand::AttachApi {
            id: receipt.id.clone(),
            epoch: receipt.epoch,
            view: "replacement-view".into(),
        },
    )
    .unwrap()
    else {
        panic!("replacement control required")
    };
    assert_ne!(first.generation, second.generation);
    assert!(request(&h.client(), WorkspaceCommand::CancelApi { control: first }).is_err());
    request(&h.client(), WorkspaceCommand::CancelApi { control: second }).unwrap();
    let stopped = wait_api(&h, &receipt.id, ApiState::Cancelled);
    assert!(stopped.result.is_none());
    let WorkspaceReply::Chat { chat } = request(
        &h.client(),
        WorkspaceCommand::LoadChat {
            id: receipt.id.clone(),
        },
    )
    .unwrap() else {
        panic!("chat required")
    };
    let snapshot = jterm_core::ai::ConversationSnapshot::from_json(&chat.snapshot_json).unwrap();
    let active = snapshot.active_chat().unwrap();
    assert_eq!(active.draft(), "persist after GUI exit");
    assert!(active.turns().is_empty());
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
}

#[test]
fn api_host_restart_marks_unknown_outcome_without_resubmitting() {
    let mut h = Harness::new();
    let server = MockApi::new("late unverified answer".into());
    let mut frontend = ApiFrontend::new(&h, &server.url);
    let receipt = frontend.receipt();
    server.wait_request();
    wait_api(&h, &receipt.id, ApiState::Running);
    h.host.kill().unwrap();
    h.host.wait().unwrap();
    frontend.exit();
    h.host = Command::new(host_executable())
        .arg("--jterm-session-host")
        .env("JTERM_WORKSPACE_STATE_DIR", &h.state)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    while request(&h.client(), WorkspaceCommand::Refresh).is_err() {
        assert!(Instant::now() < deadline, "replacement host did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    let unknown = wait_api(&h, &receipt.id, ApiState::Interrupted);
    assert!(unknown
        .error
        .as_deref()
        .unwrap()
        .contains("will not be submitted again"));
    let WorkspaceReply::Api { snapshot, control } = request(
        &h.client(),
        WorkspaceCommand::StartApi {
            launch: Box::new(api_launch(receipt.clone(), &server.url)),
        },
    )
    .unwrap() else {
        panic!("persisted execution required")
    };
    assert_eq!(snapshot.state, ApiState::Interrupted);
    assert!(control.is_none());
    assert!(request(
        &h.client(),
        WorkspaceCommand::CancelApi {
            control: frontend.control()
        }
    )
    .is_err());
    server.release();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
    assert_eq!(api_snapshot(&h, &receipt.id).state, ApiState::Interrupted);
}

#[test]
fn dropping_api_observer_detaches_without_stopping_or_resubmitting() {
    let h = Harness::new();
    let server = MockApi::new("host retained the detached request".into());
    let mut frontend = ApiFrontend::new(&h, &server.url);
    let receipt = frontend.receipt();
    server.wait_request();
    frontend.exit();
    let observation = ApiObservation::default();
    let token = observation.token();
    let state = h.state.clone();
    let id = receipt.id.clone();
    let epoch = receipt.epoch;
    request(
        &h.client(),
        WorkspaceCommand::AttachApi {
            id: receipt.id.clone(),
            epoch,
            view: "drop-view".into(),
        },
    )
    .unwrap();
    let (ready, watching) = std::sync::mpsc::sync_channel(1);
    let observer = std::thread::spawn(move || {
        HostedApiClient::for_state_dir(state).observe(
            id,
            epoch,
            "drop-view".into(),
            &token,
            &mut |_| {
                let _ = ready.try_send(());
            },
        )
    });
    watching
        .recv_timeout(Duration::from_secs(5))
        .expect("observer did not receive its snapshot");
    drop(observation);
    assert!(observer.join().unwrap().unwrap_err().contains("detached"));
    let WorkspaceReply::Api {
        snapshot,
        control: Some(_),
        ..
    } = request(
        &h.client(),
        WorkspaceCommand::AttachApi {
            id: receipt.id.clone(),
            epoch,
            view: "replacement-view".into(),
        },
    )
    .unwrap()
    else {
        panic!("detached control was not released")
    };
    assert!(snapshot.state.is_live());
    let WorkspaceReply::Chat { chat } = request(
        &h.client(),
        WorkspaceCommand::LoadChat {
            id: receipt.id.clone(),
        },
    )
    .unwrap() else {
        panic!("chat required")
    };
    assert_eq!(chat.api_job.unwrap().user_text, "persist after GUI exit");
    server.release();
    wait_api(&h, &receipt.id, ApiState::Completed);
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
}

#[test]
fn api_launch_credentials_are_not_debugged_or_persisted() {
    let h = Harness::new();
    let server = MockApi::new("credential fixture completed".into());
    let receipt = begin_api(&h.client());
    let key = "synthetic-key-kept-only-in-memory-836974";
    let client = jterm_core::ai::AiClient::new(
        jterm_core::ai::Provider::Ollama,
        Some(key.into()),
        "fixture",
        &server.url,
        64,
        None,
        true,
    )
    .unwrap();
    let launch = ApiLaunch::new(
        receipt.clone(),
        &client,
        Some("synthetic private system prompt".into()),
        &[jterm_core::ai::Turn {
            role: jterm_core::ai::Role::User,
            text: "synthetic private prompt".into(),
        }],
        false,
    )
    .unwrap();
    let debug = format!("{launch:?}");
    assert!(!debug.contains(key));
    assert!(!debug.contains("synthetic private"));
    request(
        &h.client(),
        WorkspaceCommand::StartApi {
            launch: Box::new(launch),
        },
    )
    .unwrap();
    server.wait_request();
    server.release();
    wait_api(&h, &receipt.id, ApiState::Completed);
    for entry in std::fs::read_dir(&h.state).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            let bytes = std::fs::read(entry.path()).unwrap();
            assert!(
                !bytes
                    .windows(key.len())
                    .any(|window| window == key.as_bytes()),
                "launch credential persisted to {:?}",
                entry.file_name()
            );
        }
    }
    let WorkspaceReply::Api { snapshot, .. } =
        request(&h.client(), WorkspaceCommand::ResolveApi { receipt }).unwrap()
    else {
        panic!("durable receipt must resolve")
    };
    assert_eq!(snapshot.state, ApiState::Completed);
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
}

#[test]
fn resolving_an_unadmitted_api_receipt_restores_only_its_pending_draft() {
    let h = Harness::new();
    let receipt = begin_api(&h.client());
    let WorkspaceReply::Chat { chat } = request(
        &h.client(),
        WorkspaceCommand::ResolveApi {
            receipt: receipt.clone(),
        },
    )
    .unwrap() else {
        panic!("unadmitted request should be rolled back")
    };
    assert!(chat.api_job.is_none());
    let snapshot = jterm_core::ai::ConversationSnapshot::from_json(&chat.snapshot_json).unwrap();
    assert_eq!(
        snapshot.active_chat().unwrap().draft(),
        "persist after GUI exit"
    );
    assert!(
        request(&h.client(), WorkspaceCommand::ResolveApi { receipt }).is_err(),
        "a resolved receipt must never acquire new authority"
    );
}

#[test]
fn restored_api_view_hides_only_the_acknowledged_draft_version() {
    let h = Harness::new();
    let server = MockApi::new("versioned draft completed".into());
    let receipt = begin_api(&h.client());
    request(
        &h.client(),
        WorkspaceCommand::StartApi {
            launch: Box::new(api_launch(receipt.clone(), &server.url)),
        },
    )
    .unwrap();
    server.wait_request();
    let WorkspaceReply::Chat { chat } = request(
        &h.client(),
        WorkspaceCommand::LoadChat {
            id: receipt.id.clone(),
        },
    )
    .unwrap() else {
        panic!("chat required")
    };
    let snapshot = jterm_core::ai::ConversationSnapshot::from_json(&chat.snapshot_json).unwrap();
    assert_eq!(
        snapshot.active_chat().unwrap().draft(),
        "",
        "reopened view must not duplicate the submitted message in its composer"
    );
    let WorkspaceReply::Chat { chat } = request(
        &h.client(),
        WorkspaceCommand::SetDraft {
            id: receipt.id.clone(),
            expected_revision: chat.draft_revision,
            text: "persist after GUI exit".into(),
        },
    )
    .unwrap() else {
        panic!("new draft required")
    };
    let snapshot = jterm_core::ai::ConversationSnapshot::from_json(&chat.snapshot_json).unwrap();
    assert_eq!(
        snapshot.active_chat().unwrap().draft(),
        "persist after GUI exit",
        "equal text with a newer revision is an independent draft"
    );
    server.release();
    wait_api(&h, &receipt.id, ApiState::Completed);
    let WorkspaceReply::Chat { chat } =
        request(&h.client(), WorkspaceCommand::LoadChat { id: receipt.id }).unwrap()
    else {
        panic!("chat required")
    };
    let snapshot = jterm_core::ai::ConversationSnapshot::from_json(&chat.snapshot_json).unwrap();
    assert_eq!(
        snapshot.active_chat().unwrap().draft(),
        "persist after GUI exit"
    );
}

#[test]
fn api_worker_starts_after_the_running_hosts_executable_was_unlinked() {
    let mut h = Harness::new();
    h.host.kill().unwrap();
    h.host.wait().unwrap();
    let executable = h.root.join("bin/private-session-host");
    // Keep the writable executable descriptor out of this parallel test
    // process. A sibling fork can otherwise inherit it until exec and make
    // the immediate launch below fail with ETXTBSY, even with CLOEXEC.
    let copied = Command::new("/bin/cp")
        .arg("--")
        .arg(host_executable())
        .arg(&executable)
        .status()
        .unwrap();
    assert!(copied.success(), "copying the private session host failed");
    h.host = Command::new(&executable)
        .arg("--jterm-session-host")
        .env("JTERM_WORKSPACE_STATE_DIR", &h.state)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    while request(&h.client(), WorkspaceCommand::Refresh).is_err() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::remove_file(&executable).unwrap();
    let server = MockApi::new("original running image survived installation replacement".into());
    let receipt = begin_api(&h.client());
    request(
        &h.client(),
        WorkspaceCommand::StartApi {
            launch: Box::new(api_launch(receipt.clone(), &server.url)),
        },
    )
    .unwrap();
    server.wait_request();
    server.release();
    wait_api(&h, &receipt.id, ApiState::Completed);
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
}

fn native_fixture(h: &Harness) -> jterm_core::agent_workspace::NativeLaunch {
    use jterm_core::agent_task::*;
    let repository = h.root.join("native-repo");
    std::fs::create_dir(&repository).unwrap();
    let git = |args: &[&str]| {
        let output = Command::new("/usr/bin/git")
            .current_dir(&repository)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "--quiet"]);
    std::fs::write(repository.join("tracked"), "fixture").unwrap();
    git(&["add", "tracked"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "--quiet",
        "-m",
        "fixture",
    ]);
    let managed = WorktreeService::new(h.root.join("native-managed"))
        .unwrap()
        .create(&CreateWorktreeRequest::new(
            &repository,
            "hosted",
            "app/hosted-fixture",
            "HEAD",
        ))
        .unwrap();
    let mut tasks = TaskManager::new();
    let id = tasks
        .create(NewTask {
            title: "Host owned Claude".into(),
            provider: AgentProvider::Claude,
            repo_root: managed.repository,
            worktree_path: managed.path,
            branch: managed.branch,
            base_commit: managed.head,
            source_context: Some(SemanticCommandContext {
                source_session_id: "fixture-source".into(),
                source_execution_id: "fixture-execution".into(),
                source_sequence: 1,
                source_shell: Some("/bin/sh".into()),
                command: Some("false".into()),
                command_exact: true,
                command_truncated: false,
                cwd: Some(repository.to_string_lossy().into_owned()),
                cwd_after: Some(repository.to_string_lossy().into_owned()),
                exit_code: Some(1),
                duration_ms: Some(1),
                output_text: "fixture failure".into(),
                output_available: true,
                output_truncated: false,
                output_total_bytes: 15,
                started_at: None,
                finished_at: None,
            }),
        })
        .unwrap();
    let profile = h.root.join("claude-profile");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&profile)
        .unwrap();
    let fake = h.root.join("bin/claude");
    std::fs::write(&fake,r##"#!/usr/bin/python3
import sys,os,pathlib,json,time
args=sys.argv[1:];root=pathlib.Path(os.environ['CLAUDE_CONFIG_DIR']);mode='--resume' if '--resume' in args else '--session-id';ident=args[args.index(mode)+1]
if '-p' not in args:
 print('EXACT_CLI:'+ident,flush=True)
 for line in sys.stdin: print('CLI_REPLY:'+line.rstrip(),flush=True)
 sys.exit(0)
(root/'native-provider.pid').write_text(str(os.getpid()))
trace=root/'native-invocations';calls=trace.read_text().splitlines() if trace.exists() else [];number=len(calls)+1
with trace.open('a') as f:f.write(mode+'|'+ident+'\n')
history=root/'projects'/'fixture';history.mkdir(parents=True,exist_ok=True)
(history/(ident+'.jsonl')).write_text(json.dumps({'sessionId':ident,'cwd':os.getcwd(),'type':'user','message':{'role':'user','content':'fixture'}})+'\n')
print(json.dumps({'type':'system','subtype':'init','session_id':ident}),flush=True)
print(json.dumps({'type':'assistant','message':{'content':[{'type':'text','text':'Preview '+str(number)}]}}),flush=True)
deadline=time.monotonic()+60
while not (root/('release-'+str(number))).exists() and time.monotonic()<deadline:time.sleep(.02)
print(json.dumps({'type':'result','subtype':'success','is_error':False,'result':'Reviewed '+str(number)}),flush=True)
"##).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o700)).unwrap();
    NativeLaunch {namespace:"fixture:native".into(),task:tasks.get(id).unwrap().clone(),view:"frontend-a".into(),policy:NativePromptPolicy {share_command_context:true,redact_secrets:true},context:serde_json::from_value(serde_json::json!({"search_path":format!("{}:/usr/bin:/bin",h.root.join("bin").display()),"codex_home":h.root.join("unused-codex"),"claude_home":profile,"environment":[]})).unwrap()}
}
fn inspect_native(client: &WorkspaceClient, id: &ConversationId) -> NativeSnapshot {
    match request(client, WorkspaceCommand::InspectNative { id: id.clone() }).unwrap() {
        WorkspaceReply::Native { snapshot, .. } => *snapshot,
        other => panic!("Unexpected reply: {other:?}"),
    }
}
fn wait_native(
    client: &WorkspaceClient,
    id: &ConversationId,
    predicate: impl Fn(&NativeSnapshot) -> bool,
) -> NativeSnapshot {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let result = request(client, WorkspaceCommand::InspectNative { id: id.clone() });
        if let Ok(WorkspaceReply::Native { snapshot, .. }) = &result {
            if predicate(snapshot) {
                return snapshot.as_ref().clone();
            }
        }
        assert!(
            Instant::now() < deadline,
            "Native condition timed out: {result:?}"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}
#[test]
#[ignore]
fn native_frontend_fixture() {
    let Ok(state) = std::env::var("JTERM_NATIVE_FIXTURE_STATE") else {
        return;
    };
    let launch: NativeLaunch =
        serde_json::from_str(&std::env::var("JTERM_NATIVE_FIXTURE_LAUNCH").unwrap()).unwrap();
    let client = WorkspaceClient::for_state_dir(&state);
    let reply = request(
        &client,
        WorkspaceCommand::StartNative {
            launch: Box::new(launch),
        },
    )
    .unwrap();
    let path = std::path::PathBuf::from(std::env::var_os("JTERM_NATIVE_FIXTURE_REPLY").unwrap());
    let pending = path.with_extension("pending");
    std::fs::write(&pending, serde_json::to_vec(&reply).unwrap()).unwrap();
    std::fs::rename(pending, path).unwrap();
    loop {
        std::thread::sleep(Duration::from_millis(100));
    }
}
#[test]
fn native_gui_exit_reconnect_exact_turn_and_single_writer_handoff() {
    let h = Harness::new();
    let launch = native_fixture(&h);
    let profile = launch.context.claude_home.clone();
    let id = task_id(&launch.namespace, &launch.task.id.to_string()).unwrap();
    let file = h.root.join("native-front-reply");
    let mut frontend = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "native_frontend_fixture",
            "--nocapture",
        ])
        .env("JTERM_NATIVE_FIXTURE_STATE", &h.state)
        .env(
            "JTERM_NATIVE_FIXTURE_LAUNCH",
            serde_json::to_string(&launch).unwrap(),
        )
        .env("JTERM_NATIVE_FIXTURE_REPLY", &file)
        .stdout(Stdio::null())
        .stderr(Stdio::from(
            File::create(h.root.join("native-front-error")).unwrap(),
        ))
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !file.exists() {
        assert!(
            Instant::now() < deadline,
            "frontend did not admit: {}",
            std::fs::read_to_string(h.root.join("native-front-error")).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let old: WorkspaceReply = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let old_control = match old {
        WorkspaceReply::Native {
            control: Some(control),
            ..
        } => control,
        other => panic!("{other:?}"),
    };
    let client = h.client();
    let running = wait_native(&client, &id, |s| {
        s.view
            .as_ref()
            .is_some_and(|v| v.agent_text.contains("Preview 1"))
    });
    assert!(running.ownership_locked);
    frontend.kill().unwrap();
    frontend.wait().unwrap();
    let still = inspect_native(&client, &id);
    assert!(still.live, "GUI exit stopped the native worker");
    let control = match request(
        &client,
        WorkspaceCommand::AttachNative {
            id: id.clone(),
            incarnation: still.incarnation.clone(),
            view: "frontend-b".into(),
        },
    )
    .unwrap()
    {
        WorkspaceReply::Native {
            control: Some(control),
            ..
        } => control,
        other => panic!("{other:?}"),
    };
    assert!(request(
        &client,
        WorkspaceCommand::ControlNative {
            control: old_control,
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::Cancel)
        }
    )
    .is_err());
    std::fs::write(profile.join("release-1"), "").unwrap();
    let ready = wait_native(&client, &id, |s| s.can_prompt);
    assert_eq!(
        ready.task.status,
        jterm_core::agent_task::TaskStatus::ReadyForReview
    );
    let thread = ready.view.unwrap().provider_thread_id.unwrap();
    let operation = uuid::Uuid::new_v4().to_string();
    let command = WorkspaceCommand::ControlNative {
        control: control.clone(),
        operation: operation.clone(),
        action: Box::new(NativeAction::Prompt {
            text: "second synthetic turn".into(),
            policy: launch.policy,
            receipt: None,
        }),
    };
    request(&client, command.clone()).unwrap();
    request(&client, command).unwrap();
    wait_native(&client, &id, |s| {
        s.view
            .as_ref()
            .is_some_and(|v| v.agent_text.contains("Preview 2"))
    });
    std::fs::write(profile.join("release-2"), "").unwrap();
    wait_native(&client, &id, |s| {
        s.can_prompt && s.view.as_ref().is_some_and(|v| v.completed_turns == 2)
    });
    let calls = std::fs::read_to_string(profile.join("native-invocations")).unwrap();
    assert_eq!(
        calls.lines().collect::<Vec<_>>(),
        vec![
            format!("--session-id|{thread}"),
            format!("--resume|{thread}")
        ]
    );
    request(
        &client,
        WorkspaceCommand::ControlNative {
            control: control.clone(),
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::Finish),
        },
    )
    .unwrap();
    wait_native(&client, &id, |s| !s.ownership_locked);
    request(
        &client,
        WorkspaceCommand::ControlNative {
            control: control.clone(),
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::Handoff {
                context: launch.context.clone(),
            }),
        },
    )
    .unwrap();
    let terminal = wait_native(&client, &id, |s| s.terminal.is_some());
    assert_eq!(terminal.terminal.unwrap().id, thread);
    assert!(terminal.ownership_locked);
    assert!(request(
        &client,
        WorkspaceCommand::ControlNative {
            control,
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::Prompt {
                text: "must not race CLI".into(),
                policy: launch.policy,
                receipt: None,
            })
        }
    )
    .is_err());
    assert_eq!(
        std::fs::read_to_string(profile.join("native-invocations"))
            .unwrap()
            .lines()
            .count(),
        2,
        "handoff submitted a new native goal"
    );
}

#[test]
fn native_device_continues_the_exact_running_agent() {
    let h = Harness::new();
    let launch = native_fixture(&h);
    let client = h.client();
    let profile = launch.context.claude_home.clone();
    let id = task_id(&launch.namespace, &launch.task.id.to_string()).unwrap();
    let WorkspaceReply::Native {
        control: Some(first),
        ..
    } = request(
        &client,
        WorkspaceCommand::StartNative {
            launch: Box::new(launch),
        },
    )
    .unwrap()
    else {
        panic!("native launch must grant the original view control");
    };
    let running = wait_native(&client, &id, |snapshot| {
        snapshot
            .view
            .as_ref()
            .is_some_and(|view| view.agent_text.contains("Preview 1"))
    });
    let original_pid = std::fs::read_to_string(profile.join("native-provider.pid")).unwrap();
    let original_thread = running
        .view
        .as_ref()
        .unwrap()
        .provider_thread_id
        .as_ref()
        .unwrap();
    let list = || {
        let output = h
            .native_device()
            .arg("--jterm-live-native")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Vec<RunningNativeSession>>(&output.stdout).unwrap()
    };
    let sessions = list();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, id);
    assert_eq!(sessions[0].incarnation, running.incarnation);
    let epoch = sessions[0].runtime_epoch;
    assert_eq!(running.runtime_epoch, Some(epoch));
    let disk = rusqlite::Connection::open_with_flags(
        h.state.join("workspace.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let stored: String = disk
        .query_row(
            "SELECT snapshot FROM native_jobs WHERE id = ?1",
            [&id.0],
            |row| row.get(0),
        )
        .unwrap();
    assert!(serde_json::from_str::<serde_json::Value>(&stored)
        .unwrap()
        .get("runtime_epoch")
        .is_none());
    drop(disk);
    let open = |epoch: uuid::Uuid| {
        let mut command = h.native_device();
        command.args(["--jterm-continue-native", &epoch.to_string()]);
        Terminal::spawn(command)
    };
    let mut busy = open(epoch);
    busy.wait_for("Another live view controls this native execution");
    assert_eq!(busy.wait_exit(), 1);
    let mut stale = open(uuid::Uuid::new_v4());
    stale.wait_for("No running native Agent matches this runtime epoch");
    assert_eq!(stale.wait_exit(), 1);
    request(
        &client,
        WorkspaceCommand::DetachNative {
            control: first.clone(),
        },
    )
    .unwrap();

    let mut device = open(epoch);
    device.wait_for("Preview 1");
    assert_eq!(
        std::fs::read_to_string(profile.join("native-provider.pid")).unwrap(),
        original_pid
    );
    assert!(request(
        &client,
        WorkspaceCommand::ReadRunningNative {
            control: first,
            epoch
        }
    )
    .is_err());
    let mut competing = open(epoch);
    competing.wait_for("Another live view controls this native execution");
    assert_eq!(competing.wait_exit(), 1);

    std::fs::write(profile.join("release-1"), "").unwrap();
    let ready = wait_native(&client, &id, |snapshot| snapshot.can_prompt);
    assert_eq!(ready.incarnation, running.incarnation);
    assert_eq!(ready.runtime_epoch, Some(epoch));
    assert_eq!(list()[0].runtime_epoch, epoch);
    device.input(b"show\n");
    device.wait_for("Ready for a follow-up.");
    device.input(b"send declined synthetic turn\nn\nshow\n");
    device.wait_for("Share this follow-up with the Agent");
    assert_eq!(
        std::fs::read_to_string(profile.join("native-invocations"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    device.input(b"send approved synthetic turn\ny\n");
    device.wait_for("Follow-up accepted.");
    let second_turn = wait_native(&client, &id, |snapshot| {
        snapshot
            .view
            .as_ref()
            .is_some_and(|view| view.agent_text.contains("Preview 2"))
    });
    assert_eq!(
        second_turn
            .view
            .unwrap()
            .displayed_follow_up_feedback
            .as_deref(),
        Some("approved synthetic turn")
    );
    device.input(b"show\n");
    device.wait_for("Preview 2");
    assert_eq!(
        std::fs::read_to_string(profile.join("native-invocations"))
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            format!("--session-id|{original_thread}"),
            format!("--resume|{original_thread}")
        ],
    );
    device.input(b"detach\n");
    assert_eq!(device.wait_exit(), 0);
    std::fs::write(profile.join("release-2"), "").unwrap();
    let ready = wait_native(&client, &id, |snapshot| {
        snapshot.can_prompt
            && snapshot
                .view
                .as_ref()
                .is_some_and(|view| view.completed_turns == 2)
    });
    let WorkspaceReply::Native {
        control: Some(control),
        ..
    } = request(
        &client,
        WorkspaceCommand::AttachNative {
            id: id.clone(),
            incarnation: ready.incarnation.clone(),
            view: "frontend-after-device".into(),
        },
    )
    .unwrap()
    else {
        panic!("explicit device detach must release the controller");
    };
    assert!(request(
        &client,
        WorkspaceCommand::ReadRunningNative {
            control: control.clone(),
            epoch: uuid::Uuid::new_v4(),
        },
    )
    .unwrap_err()
    .contains("runtime epoch"));
    assert!(request(
        &client,
        WorkspaceCommand::PromptRunningNative {
            control: control.clone(),
            epoch,
            sequence: ready.sequence - 1,
            operation: uuid::Uuid::new_v4().to_string(),
            text: NativeFollowUpText("stale synthetic turn".into()),
        }
    )
    .unwrap_err()
    .contains("native turn changed"));
    request(
        &client,
        WorkspaceCommand::ControlNative {
            control,
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::Finish),
        },
    )
    .unwrap();
    let stopped = wait_native(&client, &id, |snapshot| !snapshot.ownership_locked);
    assert!(stopped.runtime_epoch.is_none());
    assert!(list().is_empty());
    let mut historical = open(epoch);
    historical.wait_for("No running native Agent matches this runtime epoch");
    assert_eq!(historical.wait_exit(), 1);
    assert_eq!(
        std::fs::read_to_string(profile.join("native-invocations"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[test]
fn native_host_crash_preserves_history_and_refuses_surviving_owner() {
    use jterm_core::agent_task::{EvaTaskBinding, TaskBrief};

    let mut h = Harness::new();
    let mut launch = native_fixture(&h);
    let binding = EvaTaskBinding {
        operation_id: "op-22222222222222222222222222222222".into(),
        origin_host_id: "forge-original-window".into(),
        project_id: None,
        origin_revision: 5,
    };
    launch.task.source = None;
    launch.task.source_context = None;
    launch.task.brief =
        Some(TaskBrief::new("Review the fixture after explicit launch", None).unwrap());
    launch.task.eva_handoff = Some(binding.clone());
    let profile = launch.context.claude_home.clone();
    let id = task_id(&launch.namespace, &launch.task.id.to_string()).unwrap();
    let client = h.client();
    request(
        &client,
        WorkspaceCommand::StartNative {
            launch: Box::new(launch.clone()),
        },
    )
    .unwrap();
    let running = wait_native(&client, &id, |s| {
        s.view
            .as_ref()
            .is_some_and(|v| v.agent_text.contains("Preview 1"))
    });
    let pid: u32 = std::fs::read_to_string(profile.join("native-provider.pid"))
        .unwrap()
        .parse()
        .unwrap();
    h.host.kill().unwrap();
    h.host.wait().unwrap();
    assert!(process_live(pid));
    h.host = Command::new(host_executable())
        .arg("--jterm-session-host")
        .env("JTERM_WORKSPACE_STATE_DIR", &h.state)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(
            File::create(h.root.join("native-restarted-host-errors")).unwrap(),
        ))
        .spawn()
        .unwrap();
    let client = h.client();
    let recovered = wait_native(&client, &id, |s| s.interrupted);
    assert!(!recovered.live);
    assert!(!recovered.can_prompt);
    let result = request(
        &client,
        WorkspaceCommand::InspectEvaHandoff {
            id: Some(id.clone()),
            task_id: launch.task.id,
            binding,
        },
    )
    .unwrap();
    assert!(
        matches!(result, WorkspaceReply::EvaHandoff { evidence: Some(evidence) }
        if evidence.status.is_none() && evidence.validation.is_none())
    );
    assert!(recovered
        .view
        .as_ref()
        .unwrap()
        .pending_approvals
        .is_empty());
    let attach = request(
        &client,
        WorkspaceCommand::AttachNative {
            id: id.clone(),
            incarnation: running.incarnation,
            view: "after-crash".into(),
        },
    );
    assert!(
        attach.is_err(),
        "surviving provider was admitted as a second writer: {attach:?}"
    );
    request(
        &client,
        WorkspaceCommand::StartNative {
            launch: Box::new(launch),
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(profile.join("native-invocations"))
            .unwrap()
            .lines()
            .count(),
        1,
        "host restart repeated a model request"
    );
    let args = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap();
    assert!(String::from_utf8_lossy(&args).contains(h.root.to_string_lossy().as_ref()));
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

#[test]
fn native_remote_view_drop_detaches_without_stopping_the_runtime() {
    use jterm_core::agent_task::{AgentRuntimeManager, TaskManager};
    let h = Harness::new();
    let launch = native_fixture(&h);
    let id = task_id(&launch.namespace, &launch.task.id.to_string()).unwrap();
    let client = h.client();
    let control = match request(
        &client,
        WorkspaceCommand::StartNative {
            launch: Box::new(launch.clone()),
        },
    )
    .unwrap()
    {
        WorkspaceReply::Native {
            control: Some(control),
            ..
        } => control,
        reply => panic!("{reply:?}"),
    };
    let running = wait_native(&client, &id, |s| {
        s.view
            .as_ref()
            .is_some_and(|v| v.agent_text.contains("Preview 1"))
    });
    request(&client, WorkspaceCommand::DetachNative { control }).unwrap();
    let mut view = AgentRuntimeManager::hosted_with_client("observer", h.client());
    let mut tasks = TaskManager::new();
    let deadline = Instant::now() + Duration::from_secs(8);
    while view.snapshot(launch.task.id).is_none() {
        view.poll(&mut tasks, launch.policy);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    // A control action admits a fresh lease; policy is harmless to the worker.
    view.load_native_history(launch.task.id, false).unwrap();
    for _ in 0..10 {
        view.poll(&mut tasks, launch.policy);
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(view);
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let result = request(
            &client,
            WorkspaceCommand::AttachNative {
                id: id.clone(),
                incarnation: running.incarnation.clone(),
                view: "after-view-drop".into(),
            },
        );
        if matches!(
            result,
            Ok(WorkspaceReply::Native {
                control: Some(_),
                ..
            })
        ) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "closed view retained its control lease: {result:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        inspect_native(&client, &id).live,
        "dropping only the remote view stopped the provider"
    );
}

/// Isolated Xvfb acceptance setup. The provider is our local Python fixture;
/// no actual provider history, credentials, network or desktop is involved.
#[test]
#[ignore]
fn native_gui_acceptance_fixture() {
    let Ok(output) = std::env::var("JTERM_GUI_NATIVE_FIXTURE") else {
        return;
    };
    let h = Harness::new();
    let launch = native_fixture(&h);
    let profile = launch.context.claude_home.clone();
    let id = task_id(&launch.namespace, &launch.task.id.to_string()).unwrap();
    let client = h.client();
    let control = match request(
        &client,
        WorkspaceCommand::StartNative {
            launch: Box::new(launch.clone()),
        },
    )
    .unwrap()
    {
        WorkspaceReply::Native {
            control: Some(control),
            ..
        } => control,
        reply => panic!("{reply:?}"),
    };
    std::fs::write(profile.join("release-1"), "").unwrap();
    let ready = wait_native(&client, &id, |s| s.can_prompt);
    request(&client, WorkspaceCommand::DetachNative { control }).unwrap();
    std::fs::write(&output,serde_json::to_vec_pretty(&serde_json::json!({"state_dir":h.state,"profile":profile,"task_id":launch.task.id,"conversation_id":id,"thread_id":ready.view.unwrap().provider_thread_id,"repo":launch.task.repo_root,"worktree":launch.task.worktree_path})).unwrap()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(1800);
    let stop = PathBuf::from(format!("{output}.stop"));
    while Instant::now() < deadline && !stop.exists() {
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn native_redacted_source_evidence_never_enters_database_or_wal() {
    let h = Harness::new();
    let mut launch = native_fixture(&h);
    let secret = "synthetic-context-secret-123456";
    let context = launch.task.source_context.as_mut().unwrap();
    context.command = Some(format!("API_TOKEN={secret} false"));
    context.output_text = format!("API_TOKEN={secret}");
    let id = task_id(&launch.namespace, &launch.task.id.to_string()).unwrap();
    let client = h.client();
    request(
        &client,
        WorkspaceCommand::StartNative {
            launch: Box::new(launch),
        },
    )
    .unwrap();
    let snapshot = wait_native(&client, &id, |s| {
        s.view
            .as_ref()
            .is_some_and(|v| v.agent_text.contains("Preview 1"))
    });
    assert!(snapshot.validation_evidence_redacted);
    assert!(!snapshot.task.source_context.as_ref().unwrap().command_exact);
    for name in ["workspace.sqlite3", "workspace.sqlite3-wal"] {
        if let Ok(bytes) = std::fs::read(h.state.join(name)) {
            assert!(
                !bytes
                    .windows(secret.len())
                    .any(|part| part == secret.as_bytes()),
                "source secret was persisted to {name}"
            );
        }
    }
}
#[test]
fn native_prompt_receipt_reports_host_conflict_without_dispatching() {
    use jterm_core::agent_task::{AgentRuntimeManager, TaskManager};
    let h = Harness::new();
    let launch = native_fixture(&h);
    let profile = launch.context.claude_home.clone();
    let id = task_id(&launch.namespace, &launch.task.id.to_string()).unwrap();
    let client = h.client();
    request(
        &client,
        WorkspaceCommand::StartNative {
            launch: Box::new(launch.clone()),
        },
    )
    .unwrap();
    std::fs::write(profile.join("release-1"), "").unwrap();
    wait_native(&client, &id, |s| s.can_prompt);
    let mut view = AgentRuntimeManager::hosted_with_client("second-view", h.client());
    let mut tasks = TaskManager::new();
    let deadline = Instant::now() + Duration::from_secs(8);
    while view.snapshot(launch.task.id).is_none() {
        view.poll(&mut tasks, launch.policy);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    let receipt = uuid::Uuid::new_v4().to_string();
    view.prompt_native_tracked(
        &tasks,
        launch.task.id,
        "keep this rejected draft",
        launch.policy,
        receipt.clone(),
    )
    .unwrap();
    loop {
        view.poll(&mut tasks, launch.policy);
        if let Some(outcome) = view
            .take_prompt_outcomes()
            .into_iter()
            .find(|o| o.receipt == receipt)
        {
            assert!(outcome.result.is_err());
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        std::fs::read_to_string(profile.join("native-invocations"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}
#[test]
fn native_delayed_attach_rechecks_current_sharing_policy() {
    use jterm_core::agent_task::{AgentRuntimeManager, NativePromptPolicy, TaskManager};
    let h = Harness::new();
    let launch = native_fixture(&h);
    let profile = launch.context.claude_home.clone();
    let id = task_id(&launch.namespace, &launch.task.id.to_string()).unwrap();
    let client = h.client();
    let control = match request(
        &client,
        WorkspaceCommand::StartNative {
            launch: Box::new(launch.clone()),
        },
    )
    .unwrap()
    {
        WorkspaceReply::Native {
            control: Some(control),
            ..
        } => control,
        reply => panic!("{reply:?}"),
    };
    std::fs::write(profile.join("release-1"), "").unwrap();
    wait_native(&client, &id, |s| s.can_prompt);
    request(&client, WorkspaceCommand::DetachNative { control }).unwrap();
    let mut view = AgentRuntimeManager::hosted_with_client("policy-view", h.client());
    let mut tasks = TaskManager::new();
    let deadline = Instant::now() + Duration::from_secs(8);
    while view.snapshot(launch.task.id).is_none() {
        view.poll(&mut tasks, launch.policy);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    let receipt = uuid::Uuid::new_v4().to_string();
    view.prompt_native_tracked(
        &tasks,
        launch.task.id,
        "must stay local",
        launch.policy,
        receipt.clone(),
    )
    .unwrap();
    let revoked = NativePromptPolicy {
        share_command_context: false,
        redact_secrets: true,
    };
    loop {
        view.poll(&mut tasks, revoked);
        if let Some(outcome) = view
            .take_prompt_outcomes()
            .into_iter()
            .find(|o| o.receipt == receipt)
        {
            assert!(outcome.result.is_err());
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        std::fs::read_to_string(profile.join("native-invocations"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

fn stopped_native_for_validation(
    h: &Harness,
    command: &str,
) -> (NativeLaunch, ConversationId, NativeControlLease) {
    let mut launch = native_fixture(h);
    launch.task.source_context.as_mut().unwrap().command = Some(command.into());
    start_and_finish_native_fixture(h, launch)
}

fn start_and_finish_native_fixture(
    h: &Harness,
    launch: NativeLaunch,
) -> (NativeLaunch, ConversationId, NativeControlLease) {
    let id = task_id(&launch.namespace, &launch.task.id.to_string()).unwrap();
    let client = h.client();
    let control = match request(
        &client,
        WorkspaceCommand::StartNative {
            launch: Box::new(launch.clone()),
        },
    )
    .unwrap()
    {
        WorkspaceReply::Native {
            control: Some(control),
            ..
        } => control,
        reply => panic!("{reply:?}"),
    };
    std::fs::write(launch.context.claude_home.join("release-1"), "").unwrap();
    wait_native(&client, &id, |s| s.can_prompt);
    request(
        &client,
        WorkspaceCommand::ControlNative {
            control: control.clone(),
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::Finish),
        },
    )
    .unwrap();
    wait_native(&client, &id, |s| !s.ownership_locked);
    (launch, id, control)
}

#[test]
fn a_manual_acceptance_requires_the_current_inspected_worktree() {
    use jterm_core::agent_task::{TaskBrief, TaskStatus, TaskValidationStatus};

    let h = Harness::new();
    let mut launch = native_fixture(&h);
    launch.task.source = None;
    launch.task.source_context = None;
    launch.task.brief = Some(TaskBrief::new("Review the authored worktree", None).unwrap());
    let (launch, id, control) = start_and_finish_native_fixture(&h, launch);
    let client = h.client();
    let inspect = || {
        let WorkspaceReply::Result { report } =
            request(&client, WorkspaceCommand::InspectResult { id: id.clone() }).unwrap()
        else {
            panic!("expected worktree receipt")
        };
        report
    };
    let accept = |expected_sequence, fingerprint| {
        request(
            &client,
            WorkspaceCommand::ControlNative {
                control: control.clone(),
                operation: uuid::Uuid::new_v4().to_string(),
                action: Box::new(NativeAction::AcceptReviewedAt {
                    expected_sequence,
                    fingerprint,
                }),
            },
        )
    };
    let original = inspect();
    assert_eq!(original.run_id, control.incarnation);
    let original_fingerprint = original.current.unwrap().fingerprint;
    assert!(matches!(
        accept(original.source_sequence - 1, original_fingerprint.clone()),
        Err(error) if error.contains("Task changed")
    ));
    std::fs::write(launch.task.worktree_path.join("tracked"), "external edit").unwrap();
    let after = inspect_native(&client, &id);
    assert_eq!(after.task.status, TaskStatus::ReadyForReview);
    assert!(matches!(
        accept(after.sequence, original_fingerprint),
        Err(error) if error.contains("Worktree changed after inspection")
    ));
    let fresh = inspect();
    let reply = accept(fresh.source_sequence, fresh.current.unwrap().fingerprint).unwrap();
    assert!(matches!(reply, WorkspaceReply::Native { snapshot, .. }
        if snapshot.task.status == TaskStatus::Completed
            && snapshot.task.validation.status == TaskValidationStatus::NotRun));
}

#[test]
fn eva_handoff_draft_recovers_only_the_exact_persisted_association() {
    use jterm_core::agent_task::{
        EvaTaskBinding, NewTask, TaskBrief, TaskId, TaskManager, TaskStatus,
    };

    let mut h = Harness::new();
    let launch = native_fixture(&h);
    let task = launch.task;
    let new_task = NewTask {
        title: task.title,
        provider: task.provider,
        repo_root: task.repo_root,
        worktree_path: task.worktree_path,
        branch: task.branch,
        base_commit: task.base_commit,
        source_context: None,
    };
    let binding = EvaTaskBinding {
        operation_id: "op-11111111111111111111111111111111".into(),
        origin_host_id: "aether-original-window".into(),
        project_id: Some("project:fixture".into()),
        origin_revision: 7,
    };
    let brief = TaskBrief::new("Investigate the fixture under manual review", None).unwrap();
    let mut tasks = TaskManager::new();
    let task_id = tasks
        .create_from_eva(new_task.clone(), brief.clone(), binding.clone())
        .unwrap();
    assert!(tasks
        .create_from_eva(new_task, brief, binding.clone())
        .is_err());
    let draft = NativeDraft {
        namespace: launch.namespace,
        task: tasks.get(task_id).unwrap().clone(),
        source_profile: launch.context.claude_home,
    };
    let trace = draft.source_profile.join("native-invocations");
    let client = h.client();
    let WorkspaceReply::Native {
        snapshot,
        control: None,
    } = request(
        &client,
        WorkspaceCommand::SaveNativeDraft {
            draft: Box::new(draft.clone()),
        },
    )
    .unwrap()
    else {
        panic!("saving the handoff draft must not acquire control")
    };
    let id = snapshot.id.clone();
    let mut collision = draft;
    collision.task.id = TaskId::new();
    assert!(request(
        &client,
        WorkspaceCommand::SaveNativeDraft {
            draft: Box::new(collision)
        }
    )
    .is_err());
    drop(client);
    h.host.kill().unwrap();
    h.host.wait().unwrap();
    h.host = Command::new(host_executable())
        .arg("--jterm-session-host")
        .env("JTERM_WORKSPACE_STATE_DIR", &h.state)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let client = h.client();
    wait_native(&client, &id, |native| native.saved_draft);
    let inspect = |task_id, binding| {
        request(
            &client,
            WorkspaceCommand::InspectEvaHandoff {
                id: None,
                task_id,
                binding,
            },
        )
        .unwrap()
    };
    let inspect_operation = |binding| {
        request(
            &client,
            WorkspaceCommand::InspectEvaHandoffByOperation { binding },
        )
        .unwrap()
    };
    let WorkspaceReply::EvaHandoff {
        evidence: Some(evidence),
    } = inspect(task_id, binding.clone())
    else {
        panic!("the original handoff must still identify its saved task")
    };
    assert_eq!(evidence.task_id, task_id);
    assert_eq!(evidence.status, Some(TaskStatus::Created));
    assert!(evidence.sequence > snapshot.sequence);
    assert_ne!(evidence.incarnation, snapshot.incarnation);
    assert!(matches!(inspect_operation(binding.clone()),
        WorkspaceReply::EvaHandoff { evidence: Some(ref found) } if found == &evidence));
    assert!(matches!(
        inspect(TaskId::new(), binding.clone()),
        WorkspaceReply::EvaHandoff { evidence: None }
    ));
    for mismatched in [
        EvaTaskBinding {
            origin_host_id: "aether-other-window".into(),
            ..binding.clone()
        },
        EvaTaskBinding {
            project_id: None,
            ..binding.clone()
        },
        EvaTaskBinding {
            project_id: Some("project:other".into()),
            ..binding.clone()
        },
        EvaTaskBinding {
            operation_id: "op-22222222222222222222222222222222".into(),
            ..binding.clone()
        },
        EvaTaskBinding {
            origin_revision: binding.origin_revision + 1,
            ..binding
        },
    ] {
        assert!(
            matches!(
                inspect(task_id, mismatched.clone()),
                WorkspaceReply::EvaHandoff { evidence: None }
            ),
            "unexpected evidence for {mismatched:?}"
        );
        assert!(matches!(
            inspect_operation(mismatched),
            WorkspaceReply::EvaHandoff { evidence: None }
        ));
    }
    assert!(
        !trace.exists(),
        "association recovery must not start any provider"
    );
}

#[test]
fn native_terminal_eva_draft_requires_explicit_start_and_recovers_without_a_gui_receipt() {
    use jterm_core::agent_task::{EvaTaskBinding, NativePromptPolicy, TaskBrief, TaskStatus};

    let mut h = Harness::new();
    let launch = native_fixture(&h);
    let mut task = launch.task.clone();
    task.source = None;
    task.source_context = None;
    task.brief = Some(TaskBrief::new("Save this proposal for independent review", None).unwrap());
    let binding = EvaTaskBinding {
        operation_id: "op-33333333333333333333333333333333".into(),
        origin_host_id: "native-origin".into(),
        project_id: Some("project:fixture".into()),
        origin_revision: 15,
    };
    let mut draft = NativeDraft {
        namespace: launch.namespace.clone(),
        task,
        source_profile: launch.context.claude_home.clone(),
    };
    let trace = draft.source_profile.join("native-invocations");
    let client = h.client();
    assert!(request(
        &client,
        WorkspaceCommand::SaveEvaDraft {
            draft: Box::new(draft.clone())
        }
    )
    .is_err());
    draft.task.eva_handoff = Some(binding.clone());
    let save = WorkspaceCommand::SaveEvaDraft {
        draft: Box::new(draft),
    };
    let WorkspaceReply::Native {
        snapshot,
        control: None,
    } = request(&client, save.clone()).unwrap()
    else {
        panic!("saving the handoff must not acquire control");
    };
    assert!(
        !snapshot.saved_draft
            && !snapshot.live
            && !snapshot.preparing
            && !snapshot.ownership_locked
    );
    assert_eq!(snapshot.task.status, TaskStatus::Created);
    assert!(
        matches!(request(&client, save).unwrap(), WorkspaceReply::Native { snapshot: replay, control: None }
        if replay.id == snapshot.id && replay.sequence == snapshot.sequence)
    );
    drop(client);
    h.host.kill().unwrap();
    h.host.wait().unwrap();
    h.host = Command::new(host_executable())
        .arg("--jterm-session-host")
        .env("JTERM_WORKSPACE_STATE_DIR", &h.state)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let client = h.client();
    let restored = wait_native(&client, &snapshot.id, |value| {
        value.task.status == TaskStatus::Created
    });
    assert!(
        matches!(request(&client, WorkspaceCommand::InspectEvaHandoffByOperation { binding }).unwrap(),
        WorkspaceReply::EvaHandoff { evidence: Some(evidence) } if evidence.task_id == restored.task.id
            && evidence.status == Some(TaskStatus::Created))
    );
    assert!(!trace.exists());

    let WorkspaceReply::Native {
        control: Some(control),
        ..
    } = request(
        &client,
        WorkspaceCommand::AttachNative {
            id: restored.id.clone(),
            incarnation: restored.incarnation,
            view: "reopened-eva-draft".into(),
        },
    )
    .unwrap()
    else {
        panic!("explicit Start needs the exclusive control lease");
    };
    let start = |share_command_context| WorkspaceCommand::ControlNative {
        control: control.clone(),
        operation: uuid::Uuid::new_v4().to_string(),
        action: Box::new(NativeAction::Resume {
            context: launch.context.clone(),
            policy: NativePromptPolicy {
                share_command_context,
                redact_secrets: true,
            },
        }),
    };
    assert!(request(&client, start(false)).is_err());
    assert!(!trace.exists());
    request(&client, start(true)).unwrap();
    assert!(request(&client, start(true)).is_err());
    // Opening the fixture's append log creates it before the first write.
    wait_native(&client, &restored.id, |_| {
        std::fs::read_to_string(&trace).is_ok_and(|calls| calls.ends_with('\n'))
    });
    assert_eq!(std::fs::read_to_string(&trace).unwrap().lines().count(), 1);
}

#[test]
fn saved_native_draft_survives_restart_and_launches_once_after_queue_admission() {
    assert_durable_draft_queue_admission(false);
}

#[test]
fn eva_native_draft_survives_restart_and_launches_once_after_queue_admission() {
    assert_durable_draft_queue_admission(true);
}

#[test]
#[ignore = "requires the real Workspace-enabled jsh in JTERM_TEST_WORKSPACE_JSH"]
fn approved_eva_validation_pairs_real_jsh_with_the_supervised_operation() {
    use jterm_core::agent_task::{
        EvaTaskBinding, TaskBrief, TaskStatus, TaskValidationRecipe, TaskValidationStatus,
    };

    let jsh = std::env::var("JTERM_TEST_WORKSPACE_JSH").expect("absolute path to built jsh");
    let mut scenarios = vec![
        (
            "true",
            TaskValidationStatus::Passed,
            Some(0),
            false,
            jsh.as_str(),
            true,
        ),
        (
            "exit 7",
            TaskValidationStatus::Failed,
            Some(7),
            false,
            jsh.as_str(),
            true,
        ),
        (
            "exec /bin/true",
            TaskValidationStatus::Inconclusive,
            None,
            false,
            jsh.as_str(),
            false,
        ),
        (
            "true",
            TaskValidationStatus::Inconclusive,
            None,
            true,
            jsh.as_str(),
            false,
        ),
    ];
    let old_shell = std::env::var("JTERM_TEST_LEGACY_JSH").ok();
    if let Some(shell) = old_shell.as_deref() {
        scenarios.push((
            "true",
            TaskValidationStatus::Passed,
            Some(0),
            false,
            shell,
            false,
        ));
    }
    for (suffix, final_status, exit, fail_admission, shell, produces_receipt) in scenarios {
        let mut h = Harness::new();
        let mut launch = native_fixture(&h);
        let count = h.root.join("validation-count");
        let binding = EvaTaskBinding {
            operation_id: format!("op-{}", uuid::Uuid::new_v4().simple()),
            origin_host_id: "current-eva-host".into(),
            project_id: Some("project:fixture".into()),
            origin_revision: 81,
        };
        launch.task.source = None;
        launch.task.source_context = None;
        launch.task.eva_handoff = Some(binding.clone());
        launch.task.brief = Some(
            TaskBrief::new(
                "Verify the exact review recipe once",
                Some(
                    TaskValidationRecipe::new(
                        format!(
                            "printf 'private-recipe-marker\\n' >> '{}'; {suffix}",
                            count.display()
                        ),
                        shell,
                    )
                    .unwrap(),
                ),
            )
            .unwrap(),
        );
        let client = h.client();
        let WorkspaceReply::Native {
            snapshot: draft,
            control: None,
        } = request(
            &client,
            WorkspaceCommand::SaveEvaDraft {
                draft: Box::new(NativeDraft {
                    namespace: launch.namespace.clone(),
                    task: launch.task.clone(),
                    source_profile: launch.context.claude_home.clone(),
                }),
            },
        )
        .unwrap()
        else {
            panic!("saved Eva draft")
        };
        let id = draft.id;
        let proof = |client: &WorkspaceClient| {
            let WorkspaceReply::EvaHandoff {
                evidence: Some(evidence),
            } = request(
                client,
                WorkspaceCommand::InspectEvaHandoffWithShellValidation {
                    binding: binding.clone(),
                },
            )
            .unwrap()
            else {
                panic!("Eva must be able to inspect its exact approved operation")
            };
            assert_eq!(evidence.task_id, launch.task.id);
            assert_eq!(evidence.workspace_id, id);
            evidence
        };
        let export = |binding: &EvaTaskBinding| {
            let mut child = Command::new(HOST)
                .arg("--jterm-validation-events")
                .env("JTERM_WORKSPACE_STATE_DIR", &h.state)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            serde_json::to_writer(child.stdin.take().unwrap(), binding).unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice::<Vec<organism_contracts::EventEnvelope>>(&output.stdout)
                .unwrap()
        };
        assert!(export(&binding).is_empty());
        assert!(proof(&client).shell_validation.is_none());
        let WorkspaceReply::Native {
            control: Some(control),
            ..
        } = request(
            &client,
            WorkspaceCommand::AttachNative {
                id: id.clone(),
                incarnation: draft.incarnation,
                view: "native-eva-workspace-receipt".into(),
            },
        )
        .unwrap()
        else {
            panic!("explicit draft controller")
        };
        let action = |action, operation: uuid::Uuid| WorkspaceCommand::ControlNative {
            control: control.clone(),
            operation: operation.to_string(),
            action: Box::new(action),
        };
        request(
            &client,
            action(
                NativeAction::Resume {
                    context: launch.context.clone(),
                    policy: launch.policy,
                },
                uuid::Uuid::new_v4(),
            ),
        )
        .unwrap();
        std::fs::write(launch.context.claude_home.join("release-1"), "").unwrap();
        wait_native(&client, &id, |snapshot| snapshot.can_prompt);
        request(&client, action(NativeAction::Finish, uuid::Uuid::new_v4())).unwrap();
        let ready = wait_native(&client, &id, |snapshot| {
            !snapshot.ownership_locked && snapshot.task.status == TaskStatus::ReadyForReview
        });
        let operation = uuid::Uuid::new_v4();
        let validate = action(
            NativeAction::Validate {
                expected_sequence: ready.sequence,
            },
            operation,
        );
        let db = rusqlite::Connection::open(h.state.join("workspace.sqlite3")).unwrap();
        let block_receipt_commit = exit == Some(0) && produces_receipt;
        if block_receipt_commit {
            db.execute_batch(
                "CREATE TRIGGER block_validation_receipt BEFORE UPDATE ON native_jobs
                WHEN json_type(NEW.snapshot, '$.validation.shell_validation') = 'object'
                BEGIN SELECT RAISE(FAIL, 'injected validation settlement failure'); END;",
            )
            .unwrap();
        }
        if fail_admission {
            db.execute_batch(
                "CREATE TRIGGER fail_validation_admission BEFORE UPDATE ON native_jobs
                WHEN json_extract(NEW.snapshot, '$.validation.preparing') = 1
                BEGIN SELECT RAISE(FAIL, 'injected validation admission failure'); END;",
            )
            .unwrap();
            let error = request(&client, validate.clone()).unwrap_err();
            assert!(
                error.contains("injected validation admission failure"),
                "{error}"
            );
        } else {
            request(&client, validate.clone()).unwrap();
        }
        if block_receipt_commit {
            let started = wait_native(&client, &id, |snapshot| {
                snapshot
                    .validation
                    .as_ref()
                    .is_some_and(|run| run.terminal.is_some())
            });
            let terminal = started.validation.unwrap().terminal.unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if matches!(request(&client, WorkspaceCommand::Runtime { id: terminal.id.clone() }),
                    Ok(WorkspaceReply::Runtime { snapshot }) if snapshot.cleanup_verified && snapshot.exit_code == Some(0))
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "the original validation PTY never stopped"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(inspect_native(&client, &id).ownership_locked);
            assert!(proof(&client).shell_validation.is_none());
            request(&client, validate.clone()).unwrap();
            assert_eq!(
                std::fs::read_to_string(&count).unwrap(),
                "private-recipe-marker\n"
            );
            db.execute_batch("DROP TRIGGER block_validation_receipt;")
                .unwrap();
        }
        let settled = wait_native(&client, &id, |snapshot| {
            !snapshot.ownership_locked && snapshot.task.validation.status == final_status
        });
        assert_eq!(settled.task.validation.exit_code, exit);
        let evidence = proof(&client);
        assert_eq!(evidence.validation, Some(final_status));
        assert_eq!(
            evidence
                .shell_validation
                .as_ref()
                .map(|receipt| receipt.exit_code),
            exit.filter(|_| produces_receipt)
        );
        if let Some(receipt) = &evidence.shell_validation {
            assert_eq!(receipt.schema_version, 1);
            assert_eq!(receipt.origin_operation_id, binding.operation_id);
            assert_eq!(receipt.validation_operation_id, operation);
            assert_eq!(receipt.validation_attempt, 1);
            assert_eq!(receipt.run_id, settled.validation.as_ref().unwrap().run_id);
            assert!(receipt.started_at_ms > 0 && receipt.completed_at_ms >= receipt.started_at_ms);
        }
        let events = export(&binding);
        if produces_receipt {
            let [start, finish, bound] = events.as_slice() else {
                panic!("expected three linked events")
            };
            let shell = evidence.shell_validation.as_ref().unwrap();
            let source_id = format!("jsh:{0}:{0}:1:{1}", shell.run_id, shell.started_at_ms);
            assert_eq!(start.event_id, format!("{source_id}:start"));
            assert_eq!(finish.event_id, format!("{source_id}:finish"));
            assert_eq!(start.timestamp, shell.started_at_ms);
            assert_eq!(finish.timestamp, shell.completed_at_ms);
            assert_eq!(finish.causation_id.as_ref(), Some(&start.event_id));
            assert_eq!(bound.causation_id.as_ref(), Some(&finish.event_id));
            assert_eq!(bound.correlation_id, binding.operation_id);
            assert_eq!(bound.operation_id, Some(operation.to_string()));
            assert_eq!(bound.task_id, Some(launch.task.id.to_string()));
            assert_eq!(bound.workspace_id.as_deref(), Some(id.0.as_str()));
            assert_eq!(bound.session_id.as_deref(), Some(shell.run_id.as_str()));
            assert_eq!(bound.payload["exit_code"], shell.exit_code);
            assert_eq!(
                bound.payload["validation_attempt"],
                shell.validation_attempt
            );
            for event in &events {
                event.validate().unwrap();
            }
            let encoded = serde_json::to_string(&events).unwrap();
            assert!(!encoded.contains("private-recipe-marker") && !encoded.contains("sha256:"));
        } else {
            assert!(events.is_empty());
        }
        let wire = serde_json::to_string(&evidence).unwrap();
        assert!(!wire.contains("private-recipe-marker") && !wire.contains("sha256:"));
        let legacy = request(
            &client,
            WorkspaceCommand::InspectEvaHandoffByOperation {
                binding: binding.clone(),
            },
        )
        .unwrap();
        assert!(!serde_json::to_string(&legacy)
            .unwrap()
            .contains("shell_validation"));
        let wrong_project = EvaTaskBinding {
            project_id: Some("project:foreign".into()),
            ..binding.clone()
        };
        assert!(export(&wrong_project).is_empty());
        assert!(matches!(
            request(
                &client,
                WorkspaceCommand::InspectEvaHandoffWithShellValidation {
                    binding: wrong_project,
                }
            )
            .unwrap(),
            WorkspaceReply::EvaHandoff { evidence: None }
        ));
        request(&client, validate).unwrap();
        let expected_count = (!fail_admission).then_some("private-recipe-marker\n");
        assert_eq!(
            std::fs::read_to_string(&count).ok().as_deref(),
            expected_count
        );
        assert_eq!(proof(&client).shell_validation, evidence.shell_validation);
        drop(client);
        h.host.kill().unwrap();
        h.host.wait().unwrap();
        h.host = Command::new(host_executable())
            .arg("--jterm-session-host")
            .env("JTERM_WORKSPACE_STATE_DIR", &h.state)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let restored = h.client();
        wait_native(&restored, &id, |snapshot| {
            snapshot.incarnation != evidence.incarnation
        });
        assert_eq!(proof(&restored).shell_validation, evidence.shell_validation);
        assert_eq!(export(&binding), events);
        assert_eq!(
            std::fs::read_to_string(count).ok().as_deref(),
            expected_count
        );
    }
}

fn assert_durable_draft_queue_admission(eva: bool) {
    use jterm_core::agent_task::{NativePromptPolicy, TaskBrief, TaskId, TaskStatus};

    let mut h = Harness::new();
    let launch = native_fixture(&h);
    let mut task = launch.task.clone();
    task.source = None;
    task.source_context = None;
    task.brief =
        Some(TaskBrief::new("Queue fixture without provider until explicit launch", None).unwrap());
    if eva {
        task.eva_handoff = Some(jterm_core::agent_task::EvaTaskBinding {
            operation_id: "op-44444444444444444444444444444444".into(),
            origin_host_id: "native-origin".into(),
            project_id: Some("project:fixture".into()),
            origin_revision: 21,
        });
    }
    let draft = NativeDraft {
        namespace: launch.namespace.clone(),
        task,
        source_profile: launch.context.claude_home.clone(),
    };
    let provider_trace = draft.source_profile.join("native-invocations");
    let save = if eva {
        WorkspaceCommand::SaveEvaDraft {
            draft: Box::new(draft.clone()),
        }
    } else {
        WorkspaceCommand::SaveNativeDraft {
            draft: Box::new(draft.clone()),
        }
    };
    let client = h.client();
    let native_catalog_hint = h.state.join("run/native-catalog.changed");
    assert!(std::fs::read(&native_catalog_hint).unwrap().is_empty());
    let WorkspaceReply::Native {
        snapshot,
        control: None,
    } = request(&client, save.clone()).unwrap()
    else {
        panic!("saved draft must not claim a provider or control")
    };
    assert_eq!(std::fs::read(&native_catalog_hint).unwrap(), [0]);
    let id = snapshot.id.clone();
    let incarnation = snapshot.incarnation.clone();
    assert!(
        snapshot.saved_draft != eva
            && !snapshot.preparing
            && !snapshot.live
            && !snapshot.ownership_locked
    );
    assert!(snapshot.can_launch_authored_draft());
    let mut invalid = (*snapshot).clone();
    invalid.review_baseline = None;
    assert!(!invalid.can_launch_authored_draft());
    invalid = (*snapshot).clone();
    invalid.task.runtime_kind = jterm_core::agent_task::TaskRuntimeKind::Native;
    assert!(!invalid.can_launch_authored_draft());
    invalid = (*snapshot).clone();
    invalid.task.brief = None;
    assert!(!invalid.can_launch_authored_draft());
    invalid = (*snapshot).clone();
    invalid.preparing = true;
    assert!(!invalid.can_launch_authored_draft());
    if eva {
        invalid = (*snapshot).clone();
        invalid.task.eva_handoff.as_mut().unwrap().operation_id = "invalid".into();
        assert!(!invalid.can_launch_authored_draft());
        invalid = (*snapshot).clone();
        invalid.task.eva_handoff = None;
        assert!(!invalid.can_launch_authored_draft());
    }
    let WorkspaceReply::Native {
        snapshot: replay,
        control: None,
    } = request(&client, save.clone()).unwrap()
    else {
        panic!("replay changed draft admission")
    };
    assert_eq!(
        (replay.id, replay.incarnation, replay.sequence),
        (id.clone(), incarnation.clone(), snapshot.sequence)
    );
    let mut dependency = draft.clone();
    dependency.task.id = TaskId::new();
    dependency.task.eva_handoff = None;
    dependency.task.title = "Pending dependency".into();
    let dependency_id = task_id(&dependency.namespace, &dependency.task.id.to_string()).unwrap();
    request(
        &client,
        WorkspaceCommand::SaveNativeDraft {
            draft: Box::new(dependency),
        },
    )
    .unwrap();
    let set_queue = |client: &WorkspaceClient, revision, dependencies| {
        request(
            client,
            WorkspaceCommand::QueueUpdate {
                update: WorkspaceQueueUpdate {
                    expected_revision: revision,
                    change: WorkspaceQueueChange::Upsert {
                        intent: WorkspaceQueueIntent {
                            id: id.clone(),
                            dependencies,
                            location: WorkspaceExecutionLocation::Local,
                        },
                    },
                },
            },
        )
    };
    request(
        &client,
        WorkspaceCommand::QueueUpdate {
            update: WorkspaceQueueUpdate {
                expected_revision: 0,
                change: WorkspaceQueueChange::UpsertBatch {
                    intents: vec![
                        WorkspaceQueueIntent {
                            id: id.clone(),
                            dependencies: vec![dependency_id.clone()],
                            location: WorkspaceExecutionLocation::Local,
                        },
                        WorkspaceQueueIntent {
                            id: dependency_id.clone(),
                            dependencies: vec![],
                            location: WorkspaceExecutionLocation::Local,
                        },
                    ],
                },
            },
        },
    )
    .unwrap();
    assert!(!provider_trace.exists());
    drop(client);

    h.host.kill().unwrap();
    h.host.wait().unwrap();
    h.host = Command::new(host_executable())
        .arg("--jterm-session-host")
        .env("JTERM_WORKSPACE_STATE_DIR", &h.state)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let client = h.client();
    let restored = wait_native(&client, &id, |native| native.can_launch_authored_draft());
    assert_ne!(restored.incarnation, incarnation);
    assert_eq!(restored.task.status, TaskStatus::Created);
    let WorkspaceReply::Queue { snapshot } =
        request(&client, WorkspaceCommand::QueueSnapshot).unwrap()
    else {
        panic!("queue snapshot")
    };
    assert_eq!(snapshot.revision, 1);
    assert_eq!(snapshot.entries.len(), 2);
    let queued_draft = snapshot
        .entries
        .iter()
        .find(|entry| entry.intent.id == id)
        .unwrap();
    assert_eq!(queued_draft.intent.dependencies, vec![dependency_id]);
    let WorkspaceReply::Native {
        control: Some(control),
        ..
    } = request(
        &client,
        WorkspaceCommand::AttachNative {
            id: id.clone(),
            incarnation: restored.incarnation,
            view: "reopened-draft".into(),
        },
    )
    .unwrap()
    else {
        panic!("draft control")
    };
    let issue = |action| WorkspaceCommand::ControlNative {
        control: control.clone(),
        operation: uuid::Uuid::new_v4().to_string(),
        action: Box::new(action),
    };
    let start = |sequence, revision, consent| {
        issue(NativeAction::LaunchDraft {
            expected_sequence: sequence,
            expected_queue_revision: revision,
            context: launch.context.clone(),
            policy: NativePromptPolicy {
                share_command_context: consent,
                redact_secrets: true,
            },
        })
    };
    if !eva {
        assert!(matches!(
            request(&client, issue(NativeAction::Resume { context: launch.context.clone(), policy: launch.policy })),
            Err(error) if error.contains("through the task queue")
        ));
    }
    let current = inspect_native(&client, &id);
    assert!(matches!(
        request(&client, start(current.sequence, 1, true)),
        Err(error) if error.contains("explicitly accepted")
    ));
    set_queue(&client, 1, vec![]).unwrap();
    let current = inspect_native(&client, &id);
    assert!(matches!(request(&client, start(current.sequence, 1, true)),
        Err(error) if error.contains("queue changed")));
    let current = inspect_native(&client, &id);
    assert!(
        matches!(request(&client, start(current.sequence, 2, false)),
        Err(error) if error.contains("Confirm sharing"))
    );
    assert!(!provider_trace.exists());
    let current = inspect_native(&client, &id);
    let admit = start(current.sequence, 2, true);
    request(&client, admit.clone()).unwrap();
    wait_native(&client, &id, |native| {
        native.live && provider_trace.metadata().is_ok_and(|file| file.len() > 0)
    });
    request(&client, admit).unwrap();
    assert!(!inspect_native(&client, &id).saved_draft);
    assert!(!inspect_native(&client, &id).can_launch_authored_draft());
    assert_eq!(
        std::fs::read_to_string(&provider_trace)
            .unwrap()
            .lines()
            .count(),
        1
    );
    std::fs::write(launch.context.claude_home.join("release-1"), "").unwrap();
    wait_native(&client, &id, |native| native.can_prompt);
    request(&client, issue(NativeAction::Finish)).unwrap();
    wait_native(&client, &id, |native| !native.ownership_locked);
}

#[test]
fn workspace_v2_search_and_handoff_preserve_exact_evidence_without_starting_a_provider() {
    let h = Harness::new();
    let client = h.client();
    let WorkspaceReply::Chat { chat } = request(
        &client,
        WorkspaceCommand::CreateChat {
            title: "Unicode material".into(),
        },
    )
    .unwrap() else {
        panic!("chat")
    };
    let id = chat.row.id;
    request(
        &client,
        WorkspaceCommand::IndexText {
            documents: vec![WorkspaceTextDocument {
                conversation: id.clone(),
                event_id: "external:fixture:1".into(),
                revision: "fixture-r1".into(),
                source: SearchSource::ImportedHistory,
                message_sequence: None,
                text: "中文 evidence for a new task".into(),
                truncated: false,
            }],
        },
    )
    .unwrap();
    let WorkspaceReply::Search { page } = request(
        &client,
        WorkspaceCommand::Search {
            request: WorkspaceSearchRequest {
                query: "中文".into(),
                conversation: Some(id.clone()),
                limit: 10,
                ..Default::default()
            },
        },
    )
    .unwrap() else {
        panic!("search")
    };
    assert_eq!(page.hits.len(), 1);
    let hit = &page.hits[0];
    let WorkspaceReply::SearchDocument { document } = request(
        &client,
        WorkspaceCommand::ReadSearchDocument {
            conversation: id.clone(),
            event_id: hit.anchor.event_id.clone(),
            revision: hit.anchor.revision.clone(),
        },
    )
    .unwrap() else {
        panic!("document")
    };
    let mut context = WorkspaceContext::empty(id.clone());
    context.goal = "Review the indexed evidence".into();
    context.materials.push(WorkspaceMaterial {
        id: "material-1".into(),
        label: "Selected excerpt".into(),
        kind: MaterialKind::ConversationExcerpt,
        text: document.text,
        source: Some(WorkspaceMaterialSource {
            conversation: id.clone(),
            event_id: document.event_id,
            revision: document.revision,
        }),
        truncated: false,
    });
    let WorkspaceReply::Context { context } = request(
        &client,
        WorkspaceCommand::SaveContext {
            id: id.clone(),
            expected_revision: 0,
            context,
        },
    )
    .unwrap() else {
        panic!("context")
    };
    let WorkspaceReply::Handoff { packet } = request(
        &client,
        WorkspaceCommand::BuildHandoff {
            id: id.clone(),
            expected_revision: context.revision,
            target_provider: "Claude".into(),
        },
    )
    .unwrap() else {
        panic!("handoff")
    };
    assert!(packet.body.contains("Claude (new conversation)"));
    assert!(packet.body.contains("external:fixture:1 @ fixture-r1"));
    assert!(
        !h.trace.exists(),
        "Reading or preparing material started a provider"
    );
    let WorkspaceReply::CatalogPage { total, .. } = request(
        &client,
        WorkspaceCommand::CatalogPage {
            before: None,
            limit: 10,
        },
    )
    .unwrap() else {
        panic!("catalog")
    };
    assert_eq!(
        total, 1,
        "Handoff preview created an implicit target conversation"
    );
}

#[test]
fn reviewed_context_checks_saved_revision_owner_scope_and_current_source_without_dispatch() {
    use jterm_core::agent_task::TaskBrief;
    let h = Harness::new();
    let client = h.client();
    let launch = native_fixture(&h);
    let mut task = launch.task.clone();
    task.source = None;
    task.source_context = None;
    task.brief = Some(TaskBrief::new("Review saved project materials", None).unwrap());
    let WorkspaceReply::Native { snapshot, .. } = request(
        &client,
        WorkspaceCommand::SaveNativeDraft {
            draft: Box::new(NativeDraft {
                namespace: launch.namespace.clone(),
                task,
                source_profile: launch.context.claude_home.clone(),
            }),
        },
    )
    .unwrap() else {
        panic!("native draft")
    };
    let id = snapshot.id.clone();
    let cwd = snapshot.row().cwd;
    let mut repository =
        WorkspaceMissionRepository::new("beamiter/fixture", &launch.task.repo_root).unwrap();
    repository.tasks.push(WorkspaceMissionTaskRef {
        conversation: id.clone(),
        task_id: snapshot.task.id,
        run_id: snapshot.incarnation.clone(),
        source_sequence: snapshot.sequence,
    });
    let mut mission = WorkspaceMission::new("Current project", "Review its materials");
    mission.repositories.push(repository);
    let WorkspaceReply::Mission { mission, .. } = request(
        &client,
        WorkspaceCommand::SaveMission {
            expected_revision: 0,
            mission,
        },
    )
    .unwrap() else {
        panic!("saved project")
    };
    let read = |revision, cwd: String| WorkspaceCommand::ReadReviewedContext {
        id: id.clone(),
        expected_revision: revision,
        expected_cwd: cwd,
        expected_mission: mission.id.clone(),
        expected_mission_revision: mission.revision,
        expected_incarnation: snapshot.incarnation.clone(),
    };
    assert!(request(&client, read(0, cwd.clone())).is_err());
    let mut document = WorkspaceTextDocument {
        conversation: id.clone(),
        event_id: "external:reviewed-material".into(),
        revision: "source-v1".into(),
        source: SearchSource::ImportedHistory,
        message_sequence: None,
        text: "Exact reviewed source".into(),
        truncated: false,
    };
    request(
        &client,
        WorkspaceCommand::IndexText {
            documents: vec![document.clone()],
        },
    )
    .unwrap();
    let mut context = WorkspaceContext::empty(id.clone());
    context.materials.push(WorkspaceMaterial {
        id: "material".into(),
        label: "Project evidence".into(),
        kind: MaterialKind::ConversationExcerpt,
        text: document.text.clone(),
        source: Some(WorkspaceMaterialSource {
            conversation: id.clone(),
            event_id: document.event_id.clone(),
            revision: document.revision.clone(),
        }),
        truncated: false,
    });
    context.constraints = "x".repeat(
        WORKSPACE_CONTEXT_BYTES
            - context.materials[0].label.len()
            - context.materials[0].text.len(),
    );
    let WorkspaceReply::Context { context: saved } = request(
        &client,
        WorkspaceCommand::SaveContext {
            id: id.clone(),
            expected_revision: 0,
            context,
        },
    )
    .unwrap() else {
        panic!("saved context")
    };
    assert!(request(&client, read(1, format!("{cwd}/other-project"))).is_err());
    assert!(request(&client, read(2, cwd.clone())).is_err());
    let mut wrong_run = read(1, cwd.clone());
    if let WorkspaceCommand::ReadReviewedContext {
        expected_incarnation,
        ..
    } = &mut wrong_run
    {
        *expected_incarnation = "another-run".into();
    }
    assert!(request(&client, wrong_run).is_err());
    let foreign = WorkspaceMission::new("Another project", "Other materials");
    let WorkspaceReply::Mission {
        mission: foreign, ..
    } = request(
        &client,
        WorkspaceCommand::SaveMission {
            expected_revision: 0,
            mission: foreign,
        },
    )
    .unwrap()
    else {
        panic!("foreign project")
    };
    let mut wrong_project = read(1, cwd.clone());
    if let WorkspaceCommand::ReadReviewedContext {
        expected_mission, ..
    } = &mut wrong_project
    {
        *expected_mission = foreign.id;
    }
    assert!(request(&client, wrong_project).is_err());
    let mut wrong_project_revision = read(1, cwd.clone());
    if let WorkspaceCommand::ReadReviewedContext {
        expected_mission_revision,
        ..
    } = &mut wrong_project_revision
    {
        *expected_mission_revision += 1;
    }
    assert!(request(&client, wrong_project_revision).is_err());
    let WorkspaceReply::Context { context: reviewed } =
        request(&client, read(1, cwd.clone())).unwrap()
    else {
        panic!("reviewed context")
    };
    assert_eq!(reviewed, saved);
    // An updated source event invalidates the saved packet even though its
    // own revision has not changed. It must be reviewed again by its owner.
    document.revision = "source-v2".into();
    document.text = "Changed source evidence".into();
    request(
        &client,
        WorkspaceCommand::IndexText {
            documents: vec![document],
        },
    )
    .unwrap();
    assert!(request(&client, read(1, cwd.clone())).is_err());
    let mut unlinked = mission.clone();
    unlinked.repositories[0].tasks.clear();
    request(
        &client,
        WorkspaceCommand::SaveMission {
            expected_revision: mission.revision,
            mission: unlinked,
        },
    )
    .unwrap();
    assert!(matches!(request(&client, read(1, cwd.clone())),
        Err(error) if error.contains("Project membership")));
    let WorkspaceReply::Native {
        control: Some(control),
        snapshot: current,
    } = request(
        &client,
        WorkspaceCommand::AttachNative {
            id: id.clone(),
            incarnation: snapshot.incarnation.clone(),
            view: "context-review".into(),
        },
    )
    .unwrap()
    else {
        panic!("task control")
    };
    request(
        &client,
        WorkspaceCommand::ControlNative {
            control,
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::MutateTask {
                expected_sequence: current.sequence,
                mutation: NativeTaskMutation::Archive,
            }),
        },
    )
    .unwrap();
    assert!(matches!(request(&client, read(1, cwd)),
        Err(error) if error.contains("scope changed")));
    assert!(!h.trace.exists(), "Reading materials started a provider");
    assert!(!launch
        .context
        .claude_home
        .join("native-invocations")
        .exists());
    let WorkspaceReply::CatalogPage { total, .. } = request(
        &client,
        WorkspaceCommand::CatalogPage {
            before: None,
            limit: 10,
        },
    )
    .unwrap() else {
        panic!("catalog")
    };
    assert_eq!(total, 1, "Reading materials created a conversation");
}

#[test]
fn validation_result_is_bound_to_current_worktree_and_stale_acceptance_is_rejected() {
    use jterm_core::agent_task::{TaskStatus, TaskValidationStatus};
    let h = Harness::new();
    let (launch, id, control) = stopped_native_for_validation(&h, "printf validation-ok");
    let client = h.client();
    let start_validation = |sequence| WorkspaceCommand::ControlNative {
        control: control.clone(),
        operation: uuid::Uuid::new_v4().to_string(),
        action: Box::new(NativeAction::Validate {
            expected_sequence: sequence,
        }),
    };
    request(
        &client,
        start_validation(inspect_native(&client, &id).sequence),
    )
    .unwrap();
    let passed = wait_native(&client, &id, |snapshot| {
        snapshot.task.validation.status == TaskValidationStatus::Passed
            && !snapshot.ownership_locked
    });
    assert!(
        passed
            .validation
            .as_ref()
            .unwrap()
            .evidence
            .as_ref()
            .unwrap()
            .unchanged_after_run
    );
    let WorkspaceReply::Result { report } =
        request(&client, WorkspaceCommand::InspectResult { id: id.clone() }).unwrap()
    else {
        panic!("result")
    };
    assert!(report.validation_current);
    std::fs::write(
        launch.task.worktree_path.join("tracked"),
        "external modification after validation",
    )
    .unwrap();
    let WorkspaceReply::Result { report } =
        request(&client, WorkspaceCommand::InspectResult { id: id.clone() }).unwrap()
    else {
        panic!("result")
    };
    assert!(!report.validation_current);
    assert!(report
        .current
        .as_ref()
        .unwrap()
        .diff
        .contains("external modification"));
    let accept = |sequence| WorkspaceCommand::ControlNative {
        control: control.clone(),
        operation: uuid::Uuid::new_v4().to_string(),
        action: Box::new(NativeAction::MutateTask {
            expected_sequence: sequence,
            mutation: NativeTaskMutation::Complete,
        }),
    };
    assert!(request(&client, accept(passed.sequence)).is_err());
    let stale = inspect_native(&client, &id);
    assert_eq!(
        stale.task.validation.status,
        TaskValidationStatus::Inconclusive
    );
    assert_eq!(stale.task.status, TaskStatus::ReadyForReview);
    request(&client, start_validation(stale.sequence)).unwrap();
    let passed = wait_native(&client, &id, |snapshot| {
        snapshot.task.validation.status == TaskValidationStatus::Passed
            && !snapshot.ownership_locked
    });
    request(&client, accept(passed.sequence)).unwrap();
    assert_eq!(
        inspect_native(&client, &id).task.status,
        TaskStatus::Completed
    );
}

#[test]
fn hosted_validation_detaches_replays_output_and_requires_controlled_acceptance() {
    use jterm_core::agent_task::{TaskStatus, TaskValidationStatus};
    let h = Harness::new();
    let gate = h.root.join("allow-validation-finish");
    let command=format!("printf validation-started; while ! test -f '{}'; do sleep 0.02; done; printf validation-finished",gate.display());
    let (_launch, id, control) = stopped_native_for_validation(&h, &command);
    let client = h.client();
    let snapshot = inspect_native(&client, &id);
    let operation = uuid::Uuid::new_v4().to_string();
    let start = WorkspaceCommand::ControlNative {
        control: control.clone(),
        operation,
        action: Box::new(NativeAction::Validate {
            expected_sequence: snapshot.sequence,
        }),
    };
    request(&client, start.clone()).unwrap();
    request(&client, start).unwrap();
    let running = wait_native(&client, &id, |s| {
        s.validation
            .as_ref()
            .is_some_and(|v| v.terminal.is_some() && v.output.contains("validation-started"))
    });
    assert!(running.ownership_locked);
    assert_eq!(
        running.task.validation.status,
        TaskValidationStatus::Running
    );
    let terminal = running.validation.unwrap().terminal.unwrap();
    let runtime = match request(
        &client,
        WorkspaceCommand::Runtime {
            id: terminal.id.clone(),
        },
    )
    .unwrap()
    {
        WorkspaceReply::Runtime { snapshot } => snapshot,
        reply => panic!("{reply:?}"),
    };
    let attach = |terminal: &OwnedTerminalDescriptor| {
        let mut command = Command::new(host_executable());
        command
            .args([
                "--jterm-owned-attach",
                &serde_json::to_string(terminal).unwrap(),
            ])
            .env("JTERM_WORKSPACE_STATE_DIR", &h.state)
            .current_dir(&terminal.cwd);
        Terminal::spawn(command)
    };
    let mut view = attach(&terminal);
    view.wait_for("validation-started");
    view.child.terminate_group().unwrap();
    view.wait_exit();
    let after = inspect_native(&client, &id);
    assert_eq!(after.task.validation.status, TaskValidationStatus::Running);
    let same = match request(
        &client,
        WorkspaceCommand::Runtime {
            id: terminal.id.clone(),
        },
    )
    .unwrap()
    {
        WorkspaceReply::Runtime { snapshot } => snapshot,
        _ => unreachable!(),
    };
    assert_eq!(same.pid, runtime.pid);
    assert!(request(
        &client,
        WorkspaceCommand::ControlNative {
            control: control.clone(),
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::MutateTask {
                expected_sequence: after.sequence,
                mutation: NativeTaskMutation::Complete
            })
        }
    )
    .is_err());
    std::fs::write(&gate, "").unwrap();
    let done = wait_native(&client, &id, |s| {
        s.task.validation.status == TaskValidationStatus::Passed && !s.ownership_locked
    });
    assert!(done
        .validation
        .as_ref()
        .unwrap()
        .output
        .contains("validation-finished"));
    let mut replay = attach(&terminal);
    replay.wait_for("validation-finished");
    replay.wait_for("Validation exited:");
    replay.input(b"\x04");
    assert_eq!(replay.wait_exit(), 0);
    let mut stale = terminal.clone();
    stale.epoch = uuid::Uuid::new_v4().to_string();
    let mut rejected = attach(&stale);
    rejected.wait_for("Stale owned runtime epoch");
    assert_ne!(rejected.wait_exit(), 0);
    let accepted = request(
        &client,
        WorkspaceCommand::ControlNative {
            control: control.clone(),
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::MutateTask {
                expected_sequence: done.sequence,
                mutation: NativeTaskMutation::Complete,
            }),
        },
    )
    .unwrap();
    let sequence = match accepted {
        WorkspaceReply::Native { snapshot, .. } => {
            assert_eq!(snapshot.task.status, TaskStatus::Completed);
            snapshot.sequence
        }
        _ => unreachable!(),
    };
    assert!(
        request(
            &client,
            WorkspaceCommand::ControlNative {
                control: control.clone(),
                operation: uuid::Uuid::new_v4().to_string(),
                action: Box::new(NativeAction::MutateTask {
                    expected_sequence: done.sequence,
                    mutation: NativeTaskMutation::Archive
                })
            }
        )
        .is_err(),
        "stale lifecycle CAS was accepted"
    );
    let current = inspect_native(&client, &id);
    assert!(current.sequence >= sequence);
    request(
        &client,
        WorkspaceCommand::ControlNative {
            control: control.clone(),
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::MutateTask {
                expected_sequence: current.sequence,
                mutation: NativeTaskMutation::Archive,
            }),
        },
    )
    .unwrap();
    let rows = match request(&client, WorkspaceCommand::Refresh).unwrap() {
        WorkspaceReply::Catalog { rows } => rows,
        _ => unreachable!(),
    };
    assert!(rows.iter().find(|row| row.id == id).unwrap().archived);
    let archived = inspect_native(&client, &id);
    request(
        &client,
        WorkspaceCommand::ControlNative {
            control,
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::MutateTask {
                expected_sequence: archived.sequence,
                mutation: NativeTaskMutation::Restore,
            }),
        },
    )
    .unwrap();
    assert_eq!(
        inspect_native(&client, &id).task.status,
        TaskStatus::Completed
    );
}

fn stopped_native_validation_fixture(
    command: String,
) -> (
    Harness,
    WorkspaceClient,
    ConversationId,
    NativeControlLease,
    NativeLaunch,
) {
    stopped_native_validation_fixture_with_redaction(command, true)
}
fn stopped_native_validation_fixture_with_redaction(
    command: String,
    redact_secrets: bool,
) -> (
    Harness,
    WorkspaceClient,
    ConversationId,
    NativeControlLease,
    NativeLaunch,
) {
    let h = Harness::new();
    let mut launch = native_fixture(&h);
    launch.policy.redact_secrets = redact_secrets;
    launch.task.source_context.as_mut().unwrap().command =
        Some(command.replace("FIXTURE_ROOT", &h.root.to_string_lossy()));
    let client = h.client();
    let id = task_id(&launch.namespace, &launch.task.id.to_string()).unwrap();
    let control = match request(
        &client,
        WorkspaceCommand::StartNative {
            launch: Box::new(launch.clone()),
        },
    )
    .unwrap()
    {
        WorkspaceReply::Native {
            control: Some(control),
            ..
        } => control,
        reply => panic!("{reply:?}"),
    };
    std::fs::write(launch.context.claude_home.join("release-1"), "").unwrap();
    wait_native(&client, &id, |s| s.can_prompt);
    request(
        &client,
        WorkspaceCommand::ControlNative {
            control: control.clone(),
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::Finish),
        },
    )
    .unwrap();
    wait_native(&client, &id, |s| !s.ownership_locked);
    (h, client, id, control, launch)
}
fn attach_owned_fixture(h: &Harness, terminal: &OwnedTerminalDescriptor) -> Terminal {
    let mut command = Command::new(host_executable());
    command
        .args([
            "--jterm-owned-attach",
            &serde_json::to_string(terminal).unwrap(),
        ])
        .current_dir(&h.root)
        .env("JTERM_WORKSPACE_STATE_DIR", &h.state);
    Terminal::spawn(command)
}
#[test]
fn hosted_validation_detaches_reattaches_once_and_commits_controlled_task_mutations() {
    use jterm_core::agent_task::{TaskStatus, TaskValidationStatus};
    let (h, client, id, control, _) = stopped_native_validation_fixture(
        concat!(
            "printf 'run\\n' >> FIXTURE_ROOT/validation-count; printf 'validation-started\\n'; ",
            "while ! test -f FIXTURE_ROOT/validation-gate; do sleep .02; done; printf validation-final"
        )
        .into(),
    );
    let before = inspect_native(&client, &id);
    let operation = uuid::Uuid::new_v4().to_string();
    let start = WorkspaceCommand::ControlNative {
        control: control.clone(),
        operation: operation.clone(),
        action: Box::new(NativeAction::Validate {
            expected_sequence: before.sequence,
        }),
    };
    request(&client, start.clone()).unwrap();
    let running = wait_native(&client, &id, |s| {
        s.validation
            .as_ref()
            .is_some_and(|v| v.terminal.is_some() && v.output.contains("validation-started"))
    });
    let terminal = running.validation.unwrap().terminal.unwrap();
    let mut view = attach_owned_fixture(&h, &terminal);
    view.wait_for("validation-started");
    view.child.terminate_group().unwrap();
    view.wait_exit();
    request(&client, WorkspaceCommand::DetachNative { control }).unwrap();
    let current = inspect_native(&client, &id);
    let control = match request(
        &client,
        WorkspaceCommand::AttachNative {
            id: id.clone(),
            incarnation: current.incarnation,
            view: "validation-second-view".into(),
        },
    )
    .unwrap()
    {
        WorkspaceReply::Native {
            control: Some(control),
            ..
        } => control,
        reply => panic!("{reply:?}"),
    };
    assert_eq!(
        inspect_native(&client, &id).task.validation.status,
        TaskValidationStatus::Running
    );
    let mut second = attach_owned_fixture(&h, &terminal);
    second.wait_for("validation-started");
    let state = inspect_native(&client, &id);
    assert!(request(
        &client,
        WorkspaceCommand::ControlNative {
            control: control.clone(),
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::MutateTask {
                expected_sequence: state.sequence,
                mutation: NativeTaskMutation::Complete
            })
        }
    )
    .is_err());
    // A repeated admission after reattachment uses the original operation ID;
    // it may return its current snapshot but must not start a second command.
    let replay = WorkspaceCommand::ControlNative {
        control: control.clone(),
        operation,
        action: Box::new(NativeAction::Validate {
            expected_sequence: before.sequence,
        }),
    };
    request(&client, replay).unwrap();
    assert_eq!(
        std::fs::read_to_string(h.root.join("validation-count"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    std::fs::write(h.root.join("validation-gate"), "").unwrap();
    second.wait_for("Validation exited:");
    second.input(b"\x04");
    second.wait_exit();
    let passed = wait_native(&client, &id, |s| {
        s.task.validation.status == TaskValidationStatus::Passed && !s.ownership_locked
    });
    assert!(passed
        .validation
        .as_ref()
        .unwrap()
        .output
        .contains("validation-final"));
    let complete = WorkspaceCommand::ControlNative {
        control: control.clone(),
        operation: uuid::Uuid::new_v4().to_string(),
        action: Box::new(NativeAction::MutateTask {
            expected_sequence: passed.sequence,
            mutation: NativeTaskMutation::Complete,
        }),
    };
    request(&client, complete.clone()).unwrap();
    request(&client, complete).unwrap();
    assert_eq!(
        inspect_native(&client, &id).task.status,
        TaskStatus::Completed
    );
    assert!(request(
        &client,
        WorkspaceCommand::ControlNative {
            control: control.clone(),
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::MutateTask {
                expected_sequence: passed.sequence,
                mutation: NativeTaskMutation::Archive
            })
        }
    )
    .is_err());
    let completed = inspect_native(&client, &id);
    request(
        &client,
        WorkspaceCommand::ControlNative {
            control: control.clone(),
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::MutateTask {
                expected_sequence: completed.sequence,
                mutation: NativeTaskMutation::Archive,
            }),
        },
    )
    .unwrap();
    let archived = inspect_native(&client, &id);
    assert_eq!(archived.task.status, TaskStatus::Archived);
    let rows = match request(&client, WorkspaceCommand::Refresh).unwrap() {
        WorkspaceReply::Catalog { rows } => rows,
        reply => panic!("{reply:?}"),
    };
    assert!(rows.iter().find(|r| r.id == id).unwrap().archived);
    request(
        &client,
        WorkspaceCommand::ControlNative {
            control,
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::MutateTask {
                expected_sequence: archived.sequence,
                mutation: NativeTaskMutation::Restore,
            }),
        },
    )
    .unwrap();
    assert_eq!(
        inspect_native(&client, &id).task.status,
        TaskStatus::Completed
    );
}
#[test]
fn owned_validation_descriptor_cannot_create_a_process_or_retarget_an_epoch() {
    let h = Harness::new();
    let descriptor = OwnedTerminalDescriptor {
        id: ConversationId("jterm:validation:missing".into()),
        epoch: uuid::Uuid::new_v4().to_string(),
        cwd: h.root.clone(),
        label: "not an executable".into(),
    };
    let mut view = attach_owned_fixture(&h, &descriptor);
    view.wait_for("historical");
    assert_ne!(view.wait_exit(), 0);
    assert!(!h.trace.exists());
}

#[test]
fn validation_failure_stays_unaccepted_and_rejects_unrestricted_task_overwrite() {
    use jterm_core::agent_task::{TaskStatus, TaskValidationStatus};
    let (_h, client, id, control, _) =
        stopped_native_validation_fixture("printf validation-failed; false".into());
    let before = inspect_native(&client, &id);
    request(
        &client,
        WorkspaceCommand::ControlNative {
            control: control.clone(),
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::Validate {
                expected_sequence: before.sequence,
            }),
        },
    )
    .unwrap();
    let failed = wait_native(&client, &id, |s| {
        s.task.validation.status == TaskValidationStatus::Failed && !s.ownership_locked
    });
    assert_eq!(failed.task.status, TaskStatus::ReadyForReview);
    assert_eq!(failed.task.validation.exit_code, Some(1));
    assert!(failed
        .validation
        .as_ref()
        .unwrap()
        .output
        .contains("validation-failed"));
    for mutation in [
        NativeTaskMutation::Complete,
        NativeTaskMutation::AcceptReviewed,
    ] {
        let current = inspect_native(&client, &id);
        assert!(
            request(
                &client,
                WorkspaceCommand::ControlNative {
                    control: control.clone(),
                    operation: uuid::Uuid::new_v4().to_string(),
                    action: Box::new(NativeAction::MutateTask {
                        expected_sequence: current.sequence,
                        mutation,
                    }),
                },
            )
            .is_err(),
            "validation failure was accepted via {mutation:?}"
        );
    }
    let mut forged = inspect_native(&client, &id).task;
    forged.status = TaskStatus::Completed;
    forged.source_context.as_mut().unwrap().command = Some("true".into());
    assert!(request(
        &client,
        WorkspaceCommand::ControlNative {
            control,
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::UpdateTask {
                task: Box::new(forged)
            }),
        },
    )
    .is_err());
    let retained = inspect_native(&client, &id);
    assert_eq!(retained.task.status, TaskStatus::ReadyForReview);
    assert_eq!(
        retained.task.validation.status,
        TaskValidationStatus::Failed
    );
}

#[test]
fn host_crash_marks_validation_unknown_and_never_repeats_the_surviving_command() {
    use jterm_core::agent_task::TaskValidationStatus;
    let (mut h, client, id, control, launch) = stopped_native_validation_fixture(
        "trap '' HUP TERM; printf 'boot %s %s\\n' \"$$\" \"$$\" >> FIXTURE_ROOT/trace; printf 'run\\n' >> FIXTURE_ROOT/validation-count; printf validation-survivor; while :; do sleep .05; done".into(),
    );
    let before = inspect_native(&client, &id);
    request(
        &client,
        WorkspaceCommand::ControlNative {
            control,
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::Validate {
                expected_sequence: before.sequence,
            }),
        },
    )
    .unwrap();
    let running = wait_native(&client, &id, |s| {
        s.validation
            .as_ref()
            .is_some_and(|v| v.terminal.is_some() && v.output.contains("validation-survivor"))
    });
    let terminal = running
        .validation
        .as_ref()
        .unwrap()
        .terminal
        .clone()
        .unwrap();
    let runtime = match request(
        &client,
        WorkspaceCommand::Runtime {
            id: terminal.id.clone(),
        },
    )
    .unwrap()
    {
        WorkspaceReply::Runtime { snapshot } => snapshot,
        reply => panic!("{reply:?}"),
    };
    h.host.kill().unwrap();
    h.host.wait().unwrap();
    assert!(
        process_live(runtime.pid),
        "synthetic validator did not retain its lease after host crash"
    );
    h.host = Command::new(host_executable())
        .arg("--jterm-session-host")
        .env("JTERM_WORKSPACE_STATE_DIR", &h.state)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(
            File::create(h.root.join("validation-restarted-host-errors")).unwrap(),
        ))
        .spawn()
        .unwrap();
    let recovered = wait_native(&h.client(), &id, |s| s.interrupted);
    assert!(!recovered.live);
    assert_eq!(
        recovered.task.validation.status,
        TaskValidationStatus::Inconclusive
    );
    assert_eq!(recovered.task.validation.exit_code, None);
    assert!(recovered.validation.as_ref().unwrap().terminal.is_none());
    assert!(!recovered.validation.as_ref().unwrap().preparing);
    assert!(
        request(
            &h.client(),
            WorkspaceCommand::AttachNative {
                id: id.clone(),
                incarnation: recovered.incarnation,
                view: "after-validation-crash".into()
            }
        )
        .is_err(),
        "surviving validation admitted a second task writer"
    );
    let mut missing_owner = attach_owned_fixture(&h, &terminal);
    missing_owner.wait_for("historical");
    assert_ne!(missing_owner.wait_exit(), 0);
    request(
        &h.client(),
        WorkspaceCommand::StartNative {
            launch: Box::new(launch),
        },
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(h.root.join("validation-count"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert!(
        process_live(runtime.pid),
        "restarted host signalled an unowned process"
    );
    // Cleanup only the still-identical local fixture group. Its inherited task
    // lease must never be mistaken for a stale timeout while it is alive.
    let args = std::fs::read(format!("/proc/{}/cmdline", runtime.pid)).unwrap();
    assert!(String::from_utf8_lossy(&args).contains(h.root.to_string_lossy().as_ref()));
    unsafe {
        libc::kill(-(runtime.pid as i32), libc::SIGKILL);
    }
}

#[test]
fn remote_validation_rerun_opens_only_the_newly_admitted_owned_terminal() {
    use jterm_core::agent_task::{AgentRuntimeManager, TaskManager, TaskValidationStatus};
    let (h, client, id, control, launch) = stopped_native_validation_fixture(
        "printf 'run\\n' >> FIXTURE_ROOT/validation-count; printf validation-completed".into(),
    );
    let current = inspect_native(&client, &id);
    request(
        &client,
        WorkspaceCommand::ControlNative {
            control: control.clone(),
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::Validate {
                expected_sequence: current.sequence,
            }),
        },
    )
    .unwrap();
    let previous = wait_native(&client, &id, |s| {
        s.task.validation.status == TaskValidationStatus::Passed && !s.ownership_locked
    });
    let previous_terminal = previous.validation.unwrap().terminal.unwrap();
    request(&client, WorkspaceCommand::DetachNative { control }).unwrap();
    // Start from a fresh frontend cache, with no control lease. The first
    // AttachNative reply still includes the previous validation descriptor.
    let mut view = AgentRuntimeManager::hosted_with_client("validation-observer", h.client());
    let mut tasks = TaskManager::new();
    let deadline = Instant::now() + Duration::from_secs(8);
    while view.hosted_validation_terminal(launch.task.id).is_none() {
        view.poll(&mut tasks, launch.policy);
        assert!(
            Instant::now() < deadline,
            "view never received prior validation history"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    view.start_hosted_validation(launch.task.id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let newly_admitted = loop {
        let report = view.poll(&mut tasks, launch.policy);
        assert!(
            report.issues.is_empty(),
            "remote validation was rejected: {report:?}"
        );
        let launches = view.take_owned_terminal_launches();
        assert!(
            launches
                .iter()
                .all(|(_, terminal)| terminal.id != previous_terminal.id),
            "an AttachNative reply opened the previous validation terminal"
        );
        if let Some((task, terminal)) = launches.into_iter().next() {
            assert_eq!(task, launch.task.id);
            break terminal;
        }
        assert!(
            Instant::now() < deadline,
            "new validation terminal was never emitted"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_ne!(newly_admitted.epoch, previous_terminal.epoch);
    wait_native(&client, &id, |s| {
        s.task.validation.status == TaskValidationStatus::Passed && !s.ownership_locked
    });
    assert_eq!(
        std::fs::read_to_string(h.root.join("validation-count"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[test]
fn remote_validation_reports_missing_directory_without_running_in_a_fallback_cwd() {
    use jterm_core::agent_task::{AgentRuntimeManager, TaskManager, TaskValidationStatus};
    let (h, client, id, control, launch) = stopped_native_validation_fixture(
        "printf forbidden-fallback >> FIXTURE_ROOT/validation-count".into(),
    );
    std::fs::rename(&launch.task.worktree_path, h.root.join("moved-worktree")).unwrap();
    request(&client, WorkspaceCommand::DetachNative { control }).unwrap();
    let mut view =
        AgentRuntimeManager::hosted_with_client("missing-directory-observer", h.client());
    let mut tasks = TaskManager::new();
    let deadline = Instant::now() + Duration::from_secs(8);
    while view.conversation_id(launch.task.id).is_none() {
        view.poll(&mut tasks, launch.policy);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    view.start_hosted_validation(launch.task.id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    let issue = loop {
        let report = view.poll(&mut tasks, launch.policy);
        assert!(
            view.take_owned_terminal_launches().is_empty(),
            "missing cwd created a terminal"
        );
        if let Some(issue) = report
            .issues
            .into_iter()
            .find(|issue| issue.task_id == launch.task.id)
        {
            break issue;
        }
        assert!(
            Instant::now() < deadline,
            "validation preflight failure was never reported to the view"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        issue.detail.contains("worktree"),
        "missing directory repair detail lost: {issue:?}"
    );
    assert!(
        !h.root.join("validation-count").exists(),
        "validation ran in a fallback directory"
    );
    let historical = inspect_native(&client, &id);
    assert!(!historical.ownership_locked);
    assert_eq!(
        historical.task.validation.status,
        TaskValidationStatus::Inconclusive
    );
    assert!(historical.validation.as_ref().unwrap().terminal.is_none());
    assert!(view.hosted_validation_snapshot(launch.task.id).is_some());
}

#[test]
fn remote_validation_acknowledges_stricter_privacy_before_starting_the_command() {
    use jterm_core::agent_task::{
        AgentRuntimeManager, NativePromptPolicy, TaskManager, TaskValidationStatus,
    };
    let secret = "synthetic-validation-policy-secret-123456";
    let (h, client, id, control, launch) = stopped_native_validation_fixture_with_redaction(
        format!("printf 'API_TOKEN={secret}'; printf 'run\\n' >> FIXTURE_ROOT/validation-count"),
        false,
    );
    let old = inspect_native(&client, &id);
    assert!(!old.redact_secrets);
    assert!(old.task.source_context.as_ref().unwrap().command_exact);
    request(&client, WorkspaceCommand::DetachNative { control }).unwrap();
    let policy = NativePromptPolicy {
        redact_secrets: true,
        ..launch.policy
    };
    let mut view =
        AgentRuntimeManager::hosted_with_client("privacy-validation-observer", h.client());
    let mut tasks = TaskManager::new();
    let deadline = Instant::now() + Duration::from_secs(8);
    while view.conversation_id(launch.task.id).is_none() {
        view.poll(&mut tasks, policy);
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    view.start_hosted_validation(launch.task.id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let report = view.poll(&mut tasks, policy);
        assert!(
            report.issues.is_empty(),
            "privacy/CAS handshake failed: {report:?}"
        );
        if !view.take_owned_terminal_launches().is_empty() {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    let completed = wait_native(&client, &id, |s| {
        s.task.validation.status == TaskValidationStatus::Passed && !s.ownership_locked
    });
    assert!(completed.redact_secrets);
    assert!(completed.validation_evidence_redacted);
    assert!(
        !completed
            .task
            .source_context
            .as_ref()
            .unwrap()
            .command_exact
    );
    assert!(!completed
        .validation
        .as_ref()
        .unwrap()
        .output
        .contains(secret));
    assert_eq!(
        std::fs::read_to_string(h.root.join("validation-count"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

// Browser relay tests use the same real host/provider fixture as native clients.
struct BrowserRelay {
    child: Child,
    input: Option<std::process::ChildStdin>,
    output: std::io::BufReader<std::process::ChildStdout>,
    next: u32,
    initial: serde_json::Value,
}
impl BrowserRelay {
    fn open(h: &Harness, epoch: &str) -> Self {
        let mut child = Command::new(host_executable())
            .args([
                "--jterm-browser-terminal",
                h.state.to_str().unwrap(),
                epoch,
                "24",
                "80",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let output = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut relay = Self {
            child,
            input,
            output,
            next: 0,
            initial: serde_json::Value::Null,
        };
        relay.initial = relay.read();
        assert_eq!(relay.initial["schema"], "jterm-workspace-terminal/v1");
        assert_eq!(relay.initial["kind"], "attached");
        relay
    }
    fn read(&mut self) -> serde_json::Value {
        use std::io::BufRead;
        let mut line = String::new();
        assert!(
            self.output.read_line(&mut line).unwrap() > 0,
            "relay closed without a receipt"
        );
        serde_json::from_str(&line).unwrap()
    }
    fn send(&mut self, mut request: serde_json::Value) -> serde_json::Value {
        self.next += 1;
        request["request_id"] = self.next.into();
        serde_json::to_writer(self.input.as_mut().unwrap(), &request).unwrap();
        self.input.as_mut().unwrap().write_all(b"\n").unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
        let reply = self.read();
        assert_eq!(reply["request_id"], self.next);
        assert_eq!(reply["schema"], "jterm-workspace-terminal/v1");
        reply["result"].clone()
    }
    fn ack_initial(&mut self) {
        assert_eq!(
            self.send(
                serde_json::json!({"operation":"ack","revision":self.initial["frame"]["revision"]})
            )["kind"],
            "receipt"
        );
    }
    fn wait_text(&mut self, marker: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let result = self.send(serde_json::json!({"operation":"poll"}));
            let update = &result["update"]["frame"];
            if !update.is_null() {
                let frame = &update["frame"];
                assert_eq!(frame["session"], self.initial["frame"]["session"]);
                assert_eq!(frame["epoch"], self.initial["frame"]["epoch"]);
                let rows = frame["rows"].as_array().unwrap();
                let found = rows.iter().any(|row| {
                    let cells = if row.is_array() { row } else { &row["cells"] };
                    cells
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|c| c["text"].as_str().unwrap_or_default())
                        .collect::<String>()
                        .contains(marker)
                });
                self.send(serde_json::json!({"operation":"ack","revision":frame["revision"]}));
                if found {
                    return;
                }
            }
            assert!(
                Instant::now() < deadline,
                "canonical viewport did not show {marker}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn wait_exit(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "relay did not retire");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
impl Drop for BrowserRelay {
    fn drop(&mut self) {
        self.input.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn browser_detached_fixture() -> (Harness, RuntimeSnapshot) {
    let h = Harness::new();
    let mut source = h.attach();
    source.wait_for("READY");
    let original = h.runtime();
    source.input(&[0x1d]);
    assert_eq!(source.wait_exit(), 0);
    browser_wait_detached(&h);
    (h, original)
}
fn browser_wait_detached(h: &Harness) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.runtime().state == RuntimeState::Attached {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn browser_terminal_reuses_exact_runtime_viewport_input_resize_and_eof_detach() {
    let (h, original) = browser_detached_fixture();
    let mut relay = BrowserRelay::open(&h, &original.epoch);
    assert_eq!(relay.initial["frame"]["version"], 3);
    assert_eq!(relay.initial.as_object().unwrap().len(), 3);
    assert_eq!(
        relay.initial["frame"]["session"],
        original.epoch.replace('-', "")
    );
    relay.ack_initial();
    assert_eq!(
        relay.send(serde_json::json!({"operation":"text","text":"browser-input"}))["kind"],
        "receipt"
    );
    relay.send(serde_json::json!({"operation":"key","name":"Enter","shift":false,"alt":false,"ctrl":false}));
    relay.wait_text("REPLY:browser-input");
    relay.send(serde_json::json!({"operation":"paste","text":"browser-paste"}));
    relay.send(serde_json::json!({"operation":"key","name":"Enter","shift":false,"alt":false,"ctrl":false}));
    relay.wait_text("REPLY:browser-paste");
    assert_eq!(
        relay.send(serde_json::json!({"operation":"resize","rows":30,"cols":100}))["kind"],
        "receipt"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while (h.runtime().rows, h.runtime().cols) != (30, 100) {
        assert!(Instant::now() < deadline);
    }
    let current = h.runtime();
    assert_eq!(current.pid, original.pid);
    assert_eq!(current.epoch, original.epoch);
    relay.input.take();
    assert!(relay.wait_exit().success());
    browser_wait_detached(&h);
    assert!(process_live(original.pid));
    assert_eq!(
        std::fs::read_to_string(&h.trace).unwrap().lines().count(),
        1
    );
    let mut resumed = BrowserRelay::open(&h, &original.epoch);
    resumed.ack_initial();
    assert_ne!(
        resumed.initial["frame"]["epoch"],
        relay.initial["frame"]["epoch"]
    );
    assert_eq!(
        resumed.send(serde_json::json!({"operation":"detach"}))["kind"],
        "receipt"
    );
    assert!(resumed.wait_exit().success());
    browser_wait_detached(&h);
    assert!(process_live(original.pid));
}

#[test]
fn browser_terminal_refuses_busy_stale_and_missing_runtime_without_launching() {
    let h = Harness::new();
    let mut source = h.attach();
    source.wait_for("READY");
    let original = h.runtime();
    for epoch in [original.epoch.clone(), uuid::Uuid::new_v4().to_string()] {
        let output = Command::new(host_executable())
            .args([
                "--jterm-browser-terminal",
                h.state.to_str().unwrap(),
                &epoch,
                "24",
                "80",
            ])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains(h.state.to_str().unwrap()));
    }
    assert_eq!(h.runtime().pid, original.pid);
    assert_eq!(h.runtime().state, RuntimeState::Attached);
    let missing = h.root.join("absent");
    let output = Command::new(host_executable())
        .args([
            "--jterm-browser-terminal",
            missing.to_str().unwrap(),
            &original.epoch,
            "24",
            "80",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!missing.exists());
    assert_eq!(
        std::fs::read_to_string(&h.trace).unwrap().lines().count(),
        1
    );
}

#[test]
fn browser_terminal_invalid_requests_and_unacknowledged_input_release_only_the_view() {
    let (h, original) = browser_detached_fixture();
    let requests = [
        "{\"request_id\":1,\"operation\":\"text\",\"text\":\"must-not-write\"}\n".into(),
        "{\"request_id\":1,\"operation\":\"poll\",\"runtime_epoch\":\"other\"}\n".into(),
        "{\"request_id\":1,\"operation\":\"resize\",\"rows\":0,\"cols\":80}\n".into(),
        // Keep stdin open. Even a single LF would now exceed the budget.
        "x".repeat(32 * 1024),
    ];
    for line in requests {
        let mut relay = BrowserRelay::open(&h, &original.epoch);
        relay
            .input
            .as_mut()
            .unwrap()
            .write_all(line.as_bytes())
            .unwrap();
        relay.input.as_mut().unwrap().flush().unwrap();
        assert!(!relay.wait_exit().success());
        browser_wait_detached(&h);
        assert_eq!(h.runtime().pid, original.pid);
        assert!(process_live(original.pid));
    }
    let mut relay = BrowserRelay::open(&h, &original.epoch);
    relay.ack_initial();
    relay
        .input
        .as_mut()
        .unwrap()
        .write_all(b"{\"request_id\":1,\"operation\":\"text\",\"text\":\"duplicate\"}\n")
        .unwrap();
    relay.input.as_mut().unwrap().flush().unwrap();
    assert!(!relay.wait_exit().success());
    browser_wait_detached(&h);
    assert_eq!(
        std::fs::read_to_string(&h.trace).unwrap().lines().count(),
        1
    );
}

struct BrowserNativePipe {
    child: Child,
    input: Option<std::process::ChildStdin>,
    output: std::io::BufReader<std::process::ChildStdout>,
    next: u32,
    initial: serde_json::Value,
}
impl BrowserNativePipe {
    fn open(h: &Harness, epoch: uuid::Uuid) -> Self {
        let mut child = Command::new(host_executable())
            .args([
                "--jterm-browser-native",
                h.state.to_str().unwrap(),
                &epoch.to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let output = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut view = Self {
            child,
            input,
            output,
            next: 0,
            initial: serde_json::Value::Null,
        };
        view.initial = view.read();
        assert_eq!(view.initial["schema"], "jterm-workspace-native/v1");
        assert_eq!(view.initial["kind"], "attached");
        view
    }
    fn read(&mut self) -> serde_json::Value {
        use std::io::BufRead;
        let mut line = String::new();
        assert!(
            self.output.read_line(&mut line).unwrap() > 0,
            "native browser closed without a receipt"
        );
        serde_json::from_str(&line).unwrap()
    }
    fn send(&mut self, mut value: serde_json::Value) -> serde_json::Value {
        self.next += 1;
        value["request_id"] = self.next.into();
        serde_json::to_writer(self.input.as_mut().unwrap(), &value).unwrap();
        self.input.as_mut().unwrap().write_all(b"\n").unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
        let reply = self.read();
        assert_eq!(reply["request_id"], self.next);
        assert_eq!(reply["schema"], "jterm-workspace-native/v1");
        reply["result"].clone()
    }
    fn wait_exit(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
impl Drop for BrowserNativePipe {
    fn drop(&mut self) {
        self.input.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn browser_native_existing_task_exact_projection_followup_and_eof_detach() {
    let h = Harness::new();
    let launch = native_fixture(&h);
    let client = h.client();
    let profile = launch.context.claude_home.clone();
    let id = task_id(&launch.namespace, &launch.task.id.to_string()).unwrap();
    let WorkspaceReply::Native {
        control: Some(original_control),
        ..
    } = request(
        &client,
        WorkspaceCommand::StartNative {
            launch: Box::new(launch.clone()),
        },
    )
    .unwrap()
    else {
        panic!("control")
    };
    let before = wait_native(&client, &id, |s| {
        s.view
            .as_ref()
            .is_some_and(|v| v.agent_text.contains("Preview 1"))
    });
    let epoch = before.runtime_epoch.unwrap();
    let pid = std::fs::read_to_string(profile.join("native-provider.pid")).unwrap();
    request(
        &client,
        WorkspaceCommand::DetachNative {
            control: original_control.clone(),
        },
    )
    .unwrap();
    let mut view = BrowserNativePipe::open(&h, epoch);
    let task = &view.initial["task"];
    assert_eq!(task.as_object().unwrap().len(), 12);
    assert_eq!(task["runtime_epoch"], epoch.to_string());
    assert!(task["revision"].is_string());
    assert!(task["approvals"].as_array().unwrap().is_empty());
    assert_eq!(task["approvals_truncated"], false);
    assert_eq!(
        std::fs::read_to_string(profile.join("native-provider.pid")).unwrap(),
        pid
    );
    assert!(request(
        &client,
        WorkspaceCommand::ControlNative {
            control: original_control,
            operation: uuid::Uuid::new_v4().to_string(),
            action: Box::new(NativeAction::Cancel)
        }
    )
    .is_err());
    std::fs::write(profile.join("release-1"), "").unwrap();
    wait_native(&client, &id, |s| s.can_prompt);
    let current = view.send(serde_json::json!({"operation":"poll"}));
    assert_eq!(current["kind"], "snapshot");
    view.send(serde_json::json!({"operation":"follow_up","revision":current["task"]["revision"],"text":"one exact browser follow-up","consent":true}));
    wait_native(&client, &id, |s| {
        s.view
            .as_ref()
            .is_some_and(|v| v.agent_text.contains("Preview 2"))
    });
    std::fs::write(profile.join("release-2"), "").unwrap();
    let done = wait_native(&client, &id, |s| {
        s.can_prompt && s.view.as_ref().is_some_and(|v| v.completed_turns == 2)
    });
    assert_eq!(done.runtime_epoch, Some(epoch));
    assert_eq!(done.incarnation, before.incarnation);
    assert_eq!(
        done.view.as_ref().unwrap().provider_thread_id,
        before.view.as_ref().unwrap().provider_thread_id
    );
    assert_eq!(
        std::fs::read_to_string(profile.join("native-invocations"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    view.input.take();
    assert!(view.wait_exit().success());
    let mut reopened = BrowserNativePipe::open(&h, epoch);
    assert_eq!(
        reopened.send(serde_json::json!({"operation":"detach"}))["kind"],
        "receipt"
    );
    assert!(reopened.wait_exit().success());
}

#[test]
fn browser_native_stale_foreign_decline_and_prompt_do_not_reserve_or_dispatch() {
    use jterm_core::agent_task::ApprovalId;
    let h = Harness::new();
    let launch = native_fixture(&h);
    let client = h.client();
    let profile = launch.context.claude_home.clone();
    let id = task_id(&launch.namespace, &launch.task.id.to_string()).unwrap();
    let WorkspaceReply::Native {
        control: Some(control),
        ..
    } = request(
        &client,
        WorkspaceCommand::StartNative {
            launch: Box::new(launch.clone()),
        },
    )
    .unwrap()
    else {
        panic!("control")
    };
    // The driver publishes the preview text before it sends TextDelta.
    // Wait for the reducer to accept that third fixture event (after
    // SessionStarted and TurnStarted) before measuring rejected operations.
    let before = wait_native(&client, &id, |s| {
        s.native_progress
            .is_some_and(|progress| progress.sequence >= 3)
            && s.view
                .as_ref()
                .is_some_and(|v| v.agent_text.contains("Preview 1"))
    });
    let epoch = before.runtime_epoch.unwrap();
    for mode in 0..4 {
        let mut candidate = control.clone();
        if mode == 2 {
            candidate.generation = uuid::Uuid::new_v4().to_string();
        }
        assert!(request(
            &client,
            WorkspaceCommand::DeclineRunningNative {
                control: candidate,
                epoch: if mode == 1 {
                    uuid::Uuid::new_v4()
                } else {
                    epoch
                },
                sequence: if mode == 0 {
                    before.sequence + 1
                } else {
                    before.sequence
                },
                approval_id: ApprovalId::new(),
                operation: uuid::Uuid::new_v4().to_string()
            }
        )
        .is_err());
        let current = inspect_native(&client, &id);
        assert_eq!(current.sequence, before.sequence);
        assert_eq!(current.operations, before.operations);
    }
    let busy = Command::new(host_executable())
        .args([
            "--jterm-browser-native",
            h.state.to_str().unwrap(),
            &epoch.to_string(),
        ])
        .output()
        .unwrap();
    assert!(!busy.status.success());
    assert!(busy.stdout.is_empty());
    std::fs::write(profile.join("release-1"), "").unwrap();
    wait_native(&client, &id, |s| s.can_prompt);
    request(
        &client,
        WorkspaceCommand::DetachNative {
            control: control.clone(),
        },
    )
    .unwrap();
    let mut view = BrowserNativePipe::open(&h, epoch);
    let revision = view.initial["task"]["revision"]
        .as_str()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    let original = inspect_native(&client, &id);
    let invalid = serde_json::json!({"request_id":1,"operation":"follow_up","revision":(revision+1).to_string(),"text":"must not dispatch","consent":true});
    serde_json::to_writer(view.input.as_mut().unwrap(), &invalid).unwrap();
    view.input.as_mut().unwrap().write_all(b"\n").unwrap();
    view.input.as_mut().unwrap().flush().unwrap();
    assert!(!view.wait_exit().success());
    let after = inspect_native(&client, &id);
    assert_eq!(after.sequence, original.sequence);
    assert_eq!(after.operations, original.operations);
    assert_eq!(
        std::fs::read_to_string(profile.join("native-invocations"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let mut fresh = BrowserNativePipe::open(&h, epoch);
    fresh
        .input
        .as_mut()
        .unwrap()
        .write_all(b"{\"request_id\":1,\"operation\":\"approve\",\"decision\":\"Approve\"}\n")
        .unwrap();
    fresh.input.as_mut().unwrap().flush().unwrap();
    assert!(!fresh.wait_exit().success());
    let missing = h.root.join("missing-browser-state");
    let output = Command::new(host_executable())
        .args([
            "--jterm-browser-native",
            missing.to_str().unwrap(),
            &epoch.to_string(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(!missing.exists());
    let wrong = Command::new(host_executable())
        .args([
            "--jterm-browser-native",
            h.state.to_str().unwrap(),
            &uuid::Uuid::new_v4().to_string(),
        ])
        .output()
        .unwrap();
    assert!(!wrong.status.success());
    assert!(wrong.stdout.is_empty());
}

fn inspect_project_working_set(
    client: &WorkspaceClient,
    root: &std::path::Path,
) -> ProjectWorkingSet {
    match request(
        client,
        WorkspaceCommand::InspectProjectWorkingSet {
            root: root.to_string_lossy().into_owned(),
        },
    )
    .unwrap()
    {
        WorkspaceReply::ProjectWorkingSet { snapshot } => *snapshot,
        other => panic!("Expected project working set: {other:?}"),
    }
}

fn attach_project_fixture(h: &Harness, session: &AgentSession) -> Terminal {
    let launch = managed_launch(session).unwrap();
    let mut command = Command::new(host_executable());
    command
        .args(launch.args)
        .current_dir(launch.cwd)
        .env("JTERM_WORKSPACE_STATE_DIR", &h.state);
    Terminal::spawn(command)
}

#[test]
fn project_working_set_observes_actual_cwd_and_detached_original_runtimes_without_execution() {
    use jterm_core::agent_task::TaskBrief;
    let mut h = Harness::new();
    let mut native = native_fixture(&h);
    native.task.source = None;
    native.task.source_context = None;
    native.task.brief = Some(TaskBrief::new("Review the saved project working set", None).unwrap());
    let project = native.task.repo_root.clone();
    let worktree = native.task.worktree_path.clone();
    let task_id = native.task.id;
    let sibling = h.root.join("native-repo-sibling");
    let changed = project.join("changed cwd");
    std::fs::create_dir(&sibling).unwrap();
    std::fs::create_dir(&changed).unwrap();
    // Each managed provider is a real process whose cwd the kernel can observe.
    // CD is fixture input, not an API shortcut or a catalog-only cwd update.
    let codex = h.root.join("bin/codex");
    std::fs::write(
        &codex,
        r##"#!/bin/sh
trap 'exit 0' TERM
printf 'boot %s %s\n' "$$" "$$" >> "$JTERM_TEST_TRACE"
printf 'READY %s\n' "$$"
while IFS= read -r line; do
 case "$line" in
  CD:*) cd "${line#CD:}" || exit 31; printf 'CWD:%s\n' "$PWD" ;;
  *) printf 'REPLY:%s\n' "$line" ;;
 esac
done
"##,
    )
    .unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o700)).unwrap();
    h.session.cwd = project.clone();
    h.session.title = "Original project provider".into();
    let mut second = h.session.clone();
    second.id = uuid::Uuid::new_v4().to_string();
    second.source = h
        .session
        .source
        .with_file_name(format!("{}.jsonl", second.id));
    second.title = "Moved into project".into();
    second.cwd = sibling.clone();
    std::fs::write(&second.source, b"{}\n").unwrap();
    let mut unrelated = second.clone();
    unrelated.id = uuid::Uuid::new_v4().to_string();
    unrelated.source = h
        .session
        .source
        .with_file_name(format!("{}.jsonl", unrelated.id));
    unrelated.title = "Unrelated sibling provider".into();
    std::fs::write(&unrelated.source, b"{}\n").unwrap();
    let client = h.client();
    let WorkspaceReply::Native {
        snapshot: draft,
        control: None,
    } = request(
        &client,
        WorkspaceCommand::SaveNativeDraft {
            draft: Box::new(NativeDraft {
                namespace: native.namespace.clone(),
                task: native.task.clone(),
                source_profile: native.context.claude_home.clone(),
            }),
        },
    )
    .unwrap()
    else {
        panic!("Expected saved task without control");
    };
    let native_before = serde_json::to_value(inspect_native(&client, &draft.id)).unwrap();
    assert_eq!(draft.task.id, task_id);
    assert!(!draft.live && !draft.preparing && !draft.ownership_locked);
    let mut first_terminal = attach_project_fixture(&h, &h.session);
    first_terminal.wait_for("READY");
    let mut second_terminal = attach_project_fixture(&h, &second);
    second_terminal.wait_for("READY");
    let mut sibling_terminal = attach_project_fixture(&h, &unrelated);
    sibling_terminal.wait_for("READY");
    first_terminal.input(format!("CD:{}\n", changed.display()).as_bytes());
    first_terminal.wait_for(&format!("CWD:{}", changed.display()));
    second_terminal.input(format!("CD:{}\n", project.display()).as_bytes());
    second_terminal.wait_for(&format!("CWD:{}", project.display()));
    let first_id = session_id(&h.session).unwrap();
    let second_id = session_id(&second).unwrap();
    let sibling_id = session_id(&unrelated).unwrap();
    let runtime =
        |id: &ConversationId| match request(&client, WorkspaceCommand::Runtime { id: id.clone() })
            .unwrap()
        {
            WorkspaceReply::Runtime { snapshot } => snapshot,
            other => panic!("Expected runtime: {other:?}"),
        };
    let first_runtime = runtime(&first_id);
    let second_runtime = runtime(&second_id);
    assert_eq!(
        std::fs::read_link(format!("/proc/{}/cwd", first_runtime.pid)).unwrap(),
        changed
    );
    assert_eq!(
        std::fs::read_link(format!("/proc/{}/cwd", second_runtime.pid)).unwrap(),
        project
    );
    let trace = std::fs::read_to_string(&h.trace).unwrap();
    assert_eq!(trace.lines().count(), 3);
    let initial = inspect_project_working_set(&client, &project);
    assert_eq!(
        initial.root,
        std::fs::canonicalize(&project).unwrap().to_string_lossy()
    );
    assert_eq!(initial.host_id, local_host_id());
    assert!(!initial.truncated);
    assert_eq!(
        initial.entries.len(),
        3,
        "two original PTYs and one registered saved task"
    );
    for (id, cwd, epoch) in [
        (&first_id, &changed, first_runtime.epoch.as_str()),
        (&second_id, &project, second_runtime.epoch.as_str()),
    ] {
        let entry = initial
            .entries
            .iter()
            .find(|entry| &entry.conversation == id)
            .unwrap();
        assert_eq!(entry.kind, ConversationKind::Cli);
        assert_eq!(entry.state, ProjectWorkingSetState::Running);
        assert_eq!(entry.cwd.as_deref(), Some(cwd.to_str().unwrap()));
        assert_eq!(entry.epoch.as_deref(), Some(epoch));
        assert!(entry.epoch.is_some());
    }
    assert!(!initial
        .entries
        .iter()
        .any(|entry| entry.conversation == sibling_id));
    let task = initial
        .entries
        .iter()
        .find(|entry| entry.conversation == draft.id)
        .unwrap();
    assert_eq!(task.kind, ConversationKind::Task);
    assert_eq!(task.state, ProjectWorkingSetState::Saved);
    assert_eq!(task.worktree.as_deref(), Some(worktree.to_str().unwrap()));
    assert!(task.epoch.is_none());
    assert_eq!(
        inspect_project_working_set(&client, &project).revision,
        initial.revision
    );
    let trailing = std::path::PathBuf::from(format!("{}/", project.display()));
    assert_eq!(
        inspect_project_working_set(&client, &trailing).revision,
        initial.revision
    );
    let other = inspect_project_working_set(&client, &sibling);
    assert_eq!(other.entries.len(), 1);
    assert_eq!(other.entries[0].conversation, sibling_id);
    assert_eq!(other.entries[0].kind, ConversationKind::Cli);

    first_terminal.child.reap_after_group_kill().unwrap();
    second_terminal.child.reap_after_group_kill().unwrap();
    drop(first_terminal);
    drop(second_terminal);
    let deadline = Instant::now() + Duration::from_secs(5);
    while runtime(&first_id).state == RuntimeState::Attached
        || runtime(&second_id).state == RuntimeState::Attached
    {
        assert!(
            Instant::now() < deadline,
            "frontend attachment did not detach"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let detached = inspect_project_working_set(&client, &project);
    assert_eq!(
        serde_json::to_value(&detached).unwrap(),
        serde_json::to_value(&initial).unwrap()
    );
    assert_eq!(runtime(&first_id).pid, first_runtime.pid);
    assert_eq!(runtime(&second_id).pid, second_runtime.pid);
    assert_eq!(runtime(&first_id).epoch, first_runtime.epoch);
    assert_eq!(runtime(&second_id).epoch, second_runtime.epoch);
    assert_eq!(
        serde_json::to_value(inspect_native(&client, &draft.id)).unwrap(),
        native_before
    );
    assert!(!native
        .context
        .claude_home
        .join("native-invocations")
        .exists());
    assert_eq!(std::fs::read_to_string(&h.trace).unwrap(), trace);

    // Exercise the actual restricted JSON/stdio SSH path without a network.
    let bridge = h.root.join("working-set-ssh");
    let bridge_calls = h.root.join("working-set-ssh-calls");
    let expected = serde_json::json!([
        "-T",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oConnectTimeout=10",
        "-oServerAliveInterval=5",
        "-oServerAliveCountMax=2",
        "-oClearAllForwardings=yes",
        "-oForwardAgent=no",
        "-oForwardX11=no",
        "-oPermitLocalCommand=no",
        "--",
        "fixture-host",
        host_executable(),
        "--jterm-command-stdio"
    ]);
    let quote = |path: &std::path::Path| serde_json::to_string(&path.to_string_lossy()).unwrap();
    std::fs::write(&bridge, format!("#!/usr/bin/python3\nimport os,sys\nassert sys.argv[1:] == {expected}\nwith open({},'a') as f:f.write('read\\n')\nos.environ['JTERM_WORKSPACE_STATE_DIR']={}\nos.execv({},[{},'--jterm-command-stdio'])\n", quote(&bridge_calls), quote(&h.state), quote(&host_executable()), quote(&host_executable()))).unwrap();
    std::fs::set_permissions(&bridge, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = WorkspaceSshHost::new("fixture-host", host_executable(), &initial.host_id)
        .unwrap()
        .with_ssh_executable(&bridge)
        .unwrap();
    let remote = WorkspaceClient::with_ssh_host(config).unwrap();
    let observed = inspect_project_working_set(&remote, &project);
    assert_eq!(
        serde_json::to_value(&observed).unwrap(),
        serde_json::to_value(&detached).unwrap()
    );
    let attempts = std::fs::read_to_string(&bridge_calls).unwrap();
    assert!(request(
        &remote,
        WorkspaceCommand::DetachNativeView {
            view: "forbidden-working-set-observer".into()
        }
    )
    .is_err());
    assert_eq!(
        std::fs::read_to_string(&bridge_calls).unwrap(),
        attempts,
        "mutation must be refused before the SSH helper runs"
    );
    assert_eq!(std::fs::read_to_string(&h.trace).unwrap(), trace);
    assert_eq!(runtime(&first_id).pid, first_runtime.pid);
    assert_eq!(runtime(&second_id).pid, second_runtime.pid);
}

#[test]
fn project_working_set_reads_empty_projects_and_rejects_unsafe_roots_without_launching() {
    let h = Harness::new();
    let client = h.client();
    let empty = inspect_project_working_set(&client, &h.session.cwd);
    assert!(empty.entries.is_empty());
    assert_eq!(
        inspect_project_working_set(&client, &h.session.cwd).revision,
        empty.revision
    );
    for root in [
        "".to_owned(),
        ".".into(),
        "relative/project".into(),
        "/".into(),
        format!("{}/../project space", h.session.cwd.display()),
        format!("{}\n", h.session.cwd.display()),
    ] {
        assert!(
            request(
                &client,
                WorkspaceCommand::InspectProjectWorkingSet { root: root.clone() }
            )
            .is_err(),
            "unsafe root accepted: {root:?}"
        );
    }
    // Root syntax is validated without a local filesystem existence requirement,
    // which also keeps restricted remote observations independent of local paths.
    for root in [h.root.join("missing-project"), h.session.source.clone()] {
        assert!(inspect_project_working_set(&client, &root)
            .entries
            .is_empty());
    }
    assert!(!h.trace.exists());
    assert!(h.live_sessions().is_empty());
    let absent = h.root.join("absent-observation-state");
    let observer = WorkspaceClient::for_existing_state_dir(&absent);
    assert!(request(
        &observer,
        WorkspaceCommand::InspectProjectWorkingSet {
            root: h.session.cwd.to_string_lossy().into_owned()
        }
    )
    .is_err());
    assert!(
        !absent.exists(),
        "read-only observation started a host or created state"
    );
}

fn project_terminal_claim(
    root: &std::path::Path,
    revision: &str,
    conversation: &ConversationId,
    epoch: &str,
) -> WorkspaceCommand {
    WorkspaceCommand::InspectProjectTerminal {
        root: root.to_string_lossy().into_owned(),
        revision: revision.into(),
        conversation: conversation.clone(),
        epoch: epoch.into(),
    }
}

fn project_terminal_first_row(snapshot: &ProjectTerminalSnapshot) -> String {
    snapshot
        .frame
        .rows
        .first()
        .unwrap()
        .iter()
        .map(|cell| cell.text.as_str())
        .collect()
}

fn wait_project_terminal_row(
    client: &WorkspaceClient,
    root: &std::path::Path,
    revision: &str,
    conversation: &ConversationId,
    epoch: &str,
    marker: &str,
) -> ProjectTerminalSnapshot {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let reply = request(
            client,
            project_terminal_claim(root, revision, conversation, epoch),
        );
        if let Ok(WorkspaceReply::ProjectTerminal { snapshot }) = reply {
            if project_terminal_first_row(&snapshot).starts_with(marker) {
                return *snapshot;
            }
        }
        assert!(
            Instant::now() < deadline,
            "selected original terminal did not paint {marker:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn project_terminal_preview_reads_exact_original_screen_without_writer_authority() {
    use jterm_core::agent_task::TaskBrief;
    let mut h = Harness::new();
    let mut native = native_fixture(&h);
    native.task.source = None;
    native.task.source_context = None;
    native.task.brief =
        Some(TaskBrief::new("Saved task is not a project CLI screen", None).unwrap());
    let project = native.task.repo_root.clone();
    let sibling = h.root.join("native-repo-sibling");
    let changed = project.join("changed cwd");
    std::fs::create_dir(&sibling).unwrap();
    std::fs::create_dir(&changed).unwrap();
    let codex = h.root.join("bin/codex");
    std::fs::write(
        &codex,
        r##"#!/bin/sh
trap 'exit 0' TERM
printf 'boot %s %s\n' "$$" "$$" >> "$JTERM_TEST_TRACE"
printf 'READY %s\n' "$$"
while IFS= read -r line; do
 case "$line" in
  SCREEN:*) printf '\033[2J\033[H%s\n' "${line#SCREEN:}" ;;
  CD:*) cd "${line#CD:}" || exit 31; printf 'CWD:%s\n' "$PWD" ;;
  *) printf 'REPLY:%s\n' "$line" ;;
 esac
done
"##,
    )
    .unwrap();
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o700)).unwrap();
    h.session.cwd = project.clone();
    let mut second = h.session.clone();
    second.id = uuid::Uuid::new_v4().to_string();
    second.source = h
        .session
        .source
        .with_file_name(format!("{}.jsonl", second.id));
    second.title = "Second project screen".into();
    std::fs::write(&second.source, b"{}\n").unwrap();
    let mut outside = second.clone();
    outside.id = uuid::Uuid::new_v4().to_string();
    outside.source = h
        .session
        .source
        .with_file_name(format!("{}.jsonl", outside.id));
    outside.cwd = sibling.clone();
    std::fs::write(&outside.source, b"{}\n").unwrap();
    let client = h.client();
    let WorkspaceReply::Native {
        snapshot: saved,
        control: None,
    } = request(
        &client,
        WorkspaceCommand::SaveNativeDraft {
            draft: Box::new(NativeDraft {
                namespace: native.namespace.clone(),
                task: native.task.clone(),
                source_profile: native.context.claude_home.clone(),
            }),
        },
    )
    .unwrap()
    else {
        panic!("saved authored task");
    };
    let mut first = attach_project_fixture(&h, &h.session);
    first.wait_for("READY");
    let mut other = attach_project_fixture(&h, &second);
    other.wait_for("READY");
    let mut foreign = attach_project_fixture(&h, &outside);
    foreign.wait_for("READY");
    first.input(b"SCREEN:ORIGINAL_FIRST_SCREEN\n");
    first.wait_for("ORIGINAL_FIRST_SCREEN");
    other.input(b"SCREEN:ORIGINAL_SECOND_SCREEN\n");
    other.wait_for("ORIGINAL_SECOND_SCREEN");
    foreign.input(b"SCREEN:SIBLING_ONLY_SCREEN\n");
    foreign.wait_for("SIBLING_ONLY_SCREEN");
    let first_id = session_id(&h.session).unwrap();
    let second_id = session_id(&second).unwrap();
    let outside_id = session_id(&outside).unwrap();
    let runtime =
        |id: &ConversationId| match request(&client, WorkspaceCommand::Runtime { id: id.clone() })
            .unwrap()
        {
            WorkspaceReply::Runtime { snapshot } => snapshot,
            other => panic!("runtime reply: {other:?}"),
        };
    let original = runtime(&first_id);
    let second_runtime = runtime(&second_id);
    let outside_runtime = runtime(&outside_id);
    let working = inspect_project_working_set(&client, &project);
    let trace = std::fs::read_to_string(&h.trace).unwrap();
    assert_eq!(trace.lines().count(), 3);
    let initial = wait_project_terminal_row(
        &client,
        &project,
        &working.revision,
        &first_id,
        &original.epoch,
        "ORIGINAL_FIRST_SCREEN",
    );
    assert_eq!(initial.host_id, local_host_id());
    assert_eq!(initial.root, project.to_string_lossy());
    assert_eq!(initial.revision, working.revision);
    assert_eq!(initial.conversation, first_id);
    assert_eq!(initial.epoch, original.epoch);
    assert_eq!(initial.frame.session, original.epoch.replace('-', ""));
    assert_eq!(
        initial.frame.epoch, 1,
        "preview uses paint-only fixed generation"
    );
    assert_eq!(
        (initial.frame.cols, initial.frame.rows.len()),
        (original.cols as usize, original.rows as usize)
    );
    assert!(!project_terminal_first_row(&initial).contains("SECOND"));
    assert_eq!(runtime(&first_id).state, RuntimeState::Attached);
    let second_frame = wait_project_terminal_row(
        &client,
        &project,
        &working.revision,
        &second_id,
        &second_runtime.epoch,
        "ORIGINAL_SECOND_SCREEN",
    );
    assert!(!project_terminal_first_row(&second_frame).contains("FIRST"));
    // This input travels through the pre-existing writer, never the preview API.
    first.input(b"SCREEN:FIRST_WRITER_STILL_WORKS\n");
    first.wait_for("FIRST_WRITER_STILL_WORKS");
    let updated = wait_project_terminal_row(
        &client,
        &project,
        &working.revision,
        &first_id,
        &original.epoch,
        "FIRST_WRITER_STILL_WORKS",
    );
    assert_ne!(updated.frame.rows, initial.frame.rows);
    assert_eq!(
        inspect_project_working_set(&client, &project).revision,
        working.revision,
        "screen content must not impersonate a working-set metadata change"
    );

    for command in [
        project_terminal_claim(
            &project,
            &working.revision,
            &first_id,
            &uuid::Uuid::new_v4().to_string(),
        ),
        project_terminal_claim(
            &project,
            &working.revision,
            &ConversationId("foreign-conversation".into()),
            &original.epoch,
        ),
        project_terminal_claim(
            &project,
            &working.revision,
            &outside_id,
            &outside_runtime.epoch,
        ),
        project_terminal_claim(&project, &working.revision, &saved.id, &original.epoch),
    ] {
        assert!(
            request(&client, command).is_err(),
            "invalid selected screen was accepted"
        );
    }
    let sibling_set = inspect_project_working_set(&client, &sibling);
    assert!(request(
        &client,
        project_terminal_claim(&sibling, &sibling_set.revision, &first_id, &original.epoch)
    )
    .is_err());
    first.input(format!("CD:{}\n", changed.display()).as_bytes());
    first.wait_for(&format!("CWD:{}", changed.display()));
    let moved = inspect_project_working_set(&client, &project);
    assert_ne!(moved.revision, working.revision);
    assert!(
        request(
            &client,
            project_terminal_claim(&project, &working.revision, &first_id, &original.epoch)
        )
        .is_err(),
        "old reviewed working-set revision remained actionable"
    );
    first.input(b"SCREEN:FIRST_AFTER_REAL_CWD_CHANGE\n");
    first.wait_for("FIRST_AFTER_REAL_CWD_CHANGE");
    let before_detach = wait_project_terminal_row(
        &client,
        &project,
        &moved.revision,
        &first_id,
        &original.epoch,
        "FIRST_AFTER_REAL_CWD_CHANGE",
    );
    let geometry = (runtime(&first_id).cols, runtime(&first_id).rows);
    first.child.reap_after_group_kill().unwrap();
    drop(first);
    let deadline = Instant::now() + Duration::from_secs(5);
    while runtime(&first_id).state == RuntimeState::Attached {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    let detached = wait_project_terminal_row(
        &client,
        &project,
        &moved.revision,
        &first_id,
        &original.epoch,
        "FIRST_AFTER_REAL_CWD_CHANGE",
    );
    assert_eq!(detached, before_detach);
    assert_eq!(runtime(&first_id).pid, original.pid);
    assert_eq!(runtime(&first_id).epoch, original.epoch);
    assert_eq!(
        runtime(&first_id).state,
        RuntimeState::Running,
        "preview acquired an attachment lease"
    );
    assert_eq!((runtime(&first_id).cols, runtime(&first_id).rows), geometry);
    assert_eq!(std::fs::read_to_string(&h.trace).unwrap(), trace);
    assert!(!native
        .context
        .claude_home
        .join("native-invocations")
        .exists());

    let bridge = h.root.join("terminal-preview-ssh");
    let calls = h.root.join("terminal-preview-ssh-calls");
    let expected = serde_json::json!([
        "-T",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oConnectTimeout=10",
        "-oServerAliveInterval=5",
        "-oServerAliveCountMax=2",
        "-oClearAllForwardings=yes",
        "-oForwardAgent=no",
        "-oForwardX11=no",
        "-oPermitLocalCommand=no",
        "--",
        "fixture-host",
        host_executable(),
        "--jterm-command-stdio"
    ]);
    let quote = |path: &std::path::Path| serde_json::to_string(&path.to_string_lossy()).unwrap();
    std::fs::write(&bridge, format!("#!/usr/bin/python3\nimport os,sys\nassert sys.argv[1:] == {expected}\nwith open({},'a') as f:f.write('read\\n')\nos.environ['JTERM_WORKSPACE_STATE_DIR']={}\nos.execv({},[{},'--jterm-command-stdio'])\n",quote(&calls),quote(&h.state),quote(&host_executable()),quote(&host_executable()))).unwrap();
    std::fs::set_permissions(&bridge, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = WorkspaceSshHost::new("fixture-host", host_executable(), local_host_id())
        .unwrap()
        .with_ssh_executable(&bridge)
        .unwrap();
    let remote = WorkspaceClient::with_ssh_host(config).unwrap();
    let remote_frame = wait_project_terminal_row(
        &remote,
        &project,
        &moved.revision,
        &first_id,
        &original.epoch,
        "FIRST_AFTER_REAL_CWD_CHANGE",
    );
    assert_eq!(remote_frame, detached);
    let attempts = std::fs::read_to_string(&calls).unwrap();
    assert!(request(
        &remote,
        WorkspaceCommand::Stop {
            id: first_id.clone()
        }
    )
    .is_err());
    assert_eq!(std::fs::read_to_string(&calls).unwrap(), attempts);
    assert_eq!(runtime(&first_id).pid, original.pid);
    assert_eq!(runtime(&first_id).state, RuntimeState::Running);
    assert_eq!((runtime(&first_id).cols, runtime(&first_id).rows), geometry);
    request(
        &client,
        WorkspaceCommand::Stop {
            id: first_id.clone(),
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    while runtime(&first_id).state.is_live() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(runtime(&first_id).state, RuntimeState::Exited);
    let exited_set = inspect_project_working_set(&client, &project);
    assert!(request(
        &client,
        project_terminal_claim(&project, &exited_set.revision, &first_id, &original.epoch)
    )
    .is_err());
    assert!(request(
        &remote,
        project_terminal_claim(&project, &exited_set.revision, &first_id, &original.epoch)
    )
    .is_err());
    assert_eq!(
        std::fs::read_to_string(&h.trace).unwrap(),
        trace,
        "read-only preview relaunched an exited provider"
    );
}
#[test]
fn mission_dependencies_distinguish_valid_independent_pins_from_a_changed_lock() {
    let h = Harness::new();
    let client = h.client();
    let first = h.root.join("dependency-first");
    let second = h.root.join("dependency-second");
    let pin_a = "a".repeat(40);
    let pin_b = "b".repeat(40);
    let source = |root: &std::path::Path, declared: &str, locked: &str| {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            format!(
                "[package]\nname = 'fixture'\nversion = '0.1.0'\n[dependencies]\njterm_core = {{git='https://github.com/beamiter/jterm_core.git',rev='{declared}'}}\n"
            ),
        )
        .unwrap();
        std::fs::write(
            root.join("Cargo.lock"),
            format!(
                "version = 4\n[[package]]\nname = 'jterm_core'\nversion = '0.2.0'\nsource = 'git+https://github.com/beamiter/jterm_core.git?rev={locked}#{locked}'\n"
            ),
        )
        .unwrap();
    };
    source(&first, &pin_a, &pin_a);
    source(&second, &pin_b, &pin_b);
    for root in [&first, &second] {
        assert!(Command::new("git")
            .args(["init", "-q"])
            .arg(root)
            .status()
            .unwrap()
            .success());
    }
    let mut mission = WorkspaceMission::new(
        "Dependency observation",
        "Inspect only declared repositories",
    );
    mission.repositories = vec![
        WorkspaceMissionRepository::new("fixture/first", &first).unwrap(),
        WorkspaceMissionRepository::new("fixture/second", &second).unwrap(),
    ];
    let WorkspaceReply::Mission { mission, .. } = request(
        &client,
        WorkspaceCommand::SaveMission {
            expected_revision: 0,
            mission,
        },
    )
    .unwrap() else {
        panic!("saved Mission");
    };
    let inspect = || {
        let WorkspaceReply::ProjectDependencies { report } = request(
            &client,
            WorkspaceCommand::InspectProjectDependencies {
                project_id: mission.id.clone(),
            },
        )
        .unwrap() else {
            panic!("dependency report");
        };
        report
    };
    let clean = inspect();
    assert_eq!(clean.project_id, mission.id);
    assert_eq!(clean.mission_revision, mission.revision);
    assert_eq!(clean.repositories.len(), 2);
    assert!(clean
        .repositories
        .iter()
        .all(|entry| entry.state == DependencyCheckState::Healthy && entry.issue_count == 0));
    assert_eq!(
        inspect(),
        clean,
        "unchanged inputs must preserve their fingerprint"
    );
    source(&second, &pin_b, &pin_a);
    let conflict = inspect();
    assert_eq!(
        conflict.repositories[0].state,
        DependencyCheckState::Healthy
    );
    assert_eq!(
        conflict.repositories[1].state,
        DependencyCheckState::Conflict
    );
    assert!(conflict.repositories[1].issue_count > 0);
    assert_ne!(conflict.revision, clean.revision);
    source(&second, &pin_b, &pin_b);
    assert_eq!(inspect(), clean);
    assert!(request(
        &client,
        WorkspaceCommand::InspectProjectDependencies {
            project_id: WorkspaceMission::new_id()
        },
    )
    .is_err());
    let WorkspaceReply::Mission {
        mission: unchanged, ..
    } = request(
        &client,
        WorkspaceCommand::ReadMission {
            id: mission.id.clone(),
        },
    )
    .unwrap()
    else {
        panic!("unchanged Mission");
    };
    assert_eq!(unchanged, mission);
    let WorkspaceReply::Catalog { rows } = request(&client, WorkspaceCommand::Refresh).unwrap()
    else {
        panic!("catalog");
    };
    assert!(
        rows.is_empty(),
        "dependency inspection must not create tasks"
    );
    assert!(
        !h.trace.exists(),
        "dependency inspection must not launch providers"
    );
}
