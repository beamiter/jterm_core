//! A private, read-only browser projection of one saved local Mission.
use jterm_core::agent_workspace::{
    local_host_id, normalize_project_working_set_root, ConversationKind, ProjectWorkingSet,
    WorkspaceClient, WorkspaceCommand, WorkspaceEvent, WorkspaceMission,
    WorkspaceMissionRepository, WorkspaceReply, WORKSPACE_MISSION_REPOSITORIES,
};
use serde::Serialize;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

const MAX_RESPONSE: usize = 8 * 1024 * 1024;

#[derive(Serialize)]
pub(super) struct Mission {
    id: String,
    revision: String,
    title: String,
    repositories: Vec<Repository>,
}

#[derive(Serialize)]
struct Repository {
    name: String,
    working_set: Option<ProjectWorkingSet>,
}

pub(super) fn valid_id(id: &str) -> bool {
    id.strip_prefix("mission:")
        .and_then(|value| uuid::Uuid::parse_str(value).ok().map(|id| (value, id)))
        .is_some_and(|(value, id)| id.to_string() == value)
}

fn physical_root(path: &Path) -> Result<String, String> {
    let value = path.to_str().ok_or("Mission directory is not UTF-8")?;
    let root = normalize_project_working_set_root(value)?;
    if root != value || !path.is_dir() || std::fs::canonicalize(path).ok().as_deref() != Some(path)
    {
        return Err("Mission directory must be its exact physical absolute path".into());
    }
    Ok(root)
}

fn checked_mission(state: &Path, id: &str) -> Result<WorkspaceMission, String> {
    let mission = WorkspaceClient::read_existing_mission(state, id)?;
    if mission.id != id || !valid_id(&mission.id) {
        return Err("Workspace returned a different Mission".into());
    }
    mission.validate()?;
    Ok(mission)
}

fn filter_tasks(snapshot: &mut ProjectWorkingSet, repository: &WorkspaceMissionRepository) {
    // This is a display projection, not a replacement authority snapshot.
    // Preserve the validated original revision for the existing attach tuple;
    // the host must recheck that original snapshot and the saved task run.
    snapshot.entries.retain(|entry| {
        entry.kind != ConversationKind::Task
            || repository
                .tasks
                .iter()
                .any(|task| task.conversation == entry.conversation)
    });
}

fn unchanged(before: &WorkspaceMission, after: &WorkspaceMission) -> Result<(), String> {
    if before != after {
        return Err("Mission changed during browser review; read it again".into());
    }
    Ok(())
}

