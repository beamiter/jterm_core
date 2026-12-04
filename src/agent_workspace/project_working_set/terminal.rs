use super::{
    canonical_epoch, cwd, normalize_project_working_set_root, valid_conversation, Inputs,
    ProjectWorkingSetState,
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
        PreviewTarget::new(root, revision, conversation, epoch)?.verify(self, expected_host)
    }
}

pub(in crate::agent_workspace) struct PreviewTarget {
    root: String,
    revision: String,
    conversation: ConversationId,
    epoch: String,
}

impl PreviewTarget {
    pub(in crate::agent_workspace) fn new(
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
    pub target: PreviewTarget,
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
        if reviewed.revision != target.revision {
            return Err(
                "The project working set changed. Review it again before viewing a screen.".into(),
            );
        }
        let directory = reviewed
            .entries
            .iter()
            .find(|entry| {
                entry.conversation == target.conversation
                    && entry.kind == ConversationKind::Cli
                    && entry.state == ProjectWorkingSetState::Running
                    && entry.epoch.as_deref() == Some(target.epoch.as_str())
            })
            .and_then(|entry| entry.cwd.as_deref())
            .ok_or("The selected terminal is no longer running in the reviewed project")?;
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
