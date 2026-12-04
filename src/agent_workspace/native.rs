//! Structured native executions owned by the persistent session host.
use super::model::{ConversationId, WorkspaceRow};
use crate::agent_task::{
    AgentRuntimePollReport, AgentTask, ApprovalDecision, ApprovalId, CodexAppServerExitReport,
    CodexAppServerViewSnapshot, NativePromptPolicy, TaskId, TaskStatus, TaskValidationStatus,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize)]
pub struct NativeLaunchContext {
    pub search_path: Option<String>,
    pub codex_home: PathBuf,
    pub claude_home: PathBuf,
    /// Only provider authentication overrides; never written to the database.
    pub(crate) environment: Vec<(String, String)>,
}
const AUTH_ENV: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "KIMI_API_KEY",
];
fn auth_for_provider(name: &str, provider: crate::agent_task::AgentProvider) -> bool {
    match provider {
        crate::agent_task::AgentProvider::Claude => {
            name.starts_with("ANTHROPIC_") || name == "CLAUDE_CODE_OAUTH_TOKEN"
        }
        crate::agent_task::AgentProvider::Kimi => name == "KIMI_API_KEY",
        _ => false,
    }
}
impl std::fmt::Debug for NativeLaunchContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeLaunchContext")
            .field("codex_home", &self.codex_home)
            .field("claude_home", &self.claude_home)
            .field("authentication_override_count", &self.environment.len())
            .finish_non_exhaustive()
    }
}
impl NativeLaunchContext {
    /// Resolve profile selectors in the requesting process, before crossing a
    /// host that might have been started by a different frontend or profile.
    pub fn capture(provider: crate::agent_task::AgentProvider) -> Result<Self, String> {
        let home = dirs::home_dir().ok_or("Cannot locate the native provider profile")?;
        let context = Self {
            search_path: std::env::var("PATH").ok(),
            codex_home: std::env::var_os("CODEX_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex")),
            claude_home: std::env::var_os("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".claude")),
            environment: AUTH_ENV
                .iter()
                .filter(|name| auth_for_provider(name, provider))
                .filter_map(|name| {
                    std::env::var(name)
                        .ok()
                        .map(|value| ((*name).into(), value))
                })
                .collect(),
        };
        context.validate()?;
        Ok(context)
    }
    pub(crate) fn validate(&self) -> Result<(), String> {
        if !self.codex_home.is_absolute()
            || !self.claude_home.is_absolute()
            || self.codex_home.to_string_lossy().len() > 8192
            || self.claude_home.to_string_lossy().len() > 8192
            || self
                .search_path
                .as_ref()
                .is_some_and(|p| p.len() > 64 * 1024 || p.contains('\0'))
            || self.environment.len() > AUTH_ENV.len()
            || self.environment.iter().any(|(name, value)| {
                !AUTH_ENV.contains(&name.as_str())
                    || value.len() > 64 * 1024
                    || value.contains('\0')
            })
        {
            return Err("Invalid native provider profile or authentication context".into());
        }
        Ok(())
    }
    pub(crate) fn configure_authentication(
        &self,
        command: &mut std::process::Command,
        provider: crate::agent_task::AgentProvider,
    ) {
        for name in AUTH_ENV {
            command.env_remove(name);
        }
        for (name, value) in &self.environment {
            if auth_for_provider(name, provider) {
                command.env(name, value);
            }
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct NativeLaunch {
    pub namespace: String,
    pub task: AgentTask,
    pub policy: NativePromptPolicy,
    pub context: NativeLaunchContext,
    pub view: String,
}

/// Immutable worktree plan. Draft admission never carries provider credentials.
#[derive(Clone, Serialize, Deserialize)]
pub struct NativeDraft {
    pub namespace: String,
    pub task: AgentTask,
    pub source_profile: PathBuf,
}
impl std::fmt::Debug for NativeDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeDraft")
            .field("namespace", &self.namespace)
            .field("task_id", &self.task.id)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Debug for NativeLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeLaunch")
            .field("namespace", &self.namespace)
            .field("task_id", &self.task.id)
            .field("provider", &self.task.provider)
            .field("context", &self.context)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct NativeControlLease {
    pub id: ConversationId,
    pub incarnation: String,
    pub generation: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub enum NativeAction {
    Cancel,
    Approval {
        id: ApprovalId,
        decision: ApprovalDecision,
    },
    Prompt {
        text: String,
        policy: NativePromptPolicy,
        #[serde(default)]
        receipt: Option<String>,
    },
    Finish,
    History {
        reset: bool,
    },
    Handoff {
        context: NativeLaunchContext,
    },
    Resume {
        context: NativeLaunchContext,
        policy: NativePromptPolicy,
    },
    Policy {
        policy: NativePromptPolicy,
    },
    Validate {
        expected_sequence: u64,
    },
    /// Accept the exact reviewed worktree of an authored task with no recipe.
    AcceptReviewedAt {
        expected_sequence: u64,
        fingerprint: String,
    },
    ApplyReviewedRepair {
        source: ConversationId,
        expected_sequence: u64,
        review_digest: String,
    },
    LaunchDraft {
        expected_sequence: u64,
        expected_queue_revision: u64,
        context: NativeLaunchContext,
        policy: NativePromptPolicy,
    },
    MutateTask {
        expected_sequence: u64,
        mutation: NativeTaskMutation,
    },
    UpdateTask {
        task: Box<AgentTask>,
    },
}
impl std::fmt::Debug for NativeAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Cancel => "Cancel",
            Self::Approval { .. } => "Approval",
            Self::Prompt { .. } => "Prompt",
            Self::Finish => "Finish",
            Self::History { .. } => "History",
            Self::Handoff { .. } => "Handoff",
            Self::Resume { .. } => "Resume",
            Self::Policy { .. } => "Policy",
            Self::UpdateTask { .. } => "UpdateTask",
            Self::Validate { .. } => "Validate",
            Self::AcceptReviewedAt { .. } => "AcceptReviewedAt",
            Self::ApplyReviewedRepair { .. } => "ApplyReviewedRepair",
            Self::LaunchDraft { .. } => "LaunchDraft",
            Self::MutateTask { .. } => "MutateTask",
        })
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeReportEvent {
    pub sequence: u64,
    pub report: AgentRuntimePollReport,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeSnapshot {
    #[serde(default)]
    pub saved_draft: bool,
    #[serde(default = "default_redaction")]
    pub redact_secrets: bool,
    #[serde(default)]
    pub validation_evidence_redacted: bool,
    pub id: ConversationId,
    pub namespace: String,
    pub incarnation: String,
    /// Published by the live host for this run. Durable snapshots omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_epoch: Option<uuid::Uuid>,
    /// Live accepted activity from this host's native reducer. Durable and
    /// historical projections omit it; it grants no execution authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_progress: Option<crate::agent_task::NativeTaskProgress>,
    /// Derived from the durable receipt for a protected worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_repair_operation: Option<String>,
    pub sequence: u64,
    pub task: AgentTask,
    pub view: Option<CodexAppServerViewSnapshot>,
    pub preparing: bool,
    pub live: bool,
    pub ownership_locked: bool,
    pub interrupted: bool,
    pub can_prompt: bool,
    pub can_resume: bool,
    #[serde(default)]
    pub can_start_validation: bool,
    #[serde(default)]
    pub manual_review: bool,
    pub can_continue_in_terminal: bool,
    pub exit: Option<CodexAppServerExitReport>,
    pub events: Vec<NativeReportEvent>,
    pub native_home: Option<PathBuf>,
    pub provider_home: PathBuf,
    pub source_profile: PathBuf,
    pub handoff_pending: bool,
    pub terminal: Option<crate::agent_sessions::AgentSession>,
    pub operations: Vec<String>,
    #[serde(default)]
    pub validation: Option<HostedValidationSnapshot>,
    #[serde(default)]
    pub review_baseline: Option<crate::agent_task::worktree::WorktreeReviewSnapshot>,
}
impl NativeSnapshot {
    /// An existing native provider under this host's control, including its
    /// idle review points. Historical tasks and terminal handoffs are excluded.
    pub fn is_running_native(&self) -> bool {
        self.live && self.ownership_locked && !self.interrupted && !self.handoff_pending
    }

    /// A durable authored task which has not consumed native execution authority.
    /// Eva drafts saved by Rust hosts retain their original direct-Start flag,
    /// while every adapter can admit them through the reviewed workspace queue.
    /// This projection grants no launch, consent or queue admission on its own.
    pub fn can_launch_authored_draft(&self) -> bool {
        use crate::agent_task::{AgentProvider, TaskRuntimeKind};
        let provenance = self
            .task
            .eva_handoff
            .as_ref()
            .map_or(self.saved_draft, |binding| binding.validate().is_ok());
        provenance
            && self.task.status == TaskStatus::Created
            && self.task.runtime_kind == TaskRuntimeKind::Unassigned
            && matches!(
                self.task.provider,
                AgentProvider::Codex | AgentProvider::Claude | AgentProvider::Kimi
            )
            && self
                .task
                .brief
                .as_ref()
                .is_some_and(|brief| brief.validate().is_ok())
            && self.task.source.is_none()
            && self.task.source_context.is_none()
            && self.task.terminal_session_id.is_none()
            && self.task.validation == Default::default()
            && self.review_baseline.is_some()
            && self.source_profile.is_absolute()
            && !self.preparing
            && !self.live
            && !self.ownership_locked
            && !self.interrupted
            && !self.handoff_pending
            && self.terminal.is_none()
    }

    pub fn task_id(&self) -> TaskId {
        self.task.id
    }
    /// Read-only catalog projection. No control lease or executable action is
    /// transferred with this row.
    pub fn row(&self) -> WorkspaceRow {
        use super::model::{ConversationKind, RuntimeState};
        use crate::agent_task::TaskStatus;
        WorkspaceRow {
            id: self.id.clone(),
            kind: ConversationKind::Task,
            title: self.task.title.clone(),
            provider: self.task.provider.display_name().into(),
            cwd: self.task.repo_root.to_string_lossy().into_owned(),
            preview: if self.interrupted {
                "Execution interrupted; inspect history before continuing".into()
            } else {
                format!("{} · {}", self.task.status.label(), self.task.branch)
            },
            updated_at_ms: self.task.updated_at_ms,
            archived: self.task.status == TaskStatus::Archived,
            pinned: false,
            tags: vec![],
            facts: super::WorkspaceFacts::from_native(self),
            runtime: if self.terminal.is_some() && self.ownership_locked && !self.interrupted {
                RuntimeState::Running
            } else if self.interrupted
                || (self.ownership_locked
                    && !self.live
                    && !self.preparing
                    && !self.handoff_pending
                    && !self.validation.as_ref().is_some_and(|v| {
                        v.preparing
                            || self.task.validation.status
                                == crate::agent_task::TaskValidationStatus::Running
                    }))
            {
                RuntimeState::Conflict
            } else if self.live
                || self.preparing
                || self.validation.as_ref().is_some_and(|validation| {
                    validation.preparing
                        || self.task.validation.status
                            == crate::agent_task::TaskValidationStatus::Running
                })
            {
                RuntimeState::Running
            } else {
                RuntimeState::Idle
            },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunningNativeSession {
    pub id: ConversationId,
    pub incarnation: String,
    pub runtime_epoch: uuid::Uuid,
    pub title: String,
    pub provider: String,
    pub status: TaskStatus,
}

/// User-authored follow-up text is omitted from command diagnostics.
#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NativeFollowUpText(pub String);

impl std::fmt::Debug for NativeFollowUpText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NativeFollowUpText(..)")
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeCatalogEntry {
    pub id: ConversationId,
    pub task_id: TaskId,
    pub incarnation: String,
    pub sequence: u64,
}

/// Read-only recovery evidence bound to a single hosted task revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvaHandoffEvidence {
    pub workspace_id: ConversationId,
    pub task_id: TaskId,
    pub incarnation: String,
    pub sequence: u64,
    /// Interrupted execution has no known outcome. A recovered draft remains
    /// Created and still needs an explicit launch in the workspace.
    pub status: Option<TaskStatus>,
    pub validation: Option<TaskValidationStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_validation: Option<super::WorkspaceShellValidationReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation_finding: Option<super::WorkspaceValidationFinding>,
    /// SHA-256 of the exact persisted TaskBrief.goal, only on explicit opt-in.
    /// This identifies saved input; it is not evidence that a provider obeyed it.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_saved_goal_digest"
    )]
    pub saved_goal_digest: Option<String>,
}

fn deserialize_saved_goal_digest<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let value = Option::<String>::deserialize(deserializer)?;
    if value.as_deref().is_some_and(|digest| {
        !digest.strip_prefix("sha256:").is_some_and(|hash| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    }) {
        return Err(serde::de::Error::custom(
            "Invalid saved Workspace goal digest",
        ));
    }
    Ok(value)
}

/// Durable/presentation evidence is separate from the executable evidence held
/// only by the live host reducer. A redacted command is never marked exact.
pub(crate) fn safe_task_projection(task: &AgentTask, policy: NativePromptPolicy) -> AgentTask {
    let mut task = task.clone();
    if !policy.redact_secrets {
        return task;
    }
    let redact = crate::redact::redact_secrets;
    task.title = redact(&task.title);
    task.status_detail = task.status_detail.as_deref().map(redact);
    task.validation.status_detail = task.validation.status_detail.as_deref().map(redact);
    if let Some(context) = &mut task.source_context {
        if let Some(command) = &mut context.command {
            let safe = redact(command);
            if safe != *command {
                context.command_exact = false;
            }
            *command = safe;
        }
        context.output_text = redact(&context.output_text);
    }
    if let Some(brief) = &mut task.brief {
        brief.goal = redact(&brief.goal);
        if brief
            .validation
            .as_ref()
            .is_some_and(|recipe| redact(&recipe.command) != recipe.command)
        {
            brief.validation = None;
            task.status_detail=Some("Sensitive validation evidence is retained only by the current host. After a restart, supply a new explicit recipe or accept the work after review.".into());
        }
    }
    task
}
pub(crate) fn safe_snapshot_projection(snapshot: &NativeSnapshot) -> NativeSnapshot {
    let mut safe = snapshot.clone();
    safe.native_progress = None;
    let policy = NativePromptPolicy {
        share_command_context: false,
        redact_secrets: snapshot.redact_secrets,
    };
    let projected = safe_task_projection(&safe.task, policy);
    safe.validation_evidence_redacted |=
        safe.task.validation_command() != projected.validation_command();
    safe.task = projected;
    if let Some(validation) = &mut safe.validation {
        if policy.redact_secrets {
            validation.output = crate::redact::redact_secrets(&validation.output);
            if let Some(evidence) = &mut validation.evidence {
                let command = crate::redact::redact_secrets(&evidence.command);
                safe.validation_evidence_redacted |= command != evidence.command;
                evidence.command = command;
                evidence.cwd = crate::redact::redact_secrets(&evidence.cwd);
                evidence.shell = crate::redact::redact_secrets(&evidence.shell);
                evidence.detail = evidence
                    .detail
                    .as_deref()
                    .map(crate::redact::redact_secrets);
            }
        }
    }
    if !policy.redact_secrets {
        return safe;
    }
    fn redact_value(value: &mut serde_json::Value, key: &str) {
        match value {
            serde_json::Value::String(text)
                if !matches!(
                    key,
                    "id" | "item_id"
                        | "turn_id"
                        | "local_turn_id"
                        | "provider_thread_id"
                        | "provider_turn_id"
                        | "displayed_turn_id"
                        | "approval_id"
                ) =>
            {
                *text = crate::redact::redact_secrets(text)
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    redact_value(item, key)
                }
            }
            serde_json::Value::Object(items) => {
                for (key, item) in items {
                    redact_value(item, key)
                }
            }
            _ => {}
        }
    }
    if let Some(view) = safe.view.take() {
        let mut encoded = serde_json::to_value(&view).unwrap_or_default();
        redact_value(&mut encoded, "");
        let mut projected: CodexAppServerViewSnapshot =
            serde_json::from_value(encoded).unwrap_or_default();
        if projected.pending_approvals != view.pending_approvals {
            projected.pending_approvals.clear();
            projected.last_error=Some("Sensitive approval evidence is redacted; no grant is exposed. Stop the task to inspect its exact provider history.".into());
        }
        for (old, item) in view.file_changes.iter().zip(&mut projected.file_changes) {
            for (old, change) in old.changes.iter().zip(&mut item.changes) {
                if change.path != old.path {
                    change.path_exact = false;
                }
                if change.diff != old.diff {
                    change.diff_exact = false;
                }
                if change.move_path != old.move_path {
                    change.move_path_exact = false;
                }
            }
        }
        safe.view = Some(projected);
    }
    if let Some(exit) = &mut safe.exit {
        exit.detail = exit.detail.as_deref().map(crate::redact::redact_secrets);
        exit.stderr_tail = crate::redact::redact_secrets(&exit.stderr_tail);
    }
    for event in &mut safe.events {
        for issue in &mut event.report.issues {
            issue.detail = crate::redact::redact_secrets(&issue.detail);
        }
        for completion in &mut event.report.completions {
            completion.detail = completion
                .detail
                .as_deref()
                .map(crate::redact::redact_secrets);
        }
    }
    safe
}

fn default_redaction() -> bool {
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NativeTaskMutation {
    Complete,
    AcceptReviewed,
    Archive,
    Restore,
}
/// Attach capability for an existing host-owned PTY. It contains no executable,
/// command, credentials, or permission to create a replacement process.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedTerminalDescriptor {
    pub id: ConversationId,
    pub epoch: String,
    pub cwd: PathBuf,
    pub label: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostedValidationSnapshot {
    pub run_id: String,
    pub preparing: bool,
    pub terminal: Option<OwnedTerminalDescriptor>,
    pub output: String,
    pub output_truncated: bool,
    #[serde(default)]
    pub evidence: Option<super::WorkspaceValidationEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_validation: Option<super::WorkspaceShellValidationReceipt>,
}
