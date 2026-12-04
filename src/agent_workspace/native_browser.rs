//! Restricted existing-native-task pipe projection; the host owns every decision fence.
use super::client::{command_request_with_timeouts, connect};
use super::ownership::Paths;
use super::{
    NativeControlLease, NativeFollowUpText, NativeSnapshot, ProjectNativeTarget, WorkspaceCommand,
    WorkspaceReply,
};
use crate::agent_task::{ApprovalId, CodexAppServerApproval, CodexAppServerApprovalKind};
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
    ReviewApproval {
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
            | Self::ReviewApproval { request_id, .. }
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

#[derive(Serialize)]
struct ApprovalReview {
    id: ApprovalId,
    revision: String,
    kind: String,
    command: Option<String>,
    cwd: Option<String>,
    reason: Option<String>,
    files: Vec<ApprovalFile>,
    complete: bool,
    digest: Option<String>,
}

#[derive(Serialize)]
struct ApprovalFile {
    path: String,
    kind: String,
    diff: String,
    move_path: Option<String>,
}

fn review_field(value: &str, limit: usize, multiline: bool, complete: &mut bool) -> String {
    let (rendered, cut) = display(value, limit, multiline);
    *complete &= !cut && rendered == value;
    rendered
}

fn optional_review_field(
    value: Option<&str>,
    limit: usize,
    multiline: bool,
    complete: &mut bool,
) -> Option<String> {
    value.map(|value| review_field(value, limit, multiline, complete))
}

fn approval_review(
    approval: &CodexAppServerApproval,
    control: &NativeControlLease,
    epoch: Uuid,
    sequence: u64,
) -> Result<ApprovalReview, ()> {
    let mut complete = approval.file_changes.len() <= 16;
    let command = optional_review_field(approval.command.as_deref(), 8192, true, &mut complete);
    let cwd = optional_review_field(approval.cwd.as_deref(), 4096, false, &mut complete);
    let reason = optional_review_field(approval.reason.as_deref(), 4096, true, &mut complete);
    match approval.kind {
        CodexAppServerApprovalKind::Command => {
            complete &= approval
                .command
                .as_ref()
                .is_some_and(|value| !value.trim().is_empty())
                && approval
                    .cwd
                    .as_ref()
                    .is_some_and(|value| !value.trim().is_empty())
                && approval.file_changes.is_empty()
                && approval.file_paths.is_empty();
        }
        CodexAppServerApprovalKind::FileChange => {
            complete &= !approval.file_changes.is_empty()
                && approval.file_paths.len() == approval.file_changes.len()
                && approval
                    .file_paths
                    .iter()
                    .zip(&approval.file_changes)
                    .all(|(path, change)| path == &change.path);
        }
    }
    let files = approval
        .file_changes
        .iter()
        .take(16)
        .map(|change| {
            complete &= !change.path.trim().is_empty()
                && !change.kind.trim().is_empty()
                && change
                    .move_path
                    .as_ref()
                    .is_none_or(|path| !path.trim().is_empty());
            ApprovalFile {
                path: review_field(&change.path, 2048, false, &mut complete),
                kind: review_field(&change.kind, 64, false, &mut complete),
                diff: review_field(&change.diff, 8192, true, &mut complete),
                move_path: optional_review_field(
                    change.move_path.as_deref(),
                    2048,
                    false,
                    &mut complete,
                ),
            }
        })
        .collect();
    let digest = if complete {
        use sha2::{Digest, Sha256};
        let bytes = serde_json::to_vec(&(
            "browser-native-approval-review-v1",
            control,
            epoch,
            sequence,
            approval,
        ))
        .map_err(|_| ())?;
        Some(format!("{:x}", Sha256::digest(bytes)))
    } else {
        None
    };
    Ok(ApprovalReview {
        id: approval.id,
        revision: sequence.to_string(),
        kind: approval.kind.label().into(),
        command,
        cwd,
        reason,
        files,
        complete,
        digest,
    })
}

fn select_approval(
    approvals: &[CodexAppServerApproval],
    actual: u64,
    expected: u64,
    id: ApprovalId,
) -> Option<&CodexAppServerApproval> {
    (actual == expected)
        .then(|| approvals.iter().find(|approval| approval.id == id))
        .flatten()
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
        let mut reviewed = None;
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
            Request::ReviewApproval {
                revision: expected,
                approval_id,
                ..
            } => {
                reviewed = Some((revision(&expected)?, approval_id));
                WorkspaceCommand::ReadRunningNative {
                    control: attachment.control.clone(),
                    epoch,
                }
            }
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
        let approval = reviewed.and_then(|(expected, approval_id)| {
            snapshot.view.as_ref().and_then(|view| {
                select_approval(
                    &view.pending_approvals,
                    snapshot.sequence,
                    expected,
                    approval_id,
                )
            })
        });
        let result = if let Some(approval) = approval {
            serde_json::json!({"kind":"approval_review", "approval":approval_review(
                approval, &attachment.control, epoch, snapshot.sequence,
            )?})
        } else {
            serde_json::json!({"kind":"snapshot","task":project(&snapshot,epoch)})
        };
        write(
            output,
            &serde_json::json!({"schema":SCHEMA,"request_id":id,"result":result}),
        )?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command_approval() -> CodexAppServerApproval {
        CodexAppServerApproval {
            id: ApprovalId::new(),
            kind: CodexAppServerApprovalKind::Command,
            item_id: "recorded-item".into(),
            command: Some("printf reviewed".into()),
            cwd: Some("/project/worktree".into()),
            reason: Some("Review this request".into()),
            file_paths: Vec::new(),
            file_changes: Vec::new(),
        }
    }

    fn control() -> NativeControlLease {
        NativeControlLease {
            id: super::super::ConversationId("jterm:task:v1:approval-review".into()),
            incarnation: "recorded-run".into(),
            generation: Uuid::new_v4().to_string(),
        }
    }

    #[test]
    fn approval_review_request_and_revision_selection_are_exact() {
        let approval = command_approval();
        let request = serde_json::json!({"operation":"review_approval", "request_id":4,
            "revision":"7", "approval_id":approval.id});
        let decoded: Request = serde_json::from_value(request.clone()).unwrap();
        assert_eq!(decoded.id(), 4);
        for (field, value) in [
            ("command", serde_json::json!("replacement")),
            ("decision", serde_json::json!("accept")),
            ("revision", serde_json::json!(7)),
            ("approval_id", serde_json::json!("invalid")),
        ] {
            let mut invalid = request.clone();
            invalid[field] = value;
            assert!(serde_json::from_value::<Request>(invalid).is_err());
        }
        let approvals = [approval.clone()];
        assert_eq!(
            select_approval(&approvals, 7, 7, approval.id),
            Some(&approval)
        );
        assert!(select_approval(&approvals, 8, 7, approval.id).is_none());
        assert!(select_approval(&approvals, 7, 7, ApprovalId::new()).is_none());
        assert!(select_approval(&[], 7, 7, approval.id).is_none());
    }

    #[test]
    fn complete_approval_review_digest_binds_frozen_content_and_attachment() {
        let approval = command_approval();
        let control = control();
        let epoch = Uuid::new_v4();
        let first = approval_review(&approval, &control, epoch, 7).unwrap();
        assert!(first.complete);
        assert_eq!(first.revision, "7");
        assert_eq!(first.kind, "Command");
        assert_eq!(first.command, approval.command);
        let digest = first.digest.unwrap();
        assert_eq!(digest.len(), 64);
        assert!(digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)));
        assert_eq!(
            approval_review(&approval, &control, epoch, 7)
                .unwrap()
                .digest
                .as_deref(),
            Some(digest.as_str())
        );
        assert_ne!(
            approval_review(&approval, &control, epoch, 8)
                .unwrap()
                .digest
                .as_deref(),
            Some(digest.as_str())
        );
        assert_ne!(
            approval_review(&approval, &control, Uuid::new_v4(), 7)
                .unwrap()
                .digest
                .as_deref(),
            Some(digest.as_str())
        );
        let mut reattached = control.clone();
        reattached.generation = Uuid::new_v4().to_string();
        assert_ne!(
            approval_review(&approval, &reattached, epoch, 7)
                .unwrap()
                .digest
                .as_deref(),
            Some(digest.as_str())
        );
        let mut changed = approval;
        changed.command = Some("printf changed".into());
        assert_ne!(
            approval_review(&changed, &control, epoch, 7)
                .unwrap()
                .digest
                .as_deref(),
            Some(digest.as_str())
        );
    }

    #[test]
    fn approval_review_withholds_digest_for_missing_redacted_or_cut_details() {
        let control = control();
        let epoch = Uuid::new_v4();
        for (command, cwd, reason) in [
            (None, Some("/project".into()), None),
            (Some("printf reviewed".into()), None, None),
            (Some(" ".into()), Some("/project".into()), None),
            (Some("x".repeat(8193)), Some("/project".into()), None),
            (Some("printf reviewed".into()), Some("x".repeat(4097)), None),
            (
                Some("printf reviewed".into()),
                Some("/project".into()),
                Some("x".repeat(4097)),
            ),
            (
                Some("API_TOKEN=synthetic-private-browser-review".into()),
                Some("/project".into()),
                None,
            ),
            (
                Some("printf \u{202e}reviewed".into()),
                Some("/project".into()),
                None,
            ),
        ] {
            let mut approval = command_approval();
            approval.command = command;
            approval.cwd = cwd;
            approval.reason = reason;
            let review = approval_review(&approval, &control, epoch, 7).unwrap();
            assert!(!review.complete);
            assert!(review.digest.is_none());
            let encoded = serde_json::to_string(&review).unwrap();
            assert!(!encoded.contains("synthetic-private-browser-review"));
            assert!(!encoded.contains('\u{202e}'));
            assert!(review
                .command
                .as_ref()
                .is_none_or(|value| value.len() <= 8192));
            assert!(review.cwd.as_ref().is_none_or(|value| value.len() <= 4096));
            assert!(review
                .reason
                .as_ref()
                .is_none_or(|value| value.len() <= 4096));
        }
    }

    #[test]
    fn file_approval_review_keeps_exact_recorded_changes_and_marks_limits() {
        use crate::agent_task::CodexAppServerApprovalFileChange;
        let control = control();
        let epoch = Uuid::new_v4();
        let mut approval = command_approval();
        approval.kind = CodexAppServerApprovalKind::FileChange;
        approval.command = None;
        approval.cwd = None;
        let file = CodexAppServerApprovalFileChange {
            path: "src/lib.rs".into(),
            kind: "update".into(),
            diff: "+reviewed\n".into(),
            move_path: None,
        };
        approval.file_paths = vec![file.path.clone()];
        approval.file_changes = vec![file.clone()];
        let complete = approval_review(&approval, &control, epoch, 7).unwrap();
        assert!(complete.complete);
        assert!(complete.digest.is_some());
        assert_eq!(complete.kind, "File change");
        assert_eq!(complete.files[0].diff, file.diff);
        for oversized in 0..5 {
            let mut changed = approval.clone();
            match oversized {
                0 => changed.file_changes[0].path = "p".repeat(2049),
                1 => changed.file_changes[0].kind = "k".repeat(65),
                2 => changed.file_changes[0].diff = "d".repeat(8193),
                3 => changed.file_changes[0].move_path = Some("p".repeat(2049)),
                _ => {
                    changed.file_changes[0].path =
                        "API_TOKEN=synthetic-private-browser-review".into()
                }
            }
            changed.file_paths = changed
                .file_changes
                .iter()
                .map(|change| change.path.clone())
                .collect();
            let review = approval_review(&changed, &control, epoch, 7).unwrap();
            assert!(!review.complete);
            assert!(review.digest.is_none());
            assert!(review.files[0].path.len() <= 2048);
            assert!(review.files[0].kind.len() <= 64);
            assert!(review.files[0].diff.len() <= 8192);
            assert!(review.files[0]
                .move_path
                .as_ref()
                .is_none_or(|path| path.len() <= 2048));
        }
        approval.file_changes = vec![file.clone(); 17];
        approval.file_paths = vec![file.path; 17];
        let review = approval_review(&approval, &control, epoch, 7).unwrap();
        assert_eq!(review.files.len(), 16);
        assert!(!review.complete);
        assert!(review.digest.is_none());
    }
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
