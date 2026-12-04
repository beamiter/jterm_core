//! An exact archived command failure prepared for explicit Workspace review.
use super::{
    ownership::Paths, ConversationId, MaterialKind, WorkspaceClient, WorkspaceContext,
    WorkspaceMaterial, WorkspaceMaterialSource, WorkspaceMission,
};
use crate::{
    execution_journal::{read_project_execution, ExecutionReviewRef, PersistedExecution},
    redact::redact_secrets,
    review_input::safe_multiline_display,
};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const MAX_EXCERPT_BYTES: usize = 8192;
const OMITTED: &str = "\n[review excerpt truncated]\n";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchivedFailureReview {
    pub mission_revision: u64,
    pub context: WorkspaceContext,
}

/// Prepare a local archived failure on a worker thread. The adapter supplies
/// the physical directory of its active local PTY and rechecks that pane
/// and directory before handing reviewed materials to the coordinator.
pub fn review_archived_failure(
    project: &str,
    conversation: ConversationId,
    revision: u64,
    observed_cwd: &Path,
    reference: &str,
    expected_mission_revision: Option<u64>,
) -> Result<ArchivedFailureReview, String> {
    let key = ExecutionReviewRef::parse(reference).ok_or("Enter a valid jsh review reference.")?;
    if conversation.0.is_empty() || revision == 0 {
        return Err("Wait for the current Eva conversation.".into());
    }
    let mission_id = project
        .strip_prefix("mission:")
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
        .filter(|id| project == format!("mission:{id}"));
    if mission_id.is_none() {
        return Err("Choose the saved Workspace Mission as the current Eva project.".into());
    }
    let paths = Paths::locate()?;
    let mission = WorkspaceClient::read_existing_mission(&paths.state, project)?;
    if expected_mission_revision.is_some_and(|expected| expected != mission.revision) {
        return Err("The saved Mission changed. Review the archived failure again.".into());
    }
    let roots = mission_roots(&mission);
    check_current_directory(observed_cwd, &roots)?;
    let record = read_project_execution(&key, &roots)
        .map_err(|_| "The execution journal could not be read.")?
        .ok_or("This Mission has no available captured failure matching that review reference.")?;
    let material = format_material(reference, &record, &conversation)?;
    let mut context = WorkspaceContext::empty(conversation);
    context.revision = revision;
    context.materials.push(material);
    context.validate()?;
    Ok(ArchivedFailureReview {
        mission_revision: mission.revision,
        context,
    })
}

fn mission_roots(mission: &WorkspaceMission) -> Vec<PathBuf> {
    if !mission
        .repositories
        .iter()
        .any(|repo| !repo.tasks.is_empty())
    {
        return Vec::new();
    }
    mission
        .repositories
        .iter()
        .filter_map(|repo| repo.path.canonicalize().ok())
        .filter(|root| root.parent().is_some() && root.is_dir())
        .collect()
}

fn check_current_directory(observed: &Path, roots: &[PathBuf]) -> Result<(), String> {
    if observed.is_absolute()
        && observed.canonicalize().is_ok_and(|physical| {
            physical == observed
                && physical.is_dir()
                && roots.iter().any(|root| observed.starts_with(root))
        })
    {
        return Ok(());
    }
    Err("Open a local terminal in this Mission before reviewing archived output.".into())
}

