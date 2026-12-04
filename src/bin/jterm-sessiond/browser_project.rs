//! Project observations for an explicitly configured local browser gateway.
use jterm_core::agent_workspace::{
    local_host_id, normalize_project_working_set_root, ProjectWorkingSet, WorkspaceClient,
    WorkspaceCommand, WorkspaceEvent, WorkspaceReply,
};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

const MAX_RESPONSE: usize = 2 * 1024 * 1024;

pub(super) fn read(state: &Path, root: &str) -> Result<ProjectWorkingSet, String> {
    let root = normalize_project_working_set_root(root)?;
    let client = WorkspaceClient::for_existing_state_dir(state);
    let request = client.send(WorkspaceCommand::InspectProjectWorkingSet { root: root.clone() })?;
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        for WorkspaceEvent::Reply { request_id, result } in client.poll() {
            if request_id != request {
                continue;
            }
            let WorkspaceReply::ProjectWorkingSet { snapshot } = result? else {
                return Err("Workspace did not return a project working set".into());
            };
            snapshot.validate_for(&local_host_id(), &root)?;
            return Ok(*snapshot);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err("Project observation timed out".into())
}

pub(super) fn write(snapshot: &ProjectWorkingSet, mut output: impl Write) -> Result<(), ()> {
    let mut encoded = serde_json::to_vec(snapshot).map_err(|_| ())?;
    encoded.push(b'\n');
    if encoded.len() > MAX_RESPONSE {
        return Err(());
    }
    output.write_all(&encoded).map_err(|_| ())
}
