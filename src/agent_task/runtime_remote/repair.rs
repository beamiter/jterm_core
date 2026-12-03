//! Local presentation state for the host's explicit repair protocol.
use super::*;

/// Repair actions for one confirmed selection. A preview is available only
/// while its task revisions and local view still match the host's evidence.
#[derive(Clone, Debug)]
pub struct HostedRepairView {
    pub can_review: bool,
    pub candidates: Vec<(TaskId, String)>,
    pub review: Option<ws::NativeRepairReview>,
    pub pending_operation: Option<String>,
    pub resolution: Option<ws::NativeRepairResolutionReview>,
    pub receipt: Option<ws::NativeRepairReceipt>,
    pub busy: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub(super) struct RepairPanel {
    transfer: Option<Transfer>,
    resolution: Option<ws::NativeRepairResolutionReview>,
    receipt: Option<ws::NativeRepairReceipt>,
    error: Option<String>,
}

impl RepairPanel {
    pub(super) fn retire_previews(&mut self) {
        self.transfer = None;
        self.resolution = None;
    }
}

struct Transfer {
    source: TaskId,
    control: ws::NativeControlLease,
    review: ws::NativeRepairReview,
}

pub(super) struct RepairRequest {
    target: TaskId,
    kind: RepairRequestKind,
}

enum RepairRequestKind {
    Preview {
        selection: u64,
        source: TaskId,
        control: ws::NativeControlLease,
    },
    Observe {
        selection: u64,
        operation: String,
    },
    Submit(Submission),
    ReadReceipt(Submission),
}

struct Submission {
    operation: String,
    evidence: ws::NativeRepairEvidence,
    original_digest: String,
    resolution: Option<(String, ws::NativeRepairResolutionOutcome)>,
}

impl Submission {
    fn accepts(&self, receipt: &ws::NativeRepairReceipt) -> bool {
        if receipt.operation != self.operation
            || receipt.evidence != self.evidence
            || receipt.digest != self.original_digest
            || (receipt.applied && receipt.resolved_unapplied)
        {
            return false;
        }
        self.resolution.as_ref().is_none_or(|(digest, outcome)| {
            receipt.is_pending()
                || (receipt.resolution_digest.as_ref() == Some(digest)
                    && receipt.applied == (*outcome == ws::NativeRepairResolutionOutcome::Applied))
        })
    }
}

impl NativeRemote {
    pub(in crate::agent_task) fn repair_view(&self, id: TaskId) -> Option<HostedRepairView> {
        if self.selected != Some(id)
            || self
                .client
                .as_ref()
                .is_some_and(ws::WorkspaceClient::is_read_only)
        {
            return None;
        }
        let cached = self.cached.get(&id)?;
        let target = &cached.snapshot;
        let busy = self.repair_pending(id, false);
        let can_review = self.transfer_control(id).is_some();
        let mut candidates: Vec<_> = if can_review {
            self.cached
                .iter()
                .filter(|(source, _)| self.repair_source(target, **source).is_some())
                .map(|(source, cached)| (*source, cached.snapshot.task.title.clone()))
                .collect()
        } else {
            Vec::new()
        };
        candidates.sort_unstable_by(|a, b| {
            a.1.cmp(&b.1)
                .then_with(|| a.0.sort_key().cmp(&b.0.sort_key()))
        });
        let panel = self.repair_panels.get(&id);
        let review = panel
            .and_then(|panel| panel.transfer.as_ref())
            .filter(|transfer| self.current_transfer(id, transfer))
            .map(|transfer| transfer.review.clone());
        let resolution = panel
            .and_then(|panel| panel.resolution.as_ref())
            .filter(|review| self.current_resolution(id, review))
            .cloned();
        let pending_operation = target.pending_repair_operation.clone();
        let receipt = panel.and_then(|panel| panel.receipt.clone());
        let error = panel.and_then(|panel| panel.error.clone());
        if !ws::failed_repair_target(target)
            && pending_operation.is_none()
            && receipt.is_none()
            && error.is_none()
            && !busy
        {
            return None;
        }
        Some(HostedRepairView {
            can_review,
            candidates,
            review,
            pending_operation,
            resolution,
            receipt,
            busy,
            error,
        })
    }

