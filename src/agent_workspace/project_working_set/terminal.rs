use super::{
    canonical_epoch, cwd, normalize_project_working_set_root, valid_conversation, Inputs,
    MissionAdmission, ProjectMissionScope, ProjectWorkingSet, ProjectWorkingSetState,
};
use crate::agent_workspace::host::{Control, RuntimeHandle};
use crate::agent_workspace::{ConversationId, ConversationKind, RuntimeSnapshot};
use jterm_protocol::terminal::{self as wire, WireFrame};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// One paint-only frame for the exact provider runtime selected in a reviewed
/// project observation. Its protocol epoch never grants an input lease.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectTerminalSnapshot {
    pub host_id: String,
    pub root: String,
    pub revision: String,
    pub conversation: ConversationId,
    pub epoch: String,
    pub frame: WireFrame,
}

impl ProjectTerminalSnapshot {
    pub fn validate_for(
        &self,
        expected_host: &str,
        root: &str,
        revision: &str,
        conversation: &ConversationId,
        epoch: &str,
    ) -> Result<(), String> {
        ProjectTerminalTarget::new(root, revision, conversation, epoch)?.verify(self, expected_host)
    }
}

/// One exact live CLI selected from a reviewed host-side project working set.
/// The target is an admission precondition, not an input capability.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectTerminalTarget {
    root: String,
    revision: String,
    conversation: ConversationId,
    epoch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mission: Option<ProjectMissionScope>,
}

impl ProjectTerminalTarget {
    pub fn new(
        root: &str,
        revision: &str,
        conversation: &ConversationId,
        epoch: &str,
    ) -> Result<Self, String> {
        if !valid_conversation(conversation)
            || !conversation.0.starts_with("jterm:cli:v1:")
            || !canonical_epoch(epoch)
            || revision.len() != 64
            || !revision
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(
                "Select an exact running terminal from a reviewed project working set".into(),
            );
        }
        Ok(Self {
            root: normalize_project_working_set_root(root)?,
            revision: revision.into(),
            conversation: conversation.clone(),
            epoch: epoch.into(),
            mission: None,
        })
    }

    /// Recheck targets decoded from an untrusted transport before use.
    pub fn validate(&self) -> Result<(), String> {
        let checked = Self::new(&self.root, &self.revision, &self.conversation, &self.epoch)?;
        if checked.root != self.root {
            return Err("The project terminal target requires a canonical project root".into());
        }
        if let Some(mission) = &self.mission {
            mission.validate()?;
        }
        Ok(())
    }

    pub(in crate::agent_workspace) fn mission_admission(
        &self,
        store: &crate::agent_workspace::store::Store,
    ) -> Result<Option<MissionAdmission>, String> {
        self.mission
            .as_ref()
            .map(|mission| mission.admission(store, &self.root))
            .transpose()
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub fn conversation(&self) -> &ConversationId {
        &self.conversation
    }

    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    /// Check a writer receipt independently of the local or SSH transport.
    pub fn validate_attachment(
        &self,
        snapshot: &RuntimeSnapshot,
        frame: &WireFrame,
        rows: u16,
        cols: u16,
        generation: u32,
    ) -> Result<(), String> {
        self.validate()?;
        if generation == 0
            || !(1..=120).contains(&rows)
            || !(1..=256).contains(&cols)
            || !self.matches_runtime(snapshot)
            || snapshot.cleanup_verified
            || snapshot.process_start.is_empty()
            || snapshot.exit_code.is_some()
            || snapshot.state != crate::agent_workspace::RuntimeState::Attached
            || (snapshot.rows, snapshot.cols) != (rows, cols)
            || frame.version != wire::VERSION
            || frame.session != self.epoch.replace('-', "")
            || frame.epoch != generation
            || frame.cols != usize::from(cols)
            || frame.rows.len() != usize::from(rows)
            || frame.rows.iter().any(|row| row.len() != frame.cols)
            || frame.cursor_row >= frame.rows.len()
            || frame.cursor_col >= frame.cols
        {
            return Err("Workspace returned an invalid project terminal attachment".into());
        }
        Ok(())
    }

    fn reviewed_directory<'a>(&self, reviewed: &'a ProjectWorkingSet) -> Result<&'a str, String> {
        self.validate()?;
        if reviewed.root != self.root || reviewed.revision != self.revision {
            return Err(
                "The project working set changed. Review it again before connecting.".into(),
            );
        }
        reviewed
            .entries
            .iter()
            .find(|entry| {
                entry.conversation == self.conversation
                    && entry.kind == ConversationKind::Cli
                    && entry.state == ProjectWorkingSetState::Running
                    && entry.epoch.as_deref() == Some(self.epoch.as_str())
            })
            .and_then(|entry| entry.cwd.as_deref())
            .ok_or_else(|| {
                "The selected terminal is no longer running in the reviewed project".into()
            })
    }

    pub(in crate::agent_workspace) fn verify(
        &self,
        snapshot: &ProjectTerminalSnapshot,
        host: &str,
    ) -> Result<(), String> {
        let frame = &snapshot.frame;
        if host.len() > 128
            || crate::review_input::validate(host).is_err()
            || snapshot.host_id != host
            || snapshot.root != self.root
            || snapshot.revision != self.revision
            || snapshot.conversation != self.conversation
            || snapshot.epoch != self.epoch
            || frame.version != wire::VERSION
            || frame.session != self.epoch.replace('-', "")
            || frame.epoch != 1
            || !(1..=wire::MAX_COLUMNS).contains(&frame.cols)
            || !(1..=wire::MAX_ROWS).contains(&frame.rows.len())
            || frame.rows.iter().any(|row| row.len() != frame.cols)
            || frame.cursor_row >= frame.rows.len()
            || frame.cursor_col >= frame.cols
            || frame.rows.iter().flatten().any(|cell| {
                cell.rendition & wire::RENDITION_CONCEALED != 0
                    && cell.width != 0
                    && cell.text != " "
            })
        {
            return Err("Workspace returned an invalid or foreign project terminal screen".into());
        }
        Ok(())
    }

    fn matches_runtime(&self, snapshot: &RuntimeSnapshot) -> bool {
        snapshot.id == self.conversation
            && snapshot.epoch == self.epoch
            && snapshot.is_running_cli()
    }
}

