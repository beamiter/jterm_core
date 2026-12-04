//! A read-only observation of an existing owner's project working set.
mod cwd;
mod native;
mod terminal;
pub(super) use native::ProjectNativeAdmission;
pub use native::ProjectNativeTarget;
pub(super) use terminal::{ProjectAttachmentAdmission, ProjectTerminalTarget as PreviewTarget};
pub use terminal::{ProjectTerminalSnapshot, ProjectTerminalTarget};

use super::host::RuntimeHandle;
use super::native_host::NativeManager;
use super::store::Store;
use super::{
    local_host_id, ConversationId, ConversationKind, NativeSnapshot, RuntimeSnapshot,
    WorkspaceMission, WorkspaceMissionRepository,
};
use super::{WorkspaceCommand, WorkspaceReply};
use crate::review_input;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

const PATH_BYTES: usize = 4096;
const TITLE_BYTES: usize = 256;
const CONVERSATION_BYTES: usize = 8192;
pub(super) const MAX_ENTRIES: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProjectMissionScope {
    id: String,
    revision: String,
}

impl ProjectMissionScope {
    fn validate(&self) -> Result<u64, String> {
        let valid_id = self.id.strip_prefix("mission:").is_some_and(|id| {
            uuid::Uuid::parse_str(id).is_ok_and(|parsed| parsed.to_string() == id)
        });
        let revision = self
            .revision
            .parse::<u64>()
            .ok()
            .filter(|revision| *revision != 0 && revision.to_string() == self.revision);
        if !valid_id {
            return Err("Select an exact saved Mission identity".into());
        }
        revision.ok_or_else(|| "Select a canonical positive Mission revision".into())
    }

    fn repository<'a>(
        &self,
        mission: &'a WorkspaceMission,
        root: &str,
    ) -> Result<&'a WorkspaceMissionRepository, String> {
        let revision = self.validate()?;
        mission.validate()?;
        if mission.id != self.id || mission.revision != revision {
            return Err("Mission changed; review its current repositories again".into());
        }
        let root = Path::new(root);
        if root.canonicalize().map_err(|error| error.to_string())? != root {
            return Err("Use the Mission repository's canonical physical directory".into());
        }
        mission
            .repositories
            .iter()
            .find(|repository| repository.path == root)
            .ok_or_else(|| "The selected directory is outside the saved Mission".into())
    }

    fn native(
        &self,
        store: &Store,
        root: &str,
        conversation: &ConversationId,
        snapshot: Option<&NativeSnapshot>,
    ) -> Result<(), String> {
        self.validate()?;
        let mission = store.read_mission(&self.id)?;
        let repository = self.repository(&mission, root)?;
        let linked = repository.tasks.iter().any(|task| {
            task.conversation == *conversation
                && snapshot.is_none_or(|snapshot| {
                    task.task_id == snapshot.task.id
                        && task.run_id == snapshot.incarnation
                        && task.source_sequence <= snapshot.sequence
                        && snapshot.id == *conversation
                        && (snapshot.task.repo_root == Path::new(root)
                            || snapshot.task.worktree_path == Path::new(root))
                })
        });
        if !linked {
            return Err("The selected Agent run is outside the saved Mission repository".into());
        }
        Ok(())
    }

    fn admission(&self, store: &Store, root: &str) -> Result<MissionAdmission, String> {
        self.validate()?;
        let mission = store.read_mission(&self.id)?;
        self.repository(&mission, root)?;
        Ok(MissionAdmission {
            scope: self.clone(),
            database: store.mission_database_path(),
            root: root.into(),
        })
    }
}

/// Host-derived scope rechecked in the PTY worker immediately before lease installation.
pub(super) struct MissionAdmission {
    scope: ProjectMissionScope,
    database: PathBuf,
    root: String,
}

impl MissionAdmission {
    pub(super) fn validate_current(&self) -> Result<(), String> {
        let mission = Store::read_existing_mission(&self.database, &self.scope.id)?;
        self.scope.repository(&mission, &self.root)?;
        Ok(())
    }
}