    pub(in crate::agent_task) fn review_repair(
        &mut self,
        target: TaskId,
        source: TaskId,
    ) -> Result<(), AgentRuntimeError> {
        self.ready_for_repair_request(target)?;
        let control = self
            .transfer_control(target)
            .cloned()
            .ok_or_else(|| repair_error("Wait for confirmed control of the failed task."))?;
        let source_id = self
            .repair_source(&self.cached[&target].snapshot, source)
            .ok_or_else(|| repair_error("Select an accepted repair from the same project."))?
            .id
            .clone();
        self.send_repair(
            target,
            Command::InspectNativeRepair {
                target: control.id.clone(),
                source: source_id,
            },
            RepairRequestKind::Preview {
                selection: self.repair_selection,
                source,
                control,
            },
        )
    }

    pub(in crate::agent_task) fn apply_repair(
        &mut self,
        target: TaskId,
        digest: &str,
    ) -> Result<(), AgentRuntimeError> {
        self.ready_for_repair_request(target)?;
        let transfer = self
            .repair_panels
            .get(&target)
            .and_then(|panel| panel.transfer.as_ref())
            .filter(|transfer| {
                transfer.review.digest == digest && self.current_transfer(target, transfer)
            })
            .ok_or_else(|| repair_error("Review the current repair before approving it."))?;
        let evidence = transfer.review.evidence.clone();
        let operation = uuid::Uuid::new_v4().to_string();
        self.send_repair(
            target,
            Command::ControlNative {
                control: transfer.control.clone(),
                operation: operation.clone(),
                action: Box::new(ws::NativeAction::ApplyReviewedRepair {
                    source: evidence.source.clone(),
                    expected_sequence: evidence.target_sequence,
                    review_digest: digest.into(),
                }),
            },
            RepairRequestKind::Submit(Submission {
                operation,
                evidence,
                original_digest: digest.into(),
                resolution: None,
            }),
        )
    }

    pub(in crate::agent_task) fn review_repair_resolution(
        &mut self,
        target: TaskId,
    ) -> Result<(), AgentRuntimeError> {
        self.ready_for_repair_request(target)?;
        let snapshot = &self.cached[&target].snapshot;
        let operation = snapshot
            .pending_repair_operation
            .clone()
            .ok_or_else(|| repair_error("Select a task with an interrupted repair."))?;
        self.send_repair(
            target,
            Command::InspectNativeRepairResolution {
                target: snapshot.id.clone(),
                operation: Some(operation.clone()),
            },
            RepairRequestKind::Observe {
                selection: self.repair_selection,
                operation,
            },
        )
    }

    pub(in crate::agent_task) fn resolve_repair(
        &mut self,
        target: TaskId,
        digest: &str,
    ) -> Result<(), AgentRuntimeError> {
        self.ready_for_repair_request(target)?;
        let review = self
            .repair_panels
            .get(&target)
            .and_then(|panel| panel.resolution.as_ref())
            .filter(|review| review.digest == digest && self.current_resolution(target, review))
            .ok_or_else(|| {
                repair_error("Review the current interrupted outcome before confirming it.")
            })?;
        self.send_repair(
            target,
            Command::ResolveNativeRepair {
                target: review.receipt.evidence.target.clone(),
                operation: review.receipt.operation.clone(),
                review_digest: digest.into(),
            },
            RepairRequestKind::Submit(Submission {
                operation: review.receipt.operation.clone(),
                evidence: review.receipt.evidence.clone(),
                original_digest: review.receipt.digest.clone(),
                resolution: Some((digest.into(), review.outcome)),
            }),
        )
    }

    fn repair_pending(&self, id: TaskId, write_only: bool) -> bool {
        self.pending.values().any(|pending| {
            matches!(pending, Pending::Repair(request) if request.target == id
                && (!write_only || matches!(request.kind,
                    RepairRequestKind::Submit(_) | RepairRequestKind::ReadReceipt(_))))
        })
    }

