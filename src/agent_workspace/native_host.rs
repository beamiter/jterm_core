//! The host is the native runtime owner and sole lifecycle reducer.
use super::api_host::Disposition;
use super::native::*;
use super::ownership::{process_matches, NativeSessionLease, Paths};
use super::protocol::{WorkspaceCommand, WorkspaceReply};
use super::store::Store;
use crate::agent_task::{
    AgentProvider, AgentRuntimeManager, AgentRuntimePollReport, NativePromptPolicy, TaskManager,
    TaskRuntimeKind, TaskStatus, TaskValidationStatus,
};
use std::collections::HashMap;
use std::os::fd::AsFd;
use std::sync::Arc;

type Owner = (u32, String);
type FinishedValidation = (
    Result<crate::agent_task::worktree::WorktreeReviewSnapshot, String>,
    Result<Option<super::WorkspaceShellValidationReceipt>, String>,
    Option<(String, super::validation_analysis::ValidationObservation)>,
);

struct Controller {
    owner: Owner,
    view: String,
    lease: NativeControlLease,
}
struct ValidationExecution {
    operation_id: uuid::Uuid,
    attempt: u64,
    preparing: Option<
        std::sync::mpsc::Receiver<Result<super::native_validation::PreparedValidation, String>>,
    >,
    runtime: Option<super::host::RuntimeHandle>,
    shell_journal: Option<super::native_validation::ShellValidationJournal>,
    tool_probe: Option<super::validation_tools::Probe>,
    analysis: Option<super::validation_analysis::ValidationAnalysis>,
    cancelled: bool,
    last_output_sequence: Option<u64>,
    finishing: Option<std::sync::mpsc::Receiver<FinishedValidation>>,
    finished: Option<HostedValidationSnapshot>,
    exit_code: Option<i32>,
}
struct Job {
    snapshot: NativeSnapshot,
    running_epoch: Option<uuid::Uuid>,
    tasks: TaskManager,
    runtime: AgentRuntimeManager,
    policy: NativePromptPolicy,
    policy_origin: Option<(Owner, String)>,
    controller: Option<Controller>,
    lease: Arc<NativeSessionLease>,
    context: NativeLaunchContext,
    view_revision: Option<u64>,
    historical: bool,
    handoff:
        Option<std::sync::mpsc::Receiver<Result<super::native_handoff::PreparedHandoff, String>>>,
    terminal_runtime: Option<super::host::RuntimeHandle>,
    validation: Option<ValidationExecution>,
}
struct RepairApproval<'a> {
    operation: String,
    source: &'a super::ConversationId,
    expected_sequence: u64,
    review_digest: &'a str,
}

impl Job {
    fn active_epoch(&self) -> Option<uuid::Uuid> {
        self.running_epoch
            .filter(|_| self.snapshot.is_running_native())
    }

    fn project(&self) -> NativeSnapshot {
        let mut snapshot = safe_snapshot_projection(&self.snapshot);
        snapshot.runtime_epoch = self.active_epoch();
        snapshot.native_progress = snapshot
            .runtime_epoch
            .and_then(|_| self.tasks.native_task_progress(snapshot.task.id));
        snapshot
    }
}
pub(super) struct NativeManager {
    paths: Paths,
    jobs: HashMap<super::model::ConversationId, Job>,
    next_poll: usize,
}
impl NativeManager {
    pub(super) fn project_attachment_snapshot(
        &self,
        id: &super::ConversationId,
    ) -> Result<NativeSnapshot, String> {
        self.jobs
            .get(id)
            .filter(|job| job.active_epoch().is_some())
            .map(Job::project)
            .ok_or_else(|| "The selected project Agent is unavailable".into())
    }

    pub(super) fn attach_project(
        &mut self,
        admission: super::project_working_set::ProjectNativeAdmission,
        view: String,
        owner: Owner,
        store: &Store,
    ) -> Result<WorkspaceReply, String> {
        let target = &admission.target;
        if !process_matches(owner.0, &owner.1) {
            return Err("The project Agent view closed before attachment".into());
        }
        if store
            .row(target.conversation())?
            .is_none_or(|row| row.archived)
        {
            return Err("The selected project Agent was removed from the active project".into());
        }
        let current = self.project_attachment_snapshot(target.conversation())?;
        let registered = store
            .native_snapshot(target.conversation())?
            .ok_or("The selected project Agent registration disappeared")?;
        admission.validate_current(&current, &registered)?;
        let epoch =
            uuid::Uuid::parse_str(target.epoch()).map_err(|_| "Invalid native project epoch")?;
        self.attach_running(target.conversation().clone(), epoch, view, owner)
    }
    pub(super) fn project_working_epoch(&self, id: &super::ConversationId) -> Option<uuid::Uuid> {
        self.jobs.get(id).and_then(Job::active_epoch)
    }

    pub fn new(paths: Paths) -> Self {
        Self {
            paths,
            jobs: HashMap::new(),
            next_poll: 0,
        }
    }
    pub fn has_work(&self) -> bool {
        self.jobs.values().any(|job| {
            job.runtime.has_any_activity()
                || job.handoff.is_some()
                || job.terminal_runtime.is_some()
                || job.validation.is_some()
        })
    }
    pub fn handle(
        &mut self,
        command: WorkspaceCommand,
        owner: Owner,
        store: &mut Store,
        project_row: impl FnMut(&mut super::WorkspaceRow),
    ) -> Disposition {
        if let WorkspaceCommand::Archive { id, .. } | WorkspaceCommand::Delete { id } = &command {
            match store.native_snapshot(id) {
                Ok(Some(_)) => {
                    return Disposition::Handled(Box::new(Err(
                        "Use the controlled task Hide/Restore action for this hosted task".into(),
                    )))
                }
                Err(error) => return Disposition::Handled(Box::new(Err(error))),
                Ok(None) => {}
            }
        }
        if let WorkspaceCommand::Organize { changes } = &command {
            for change in changes.iter().filter(|change| change.archived.is_some()) {
                match store.native_snapshot(&change.id) {
                    Ok(Some(_)) => {
                        return Disposition::Handled(Box::new(Err(
                            "A task archive batch requires controlled task actions".into(),
                        )))
                    }
                    Err(error) => return Disposition::Handled(Box::new(Err(error))),
                    Ok(None) => {}
                }
            }
        }
        let result = match command {
            WorkspaceCommand::SaveNativeDraft { draft } => Self::save_draft(*draft, store, false),
            WorkspaceCommand::SaveEvaDraft { draft } => Self::save_draft(*draft, store, true),
            WorkspaceCommand::StartNative { launch } => self.start(*launch, owner, store),
            WorkspaceCommand::NativeCatalog { after, limit } => {
                store.native_catalog(after.as_ref(), limit)
            }
            WorkspaceCommand::InspectNative { id } => {
                Self::inspect(&id, store, self.jobs.get(&id), None)
            }
            WorkspaceCommand::InspectNativeRepairReceipt { target, operation } => {
                if uuid::Uuid::parse_str(&operation).is_err() {
                    return Disposition::Handled(Box::new(Err(
                        "Invalid repair receipt identity".into()
                    )));
                }
                store
                    .native_repair_receipt(&target, &operation)
                    .map(|receipt| WorkspaceReply::NativeRepairReceipt {
                        receipt: receipt.map(Box::new),
                    })
            }
            WorkspaceCommand::ResolveNativeRepair {
                target,
                operation,
                review_digest,
            } => self.resolve_native_repair(&target, &operation, &review_digest, &owner, store),
            WorkspaceCommand::InspectEvaHandoff {
                id,
                task_id,
                binding,
            } => binding
                .validate()
                .map_err(|error| error.to_string())
                .and_then(|()| {
                    let snapshot = match id {
                        Some(id) => store.native_snapshot(&id)?,
                        None => store.native_snapshot_by_task(task_id)?,
                    };
                    Ok(eva_handoff_evidence(
                        snapshot.filter(|snapshot| snapshot.task.id == task_id),
                        &binding,
                        false,
                        None,
                    ))
                }),
            WorkspaceCommand::InspectEvaHandoffByOperation { binding } => binding
                .validate()
                .map_err(|error| error.to_string())
                .and_then(|()| {
                    Ok(eva_handoff_evidence(
                        store.native_snapshot_by_eva_operation(&binding.operation_id)?,
                        &binding,
                        false,
                        None,
                    ))
                }),
            WorkspaceCommand::InspectEvaHandoffWithShellValidation { binding } => binding
                .validate()
                .map_err(|error| error.to_string())
                .and_then(|()| {
                    Ok(eva_handoff_evidence(
                        store.native_snapshot_by_eva_operation(&binding.operation_id)?,
                        &binding,
                        true,
                        None,
                    ))
                }),
            WorkspaceCommand::InspectEvaHandoffWithValidationFindings { binding } => {
                inspect_eva_handoff_with_findings(store, &binding, false)
            }
            WorkspaceCommand::InspectEvaHandoffWithPreparedGoal { binding } => {
                inspect_eva_handoff_with_findings(store, &binding, true)
            }
            WorkspaceCommand::InspectEvaRepairApplications { pairs } => {
                store.inspect_eva_repair_applications(&pairs)
            }
            WorkspaceCommand::AttachNative {
                id,
                incarnation,
                view,
            } => self.attach(id, incarnation, view, owner, store),
            WorkspaceCommand::ListRunningNative => {
                let mut sessions: Vec<_> = self
                    .jobs
                    .values()
                    .filter_map(|job| {
                        let snapshot = &job.snapshot;
                        let runtime_epoch = job.active_epoch()?;
                        Some(RunningNativeSession {
                            id: snapshot.id.clone(),
                            incarnation: snapshot.incarnation.clone(),
                            runtime_epoch,
                            title: crate::redact::redact_secrets(&snapshot.task.title),
                            provider: snapshot.task.provider.display_name().into(),
                            status: snapshot.task.status,
                        })
                    })
                    .collect();
                sessions.sort_by(|a, b| a.id.0.cmp(&b.id.0));
                Ok(WorkspaceReply::RunningNative { sessions })
            }
            WorkspaceCommand::AttachRunningNative { id, epoch, view } => {
                self.attach_running(id, epoch, view, owner)
            }
            WorkspaceCommand::ReadRunningNative { control, epoch } => (|| {
                let job = self.owned_running(&control, epoch, &owner)?;
                Ok(WorkspaceReply::Native {
                    snapshot: Box::new(job.project()),
                    control: None,
                })
            })(),
            WorkspaceCommand::PromptRunningNative {
                control,
                epoch,
                sequence,
                operation,
                text: NativeFollowUpText(text),
            } => (|| {
                let job = self.owned_running(&control, epoch, &owner)?;
                if job.snapshot.sequence != sequence || !job.snapshot.can_prompt {
                    return Err("The native turn changed or is still busy. Show the current turn before sending.".into());
                }
                let policy = NativePromptPolicy {
                    share_command_context: true,
                    redact_secrets: true,
                };
                crate::agent_task::native::build_native_follow_up_prompt(&text, policy)
                    .map_err(|error| error.to_string())?;
                self.control(
                    control,
                    operation,
                    NativeAction::Prompt {
                        text,
                        policy,
                        receipt: None,
                    },
                    &owner,
                    store,
                    project_row,
                )
            })(),
            WorkspaceCommand::DeclineRunningNative {
                control,
                epoch,
                sequence,
                approval_id,
                operation,
            } => {
                (|| {
                    let job = self.owned_running(&control, epoch, &owner)?;
                    if job.snapshot.sequence != sequence
                        || !job.snapshot.live
                        || !job.snapshot.view.as_ref().is_some_and(|view| {
                            view.pending_approvals
                                .iter()
                                .any(|approval| approval.id == approval_id)
                        })
                    {
                        return Err("The native approval changed; review the current snapshot before declining".into());
                    }
                    self.control(
                        control,
                        operation,
                        NativeAction::Approval {
                            id: approval_id,
                            decision: crate::agent_task::ApprovalDecision::Deny { reason: None },
                        },
                        &owner,
                        store,
                        project_row,
                    )
                })()
            }
            WorkspaceCommand::DetachNative { control } => self.detach(control, &owner),
            WorkspaceCommand::DetachNativeView { view } => {
                for job in self.jobs.values_mut() {
                    if job
                        .controller
                        .as_ref()
                        .is_some_and(|c| c.owner == owner && c.view == view)
                    {
                        job.controller = None;
                    }
                }
                Ok(WorkspaceReply::Ack)
            }
            WorkspaceCommand::ControlNative {
                control,
                operation,
                action,
            } => self.control(control, operation, *action, &owner, store, project_row),
            other => return Disposition::Other(other),
        };
        Disposition::Handled(Box::new(result))
    }
    fn save_draft(
        draft: NativeDraft,
        store: &Store,
        direct_eva_start: bool,
    ) -> Result<WorkspaceReply, String> {
        let task = &draft.task;
        if !draft.source_profile.is_absolute()
            || draft.source_profile.to_string_lossy().len() > 8192
            || draft.source_profile.to_string_lossy().contains('\0')
            || !matches!(
                task.provider,
                AgentProvider::Codex | AgentProvider::Claude | AgentProvider::Kimi
            )
            || task.brief.is_none()
            || (direct_eva_start && task.eva_handoff.is_none())
            || task.source.is_some()
            || task.source_context.is_some()
            || task.status != TaskStatus::Created
            || task.runtime_kind != TaskRuntimeKind::Unassigned
            || task.terminal_session_id.is_some()
            || task.validation != Default::default()
            || serde_json::to_vec(task).map_err(|e| e.to_string())?.len() > 2 * 1024 * 1024
        {
            return Err("Save a bounded authored task before launching its provider".into());
        }
        task.brief.as_ref().expect("authored draft").validate()?;
        let id = super::model::task_id(&draft.namespace, &task.id.to_string())?;
        if let Some(previous) = store.native_snapshot(&id)? {
            if !same_task_identity(&previous.task, task)
                || previous.task.title != task.title
                || previous.task.brief != task.brief
                || previous.source_profile != draft.source_profile
                || (previous.task.status == TaskStatus::Created
                    && previous.saved_draft == direct_eva_start)
            {
                return Err("Native draft identity changed".into());
            }
            return Self::inspect(&id, store, None, None);
        }
        if store.native_draft_count()? >= super::WORKSPACE_QUEUE_LIMIT {
            return Err("The workspace holds at most 256 saved native drafts".into());
        }
        let policy = NativePromptPolicy {
            share_command_context: false,
            redact_secrets: true,
        };
        let safe = safe_task_projection(task, policy);
        if safe.title != task.title || safe.brief != task.brief {
            return Err(
                "Remove credentials from the task title, goal or verification recipe before saving"
                    .into(),
            );
        }
        TaskManager::new().project_hosted_task(task.clone(), false)?;
        let baseline = crate::agent_task::worktree::capture_task_review(task)?;
        let mut snapshot = initial_snapshot(
            id.clone(),
            draft.namespace,
            task,
            draft.source_profile,
            policy,
            Some(baseline),
            true,
        );
        // The four Rust terminals already expose an explicit Start action.
        // Aether's saved drafts continue to require its workspace queue.
        snapshot.saved_draft = !direct_eva_start;
        store.save_new_native_draft(&snapshot)?;
        Self::inspect(&id, store, None, None)
    }

