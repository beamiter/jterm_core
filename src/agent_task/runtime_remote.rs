//! A view of host-owned native executions. No provider is spawned here.
use super::*;
use crate::agent_task::{EvaTaskBinding, NewTask, TaskBrief};
use crate::agent_workspace::{self as ws, WorkspaceCommand as Command, WorkspaceReply as Reply};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

#[path = "runtime_remote/repair.rs"]
mod repair;
pub use repair::HostedRepairView;
use repair::{RepairPanel, RepairRequest};

const CATALOG_INSPECTIONS: usize = 8;
const PROGRESS_REFRESH: Duration = Duration::from_secs(5);
const PROGRESS_FRESHNESS: Duration = Duration::from_secs(10);

struct Cached {
    snapshot: ws::NativeSnapshot,
    view: Option<Arc<CodexAppServerViewSnapshot>>,
    control: Option<ws::NativeControlLease>,
    // Only a newly requested Inspect may clear an uncertain transport result.
    refresh_after: Option<u64>,
    view_revision: u64,
    observed_at: Instant,
}
impl Cached {
    fn unconfirm(&mut self, after: u64) -> bool {
        let already_unconfirmed = self.refresh_after.is_some();
        self.refresh_after = Some(self.refresh_after.map_or(after, |old| old.max(after)));
        if already_unconfirmed {
            return false;
        }
        self.control = None;
        self.snapshot.can_prompt = false;
        self.snapshot.can_resume = false;
        self.snapshot.can_start_validation = false;
        self.snapshot.can_continue_in_terminal = false;
        if let Some(view) = &mut self.view {
            let view = Arc::make_mut(view);
            view.pending_approvals.clear();
            view.last_error = Some("Host runtime state is unconfirmed. Refresh before acting. No operation was repeated.".into());
            self.snapshot.view = Some(view.clone());
        }
        // This is a local view revision, never a host CAS sequence.
        self.view_revision = self.view_revision.wrapping_add(1);
        true
    }
    fn accepts_refresh(&self, request_id: u64, pending: &Pending) -> bool {
        self.refresh_after
            .is_none_or(|after| request_id > after && matches!(pending, Pending::Inspect(_)))
    }
}
enum Pending {
    Catalog,
    Inspect(TaskId),
    SaveEvaDraft(TaskId, EvaTaskBinding),
    Start(TaskId),
    Attach(TaskId, Option<ws::NativeAction>),
    Action(TaskId, Option<String>),
    Policy {
        id: TaskId,
        action: Option<ws::NativeAction>,
        baseline: Box<ws::NativeSnapshot>,
        policy: NativePromptPolicy,
    },
    Repair(Box<RepairRequest>),
    Detach,
}
pub(super) struct NativeRemote {
    client: Option<ws::WorkspaceClient>,
    namespace: String,
    view: String,
    cached: HashMap<TaskId, Cached>,
    versions: HashMap<TaskId, (ws::ConversationId, String, u64)>,
    selected: Option<TaskId>,
    repair_selection: u64,
    repair_panels: HashMap<TaskId, RepairPanel>,
    validation_requests: HashMap<TaskId, Option<String>>,
    owned_launches: Vec<(TaskId, ws::OwnedTerminalDescriptor)>,
    pending: HashMap<u64, Pending>,
    inspections: HashSet<TaskId>,
    last_catalog: Instant,
    cursor: Option<ws::ConversationId>,
    catalog_pending: bool,
    catalog_dirty: bool,
    retry_after: Instant,
    last_policy: Option<NativePromptPolicy>,
    attach_blocked: HashSet<TaskId>,
    pub(super) prompt_outcomes: Vec<NativePromptOutcome>,
    pub(super) eva_draft_outcomes: Vec<EvaDraftOutcome>,
    handoff_requests: HashSet<TaskId>,
    ready_handoffs: Vec<(TaskId, crate::agent_sessions::AgentSession)>,
}
impl NativeRemote {
    pub fn new(namespace: String) -> Self {
        Self::with_client(namespace, ws::WorkspaceClient::new())
    }
    pub fn with_client(namespace: String, client: ws::WorkspaceClient) -> Self {
        Self {
            client: Some(client),
            namespace,
            view: uuid::Uuid::new_v4().to_string(),
            cached: HashMap::new(),
            versions: HashMap::new(),
            selected: None,
            repair_selection: 0,
            repair_panels: HashMap::new(),
            validation_requests: HashMap::new(),
            owned_launches: Vec::new(),
            pending: HashMap::new(),
            inspections: HashSet::new(),
            last_catalog: Instant::now() - Duration::from_secs(5),
            cursor: None,
            catalog_pending: false,
            catalog_dirty: false,
            retry_after: Instant::now(),
            last_policy: None,
            attach_blocked: HashSet::new(),
            prompt_outcomes: Vec::new(),
            eva_draft_outcomes: Vec::new(),
            handoff_requests: HashSet::new(),
            ready_handoffs: Vec::new(),
        }
    }
    pub fn set_reply_wake(&self, wake: crate::runtime_wake::WakeSink) {
        if let Some(client) = &self.client {
            client.set_reply_wake(wake);
        }
    }
    pub fn invalidate_catalog(&mut self) {
        self.catalog_dirty = true;
    }
    pub fn catalog_refresh_pending(&self) -> bool {
        self.catalog_dirty
            || self.catalog_pending
            || self.cursor.is_some()
            || !self.inspections.is_empty()
    }
    fn send(&mut self, command: Command, pending: Pending) -> Result<(), AgentRuntimeError> {
        let id = self
            .client
            .as_ref()
            .expect("live native client")
            .send(command)
            .map_err(AgentRuntimeError::Preparation)?;
        self.pending.insert(id, pending);
        Ok(())
    }
    fn unconfirm(&mut self, task: Option<TaskId>, request_id: u64) -> usize {
        let after = self
            .pending
            .keys()
            .copied()
            .max()
            .unwrap_or(request_id)
            .max(request_id);
        let mut changed = 0;
        for (id, cached) in &mut self.cached {
            if task.is_none_or(|task| task == *id) {
                changed += usize::from(cached.unconfirm(after));
                self.versions.remove(id);
            }
        }
        self.retire_repair_previews(task);
        // An Attach/Policy acknowledgement must not release a deferred action
        // after authority was lost. Settle its composer receipt immediately;
        // an already-admitted Prompt remains unknown, never automatically retried.
        for pending in self.pending.values_mut() {
            let id = match pending {
                Pending::Action(id, _) | Pending::Attach(id, _) | Pending::Policy { id, .. } => *id,
                _ => continue,
            };
            if task.is_none_or(|task| task == id) {
                let (receipt, validation, handoff) = retire_prompt(pending);
                if validation {
                    self.validation_requests.remove(&id);
                }
                if handoff {
                    self.handoff_requests.remove(&id);
                }
                if let Some(receipt) = receipt {
                    self.prompt_outcomes.push(NativePromptOutcome {
                        task_id: id,
                        receipt,
                        result: Err(unconfirmed_delivery().into()),
                    });
                }
            }
        }
        self.cursor = None;
        self.catalog_dirty = true;
        changed
    }
    pub fn save_eva_draft(
        &mut self,
        task: NewTask,
        brief: TaskBrief,
        binding: EvaTaskBinding,
    ) -> Result<TaskId, AgentRuntimeError> {
        if !task.provider.supports_native_driver() {
            return Err(AgentRuntimeError::Preparation(
                "Choose Codex, Claude or Kimi to save this Eva task for recovery".into(),
            ));
        }
        let (variable, default) = if task.provider == AgentProvider::Codex {
            ("CODEX_HOME", ".codex")
        } else {
            ("CLAUDE_CONFIG_DIR", ".claude")
        };
        let source_profile = std::env::var_os(variable)
            .map(std::path::PathBuf::from)
            .or_else(|| dirs::home_dir().map(|home| home.join(default)))
            .ok_or_else(|| {
                AgentRuntimeError::Preparation("Cannot locate the provider profile".into())
            })?;
        let mut prepared = TaskManager::new();
        let id = prepared
            .create_from_eva(task, brief, binding.clone())
            .map_err(|error| AgentRuntimeError::Preparation(error.to_string()))?;
        let task = prepared.get(id).expect("created Eva task").clone();
        let command = Command::SaveEvaDraft {
            draft: Box::new(ws::NativeDraft {
                namespace: self.namespace.clone(),
                task,
                source_profile,
            }),
        };
        self.send(command, Pending::SaveEvaDraft(id, binding))?;
        Ok(id)
    }
    pub fn start(
        &mut self,
        tasks: &TaskManager,
        id: TaskId,
        policy: NativePromptPolicy,
    ) -> Result<(), AgentRuntimeError> {
        if self.cached.contains_key(&id) {
            let task = tasks.get(id).ok_or(AgentRuntimeError::UnknownTask(id))?;
            return self.action(
                id,
                ws::NativeAction::Resume {
                    context: ws::NativeLaunchContext::capture(task.provider)
                        .map_err(AgentRuntimeError::Preparation)?,
                    policy,
                },
            );
        }
        if self.is_preparing(id) {
            return Err(AgentRuntimeError::AlreadyRunning(id));
        }
        let task = tasks
            .get(id)
            .ok_or(AgentRuntimeError::UnknownTask(id))?
            .clone();
        let context = ws::NativeLaunchContext::capture(task.provider)
            .map_err(AgentRuntimeError::Preparation)?;
        self.send(
            Command::StartNative {
                launch: Box::new(ws::NativeLaunch {
                    namespace: self.namespace.clone(),
                    task,
                    context,
                    policy,
                    view: self.view.clone(),
                }),
            },
            Pending::Start(id),
        )
    }
    pub fn action(
        &mut self,
        id: TaskId,
        action: ws::NativeAction,
    ) -> Result<(), AgentRuntimeError> {
        if self.repair_write_pending(id) {
            return Err(AgentRuntimeError::Preparation(
                "Wait for the Workspace repair receipt before acting on this task.".into(),
            ));
        }
        if self
            .cached
            .get(&id)
            .is_some_and(|cached| cached.refresh_after.is_some())
        {
            return Err(AgentRuntimeError::Preparation(
                "Host runtime state is unconfirmed. Refresh this task before acting".into(),
            ));
        }
        let receipt = action_prompt_receipt(&action);
        if matches!(action, ws::NativeAction::Handoff { .. }) {
            self.handoff_requests.insert(id);
        }
        let cached = self
            .cached
            .get(&id)
            .ok_or(AgentRuntimeError::UnknownTask(id))?;
        if let Some(control) = cached.control.clone() {
            let baseline = cached.snapshot.clone();
            if let Some(expected_sequence) = cas_sequence(&action) {
                if let Some(Pending::Policy {
                    action: queued,
                    baseline: before_policy,
                    ..
                }) = self.pending.values_mut().find(|pending| {
                    matches!(pending,
                        Pending::Policy { id: task, .. } if *task == id)
                }) {
                    if expected_sequence != before_policy.sequence
                        || baseline.incarnation != before_policy.incarnation
                        || queued.is_some()
                    {
                        return Err(AgentRuntimeError::Preparation(
                            "Task or sharing settings changed before this action; wait for its acknowledgement and refresh".into(),
                        ));
                    }
                    *queued = Some(action);
                    return Ok(());
                }
                if let Some(policy) = self
                    .last_policy
                    .filter(|policy| policy.redact_secrets && !baseline.redact_secrets)
                {
                    return self.send(
                        Command::ControlNative {
                            control,
                            operation: uuid::Uuid::new_v4().to_string(),
                            action: Box::new(ws::NativeAction::Policy { policy }),
                        },
                        Pending::Policy {
                            id,
                            action: Some(action),
                            baseline: Box::new(baseline),
                            policy,
                        },
                    );
                }
            }
            if let ws::NativeAction::Policy { policy } = &action {
                // Keep a single policy operation in flight. Its ACK reconciles
                // newer local settings before releasing any queued CAS action.
                if self.pending.values().any(|pending| {
                    matches!(pending,
                    Pending::Policy { id: task, .. } if *task == id)
                }) {
                    return Ok(());
                }
                let policy = *policy;
                return self.send(
                    Command::ControlNative {
                        control,
                        operation: uuid::Uuid::new_v4().to_string(),
                        action: Box::new(action),
                    },
                    Pending::Policy {
                        id,
                        action: None,
                        baseline: Box::new(baseline),
                        policy,
                    },
                );
            }
            self.send(
                Command::ControlNative {
                    control,
                    operation: uuid::Uuid::new_v4().to_string(),
                    action: Box::new(action),
                },
                Pending::Action(id, receipt),
            )
        } else {
            self.send(
                Command::AttachNative {
                    id: cached.snapshot.id.clone(),
                    incarnation: cached.snapshot.incarnation.clone(),
                    view: self.view.clone(),
                },
                Pending::Attach(id, Some(action)),
            )
        }
    }
    pub fn start_validation(&mut self, id: TaskId) -> Result<(), AgentRuntimeError> {
        let expected_sequence = self
            .cached
            .get(&id)
            .ok_or(AgentRuntimeError::UnknownTask(id))?
            .snapshot
            .sequence;
        let previous_run = self.cached[&id]
            .snapshot
            .validation
            .as_ref()
            .map(|validation| validation.run_id.clone());
        self.action(id, ws::NativeAction::Validate { expected_sequence })?;
        self.validation_requests.insert(id, previous_run);
        Ok(())
    }
    pub fn mutate_task(
        &mut self,
        id: TaskId,
        mutation: ws::NativeTaskMutation,
    ) -> Result<(), AgentRuntimeError> {
        let expected_sequence = self
            .cached
            .get(&id)
            .ok_or(AgentRuntimeError::UnknownTask(id))?
            .snapshot
            .sequence;
        self.action(
            id,
            ws::NativeAction::MutateTask {
                expected_sequence,
                mutation,
            },
        )
    }
    pub fn take_owned_launches(&mut self) -> Vec<(TaskId, ws::OwnedTerminalDescriptor)> {
        std::mem::take(&mut self.owned_launches)
    }
    pub fn poll(
        &mut self,
        tasks: &mut TaskManager,
        policy: NativePromptPolicy,
    ) -> AgentRuntimePollReport {
        let mut report = AgentRuntimePollReport::default();
        for event in self.client.as_ref().expect("live native client").poll() {
            let ws::WorkspaceEvent::Reply { request_id, result } = event;
            let Some(pending) = self.pending.remove(&request_id) else {
                continue;
            };
            let pending = match pending {
                Pending::Repair(request) => {
                    self.accept_repair_reply(*request, request_id, result);
                    report.events_drained += 1;
                    continue;
                }
                pending => pending,
            };
            let saved_eva = if let Pending::SaveEvaDraft(id, binding) = &pending {
                let verified = match &result {
                    Ok(Reply::Native {
                        snapshot,
                        control: None,
                    }) if snapshot.task.id == *id
                        && snapshot.namespace == self.namespace
                        && ws::task_id(&self.namespace, &id.to_string()).ok().as_ref()
                            == Some(&snapshot.id)
                        && snapshot.task.eva_handoff.as_ref() == Some(binding)
                        && snapshot.task.status == TaskStatus::Created
                        && snapshot.task.runtime_kind == super::TaskRuntimeKind::Unassigned
                        && !snapshot.saved_draft
                        && !snapshot.ownership_locked
                        && !snapshot.live
                        && !snapshot.preparing
                        && !snapshot.interrupted
                        && !snapshot.incarnation.is_empty()
                        && snapshot.sequence > 0 =>
                    {
                        Ok(*id)
                    }
                    Err(error) => Err(error.clone()),
                    _ => Err("The workspace did not confirm the exact Eva task draft".into()),
                };
                match verified {
                    Ok(id) => Some(id),
                    Err(error) => {
                        self.eva_draft_outcomes.push(EvaDraftOutcome {
                            task_id: *id,
                            result: Err(error),
                        });
                        self.catalog_dirty = true;
                        report.events_drained += 1;
                        continue;
                    }
                }
            } else {
                None
            };
            let task_id = match &pending {
                Pending::Inspect(id)
                | Pending::Start(id)
                | Pending::Attach(id, _)
                | Pending::Action(id, _)
                | Pending::Policy { id, .. } => Some(*id),
                _ => None,
            };
            if let Some(id) = task_id {
                self.inspections.remove(&id);
            }
            if matches!(pending, Pending::Catalog) {
                self.catalog_pending = false;
            }
            let reply = match result {
                Ok(reply) => reply,
                Err(detail) => {
                    // An uncertain operation is never replayed. Catalog/Inspect
                    // are safe to repeat after reconnect and determine the state.
                    if matches!(pending, Pending::Catalog) || task_id.is_some() {
                        report.events_drained += self.unconfirm(task_id, request_id);
                    }
                    if let Some(task_id) = task_id {
                        if matches!(&pending, Pending::Attach(_, None)) {
                            self.attach_blocked.insert(task_id);
                        }
                        if let Some(receipt) = pending_prompt_receipt(&pending) {
                            self.prompt_outcomes.push(NativePromptOutcome {
                                task_id,
                                receipt,
                                result: Err(detail.clone()),
                            });
                        }
                        self.validation_requests.remove(&task_id);
                        if !matches!(pending, Pending::Inspect(_)) {
                            report.issues.push(AgentRuntimeIssue { task_id, detail });
                        }
                    }
                    self.retry_after = Instant::now() + Duration::from_secs(2);
                    continue;
                }
            };
            match reply {
                Reply::NativeCatalog {
                    entries,
                    next_after,
                } => {
                    self.cursor = next_after;
                    self.last_catalog = Instant::now();
                    for entry in entries {
                        if self.inspections.len() >= CATALOG_INSPECTIONS {
                            self.catalog_dirty = true;
                            break;
                        }
                        let changed = self.versions.get(&entry.task_id).is_none_or(
                            |(_, incarnation, sequence)| {
                                incarnation != &entry.incarnation || *sequence != entry.sequence
                            },
                        );
                        let refresh_progress =
                            self.cached.get(&entry.task_id).is_some_and(|cached| {
                                cached.snapshot.native_progress.is_some()
                                    && cached.observed_at.elapsed() >= PROGRESS_REFRESH
                            });
                        if (changed || refresh_progress)
                            && !self.inspections.contains(&entry.task_id)
                            && self
                                .send(
                                    Command::InspectNative { id: entry.id },
                                    Pending::Inspect(entry.task_id),
                                )
                                .is_ok()
                        {
                            self.inspections.insert(entry.task_id);
                        }
                    }
                }
                Reply::Native { snapshot, control } => {
                    let id = snapshot.task.id;
                    if self
                        .cached
                        .get(&id)
                        .is_some_and(|cached| !cached.accepts_refresh(request_id, &pending))
                    {
                        // A pre-failure reply or an Attach/Action acknowledgement
                        // cannot make a disconnected view actionable again.
                        self.versions.remove(&id);
                        self.catalog_dirty = true;
                        if let Some(receipt) = pending_prompt_receipt(&pending) {
                            self.prompt_outcomes.push(NativePromptOutcome {
                                task_id: id,
                                receipt,
                                result: Err(unconfirmed_delivery().into()),
                            });
                        }
                        if matches!(pending, Pending::SaveEvaDraft(..)) {
                            self.eva_draft_outcomes.push(EvaDraftOutcome {
                                task_id: id,
                                result: Err(unconfirmed_delivery().into()),
                            });
                        }
                        // Already-admitted Validate/Handoff tracking survives;
                        // a fresh Inspect may still confirm its one-time result.
                        report.events_drained += 1;
                        continue;
                    }
                    if let Some(previous_run) = self.validation_requests.get(&id) {
                        if let Some(validation) = &snapshot.validation {
                            // Acquiring a controller can return the previous
                            // run before the queued Validate action is sent.
                            // Only the newly admitted run may open a pane.
                            if previous_run.as_deref() != Some(&validation.run_id) {
                                if let Some(terminal) = &validation.terminal {
                                    self.owned_launches.push((id, terminal.clone()));
                                    self.validation_requests.remove(&id);
                                } else if !validation.preparing {
                                    report.issues.push(AgentRuntimeIssue {
                                        task_id: id,
                                        detail: if validation.output.is_empty() {
                                            "Validation preparation ended without starting a command".into()
                                        } else {
                                            validation.output.clone()
                                        },
                                    });
                                    self.validation_requests.remove(&id);
                                }
                            }
                        }
                    }

                    let previous = self.cached.get(&id);
                    let repair_revision_changed = previous.is_none_or(|cached| {
                        cached.refresh_after.is_some()
                            || cached.snapshot.id != snapshot.id
                            || cached.snapshot.incarnation != snapshot.incarnation
                            || cached.snapshot.sequence != snapshot.sequence
                    });
                    let gained_control = control.is_some()
                        && matches!(&pending, Pending::Start(_) | Pending::Attach(..));
                    let same =
                        previous.is_some_and(|c| c.snapshot.incarnation == snapshot.incarnation);
                    if let Some(previous) = previous.filter(|_| same) {
                        for event in &snapshot.events {
                            if event.sequence > previous.snapshot.sequence {
                                merge_report(&mut report, event.report.clone());
                            }
                        }
                    }
                    if let Err(detail) =
                        tasks.project_hosted_task(snapshot.task.clone(), snapshot.ownership_locked)
                    {
                        if saved_eva.is_some() {
                            self.eva_draft_outcomes.push(EvaDraftOutcome {
                                task_id: id,
                                result: Err(detail),
                            });
                            report.events_drained += 1;
                            continue;
                        }
                        report.issues.push(AgentRuntimeIssue {
                            task_id: id,
                            detail,
                        });
                        continue;
                    }
                    let retained_control = if snapshot.pending_repair_operation.is_some() {
                        None
                    } else {
                        control
                            .or_else(|| previous.filter(|_| same).and_then(|c| c.control.clone()))
                    };
                    if self.handoff_requests.contains(&id) && !snapshot.handoff_pending {
                        if let Some(session) = &snapshot.terminal {
                            self.ready_handoffs.push((id, session.clone()));
                            self.handoff_requests.remove(&id);
                        } else if !snapshot.ownership_locked {
                            self.handoff_requests.remove(&id);
                        }
                    }
                    let view_revision = previous.map_or(snapshot.sequence, |cached| {
                        if cached.snapshot.sequence == snapshot.sequence
                            && cached.snapshot.incarnation == snapshot.incarnation
                            && cached.refresh_after.is_none()
                        {
                            cached.view_revision
                        } else {
                            cached.view_revision.wrapping_add(1)
                        }
                    });
                    let view = snapshot.view.clone().map(Arc::new);
                    self.versions.insert(
                        id,
                        (
                            snapshot.id.clone(),
                            snapshot.incarnation.clone(),
                            snapshot.sequence,
                        ),
                    );
                    if self.cached.len() >= 128 && !self.cached.contains_key(&id) {
                        let victim = self
                            .cached
                            .iter()
                            .find(|(task, c)| {
                                Some(**task) != self.selected && !c.snapshot.ownership_locked
                            })
                            .map(|(task, _)| *task);
                        if let Some(victim) = victim {
                            self.detach(victim);
                            self.cached.remove(&victim);
                            self.repair_panels.remove(&victim);
                            self.retire_repair_previews(Some(victim));
                        }
                    }
                    self.cached.insert(
                        id,
                        Cached {
                            snapshot: *snapshot,
                            view,
                            control: retained_control,
                            refresh_after: None,
                            view_revision,
                            observed_at: Instant::now(),
                        },
                    );
                    if repair_revision_changed {
                        self.retire_repair_previews(Some(id));
                    }
                    if !same {
                        self.attach_blocked.remove(&id);
                    }
                    report.events_drained += 1;
                    if saved_eva.is_some() {
                        self.eva_draft_outcomes.push(EvaDraftOutcome {
                            task_id: id,
                            result: Ok(()),
                        });
                    }
                    if let Pending::Action(_, Some(receipt)) = &pending {
                        self.prompt_outcomes.push(NativePromptOutcome {
                            task_id: id,
                            receipt: receipt.clone(),
                            result: Ok(()),
                        });
                    }
                    let attached_cas = matches!(&pending,
                        Pending::Attach(_, Some(action)) if cas_sequence(action).is_some());
                    if gained_control && !attached_cas {
                        let _ = self.action(id, ws::NativeAction::Policy { policy });
                    }
                    if let Pending::Policy {
                        action,
                        baseline,
                        policy: requested,
                        ..
                    } = pending
                    {
                        let Some(mut action) = action else {
                            if requested != policy {
                                let _ = self.action(id, ws::NativeAction::Policy { policy });
                            }
                            continue;
                        };
                        let current = &self.cached[&id].snapshot;
                        let mut expected = (*baseline).clone();
                        expected.redact_secrets |= requested.redact_secrets;
                        let mut expected = ws::safe_snapshot_projection(&expected);
                        // Policy admission always adds its durable operation;
                        // refresh adds a second sequence only if its projection
                        // changed. No unrelated transition may be rebased away.
                        let expected_sequence = baseline
                            .sequence
                            .saturating_add(1)
                            .saturating_add(u64::from(expected.task != baseline.task));
                        expected.sequence = current.sequence;
                        expected.operations = current.operations.clone();
                        let same_projection = match (
                            serde_json::to_value(&expected),
                            serde_json::to_value(current),
                        ) {
                            (Ok(expected), Ok(current)) => expected == current,
                            _ => false,
                        };
                        let compatible = requested == policy
                            && current.redact_secrets == expected.redact_secrets
                            && current.sequence == expected_sequence
                            && same_projection;
                        if compatible {
                            set_cas_sequence(&mut action, current.sequence);
                            if let Err(error) = self.action(id, action) {
                                self.validation_requests.remove(&id);
                                report.issues.push(AgentRuntimeIssue {
                                    task_id: id,
                                    detail: error.to_string(),
                                });
                            }
                        } else {
                            self.validation_requests.remove(&id);
                            report.issues.push(AgentRuntimeIssue {
                                task_id: id,
                                detail: "Task or sharing settings changed while privacy settings were being acknowledged; refresh before trying again".into(),
                            });
                            if requested != policy {
                                let _ = self.action(id, ws::NativeAction::Policy { policy });
                            }
                        }
                        continue;
                    }
                    if let Pending::Attach(_, Some(action)) = pending {
                        if let Some(expected_sequence) = cas_sequence(&action) {
                            let baseline = self.cached[&id].snapshot.clone();
                            if baseline.sequence != expected_sequence {
                                self.validation_requests.remove(&id);
                                report.issues.push(AgentRuntimeIssue {
                                    task_id: id,
                                    detail: "Task changed before its control lease was attached; refresh before trying again".into(),
                                });
                                continue;
                            }
                            let result = if policy.redact_secrets && !baseline.redact_secrets {
                                let Some(control) = self.cached[&id].control.clone() else {
                                    self.validation_requests.remove(&id);
                                    report.issues.push(AgentRuntimeIssue {
                                        task_id: id,
                                        detail: "Attached task has no writable control lease"
                                            .into(),
                                    });
                                    continue;
                                };
                                self.send(
                                    Command::ControlNative {
                                        control,
                                        operation: uuid::Uuid::new_v4().to_string(),
                                        action: Box::new(ws::NativeAction::Policy { policy }),
                                    },
                                    Pending::Policy {
                                        id,
                                        action: Some(action),
                                        baseline: Box::new(baseline),
                                        policy,
                                    },
                                )
                            } else {
                                // These actions do not start a provider or
                                // change its consent; an extra passive Policy
                                // would invalidate their own sequence guard.
                                self.action(id, action)
                            };
                            if let Err(error) = result {
                                self.validation_requests.remove(&id);
                                report.issues.push(AgentRuntimeIssue {
                                    task_id: id,
                                    detail: error.to_string(),
                                });
                            }
                            continue;
                        }
                        let stale_policy = match &action {
                            ws::NativeAction::Prompt {
                                policy: requested, ..
                            }
                            | ws::NativeAction::Resume {
                                policy: requested, ..
                            } => *requested != policy,
                            _ => false,
                        };
                        if stale_policy {
                            let detail="Sharing settings changed before the host accepted this action. Your draft was kept.".to_string();
                            if let Some(receipt) = action_prompt_receipt(&action) {
                                self.prompt_outcomes.push(NativePromptOutcome {
                                    task_id: id,
                                    receipt,
                                    result: Err(detail.clone()),
                                });
                            }
                            report.issues.push(AgentRuntimeIssue {
                                task_id: id,
                                detail,
                            });
                            continue;
                        }
                        let receipt = action_prompt_receipt(&action);
                        if let Err(error) = self.action(id, action) {
                            if let Some(receipt) = receipt {
                                self.prompt_outcomes.push(NativePromptOutcome {
                                    task_id: id,
                                    receipt,
                                    result: Err(error.to_string()),
                                });
                            }
                            report.issues.push(AgentRuntimeIssue {
                                task_id: id,
                                detail: error.to_string(),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        if Instant::now() >= self.retry_after
            && !self.catalog_pending
            && self.inspections.is_empty()
            && (self.catalog_dirty
                || self.cursor.is_some()
                || self.last_catalog.elapsed() >= Duration::from_millis(500))
            && self
                .send(
                    Command::NativeCatalog {
                        after: self.cursor.clone(),
                        // Each accepted page can be inspected in full before
                        // moving the cursor to the next page.
                        limit: CATALOG_INSPECTIONS,
                    },
                    Pending::Catalog,
                )
                .is_ok()
        {
            self.catalog_pending = true;
            if self.cursor.is_none() {
                self.catalog_dirty = false;
            }
        }
        // Consent changes are authoritative at the host even if the view is
        // subsequently detached. Send only when it changes (not every frame).
        if self.last_policy != Some(policy) {
            self.last_policy = Some(policy);
            let controlled = self
                .cached
                .iter()
                .filter(|(_, c)| c.control.is_some())
                .map(|(id, _)| *id)
                .collect::<Vec<_>>();
            for id in controlled {
                let _ = self.action(id, ws::NativeAction::Policy { policy });
            }
        }
        report
    }
    pub fn select_view(&mut self, selected: Option<TaskId>) {
        if self.selected != selected {
            self.repair_selection = self.repair_selection.wrapping_add(1);
            if let Some(id) = selected {
                self.attach_blocked.remove(&id);
            }
        }
        self.selected = selected;
        if Instant::now() >= self.retry_after {
            if let Some(id) = selected.filter(|id| {
                !self.attach_blocked.contains(id)
                    && !self
                        .pending
                        .values()
                        .any(|p| matches!(p,Pending::Attach(task,_) if task==id))
            }) {
                if let Some(cached) = self.cached.get(&id).filter(|cached| {
                    cached.control.is_none()
                        && cached.refresh_after.is_none()
                        && cached.snapshot.pending_repair_operation.is_none()
                        && !self.repair_write_pending(id)
                        && !(cached.snapshot.task.status == TaskStatus::Created
                            && cached.snapshot.task.eva_handoff.is_some())
                }) {
                    let _ = self.send(
                        Command::AttachNative {
                            id: cached.snapshot.id.clone(),
                            incarnation: cached.snapshot.incarnation.clone(),
                            view: self.view.clone(),
                        },
                        Pending::Attach(id, None),
                    );
                }
            }
        }
        if let Some(id) =
            selected.filter(|id| !self.cached.contains_key(id) && !self.inspections.contains(id))
        {
            if let Some((conversation, _, _)) = self.versions.get(&id) {
                if self
                    .send(
                        Command::InspectNative {
                            id: conversation.clone(),
                        },
                        Pending::Inspect(id),
                    )
                    .is_ok()
                {
                    self.inspections.insert(id);
                }
            }
        }
        let ids = self
            .cached
            .keys()
            .filter(|id| Some(**id) != selected)
            .copied()
            .collect::<Vec<_>>();
        for id in ids {
            self.detach(id);
        }
    }
    pub fn take_handoffs(&mut self) -> Vec<(TaskId, crate::agent_sessions::AgentSession)> {
        std::mem::take(&mut self.ready_handoffs)
    }
    pub fn fast_poll(&self) -> bool {
        self.any_preparing()
            || self.catalog_pending
            || !self.inspections.is_empty()
            || self
                .pending
                .values()
                .any(|request| matches!(request, Pending::Repair(_)))
            || self.cached.values().any(|c| {
                c.snapshot.handoff_pending
                    || (c.snapshot.live
                        && c.view.as_ref().is_some_and(|v| {
                            !matches!(
                                v.phase,
                                CodexAppServerPhase::Ready
                                    | CodexAppServerPhase::WaitingForApproval
                            )
                        }))
            })
    }
    pub fn snapshot(&self, id: TaskId) -> Option<Arc<CodexAppServerViewSnapshot>> {
        self.cached.get(&id)?.view.clone()
    }
    pub fn revision(&self, id: TaskId) -> Option<u64> {
        self.cached.get(&id).map(|c| c.view_revision)
    }
    pub fn state(&self, id: TaskId) -> Option<&ws::NativeSnapshot> {
        self.cached.get(&id).map(|c| &c.snapshot)
    }
    pub fn native_task_progress(&self, id: TaskId) -> Option<HostedNativeTaskProgress> {
        let cached = self.cached.get(&id)?;
        let snapshot = &cached.snapshot;
        if cached.refresh_after.is_some()
            || cached.observed_at.elapsed() >= PROGRESS_FRESHNESS
            || !snapshot.is_running_native()
            || !matches!(
                snapshot.task.status,
                TaskStatus::Starting | TaskStatus::Working
            )
            || snapshot.task.runtime_kind != super::TaskRuntimeKind::Native
        {
            return None;
        }
        let cursor = snapshot.native_progress?;
        if cursor.task_id != id {
            return None;
        }
        Some(HostedNativeTaskProgress {
            runtime_epoch: snapshot.runtime_epoch?,
            cursor,
        })
    }
    pub fn exit(&self, id: TaskId) -> Option<&CodexAppServerExitReport> {
        self.state(id)?.exit.as_ref()
    }
    pub fn take_exit(&mut self, id: TaskId) -> Option<CodexAppServerExitReport> {
        self.cached.get_mut(&id)?.snapshot.exit.take()
    }
    pub fn is_preparing(&self, id: TaskId) -> bool {
        self.state(id).is_some_and(|s| s.preparing)
            || self
                .pending
                .values()
                .any(|p| matches!(p,Pending::Start(task) if *task==id))
    }
    pub fn any_preparing(&self) -> bool {
        self.cached.values().any(|c| c.snapshot.preparing)
            || self
                .pending
                .values()
                .any(|p| matches!(p, Pending::Start(_)))
    }
    pub fn any_running(&self) -> bool {
        self.cached.values().any(|c| c.snapshot.live)
    }
    pub fn active(&self) -> bool {
        self.any_preparing() || self.cached.values().any(|c| c.snapshot.ownership_locked)
    }
    pub fn detach(&mut self, id: TaskId) {
        if self.selected == Some(id) {
            self.repair_selection = self.repair_selection.wrapping_add(1);
        }
        if let Some(panel) = self.repair_panels.get_mut(&id) {
            panel.retire_previews();
        }
        if let Some(control) = self.cached.get_mut(&id).and_then(|c| c.control.take()) {
            let _ = self.send(Command::DetachNative { control }, Pending::Detach);
        }
    }
}
impl Drop for NativeRemote {
    fn drop(&mut self) {
        let Some(client) = self.client.take() else {
            return;
        };
        // FIFO on this client places view detach after every admitted Start /
        // Attach, including replies that arrived while the window was closing.
        // Keep its reply receiver alive until the final detach is acknowledged.
        let Ok(close) = client.send(Command::DetachNativeView {
            view: self.view.clone(),
        }) else {
            return;
        };
        let _ = std::thread::Builder::new()
            .name("jterm-native-detach".into())
            .spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(30);
                while Instant::now() < deadline {
                    for event in client.poll() {
                        let ws::WorkspaceEvent::Reply { request_id, .. } = event;
                        if request_id == close {
                            return;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
    }
}
fn merge_report(into: &mut AgentRuntimePollReport, report: AgentRuntimePollReport) {
    into.preparations_finished += report.preparations_finished;
    into.preparations_started += report.preparations_started;
    into.events_drained += report.events_drained;
    into.events_applied += report.events_applied;
    into.workers_finished += report.workers_finished;
    into.budget_exhausted |= report.budget_exhausted;
    into.applied_turns.extend(report.applied_turns);
    into.issues.extend(report.issues);
    into.completions.extend(report.completions);
}

fn action_prompt_receipt(action: &ws::NativeAction) -> Option<String> {
    match action {
        ws::NativeAction::Prompt { receipt, .. } => receipt.clone(),
        _ => None,
    }
}
fn unconfirmed_delivery() -> &'static str {
    "Host runtime state is unconfirmed. Delivery outcome is unknown. Your draft was kept. Refresh before retrying. No operation was repeated."
}
fn retire_prompt(pending: &mut Pending) -> (Option<String>, bool, bool) {
    match pending {
        Pending::Action(_, receipt) => (receipt.take(), false, false),
        Pending::Attach(_, action) | Pending::Policy { action, .. } => {
            let action = action.take();
            let validation = matches!(action, Some(ws::NativeAction::Validate { .. }));
            let handoff = matches!(action, Some(ws::NativeAction::Handoff { .. }));
            (
                action.and_then(|action| action_prompt_receipt(&action)),
                validation,
                handoff,
            )
        }
        _ => (None, false, false),
    }
}
fn pending_prompt_receipt(pending: &Pending) -> Option<String> {
    match pending {
        Pending::Action(_, receipt) => receipt.clone(),
        Pending::Attach(_, Some(action))
        | Pending::Policy {
            action: Some(action),
            ..
        } => action_prompt_receipt(action),
        _ => None,
    }
}

fn cas_sequence(action: &ws::NativeAction) -> Option<u64> {
    match action {
        ws::NativeAction::Validate { expected_sequence }
        | ws::NativeAction::MutateTask {
            expected_sequence, ..
        } => Some(*expected_sequence),
        _ => None,
    }
}
fn set_cas_sequence(action: &mut ws::NativeAction, sequence: u64) {
    match action {
        ws::NativeAction::Validate { expected_sequence }
        | ws::NativeAction::MutateTask {
            expected_sequence, ..
        } => *expected_sequence = sequence,
        _ => {}
    }
}

#[cfg(test)]
mod unconfirmed_tests {
    use super::*;

    pub(super) fn cached() -> Cached {
        let task = uuid::Uuid::new_v4();
        let id = ws::task_id("test", &task.to_string()).unwrap();
        let view = CodexAppServerViewSnapshot {
            phase: CodexAppServerPhase::WaitingForApproval,
            agent_text: "Previously observed output".into(),
            pending_approvals: serde_json::from_value(serde_json::json!([{
                "id": uuid::Uuid::new_v4(), "kind": "Command", "item_id": "command",
                "command": "printf fixture-only", "cwd": "/fixture", "file_paths": [], "file_changes": []
            }])).unwrap(),
            ..Default::default()
        };
        let snapshot: ws::NativeSnapshot = serde_json::from_value(serde_json::json!({
            "id": id, "namespace": "test", "incarnation": "original", "sequence": 7,
            "runtime_epoch": uuid::Uuid::new_v4(),
            "task": {"id": task, "title": "Pending", "provider": "codex", "status": "waiting_for_approval",
                "repo_root": "/fixture", "worktree_path": "/fixture", "branch": "test", "base_commit": "base",
                "runtime_kind": "native", "created_at_ms": 0, "updated_at_ms": 0},
            "view": view, "preparing": false, "live": true, "ownership_locked": true, "interrupted": false,
            "can_prompt": true, "can_resume": true, "can_start_validation": true, "can_continue_in_terminal": true,
            "events": [], "provider_home": "/fixture", "source_profile": "/fixture", "handoff_pending": false,
            "operations": []
        })).unwrap();
        let control = serde_json::from_value(serde_json::json!({
            "id": snapshot.id, "incarnation": snapshot.incarnation, "generation": uuid::Uuid::new_v4()
        })).unwrap();
        Cached {
            view: snapshot.view.clone().map(Arc::new),
            snapshot,
            control: Some(control),
            refresh_after: None,
            view_revision: 7,
            observed_at: Instant::now(),
        }
    }

    pub(super) fn remote() -> NativeRemote {
        // Existing-only, uniquely absent endpoint: no host process or credentials.
        let endpoint =
            std::env::temp_dir().join(format!("no-native-host-{}", uuid::Uuid::new_v4()));
        let mut remote = NativeRemote::with_client(
            "test".into(),
            ws::WorkspaceClient::for_existing_state_dir(endpoint),
        );
        remote.client.take();
        remote
    }

    #[test]
    fn hosted_progress_requires_current_live_confirmed_owner_evidence() {
        let mut remote = remote();
        let mut cached = cached();
        let id = cached.snapshot.task.id;
        let cursor: crate::agent_task::NativeTaskProgress =
            serde_json::from_value(serde_json::json!({
                "task_id": id, "epoch": 1, "sequence": 9,
            }))
            .unwrap();
        cached.snapshot.task.status = TaskStatus::Working;
        cached.snapshot.native_progress = Some(cursor);
        let runtime_epoch = cached.snapshot.runtime_epoch.unwrap();
        remote.cached.insert(id, cached);
        let expected = HostedNativeTaskProgress {
            runtime_epoch,
            cursor,
        };
        assert_eq!(remote.native_task_progress(id), Some(expected));
        // Reading an unchanged cache cannot refresh the observation lifetime.
        remote.cached.get_mut(&id).unwrap().observed_at = Instant::now() - PROGRESS_FRESHNESS;
        assert_eq!(remote.native_task_progress(id), None);
        remote.cached.get_mut(&id).unwrap().observed_at = Instant::now();
        assert_eq!(remote.native_task_progress(id), Some(expected));
        remote.cached.get_mut(&id).unwrap().unconfirm(8);
        assert_eq!(remote.native_task_progress(id), None);
        remote.cached.get_mut(&id).unwrap().refresh_after = None;
        remote.cached.get_mut(&id).unwrap().snapshot.interrupted = true;
        assert_eq!(remote.native_task_progress(id), None);
        let snapshot = &mut remote.cached.get_mut(&id).unwrap().snapshot;
        snapshot.interrupted = false;
        snapshot.runtime_epoch = None;
        assert_eq!(remote.native_task_progress(id), None);
    }

    #[test]
    fn native_remote_unconfirmed_view_revokes_actions_without_stopping_observed_provider() {
        let mut c = cached();
        let original = c.snapshot.clone();
        let old_view = c.view.clone().unwrap();
        c.unconfirm(12);
        assert!(c.control.is_none());
        assert!(
            !c.snapshot.can_prompt
                && !c.snapshot.can_resume
                && !c.snapshot.can_start_validation
                && !c.snapshot.can_continue_in_terminal
        );
        assert_eq!(c.snapshot.live, original.live);
        assert_eq!(c.snapshot.ownership_locked, original.ownership_locked);
        assert_eq!(c.snapshot.interrupted, original.interrupted);
        assert_eq!(c.snapshot.runtime_epoch, original.runtime_epoch);
        assert_eq!(c.snapshot.task, original.task);
        assert!(c.view.as_ref().unwrap().pending_approvals.is_empty());
        assert!(c
            .snapshot
            .view
            .as_ref()
            .unwrap()
            .pending_approvals
            .is_empty());
        assert_eq!(c.view.as_ref().unwrap().agent_text, old_view.agent_text);
        assert!(c
            .view
            .as_ref()
            .unwrap()
            .last_error
            .as_ref()
            .unwrap()
            .contains("unconfirmed"));
        assert_eq!(old_view.pending_approvals.len(), 1);
        assert_ne!(c.view_revision, original.sequence);
    }

    #[test]
    fn native_remote_unconfirmed_catalog_revokes_all_and_requires_fresh_inspection() {
        let mut remote = remote();
        let first = cached();
        let first_id = first.snapshot.task.id;
        let second = cached();
        let second_id = second.snapshot.task.id;
        for c in [first, second] {
            remote.versions.insert(
                c.snapshot.task.id,
                (c.snapshot.id.clone(), c.snapshot.incarnation.clone(), 7),
            );
            remote.cached.insert(c.snapshot.task.id, c);
        }
        remote.pending.insert(20, Pending::Inspect(first_id));
        assert_eq!(remote.unconfirm(None, 10), 2);
        assert!(remote.versions.is_empty() && remote.catalog_dirty && remote.cursor.is_none());
        for id in [first_id, second_id] {
            let c = &remote.cached[&id];
            assert!(!c.accepts_refresh(20, &Pending::Inspect(id)));
            assert!(!c.accepts_refresh(21, &Pending::Attach(id, None)));
            assert!(!c.accepts_refresh(21, &Pending::Action(id, None)));
            assert!(c.accepts_refresh(21, &Pending::Inspect(id)));
            assert!(remote.action(id, ws::NativeAction::Cancel).is_err());
        }
    }

    #[test]
    fn native_remote_unconfirmed_task_failure_keeps_other_task_authority() {
        let mut remote = remote();
        let first = cached();
        let id = first.snapshot.task.id;
        let other = cached();
        let other_id = other.snapshot.task.id;
        remote.cached.insert(id, first);
        remote.cached.insert(other_id, other);
        assert_eq!(remote.unconfirm(Some(id), 5), 1);
        assert!(remote.cached[&id].control.is_none());
        assert!(remote.cached[&other_id].control.is_some());
        assert_eq!(
            remote.cached[&other_id]
                .view
                .as_ref()
                .unwrap()
                .pending_approvals
                .len(),
            1
        );
    }
    #[test]
    fn native_remote_unconfirmed_settles_queued_composer_receipts_without_replaying() {
        let mut remote = remote();
        let cached = cached();
        let id = cached.snapshot.task.id;
        let policy = NativePromptPolicy {
            share_command_context: true,
            redact_secrets: true,
        };
        let prompt = |receipt: &str| ws::NativeAction::Prompt {
            text: "Draft must stay in the composer".into(),
            policy,
            receipt: Some(receipt.into()),
        };
        remote
            .pending
            .insert(11, Pending::Attach(id, Some(prompt("attach"))));
        remote
            .pending
            .insert(12, Pending::Action(id, Some("action".into())));
        remote.pending.insert(
            13,
            Pending::Policy {
                id,
                action: Some(prompt("policy")),
                baseline: Box::new(cached.snapshot.clone()),
                policy,
            },
        );
        remote.validation_requests.insert(id, None);
        remote.handoff_requests.insert(id);
        remote.cached.insert(id, cached);
        assert_eq!(remote.unconfirm(None, 10), 1);
        assert_eq!(remote.prompt_outcomes.len(), 3);
        for receipt in ["attach", "action", "policy"] {
            let outcome = remote
                .prompt_outcomes
                .iter()
                .find(|o| o.receipt == receipt)
                .unwrap();
            assert_eq!(outcome.task_id, id);
            let detail = outcome.result.as_ref().unwrap_err();
            assert!(detail.contains("unknown") && detail.contains("draft was kept"));
        }
        // Unrelated already-admitted lifecycle work must remain confirmable.
        assert!(
            remote.validation_requests.contains_key(&id) && remote.handoff_requests.contains(&id)
        );
        assert!(matches!(remote.pending[&11], Pending::Attach(_, None)));
        assert!(matches!(remote.pending[&12], Pending::Action(_, None)));
        assert!(matches!(
            remote.pending[&13],
            Pending::Policy { action: None, .. }
        ));
        let revision = remote.cached[&id].view_revision;
        let view = remote.cached[&id].view.clone().unwrap();
        assert_eq!(remote.unconfirm(None, 14), 0);
        assert_eq!(remote.prompt_outcomes.len(), 3);
        assert_eq!(remote.cached[&id].view_revision, revision);
        assert!(Arc::ptr_eq(
            remote.cached[&id].view.as_ref().unwrap(),
            &view
        ));
        for request in [11, 12, 13] {
            let pending = remote.pending.remove(&request).unwrap();
            assert!(!remote.cached[&id].accepts_refresh(request, &pending));
            assert!(pending_prompt_receipt(&pending).is_none());
        }
        assert!(remote.cached[&id].accepts_refresh(15, &Pending::Inspect(id)));
    }
}