    pub(super) fn repair_write_pending(&self, id: TaskId) -> bool {
        self.repair_pending(id, true)
    }

    fn ready_for_repair_request(&self, target: TaskId) -> Result<(), AgentRuntimeError> {
        if self.selected != Some(target) || self.confirmed_repair_snapshot(target).is_none() {
            return Err(repair_error(
                "Select and refresh this native task before reviewing it.",
            ));
        }
        if self.repair_pending(target, false) {
            return Err(repair_error(
                "Wait for the current repair request to finish.",
            ));
        }
        Ok(())
    }

    fn send_repair(
        &mut self,
        target: TaskId,
        command: Command,
        kind: RepairRequestKind,
    ) -> Result<(), AgentRuntimeError> {
        let new_transfer = matches!(kind, RepairRequestKind::Preview { .. });
        self.send(
            command,
            Pending::Repair(Box::new(RepairRequest { target, kind })),
        )?;
        let panel = self.repair_panels.entry(target).or_default();
        panel.retire_previews();
        if new_transfer {
            panel.receipt = None;
        }
        panel.error = None;
        Ok(())
    }

    pub(super) fn retire_repair_previews(&mut self, changed: Option<TaskId>) {
        for (target, panel) in &mut self.repair_panels {
            if changed.is_none_or(|id| id == *target) {
                panel.retire_previews();
            } else if panel
                .transfer
                .as_ref()
                .is_some_and(|transfer| changed == Some(transfer.source))
            {
                panel.transfer = None;
            }
        }
    }

    fn confirmed_repair_snapshot(&self, id: TaskId) -> Option<&ws::NativeSnapshot> {
        let cached = self.cached.get(&id)?;
        (cached.refresh_after.is_none() && cached.snapshot.task.id == id)
            .then_some(&cached.snapshot)
    }

    fn transfer_control(&self, id: TaskId) -> Option<&ws::NativeControlLease> {
        let snapshot = self.confirmed_repair_snapshot(id)?;
        let control = self.cached.get(&id)?.control.as_ref()?;
        (self.selected == Some(id)
            && control.id == snapshot.id
            && control.incarnation == snapshot.incarnation
            && ws::failed_repair_target(snapshot)
            && snapshot.pending_repair_operation.is_none()
            && !self.pending.values().any(|pending| {
                matches!(pending, Pending::Policy { id: task, .. } | Pending::Action(task, _) if *task == id)
            }))
        .then_some(control)
    }

    fn repair_source(
        &self,
        target: &ws::NativeSnapshot,
        source: TaskId,
    ) -> Option<&ws::NativeSnapshot> {
        let source = self.confirmed_repair_snapshot(source)?;
        (source.id != target.id
            && !source.preparing
            && !source.live
            && !source.handoff_pending
            && !source.ownership_locked
            && !source.interrupted
            && source.task.status == TaskStatus::Completed
            && source.task.validation.status == TaskValidationStatus::Passed
            && source.task.repo_root == target.task.repo_root
            && project_id(source) == project_id(target))
        .then_some(source)
    }

    fn current_transfer(&self, id: TaskId, transfer: &Transfer) -> bool {
        let Some(target) = self.confirmed_repair_snapshot(id) else {
            return false;
        };
        if self.transfer_control(id) != Some(&transfer.control) {
            return false;
        }
        let e = &transfer.review.evidence;
        e.target == target.id
            && e.target_incarnation == target.incarnation
            && e.target_sequence == target.sequence
            && e.target_validation_attempt == target.task.validation.attempt
            && target.task.validation.terminal_session_id.as_ref()
                == Some(&e.target_validation_run_id)
            && valid_digest(&transfer.review.digest)
            && self
                .repair_source(target, transfer.source)
                .is_some_and(|source| {
                    e.source == source.id
                        && e.source_incarnation == source.incarnation
                        && e.source_sequence == source.sequence
                        && e.source_validation_attempt == source.task.validation.attempt
                        && source.task.validation.terminal_session_id.as_ref()
                            == Some(&e.source_validation_run_id)
                })
    }

