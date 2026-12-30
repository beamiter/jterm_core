//! Authenticated SSH access to an already-running remote Workspace host.
//! The command channel serves bounded read-only observations. A separate
//! project-terminal channel acquires the exact reviewed runtime's viewport.
//! Both verify host identity before sending data and use fixed remote modes.

pub(super) mod terminal;
pub use terminal::RemoteWorkspaceViewportAttachment;

use super::protocol::{
    encode_frame_reusing, frame_end, read_frame, recycle_frame, write_frame, MAX_FRAME_BYTES,
};
use super::{WorkspaceCommand, WorkspaceReply, PROTOCOL_VERSION};
use crate::supervised::SupervisedChild;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Component, Path, PathBuf};
use std::process::{ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

pub(super) const COMMAND_STDIO_FLAG: &str = "--jterm-command-stdio";
pub(super) const TERMINAL_STDIO_FLAG: &str = "--jterm-project-terminal-stdio";
pub(super) const HOST_ID_FLAG: &str = "--jterm-workspace-host-id";
const SSH_TIMEOUT: Duration = Duration::from_secs(75);
const HELLO_LIMIT: usize = 8192;
const DIAGNOSTIC_LIMIT: usize = 4096;

/// An explicitly configured SSH alias, installed remote executable and pinned
/// workspace host identity. Obtain the identity by running the remote program
/// with `--jterm-workspace-host-id` on that machine. SSH known-host verification
/// is independently required; the workspace identity does not replace it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceSshHost {
    pub alias: String,
    pub remote_executable: PathBuf,
    pub expected_host_id: String,
    ssh_executable: PathBuf,
}

impl WorkspaceSshHost {
    pub fn new(
        alias: impl Into<String>,
        remote_executable: impl AsRef<Path>,
        expected_host_id: impl Into<String>,
    ) -> Result<Self, String> {
        let host = Self {
            alias: alias.into(),
            remote_executable: remote_executable.as_ref().to_path_buf(),
            expected_host_id: expected_host_id.into(),
            ssh_executable: PathBuf::from("/usr/bin/ssh"),
        };
        host.validate()?;
        Ok(host)
    }