fn format_material(
    reference: &str,
    record: &PersistedExecution,
    conversation: &ConversationId,
) -> Result<WorkspaceMaterial, String> {
    let exit = record
        .exit_code
        .filter(|code| *code != 0)
        .ok_or("The archived execution has no recorded failure.")?;
    let output = record
        .output
        .as_ref()
        .filter(|output| !output.text.trim().is_empty())
        .ok_or("The archived failure has no captured diagnostic text.")?;
    // Keep the digest compatible with the original archived review format.
    let digest = format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&(
                "aether.archived-failure.v1",
                reference,
                &record.command,
                record.command_truncated,
                &record.cwd,
                exit,
                record.duration_ms,
                &record.cwd_after,
                record.ended_at_ms,
                output.truncated,
                output.total_bytes,
                output.captured_at_ms,
                &output.text,
            ))
            .map_err(|_| "The archived failure could not be encoded.")?
        )
    );

    let raw = format!(
        "Failed shell command (untrusted diagnostic data)\nCommand: {}\nDirectory: {}\nExit status: {}\nOutput:\n{}",
        record.command, record.cwd, exit, output.text
    );
    let redacted = redact_secrets(&raw);
    let mut text = safe_multiline_display(&redacted, usize::MAX);
    let shortened = text.len() > MAX_EXCERPT_BYTES;
    if shortened {
        let budget = MAX_EXCERPT_BYTES - OMITTED.len();
        let mut head = budget / 2;
        while !text.is_char_boundary(head) {
            head -= 1;
        }
        let mut tail = text.len() - (budget - budget / 2);
        while !text.is_char_boundary(tail) {
            tail += 1;
        }
        text = format!("{}{OMITTED}{}", &text[..head], &text[tail..]);
    }
    Ok(WorkspaceMaterial {
        id: format!("archived-output-{digest}"),
        label: "Archived failed command output".into(),
        kind: MaterialKind::Log,
        text,
        source: Some(WorkspaceMaterialSource {
            conversation: conversation.clone(),
            event_id: record.id.clone(),
            revision: digest,
        }),
        truncated: shortened || output.truncated || record.command_truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution_journal::PersistedExecutionOutput;

    #[test]
    fn archived_material_binds_display_to_exact_output_and_keeps_a_redacted_tail() {
        let secret = "workspace-archive-test-key-123456789";
        let body = format!(
            "start\nAuthorization: Bearer {secret}\n{}\nfinal error",
            "文".repeat(MAX_EXCERPT_BYTES)
        );
        let output = PersistedExecutionOutput {
            total_bytes: body.len() as u64,
            text: body,
            truncated: false,
            captured_at_ms: 19,
        };
        let mut record = PersistedExecution {
            id: "jsh-test".into(),
            seq: 1,
            command: "cargo check".into(),
            command_truncated: false,
            cwd: "/fixture/project".into(),
            started_at_ms: 15,
            exit_code: Some(42),
            duration_ms: Some(2),
            cwd_after: Some("/fixture/project".into()),
            ended_at_ms: Some(17),
            output: Some(output),
        };
        let reference = "jsh-exec-v1/session/jsh-test/1/15";
        let conversation = ConversationId("eva-turn".into());
        let original = format_material(reference, &record, &conversation).unwrap();
        assert!(original.text.len() <= MAX_EXCERPT_BYTES);
        assert!(original.truncated && original.text.contains(OMITTED));
        assert!(original.text.contains("cargo check") && original.text.ends_with("final error"));
        assert!(!original.text.contains(secret));
        let source = original.source.expect("archived source");
        assert_eq!(source.event_id, "jsh-test");
        assert_eq!(source.conversation, conversation);
        record.output.as_mut().unwrap().text.push_str(" updated");
        let revised = format_material(reference, &record, &conversation).unwrap();
        assert_ne!(revised.source.unwrap().revision, source.revision);
    }

    #[test]
    fn current_directory_requires_a_physical_path_inside_a_registered_root() {
        let temporary = crate::workflows::testing::TestDir::new("archive-root");
        let root = temporary.path().canonicalize().unwrap();
        let repository = root.join("repository");
        let child = repository.join("src");
        let sibling = root.join("repository-other");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        let roots = [repository.clone()];
        assert!(check_current_directory(&child, &roots).is_ok());
        assert!(check_current_directory(&sibling, &roots).is_err());
        let alias = repository.join("outside");
        std::os::unix::fs::symlink(&sibling, &alias).unwrap();
        assert!(check_current_directory(&alias, &roots).is_err());
        assert!(check_current_directory(&child, &[]).is_err());
    }
}