    fn inspect(
        id: &super::model::ConversationId,
        store: &Store,
        job: Option<&Job>,
        control: Option<NativeControlLease>,
    ) -> Result<WorkspaceReply, String> {
        let snapshot = store
            .native_snapshot(id)?
            .ok_or("No hosted native execution for this task")?;
        let mut snapshot = safe_snapshot_projection(&snapshot);
        if snapshot.ownership_locked && snapshot.interrupted {
            snapshot.pending_repair_operation = store.pending_native_repair_operation(id)?;
        }
        snapshot.runtime_epoch = job
            .filter(|job| {
                snapshot.incarnation == job.snapshot.incarnation
                    && snapshot.sequence == job.snapshot.sequence
            })
            .and_then(Job::active_epoch);
        snapshot.native_progress = snapshot
            .runtime_epoch
            .and_then(|_| job?.tasks.native_task_progress(snapshot.task.id));
        Ok(WorkspaceReply::Native {
            snapshot: Box::new(snapshot),
            control,
        })
    }
    fn start(
        &mut self,
        launch: NativeLaunch,
        owner: Owner,
        store: &mut Store,
    ) -> Result<WorkspaceReply, String> {
        launch.context.validate()?;
        validate_view(&launch.view)?;
        if self.jobs.len() >= 32 {
            self.jobs.retain(|_, job| job.snapshot.ownership_locked);
        }
        let id = super::model::task_id(&launch.namespace, &launch.task.id.to_string())?;
        if let Some(previous) = store.native_snapshot(&id)? {
            if !same_task_identity(&previous.task, &launch.task) {
                return Err("Native task identity changed".into());
            }
            let control = self
                .jobs
                .get(&id)
                .and_then(|j| j.controller.as_ref())
                .filter(|c| c.owner == owner && c.view == launch.view)
                .map(|c| c.lease.clone());
            return Self::inspect(&id, store, self.jobs.get(&id), control);
        }
        if self
            .jobs
            .values()
            .filter(|j| j.snapshot.ownership_locked)
            .count()
            >= 8
        {
            return Err("The session host already owns eight active native executions".into());
        }
        if !launch.policy.share_command_context {
            return Err("Enable command-context sharing before starting a native provider".into());
        }
        if launch.task.status != TaskStatus::Created
            || launch.task.runtime_kind != TaskRuntimeKind::Unassigned
            || launch.task.terminal_session_id.is_some()
            || serde_json::to_vec(&launch.task)
                .map_err(|e| e.to_string())?
                .len()
                > 2 * 1024 * 1024
        {
            return Err("Native launch requires one bounded Created, unassigned task".into());
        }
        let lease = Arc::new(NativeSessionLease::acquire_task(&self.paths, id.clone())?);
        let mut tasks = TaskManager::new();
        tasks.project_hosted_task(launch.task.clone(), false)?;
        let mut runtime = AgentRuntimeManager::new();
        runtime.configure_host(launch.context.clone(), lease.clone());
        let source_profile = match launch.task.provider {
            AgentProvider::Codex => launch.context.codex_home.clone(),
            _ => launch.context.claude_home.clone(),
        };
        let mut snapshot = initial_snapshot(
            id.clone(),
            launch.namespace,
            &launch.task,
            source_profile,
            launch.policy,
            crate::agent_task::worktree::capture_task_review(&launch.task).ok(),
            false,
        );
        // Durable intent precedes any preparation/provider worker release.
        store.save_native(&snapshot)?;
        let started = start_provider(
            &mut runtime,
            &mut tasks,
            snapshot.task.id,
            snapshot.task.provider,
            launch.policy,
        );
        if let Err(error) = started {
            snapshot.preparing = false;
            snapshot.ownership_locked = false;
            snapshot.task.status_detail = Some(error.clone());
            snapshot.can_resume = true;
            let view = crate::agent_task::CodexAppServerViewSnapshot {
                phase: crate::agent_task::CodexAppServerPhase::Failed,
                last_error: Some(error),
                ..Default::default()
            };
            snapshot.view = Some(view);
            snapshot.sequence += 1;
            store.save_native(&snapshot)?;
        }
        let control = NativeControlLease {
            id: id.clone(),
            incarnation: snapshot.incarnation.clone(),
            generation: uuid::Uuid::new_v4().to_string(),
        };
        self.jobs.insert(
            id,
            Job {
                snapshot: snapshot.clone(),
                running_epoch: None,
                tasks,
                runtime,
                policy: launch.policy,
                policy_origin: Some((owner.clone(), launch.view.clone())),
                controller: Some(Controller {
                    owner,
                    view: launch.view,
                    lease: control.clone(),
                }),
                lease,
                context: launch.context,
                view_revision: None,
                historical: false,
                handoff: None,
                terminal_runtime: None,
                validation: None,
            },
        );
        Ok(WorkspaceReply::Native {
            snapshot: Box::new(safe_snapshot_projection(&snapshot)),
            control: Some(control),
        })
    }
    fn attach(
        &mut self,
        id: super::model::ConversationId,
        incarnation: String,
        view: String,
        owner: Owner,
        store: &Store,
    ) -> Result<WorkspaceReply, String> {
        validate_view(&view)?;
        if !self.jobs.contains_key(&id) {
            self.restore_historical(&id, store)?;
        }
        let Some(job) = self.jobs.get_mut(&id) else {
            return Self::inspect(&id, store, None, None);
        };
        Self::attach_job(job, id, incarnation, view, owner)
    }
    fn attach_running(
        &mut self,
        id: super::model::ConversationId,
        epoch: uuid::Uuid,
        view: String,
        owner: Owner,
    ) -> Result<WorkspaceReply, String> {
        validate_view(&view)?;
        let job = self
            .jobs
            .get_mut(&id)
            .filter(|job| job.active_epoch() == Some(epoch))
            .ok_or("No running native Agent matches this runtime epoch")?;
        let incarnation = job.snapshot.incarnation.clone();
        Self::attach_job(job, id, incarnation, view, owner)
    }
    fn attach_job(
        job: &mut Job,
        id: super::model::ConversationId,
        incarnation: String,
        view: String,
        owner: Owner,
    ) -> Result<WorkspaceReply, String> {
        if job.snapshot.incarnation != incarnation {
            return Err("Stale native runtime incarnation".into());
        }
        if let Some(controller) = &job.controller {
            if controller.owner == owner && controller.view == view {
                return Ok(WorkspaceReply::Native {
                    snapshot: Box::new(job.project()),
                    control: Some(controller.lease.clone()),
                });
            }
            if process_matches(controller.owner.0, &controller.owner.1) {
                return Err(
                    "Another live view controls this native execution; detach it first".into(),
                );
            }
        }
        let control = NativeControlLease {
            id,
            incarnation,
            generation: uuid::Uuid::new_v4().to_string(),
        };
        job.controller = Some(Controller {
            owner,
            view,
            lease: control.clone(),
        });
        Ok(WorkspaceReply::Native {
            snapshot: Box::new(job.project()),
            control: Some(control),
        })
    }
    fn restore_historical(
        &mut self,
        id: &super::model::ConversationId,
        store: &Store,
    ) -> Result<(), String> {
        let mut snapshot = store
            .native_snapshot(id)?
            .ok_or("Native history is unavailable")?;
        if store.has_pending_native_repair(id)? {
            return Err("The repair outcome is unconfirmed. Inspect the worktree and repair receipt before making further changes.".into());
        }
        // No time-based takeover: surviving descendants retain this same
        // open-file-description lease after a host crash.
        let lease=Arc::new(NativeSessionLease::acquire_task(&self.paths,id.clone()).map_err(|e|format!("The previous native process may still own this task: {e}. History remains readable."))?);
        snapshot.live = false;
        snapshot.preparing = false;
        snapshot.ownership_locked = false;
        snapshot.can_prompt = false;
        snapshot.can_resume = matches!(
            snapshot.task.status,
            TaskStatus::ReadyForReview | TaskStatus::Failed
        ) && snapshot.task.provider == AgentProvider::Codex
            && snapshot.native_home.is_some()
            && snapshot
                .view
                .as_ref()
                .is_some_and(|v| v.provider_thread_id.is_some());
        snapshot.can_continue_in_terminal = matches!(
            snapshot.task.status,
            TaskStatus::ReadyForReview | TaskStatus::Failed
        ) && snapshot
            .view
            .as_ref()
            .is_some_and(|v| v.provider_thread_id.is_some());
        snapshot.sequence += 1;
        if let Some(view) = &mut snapshot.view {
            view.pending_approvals.clear();
            view.history_loading = false;
        }
        let context = NativeLaunchContext {
            search_path: None,
            codex_home: snapshot.source_profile.clone(),
            claude_home: snapshot.source_profile.clone(),
            environment: vec![],
        };
        let mut tasks = TaskManager::new();
        tasks.project_hosted_task(snapshot.task.clone(), false)?;
        let mut runtime = AgentRuntimeManager::new();
        runtime.configure_host(context.clone(), lease.clone());
        store.save_native(&snapshot)?;
        self.jobs.insert(
            id.clone(),
            Job {
                snapshot,
                running_epoch: None,
                tasks,
                runtime,
                policy: NativePromptPolicy {
                    share_command_context: false,
                    redact_secrets: true,
                },
                policy_origin: None,
                controller: None,
                lease,
                context,
                view_revision: None,
                historical: true,
                handoff: None,
                terminal_runtime: None,
                validation: None,
            },
        );
        Ok(())
    }
    fn owned(&mut self, control: &NativeControlLease, owner: &Owner) -> Result<&mut Job, String> {
        let job = self
            .jobs
            .get_mut(&control.id)
            .ok_or("Native execution is historical; no live controller is available")?;
        if !job
            .controller
            .as_ref()
            .is_some_and(|c| c.owner == *owner && c.lease == *control)
        {
            return Err("Stale or foreign native control lease".into());
        }
        Ok(job)
    }
    fn owned_running(
        &mut self,
        control: &NativeControlLease,
        epoch: uuid::Uuid,
        owner: &Owner,
    ) -> Result<&mut Job, String> {
        let job = self.owned(control, owner)?;
        if job.active_epoch() != Some(epoch) {
            return Err("No running native Agent matches this runtime epoch".into());
        }
        Ok(job)
    }
    fn detach(
        &mut self,
        control: NativeControlLease,
        owner: &Owner,
    ) -> Result<WorkspaceReply, String> {
        self.owned(&control, owner)?.controller = None;
        Ok(WorkspaceReply::Ack)
    }
    fn control(
        &mut self,
        control: NativeControlLease,
        operation: String,
        action: NativeAction,
        owner: &Owner,
        store: &mut Store,
        mut project_row: impl FnMut(&mut super::WorkspaceRow),
    ) -> Result<WorkspaceReply, String> {
        let operation_id =
            uuid::Uuid::parse_str(&operation).map_err(|_| "Invalid native operation identity")?;
        if let NativeAction::ApplyReviewedRepair {
            source,
            expected_sequence,
            review_digest,
        } = &action
        {
            if operation != operation_id.to_string() {
                return Err("Repair requires the canonical native operation identity".into());
            }
            return self.apply_reviewed_repair(
                &control,
                owner,
                store,
                RepairApproval {
                    operation,
                    source,
                    expected_sequence: *expected_sequence,
                    review_digest,
                },
            );
        }
        if matches!(action, NativeAction::Validate { .. }) && operation != operation_id.to_string()
        {
            return Err("Validation requires the canonical native operation identity".into());
        }
        if matches!(action, NativeAction::Validate { .. })
            && self
                .jobs
                .values()
                .filter(|job| job.snapshot.ownership_locked)
                .count()
                >= 8
        {
            return Err(
                "The session host already owns eight active native/validation executions".into(),
            );
        }
        let launch_capacity = self
            .jobs
            .values()
            .filter(|job| job.snapshot.ownership_locked)
            .count()
            < 8;
        let paths = self.paths.clone();
        let job = self.owned(&control, owner)?;
        let before_sequence = job.snapshot.sequence;
        if store
            .native_repair_receipt(&control.id, &operation)?
            .is_some()
        {
            return Err("This native operation identity belongs to a reviewed repair.".into());
        }
        if !store.reserve_native_operation(
            &job.snapshot.id,
            &job.snapshot.incarnation,
            &operation,
        )? {
            return Self::inspect(&control.id.clone(), store, Some(job), Some(control));
        }
        job.snapshot.operations.push(operation);
        if job.snapshot.operations.len() > 128 {
            job.snapshot.operations.remove(0);
        }
        job.snapshot.sequence += 1;
        store.save_native(&job.snapshot)?;
        let task_id = job.snapshot.task.id;
        let result = match action {
            NativeAction::Cancel => {
                if let Some(validation) = &mut job.validation {
                    validation.cancelled = true;
                    if let Some(runtime) = &validation.runtime {
                        runtime.stop()
                    } else {
                        Ok(())
                    }
                } else {
                    job.runtime.cancel(task_id).map_err(|e| e.to_string())
                }
            }
            NativeAction::Approval { id, decision } => job
                .runtime
                .decide_approval(task_id, id, decision)
                .map_err(|e| e.to_string()),
            NativeAction::Prompt { text, policy, .. } => {
                job.snapshot.redact_secrets |= policy.redact_secrets;
                let result = job
                    .runtime
                    .prompt_native(&job.tasks, task_id, &text, policy)
                    .map_err(|e| e.to_string());
                if result.is_ok() {
                    job.policy = policy;
                    job.policy_origin = job
                        .controller
                        .as_ref()
                        .map(|c| (c.owner.clone(), c.view.clone()));
                }
                result
            }
            NativeAction::Finish => job
                .runtime
                .finish_codex(&job.tasks, task_id)
                .map_err(|e| e.to_string()),
            NativeAction::History { reset } => job
                .runtime
                .load_native_history(task_id, reset)
                .map_err(|e| e.to_string()),
            NativeAction::Policy { policy } => {
                // A passive observer's defaults cannot revoke a request that a
                // different window already authorized before detaching.
                let from_origin = job.controller.as_ref().is_some_and(|c| {
                    job.policy_origin.as_ref() == Some(&(c.owner.clone(), c.view.clone()))
                });
                if from_origin {
                    job.policy = policy;
                }
                // Privacy is monotonic for durable history. Never republish raw
                // in-memory source after another window enables redaction.
                job.snapshot.redact_secrets |= policy.redact_secrets;
                Ok(())
            }
            NativeAction::Resume { context, policy } => {
                if job.snapshot.saved_draft {
                    return Err("Start this saved draft through the task queue".into());
                }
                if !matches!(
                    job.snapshot.task.status,
                    TaskStatus::ReadyForReview | TaskStatus::Failed | TaskStatus::Created
                ) {
                    return Err("This task lifecycle cannot be resumed".into());
                }
                context.validate()?;
                let requested = if job.snapshot.task.provider == AgentProvider::Codex {
                    &context.codex_home
                } else {
                    &context.claude_home
                };
                if requested != &job.snapshot.source_profile {
                    return Err(
                        "Reopen the original provider profile before restoring this task".into(),
                    );
                }
                if job.snapshot.ownership_locked {
                    return Err("Stop the current native or terminal owner before restoring".into());
                }
                if !policy.share_command_context {
                    return Err("Enable command-context sharing before restoring".into());
                }
                let fresh = job.snapshot.task.status == TaskStatus::Created
                    && job.snapshot.task.runtime_kind == TaskRuntimeKind::Unassigned;
                let eva_draft = fresh && job.snapshot.task.eva_handoff.is_some();
                if eva_draft {
                    if !launch_capacity || job.snapshot.interrupted {
                        return Err("This Eva draft cannot start while the host is busy or a prior run is unresolved".into());
                    }
                    let current =
                        crate::agent_task::worktree::capture_task_review(&job.snapshot.task)?;
                    if job
                        .snapshot
                        .review_baseline
                        .as_ref()
                        .is_none_or(|previous| previous.fingerprint != current.fingerprint)
                    {
                        return Err("The saved worktree changed. Review its contents and prepare a new draft.".into());
                    }
                    // A host crash after explicit launch intent must recover
                    // as unknown, even if startup had not yet replied.
                    let mut admission = job.snapshot.clone();
                    admission.ownership_locked = true;
                    admission.preparing = true;
                    admission.sequence += 1;
                    store.save_native(&admission)?;
                    job.snapshot = admission;
                }
                let restore = if fresh {
                    None
                } else {
                    if job.snapshot.task.provider != AgentProvider::Codex {
                        return Err("Open this stopped provider conversation in Terminal to continue its exact ID".into());
                    }
                    let home =
                        job.snapshot.native_home.clone().ok_or(
                            "No exact native profile is recorded; history remains readable",
                        )?;
                    let view = job
                        .snapshot
                        .view
                        .clone()
                        .filter(|view| view.provider_thread_id.is_some())
                        .ok_or("No exact provider thread is recorded")?;
                    Some((home, view))
                };
                // Preflight is complete before touching the historical view.
                // A rejected restore must keep its original profile and thread.
                job.runtime
                    .configure_host(context.clone(), job.lease.clone());
                let previous_task = job.tasks.get(task_id).ok_or("Task is unavailable")?.clone();
                if let Some((home, view)) = restore {
                    job.runtime.restore_hosted_codex(task_id, home, view);
                    let mut task = previous_task.clone();
                    task.status = TaskStatus::ReadyForReview;
                    job.tasks.project_hosted_task(task, false)?;
                }
                let result = start_provider(
                    &mut job.runtime,
                    &mut job.tasks,
                    task_id,
                    job.snapshot.task.provider,
                    policy,
                );
                if result.is_ok() {
                    job.context = context;
                    job.policy = policy;
                    job.policy_origin = job
                        .controller
                        .as_ref()
                        .map(|c| (c.owner.clone(), c.view.clone()));
                    job.snapshot.redact_secrets |= policy.redact_secrets;
                    job.historical = false;
                    job.snapshot.interrupted = false;
                } else {
                    job.tasks.project_hosted_task(previous_task, false)?;
                    if eva_draft {
                        job.snapshot.ownership_locked = false;
                        job.snapshot.preparing = false;
                        job.snapshot.sequence += 1;
                        store.save_native(&job.snapshot)?;
                    }
                }
                result
            }
            NativeAction::LaunchDraft {
                expected_sequence,
                expected_queue_revision,
                context,
                policy,
            } => {
                admit_task_mutation(job, expected_sequence, before_sequence)?;
                if !job.snapshot.can_launch_authored_draft() {
                    return Err("This exact task is no longer a launchable saved draft".into());
                }
                if !launch_capacity {
                    return Err(
                        "The session host already owns eight active native executions".into(),
                    );
                }
                if !policy.share_command_context || !policy.redact_secrets {
                    return Err(
                        "Confirm sharing the saved draft before starting its native provider"
                            .into(),
                    );
                }
                context.validate()?;
                let source_profile = match job.snapshot.task.provider {
                    AgentProvider::Codex => &context.codex_home,
                    _ => &context.claude_home,
                };
                if source_profile != &job.snapshot.source_profile {
                    return Err(
                        "Open the original provider profile before starting this saved draft"
                            .into(),
                    );
                }
                let queue = store.queue_value()?;
                if queue.revision != expected_queue_revision {
                    return Err(
                        "The task queue changed before launch; refresh and review its readiness"
                            .into(),
                    );
                }
                let mut rows = store.complete_queue_catalog()?;
                rows.iter_mut().for_each(&mut project_row);
                let ready = queue
                    .project(&rows)
                    .into_iter()
                    .find(|row| row.id == job.snapshot.id)
                    .ok_or("Add this saved task to the queue before starting it")?;
                if ready.state != super::WorkspaceQueueState::Ready {
                    return Err(ready.reason.unwrap_or_else(|| ready.state.label().into()));
                }
                let task = job.tasks.get(task_id).ok_or("Saved task is unavailable")?;
                let current = crate::agent_task::worktree::capture_task_review(task)?;
                if job
                    .snapshot
                    .review_baseline
                    .as_ref()
                    .is_none_or(|baseline| baseline.fingerprint != current.fingerprint)
                {
                    return Err("The saved draft worktree changed. Restore its inspected contents or prepare a new draft.".into());
                }
                let mut admission = job.snapshot.clone();
                admission.saved_draft = false;
                admission.preparing = true;
                admission.ownership_locked = true;
                // A lost host after this write records an interrupted outcome,
                // never a draft that can release the provider a second time.
                store.save_native(&admission)?;
                job.snapshot = admission;
                job.runtime
                    .configure_host(context.clone(), job.lease.clone());
                job.context = context;
                job.policy = policy;
                job.policy_origin = job
                    .controller
                    .as_ref()
                    .map(|c| (c.owner.clone(), c.view.clone()));
                job.historical = false;
                if let Err(error) = start_provider(
                    &mut job.runtime,
                    &mut job.tasks,
                    task_id,
                    job.snapshot.task.provider,
                    policy,
                ) {
                    let mut task = job
                        .tasks
                        .get(task_id)
                        .ok_or("Saved task is unavailable")?
                        .clone();
                    task.status = TaskStatus::Failed;
                    task.status_detail = Some(error);
                    job.tasks.project_hosted_task(task, false)?;
                    job.snapshot.preparing = false;
                    job.snapshot.ownership_locked = false;
                }
                Ok(())
            }
            NativeAction::Handoff { context } => {
                if !matches!(
                    job.snapshot.task.status,
                    TaskStatus::ReadyForReview | TaskStatus::Failed
                ) {
                    return Err("This task lifecycle cannot hand off to a provider CLI".into());
                }
                context.validate()?;
                let requested = if job.snapshot.task.provider == AgentProvider::Codex {
                    &context.codex_home
                } else {
                    &context.claude_home
                };
                if requested != &job.snapshot.source_profile {
                    return Err("Use the original provider profile for exact CLI handoff".into());
                }
                job.context = context;
                if job.snapshot.ownership_locked || job.handoff.is_some() {
                    return Err("Stop or Finish the native execution before handing its exact conversation to Terminal".into());
                }
                if job
                    .snapshot
                    .view
                    .as_ref()
                    .and_then(|v| v.provider_thread_id.as_ref())
                    .is_none()
                {
                    return Err("No exact provider conversation was recorded; native history remains readable".into());
                }
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                let snapshot = job.snapshot.clone();
                let context = job.context.clone();
                let lease = job.lease.clone();
                let paths = paths.clone();
                std::thread::Builder::new()
                    .name("jterm-native-cli-handoff".into())
                    .spawn(move || {
                        let _ = tx.send(super::native_handoff::prepare(
                            snapshot, context, lease, paths,
                        ));
                    })
                    .map_err(|e| e.to_string())?;
                job.handoff = Some(rx);
                job.snapshot.handoff_pending = true;
                job.snapshot.ownership_locked = true;
                Ok(())
            }
            NativeAction::Validate { expected_sequence } => {
                if job.snapshot.validation_evidence_redacted
                    && !original_validation_evidence(
                        job.tasks.get(task_id).ok_or("Task is unavailable")?,
                    )
                {
                    return Err("Provide the original validation recipe again; redacted evidence cannot be executed".into());
                }
                if expected_sequence != before_sequence {
                    return Err(
                        "Task changed before validation admission; refresh it before trying again"
                            .into(),
                    );
                }
                if job.snapshot.ownership_locked || job.validation.is_some() {
                    return Err("Finish the native/CLI execution before running validation".into());
                }
                let attempt = job
                    .tasks
                    .next_validation_attempt(task_id)
                    .map_err(|e| e.to_string())?;
                // Only raw evidence still held by the authoritative runtime may
                // become an executable recipe; persisted redacted evidence is
                // deliberately ineligible after host restart.
                let task = job.tasks.get(task_id).ok_or("Task is unavailable")?.clone();
                let run_id = format!("validation-{}", uuid::Uuid::new_v4());
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                std::thread::Builder::new()
                    .name("jterm-validation-prepare".into())
                    .spawn(move || {
                        let _ = tx.send(super::native_validation::prepare(&task));
                    })
                    .map_err(|e| e.to_string())?;
                // Preparation cannot execute the command. Bind only after the
                // worker exists so thread creation failure cannot leave a task
                // permanently recorded as validating.
                job.tasks
                    .bind_validation_session(task_id, run_id.clone())
                    .map_err(|e| e.to_string())?;
                job.validation = Some(ValidationExecution {
                    operation_id,
                    attempt,
                    preparing: Some(rx),
                    runtime: None,
                    shell_journal: None,
                    tool_probe: None,
                    analysis: None,
                    cancelled: false,
                    last_output_sequence: None,
                    finishing: None,
                    finished: None,
                    exit_code: None,
                });
                job.snapshot.validation = Some(HostedValidationSnapshot {
                    run_id,
                    preparing: true,
                    terminal: None,
                    output: String::new(),
                    output_truncated: false,
                    evidence: None,
                    shell_validation: None,
                });
                job.snapshot.ownership_locked = true;
                Ok(())
            }
            NativeAction::AcceptReviewedAt {
                expected_sequence,
                fingerprint,
            } => {
                admit_task_mutation(job, expected_sequence, before_sequence)?;
                let task = job.tasks.get(task_id).ok_or("Task is unavailable")?;
                let current = crate::agent_task::worktree::capture_task_review(task)?;
                if current.fingerprint != fingerprint {
                    return Err("Worktree changed after inspection. Inspect the current diff before accepting.".into());
                }
                job.tasks
                    .complete_after_manual_review(task_id)
                    .map_err(|error| error.to_string())
            }
            NativeAction::ApplyReviewedRepair { .. } => {
                unreachable!("repair has a separate durable receipt")
            }
            NativeAction::MutateTask {
                expected_sequence,
                mutation,
            } => {
                if mutation == NativeTaskMutation::AcceptReviewed
                    && job.snapshot.validation_evidence_redacted
                {
                    return Err("Original validation evidence was redacted; provide its original recipe before accepting this task".into());
                }
                admit_task_mutation(job, expected_sequence, before_sequence)?;
                match mutation {
                    NativeTaskMutation::Complete => {
                        let task = job.tasks.get(task_id).ok_or("Task is unavailable")?;
                        let current = crate::agent_task::worktree::capture_task_review(task)?;
                        let valid = job.snapshot.validation.as_ref().and_then(|value| value.evidence.as_ref())
                            .is_some_and(|evidence| evidence.unchanged_after_run && evidence.fingerprint == current.fingerprint
                                && evidence.command == task.validation_command().unwrap_or("")
                                && evidence.shell == task.validation_shell().unwrap_or(""));
                        if !valid {
                            let detail = "Validation evidence is stale or unbound to the current worktree. Run validation again before accepting.";
                            job.tasks.invalidate_validation_evidence(task_id, detail.into()).map_err(|error| error.to_string())?;
                            refresh(job, AgentRuntimePollReport::default(), store)?;
                            return Err(detail.into());
                        }
                        job.tasks.complete_after_validation(task_id)
                    }
                    NativeTaskMutation::AcceptReviewed => {
                        job.tasks.complete_after_manual_review(task_id)
                    }
                    NativeTaskMutation::Archive => job.tasks.archive(task_id),
                    NativeTaskMutation::Restore => job.tasks.restore(task_id),
                }
                .map_err(|e| e.to_string())
            }
            NativeAction::UpdateTask { .. } => Err(
                "Hosted task lifecycle is authoritative in the host; use a controlled task action"
                    .into(),
            ),
        };
        result?;
        refresh(job, AgentRuntimePollReport::default(), store)?;
        // Consent/privacy changes must persist even when no runtime projection changed.
        store.save_native(&job.snapshot)?;
        Self::inspect(&control.id.clone(), store, Some(job), Some(control))
    }