    /// Explicit local SSH executable for alternate packaging and fixture
    /// transports. Construction performs no network or filesystem access.
    pub fn with_ssh_executable(mut self, executable: impl AsRef<Path>) -> Result<Self, String> {
        self.ssh_executable = executable.as_ref().to_path_buf();
        self.validate()?;
        Ok(self)
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        if self.alias.is_empty()
            || self.alias.len() > 255
            || self.alias.starts_with('-')
            || !self
                .alias
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        {
            return Err("Choose an explicit SSH configuration alias containing only letters, digits, dots, underscores or hyphens".into());
        }
        let remote = self
            .remote_executable
            .to_str()
            .ok_or("Remote executable must be UTF-8")?;
        // OpenSSH invokes a remote login shell. Keep the executable a single
        // inert shell word; no shell quoting or user query interpolation occurs.
        if !self.remote_executable.is_absolute()
            || remote.len() > 4096
            || remote.ends_with('/')
            || !remote
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"/._-".contains(&byte))
            || self
                .remote_executable
                .components()
                .any(|part| !matches!(part, Component::RootDir | Component::Normal(_)))
        {
            return Err("Remote executable must be an absolute path with no spaces, parent traversal or shell metacharacters".into());
        }
        if !valid_host_identity(&self.expected_host_id) {
            return Err(
                "Provide the exact bounded host ID reported by the remote workspace executable"
                    .into(),
            );
        }
        if !self.ssh_executable.is_absolute() || self.ssh_executable.as_os_str().is_empty() {
            return Err("The local SSH executable must be an explicit absolute path".into());
        }
        Ok(())
    }

    fn command(&self, flag: &str) -> Command {
        let mut ssh = Command::new(&self.ssh_executable);
        ssh.args([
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
            self.alias.as_str(),
        ])
        .arg(&self.remote_executable)
        .arg(flag)
        .env_remove("JTERM_WORKSPACE_STATE_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        ssh
    }

    pub(super) fn request(&self, command: WorkspaceCommand) -> Result<WorkspaceReply, String> {
        self.request_with_timeout(command, SSH_TIMEOUT)
    }

    fn request_with_timeout(
        &self,
        command: WorkspaceCommand,
        timeout: Duration,
    ) -> Result<WorkspaceReply, String> {
        self.validate()?;
        let expected_reply = read_only_kind(&command).ok_or_else(read_only_error)?;
        let project = project_observation(&command)?;
        let mut ssh = self.command(COMMAND_STDIO_FLAG);
        let mut transport = SshTransport::spawn(&mut ssh, timeout)?;
        let result = (|| {
            let hello: RemoteHello = transport.read(HELLO_LIMIT)?;
            verify_hello(&hello, &self.expected_host_id)?;
            if !transport.pending.is_empty() {
                return Err("Remote workspace sent data before receiving a request".into());
            }
            let request_id = uuid::Uuid::new_v4().to_string();
            let request = RemoteRequest {
                version: PROTOCOL_VERSION,
                expected_host_id: self.expected_host_id.clone(),
                request_id: request_id.clone(),
                command,
            };
            // Nothing from the request is sent before the identity handshake.
            transport.write(&request)?;
            let response: RemoteResponse = transport.read(MAX_FRAME_BYTES)?;
            if response.version != PROTOCOL_VERSION
                || response.host_id != self.expected_host_id
                || response.request_id != request_id
            {
                return Err("Remote workspace response identity or protocol changed; request was not retried".into());
            }
            transport.finish()?;
            match response.result {
                Ok(reply) if expected_reply.matches(&reply) => {
                    verify_project_observation(&reply, &self.expected_host_id, project.as_ref())?;
                    Ok(reply)
                }
                Ok(_) => Err(
                    "Remote workspace returned an unexpected reply; no local action was taken"
                        .into(),
                ),
                Err(error) => Err(crate::review_input::safe_inline_display(
                    &crate::redact::redact_secrets(&error),
                    2048,
                )),
            }
        })();
        result.map_err(|error| transport.diagnostic(&error))
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct RemoteHello {
    version: u32,
    host_id: String,
    mode: String,
}
#[derive(Debug, Serialize, Deserialize)]
struct RemoteRequest {
    version: u32,
    expected_host_id: String,
    request_id: String,
    command: WorkspaceCommand,
}
#[derive(Debug, Serialize, Deserialize)]
struct RemoteResponse {
    version: u32,
    host_id: String,
    request_id: String,
    result: Result<WorkspaceReply, String>,
}

fn valid_host_identity(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && crate::review_input::validate(value).is_ok()
}
fn verify_hello(hello: &RemoteHello, expected: &str) -> Result<(), String> {
    if hello.version != PROTOCOL_VERSION || hello.mode != "read-only" {
        return Err(
            "Remote workspace protocol mismatch; update the remote host and frontend together"
                .into(),
        );
    }
    if hello.host_id != expected {
        return Err("Remote workspace host identity mismatch; no query was sent".into());
    }
    Ok(())
}
fn read_only_error() -> String {
    "SSH Workspace is read-only. Starting, attaching, sending, approving, stopping and all metadata changes are unavailable through this connection".into()
}

#[derive(Clone, Copy)]
enum ReadOnlyKind {
    Catalog,
    CatalogPage,
    Search,
    SearchDocument,
    Context,
    Result,
    Queue,
    ProjectWorkingSet,
    ProjectTerminal,
}
impl ReadOnlyKind {
    fn matches(self, reply: &WorkspaceReply) -> bool {
        matches!(
            (self, reply),
            (Self::Catalog, WorkspaceReply::Catalog { .. })
                | (Self::CatalogPage, WorkspaceReply::CatalogPage { .. })
                | (Self::Search, WorkspaceReply::Search { .. })
                | (Self::SearchDocument, WorkspaceReply::SearchDocument { .. })
                | (Self::Context, WorkspaceReply::Context { .. })
                | (Self::Result, WorkspaceReply::Result { .. })
                | (Self::Queue, WorkspaceReply::Queue { .. })
                | (
                    Self::ProjectWorkingSet,
                    WorkspaceReply::ProjectWorkingSet { .. }
                )
                | (
                    Self::ProjectTerminal,
                    WorkspaceReply::ProjectTerminal { .. }
                )
        )
    }
}
fn read_only_kind(command: &WorkspaceCommand) -> Option<ReadOnlyKind> {
    Some(match command {
        WorkspaceCommand::Refresh => ReadOnlyKind::Catalog,
        WorkspaceCommand::CatalogPage { .. } => ReadOnlyKind::CatalogPage,
        WorkspaceCommand::Search { .. } => ReadOnlyKind::Search,
        WorkspaceCommand::ReadSearchDocument { .. } => ReadOnlyKind::SearchDocument,
        WorkspaceCommand::ReadContext { .. } | WorkspaceCommand::ReadReviewedContext { .. } => {
            ReadOnlyKind::Context
        }
        WorkspaceCommand::InspectResult { .. } => ReadOnlyKind::Result,
        WorkspaceCommand::QueueSnapshot => ReadOnlyKind::Queue,
        WorkspaceCommand::InspectProjectWorkingSet { .. } => ReadOnlyKind::ProjectWorkingSet,
        WorkspaceCommand::InspectProjectTerminal { .. } => ReadOnlyKind::ProjectTerminal,
        _ => return None,
    })
}
pub(super) fn is_read_only_command(command: &WorkspaceCommand) -> bool {
    read_only_kind(command).is_some()
}

enum ProjectObservation {
    WorkingSet(String),
    Terminal(super::project_working_set::PreviewTarget),
}

fn project_observation(command: &WorkspaceCommand) -> Result<Option<ProjectObservation>, String> {
    match command {
        WorkspaceCommand::InspectProjectWorkingSet { root } => {
            super::normalize_project_working_set_root(root)
                .map(ProjectObservation::WorkingSet)
                .map(Some)
        }
        WorkspaceCommand::InspectProjectTerminal {
            root,
            revision,
            conversation,
            epoch,
        } => super::project_working_set::PreviewTarget::new(root, revision, conversation, epoch)
            .map(ProjectObservation::Terminal)
            .map(Some),
        _ => Ok(None),
    }
}

fn verify_project_observation(
    reply: &WorkspaceReply,
    host_id: &str,
    project: Option<&ProjectObservation>,
) -> Result<(), String> {
    match (project, reply) {
        (
            Some(ProjectObservation::WorkingSet(root)),
            WorkspaceReply::ProjectWorkingSet { snapshot },
        ) => snapshot.validate_for(host_id, root),
        (
            Some(ProjectObservation::Terminal(target)),
            WorkspaceReply::ProjectTerminal { snapshot },
        ) => target.verify(snapshot, host_id),
        (None, _) => Ok(()),
        _ => Err("Workspace returned an unexpected project inspection reply".into()),
    }
}

/// One stdin command, one stdout response. Both endpoints enforce the same
/// read-only allowlist. The remote helper never creates or starts a host.
pub(super) fn run_stdio() -> Result<(), String> {
    let host_id = super::local_host_id();
    if !valid_host_identity(&host_id) {
        return Err("This machine has no usable workspace host identity".into());
    }
    let mut output = std::io::stdout().lock();
    write_frame(
        &mut output,
        &RemoteHello {
            version: PROTOCOL_VERSION,
            host_id: host_id.clone(),
            mode: "read-only".into(),
        },
    )?;
    let request: RemoteRequest =
        read_frame(&mut std::io::stdin().lock())?.ok_or("No remote workspace command supplied")?;
    let result = (|| {
        if request.version != PROTOCOL_VERSION || request.expected_host_id != host_id {
            return Err("Remote workspace identity or protocol mismatch".into());
        }
        if uuid::Uuid::parse_str(&request.request_id).is_err() {
            return Err("Invalid remote workspace request identity".into());
        }
        let expected = read_only_kind(&request.command).ok_or_else(read_only_error)?;
        let project = project_observation(&request.command)?;
        let paths = super::ownership::Paths::locate()?;
        let stream = super::client::connect(&paths, false, None)?;
        let reply = super::client::command_request(stream, request.command)?;
        if !expected.matches(&reply) {
            return Err("Workspace host returned an unexpected read-only reply".into());
        }
        verify_project_observation(&reply, &host_id, project.as_ref())?;
        Ok(reply)
    })();
    write_frame(
        &mut output,
        &RemoteResponse {
            version: PROTOCOL_VERSION,
            host_id,
            request_id: request.request_id,
            result,
        },
    )
}

/// Wake as soon as a nonblocking pipe can progress. On interruption return
/// to the caller so it can check its original deadline before retrying.
fn wait_for_pipe(
    pipe: &impl AsRawFd,
    events: i16,
    errors: Option<&ChildStderr>,
    deadline: Instant,
) -> Result<(), String> {
    // Drain diagnostics during backpressure on either data pipe. A negative
    // descriptor tells poll to ignore stderr after EOF and in stdio mode.
    let mut fds = [
        libc::pollfd {
            fd: pipe.as_raw_fd(),
            events,
            revents: 0,
        },
        libc::pollfd {
            fd: errors.map_or(-1, AsRawFd::as_raw_fd),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    let timeout = deadline.saturating_duration_since(Instant::now());
    let ms = timeout.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32;
    // SAFETY: the array and all borrowed pipes live through poll.
    if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, ms) } < 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error.to_string());
        }
    }
    Ok(())
}

