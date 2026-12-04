//! Host-owned evidence for an explicit fast-forward between native tasks.
use super::store::Store;
use super::{ConversationId, NativeSnapshot, WorkspaceResultReport};
use crate::agent_task::{worktree, TaskStatus, TaskValidationStatus};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeRepairEvidence {
    pub target: ConversationId,
    pub source: ConversationId,
    pub target_sequence: u64,
    pub source_sequence: u64,
    pub target_incarnation: String,
    pub source_incarnation: String,
    pub target_head: String,
    pub repair_head: String,
    pub target_fingerprint: String,
    pub source_fingerprint: String,
    pub target_validation_run_id: String,
    pub source_validation_run_id: String,
    pub target_validation_attempt: u64,
    pub source_validation_attempt: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NativeRepairReview {
    pub evidence: NativeRepairEvidence,
    pub digest: String,
    /// Redacted display evidence. The Git operation uses the exact tree IDs.
    pub diff: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeRepairReceipt {
    pub operation: String,
    pub evidence: NativeRepairEvidence,
    pub digest: String,
    pub applied: bool,
    /// True after explicit confirmation of a fully untouched target.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resolved_unapplied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_digest: Option<String>,
}

impl NativeRepairReceipt {
    pub fn is_pending(&self) -> bool {
        !self.applied && !self.resolved_unapplied
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeRepairResolutionOutcome {
    Applied,
    NotApplied,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeRepairResolutionReview {
    pub receipt: NativeRepairReceipt,
    pub observed_head: String,
    pub observed_fingerprint: String,
    pub current_incarnation: String,
    pub current_sequence: u64,
    pub outcome: NativeRepairResolutionOutcome,
    pub digest: String,
}

pub(super) fn pending_resolution_input(
    store: &Store,
    target: &ConversationId,
    operation: Option<&str>,
) -> Result<(NativeSnapshot, NativeRepairReceipt), String> {
    let operation = match operation {
        Some(operation) if uuid::Uuid::parse_str(operation).is_ok() => operation.to_string(),
        Some(_) => return Err("Invalid repair resolution identity.".into()),
        None => store
            .pending_native_repair_operation(target)?
            .ok_or("No pending repair exists for this task.")?,
    };
    let receipt = store
        .native_repair_receipt(target, &operation)?
        .filter(NativeRepairReceipt::is_pending)
        .ok_or("No pending repair exists for this operation.")?;
    let snapshot = store
        .native_snapshot(target)?
        .ok_or("The protected task is unavailable.")?;
    Ok((snapshot, receipt))
}

pub(super) fn prepare_resolution(
    snapshot: &NativeSnapshot,
    receipt: NativeRepairReceipt,
    owner: &(u32, String),
) -> Result<NativeRepairResolutionReview, String> {
    if !receipt.is_pending()
        || snapshot.id != receipt.evidence.target
        || snapshot.sequence <= receipt.evidence.target_sequence
        || !snapshot.ownership_locked
        || !snapshot.interrupted
        || snapshot.live
        || snapshot.preparing
        || snapshot.handoff_pending
        || snapshot.task.validation.status != TaskValidationStatus::Failed
        || !snapshot
            .task
            .validation
            .exit_code
            .is_some_and(|code| code > 0)
        || snapshot.task.validation.attempt != receipt.evidence.target_validation_attempt
        || snapshot.task.validation.terminal_session_id.as_deref()
            != Some(receipt.evidence.target_validation_run_id.as_str())
        || !snapshot.validation.as_ref().is_some_and(|validation| {
            !validation.preparing && validation.run_id == receipt.evidence.target_validation_run_id
        })
    {
        return Err("The protected task no longer matches the admitted repair.".into());
    }
    let observed = worktree::inspect_repair_resolution_worktree(&snapshot.task, &receipt.evidence)?;
    let outcome = if observed.applied {
        NativeRepairResolutionOutcome::Applied
    } else {
        NativeRepairResolutionOutcome::NotApplied
    };
    let digest = digest(&(
        "jterm-native-repair-resolution-v1",
        owner,
        &snapshot.incarnation,
        snapshot.sequence,
        &receipt,
        &observed.head,
        &observed.fingerprint,
        outcome,
    ))?;
    Ok(NativeRepairResolutionReview {
        receipt,
        observed_head: observed.head,
        observed_fingerprint: observed.fingerprint,
        current_incarnation: snapshot.incarnation.clone(),
        current_sequence: snapshot.sequence,
        outcome,
        digest,
    })
}

fn digest(evidence: &impl Serialize) -> Result<String, String> {
    let json = serde_json::to_vec(evidence).map_err(|error| error.to_string())?;
    Ok(format!("{:x}", Sha256::digest(json)))
}

pub(super) struct PreparedRepair {
    pub review: NativeRepairReview,
    pub target: worktree::WorktreeReviewSnapshot,
    pub source: worktree::WorktreeReviewSnapshot,
}

pub(crate) fn failed_target(snapshot: &NativeSnapshot) -> bool {
    !snapshot.interrupted
        && !snapshot.ownership_locked
        && !snapshot.live
        && !snapshot.preparing
        && !snapshot.handoff_pending
        && matches!(
            snapshot.task.status,
            TaskStatus::ReadyForReview | TaskStatus::Failed
        )
        && snapshot.task.validation.status == TaskValidationStatus::Failed
        && snapshot
            .task
            .validation
            .exit_code
            .is_some_and(|code| code > 0)
}

pub(super) fn prepare(
    target: &NativeSnapshot,
    source: &NativeSnapshot,
) -> Result<PreparedRepair, String> {
    if target.id == source.id
        || target.interrupted
        || source.interrupted
        || target.ownership_locked
        || source.ownership_locked
        || target.live
        || source.live
        || target.preparing
        || source.preparing
        || target.handoff_pending
        || source.handoff_pending
    {
        return Err(
            "Choose two distinct native tasks with no active or interrupted worktree owner.".into(),
        );
    }
    let project = |snapshot: &NativeSnapshot| {
        snapshot
            .task
            .eva_handoff
            .as_ref()
            .and_then(|binding| binding.project_id.clone())
    };
    if project(target) != project(source) {
        return Err("The failed task and accepted repair are in different project scopes.".into());
    }
    if !failed_target(target)
        || source.task.status != TaskStatus::Completed
        || source.task.validation.status != TaskValidationStatus::Passed
        || source.task.validation.exit_code != Some(0)
    {
        return Err(
            "Choose a failed validation and a repair accepted after passing validation.".into(),
        );
    }
    let target_run = target
        .validation
        .as_ref()
        .filter(|run| {
            !run.preparing
                && target.task.validation.attempt > 0
                && target.task.validation.terminal_session_id.as_deref()
                    == Some(run.run_id.as_str())
        })
        .ok_or("The failed validation run is unavailable.")?;
    let source_run = source
        .validation
        .as_ref()
        .filter(|run| {
            !run.preparing
                && source.task.validation.attempt > 0
                && source.task.validation.terminal_session_id.as_deref()
                    == Some(run.run_id.as_str())
        })
        .ok_or("The accepted repair validation run is unavailable.")?;
    let (target_review, source_review) =
        worktree::inspect_repair_worktrees(&target.task, &source.task)?;
    if !WorkspaceResultReport::validation_is_current(target, &target_review)
        || !WorkspaceResultReport::validation_is_current(source, &source_review)
    {
        return Err(
            "A reviewed worktree changed after its validation. Inspect both tasks again.".into(),
        );
    }
    if source_review.diff_truncated {
        return Err(
            "The repair diff exceeds the Workspace review limit. Review a smaller repair.".into(),
        );
    }
    let evidence = NativeRepairEvidence {
        target: target.id.clone(),
        source: source.id.clone(),
        target_sequence: target.sequence,
        source_sequence: source.sequence,
        target_incarnation: target.incarnation.clone(),
        source_incarnation: source.incarnation.clone(),
        target_head: target_review.head.clone(),
        repair_head: source_review.head.clone(),
        target_fingerprint: target_review.fingerprint.clone(),
        source_fingerprint: source_review.fingerprint.clone(),
        target_validation_run_id: target_run.run_id.clone(),
        source_validation_run_id: source_run.run_id.clone(),
        target_validation_attempt: target.task.validation.attempt,
        source_validation_attempt: source.task.validation.attempt,
    };
    let digest = digest(&evidence)?;
    Ok(PreparedRepair {
        review: NativeRepairReview {
            evidence,
            digest,
            diff: source_review.diff.clone(),
        },
        target: target_review,
        source: source_review,
    })
}

/// Exact, read-only association supplied by Eva's approved repair journal.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaRepairApplicationPair {
    pub target_binding: crate::agent_task::EvaTaskBinding,
    pub target_task_id: crate::agent_task::TaskId,
    pub source_binding: crate::agent_task::EvaTaskBinding,
    pub source_task_id: crate::agent_task::TaskId,
    pub failed_validation_run_id: String,
    pub failed_validation_attempt: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvaRepairApplicationConfirmation {
    WorkspaceApplied,
    ReconciledPostimage,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaRepairApplication {
    pub repair_operation_id: String,
    pub target_task_id: crate::agent_task::TaskId,
    pub source_task_id: crate::agent_task::TaskId,
    pub application_id: String,
    pub review_digest: String,
    pub target_head: String,
    pub repair_head: String,
    pub target_validation_run_id: String,
    pub source_validation_run_id: String,
    pub target_validation_attempt: u64,
    pub source_validation_attempt: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution_digest: Option<String>,
    pub confirmation: EvaRepairApplicationConfirmation,
}

fn lower_hex(value: &str, lengths: &[usize]) -> bool {
    lengths.contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
fn canonical_uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value)
}
fn validation_run(value: &str) -> bool {
    value
        .strip_prefix("validation-")
        .is_some_and(canonical_uuid)
}
impl EvaRepairApplicationPair {
    pub(super) fn valid(&self) -> bool {
        self.target_binding.validate().is_ok()
            && self.source_binding.validate().is_ok()
            && self.target_task_id != self.source_task_id
            && self.target_binding.operation_id != self.source_binding.operation_id
            && self.target_binding.project_id == self.source_binding.project_id
            && (self.target_binding.project_id.is_some()
                || self.target_binding.origin_host_id == self.source_binding.origin_host_id)
            && self.failed_validation_attempt > 0
            && validation_run(&self.failed_validation_run_id)
    }
}

pub(super) fn application(
    pair: &EvaRepairApplicationPair,
    target: &ConversationId,
    source: &ConversationId,
    receipt: NativeRepairReceipt,
) -> Option<EvaRepairApplication> {
    let evidence = &receipt.evidence;
    if !pair.valid()
        || !receipt.applied
        || receipt.resolved_unapplied
        || !canonical_uuid(&receipt.operation)
        || evidence.target != *target
        || evidence.source != *source
        || target == source
        || evidence.target_sequence == 0
        || evidence.source_sequence == 0
        || !canonical_uuid(&evidence.target_incarnation)
        || !canonical_uuid(&evidence.source_incarnation)
        || !lower_hex(&evidence.target_head, &[40, 64])
        || !lower_hex(&evidence.repair_head, &[40, 64])
        || evidence.target_head.len() != evidence.repair_head.len()
        || evidence.target_head == evidence.repair_head
        || !evidence
            .target_fingerprint
            .strip_prefix("sha256:")
            .is_some_and(|value| lower_hex(value, &[64]))
        || !evidence
            .source_fingerprint
            .strip_prefix("sha256:")
            .is_some_and(|value| lower_hex(value, &[64]))
        || !validation_run(&evidence.target_validation_run_id)
        || !validation_run(&evidence.source_validation_run_id)
        || evidence.target_validation_attempt < pair.failed_validation_attempt
        || (evidence.target_validation_attempt == pair.failed_validation_attempt
            && evidence.target_validation_run_id != pair.failed_validation_run_id)
        || evidence.source_validation_attempt == 0
        || !lower_hex(&receipt.digest, &[64])
        || digest(evidence).ok().as_ref() != Some(&receipt.digest)
        || receipt
            .resolution_digest
            .as_ref()
            .is_some_and(|value| !lower_hex(value, &[64]))
    {
        return None;
    }
    Some(EvaRepairApplication {
        repair_operation_id: pair.source_binding.operation_id.clone(),
        target_task_id: pair.target_task_id,
        source_task_id: pair.source_task_id,
        application_id: receipt.operation,
        review_digest: receipt.digest,
        target_head: evidence.target_head.clone(),
        repair_head: evidence.repair_head.clone(),
        target_validation_run_id: evidence.target_validation_run_id.clone(),
        source_validation_run_id: evidence.source_validation_run_id.clone(),
        target_validation_attempt: evidence.target_validation_attempt,
        source_validation_attempt: evidence.source_validation_attempt,
        confirmation: if receipt.resolution_digest.is_some() {
            EvaRepairApplicationConfirmation::ReconciledPostimage
        } else {
            EvaRepairApplicationConfirmation::WorkspaceApplied
        },
        resolution_digest: receipt.resolution_digest,
    })
}