    fn apply_reviewed_repair(
        &mut self,
        control: &NativeControlLease,
        owner: &Owner,
        store: &Store,
        approval: RepairApproval<'_>,
    ) -> Result<WorkspaceReply, String> {
        let RepairApproval {
            operation,
            source,
            expected_sequence,
            review_digest,
        } = approval;
        let job = self.owned(control, owner)?;
        if let Some(receipt) = store.native_repair_receipt(&control.id, &operation)? {
            if receipt.evidence.source != *source
                || receipt.evidence.target_sequence != expected_sequence
                || receipt.digest != review_digest
            {
                return Err(
                    "Repair operation identity was used for different reviewed evidence.".into(),
                );
            }
            return Ok(WorkspaceReply::NativeRepairReceipt {
                receipt: Some(Box::new(receipt)),
            });
        }
        if store.has_native_operation(&control.id, &operation)? {
            return Err("This repair operation identity belongs to another native action.".into());
        }
        if !valid_repair_digest(review_digest) {
            return Err("Invalid repair review digest.".into());
        }
        admit_task_mutation(job, expected_sequence, job.snapshot.sequence)?;
        let source = store
            .native_snapshot(source)?
            .ok_or("The repair task is unavailable.")?;
        let repair = super::native_repair::prepare(&job.snapshot, &source)?;
        if repair.review.digest != review_digest {
            return Err(
                "Repair evidence changed after review. Inspect both worktrees again.".into(),
            );
        }
        let mut receipt = super::NativeRepairReceipt {
            operation,
            evidence: repair.review.evidence,
            digest: repair.review.digest,
            applied: false,
            resolved_unapplied: false,
            resolution_digest: None,
        };
        let mut admission = job.snapshot.clone();
        admission.sequence += 1;
        admission.ownership_locked = true;
        admission.interrupted = true;
        admission.can_start_validation = false;
        admission.can_resume = false;
        admission.can_continue_in_terminal = false;
        admission.task.status_detail = Some("Repair outcome is unconfirmed. Inspect the worktree and repair receipt before making further changes.".into());
        // The receipt and the protected task state commit together before any
        // Git write. A retry must never run the write a second time.
        store.save_native_repair(&admission, &receipt)?;
        job.snapshot = admission;
        let finished = (|| {
            let mut task = job
                .tasks
                .get(job.snapshot.task.id)
                .ok_or("Repair target task is unavailable.")?
                .clone();
            crate::agent_task::worktree::apply_repair_worktree(
                &task,
                &source.task,
                &repair.target,
                &repair.source,
                job.lease.as_fd(),
            )?;
            mark_repair_applied(&mut task);
            job.tasks.project_hosted_task(task.clone(), false)?;
            let mut snapshot = job.snapshot.clone();
            snapshot.task = safe_task_projection(&task, projection_policy(job));
            snapshot.sequence += 1;
            snapshot.interrupted = false;
            snapshot.ownership_locked = false;
            snapshot.can_start_validation = validation_available(job, false);
            receipt.applied = true;
            store.save_native_repair(&snapshot, &receipt)?;
            job.snapshot = snapshot;
            Ok::<(), String>(())
        })();
        if let Err(error) = finished {
            // Keep the durable pending evidence and protected task. A failed
            // Git command or acknowledgement is not proof of no disk writes.
            self.jobs.remove(&control.id);
            return Err(format!(
                "Repair outcome is unconfirmed. No operation was repeated. {error}"
            ));
        }
        Ok(WorkspaceReply::NativeRepairReceipt {
            receipt: Some(Box::new(receipt)),
        })
    }