pub(in crate::agent_workspace) struct Preview {
    pub target: ProjectTerminalTarget,
    pub runtime: RuntimeHandle,
    pub inputs: Inputs,
}

impl Preview {
    pub(super) fn observe(self) -> Result<ProjectTerminalSnapshot, String> {
        let Self {
            target,
            runtime,
            inputs,
        } = self;
        let reviewed = inputs.observe()?;
        let directory = target.reviewed_directory(&reviewed)?;
        let original = runtime.snapshot.lock().clone();
        if !target.matches_runtime(&original)
            || cwd::live_runtime_cwd(&original).as_deref() != Some(directory)
        {
            return Err(
                "The selected terminal or working directory changed. Review the project again."
                    .into(),
            );
        }
        let (reply, result) = crossbeam_channel::bounded(1);
        runtime
            .control
            .try_send(Control::ObserveViewport {
                epoch: target.epoch.clone(),
                reply,
            })
            .map_err(|_| "The selected terminal is busy or unavailable")?;
        let frame = result
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| "The terminal host did not confirm a current screen")??;
        let current = runtime.snapshot.lock().clone();
        if !target.matches_runtime(&current)
            || current.pid != original.pid
            || current.process_start != original.process_start
            || cwd::live_runtime_cwd(&current).as_deref() != Some(directory)
        {
            return Err(
                "The selected terminal or working directory changed during inspection".into(),
            );
        }
        let snapshot = ProjectTerminalSnapshot {
            host_id: reviewed.host_id,
            root: reviewed.root,
            revision: reviewed.revision,
            conversation: target.conversation.clone(),
            epoch: target.epoch.clone(),
            frame,
        };
        target.verify(&snapshot, &snapshot.host_id)?;
        Ok(snapshot)
    }
}

/// A proof produced from current host state and consumed by the owning worker.
/// It is never accepted from a client or serialized as a writable lease.
pub(in crate::agent_workspace) struct ProjectAttachmentAdmission {
    target: ProjectTerminalTarget,
    directory: String,
    pid: u32,
    process_start: String,
    mission: Option<Box<MissionAdmission>>,
}

impl ProjectAttachmentAdmission {
    pub(in crate::agent_workspace) fn prepare(
        target: ProjectTerminalTarget,
        runtime: &RuntimeHandle,
        inputs: Inputs,
        mission: Option<MissionAdmission>,
    ) -> Result<Self, String> {
        let reviewed = inputs.observe()?;
        let directory = target.reviewed_directory(&reviewed)?.to_owned();
        let snapshot = runtime.snapshot.lock().clone();
        if !target.matches_runtime(&snapshot)
            || cwd::live_runtime_cwd(&snapshot).as_deref() != Some(directory.as_str())
        {
            return Err(
                "The selected terminal or working directory changed. Review the project again."
                    .into(),
            );
        }
        Ok(Self {
            target,
            directory,
            pid: snapshot.pid,
            process_start: snapshot.process_start,
            mission: mission.map(Box::new),
        })
    }

