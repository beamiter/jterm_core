use super::{
    canonical_epoch, normalize_project_working_set_root, valid_conversation, Inputs,
    ProjectMissionScope, ProjectWorkingSet, ProjectWorkingSetState,
};
use crate::agent_task::pinned_dir::PinnedDirectory;
use crate::agent_workspace::{ConversationId, ConversationKind, NativeSnapshot};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// An exact live native task selected from one reviewed host-side project.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectNativeTarget {
    root: String,
    revision: String,
    conversation: ConversationId,
    epoch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mission: Option<ProjectMissionScope>,
}

impl ProjectNativeTarget {
    pub fn new(
        root: &str,
        revision: &str,
        conversation: &ConversationId,
        epoch: &str,
    ) -> Result<Self, String> {
        if !valid_conversation(conversation)
            || !conversation.0.starts_with("jterm:task:v1:")
            || !canonical_epoch(epoch)
            || revision.len() != 64
            || !revision
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err("Select an exact running Agent from a reviewed project working set".into());
        }
        Ok(Self {
            root: normalize_project_working_set_root(root)?,
            revision: revision.into(),
            conversation: conversation.clone(),
            epoch: epoch.into(),
            mission: None,
        })
    }

    pub fn validate(&self) -> Result<(), String> {
        let checked = Self::new(&self.root, &self.revision, &self.conversation, &self.epoch)?;
        if checked.root != self.root {
            return Err("Use the reviewed canonical project root".into());
        }
        if let Some(mission) = &self.mission {
            mission.validate()?;
        }
        Ok(())
    }
    pub(in crate::agent_workspace) fn validate_mission(
        &self,
        store: &crate::agent_workspace::store::Store,
        snapshot: Option<&NativeSnapshot>,
    ) -> Result<(), String> {
        if let Some(mission) = &self.mission {
            mission.native(store, &self.root, &self.conversation, snapshot)?;
        }
        Ok(())
    }
    pub fn root(&self) -> &str {
        &self.root
    }
    pub fn conversation(&self) -> &ConversationId {
        &self.conversation
    }
    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    pub fn validate_snapshot(&self, snapshot: &NativeSnapshot) -> Result<(), String> {
        self.validate()?;
        if snapshot.id != self.conversation
            || snapshot
                .runtime_epoch
                .map(|value| value.to_string())
                .as_deref()
                != Some(&self.epoch)
            || !snapshot.is_running_native()
            || snapshot.interrupted
            || (!snapshot.task.repo_root.starts_with(&self.root)
                && snapshot.task.worktree_path != Path::new(&self.root))
        {
            return Err("The selected project Agent changed or is no longer running".into());
        }
        Ok(())
    }

    fn reviewed_worktree<'a>(&self, reviewed: &'a ProjectWorkingSet) -> Result<&'a str, String> {
        self.validate()?;
        if reviewed.root != self.root || reviewed.revision != self.revision {
            return Err(
                "The project working set changed. Review it again before connecting the Agent."
                    .into(),
            );
        }
        reviewed
            .entries
            .iter()
            .find(|entry| {
                entry.conversation == self.conversation
                    && entry.kind == ConversationKind::Task
                    && entry.state == ProjectWorkingSetState::Running
                    && entry.epoch.as_deref() == Some(self.epoch.as_str())
            })
            .and_then(|entry| entry.worktree.as_deref())
            .ok_or_else(|| "The selected Agent is no longer running in the reviewed project".into())
    }
}

pub(in crate::agent_workspace) struct ProjectNativeAdmission {
    pub target: ProjectNativeTarget,
    original: NativeSnapshot,
    directories: Vec<DirectoryIdentity>,
}

struct DirectoryIdentity {
    path: PathBuf,
    pinned: PinnedDirectory,
    dev: u64,
    ino: u64,
}
impl DirectoryIdentity {
    fn capture(path: &Path) -> Result<Self, String> {
        if path.canonicalize().map_err(|error| error.to_string())? != path {
            return Err("The reviewed Agent directory is no longer a physical path".into());
        }
        let pinned = PinnedDirectory::open(path)?;
        let metadata = std::fs::metadata(pinned.proc_path()).map_err(|error| error.to_string())?;
        Ok(Self {
            path: path.into(),
            pinned,
            dev: metadata.dev(),
            ino: metadata.ino(),
        })
    }
    fn validate(&self) -> Result<(), String> {
        let pinned =
            std::fs::metadata(self.pinned.proc_path()).map_err(|error| error.to_string())?;
        let current = std::fs::symlink_metadata(&self.path).map_err(|error| error.to_string())?;
        if !current.is_dir()
            || (current.dev(), current.ino()) != (self.dev, self.ino)
            || (pinned.dev(), pinned.ino()) != (self.dev, self.ino)
        {
            return Err(
                "An Agent project directory changed before connection. Review the project again."
                    .into(),
            );
        }
        Ok(())
    }
}

