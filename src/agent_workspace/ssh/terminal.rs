//! One reviewed project terminal over a dedicated authenticated SSH channel.
use super::{
    wait_for_pipe, PendingFrame, RemoteHello, SshTransport, WorkspaceSshHost, HELLO_LIMIT,
    SSH_TIMEOUT, TERMINAL_STDIO_FLAG,
};
use crate::agent_workspace::protocol::{encode_frame_reusing, recycle_frame, MAX_FRAME_BYTES};
use crate::agent_workspace::{
    local_host_id, ProjectTerminalTarget, RuntimeSnapshot, WorkspaceViewportAttachment,
    WorkspaceViewportOperation as Operation, WorkspaceViewportReply as Reply, PROTOCOL_VERSION,
};
use jterm_protocol::terminal::{self as wire, Update, WireFrame};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

const OPERATION_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REQUEST: usize = 32 * 1024;
const MAX_TEXT: usize = 4096;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OpenRequest {
    version: u32,
    expected_host_id: String,
    request_id: String,
    target: ProjectTerminalTarget,
    rows: u16,
    cols: u16,
    generation: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Opened {
    snapshot: RuntimeSnapshot,
    frame: WireFrame,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OpenResponse {
    version: u32,
    host_id: String,
    request_id: String,
    result: Result<Opened, String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OperationRequest {
    version: u32,
    expected_host_id: String,
    request_id: String,
    sequence: u32,
    operation: Operation,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OperationResponse {
    version: u32,
    host_id: String,
    request_id: String,
    sequence: u32,
    result: Result<Reply, String>,
}

/// A single serialized remote viewport connection. Its original owner keeps
/// the PTY alive when this connection is detached or dropped.
pub struct RemoteWorkspaceViewportAttachment {
    transport: Option<SshTransport>,
    host_id: String,
    request_id: String,
    sequence: u32,
    session: String,
    generation: u32,
    rows: usize,
    cols: usize,
}

impl WorkspaceSshHost {
    /// Acquire the existing terminal selected from an explicitly reviewed
    /// project snapshot. A missing, stale or busy runtime is returned as an error.
    pub fn attach_project_terminal(
        &self,
        target: &ProjectTerminalTarget,
        rows: u16,
        cols: u16,
        generation: u32,
    ) -> Result<
        (
            RemoteWorkspaceViewportAttachment,
            RuntimeSnapshot,
            WireFrame,
        ),
        String,
    > {
        self.validate()?;
        target.validate()?;
        validate_dimensions(rows, cols, generation)?;
        let mut command = self.command(TERMINAL_STDIO_FLAG);
        let mut transport = SshTransport::spawn(&mut command, SSH_TIMEOUT)?;
        let result: Result<(String, RuntimeSnapshot, WireFrame), String> = (|| {
            let hello: RemoteHello = transport.read(HELLO_LIMIT)?;
            if hello.version != PROTOCOL_VERSION
                || hello.host_id != self.expected_host_id
                || hello.mode != "project-terminal"
            {
                return Err("Remote project terminal identity or protocol mismatch".into());
            }
            if !transport.pending.is_empty() {
                return Err("Remote terminal sent data before receiving its selection".into());
            }
            let request_id = uuid::Uuid::new_v4().to_string();
            transport.write_message(
                &OpenRequest {
                    version: PROTOCOL_VERSION,
                    expected_host_id: self.expected_host_id.clone(),
                    request_id: request_id.clone(),
                    target: target.clone(),
                    rows,
                    cols,
                    generation,
                },
                MAX_REQUEST,
            )?;
            let response: OpenResponse = transport.read(MAX_FRAME_BYTES)?;
            verify_identity(
                response.version,
                &response.host_id,
                &response.request_id,
                &self.expected_host_id,
                &request_id,
            )?;
            if !transport.pending.is_empty() {
                return Err("Remote terminal sent an unsolicited response".into());
            }
            let Opened { snapshot, frame } = response.result.map_err(safe_error)?;
            target.validate_attachment(&snapshot, &frame, rows, cols, generation)?;
            Ok((request_id, snapshot, frame))
        })();
        let (request_id, snapshot, frame) = result.map_err(|error| transport.diagnostic(&error))?;
        let attachment = RemoteWorkspaceViewportAttachment {
            transport: Some(transport),
            host_id: self.expected_host_id.clone(),
            request_id,
            sequence: 0,
            session: frame.session.clone(),
            generation,
            rows: frame.rows.len(),
            cols: frame.cols,
        };
        Ok((attachment, snapshot, frame))
    }
}

impl RemoteWorkspaceViewportAttachment {
    /// Execute once on this exact SSH connection. A transport or protocol
    /// failure closes the view and never replays an uncertain operation.
    pub fn execute(&mut self, operation: Operation) -> Result<Reply, String> {
        validate_operation(&operation)?;
        let sequence = self
            .sequence
            .checked_add(1)
            .ok_or("Remote terminal sequence exhausted")?;
        let detach = matches!(operation, Operation::Detach);
        let poll = matches!(operation, Operation::Poll);
        let result: Result<Reply, String> = (|| {
            let transport = self
                .transport
                .as_mut()
                .ok_or("Remote terminal connection is closed")?;
            transport.deadline = Instant::now() + OPERATION_TIMEOUT;
            transport.write_message(
                &OperationRequest {
                    version: PROTOCOL_VERSION,
                    expected_host_id: self.host_id.clone(),
                    request_id: self.request_id.clone(),
                    sequence,
                    operation,
                },
                MAX_REQUEST,
            )?;
            let response: OperationResponse = transport.read(MAX_FRAME_BYTES)?;
            verify_identity(
                response.version,
                &response.host_id,
                &response.request_id,
                &self.host_id,
                &self.request_id,
            )?;
            if response.sequence != sequence || !transport.pending.is_empty() {
                return Err("Remote terminal response sequence changed".into());
            }
            let reply = response.result.map_err(safe_error)?;
            match &reply {
                Reply::Receipt if !poll => {}
                Reply::Polled { update } if poll => {
                    if let Some(update) = &update.frame {
                        self.verify_frame(update)?;
                    }
                }
                _ => return Err("Remote terminal returned an unexpected operation reply".into()),
            }
            Ok(reply)
        })();
        match result {
            Ok(reply) => {
                self.sequence = sequence;
                if detach {
                    self.transport.take();
                }
                Ok(reply)
            }
            Err(error) => {
                let message = self
                    .transport
                    .as_mut()
                    .map_or(error.clone(), |t| t.diagnostic(&error));
                self.transport.take();
                Err(message)
            }
        }
    }

    fn verify_frame(&mut self, update: &Update) -> Result<(), String> {
        let valid = match update {
            Update::Snapshot { frame } => {
                let valid = frame.version == wire::VERSION
                    && frame.session == self.session
                    && frame.epoch == self.generation
                    && (1..=256).contains(&frame.cols)
                    && (1..=120).contains(&frame.rows.len())
                    && frame.rows.iter().all(|row| row.len() == frame.cols)
                    && frame.cursor_col < frame.cols
                    && frame.cursor_row < frame.rows.len();
                if valid {
                    self.rows = frame.rows.len();
                    self.cols = frame.cols;
                }
                valid
            }
            Update::Delta { frame } => {
                frame.version == wire::VERSION
                    && frame.session == self.session
                    && frame.epoch == self.generation
                    && frame.base_revision < frame.revision
                    && frame.cursor_col < self.cols
                    && frame.cursor_row < self.rows
                    && frame.rows.len() <= self.rows
                    && frame
                        .rows
                        .iter()
                        .all(|row| row.index < self.rows && row.cells.len() == self.cols)
                    && frame
                        .rows
                        .windows(2)
                        .all(|rows| rows[0].index < rows[1].index)
            }
        };
        if valid {
            Ok(())
        } else {
            Err("Remote terminal returned an invalid viewport frame".into())
        }
    }
}

fn verify_identity(
    version: u32,
    host: &str,
    request: &str,
    expected_host: &str,
    expected_request: &str,
) -> Result<(), String> {
    if version == PROTOCOL_VERSION && host == expected_host && request == expected_request {
        Ok(())
    } else {
        Err("Remote terminal response identity or protocol changed".into())
    }
}

fn safe_error(error: String) -> String {
    crate::review_input::safe_inline_display(&crate::redact::redact_secrets(&error), 2048)
}

fn validate_dimensions(rows: u16, cols: u16, generation: u32) -> Result<(), String> {
    if generation != 0 && (1..=120).contains(&rows) && (1..=256).contains(&cols) {
        Ok(())
    } else {
        Err("Remote terminal dimensions or generation are out of bounds".into())
    }
}

fn validate_operation(operation: &Operation) -> Result<(), String> {
    let valid = match operation {
        Operation::Key { name, .. } => name.len() <= 64,
        Operation::Text { text } | Operation::Paste { text } => text.len() <= MAX_TEXT,
        Operation::Resize { rows, cols } => (1..=120).contains(rows) && (1..=256).contains(cols),
        _ => true,
    };
    if valid {
        Ok(())
    } else {
        Err("Remote terminal operation exceeds its limits".into())
    }
}

pub(in crate::agent_workspace) fn run_stdio() -> Result<(), String> {
    let host_id = local_host_id();
    if !super::valid_host_identity(&host_id) {
        return Err("This machine has no usable Workspace host identity".into());
    }
    let mut pipe = StdioTransport::new()?;
    pipe.write(&RemoteHello {
        version: PROTOCOL_VERSION,
        host_id: host_id.clone(),
        mode: "project-terminal".into(),
    })?;
    let request: OpenRequest = pipe
        .read()?
        .ok_or("No project terminal selection supplied")?;
    verify_identity(
        request.version,
        &request.expected_host_id,
        &request.request_id,
        &host_id,
        &request.request_id,
    )?;
    if uuid::Uuid::parse_str(&request.request_id).is_err() {
        return Err("Invalid project terminal request identity".into());
    }
    let opened = (|| {
        request.target.validate()?;
        validate_dimensions(request.rows, request.cols, request.generation)?;
        let (attachment, snapshot, frame) = WorkspaceViewportAttachment::reattach_project(
            &request.target,
            request.rows,
            request.cols,
            request.generation,
        )?;
        request.target.validate_attachment(
            &snapshot,
            &frame,
            request.rows,
            request.cols,
            request.generation,
        )?;
        Ok((attachment, snapshot, frame))
    })();
    let mut attachment = match opened {
        Ok((attachment, snapshot, frame)) => {
            pipe.write(&OpenResponse {
                version: PROTOCOL_VERSION,
                host_id: host_id.clone(),
                request_id: request.request_id.clone(),
                result: Ok(Opened { snapshot, frame }),
            })?;
            attachment
        }
        Err(error) => {
            pipe.write(&OpenResponse {
                version: PROTOCOL_VERSION,
                host_id,
                request_id: request.request_id,
                result: Err(safe_error(error)),
            })?;
            return Ok(());
        }
    };
    let mut previous = 0u32;
    loop {
        let Some(operation): Option<OperationRequest> = pipe.read()? else {
            return Ok(());
        };
        verify_identity(
            operation.version,
            &operation.expected_host_id,
            &operation.request_id,
            &host_id,
            &request.request_id,
        )?;
        if previous.checked_add(1) != Some(operation.sequence) {
            return Err("Project terminal operation sequence changed".into());
        }
        validate_operation(&operation.operation)?;
        let detach = matches!(operation.operation, Operation::Detach);
        let result = attachment
            .execute(operation.operation)
            .map_err(safe_error)
            .map(|mut reply| {
                if let Reply::Polled { update } = &mut reply {
                    update.status = safe_error(std::mem::take(&mut update.status));
                }
                reply
            });
        let failed = result.is_err();
        pipe.write(&OperationResponse {
            version: PROTOCOL_VERSION,
            host_id: host_id.clone(),
            request_id: request.request_id.clone(),
            sequence: operation.sequence,
            result,
        })?;
        previous = operation.sequence;
        if detach || failed {
            return Ok(());
        }
    }
}

/// Nonblocking stdio bounds partial requests, blocked responses and idle peers.
/// The previous flags are restored for embedded callers before returning.
struct StdioTransport {
    input: std::io::Stdin,
    output: std::io::Stdout,
    original: Vec<(i32, i32)>,
    pending: PendingFrame,
    outgoing: Vec<u8>,
}

impl StdioTransport {
    fn new() -> Result<Self, String> {
        let mut pipe = Self {
            input: std::io::stdin(),
            output: std::io::stdout(),
            original: Vec::new(),
            pending: PendingFrame::default(),
            outgoing: Vec::new(),
        };
        for fd in [pipe.input.as_raw_fd(), pipe.output.as_raw_fd()] {
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
            {
                return Err(std::io::Error::last_os_error().to_string());
            }
            pipe.original.push((fd, flags));
        }
        Ok(pipe)
    }

    fn read<T: DeserializeOwned>(&mut self) -> Result<Option<T>, String> {
        let deadline = Instant::now() + SSH_TIMEOUT;
        let mut bytes = [0u8; 8192];
        loop {
            if let Some(value) = self.pending.decode(
                MAX_REQUEST,
                "Project terminal request exceeds its frame budget",
                "Invalid project terminal request JSON",
            )? {
                return Ok(Some(value));
            }
            check_deadline(deadline)?;
            let count = unsafe {
                libc::read(
                    self.input.as_raw_fd(),
                    bytes.as_mut_ptr().cast(),
                    bytes.len(),
                )
            };
            let result = if count < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(count as usize)
            };
            match result {
                Ok(0) if self.pending.is_empty() => return Ok(None),
                Ok(0) => return Err("Project terminal request was truncated".into()),
                Ok(count) => self.pending.bytes.extend_from_slice(&bytes[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    wait_for_pipe(&self.input, libc::POLLIN, None, deadline)?
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    }

    fn write(&mut self, value: &impl Serialize) -> Result<(), String> {
        let bytes = encode_frame_reusing(
            std::mem::take(&mut self.outgoing),
            value,
            MAX_FRAME_BYTES,
            "Project terminal response exceeds its frame budget",
        )?;
        let deadline = Instant::now() + OPERATION_TIMEOUT;
        let mut written = 0;
        while written < bytes.len() {
            check_deadline(deadline)?;
            let count = unsafe {
                libc::write(
                    self.output.as_raw_fd(),
                    bytes[written..].as_ptr().cast(),
                    bytes.len() - written,
                )
            };
            let result = if count < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(count as usize)
            };
            match result {
                Ok(0) => return Err("Project terminal output closed".into()),
                Ok(count) => written += count,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    wait_for_pipe(&self.output, libc::POLLOUT, None, deadline)?
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        self.outgoing = recycle_frame(bytes);
        Ok(())
    }
}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        for (fd, flags) in &self.original {
            unsafe {
                libc::fcntl(*fd, libc::F_SETFL, *flags);
            }
        }
    }
}

fn check_deadline(deadline: Instant) -> Result<(), String> {
    if Instant::now() < deadline {
        Ok(())
    } else {
        Err("Project terminal transport timed out".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_host_is_rejected_before_the_project_selection_is_sent() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("jterm-project-ssh-host-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let script = root.join("ssh");
        let trace = root.join("request");
        std::fs::write(&trace, []).unwrap();
        let hello = serde_json::to_string(&RemoteHello {
            version: PROTOCOL_VERSION,
            host_id: "other-host".into(),
            mode: "project-terminal".into(),
        })
        .unwrap();
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' '{}'\ncat > '{}'\n",
                hello,
                trace.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let host = WorkspaceSshHost::new("fixture", "/bin/jterm-sessiond", "expected-host")
            .unwrap()
            .with_ssh_executable(&script)
            .unwrap();
        let target = ProjectTerminalTarget::new(
            "/tmp/project",
            &"a".repeat(64),
            &crate::agent_workspace::ConversationId("jterm:cli:v1:test".into()),
            &uuid::Uuid::new_v4().to_string(),
        )
        .unwrap();
        let error = match host.attach_project_terminal(&target, 24, 80, 1) {
            Ok(_) => panic!("foreign host unexpectedly accepted"),
            Err(error) => error,
        };
        let selection_empty = std::fs::read(&trace).unwrap().is_empty();
        // A failed fixture launch or handshake is not an identity rejection.
        // Preserve the original gate and report only a bounded category,
        // never the remote diagnostic, command output or filesystem path.
        let category = if error.starts_with("Could not start SSH observation:") {
            if error.contains("os error 26") || error.contains("Text file busy") {
                "spawn-text-file-busy"
            } else if error.contains("os error 11") {
                "spawn-resource-unavailable"
            } else {
                "spawn-other"
            }
        } else if error.starts_with("SSH workspace connection closed") {
            "hello-eof"
        } else if error.starts_with("SSH workspace request timed out") {
            "hello-timeout"
        } else if error.starts_with("Remote workspace returned invalid JSON") {
            "hello-invalid-frame"
        } else if error.starts_with("SSH workspace output failed") {
            "hello-read-error"
        } else {
            "other"
        };
        assert!(
            error.contains("identity"),
            "unexpected fixture rejection: category={category} selection_empty={selection_empty}"
        );
        assert!(selection_empty);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn uncertain_input_is_never_replayed_on_a_replacement_connection() {
        let root =
            std::env::temp_dir().join(format!("jterm-project-ssh-input-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let trace = root.join("request");
        let response = serde_json::to_string(&OperationResponse {
            version: PROTOCOL_VERSION,
            host_id: "host".into(),
            request_id: "request".into(),
            sequence: 2,
            result: Ok(Reply::Receipt),
        })
        .unwrap();
        let mut command = std::process::Command::new("/bin/sh");
        command
            .arg("-c")
            .arg(format!(
            "IFS= read -r line; printf '%s\\n' \"$line\" >> '{}'; printf '%s\\n' '{}'; sleep 60",
            trace.display(), response,
        ))
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let transport = SshTransport::spawn(&mut command, OPERATION_TIMEOUT).unwrap();
        let mut attachment = RemoteWorkspaceViewportAttachment {
            transport: Some(transport),
            host_id: "host".into(),
            request_id: "request".into(),
            sequence: 0,
            session: "session".into(),
            generation: 1,
            rows: 24,
            cols: 80,
        };
        let operation = Operation::Text {
            text: "one-operation".into(),
        };
        assert!(attachment
            .execute(operation.clone())
            .unwrap_err()
            .contains("sequence"));
        assert!(attachment.transport.is_none());
        assert!(attachment
            .execute(operation)
            .unwrap_err()
            .contains("closed"));
        let requests = std::fs::read_to_string(&trace).unwrap();
        assert_eq!(requests.lines().count(), 1);
        let sent: OperationRequest = serde_json::from_str(requests.trim()).unwrap();
        assert_eq!(sent.sequence, 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn project_terminal_operations_are_bounded_and_keep_selectors_out_of_input() {
        assert!(validate_operation(&Operation::Text {
            text: "x".repeat(MAX_TEXT + 1)
        })
        .is_err());
        assert!(validate_operation(&Operation::Paste {
            text: "x".repeat(MAX_TEXT)
        })
        .is_ok());
        let value = serde_json::json!({
            "version": PROTOCOL_VERSION, "expected_host_id":"host", "request_id":uuid::Uuid::new_v4(),
            "sequence":1, "operation":{"operation":"text", "text":"ok", "epoch":"other"}
        });
        assert!(serde_json::from_value::<OperationRequest>(value).is_err());
        assert!(validate_dimensions(24, 80, 0).is_err());
        assert!(verify_identity(PROTOCOL_VERSION, "other", "r", "host", "r").is_err());
    }
}