    fn resolve_native_repair(
        &self,
        target: &super::ConversationId,
        operation: &str,
        review_digest: &str,
        owner: &Owner,
        store: &Store,
    ) -> Result<WorkspaceReply, String> {
        if uuid::Uuid::parse_str(operation).is_err() || !valid_repair_digest(review_digest) {
            return Err("Invalid repair resolution identity.".into());
        }
        let mut receipt = store
            .native_repair_receipt(target, operation)?
            .ok_or("No repair exists for this operation.")?;
        if !receipt.is_pending() {
            if receipt.resolution_digest.as_deref() != Some(review_digest) {
                return Err("The repair already has a final receipt.".into());
            }
            return Ok(WorkspaceReply::NativeRepairReceipt {
                receipt: Some(Box::new(receipt)),
            });
        }
        let _lease =
            NativeSessionLease::acquire_task(&self.paths, target.clone()).map_err(|error| {
                format!("The previous repair or native process may still own this task: {error}")
            })?;
        let mut snapshot = store
            .native_snapshot(target)?
            .ok_or("The protected task is unavailable.")?;
        let review = super::native_repair::prepare_resolution(&snapshot, receipt.clone(), owner)?;
        if review.digest != review_digest {
            return Err("The repair resolution changed after review. Inspect it again.".into());
        }
        receipt.applied = review.outcome == super::NativeRepairResolutionOutcome::Applied;
        receipt.resolved_unapplied = !receipt.applied;
        receipt.resolution_digest = Some(review.digest);
        if receipt.applied {
            mark_repair_applied(&mut snapshot.task);
        } else {
            snapshot.task.status = TaskStatus::ReadyForReview;
            snapshot.task.status_detail =
                Some("The original failed validation is available for review.".into());
        }
        let mut tasks = TaskManager::new();
        tasks.project_hosted_task(snapshot.task.clone(), false)?;
        snapshot.can_start_validation = original_validation_evidence(&snapshot.task)
            && tasks.next_validation_attempt(snapshot.task.id).is_ok();
        snapshot.sequence += 1;
        snapshot.interrupted = false;
        snapshot.ownership_locked = false;
        store.save_native_repair(&snapshot, &receipt)?;
        Ok(WorkspaceReply::NativeRepairReceipt {
            receipt: Some(Box::new(receipt)),
        })
    }
    pub fn poll(
        &mut self,
        store: &mut Store,
        runtimes: &mut HashMap<super::model::ConversationId, super::host::RuntimeHandle>,
    ) {
        let mut ids = self.jobs.keys().cloned().collect::<Vec<_>>();
        ids.sort();
        if ids.is_empty() {
            return;
        }
        let index = self.next_poll % ids.len();
        self.next_poll = index + 1;
        let Some(job) = self.jobs.get_mut(&ids[index]) else {
            return;
        };
        if poll_validation(job, &self.paths, store, runtimes) {
            return;
        }
        if let Some(receiver) = &job.handoff {
            match receiver.try_recv() {
                Ok(result) => {
                    job.handoff = None;
                    job.snapshot.handoff_pending = false;
                    let result = result.and_then(|prepared| {
                        store.upsert_runtime_row(&prepared.launch.row)?;
                        let runtime = super::host::spawn_runtime_with_native(
                            &self.paths,
                            &prepared.launch,
                            Some(prepared.options),
                        )?;
                        runtimes.insert(prepared.launch.row.id.clone(), runtime.clone());
                        job.terminal_runtime = Some(runtime);
                        job.snapshot.terminal = Some(prepared.session);
                        job.snapshot.can_continue_in_terminal = false;
                        let mut task = job
                            .tasks
                            .get(job.snapshot.task.id)
                            .ok_or("Task is unavailable")?
                            .clone();
                        task.status = TaskStatus::Working;
                        task.status_detail =
                            Some("Continuing the exact provider conversation in Terminal".into());
                        job.tasks.project_hosted_task(task.clone(), false)?;
                        job.snapshot.task = safe_task_projection(&task, projection_policy(job));
                        Ok(())
                    });
                    if let Err(error) = result {
                        job.snapshot.task.status_detail = Some(error.clone());
                        if let Some(view) = &mut job.snapshot.view {
                            view.last_error = Some(error);
                        }
                    }
                    job.snapshot.sequence += 1;
                    let _ = store.save_native(&job.snapshot);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    job.handoff = None;
                    job.snapshot.handoff_pending = false;
                    job.snapshot.sequence += 1;
                    let _ = store.save_native(&job.snapshot);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(terminal) = &job.terminal_runtime {
            let state = terminal.snapshot.lock().clone();
            if state.state.is_live() {
                return;
            }
            if !state.cleanup_verified {
                if !job.snapshot.interrupted {
                    job.snapshot.interrupted = true;
                    job.snapshot.can_prompt = false;
                    job.snapshot.can_resume = false;
                    job.snapshot.task.status_detail=Some("CLI cleanup is unconfirmed; ownership stays locked and no operation will be repeated".into());
                    job.snapshot.sequence += 1;
                    let _ = store.save_native(&job.snapshot);
                }
                return;
            }
            job.terminal_runtime = None;
            job.snapshot.terminal = None;
            job.snapshot.ownership_locked = false;
            let Some(mut task) = job.tasks.get(job.snapshot.task.id).cloned() else {
                return;
            };
            task.status = if state.exit_code == Some(0) {
                TaskStatus::ReadyForReview
            } else {
                TaskStatus::Failed
            };
            task.status_detail = Some(format!("Exact provider CLI exited: {}", state.detail));
            let _ = job.tasks.project_hosted_task(task, false);
        }
        let report = job.runtime.poll(&mut job.tasks, job.policy);
        let _ = refresh(job, report, store);
    }
}
fn inspect_eva_handoff_with_findings(
    store: &Store,
    binding: &crate::agent_task::EvaTaskBinding,
    prepared_goal: bool,
) -> Result<WorkspaceReply, String> {
    binding.validate().map_err(|error| error.to_string())?;
    let snapshot = store.native_snapshot_by_eva_operation(&binding.operation_id)?;
    let finding = snapshot
        .as_ref()
        .filter(|snapshot| snapshot.task.eva_handoff.as_ref() == Some(binding))
        .and_then(|snapshot| store.native_validation_analysis(&snapshot.id).ok()?.finding);
    Ok(if prepared_goal {
        eva_handoff_with_prepared_goal(snapshot, binding, finding)
    } else {
        eva_handoff_evidence(snapshot, binding, true, finding)
    })
}

fn eva_handoff_evidence(
    snapshot: Option<NativeSnapshot>,
    binding: &crate::agent_task::EvaTaskBinding,
    include_shell: bool,
    validation_finding: Option<super::WorkspaceValidationFinding>,
) -> WorkspaceReply {
    let evidence = snapshot
        .filter(|snapshot| snapshot.task.eva_handoff.as_ref() == Some(binding))
        .map(|mut snapshot| {
            let shell_validation =
                if include_shell && !snapshot.interrupted && !snapshot.ownership_locked {
                    let task_validation = &snapshot.task.validation;
                    snapshot.validation.as_mut().and_then(|run| {
                        run.shell_validation.take().filter(|receipt| {
                            receipt.origin_operation_id == binding.operation_id
                                && receipt.validation_attempt == task_validation.attempt
                                && receipt.run_id == run.run_id
                                && task_validation.terminal_session_id.as_deref()
                                    == Some(receipt.run_id.as_str())
                                && task_validation.exit_code == Some(receipt.exit_code)
                                && ((receipt.exit_code == 0
                                    && task_validation.status == TaskValidationStatus::Passed)
                                    || (receipt.exit_code != 0
                                        && task_validation.status == TaskValidationStatus::Failed))
                        })
                    })
                } else {
                    None
                };
            let validation_finding = validation_finding.filter(|finding| {
                shell_validation
                    .as_ref()
                    .is_some_and(|receipt| finding.matches(receipt))
            });
            EvaHandoffEvidence {
                workspace_id: snapshot.id,
                task_id: snapshot.task.id,
                incarnation: snapshot.incarnation,
                sequence: snapshot.sequence,
                status: (!snapshot.interrupted).then_some(snapshot.task.status),
                validation: (!snapshot.interrupted).then_some(
                    if snapshot.validation_evidence_redacted {
                        TaskValidationStatus::Inconclusive
                    } else {
                        snapshot.task.validation.status
                    },
                ),
                shell_validation,
                validation_finding,
                saved_goal_digest: None,
            }
        });
    WorkspaceReply::EvaHandoff { evidence }
}

/// Derive the digest from the very same owned persisted snapshot as the status
/// tuple. Do not consult live prompts, a caller-supplied goal, or display text.
fn eva_handoff_with_prepared_goal(
    snapshot: Option<NativeSnapshot>,
    binding: &crate::agent_task::EvaTaskBinding,
    finding: Option<super::WorkspaceValidationFinding>,
) -> WorkspaceReply {
    use sha2::{Digest, Sha256};
    let digest = snapshot
        .as_ref()
        .filter(|snapshot| snapshot.task.eva_handoff.as_ref() == Some(binding))
        .and_then(|snapshot| snapshot.task.brief.as_ref())
        .filter(|brief| brief.validate().is_ok())
        .map(|brief| format!("sha256:{:x}", Sha256::digest(brief.goal.as_bytes())));
    let mut reply = eva_handoff_evidence(snapshot, binding, true, finding);
    if let WorkspaceReply::EvaHandoff {
        evidence: Some(evidence),
    } = &mut reply
    {
        evidence.saved_goal_digest = digest;
    }
    reply
}

fn initial_snapshot(
    id: super::ConversationId,
    namespace: String,
    task: &crate::agent_task::AgentTask,
    source_profile: std::path::PathBuf,
    policy: NativePromptPolicy,
    review_baseline: Option<crate::agent_task::worktree::WorktreeReviewSnapshot>,
    saved_draft: bool,
) -> NativeSnapshot {
    let projected = safe_task_projection(task, policy);
    NativeSnapshot {
        saved_draft,
        id,
        namespace,
        incarnation: uuid::Uuid::new_v4().to_string(),
        runtime_epoch: None,
        native_progress: None,
        pending_repair_operation: None,
        sequence: 1,
        validation_evidence_redacted: task.validation_command() != projected.validation_command(),
        task: projected,
        redact_secrets: policy.redact_secrets,
        view: None,
        preparing: !saved_draft,
        live: false,
        ownership_locked: !saved_draft,
        interrupted: false,
        can_prompt: false,
        can_resume: false,
        can_start_validation: false,
        manual_review: task.requires_manual_review(),
        can_continue_in_terminal: false,
        exit: None,
        events: vec![],
        native_home: None,
        provider_home: source_profile.clone(),
        source_profile,
        handoff_pending: false,
        terminal: None,
        validation: None,
        review_baseline,
        operations: vec![],
    }
}

fn admit_task_mutation(job: &Job, expected: u64, current: u64) -> Result<(), String> {
    if expected != current {
        return Err("Task changed before this action; refresh it before trying again".into());
    }
    if job.snapshot.ownership_locked || job.validation.is_some() {
        return Err(
            "Stop native/CLI work and finish validation before changing the task lifecycle".into(),
        );
    }
    Ok(())
}

fn valid_repair_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn mark_repair_applied(task: &mut crate::agent_task::AgentTask) {
    task.status = TaskStatus::ReadyForReview;
    task.validation.status = TaskValidationStatus::Inconclusive;
    task.validation.status_detail =
        Some("The worktree changed after this attempt. Run validation again.".into());
    task.status_detail =
        Some("Reviewed repair applied. Run fresh validation before accepting the task.".into());
}

fn projection_policy(job: &Job) -> NativePromptPolicy {
    NativePromptPolicy {
        redact_secrets: job.snapshot.redact_secrets || job.policy.redact_secrets,
        ..job.policy
    }
}
fn validation_available(job: &Job, locked: bool) -> bool {
    !locked
        && job
            .tasks
            .next_validation_attempt(job.snapshot.task.id)
            .is_ok()
        && job
            .tasks
            .get(job.snapshot.task.id)
            .is_some_and(original_validation_evidence)
}
fn refresh(job: &mut Job, report: AgentRuntimePollReport, store: &Store) -> Result<(), String> {
    let id = job.snapshot.task.id;
    if job.historical {
        let locked =
            job.handoff.is_some() || job.terminal_runtime.is_some() || job.validation.is_some();
        let can_resume = !locked
            && matches!(
                job.snapshot.task.status,
                TaskStatus::ReadyForReview | TaskStatus::Failed
            )
            && job.snapshot.task.provider == AgentProvider::Codex
            && job.snapshot.native_home.is_some()
            && job
                .snapshot
                .view
                .as_ref()
                .is_some_and(|view| view.provider_thread_id.is_some());
        let can_continue = !locked
            && matches!(
                job.snapshot.task.status,
                TaskStatus::ReadyForReview | TaskStatus::Failed
            )
            && job
                .snapshot
                .view
                .as_ref()
                .is_some_and(|view| view.provider_thread_id.is_some());
        let raw = job.tasks.get(id).ok_or("Historical task is unavailable")?;
        let task = safe_task_projection(raw, projection_policy(job));
        let evidence_redacted = job.snapshot.validation_evidence_redacted
            || raw.validation_command() != task.validation_command();
        let can_validate = validation_available(job, locked);
        if job.snapshot.validation_evidence_redacted != evidence_redacted
            || job.snapshot.can_start_validation != can_validate
            || job.snapshot.ownership_locked != locked
            || job.snapshot.can_resume != can_resume
            || job.snapshot.can_continue_in_terminal != can_continue
            || job.snapshot.task != task
        {
            job.snapshot.sequence += 1;
            job.snapshot.validation_evidence_redacted = evidence_redacted;
            job.snapshot.task = task;
            job.snapshot.ownership_locked = locked;
            job.snapshot.can_resume = can_resume;
            job.snapshot.can_start_validation = can_validate;
            job.snapshot.can_continue_in_terminal = can_continue;
            job.snapshot.redact_secrets |= job.policy.redact_secrets;
            store.save_native(&job.snapshot)?;
        }
        return Ok(());
    }
    let task = job
        .tasks
        .get(id)
        .ok_or("Native task reducer is unavailable")?
        .clone();
    let raw_validation = task.validation_command().map(str::to_string);
    let task = safe_task_projection(&task, projection_policy(job));
    job.snapshot.validation_evidence_redacted |=
        raw_validation.as_deref() != task.validation_command();
    job.snapshot.redact_secrets |= job.policy.redact_secrets;
    let revision = job.runtime.snapshot_revision(id);
    let preparing = job.runtime.has_preparing(id);
    let live = job.runtime.has_running(id);
    if live && !job.snapshot.live {
        job.running_epoch = Some(uuid::Uuid::new_v4());
    } else if !live {
        job.running_epoch = None;
    }
    let mut locked = job.runtime.has_any_activity()
        || job.handoff.is_some()
        || job.terminal_runtime.is_some()
        || job.validation.is_some();
    let exit = job.runtime.exit_report(id).cloned();
    if exit.as_ref().is_some_and(|exit| {
        exit.process.spawned && !(exit.process.reaped && exit.process.containment_verified_empty)
    }) {
        locked = true;
    }
    let can_prompt = job.validation.is_none() && job.runtime.can_prompt_native(id);
    let can_resume = !locked
        && ((matches!(task.status, TaskStatus::ReadyForReview | TaskStatus::Failed)
            && job.runtime.can_resume_codex(id))
            || (!locked
                && task.status == TaskStatus::Created
                && task.runtime_kind == TaskRuntimeKind::Unassigned));
    let home = job.runtime.native_home(id).map(|p| p.to_path_buf());
    let can_validate = validation_available(job, locked);
    let manual_review = job
        .tasks
        .get(id)
        .is_some_and(|task| task.requires_manual_review());
    let changed = job.snapshot.manual_review != manual_review
        || job.snapshot.can_start_validation != can_validate
        || job.snapshot.task != task
        || job.view_revision != revision
        || job.snapshot.preparing != preparing
        || job.snapshot.live != live
        || job.snapshot.ownership_locked != locked
        || job.snapshot.can_prompt != can_prompt
        || job.snapshot.can_resume != can_resume
        || job.snapshot.native_home != home
        || report.made_progress();
    if !changed {
        return Ok(());
    }
    job.snapshot.sequence += 1;
    let can_continue = !locked
        && job
            .snapshot
            .view
            .as_ref()
            .is_some_and(|v| v.provider_thread_id.is_some())
        && matches!(task.status, TaskStatus::Failed | TaskStatus::ReadyForReview);
    job.snapshot.task = task;
    job.snapshot.preparing = preparing;
    job.snapshot.live = live;
    job.snapshot.ownership_locked = locked;
    job.snapshot.can_prompt = can_prompt;
    job.snapshot.can_resume = can_resume;
    job.snapshot.can_start_validation = can_validate;
    job.snapshot.manual_review = manual_review;
    job.snapshot.exit = exit;
    job.snapshot.can_continue_in_terminal = can_continue;
    job.snapshot.native_home = home;
    if let Some(home) = &job.snapshot.native_home {
        job.snapshot.provider_home = home.clone();
    }
    if job.view_revision != revision {
        job.snapshot.view = job.runtime.snapshot(id).map(super::native_view::bounded);
        job.view_revision = revision;
    }
    if report.made_progress() {
        if job.snapshot.view.is_none() {
            if let Some(issue) = report.issues.last() {
                let view = crate::agent_task::CodexAppServerViewSnapshot {
                    phase: crate::agent_task::CodexAppServerPhase::Failed,
                    last_error: Some(issue.detail.clone()),
                    ..Default::default()
                };
                job.snapshot.view = Some(view);
            }
        }
        job.snapshot.events.push(NativeReportEvent {
            sequence: job.snapshot.sequence,
            report,
        });
        if job.snapshot.events.len() > 16 {
            job.snapshot.events.remove(0);
        }
    }
    store.save_native(&job.snapshot)
}
fn start_provider(
    runtime: &mut AgentRuntimeManager,
    tasks: &mut TaskManager,
    id: crate::agent_task::TaskId,
    provider: AgentProvider,
    policy: NativePromptPolicy,
) -> Result<(), String> {
    match provider {
        AgentProvider::Codex => runtime.start_codex(tasks, id, policy),
        AgentProvider::Claude => runtime.start_claude(tasks, id, policy),
        AgentProvider::Kimi => runtime.start_kimi(tasks, id, policy),
        _ => return Err("This provider has no structured native backend".into()),
    }
    .map_err(|e| e.to_string())
}
fn validate_view(view: &str) -> Result<(), String> {
    if view.is_empty() || view.len() > 128 || view.chars().any(char::is_control) {
        Err("Invalid native view identity".into())
    } else {
        Ok(())
    }
}
fn same_task_identity(a: &crate::agent_task::AgentTask, b: &crate::agent_task::AgentTask) -> bool {
    a.id == b.id
        && a.provider == b.provider
        && a.repo_root == b.repo_root
        && a.worktree_path == b.worktree_path
        && a.branch == b.branch
        && a.base_commit == b.base_commit
        && a.created_at_ms == b.created_at_ms
        && a.eva_handoff == b.eva_handoff
}

/// Return true while validation owns the task, independently from any view.
fn poll_validation(
    job: &mut Job,
    paths: &Paths,
    store: &Store,
    runtimes: &mut HashMap<super::model::ConversationId, super::host::RuntimeHandle>,
) -> bool {
    let Some(mut validation) = job.validation.take() else {
        return false;
    };
    if let Some(finished) = validation.finished.take() {
        return publish_finished_validation(job, store, validation, finished);
    }
    let task_id = job.snapshot.task.id;
    let Some(mut snapshot) = job.snapshot.validation.clone() else {
        job.validation = Some(validation);
        return true;
    };
    let mut completed = false;
    let mut changed = false;
    if let Some(receiver) = &validation.preparing {
        match receiver.try_recv() {
            Ok(result) => {
                validation.preparing = None;
                snapshot.preparing = false;
                changed = true;
                let result = if validation.cancelled {
                    Err("Validation cancelled before command startup".into())
                } else {
                    result
                };
                match result.and_then(|mut prepared| {
                    let durable = store.native_snapshot(&job.snapshot.id)?;
                    if !durable.is_some_and(|admission| {
                        admission.incarnation == job.snapshot.incarnation
                            && admission.ownership_locked
                            && admission.task.id == task_id
                            && admission.task.validation.status == TaskValidationStatus::Running
                            && admission.task.validation.attempt == validation.attempt
                            && admission.task.validation.terminal_session_id.as_deref()
                                == Some(snapshot.run_id.as_str())
                            && admission.operations.contains(&validation.operation_id.to_string())
                    }) {
                        return Err("Validation admission was not durably recorded; the command did not start".into());
                    }
                    if runtimes
                        .values()
                        .filter(|runtime| runtime.snapshot.lock().state.is_live())
                        .count()
                        >= 16
                    {
                        return Err("The session host already owns sixteen running PTYs".into());
                    }
                    if runtimes.len() >= 32 {
                        runtimes.retain(|_, runtime| runtime.snapshot.lock().state.is_live());
                    }
                    let cwd = prepared.prepared.cwd.clone();
                    snapshot.evidence = Some(prepared.evidence.clone());
                    let id = super::model::ConversationId(format!(
                        "jterm:validation:{}:{}",
                        task_id, snapshot.run_id
                    ));
                    let journal = prepared.shell_journal(
                        paths,
                        job.snapshot.task.eva_handoff.as_ref(),
                        &snapshot.run_id,
                        validation.operation_id,
                        validation.attempt,
                    )?;
                    validation.tool_probe = journal.as_ref().and_then(|_| {
                        super::validation_tools::Probe::prepare(
                            &prepared.evidence,
                            job.context.search_path.as_deref(),
                            prepared.report.take(),
                        )
                    });
                    let runtime = super::native_validation::spawn(
                        paths,
                        id.clone(),
                        prepared,
                        job.lease.clone(),
                        job.context.search_path.as_deref(),
                        journal.as_ref(),
                    )?;
                    let epoch = runtime.snapshot.lock().epoch.clone();
                    snapshot.terminal = Some(OwnedTerminalDescriptor {
                        id: id.clone(),
                        epoch,
                        cwd,
                        label: format!("Validation · {}", job.snapshot.task.title),
                    });
                    runtimes.insert(id, runtime.clone());
                    validation.runtime = Some(runtime);
                    validation.shell_journal = journal;
                    Ok(())
                }) {
                    Ok(()) => {}
                    Err(error) => {
                        snapshot.output = crate::review_input::safe_inline_display(&error, 4096);
                        job.tasks
                            .handle_terminal_session_exit(&snapshot.run_id, None);
                        completed = true;
                    }
                }
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                snapshot.preparing = false;
                snapshot.output =
                    "Validation preparation ended without an outcome; command was not repeated"
                        .into();
                job.tasks
                    .handle_terminal_session_exit(&snapshot.run_id, None);
                completed = true;
                changed = true;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
    if let Some(runtime) = &validation.runtime {
        let state = runtime.snapshot.lock().clone();
        if validation.last_output_sequence != Some(state.event_sequence) {
            let (output, truncated) =
                super::native_validation::output(runtime, job.snapshot.redact_secrets);
            validation.last_output_sequence = Some(state.event_sequence);
            if snapshot.output != output || snapshot.output_truncated != truncated {
                snapshot.output = output;
                snapshot.output_truncated = truncated;
                changed = true;
            }
        }
        if !state.state.is_live() {
            if state.cleanup_verified && validation.finishing.is_none() {
                let task = job.tasks.get(task_id).cloned();
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                if let Some(task) = task {
                    let captured = validation.tool_probe.take().and_then(|probe| {
                        probe.capture(
                            snapshot.evidence.as_ref()?,
                            job.context.search_path.as_deref(),
                            runtime,
                        )
                    });
                    let shell_journal = validation.shell_journal.take();
                    let supervised_exit = state.exit_code;
                    if std::thread::Builder::new()
                        .name("jterm-validation-evidence".into())
                        .spawn(move || {
                            let review = crate::agent_task::worktree::capture_task_review(&task);
                            let receipt = match shell_journal {
                                Some(journal) => journal.finish(supervised_exit),
                                None => Ok(None),
                            };
                            let tool_observation = captured.and_then(|capture| {
                                let exit = receipt.as_ref().ok()?.as_ref()?.exit_code;
                                capture.observe(exit)
                            });
                            let _ = tx.send((review, receipt, tool_observation));
                        })
                        .is_ok()
                    {
                        validation.finishing = Some(rx);
                        validation.exit_code = state.exit_code;
                    } else {
                        job.tasks
                            .handle_terminal_session_exit(&snapshot.run_id, None);
                        snapshot.output.push_str(
                            "\nValidation evidence could not be collected; result is unconfirmed.",
                        );
                        completed = true;
                    }
                } else {
                    job.tasks
                        .handle_terminal_session_exit(&snapshot.run_id, None);
                    completed = true;
                }
                changed = true;
            } else if !state.cleanup_verified && !job.snapshot.interrupted {
                job.snapshot.interrupted = true;
                job.snapshot.can_prompt = false;
                job.snapshot.can_resume = false;
                snapshot.output.push_str("\nValidation cleanup is unconfirmed; ownership remains locked and no command will be repeated.");
                changed = true;
            }
        }
    }
    if let Some(receiver) = &validation.finishing {
        match receiver.try_recv() {
            Ok((result, shell_receipt, tool_observation)) => {
                let unchanged = result
                    .as_ref()
                    .ok()
                    .zip(snapshot.evidence.as_ref())
                    .is_some_and(|(current, evidence)| current.fingerprint == evidence.fingerprint);
                if let Some(evidence) = &mut snapshot.evidence {
                    evidence.completed_at_ms = Some(super::model::now_ms());
                    evidence.unchanged_after_run = unchanged;
                    if !unchanged {
                        evidence.detail = Some(result.err().unwrap_or_else(|| "Worktree changed during validation; run it again on the reviewed changes".into()));
                    } else if let Err(error) = &shell_receipt {
                        evidence.detail = Some(error.clone());
                    }
                }
                let shell_verified = match shell_receipt {
                    Ok(Some(receipt)) => {
                        if unchanged && !validation.cancelled {
                            if let Some((key, observation)) = tool_observation {
                                let mut history = store
                                    .native_validation_analysis(&job.snapshot.id)
                                    .unwrap_or_default();
                                history.record(key, &receipt, observation);
                                validation.analysis = Some(history);
                            }
                            snapshot.shell_validation = Some(receipt);
                        }
                        !validation.cancelled
                    }
                    Ok(None) => true,
                    Err(_) => {
                        snapshot.output.push_str("\nThe Workspace shell receipt is unconfirmed; no passing result was recorded.");
                        false
                    }
                };
                job.tasks.handle_terminal_session_exit(
                    &snapshot.run_id,
                    if unchanged && shell_verified {
                        validation.exit_code
                    } else {
                        None
                    },
                );
                if !unchanged {
                    snapshot.output.push_str("\nValidation evidence is stale or unavailable; no passing result was recorded.");
                }
                completed = true;
                changed = true;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                job.tasks
                    .handle_terminal_session_exit(&snapshot.run_id, None);
                snapshot
                    .output
                    .push_str("\nValidation evidence worker stopped; result is unconfirmed.");
                completed = true;
                changed = true;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
    if completed {
        return publish_finished_validation(job, store, validation, snapshot);
    }
    job.validation = Some(validation);
    if changed {
        job.snapshot = validation_projection(job, snapshot, true);
        let _ = store.save_native(&job.snapshot);
    }
    true
}

fn publish_finished_validation(
    job: &mut Job,
    store: &Store,
    mut validation: ValidationExecution,
    snapshot: HostedValidationSnapshot,
) -> bool {
    let mut next = validation_projection(job, snapshot, false);
    if store
        .save_native_validation(&next, validation.analysis.as_ref())
        .is_err()
    {
        // Keep the original operation locked and retry persisting its existing
        // result. Neither the PTY nor its evidence worker may run again.
        validation.finished = next.validation.take();
        job.validation = Some(validation);
        return true;
    }
    job.snapshot = next;
    false
}

fn validation_projection(
    job: &Job,
    snapshot: HostedValidationSnapshot,
    locked: bool,
) -> NativeSnapshot {
    let mut next = job.snapshot.clone();
    next.validation = Some(snapshot);
    next.sequence += 1;
    if let Some(task) = job.tasks.get(next.task.id) {
        next.task = safe_task_projection(task, projection_policy(job));
    }
    next.ownership_locked = locked;
    next.can_prompt = false;
    next.can_resume = false;
    next.can_continue_in_terminal = false;
    next
}

fn original_validation_evidence(task: &crate::agent_task::AgentTask) -> bool {
    task.source_context.as_ref().is_some_and(|context| {
        context.command_exact
            && !context.command_truncated
            && context
                .command
                .as_ref()
                .is_some_and(|text| !text.is_empty())
    }) || task
        .brief
        .as_ref()
        .is_some_and(|brief| brief.validation.is_some())
}

#[cfg(test)]
fn reopen_fixture_store(paths: &Paths) -> Store {
    // A parallel test can fork just before our first Store drops. Its
    // inherited CLOEXEC descriptor can briefly keep the advisory lock
    // alive until that child execs. The directory is unique to this test;
    // wait only for this transient lock conflict, never another error.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match Store::open(paths) {
            Ok(store) => return store,
            Err(error)
                if error == "This session already has a live input owner"
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(error) => panic!("failed to reopen private fixture store: {error}"),
        }
    }
}

#[cfg(test)]
mod historical_projection_tests {
    use super::*;

    #[test]
    fn pending_repair_survives_host_restart_and_blocks_a_new_controller() {
        use std::os::unix::fs::DirBuilderExt;
        let root = std::env::temp_dir().join(format!("pending-repair-{}", uuid::Uuid::new_v4()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let paths = Paths::at(root.join("state")).unwrap();
        let mut tasks = TaskManager::new();
        let id = tasks
            .create(crate::agent_task::NewTask {
                title: "verify fixture".into(),
                provider: AgentProvider::Codex,
                repo_root: root.join("repo"),
                worktree_path: root.join("worktree"),
                branch: "fixture/verify".into(),
                base_commit: "a".repeat(40),
                source_context: None,
            })
            .unwrap();
        let task = tasks.get(id).unwrap();
        let target = super::super::model::task_id("fixture/repair", &id.to_string()).unwrap();
        let mut snapshot = initial_snapshot(
            target.clone(),
            "fixture/repair".into(),
            task,
            root.join("profile"),
            NativePromptPolicy {
                share_command_context: false,
                redact_secrets: true,
            },
            None,
            false,
        );
        snapshot.preparing = false;
        snapshot.interrupted = true;
        assert!(snapshot.ownership_locked);
        let receipt = super::super::NativeRepairReceipt {
            operation: uuid::Uuid::new_v4().to_string(),
            evidence: super::super::NativeRepairEvidence {
                target: target.clone(),
                source: super::super::model::task_id(
                    "fixture/repair",
                    &uuid::Uuid::new_v4().to_string(),
                )
                .unwrap(),
                target_sequence: snapshot.sequence,
                source_sequence: 9,
                target_incarnation: snapshot.incarnation.clone(),
                source_incarnation: uuid::Uuid::new_v4().to_string(),
                target_head: "a".repeat(40),
                repair_head: "b".repeat(40),
                target_fingerprint: "sha256:old".into(),
                source_fingerprint: "sha256:new".into(),
                target_validation_run_id: "failed".into(),
                source_validation_run_id: "passed".into(),
                target_validation_attempt: 2,
                source_validation_attempt: 1,
            },
            digest: "c".repeat(64),
            applied: false,
            resolved_unapplied: false,
            resolution_digest: None,
        };
        {
            let store = Store::open(&paths).unwrap();
            store.save_native_repair(&snapshot, &receipt).unwrap();
        }
        let db = rusqlite::Connection::open_with_flags(
            paths.state.join("workspace.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let version: u32 = db
            .query_row("SELECT version FROM schema_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 7);
        drop(db);
        let store = reopen_fixture_store(&paths);
        let db = rusqlite::Connection::open_with_flags(
            paths.state.join("workspace.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let version: u32 = db
            .query_row("SELECT version FROM schema_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 7);
        drop(db);
        assert_eq!(
            store
                .native_repair_receipt(&target, &receipt.operation)
                .unwrap(),
            Some(receipt.clone())
        );
        let recovered = store.native_snapshot(&target).unwrap().unwrap();
        assert_ne!(recovered.incarnation, snapshot.incarnation);
        assert!(recovered.interrupted && recovered.ownership_locked);
        let mut manager = NativeManager::new(paths.clone());
        let error = manager.restore_historical(&target, &store).unwrap_err();
        assert!(error.contains("repair outcome is unconfirmed"));
        assert!(manager.jobs.is_empty());
        let WorkspaceReply::Native { snapshot, .. } =
            NativeManager::inspect(&target, &store, None, None).unwrap()
        else {
            panic!("Expected the read-only pending task");
        };
        assert_eq!(
            snapshot.pending_repair_operation.as_deref(),
            Some(receipt.operation.as_str())
        );

        let mut recovered = recovered;
        recovered.ownership_locked = false;
        recovered.interrupted = false;
        recovered.sequence += 1;
        let mut resolved = receipt.clone();
        resolved.resolved_unapplied = true;
        resolved.resolution_digest = Some("d".repeat(64));
        let mut foreign = resolved.clone();
        foreign.evidence.source_sequence += 1;
        assert!(store.save_native_repair(&recovered, &foreign).is_err());
        assert!(
            store
                .native_snapshot(&target)
                .unwrap()
                .unwrap()
                .ownership_locked
        );
        store.save_native_repair(&recovered, &resolved).unwrap();
        assert!(!store.has_pending_native_repair(&target).unwrap());
        assert_eq!(
            store
                .native_repair_receipt(&target, &receipt.operation)
                .unwrap(),
            Some(resolved)
        );
        let db = rusqlite::Connection::open_with_flags(
            paths.state.join("workspace.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let version: u32 = db
            .query_row("SELECT version FROM schema_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 6);
        manager.restore_historical(&target, &store).unwrap();
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn historical_profile_survives_idle_polls_until_an_explicit_restore() {
        use std::os::unix::fs::DirBuilderExt;
        let root =
            std::env::temp_dir().join(format!("native-history-review-{}", uuid::Uuid::new_v4()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let paths = Paths::at(root.join("state")).unwrap();
        let mut store = Store::open(&paths).unwrap();
        let mut tasks = TaskManager::new();
        let task_id = tasks
            .create(crate::agent_task::NewTask {
                title: "historical fixture".into(),
                provider: AgentProvider::Codex,
                repo_root: root.join("repo"),
                worktree_path: root.join("worktree"),
                branch: "fixture/history".into(),
                base_commit: "a".repeat(40),
                source_context: None,
            })
            .unwrap();
        let mut task = tasks.get(task_id).unwrap().clone();
        task.status = TaskStatus::ReadyForReview;
        task.runtime_kind = TaskRuntimeKind::Native;
        let id = super::super::model::task_id("fixture/history", &task_id.to_string()).unwrap();
        let home = root.join("native-profile");
        let view = crate::agent_task::CodexAppServerViewSnapshot {
            phase: crate::agent_task::CodexAppServerPhase::Ended,
            provider_thread_id: Some(uuid::Uuid::new_v4().to_string()),
            ..Default::default()
        };
        let snapshot = NativeSnapshot {
            saved_draft: false,
            id: id.clone(),
            namespace: "fixture/history".into(),
            incarnation: uuid::Uuid::new_v4().to_string(),
            runtime_epoch: None,
            native_progress: None,
            pending_repair_operation: None,
            sequence: 1,
            task,
            view: Some(view),
            preparing: false,
            live: false,
            ownership_locked: false,
            interrupted: true,
            can_prompt: false,
            can_resume: false,
            can_start_validation: false,
            manual_review: false,
            can_continue_in_terminal: false,
            exit: None,
            events: vec![],
            native_home: Some(home.clone()),
            provider_home: home.clone(),
            source_profile: root.join("source-profile"),
            handoff_pending: false,
            terminal: None,
            operations: vec![],
            redact_secrets: true,
            validation_evidence_redacted: false,
            validation: None,
            review_baseline: None,
        };
        store.save_native(&snapshot).unwrap();
        let mut manager = NativeManager::new(paths);
        let owner = (
            std::process::id(),
            super::super::ownership::process_start(std::process::id()).unwrap(),
        );
        manager
            .attach(
                id.clone(),
                snapshot.incarnation,
                "history-view".into(),
                owner,
                &store,
            )
            .unwrap();
        let mut runtimes = HashMap::new();
        for _ in 0..10 {
            manager.poll(&mut store, &mut runtimes);
        }
        let loaded = store.native_snapshot(&id).unwrap().unwrap();
        assert_eq!(loaded.native_home, Some(home.clone()));
        assert!(loaded.can_resume);
        assert!(loaded.can_continue_in_terminal);
        assert!(!loaded.live);
        // Unsupported historical resume is rejected before changing runtime
        // mode; its exact transcript/profile must survive later idle polls.
        let job = manager.jobs.get_mut(&id).unwrap();
        let mut raw_task = job.tasks.get(task_id).unwrap().clone();
        raw_task.provider = AgentProvider::Claude;
        job.tasks = TaskManager::new();
        job.tasks
            .project_hosted_task(raw_task.clone(), false)
            .unwrap();
        job.snapshot.task = raw_task;
        store.save_native(&job.snapshot).unwrap();
        let controller = job.controller.as_ref().unwrap();
        let control = controller.lease.clone();
        let owner = controller.owner.clone();
        let context = job.context.clone();
        let policy = NativePromptPolicy {
            share_command_context: true,
            redact_secrets: true,
        };
        assert!(manager
            .control(
                control.clone(),
                uuid::Uuid::new_v4().to_string(),
                NativeAction::Resume {
                    context: context.clone(),
                    policy
                },
                &owner,
                &mut store,
                |_| {},
            )
            .is_err());
        for _ in 0..10 {
            manager.poll(&mut store, &mut runtimes);
        }
        let rejected = store.native_snapshot(&id).unwrap().unwrap();
        assert_eq!(rejected.native_home, Some(home));
        assert!(rejected.view.as_ref().unwrap().provider_thread_id.is_some());
        assert!(manager.jobs[&id].historical);
        for status in [TaskStatus::Completed, TaskStatus::Archived] {
            let job = manager.jobs.get_mut(&id).unwrap();
            job.snapshot.task.status = status;
            assert!(manager
                .control(
                    control.clone(),
                    uuid::Uuid::new_v4().to_string(),
                    NativeAction::Handoff {
                        context: context.clone()
                    },
                    &owner,
                    &mut store,
                    |_| {},
                )
                .is_err());
            assert!(manager.jobs[&id].handoff.is_none());
        }
        drop(manager);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod prepared_goal_evidence_tests {
    use super::*;
    use crate::agent_task::{EvaTaskBinding, NewTask, TaskBrief};
    use sha2::{Digest, Sha256};
    fn binding() -> EvaTaskBinding {
        EvaTaskBinding {
            operation_id: format!("op-{}", "a".repeat(32)),
            origin_host_id: "fixture-host".into(),
            project_id: Some("mission:fixture".into()),
            origin_revision: 7,
        }
    }
    fn snapshot(goal: &str) -> NativeSnapshot {
        let mut tasks = TaskManager::new();
        let id = tasks
            .create(NewTask {
                title: "private title must not escape".into(),
                provider: AgentProvider::Codex,
                repo_root: "/fixture/repo".into(),
                worktree_path: "/fixture/worktree".into(),
                branch: "fixture/goal".into(),
                base_commit: "a".repeat(40),
                source_context: None,
            })
            .unwrap();
        let mut task = tasks.get(id).unwrap().clone();
        task.brief = Some(TaskBrief::new(goal, None).unwrap());
        task.eva_handoff = Some(binding());
        initial_snapshot(
            super::super::model::task_id("fixture/goal", &id.to_string()).unwrap(),
            "fixture/goal".into(),
            &task,
            "/fixture/profile".into(),
            NativePromptPolicy {
                share_command_context: false,
                redact_secrets: true,
            },
            None,
            true,
        )
    }
    fn evidence(reply: WorkspaceReply) -> Option<EvaHandoffEvidence> {
        let WorkspaceReply::EvaHandoff { evidence } = reply else {
            panic!("wrong evidence reply");
        };
        evidence
    }
    #[test]
    fn prepared_goal_digest_binds_exact_saved_goal_and_complete_origin_without_text() {
        let original = snapshot("Plan role: testing\nPlan task: Verify 界");
        let first = evidence(eva_handoff_with_prepared_goal(
            Some(original.clone()),
            &binding(),
            None,
        ))
        .unwrap();
        assert_eq!(
            first.saved_goal_digest.as_deref(),
            Some(
                format!(
                    "sha256:{:x}",
                    Sha256::digest(original.task.brief.as_ref().unwrap().goal.as_bytes())
                )
                .as_str()
            )
        );
        let encoded = serde_json::to_string(&first).unwrap();
        assert!(!encoded.contains("Verify 界"));
        assert!(!encoded.contains("private title"));
        assert!(first.shell_validation.is_none() && first.validation_finding.is_none());
        let mut changed = original.clone();
        changed.task.brief = Some(TaskBrief::new("A different benign saved goal", None).unwrap());
        let second = evidence(eva_handoff_with_prepared_goal(
            Some(changed),
            &binding(),
            None,
        ))
        .unwrap();
        assert_ne!(first.saved_goal_digest, second.saved_goal_digest);
        assert_eq!(
            (first.task_id, first.incarnation, first.sequence),
            (second.task_id, second.incarnation, second.sequence)
        );
        let mut absent = original.clone();
        absent.task.brief = None;
        assert!(evidence(eva_handoff_with_prepared_goal(
            Some(absent),
            &binding(),
            None
        ))
        .unwrap()
        .saved_goal_digest
        .is_none());
        for variant in 0..4 {
            let mut wrong = binding();
            match variant {
                0 => wrong.operation_id = format!("op-{}", "b".repeat(32)),
                1 => wrong.origin_host_id = "other-host".into(),
                2 => wrong.project_id = Some("mission:other".into()),
                _ => wrong.origin_revision += 1,
            }
            assert!(evidence(eva_handoff_with_prepared_goal(
                Some(original.clone()),
                &wrong,
                None
            ))
            .is_none());
        }
    }
    #[test]
    fn prepared_goal_legacy_projection_keeps_exact_original_wire_bytes() {
        let snapshot = snapshot("This goal is not returned by legacy queries");
        let wire = [
            "{\"EvaHandoff\":{\"evidence\":{\"workspace_id\":".to_owned(),
            serde_json::to_string(&snapshot.id).unwrap(),
            ",\"task_id\":".into(),
            serde_json::to_string(&snapshot.task.id).unwrap(),
            ",\"incarnation\":".into(),
            serde_json::to_string(&snapshot.incarnation).unwrap(),
            ",\"sequence\":1,\"status\":".into(),
            serde_json::to_string(&snapshot.task.status).unwrap(),
            ",\"validation\":".into(),
            serde_json::to_string(&snapshot.task.validation.status).unwrap(),
            "}}}".into(),
        ]
        .concat();
        for include_shell in [false, true] {
            let legacy =
                eva_handoff_evidence(Some(snapshot.clone()), &binding(), include_shell, None);
            assert_eq!(serde_json::to_vec(&legacy).unwrap(), wire.as_bytes());
        }
    }
    #[test]
    fn prepared_goal_reply_digest_type_is_strict_and_old_payloads_still_decode() {
        let projected = evidence(eva_handoff_with_prepared_goal(
            Some(snapshot("Goal")),
            &binding(),
            None,
        ))
        .unwrap();
        let value = serde_json::to_value(&projected).unwrap();
        for digest in [
            "sha256:bad".to_owned(),
            "a".repeat(64),
            format!("sha256:{}", "A".repeat(64)),
            format!("sha256:{}", "a".repeat(65)),
        ] {
            let mut bad = value.clone();
            bad["saved_goal_digest"] = digest.into();
            assert!(serde_json::from_value::<EvaHandoffEvidence>(bad).is_err());
        }
        let mut old = value;
        old.as_object_mut().unwrap().remove("saved_goal_digest");
        assert!(serde_json::from_value::<EvaHandoffEvidence>(old)
            .unwrap()
            .saved_goal_digest
            .is_none());
        let encoded = serde_json::to_value(WorkspaceCommand::InspectEvaHandoffWithPreparedGoal {
            binding: binding(),
        })
        .unwrap();
        assert_eq!(encoded.as_object().unwrap().len(), 1);
        let decoded: WorkspaceCommand = serde_json::from_value(encoded).unwrap();
        assert!(matches!(
            decoded,
            WorkspaceCommand::InspectEvaHandoffWithPreparedGoal { .. }
        ));
    }
    #[test]
    fn prepared_goal_command_reads_the_reopened_authoritative_store_without_control() {
        use std::os::unix::fs::DirBuilderExt;
        let root =
            std::env::temp_dir().join(format!("prepared-goal-store-{}", uuid::Uuid::new_v4()));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&root)
            .unwrap();
        let paths = Paths::at(root.join("state")).unwrap();
        let saved = snapshot("The locally persisted alternate goal");
        {
            let store = Store::open(&paths).unwrap();
            store.save_native(&saved).unwrap();
        }
        let mut store = reopen_fixture_store(&paths);
        let mut manager = NativeManager::new(paths);
        let result = manager.handle(
            WorkspaceCommand::InspectEvaHandoffWithPreparedGoal { binding: binding() },
            (0, "read-only-fixture".into()),
            &mut store,
            |_| {},
        );
        let Disposition::Handled(result) = result else {
            panic!("new command was not routed");
        };
        let proof = evidence((*result).unwrap()).unwrap();
        assert_eq!(
            proof.saved_goal_digest,
            Some(format!(
                "sha256:{:x}",
                Sha256::digest(saved.task.brief.as_ref().unwrap().goal.as_bytes())
            ))
        );
        let legacy = manager.handle(
            WorkspaceCommand::InspectEvaHandoffWithValidationFindings { binding: binding() },
            (0, "read-only-fixture".into()),
            &mut store,
            |_| {},
        );
        let Disposition::Handled(legacy) = legacy else {
            panic!("legacy command was not routed");
        };
        assert!(evidence((*legacy).unwrap())
            .unwrap()
            .saved_goal_digest
            .is_none());
        let mut invalid = binding();
        invalid.operation_id = "invalid".into();
        let result = manager.handle(
            WorkspaceCommand::InspectEvaHandoffWithPreparedGoal { binding: invalid },
            (0, "read-only-fixture".into()),
            &mut store,
            |_| {},
        );
        let Disposition::Handled(result) = result else {
            panic!("invalid command was not routed");
        };
        assert!(result.is_err());
        assert!(!manager.has_work());
        drop(manager);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