    fn current_resolution(&self, id: TaskId, review: &ws::NativeRepairResolutionReview) -> bool {
        let evidence = &review.receipt.evidence;
        let observed = match review.outcome {
            ws::NativeRepairResolutionOutcome::Applied => {
                review.observed_head == evidence.repair_head
            }
            ws::NativeRepairResolutionOutcome::NotApplied => {
                review.observed_head == evidence.target_head
                    && review.observed_fingerprint == evidence.target_fingerprint
            }
        };
        self.selected == Some(id)
            && observed
            && valid_digest(&review.digest)
            && self.confirmed_repair_snapshot(id).is_some_and(|snapshot| {
                snapshot.ownership_locked
                    && snapshot.interrupted
                    && snapshot.pending_repair_operation.as_ref() == Some(&review.receipt.operation)
                    && snapshot.id == review.receipt.evidence.target
                    && snapshot.incarnation == review.current_incarnation
                    && snapshot.sequence == review.current_sequence
                    && review.receipt.is_pending()
            })
    }

    pub(super) fn accept_repair_reply(
        &mut self,
        request: RepairRequest,
        request_id: u64,
        result: Result<Reply, String>,
    ) {
        let id = request.target;
        match request.kind {
            RepairRequestKind::Preview {
                selection,
                source,
                control,
            } => {
                if self.selected != Some(id) || selection != self.repair_selection {
                    return;
                }
                match result {
                    Ok(Reply::NativeRepairReview { review }) => {
                        let transfer = Transfer {
                            source,
                            control,
                            review: *review,
                        };
                        if self.current_transfer(id, &transfer) {
                            self.repair_panels.entry(id).or_default().transfer = Some(transfer);
                        } else {
                            self.repair_failure(
                                id,
                                "A task changed before the repair review arrived.".into(),
                            );
                        }
                    }
                    Err(error) => self.repair_failure(id, error),
                    _ => {
                        self.repair_failure(id, "Workspace did not return a repair review.".into())
                    }
                }
            }
            RepairRequestKind::Observe {
                selection,
                operation,
            } => {
                if self.selected != Some(id) || selection != self.repair_selection {
                    return;
                }
                match result {
                    Ok(Reply::NativeRepairResolution { review })
                        if review.receipt.operation == operation
                            && self.current_resolution(id, &review) =>
                    {
                        self.repair_panels.entry(id).or_default().resolution = Some(*review);
                    }
                    Err(error) => self.repair_failure(id, error),
                    _ => self.repair_failure(
                        id,
                        "The interrupted repair changed before its review arrived.".into(),
                    ),
                }
            }
            RepairRequestKind::Submit(submission) => {
                self.unconfirm(Some(id), request_id);
                if let Ok(Reply::NativeRepairReceipt {
                    receipt: Some(receipt),
                }) = &result
                {
                    if submission.accepts(receipt) {
                        self.record_repair_receipt(id, (**receipt).clone());
                        return;
                    }
                }
                self.repair_failure(
                    id,
                    result
                        .err()
                        .unwrap_or_else(|| "Workspace did not confirm the repair outcome.".into()),
                );
                // Only query the durable receipt after an uncertain effect.
                // An admitted Git or reconciliation command is never resent.
                let _ = self.send(
                    Command::InspectNativeRepairReceipt {
                        target: submission.evidence.target.clone(),
                        operation: submission.operation.clone(),
                    },
                    Pending::Repair(Box::new(RepairRequest {
                        target: id,
                        kind: RepairRequestKind::ReadReceipt(submission),
                    })),
                );
            }
            RepairRequestKind::ReadReceipt(submission) => {
                if let Ok(Reply::NativeRepairReceipt {
                    receipt: Some(receipt),
                }) = result
                {
                    if submission.accepts(&receipt) {
                        self.record_repair_receipt(id, *receipt);
                    }
                }
            }
        }
    }

