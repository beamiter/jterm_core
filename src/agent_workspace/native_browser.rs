//! Restricted existing-native-task pipe projection; the host owns every decision fence.
use super::client::{command_request_with_timeouts, connect};
use super::ownership::Paths;
use super::{
    NativeControlLease, NativeFollowUpText, NativeSnapshot, ProjectNativeTarget, WorkspaceCommand,
    WorkspaceReply,
};
use crate::agent_task::ApprovalId;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Read, Write};
use std::path::Path;
use std::time::Duration;
use uuid::Uuid;

const SCHEMA: &str = "jterm-workspace-native/v1";
const MAX_REQUEST: usize = 128 * 1024;
const MAX_RESPONSE: usize = 512 * 1024;
const MAX_TEXT: usize = 16 * 1024;

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Poll {
        request_id: u32,
    },
    FollowUp {
        request_id: u32,
        revision: String,
        text: String,
        consent: bool,
    },
    Decline {
        request_id: u32,
        revision: String,
        approval_id: ApprovalId,
    },
    Detach {
        request_id: u32,
    },
}
impl Request {
    fn id(&self) -> u32 {
        match self {
            Self::Poll { request_id }
            | Self::FollowUp { request_id, .. }
            | Self::Decline { request_id, .. }
            | Self::Detach { request_id } => *request_id,
        }
    }
}

#[derive(Serialize)]
struct Task {
    runtime_epoch: Uuid,
    revision: String,
    title: String,
    provider: String,
    status: String,
    project: String,
    branch: String,
    output: String,
    truncated: bool,
    can_prompt: bool,
    approvals: Vec<Approval>,
    approvals_truncated: bool,
}
#[derive(Serialize)]
struct Approval {
    id: ApprovalId,
    kind: String,
    summary: String,
}

fn display(text: &str, limit: usize, multiline: bool) -> (String, bool) {
    let redacted = crate::redact::redact_secrets(text);
    let render = if multiline {
        crate::review_input::safe_multiline_display
    } else {
        crate::review_input::safe_inline_display
    };
    let truncated = render(&redacted, limit.saturating_add(4)).len() > limit;
    let safe = if multiline {
        crate::review_input::safe_multiline_display(&redacted, limit)
    } else {
        crate::review_input::safe_inline_display(&redacted, limit)
    };
    (safe, truncated)
}
fn project(snapshot: &NativeSnapshot, epoch: Uuid) -> Task {
    let mut approvals = Vec::new();
    let mut approvals_truncated = false;
    let mut output = String::new();
    let mut truncated = false;
    if let Some(view) = &snapshot.view {
        (output, truncated) = display(&view.agent_text, 32768, true);
        truncated |= view.agent_text_truncated;
        approvals_truncated = view.pending_approvals.len() > 16;
        for approval in view.pending_approvals.iter().take(16) {
            let mut parts = Vec::new();
            if let Some(command) = &approval.command {
                parts.push(command.clone());
            }
            if let Some(reason) = &approval.reason {
                parts.push(reason.clone());
            }
            if !approval.file_paths.is_empty() {
                parts.push(approval.file_paths.join("\n"));
            }
            let (summary, cut) = display(&parts.join("\n"), 2048, true);
            approvals_truncated |= cut;
            approvals.push(Approval {
                id: approval.id,
                kind: display(approval.kind.label(), 64, false).0,
                summary,
            });
        }
    }
    Task {
        runtime_epoch: epoch,
        revision: snapshot.sequence.to_string(),
        title: display(&snapshot.task.title, 256, false).0,
        provider: display(snapshot.task.provider.display_name(), 64, false).0,
        status: display(snapshot.task.status.label(), 64, false).0,
        project: display(&snapshot.task.repo_root.to_string_lossy(), 256, false).0,
        branch: display(&snapshot.task.branch, 256, false).0,
        output,
        truncated,
        can_prompt: snapshot.can_prompt,
        approvals,
        approvals_truncated,
    }
}
fn request(paths: &Paths, command: WorkspaceCommand) -> Result<WorkspaceReply, ()> {
    command_request_with_timeouts(
        connect(paths, false, None).map_err(|_| ())?,
        command,
        Duration::from_secs(3),
        Duration::from_secs(3),
    )
    .map_err(|_| ())
}
struct Attachment {
    paths: Paths,
    control: NativeControlLease,
    epoch: Uuid,
    detached: bool,
}
impl Attachment {
    fn validate(&self, reply: WorkspaceReply) -> Result<Box<NativeSnapshot>, ()> {
        let WorkspaceReply::Native { snapshot, control } = reply else {
            return Err(());
        };
        if snapshot.id != self.control.id
            || snapshot.incarnation != self.control.incarnation
            || Uuid::parse_str(&self.control.generation).is_err()
            || snapshot.runtime_epoch != Some(self.epoch)
            || !snapshot.is_running_native()
            || control
                .as_ref()
                .is_some_and(|control| control != &self.control)
        {
            return Err(());
        }
        Ok(snapshot)
    }
    fn detach(&mut self) -> Result<(), ()> {
        if self.detached {
            return Ok(());
        }
        self.detached = true;
        match request(
            &self.paths,
            WorkspaceCommand::DetachNative {
                control: self.control.clone(),
            },
        )? {
            WorkspaceReply::Ack => Ok(()),
            _ => Err(()),
        }
    }
}
impl Drop for Attachment {
    fn drop(&mut self) {
        let _ = self.detach();
    }
}
fn revision(value: &str) -> Result<u64, ()> {
    let parsed = value.parse::<u64>().map_err(|_| ())?;
    (parsed.to_string() == value).then_some(parsed).ok_or(())
}
fn write(output: &mut impl Write, value: &impl Serialize) -> Result<(), ()> {
    let line = serde_json::to_vec(value).map_err(|_| ())?;
    if line.len() + 1 > MAX_RESPONSE {
        return Err(());
    }
    output
        .write_all(&line)
        .and_then(|_| output.write_all(b"\n"))
        .and_then(|_| output.flush())
        .map_err(|_| ())
}

