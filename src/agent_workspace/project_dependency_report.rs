//! Bounded observations of dependencies in registered Mission repositories.
use super::dependency_check::{inspect_project_dependencies, DependencyCheckState};
use super::WorkspaceMission;
use crate::agent_task::pinned_dir::PinnedDirectory;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{os::fd::AsFd, path::Path};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDependencyRepository {
    pub repository: String,
    pub state: DependencyCheckState,
    pub revision: String,
    pub issue_count: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDependencyReport {
    pub project_id: String,
    pub mission_revision: u64,
    pub revision: String,
    pub repositories: Vec<ProjectDependencyRepository>,
}

pub(super) fn mission_id_valid(id: &str) -> bool {
    id.strip_prefix("mission:")
        .and_then(|suffix| uuid::Uuid::parse_str(suffix).ok())
        .is_some_and(|parsed| parsed.to_string() == id["mission:".len()..])
}

pub(super) fn observe(mission: &WorkspaceMission) -> Result<ProjectDependencyReport, String> {
    mission.validate()?;
    let anchor = PinnedDirectory::open(Path::new("/"))?;
    let repositories = mission
        .repositories
        .iter()
        .map(|repository| {
            let name = repository.identity.full_name.to_ascii_lowercase();
            let Ok(path) = repository.path.strip_prefix("/") else {
                return unavailable(name);
            };
            let Ok(root) = anchor.open_beneath(path) else {
                return unavailable(name);
            };
            let check =
                inspect_project_dependencies(root.as_fd(), repository.required_core_pin.as_deref());
            let issue_count = if check.state == DependencyCheckState::Conflict {
                check.issues.len()
            } else {
                0
            };
            ProjectDependencyRepository {
                repository: name,
                state: check.state,
                revision: check.revision,
                issue_count,
            }
        })
        .collect::<Vec<_>>();
    let bytes = serde_json::to_vec(&(&mission.id, mission.revision, &repositories))
        .map_err(|error| error.to_string())?;
    Ok(ProjectDependencyReport {
        project_id: mission.id.clone(),
        mission_revision: mission.revision,
        revision: format!("{:x}", Sha256::digest(bytes)),
        repositories,
    })
}

fn unavailable(repository: String) -> ProjectDependencyRepository {
    ProjectDependencyRepository {
        repository,
        state: DependencyCheckState::Unavailable,
        revision: format!(
            "{:x}",
            Sha256::digest(b"mission dependency directory unavailable")
        ),
        issue_count: 0,
    }
}