impl ProjectNativeAdmission {
    pub(in crate::agent_workspace) fn prepare(
        target: ProjectNativeTarget,
        original: NativeSnapshot,
        inputs: Inputs,
    ) -> Result<Self, String> {
        target.validate_snapshot(&original)?;
        let reviewed = inputs.observe()?;
        if Some(target.reviewed_worktree(&reviewed)?) != original.task.worktree_path.to_str() {
            return Err("The selected Agent worktree changed".into());
        }
        let directories = [
            Path::new(target.root()),
            &original.task.repo_root,
            &original.task.worktree_path,
        ]
        .into_iter()
        .map(DirectoryIdentity::capture)
        .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            target,
            original,
            directories,
        })
    }

    pub(in crate::agent_workspace) fn validate_current(
        &self,
        live: &NativeSnapshot,
        registered: &NativeSnapshot,
    ) -> Result<(), String> {
        self.target.validate_snapshot(live)?;
        for directory in &self.directories {
            directory.validate()?;
        }
        let old = &self.original;
        let lineage = |value: &NativeSnapshot| {
            value.id == old.id
                && value.incarnation == old.incarnation
                && value.task.id == old.task.id
                && value.task.repo_root == old.task.repo_root
                && value.task.worktree_path == old.task.worktree_path
                && value.task.branch == old.task.branch
                && value.task.base_commit == old.task.base_commit
                && value.namespace == old.namespace
        };
        if !lineage(live) || !lineage(registered) || registered.interrupted {
            return Err("The project Agent registration changed before connection. Review the project again.".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_project_target_requires_reviewed_exact_identity() {
        let valid = serde_json::json!({"root":"/tmp/project","revision":"a".repeat(64),"conversation":"jterm:task:v1:test","epoch":uuid::Uuid::new_v4().to_string()});
        serde_json::from_value::<ProjectNativeTarget>(valid.clone())
            .unwrap()
            .validate()
            .unwrap();
        for (field, value) in [
            ("root", serde_json::json!("/tmp/project/")),
            ("root", serde_json::json!("/")),
            ("revision", serde_json::json!("old")),
            ("conversation", serde_json::json!("jterm:cli:v1:test")),
            ("epoch", serde_json::json!("wrong")),
        ] {
            let mut invalid = valid.clone();
            invalid[field] = value;
            assert!(serde_json::from_value::<ProjectNativeTarget>(invalid)
                .unwrap()
                .validate()
                .is_err());
        }
        let mut invalid = valid;
        invalid["approve"] = serde_json::json!(true);
        assert!(serde_json::from_value::<ProjectNativeTarget>(invalid).is_err());
    }

    #[test]
    fn native_admission_rejects_stale_review_root_epoch_and_unrelated_task() {
        let id = ConversationId("jterm:task:v1:test".into());
        let epoch = uuid::Uuid::new_v4().to_string();
        let target =
            ProjectNativeTarget::new("/tmp/project", &"a".repeat(64), &id, &epoch).unwrap();
        let reviewed = ProjectWorkingSet {
            host_id: "test".into(),
            root: "/tmp/project".into(),
            revision: "a".repeat(64),
            truncated: false,
            entries: vec![super::super::ProjectWorkingSetEntry {
                conversation: id,
                kind: ConversationKind::Task,
                title: "task".into(),
                state: ProjectWorkingSetState::Running,
                epoch: Some(epoch),
                cwd: None,
                worktree: Some("/tmp/managed/worktree".into()),
            }],
        };
        assert_eq!(
            target.reviewed_worktree(&reviewed).unwrap(),
            "/tmp/managed/worktree"
        );
        let mut changed = reviewed.clone();
        changed.revision = "b".repeat(64);
        assert!(target.reviewed_worktree(&changed).is_err());
        changed = reviewed.clone();
        changed.root = "/tmp/other".into();
        assert!(target.reviewed_worktree(&changed).is_err());
        changed = reviewed.clone();
        changed.entries[0].epoch = Some(uuid::Uuid::new_v4().to_string());
        assert!(target.reviewed_worktree(&changed).is_err());
        changed = reviewed.clone();
        changed.entries[0].conversation = ConversationId("jterm:task:v1:other".into());
        assert!(target.reviewed_worktree(&changed).is_err());
        changed = reviewed;
        changed.entries[0].state = ProjectWorkingSetState::Interrupted;
        assert!(target.reviewed_worktree(&changed).is_err());
    }

    #[test]
    fn prepared_agent_directory_rejects_path_replacement() {
        let root = std::env::temp_dir().join(format!(
            "jterm-project-native-directory-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("worktree");
        std::fs::create_dir(&path).unwrap();
        let proof = DirectoryIdentity::capture(&path).unwrap();
        proof.validate().unwrap();
        std::fs::rename(&path, root.join("original")).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(proof.validate().is_err());
        std::fs::remove_dir(&path).unwrap();
        std::os::unix::fs::symlink(root.join("original"), &path).unwrap();
        assert!(DirectoryIdentity::capture(&path).is_err());
        assert!(proof.validate().is_err());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
