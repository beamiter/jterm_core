//! Host-owned evidence for an explicit fast-forward between native tasks.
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
    /// False records an admitted operation whose outcome is unconfirmed.
    pub applied: bool,
}

pub(super) struct PreparedRepair {
    pub review: NativeRepairReview,
    pub target: worktree::WorktreeReviewSnapshot,
    pub source: worktree::WorktreeReviewSnapshot,
}

pub(super) fn failed_target(snapshot: &NativeSnapshot) -> bool {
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
    let digest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&evidence).map_err(|error| error.to_string())?)
    );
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
