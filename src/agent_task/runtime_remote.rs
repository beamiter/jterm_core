//! A view of host-owned native executions. No provider is spawned here.
use super::*;
use crate::agent_task::{EvaTaskBinding, NewTask, TaskBrief};
use crate::agent_workspace::{self as ws, WorkspaceCommand as Command, WorkspaceReply as Reply};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const CATALOG_INSPECTIONS: usize = 8;

struct Cached {
    snapshot: ws::NativeSnapshot,
    view: Option<Arc<CodexAppServerViewSnapshot>>,
    control: Option<ws::NativeControlLease>,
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
    Detach,
}
pub(super) struct NativeRemote {
    client: Option<ws::WorkspaceClient>,
    namespace: String,
    view: String,
    cached: HashMap<TaskId, Cached>,
    versions: HashMap<TaskId, (ws::ConversationId, String, u64)>,
    selected: Option<TaskId>,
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
                    if let Some(task_id) = task_id {
                        if let Some(cached) = self.cached.get_mut(&task_id) {
                            cached.control = None;
                        }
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
                        if changed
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
                    let retained_control = control
                        .or_else(|| previous.filter(|_| same).and_then(|c| c.control.clone()));
                    if self.handoff_requests.contains(&id) && !snapshot.handoff_pending {
                        if let Some(session) = &snapshot.terminal {
                            self.ready_handoffs.push((id, session.clone()));
                            self.handoff_requests.remove(&id);
                        } else if !snapshot.ownership_locked {
                            self.handoff_requests.remove(&id);
                        }
                    }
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
                        }
                    }
                    self.cached.insert(
                        id,
                        Cached {
                            snapshot: *snapshot,
                            view,
                            control: retained_control,
                        },
                    );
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
        self.cached.get(&id).map(|c| c.snapshot.sequence)
    }
    pub fn state(&self, id: TaskId) -> Option<&ws::NativeSnapshot> {
        self.cached.get(&id).map(|c| &c.snapshot)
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
fn pending_prompt_receipt(pending: &Pending) -> Option<String> {
    match pending {
        Pending::Action(_, receipt) => receipt.clone(),
        Pending::Attach(_, Some(action)) => action_prompt_receipt(action),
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
