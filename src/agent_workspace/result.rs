//! A result view ties task identity, baseline, current changes and validation.
use super::{ConversationId, NativeSnapshot};
use crate::agent_task::worktree::{capture_task_review, WorktreeReviewSnapshot};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceValidationEvidence {
    pub fingerprint: String,
    pub head: String,
    pub base_commit: String,
    pub command: String,
    pub cwd: String,
    pub shell: String,
    pub started_at_ms: u64,
    pub completed_at_ms: Option<u64>,
    pub unchanged_after_run: bool,
    pub detail: Option<String>,
}

/// The Workspace host pairs an opted-in jsh receipt with its own process exit
/// and the durable validation admission. The receipt carries status only.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceShellValidationReceipt {
    pub schema_version: u32,
    pub origin_operation_id: String,
    pub validation_operation_id: uuid::Uuid,
    pub run_id: String,
    pub validation_attempt: u64,
    pub started_at_ms: u64,
    pub completed_at_ms: u64,
    pub duration_ms: u64,
    pub exit_code: i32,
}

impl super::EvaHandoffEvidence {
    /// Replay owner events for a settled shell validation. The Workspace
    /// completion cites the journal Finish and links it to both admissions.
    /// This projection describes one attempt; it does not accept a task.
    pub(super) fn validation_events(
        &self,
        origin: &crate::agent_task::EvaTaskBinding,
    ) -> Result<Vec<organism_contracts::EventEnvelope>, String> {
        use crate::agent_task::TaskValidationStatus;
        use organism_contracts::EventEnvelope;

        origin.validate().map_err(|error| error.to_string())?;
        let Some(shell) = &self.shell_validation else {
            return Ok(Vec::new());
        };
        let run_uuid = shell.run_id.strip_prefix("validation-").and_then(|id| {
            uuid::Uuid::parse_str(id)
                .ok()
                .filter(|uuid| uuid.to_string() == id)
        });
        let status_agrees = match self.validation {
            Some(TaskValidationStatus::Passed) => shell.exit_code == 0,
            Some(TaskValidationStatus::Failed) => shell.exit_code != 0,
            // The host may redact recipe evidence from this projection.
            Some(TaskValidationStatus::Inconclusive) => true,
            _ => false,
        };
        if shell.schema_version != 1
            || shell.origin_operation_id != origin.operation_id
            || run_uuid.is_none()
            || shell.validation_attempt == 0
            || shell.started_at_ms == 0
            || shell.completed_at_ms < shell.started_at_ms
            || !(0..=255).contains(&shell.exit_code)
            || self.status.is_none()
            || !status_agrees
        {
            return Err("Invalid bound Workspace shell validation receipt".into());
        }
        let mut events = Vec::with_capacity(3);
        crate::execution_journal::append_shell_events(
            &mut events,
            &shell.run_id,
            &shell.run_id,
            1,
            shell.started_at_ms,
            Some((shell.exit_code, shell.duration_ms, shell.completed_at_ms)),
        )
        .map_err(|error| error.to_string())?;
        let mut completed = EventEnvelope::new(
            format!(
                "workspace:{}:{}:finish",
                shell.run_id, shell.validation_operation_id
            ),
            "WorkspaceValidationCompleted".into(),
            shell.completed_at_ms,
            "jterm_core".into(),
            shell.origin_operation_id.clone(),
            serde_json::json!({"validation_attempt":shell.validation_attempt, "exit_code":shell.exit_code, "duration_ms":shell.duration_ms}),
        );
        completed.workspace_id = Some(self.workspace_id.0.clone());
        completed.session_id = Some(shell.run_id.clone());
        completed.task_id = Some(self.task_id.to_string());
        completed.operation_id = Some(shell.validation_operation_id.to_string());
        completed.causation_id = Some(events[1].event_id.clone());
        completed.validate().map_err(|error| error.to_string())?;
        events.push(completed);
        Ok(events)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceResultReport {
    pub conversation: ConversationId,
    pub task_id: crate::agent_task::TaskId,
    pub run_id: String,
    pub source_sequence: u64,
    pub baseline: Option<WorktreeReviewSnapshot>,
    pub current: Option<WorktreeReviewSnapshot>,
    pub validation: Option<WorkspaceValidationEvidence>,
    pub validation_current: bool,
    /// An older host omits this field, keeping the repair controls unavailable.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_review_repair: bool,
    pub validation_status: String,
    pub validation_output: String,
    pub validation_output_truncated: bool,
    pub error: Option<String>,
}

impl WorkspaceResultReport {
    /// Read-only worker entrypoint. It neither runs tests nor accepts a task.
    pub fn inspect(snapshot: &NativeSnapshot) -> Self {
        Self::inspect_with_current(snapshot, capture_task_review(&snapshot.task))
    }

    pub(super) fn inspect_with_current(
        snapshot: &NativeSnapshot,
        captured: Result<WorktreeReviewSnapshot, String>,
    ) -> Self {
        let (current, error) = match captured {
            Ok(current) => (Some(current), None),
            Err(error) => (None, Some(error)),
        };
        let validation = snapshot
            .validation
            .as_ref()
            .and_then(|value| value.evidence.clone());
        let validation_current = current
            .as_ref()
            .is_some_and(|current| Self::validation_is_current(snapshot, current));
        let validation_status = if snapshot.task.validation.status
            == crate::agent_task::TaskValidationStatus::Passed
            && !validation_current
        {
            "Stale or unbound evidence — run validation again".into()
        } else {
            snapshot.task.validation.status.label().into()
        };
        Self {
            conversation: snapshot.id.clone(),
            task_id: snapshot.task.id,
            run_id: snapshot.incarnation.clone(),
            source_sequence: snapshot.sequence,
            baseline: snapshot.review_baseline.clone(),
            current,
            validation,
            validation_current,
            can_review_repair: validation_current && super::native_repair::failed_target(snapshot),
            validation_status,
            validation_output: snapshot
                .validation
                .as_ref()
                .map(|value| value.output.clone())
                .unwrap_or_default(),
            validation_output_truncated: snapshot
                .validation
                .as_ref()
                .is_some_and(|value| value.output_truncated),
            error,
        }
    }

    pub(super) fn validation_is_current(
        snapshot: &NativeSnapshot,
        current: &WorktreeReviewSnapshot,
    ) -> bool {
        snapshot
            .validation
            .as_ref()
            .and_then(|run| run.evidence.as_ref())
            .is_some_and(|evidence| {
                evidence.unchanged_after_run
                    && evidence.fingerprint == current.fingerprint
                    && evidence.command == snapshot.task.validation_command().unwrap_or("")
                    && evidence.shell == snapshot.task.validation_shell().unwrap_or("")
                    && !snapshot.ownership_locked
            })
    }
}

#[cfg(test)]
mod validation_event_tests {
    use super::*;
    use crate::agent_task::EvaTaskBinding;
    use crate::agent_workspace::EvaHandoffEvidence;
    use serde_json::{json, Value};

    #[derive(Deserialize)]
    struct Fixture {
        binding: EvaTaskBinding,
        evidence: Value,
        events: Value,
    }

    fn fixture() -> Fixture {
        serde_json::from_str(include_str!(
            "../../crates/organism_contracts/tests/fixtures/v1/workspace-validation.json"
        ))
        .unwrap()
    }

    #[test]
    fn settled_validation_replays_the_frozen_event_chain() {
        let fixture = fixture();
        let mut evidence: EvaHandoffEvidence = serde_json::from_value(fixture.evidence).unwrap();
        for revision in [8, 99] {
            evidence.sequence = revision;
            evidence.incarnation = format!("view-{revision}");
            let events = evidence.validation_events(&fixture.binding).unwrap();
            assert_eq!(serde_json::to_value(events).unwrap(), fixture.events);
        }
    }

    #[test]
    fn legacy_missing_receipt_has_no_shell_events_and_conflicting_facts_fail() {
        let fixture = fixture();
        let mut legacy = fixture.evidence.clone();
        legacy.as_object_mut().unwrap().remove("shell_validation");
        let legacy: EvaHandoffEvidence = serde_json::from_value(legacy).unwrap();
        assert!(legacy
            .validation_events(&fixture.binding)
            .unwrap()
            .is_empty());

        for (key, value) in [
            ("schema_version", json!(2)),
            ("validation_attempt", json!(0)),
            (
                "origin_operation_id",
                json!("op-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
            ),
            ("run_id", json!("legacy-display-name")),
            ("completed_at_ms", json!(1)),
            ("exit_code", json!(0)),
            ("exit_code", json!(256)),
        ] {
            let mut bad = fixture.evidence.clone();
            bad["shell_validation"][key] = value;
            let evidence: EvaHandoffEvidence = serde_json::from_value(bad).unwrap();
            assert!(
                evidence.validation_events(&fixture.binding).is_err(),
                "{key}"
            );
        }
    }
}