    /// Run in the PTY coordinator before resizing or installing the writer.
    pub(in crate::agent_workspace) fn validate_runtime(
        &self,
        snapshot: &RuntimeSnapshot,
    ) -> Result<(), String> {
        if let Some(mission) = &self.mission {
            mission.validate_current()?;
        }
        if !self.target.matches_runtime(snapshot)
            || snapshot.pid != self.pid
            || snapshot.process_start != self.process_start
            || cwd::live_runtime_cwd(snapshot).as_deref() != Some(self.directory.as_str())
        {
            return Err("The selected terminal or working directory changed before connection. Review the project again.".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_workspace::RuntimeState;

    fn target() -> ProjectTerminalTarget {
        ProjectTerminalTarget::new(
            "/tmp/project",
            &"a".repeat(64),
            &ConversationId("jterm:cli:v1:project-target-test".into()),
            &uuid::Uuid::new_v4().to_string(),
        )
        .unwrap()
    }

    #[test]
    fn deserialized_project_targets_require_canonical_reviewed_identity() {
        let target = target();
        let encoded = serde_json::to_value(&target).unwrap();
        let restored: ProjectTerminalTarget = serde_json::from_value(encoded.clone()).unwrap();
        restored.validate().unwrap();
        for (field, value) in [
            ("root", serde_json::json!("/tmp/project/")),
            ("root", serde_json::json!("/tmp/project/../other")),
            ("root", serde_json::json!("/")),
            ("revision", serde_json::json!("A".repeat(64))),
            ("epoch", serde_json::json!("not-an-epoch")),
            ("conversation", serde_json::json!("jterm:task:v1:other")),
        ] {
            let mut invalid = encoded.clone();
            invalid[field] = value;
            let restored: ProjectTerminalTarget = serde_json::from_value(invalid).unwrap();
            assert!(restored.validate().is_err(), "{field}");
        }
        let mut unknown = encoded;
        unknown["input_allowed"] = serde_json::json!(true);
        assert!(serde_json::from_value::<ProjectTerminalTarget>(unknown).is_err());
    }

    #[test]
    fn project_writer_receipts_bind_live_identity_and_viewport_geometry() {
        let target = target();
        let mut snapshot = RuntimeSnapshot {
            cleanup_verified: false,
            id: target.conversation.clone(),
            state: RuntimeState::Attached,
            pid: 123,
            process_start: "fixture-process-birth".into(),
            epoch: target.epoch.clone(),
            event_sequence: 3,
            cols: 16,
            rows: 2,
            exit_code: None,
            detail: String::new(),
        };
        let terminal = jterm_engine::terminal::Terminal::new_host_viewport(2, 16).unwrap();
        let frame = jterm_protocol::engine_projection::from_engine(
            &terminal.frame().unwrap(),
            &target.epoch.replace('-', ""),
            7,
        )
        .unwrap();
        target
            .validate_attachment(&snapshot, &frame, 2, 16, 7)
            .unwrap();
        snapshot.state = RuntimeState::Exited;
        assert!(target
            .validate_attachment(&snapshot, &frame, 2, 16, 7)
            .is_err());
        snapshot.state = RuntimeState::Attached;
        snapshot.epoch = uuid::Uuid::new_v4().to_string();
        assert!(target
            .validate_attachment(&snapshot, &frame, 2, 16, 7)
            .is_err());
        snapshot.epoch = target.epoch.clone();
        assert!(target
            .validate_attachment(&snapshot, &frame, 2, 16, 8)
            .is_err());
        assert!(target
            .validate_attachment(&snapshot, &frame, 3, 16, 7)
            .is_err());
        let mut malformed = frame;
        malformed.rows[0].pop();
        assert!(target
            .validate_attachment(&snapshot, &malformed, 2, 16, 7)
            .is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn worker_admission_requires_same_process_birth_and_live_directory() {
        let directory = std::env::current_dir().unwrap().canonicalize().unwrap();
        let directory = directory.to_str().unwrap();
        let target = ProjectTerminalTarget::new(
            directory,
            &"a".repeat(64),
            &ConversationId("jterm:cli:v1:project-admission-test".into()),
            &uuid::Uuid::new_v4().to_string(),
        )
        .unwrap();
        let snapshot = RuntimeSnapshot {
            cleanup_verified: false,
            id: target.conversation.clone(),
            state: RuntimeState::Running,
            pid: std::process::id(),
            process_start: crate::agent_workspace::ownership::process_start(std::process::id())
                .unwrap(),
            epoch: target.epoch.clone(),
            event_sequence: 3,
            cols: 16,
            rows: 2,
            exit_code: None,
            detail: String::new(),
        };
        let admission = ProjectAttachmentAdmission {
            target,
            directory: directory.into(),
            pid: snapshot.pid,
            process_start: snapshot.process_start.clone(),
            mission: None,
        };
        admission.validate_runtime(&snapshot).unwrap();
        let mut changed = snapshot.clone();
        changed.process_start.push('0');
        assert!(admission.validate_runtime(&changed).is_err());
        changed = snapshot.clone();
        changed.epoch = uuid::Uuid::new_v4().to_string();
        assert!(admission.validate_runtime(&changed).is_err());
        changed = snapshot.clone();
        changed.cleanup_verified = true;
        assert!(admission.validate_runtime(&changed).is_err());
        let mut changed_directory = admission;
        changed_directory.directory.push_str("/elsewhere");
        assert!(changed_directory.validate_runtime(&snapshot).is_err());
    }
}