pub(super) enum Inspection {
    WorkingSet(Inputs),
    Terminal(terminal::Preview),
}

impl Inspection {
    pub(super) fn capture(
        command: &WorkspaceCommand,
        store: &Store,
        native: &NativeManager,
        runtimes: &HashMap<ConversationId, RuntimeHandle>,
    ) -> Result<Self, String> {
        match command {
            WorkspaceCommand::InspectProjectWorkingSet { root } => {
                Inputs::capture(root, store, native, runtimes).map(Self::WorkingSet)
            }
            WorkspaceCommand::InspectProjectTerminal {
                root,
                revision,
                conversation,
                epoch,
            } => {
                let target = PreviewTarget::new(root, revision, conversation, epoch)?;
                let runtime = runtimes
                    .get(conversation)
                    .cloned()
                    .ok_or("The selected project terminal is unavailable")?;
                let inputs = Inputs::capture(root, store, native, runtimes)?;
                Ok(Self::Terminal(terminal::Preview {
                    target,
                    runtime,
                    inputs,
                }))
            }
            _ => Err("Expected a read-only project inspection".into()),
        }
    }

    pub(super) fn observe(self) -> Result<WorkspaceReply, String> {
        match self {
            Self::WorkingSet(inputs) => {
                inputs
                    .observe()
                    .map(|snapshot| WorkspaceReply::ProjectWorkingSet {
                        snapshot: Box::new(snapshot),
                    })
            }
            Self::Terminal(preview) => {
                preview
                    .observe()
                    .map(|snapshot| WorkspaceReply::ProjectTerminal {
                        snapshot: Box::new(snapshot),
                    })
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectWorkingSetState {
    Running,
    Interrupted,
    Saved,
    Busy,
    Unconfirmed,
}

impl ProjectWorkingSetState {
    fn priority(self) -> u8 {
        match self {
            Self::Running => 0,
            Self::Busy => 1,
            Self::Interrupted => 2,
            Self::Unconfirmed => 3,
            Self::Saved => 4,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectWorkingSetEntry {
    pub conversation: ConversationId,
    pub kind: ConversationKind,
    pub title: String,
    pub state: ProjectWorkingSetState,
    pub epoch: Option<String>,
    /// Observed in the owning PTY process on this host.
    pub cwd: Option<String>,
    /// The host's registered worktree for a native task.
    pub worktree: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectWorkingSet {
    pub host_id: String,
    pub root: String,
    pub revision: String,
    pub entries: Vec<ProjectWorkingSetEntry>,
    pub truncated: bool,
}

impl ProjectWorkingSet {
    fn fingerprint(&self) -> Result<String, String> {
        let bytes = serde_json::to_vec(&(&self.host_id, &self.root, &self.entries, self.truncated))
            .map_err(|err| err.to_string())?;
        Ok(format!("{:x}", Sha256::digest(bytes)))
    }

    /// Bind the observation to the requested physical root and owning host.
    pub fn validate_for(&self, expected_host: &str, root: &str) -> Result<(), String> {
        let expected_root = normalize_project_working_set_root(root)?;
        if expected_host.len() > 128
            || review_input::validate(expected_host).is_err()
            || self.host_id != expected_host
            || self.root != expected_root
            || self.entries.len() > MAX_ENTRIES
            || !self
                .entries
                .windows(2)
                .all(|pair| pair[0].conversation < pair[1].conversation)
            || !self
                .entries
                .iter()
                .all(|entry| entry_is_valid(entry, Path::new(&self.root)))
            || self.revision != self.fingerprint()?
        {
            return Err("Workspace returned an invalid or foreign project working set".into());
        }
        Ok(())
    }
}

fn entry_is_valid(entry: &ProjectWorkingSetEntry, root: &Path) -> bool {
    use ProjectWorkingSetState::{Busy, Interrupted, Running, Saved, Unconfirmed};
    if !valid_conversation(&entry.conversation)
        || !entry.conversation.0.starts_with(match entry.kind {
            ConversationKind::Cli => "jterm:cli:v1:",
            ConversationKind::Task => "jterm:task:v1:",
            ConversationKind::Api => return false,
        })
        || entry.title.len() > TITLE_BYTES
        || review_input::validate(&entry.title).is_err()
        || match (entry.state, entry.epoch.as_deref()) {
            (Running, Some(epoch)) => !canonical_epoch(epoch),
            (Running, None) | (_, Some(_)) => true,
            (_, None) => false,
        }
    {
        return false;
    }
    match (entry.kind, entry.state) {
        (ConversationKind::Cli, Running) => {
            entry.worktree.is_none()
                && entry
                    .cwd
                    .as_deref()
                    .is_some_and(|cwd| valid_physical_path(cwd) && Path::new(cwd).starts_with(root))
        }
        (ConversationKind::Cli, Unconfirmed) => entry.cwd.is_none() && entry.worktree.is_none(),
        (ConversationKind::Task, Running | Busy | Interrupted | Saved) => {
            entry.cwd.is_none() && entry.worktree.as_deref().is_some_and(valid_physical_path)
        }
        _ => false,
    }
}

fn valid_conversation(id: &ConversationId) -> bool {
    id.0.len() <= CONVERSATION_BYTES && review_input::validate(&id.0).is_ok()
}

fn canonical_epoch(epoch: &str) -> bool {
    uuid::Uuid::parse_str(epoch).is_ok_and(|uuid| uuid.to_string() == epoch)
}

fn valid_physical_path(path: &str) -> bool {
    normalize_path(path).is_ok_and(|normalized| normalized == path)
}

fn normalize_path(path: &str) -> Result<String, String> {
    let value = Path::new(path);
    if path.len() > PATH_BYTES
        || !value.is_absolute()
        || review_input::validate(path).is_err()
        || value
            .components()
            .any(|part| !matches!(part, Component::RootDir | Component::Normal(_)))
    {
        return Err("Use a bounded absolute directory on the owning Workspace host".into());
    }
    let normalized: PathBuf = value.components().collect();
    normalized
        .into_os_string()
        .into_string()
        .map_err(|_| "Project directory is not UTF-8".into())
}

/// Normalize the host-side physical project root without opening any path
/// supplied by a client.
pub fn normalize_project_working_set_root(root: &str) -> Result<String, String> {
    let root = normalize_path(root)?;
    if root == "/" {
        return Err("Choose a project directory below the filesystem root".into());
    }
    Ok(root)
}

pub(super) struct TaskObservation {
    pub id: ConversationId,
    pub title: String,
    pub repository: String,
    pub worktree: String,
    pub interrupted: bool,
    pub busy: bool,
}

struct TerminalObservation {
    runtime: RuntimeSnapshot,
    title: String,
    recorded_cwd: String,
}

pub(super) struct Inputs {
    root: String,
    terminals: Vec<TerminalObservation>,
    tasks: Vec<ProjectWorkingSetEntry>,
    truncated: bool,
}

impl Inputs {
    pub(super) fn capture(
        root: &str,
        store: &Store,
        native: &NativeManager,
        runtimes: &HashMap<ConversationId, RuntimeHandle>,
    ) -> Result<Self, String> {
        let root = normalize_project_working_set_root(root)?;
        let mut terminals = Vec::new();
        for runtime in runtimes.values() {
            let runtime = runtime.snapshot.lock().clone();
            if runtime.is_running_cli() {
                if let Some(row) = store.row(&runtime.id)?.filter(|row| !row.archived) {
                    terminals.push(TerminalObservation {
                        runtime,
                        title: display_title(&row.title, "Terminal"),
                        recorded_cwd: row.cwd,
                    });
                }
            }
        }
        let observed = store.project_working_tasks(&root, MAX_ENTRIES + 1)?;
        let mut truncated = observed.len() > MAX_ENTRIES;
        let tasks = observed
            .into_iter()
            .take(MAX_ENTRIES)
            .filter_map(|task| {
                if !valid_physical_path(&task.repository)
                    || (!Path::new(&task.repository).starts_with(&root) && task.worktree != root)
                    || !valid_physical_path(&task.worktree)
                    || !valid_conversation(&task.id)
                {
                    truncated = true;
                    return None;
                }
                let epoch = native.project_working_epoch(&task.id);
                let state = if task.interrupted {
                    ProjectWorkingSetState::Interrupted
                } else if epoch.is_some() {
                    ProjectWorkingSetState::Running
                } else if task.busy {
                    ProjectWorkingSetState::Busy
                } else {
                    ProjectWorkingSetState::Saved
                };
                Some(ProjectWorkingSetEntry {
                    conversation: task.id,
                    kind: ConversationKind::Task,
                    title: display_title(&task.title, "Task"),
                    state,
                    epoch: epoch
                        .filter(|_| state == ProjectWorkingSetState::Running)
                        .map(|value| value.to_string()),
                    cwd: None,
                    worktree: Some(task.worktree),
                })
            })
            .collect();
        Ok(Self {
            root,
            terminals,
            tasks,
            truncated,
        })
    }

    pub(super) fn observe(self) -> Result<ProjectWorkingSet, String> {
        let Self {
            root,
            terminals,
            tasks,
            mut truncated,
        } = self;
        let mut entries = Vec::new();
        for terminal in terminals {
            let cwd = cwd::live_runtime_cwd(&terminal.runtime);
            let (state, epoch, cwd) = match cwd {
                Some(cwd) if valid_physical_path(&cwd) && Path::new(&cwd).starts_with(&root) => {
                    if canonical_epoch(&terminal.runtime.epoch) {
                        (
                            ProjectWorkingSetState::Running,
                            Some(terminal.runtime.epoch),
                            Some(cwd),
                        )
                    } else {
                        (ProjectWorkingSetState::Unconfirmed, None, None)
                    }
                }
                None if valid_physical_path(&terminal.recorded_cwd)
                    && Path::new(&terminal.recorded_cwd).starts_with(&root) =>
                {
                    (ProjectWorkingSetState::Unconfirmed, None, None)
                }
                _ => continue,
            };
            if !valid_conversation(&terminal.runtime.id) {
                truncated = true;
                continue;
            }
            entries.push(ProjectWorkingSetEntry {
                conversation: terminal.runtime.id,
                kind: ConversationKind::Cli,
                title: terminal.title,
                state,
                epoch,
                cwd,
                worktree: None,
            });
        }
        entries.extend(tasks);
        // Keep live entries first when the bound is reached, independently of
        // HashMap iteration order. Fingerprint the final list by identity.
        if entries.len() > MAX_ENTRIES {
            entries.sort_unstable_by(|a, b| {
                a.state
                    .priority()
                    .cmp(&b.state.priority())
                    .then_with(|| a.conversation.cmp(&b.conversation))
            });
            entries.truncate(MAX_ENTRIES);
            truncated = true;
        }
        entries.sort_unstable_by(|a, b| a.conversation.cmp(&b.conversation));
        let mut snapshot = ProjectWorkingSet {
            host_id: local_host_id(),
            root,
            revision: String::new(),
            entries,
            truncated,
        };
        snapshot.revision = snapshot.fingerprint()?;
        Ok(snapshot)
    }
}

fn display_title(value: &str, fallback: &str) -> String {
    let value = review_input::safe_inline_display(value, TITLE_BYTES);
    if value.trim().is_empty() {
        fallback.into()
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mission_scope_requires_exact_canonical_identity_and_decimal_revision() {
        let id = format!("mission:{}", uuid::Uuid::new_v4());
        let valid = serde_json::json!({"id":id,"revision":"1"});
        assert_eq!(
            serde_json::from_value::<ProjectMissionScope>(valid.clone())
                .unwrap()
                .validate()
                .unwrap(),
            1
        );
        for revision in ["", "0", "01", "+1", "1 ", "-1", "18446744073709551616"] {
            let mut value = valid.clone();
            value["revision"] = serde_json::json!(revision);
            assert!(serde_json::from_value::<ProjectMissionScope>(value)
                .unwrap()
                .validate()
                .is_err());
        }
        for malformed in [
            "mission:other",
            "other",
            "mission:00000000000000000000000000000000",
        ] {
            let mut value = valid.clone();
            value["id"] = serde_json::json!(malformed);
            assert!(serde_json::from_value::<ProjectMissionScope>(value)
                .unwrap()
                .validate()
                .is_err());
        }
        let mut value = valid.clone();
        value["revision"] = serde_json::json!(1);
        assert!(serde_json::from_value::<ProjectMissionScope>(value).is_err());
        let mut value = valid;
        value["root"] = serde_json::json!("/foreign");
        assert!(serde_json::from_value::<ProjectMissionScope>(value).is_err());
    }

    #[test]
    fn host_roots_are_absolute_bounded_and_component_normalized() {
        assert_eq!(
            normalize_project_working_set_root("/home/alice/repo/").unwrap(),
            "/home/alice/repo"
        );
        for invalid in [
            "/",
            "//",
            "../repo",
            "repo",
            "/repo/../other",
            "/repo\nproof",
            "/repo\u{202e}",
        ] {
            assert!(
                normalize_project_working_set_root(invalid).is_err(),
                "{invalid:?}"
            );
        }
        assert!(!Path::new("/home/alice/repository/src").starts_with("/home/alice/repo"));
    }

    fn observation() -> ProjectWorkingSet {
        let mut snapshot = ProjectWorkingSet {
            host_id: "owner-host".into(),
            root: "/tmp/project".into(),
            revision: String::new(),
            entries: vec![ProjectWorkingSetEntry {
                conversation: ConversationId("jterm:cli:v1:example".into()),
                kind: ConversationKind::Cli,
                title: "Workspace terminal".into(),
                state: ProjectWorkingSetState::Running,
                epoch: Some(uuid::Uuid::nil().to_string()),
                cwd: Some("/tmp/project/src".into()),
                worktree: None,
            }],
            truncated: false,
        };
        snapshot.revision = snapshot.fingerprint().unwrap();
        snapshot
    }

    #[test]
    fn even_a_well_formed_snapshot_cannot_match_a_foreign_host_or_root() {
        let mut snapshot = observation();
        assert!(snapshot.validate_for("owner-host", "/tmp/project/").is_ok());
        assert!(snapshot.validate_for("other-host", "/tmp/project").is_err());
        assert!(snapshot
            .validate_for("owner-host", "/tmp/project-other")
            .is_err());
        snapshot.truncated = true;
        assert!(snapshot.validate_for("owner-host", "/tmp/project").is_err());
    }

    #[test]
    fn a_fingerprint_does_not_make_a_foreign_path_or_stale_epoch_valid() {
        let mut snapshot = observation();
        snapshot.entries[0].cwd = Some("/tmp/project-sibling/src".into());
        snapshot.revision = snapshot.fingerprint().unwrap();
        assert!(snapshot.validate_for("owner-host", "/tmp/project").is_err());
        snapshot.entries[0].cwd = None;
        snapshot.entries[0].state = ProjectWorkingSetState::Unconfirmed;
        snapshot.revision = snapshot.fingerprint().unwrap();
        assert!(snapshot.validate_for("owner-host", "/tmp/project").is_err());
        snapshot.entries[0].epoch = None;
        snapshot.revision = snapshot.fingerprint().unwrap();
        assert!(snapshot.validate_for("owner-host", "/tmp/project").is_ok());
    }
}