    fn record_repair_receipt(&mut self, id: TaskId, receipt: ws::NativeRepairReceipt) {
        if self.cached.contains_key(&id) {
            let panel = self.repair_panels.entry(id).or_default();
            panel.error = receipt.is_pending().then(|| {
                "The repair outcome remains unconfirmed. Review the protected task.".into()
            });
            panel.receipt = Some(receipt);
        }
    }

    fn repair_failure(&mut self, id: TaskId, error: String) {
        if self.cached.contains_key(&id) {
            self.repair_panels.entry(id).or_default().error = Some(error);
        }
    }
}

fn project_id(snapshot: &ws::NativeSnapshot) -> Option<&str> {
    snapshot.task.eva_handoff.as_ref()?.project_id.as_deref()
}

fn repair_error(detail: &str) -> AgentRuntimeError {
    AgentRuntimeError::Preparation(detail.into())
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::super::unconfirmed_tests::{cached, remote};
    use super::*;

    fn repair_fixture() -> (NativeRemote, TaskId, TaskId, Transfer) {
        let mut remote = remote();
        let mut target = cached();
        let mut source = cached();
        for task in [&mut target, &mut source] {
            task.snapshot.preparing = false;
            task.snapshot.live = false;
            task.snapshot.ownership_locked = false;
        }
        target.snapshot.task.status = TaskStatus::ReadyForReview;
        target.snapshot.task.validation.status = TaskValidationStatus::Failed;
        target.snapshot.task.validation.exit_code = Some(1);
        target.snapshot.task.validation.attempt = 2;
        target.snapshot.task.validation.terminal_session_id = Some("verify".into());
        source.snapshot.task.status = TaskStatus::Completed;
        source.snapshot.task.validation.status = TaskValidationStatus::Passed;
        source.snapshot.task.validation.attempt = 1;
        source.snapshot.task.validation.terminal_session_id = Some("repair".into());
        source.control = None;
        let id = target.snapshot.task.id;
        let source_id = source.snapshot.task.id;
        let evidence = ws::NativeRepairEvidence {
            target: target.snapshot.id.clone(),
            source: source.snapshot.id.clone(),
            target_sequence: target.snapshot.sequence,
            source_sequence: source.snapshot.sequence,
            target_incarnation: target.snapshot.incarnation.clone(),
            source_incarnation: source.snapshot.incarnation.clone(),
            target_head: "a".repeat(40),
            repair_head: "b".repeat(40),
            target_fingerprint: format!("sha256:{}", "c".repeat(64)),
            source_fingerprint: format!("sha256:{}", "d".repeat(64)),
            target_validation_run_id: "verify".into(),
            source_validation_run_id: "repair".into(),
            target_validation_attempt: 2,
            source_validation_attempt: 1,
        };
        let transfer = Transfer {
            source: source_id,
            control: target.control.clone().unwrap(),
            review: ws::NativeRepairReview {
                evidence,
                digest: "e".repeat(64),
                diff: "approved diff".into(),
            },
        };
        remote.selected = Some(id);
        remote.cached.insert(id, target);
        remote.cached.insert(source_id, source);
        (remote, id, source_id, transfer)
    }

    #[test]
    fn repair_preview_is_invalidated_by_source_revision_control_and_selection() {
        let (mut remote, id, source, transfer) = repair_fixture();
        assert!(remote.current_transfer(id, &transfer));
        assert_eq!(remote.repair_view(id).unwrap().candidates[0].0, source);
        remote.cached.get_mut(&source).unwrap().snapshot.sequence += 1;
        assert!(!remote.current_transfer(id, &transfer));
        remote.cached.get_mut(&source).unwrap().snapshot.sequence -= 1;
        let control = remote.cached.get_mut(&id).unwrap().control.take();
        assert!(!remote.current_transfer(id, &transfer));
        remote.cached.get_mut(&id).unwrap().control = control;
        remote.repair_selection = 2;
        remote.accept_repair_reply(
            RepairRequest {
                target: id,
                kind: RepairRequestKind::Preview {
                    selection: 1,
                    source,
                    control: transfer.control,
                },
            },
            1,
            Ok(Reply::NativeRepairReview {
                review: Box::new(transfer.review),
            }),
        );
        assert!(remote.repair_view(id).unwrap().review.is_none());
    }

    #[test]
    fn protected_review_checks_current_incarnation_and_consistent_observation() {
        let (mut remote, id, _, transfer) = repair_fixture();
        let operation = uuid::Uuid::new_v4().to_string();
        let target = remote.cached.get_mut(&id).unwrap();
        target.control = None;
        target.snapshot.ownership_locked = true;
        target.snapshot.interrupted = true;
        target.snapshot.pending_repair_operation = Some(operation.clone());
        target.snapshot.incarnation = "current-host".into();
        target.snapshot.sequence += 3;
        let mut review = ws::NativeRepairResolutionReview {
            current_incarnation: target.snapshot.incarnation.clone(),
            current_sequence: target.snapshot.sequence,
            observed_head: transfer.review.evidence.target_head.clone(),
            observed_fingerprint: transfer.review.evidence.target_fingerprint.clone(),
            outcome: ws::NativeRepairResolutionOutcome::NotApplied,
            digest: "a".repeat(64),
            receipt: ws::NativeRepairReceipt {
                operation,
                evidence: transfer.review.evidence,
                digest: transfer.review.digest,
                applied: false,
                resolved_unapplied: false,
                resolution_digest: None,
            },
        };
        remote.select_view(Some(id));
        assert!(
            remote.pending.is_empty(),
            "protected task did not attempt Attach"
        );
        assert!(remote.current_resolution(id, &review));
        assert!(remote.transfer_control(id).is_none());
        review.observed_head = review.receipt.evidence.repair_head.clone();
        assert!(!remote.current_resolution(id, &review));
        review.outcome = ws::NativeRepairResolutionOutcome::Applied;
        assert!(remote.current_resolution(id, &review));
        review.current_incarnation = review.receipt.evidence.target_incarnation.clone();
        assert!(!remote.current_resolution(id, &review));
    }

    #[test]
    fn unconfirmed_submission_only_queues_a_read_for_its_original_receipt() {
        let (mut remote, id, _, transfer) = repair_fixture();
        // The writable test client uses an existing host only. Point it at a
        // path under a device file where there cannot be any workspace state.
        remote.client = Some(ws::WorkspaceClient::for_state_dir(
            "/dev/null/repair-runtime-test",
        ));
        let submission = Submission {
            operation: uuid::Uuid::new_v4().to_string(),
            evidence: transfer.review.evidence.clone(),
            original_digest: transfer.review.digest.clone(),
            resolution: None,
        };
        let operation = submission.operation.clone();
        remote.accept_repair_reply(
            RepairRequest {
                target: id,
                kind: RepairRequestKind::Submit(submission),
            },
            10,
            Err("Connection closed after submission".into()),
        );
        assert!(remote.cached[&id].control.is_none());
        assert!(remote.cached[&id].refresh_after.is_some());
        assert!(remote.repair_write_pending(id));
        assert_eq!(remote.pending.len(), 1);
        let (_, pending) = remote.pending.drain().next().unwrap();
        let Pending::Repair(request) = pending else {
            panic!("expected receipt request")
        };
        let RepairRequestKind::ReadReceipt(ref attempt) = request.kind else {
            panic!("admission must never be replayed");
        };
        assert_eq!(attempt.operation, operation);
        let receipt = ws::NativeRepairReceipt {
            operation,
            evidence: transfer.review.evidence,
            digest: transfer.review.digest,
            applied: true,
            resolved_unapplied: false,
            resolution_digest: None,
        };
        remote.accept_repair_reply(
            *request,
            11,
            Ok(Reply::NativeRepairReceipt {
                receipt: Some(Box::new(receipt.clone())),
            }),
        );
        let view = remote.repair_view(id).unwrap();
        assert_eq!(view.receipt, Some(receipt));
        assert!(view.error.is_none());
        assert!(!view.busy && !view.can_review);
        assert!(remote.pending.is_empty());
    }
}