/// Pipe access to one exact already-running native epoch. No launch-capable actions are accepted.
pub fn run_browser_native(
    state: &Path,
    epoch: Uuid,
    mut input: impl BufRead,
    mut output: impl Write,
) -> Result<(), String> {
    relay(state, epoch, &mut input, &mut output)
        .map_err(|_| "Browser native task unavailable or request unconfirmed".into())
}

/// Continue one native task selected from a current reviewed project observation.
pub fn run_browser_project_native(
    state: &Path,
    mut input: impl BufRead,
    mut output: impl Write,
) -> Result<(), String> {
    let result = (|| {
        let mut line = Vec::new();
        let length = (&mut input)
            .take((32 * 1024 + 1) as u64)
            .read_until(b'\n', &mut line)
            .map_err(|_| ())?;
        if length == 0 || line.len() > 32 * 1024 || !line.ends_with(b"\n") {
            return Err(());
        }
        let target: ProjectNativeTarget = serde_json::from_slice(&line).map_err(|_| ())?;
        target.validate().map_err(|_| ())?;
        let epoch = Uuid::parse_str(target.epoch()).map_err(|_| ())?;
        let paths = Paths::existing(state.to_path_buf()).map_err(|_| ())?;
        let reply = request(
            &paths,
            WorkspaceCommand::AttachProjectNative {
                target: target.clone(),
                view: Uuid::new_v4().to_string(),
            },
        )?;
        let WorkspaceReply::Native {
            snapshot,
            control: Some(control),
        } = reply
        else {
            return Err(());
        };
        let attachment = Attachment {
            paths,
            control,
            epoch,
            detached: false,
        };
        target.validate_snapshot(&snapshot).map_err(|_| ())?;
        relay_attachment(attachment, snapshot, &mut input, &mut output)
    })();
    result.map_err(|_| "Browser project Agent unavailable or request unconfirmed".into())
}
fn relay(
    state: &Path,
    epoch: Uuid,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<(), ()> {
    let paths = Paths::existing(state.to_path_buf()).map_err(|_| ())?;
    let WorkspaceReply::RunningNative { sessions } =
        request(&paths, WorkspaceCommand::ListRunningNative)?
    else {
        return Err(());
    };
    let mut candidates = sessions
        .into_iter()
        .filter(|session| session.runtime_epoch == epoch);
    let selected = candidates.next().ok_or(())?;
    if candidates.next().is_some() {
        return Err(());
    }
    let reply = request(
        &paths,
        WorkspaceCommand::AttachRunningNative {
            id: selected.id.clone(),
            epoch,
            view: Uuid::new_v4().to_string(),
        },
    )?;
    let WorkspaceReply::Native {
        snapshot,
        control: Some(control),
    } = reply
    else {
        return Err(());
    };
    let attachment = Attachment {
        paths,
        control,
        epoch,
        detached: false,
    };
    if snapshot.id != selected.id
        || snapshot.incarnation != selected.incarnation
        || Uuid::parse_str(&attachment.control.generation).is_err()
    {
        return Err(());
    }
    relay_attachment(attachment, snapshot, input, output)
}

fn relay_attachment(
    mut attachment: Attachment,
    snapshot: Box<NativeSnapshot>,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<(), ()> {
    let epoch = attachment.epoch;
    let snapshot = attachment.validate(WorkspaceReply::Native {
        snapshot,
        control: None,
    })?;
    write(
        output,
        &serde_json::json!({"schema":SCHEMA,"kind":"attached","task":project(&snapshot,epoch)}),
    )?;
    let mut previous = 0;
    loop {
        let mut line = Vec::new();
        let length = (&mut *input)
            .take((MAX_REQUEST + 1) as u64)
            .read_until(b'\n', &mut line)
            .map_err(|_| ())?;
        if length == 0 {
            return attachment.detach();
        }
        if line.len() > MAX_REQUEST || !line.ends_with(b"\n") {
            return Err(());
        }
        let operation: Request = serde_json::from_slice(&line).map_err(|_| ())?;
        let id = operation.id();
        if id == 0 || id <= previous {
            return Err(());
        }
        previous = id;
        let command = match operation {
            Request::Detach { .. } => {
                attachment.detach()?;
                write(
                    output,
                    &serde_json::json!({"schema":SCHEMA,"request_id":id,"result":{"kind":"receipt"}}),
                )?;
                return Ok(());
            }
            Request::Poll { .. } => WorkspaceCommand::ReadRunningNative {
                control: attachment.control.clone(),
                epoch,
            },
            Request::FollowUp {
                revision: expected,
                text,
                consent,
                ..
            } => {
                if !consent || text.len() > MAX_TEXT {
                    return Err(());
                }
                WorkspaceCommand::PromptRunningNative {
                    control: attachment.control.clone(),
                    epoch,
                    sequence: revision(&expected)?,
                    operation: Uuid::new_v4().to_string(),
                    text: NativeFollowUpText(text),
                }
            }
            Request::Decline {
                revision: expected,
                approval_id,
                ..
            } => WorkspaceCommand::DeclineRunningNative {
                control: attachment.control.clone(),
                epoch,
                sequence: revision(&expected)?,
                approval_id,
                operation: Uuid::new_v4().to_string(),
            },
        };
        let snapshot = attachment.validate(request(&attachment.paths, command)?)?;
        write(
            output,
            &serde_json::json!({"schema":SCHEMA,"request_id":id,"result":{"kind":"snapshot","task":project(&snapshot,epoch)}}),
        )?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn revision_and_operation_contract_are_strict() {
        for invalid in ["", "01", "+1", "1.0", "-1", "18446744073709551616"] {
            assert!(revision(invalid).is_err());
        }
        assert_eq!(revision("18446744073709551615"), Ok(u64::MAX));
        for value in [
            serde_json::json!({"request_id":1,"operation":"approve","approval_id":Uuid::new_v4()}),
            serde_json::json!({"request_id":1,"operation":"poll","runtime_epoch":Uuid::new_v4()}),
            serde_json::json!({"request_id":1,"operation":"decline","revision":"1","approval_id":"wrong"}),
        ] {
            assert!(serde_json::from_value::<Request>(value).is_err());
        }
    }
    #[test]
    fn display_bounds_redact_before_utf8_projection() {
        let (value, cut) = display(&"界".repeat(1000), 256, false);
        assert!(cut);
        assert!(value.len() <= 256);
        assert!(
            !display("API_TOKEN=synthetic-private-browser-value", 256, false)
                .0
                .contains("synthetic-private-browser-value")
        );
    }

    #[test]
    fn project_native_first_line_is_bounded_and_never_creates_a_missing_host() {
        let state =
            std::env::temp_dir().join(format!("jterm-native-project-test-{}", Uuid::new_v4()));
        let target = serde_json::json!({"root":"/tmp/project","revision":"a".repeat(64),"conversation":"jterm:task:v1:test","epoch":Uuid::new_v4().to_string()});
        for value in [
            target.clone(),
            serde_json::json!({"root":"/tmp/project","operation":"start"}),
            serde_json::json!({"padding":"x".repeat(32*1024)}),
        ] {
            let mut bytes = serde_json::to_vec(&value).unwrap();
            bytes.push(b'\n');
            let mut output = Vec::new();
            assert!(run_browser_project_native(&state, bytes.as_slice(), &mut output).is_err());
            assert!(!state.exists());
            assert!(output.is_empty());
        }
        let bytes = serde_json::to_vec(&target).unwrap();
        assert!(run_browser_project_native(&state, bytes.as_slice(), Vec::new()).is_err());
    }
}