/// Nonblocking reads can return a fragment, several frames, or no data at
/// all. Keep the checked prefix across retries and leave read-ahead visible
/// to the identity and sequence checks.
#[derive(Default)]
struct PendingFrame {
    bytes: Vec<u8>,
    // Both offsets are absolute. Only [start, scanned) counts against
    // the next frame's budget when a read supplied several messages.
    start: usize,
    scanned: usize,
}

impl PendingFrame {
    fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    fn decode<T: serde::de::DeserializeOwned>(
        &mut self,
        limit: usize,
        overflow: &'static str,
        invalid: &'static str,
    ) -> Result<Option<T>, String> {
        let Some(count) = frame_end(
            &self.bytes[self.scanned..],
            limit.saturating_sub(self.scanned - self.start),
            overflow,
        )?
        else {
            // Compact a partial tail once before reading more. Advancing
            // through complete frames never moves the following bytes.
            if self.start != 0 {
                self.bytes.drain(..self.start);
                self.start = 0;
            }
            self.scanned = self.bytes.len();
            return Ok(None);
        };
        let end = self.scanned + count;
        let value = serde_json::from_slice(&self.bytes[self.start..end]).map_err(|_| invalid)?;
        if end == self.bytes.len() {
            self.bytes.clear();
            self.start = 0;
        } else {
            self.start = end;
        }
        self.scanned = self.start;
        Ok(Some(value))
    }
}