pub(super) fn read(state: &Path, id: &str) -> Result<Mission, String> {
    if !state.is_absolute() || !valid_id(id) {
        return Err(
            "Choose an absolute local state directory and canonical Mission identity".into(),
        );
    }
    let mission = checked_mission(state, id)?;
    if mission.repositories.len() > WORKSPACE_MISSION_REPOSITORIES {
        return Err("Mission has too many repositories".into());
    }
    let client = WorkspaceClient::for_existing_state_dir(state);
    let mut repositories: Vec<_> = mission
        .repositories
        .iter()
        .map(|repository| Repository {
            name: repository.identity.full_name.clone(),
            working_set: None,
        })
        .collect();
    let mut pending = Vec::new();
    for (index, repository) in mission.repositories.iter().enumerate() {
        if let Ok(root) = physical_root(&repository.path) {
            if let Ok(request) =
                client.send(WorkspaceCommand::InspectProjectWorkingSet { root: root.clone() })
            {
                pending.push((request, index, root));
            }
        }
    }
    let host = local_host_id();
    let deadline = Instant::now() + Duration::from_secs(6);
    while !pending.is_empty() && Instant::now() < deadline {
        for WorkspaceEvent::Reply { request_id, result } in client.poll() {
            let Some(position) = pending
                .iter()
                .position(|(request, _, _)| *request == request_id)
            else {
                continue;
            };
            let (_, index, root) = pending.swap_remove(position);
            if let Ok(WorkspaceReply::ProjectWorkingSet { mut snapshot }) = result {
                if snapshot.validate_for(&host, &root).is_ok() {
                    filter_tasks(&mut snapshot, &mission.repositories[index]);
                    repositories[index].working_set = Some(*snapshot);
                }
            }
        }
        if !pending.is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    for (repository, saved) in repositories.iter_mut().zip(&mission.repositories) {
        if repository.working_set.as_ref().is_some_and(|snapshot| {
            physical_root(&saved.path).as_deref() != Ok(snapshot.root.as_str())
        }) {
            repository.working_set = None;
        }
    }
    unchanged(&mission, &checked_mission(state, id)?)?;
    Ok(Mission {
        id: mission.id,
        revision: mission.revision.to_string(),
        title: mission.title,
        repositories,
    })
}

pub(super) fn write(mission: &Mission, mut output: impl Write) -> Result<(), ()> {
    let mut encoded = serde_json::to_vec(mission).map_err(|_| ())?;
    encoded.push(b'\n');
    if encoded.len() > MAX_RESPONSE {
        return Err(());
    }
    output.write_all(&encoded).map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jterm_core::agent_task::TaskId;
    use jterm_core::agent_workspace::{
        ConversationId, ProjectWorkingSetEntry, ProjectWorkingSetState, WorkspaceMissionTaskRef,
    };
    use sha2::{Digest, Sha256};

    #[test]
    fn mission_identity_is_canonical_and_output_contains_only_projection_fields() {
        let id = "mission:01234567-89ab-cdef-0123-456789abcdef";
        assert!(valid_id(id));
        for invalid in [
            "mission:0123456789abcdef0123456789abcdef",
            "MISSION:01234567-89ab-cdef-0123-456789abcdef",
            "mission:01234567-89AB-cdef-0123-456789abcdef",
            "mission:",
        ] {
            assert!(!valid_id(invalid));
        }
        let mission = Mission {
            id: id.into(),
            revision: u64::MAX.to_string(),
            title: "Saved Mission".into(),
            repositories: vec![Repository {
                name: "owner/unavailable".into(),
                working_set: None,
            }],
        };
        let mut bytes = Vec::new();
        write(&mission, &mut bytes).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 4);
        assert_eq!(value["revision"], u64::MAX.to_string());
        assert_eq!(
            value["repositories"][0],
            serde_json::json!({"name":"owner/unavailable","working_set":null})
        );
        assert_eq!(bytes.last(), Some(&b'\n'));
        assert_eq!(bytes.iter().filter(|byte| **byte == b'\n').count(), 1);
    }

    #[test]
    fn physical_nested_repository_refuses_aliases_and_unavailable_paths() {
        let root = std::env::temp_dir().join(format!("browser-mission-{}", uuid::Uuid::new_v4()));
        let directory = root.join("repo/nested");
        std::fs::create_dir_all(&directory).unwrap();
        let directory = std::fs::canonicalize(directory).unwrap();
        assert_eq!(
            physical_root(&directory).unwrap(),
            directory.to_str().unwrap()
        );
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&directory, &alias).unwrap();
        for path in [
            alias,
            root.join("missing"),
            root.join("repo/../repo/nested"),
            std::path::PathBuf::from("relative"),
            std::path::PathBuf::from("/"),
        ] {
            assert!(physical_root(&path).is_err());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn task_projection_preserves_the_original_revision_and_only_exact_saved_links() {
        let task_id = TaskId::new();
        let linked = ConversationId(format!(
            "jterm:task:v1:{}",
            serde_json::to_string(&("host", "namespace", task_id.to_string())).unwrap()
        ));
        let mut repository = WorkspaceMissionRepository::new("owner/repo", "/repo").unwrap();
        repository.tasks.push(WorkspaceMissionTaskRef {
            conversation: linked.clone(),
            task_id,
            run_id: "run".into(),
            source_sequence: 1,
        });
        let mut snapshot = ProjectWorkingSet {
            host_id: "host".into(),
            root: "/repo".into(),
            revision: String::new(),
            truncated: true,
            entries: vec![
                ProjectWorkingSetEntry {
                    conversation: ConversationId("jterm:cli:v1:terminal".into()),
                    kind: ConversationKind::Cli,
                    title: "Terminal".into(),
                    state: ProjectWorkingSetState::Unconfirmed,
                    epoch: None,
                    cwd: None,
                    worktree: None,
                },
                ProjectWorkingSetEntry {
                    conversation: linked.clone(),
                    kind: ConversationKind::Task,
                    title: "Linked task".into(),
                    state: ProjectWorkingSetState::Saved,
                    epoch: None,
                    cwd: None,
                    worktree: Some("/worktree/linked".into()),
                },
                ProjectWorkingSetEntry {
                    conversation: ConversationId("jterm:task:v1:other".into()),
                    kind: ConversationKind::Task,
                    title: "Other task".into(),
                    state: ProjectWorkingSetState::Saved,
                    epoch: None,
                    cwd: None,
                    worktree: Some("/worktree/other".into()),
                },
            ],
        };
        snapshot
            .entries
            .sort_by(|a, b| a.conversation.cmp(&b.conversation));
        snapshot.revision = format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&(
                    &snapshot.host_id,
                    &snapshot.root,
                    &snapshot.entries,
                    snapshot.truncated
                ))
                .unwrap()
            )
        );
        snapshot.validate_for("host", "/repo").unwrap();
        let revision = snapshot.revision.clone();
        filter_tasks(&mut snapshot, &repository);
        assert_eq!(snapshot.revision, revision);
        assert!(snapshot.truncated);
        assert_eq!(snapshot.entries.len(), 2);
        assert!(snapshot
            .entries
            .iter()
            .any(|entry| entry.conversation == linked));
        assert!(snapshot
            .entries
            .iter()
            .any(|entry| entry.kind == ConversationKind::Cli));
        assert!(
            snapshot.validate_for("host", "/repo").is_err(),
            "projection retains the original attach revision rather than forging a new one"
        );
    }

    #[test]
    fn changed_mission_and_oversized_output_are_rejected_before_publication() {
        let mission = WorkspaceMission::new("Saved Mission", "Private goal");
        let mut changed = mission.clone();
        changed.revision += 1;
        assert!(unchanged(&mission, &changed).is_err());
        changed = mission.clone();
        changed.title.push_str(" changed");
        assert!(unchanged(&mission, &changed).is_err());
        let oversized = Mission {
            id: mission.id,
            revision: "1".into(),
            title: "x".repeat(MAX_RESPONSE),
            repositories: Vec::new(),
        };
        let mut output = Vec::new();
        assert!(write(&oversized, &mut output).is_err());
        assert!(output.is_empty());
    }
}