struct SshTransport {
    child: SupervisedChild,
    input: Option<ChildStdin>,
    output: ChildStdout,
    errors: Option<ChildStderr>,
    pending: PendingFrame,
    outgoing: Vec<u8>,
    diagnostics: Vec<u8>,
    deadline: Instant,
}
impl SshTransport {
    fn spawn(command: &mut Command, timeout: Duration) -> Result<Self, String> {
        let mut child = SupervisedChild::spawn(command)
            .map_err(|error| format!("Could not start SSH observation: {error}"))?;
        let input = child.take_stdin().ok_or("SSH stdin unavailable")?;
        let output = child.take_stdout().ok_or("SSH stdout unavailable")?;
        let errors = child.take_stderr().ok_or("SSH stderr unavailable")?;
        for fd in [input.as_raw_fd(), output.as_raw_fd(), errors.as_raw_fd()] {
            // These are exclusively owned pipe descriptors. Nonblocking I/O
            // keeps a malicious or disconnected peer within the same deadline.
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
            {
                return Err(std::io::Error::last_os_error().to_string());
            }
        }
        Ok(Self {
            child,
            input: Some(input),
            output,
            errors: Some(errors),
            pending: PendingFrame::default(),
            outgoing: Vec::new(),
            diagnostics: Vec::new(),
            deadline: Instant::now() + timeout,
        })
    }
    fn check_deadline(&self) -> Result<(), String> {
        if Instant::now() >= self.deadline {
            Err("SSH workspace request timed out; it was not retried".into())
        } else {
            Ok(())
        }
    }
    fn drain_errors(&mut self) {
        let Some(errors) = self.errors.as_mut() else {
            return;
        };
        let mut bytes = [0u8; 4096];
        for _ in 0..8 {
            match errors.read(&mut bytes) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Ok(0) | Err(_) => {
                    self.errors = None;
                    break;
                }
                Ok(count) => {
                    let keep = count.min(DIAGNOSTIC_LIMIT.saturating_sub(self.diagnostics.len()));
                    self.diagnostics.extend_from_slice(&bytes[..keep]);
                }
            }
        }
    }
    fn read<T: serde::de::DeserializeOwned>(&mut self, limit: usize) -> Result<T, String> {
        let mut chunk = [0u8; 16 * 1024];
        loop {
            self.check_deadline()?;
            self.drain_errors();
            if let Some(value) = self.pending.decode(
                limit,
                "Remote workspace frame exceeds its limit",
                "Remote workspace returned invalid JSON",
            )? {
                return Ok(value);
            }
            match self.output.read(&mut chunk) {
                Ok(0) => return Err(
                    "SSH workspace connection closed before its response; request was not retried"
                        .into(),
                ),
                Ok(count) => self.pending.bytes.extend_from_slice(&chunk[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => wait_for_pipe(
                    &self.output,
                    libc::POLLIN,
                    self.errors.as_ref(),
                    self.deadline,
                )?,
                Err(error) => return Err(format!("SSH workspace output failed: {error}")),
            }
        }
    }
    fn write(&mut self, request: &RemoteRequest) -> Result<(), String> {
        self.write_message(request, MAX_FRAME_BYTES)?;
        self.input.take();
        Ok(())
    }
    fn write_message(&mut self, request: &impl Serialize, limit: usize) -> Result<(), String> {
        let bytes = encode_frame_reusing(
            std::mem::take(&mut self.outgoing),
            request,
            limit,
            "Remote workspace request exceeds its frame budget",
        )?;
        let mut written = 0;
        while written < bytes.len() {
            self.check_deadline()?;
            self.drain_errors();
            let input = self.input.as_mut().ok_or("SSH stdin closed")?;
            match input.write(&bytes[written..]) {
                Ok(0) => {
                    return Err(
                        "SSH workspace stopped accepting its request; it was not retried".into(),
                    )
                }
                Ok(count) => written += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    wait_for_pipe(input, libc::POLLOUT, self.errors.as_ref(), self.deadline)?
                }
                Err(error) => {
                    return Err(format!(
                        "SSH workspace input failed; request was not retried: {error}"
                    ))
                }
            }
        }
        self.outgoing = recycle_frame(bytes);
        Ok(())
    }
    fn finish(&mut self) -> Result<(), String> {
        const EXTRA: &str =
            "Remote workspace sent data after its response; request was not retried";
        if !self.pending.is_empty() {
            return Err(EXTRA.into());
        }
        loop {
            self.check_deadline()?;
            self.drain_errors();
            let exited = self
                .child
                .root_has_exited()
                .map_err(|error| error.to_string())?;
            // A second response can arrive in a later read. Detect it even
            // when the child is blocked writing more than the pipe can hold.
            match self.output.read(&mut [0]) {
                Ok(0) => {}
                Ok(_) => return Err(EXTRA.into()),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(format!("SSH workspace output failed: {error}")),
            }
            if exited {
                let status = self
                    .child
                    .reap_after_group_kill()
                    .map_err(|error| error.to_string())?;
                return if status.success() {
                    Ok(())
                } else {
                    Err("SSH workspace exited unsuccessfully; request was not retried".into())
                };
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn diagnostic(&mut self, error: &str) -> String {
        self.drain_errors();
        let detail = crate::review_input::safe_inline_display(
            &crate::redact::redact_secrets(&String::from_utf8_lossy(&self.diagnostics)),
            1024,
        );
        if detail.trim().is_empty() {
            error.into()
        } else {
            format!("{error}: {detail}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragmented_frames_resume_at_the_checked_prefix_and_preserve_read_ahead() {
        let mut pending = PendingFrame::default();
        let first = b"\"a\\nb\"\r\n";
        let read =
            |pending: &mut PendingFrame| pending.decode::<String>(first.len(), "limit", "invalid");
        for &byte in &first[..first.len() - 1] {
            pending.bytes.push(byte);
            assert_eq!(read(&mut pending).unwrap(), None);
            assert_eq!(pending.scanned, pending.bytes.len());
            // No new bytes on a nonblocking retry.
            assert_eq!(read(&mut pending).unwrap(), None);
        }
        pending.bytes.extend_from_slice(b"\n17\n");
        assert_eq!(read(&mut pending).unwrap().as_deref(), Some("a\nb"));
        assert!(!pending.is_empty());
        assert_eq!(
            pending.decode::<u8>(3, "limit", "invalid").unwrap(),
            Some(17)
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn coalesced_frames_keep_independent_limits_and_compact_only_a_partial_tail() {
        let mut pending = PendingFrame::default();
        pending.bytes.extend_from_slice(b"1234\n5\n67");
        let read = |p: &mut PendingFrame, limit| p.decode::<u16>(limit, "limit", "invalid");
        assert_eq!(read(&mut pending, 5).unwrap(), Some(1234));
        assert_eq!(read(&mut pending, 2).unwrap(), Some(5));
        assert_eq!(pending.bytes, b"1234\n5\n67");
        assert!(!pending.is_empty());
        assert_eq!(read(&mut pending, 3).unwrap(), None);
        assert_eq!(pending.bytes, b"67");
        assert_eq!(pending.scanned, 2);
        pending.bytes.extend_from_slice(b"\n89\n");
        assert_eq!(read(&mut pending, 3).unwrap(), Some(67));
        assert_eq!(read(&mut pending, 2).unwrap_err(), "limit");
        assert_eq!(read(&mut pending, 3).unwrap(), Some(89));
        assert!(pending.is_empty());
        pending.bytes.extend_from_slice(b"1\n!\n");
        assert_eq!(read(&mut pending, 2).unwrap(), Some(1));
        assert_eq!(read(&mut pending, 2).unwrap_err(), "invalid");
        assert!(!pending.is_empty());
    }

    #[test]
    fn partial_remote_frames_enforce_the_full_wire_limit_before_parsing() {
        for suffix in [b"3".as_slice(), b"3\n", b"3\n4\n"] {
            let mut pending = PendingFrame::default();
            pending.bytes.extend_from_slice(b"12");
            assert_eq!(pending.decode::<u8>(3, "limit", "invalid").unwrap(), None);
            pending.bytes.extend_from_slice(suffix);
            assert_eq!(
                pending.decode::<u8>(3, "limit", "invalid").unwrap_err(),
                "limit"
            );
        }
        let mut pending = PendingFrame::default();
        pending.bytes.extend_from_slice(b"!\n");
        assert_eq!(
            pending.decode::<u8>(2, "limit", "invalid").unwrap_err(),
            "invalid"
        );
    }

    #[test]
    fn alias_executable_and_identity_are_inert_explicit_configuration() {
        assert!(WorkspaceSshHost::new(
            "build-host",
            "/opt/jterm/bin/jterm-sessiond",
            "fixture-host"
        )
        .is_ok());
        for alias in ["-oProxyCommand=x", "host;id", "host name", "user@host", ""] {
            assert!(WorkspaceSshHost::new(alias, "/bin/jterm-sessiond", "fixture").is_err());
        }
        for executable in [
            "jterm-sessiond",
            "/bin/a b",
            "/bin/$(id)",
            "/bin/a;id",
            "/bin/../a",
        ] {
            assert!(WorkspaceSshHost::new("host", executable, "fixture").is_err());
        }
        assert!(WorkspaceSshHost::new("host", "/bin/jterm-sessiond", "host\nother").is_err());
        assert!(!is_read_only_command(&WorkspaceCommand::CreateChat {
            title: "No".into()
        }));
        assert!(is_read_only_command(
            &WorkspaceCommand::ReadReviewedContext {
                id: super::super::ConversationId("task".into()),
                expected_revision: 1,
                expected_cwd: "/project".into(),
                expected_mission: "mission".into(),
                expected_mission_revision: 1,
                expected_incarnation: "run".into(),
            }
        ));
        assert!(!is_read_only_command(&WorkspaceCommand::QueueUpdate {
            update: super::super::WorkspaceQueueUpdate {
                expected_revision: 0,
                change: super::super::WorkspaceQueueChange::Remove {
                    id: super::super::ConversationId("task".into())
                }
            }
        }));
    }
    #[test]
    fn ssh_drains_diagnostics_and_checks_for_output_after_the_last_frame() {
        let mut command = Command::new("/usr/bin/python3");
        command
            .args([
                "-c",
                r#"
import os, sys
sys.stderr.buffer.write(b'x' * (1024 * 1024))
sys.stderr.flush()
os.close(2)
print(42, flush=True)
sys.stdin.buffer.readline()
print(43, flush=True)
"#,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut transport = SshTransport::spawn(&mut command, Duration::from_secs(5)).unwrap();
        assert_eq!(transport.read::<u8>(3).unwrap(), 42);
        assert_eq!(transport.diagnostics, vec![b'x'; DIAGNOSTIC_LIMIT]);
        assert!(transport.pending.is_empty());
        // Only release the extra frame once read-ahead cannot contain it.
        transport.write_message(&true, 5).unwrap();
        assert!(transport
            .finish()
            .unwrap_err()
            .contains("data after its response"));
    }

    #[test]
    fn a_stalled_ssh_child_is_bounded_and_not_retried() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("jterm-ssh-timeout-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("ssh");
        let attempts = root.join("attempts");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf x >> '{}'\nsleep 60\n",
                attempts.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let config = WorkspaceSshHost::new("fixture", "/bin/jterm-sessiond", "fixture")
            .unwrap()
            .with_ssh_executable(script)
            .unwrap();
        let started = Instant::now();
        assert!(config
            .request_with_timeout(WorkspaceCommand::Refresh, Duration::from_millis(80))
            .unwrap_err()
            .contains("timed out"));
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(std::fs::read(&attempts).unwrap(), b"x");
        let _ = std::fs::remove_dir_all(root);
    }
}
