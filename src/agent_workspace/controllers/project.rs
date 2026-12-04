//! Reviewed project working sets and explicit SSH viewport attachments.
use crate::agent_workspace::{
    normalize_project_working_set_root, ConversationId, ProjectTerminalTarget, ProjectWorkingSet,
    ProjectWorkingSetState, WorkspaceClient, WorkspaceCommand, WorkspaceEvent, WorkspaceReply,
    WorkspaceSshHost, WorkspaceViewportOperation as Operation, WorkspaceViewportReply as Reply,
};
use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};
use jterm_protocol::terminal::{Update, WireFrame, VERSION};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const POLL_INTERVAL: Duration = Duration::from_millis(80);
const PAINT_TIMEOUT: Duration = Duration::from_secs(12);
const INPUT_QUEUE: usize = 32;
const ROWS: u16 = 24;
const COLS: u16 = 80;

enum Observation {
    WorkingSet(String),
    Terminal(ProjectTerminalTarget),
}

struct PendingObservation {
    request: u64,
    scope: u64,
    observation: Observation,
}

#[derive(Default)]
pub struct ProjectWorkspace {
    host: Option<WorkspaceSshHost>,
    client: Option<WorkspaceClient>,
    scope: u64,
    pending: Option<PendingObservation>,
    snapshot: Option<Box<ProjectWorkingSet>>,
    frame: Option<Box<WireFrame>>,
    status: Option<String>,
    terminal: Option<Connection>,
    releasing: Option<JoinHandle<()>>,
    generation: u32,
    writable: bool,
    sent_ack: Option<(u32, u32)>,
}

impl ProjectWorkspace {
    pub fn set_host(&mut self, host: Option<WorkspaceSshHost>) {
        if self.host == host {
            return;
        }
        self.invalidate();
        self.client = None;
        self.pending = None;
        self.host = host;
    }

    pub fn invalidate(&mut self) {
        self.scope = self.scope.wrapping_add(1);
        self.snapshot = None;
        self.retire_connection();
        self.status = None;
    }

    pub fn review(&mut self, root: &str) -> Result<(), String> {
        let root = normalize_project_working_set_root(root)?;
        self.require_available()?;
        self.invalidate();
        self.observe(
            WorkspaceCommand::InspectProjectWorkingSet { root: root.clone() },
            Observation::WorkingSet(root),
            "Reading project activity…",
        )
    }

    pub fn preview(&mut self, id: &ConversationId, revision: &str) -> Result<(), String> {
        self.require_available()?;
        let target = self.target(id, revision)?;
        self.frame = None;
        self.observe(
            WorkspaceCommand::InspectProjectTerminal {
                root: target.root().into(),
                revision: target.revision().into(),
                conversation: target.conversation().clone(),
                epoch: target.epoch().into(),
            },
            Observation::Terminal(target),
            "Reading terminal screen…",
        )
    }

    pub fn attach(&mut self, id: &ConversationId, revision: &str) -> Result<(), String> {
        self.require_available()?;
        let target = self.target(id, revision)?;
        let host = self
            .host
            .clone()
            .ok_or("Connect a verified Workspace host first.")?;
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or("Terminal view generation exhausted")?;
        let connection = Connection::start(host, target, self.generation)?;
        self.frame = None;
        self.terminal = Some(connection);
        self.status = Some("Requesting the terminal lease…".into());
        Ok(())
    }

    pub fn detach(&mut self) {
        if self.terminal.is_some() {
            self.retire_connection();
            self.status = Some("Releasing the terminal view…".into());
        }
    }

    pub fn snapshot(&self) -> Option<&ProjectWorkingSet> {
        self.snapshot.as_deref()
    }

    pub fn frame(&self) -> Option<&WireFrame> {
        self.frame.as_deref()
    }

    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn is_attached(&self) -> bool {
        self.terminal.is_some()
    }

    pub fn is_busy(&self) -> bool {
        self.pending.is_some()
            || self.releasing.is_some()
            || (self.is_attached() && self.frame.is_none())
    }

    pub fn is_writable(&self) -> bool {
        self.writable
    }

    pub fn acknowledge(&mut self, epoch: u32, revision: u32) -> Result<(), String> {
        let identity = (epoch, revision);
        if !self.is_attached()
            || self.frame().map(|frame| (frame.epoch, frame.revision)) != Some(identity)
        {
            return Err("Terminal view changed before paint acknowledgement.".into());
        }
        if self.sent_ack != Some(identity) {
            self.submit(Operation::Ack { revision })?;
            self.sent_ack = Some(identity);
        }
        Ok(())
    }

    pub fn send(&mut self, operation: Operation) -> Result<(), String> {
        if !self.writable
            || matches!(
                operation,
                Operation::Poll | Operation::Ack { .. } | Operation::Detach
            )
        {
            return Err("Workspace terminal input is unavailable.".into());
        }
        self.submit(operation)
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if self.releasing.as_ref().is_some_and(JoinHandle::is_finished) {
            if let Some(worker) = self.releasing.take() {
                let _ = worker.join();
            }
            if self.status.as_deref() == Some("Releasing the terminal view…") {
                self.status = Some("Terminal view detached.".into());
            }
            changed = true;
        }
        let replies = self
            .client
            .as_ref()
            .map(WorkspaceClient::poll)
            .unwrap_or_default();
        for WorkspaceEvent::Reply { request_id, result } in replies {
            if let Some(pending) = self
                .pending
                .take_if(|pending| pending.request == request_id)
            {
                if pending.scope == self.scope {
                    if let Err(error) = self.receive_observation(pending.observation, result) {
                        self.status = Some(error);
                    }
                }
                changed = true;
            }
        }
        while let Some(connection) = &self.terminal {
            match connection.events.try_recv() {
                Ok(Event::Frame(frame)) => self.frame = Some(frame),
                Ok(Event::State(state)) => {
                    self.writable = state.writable;
                    self.status = Some(state.status);
                }
                Ok(Event::Ended(status)) => {
                    self.retire_connection();
                    self.status = Some(status);
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.retire_connection();
                    self.status = Some(
                        "Terminal connection closed. Select the terminal to reconnect.".into(),
                    );
                }
                Err(crossbeam_channel::TryRecvError::Empty) => break,
            }
            changed = true;
        }
        changed
    }

    fn submit(&mut self, operation: Operation) -> Result<(), String> {
        let connection = self.terminal.as_ref().ok_or("Terminal view closed.")?;
        if connection.operations.try_send(operation).is_err() {
            self.retire_connection();
            let error =
                "Terminal operation could not be queued. Reconnect to review the current screen.";
            self.status = Some(error.into());
            return Err(error.into());
        }
        Ok(())
    }

    fn retire_connection(&mut self) {
        if let Some(mut connection) = self.terminal.take() {
            connection.cancel.store(true, Ordering::Release);
            self.releasing = connection.worker.take();
        }
        self.frame = None;
        self.writable = false;
        self.sent_ack = None;
    }

    fn require_available(&self) -> Result<(), String> {
        if self.host.is_none() {
            return Err("Connect a verified Workspace host first.".into());
        }
        if self.is_busy() || self.is_attached() {
            return Err(
                "Finish the current project operation or detach the current terminal first.".into(),
            );
        }
        Ok(())
    }

    fn target(&self, id: &ConversationId, revision: &str) -> Result<ProjectTerminalTarget, String> {
        let snapshot = self
            .snapshot()
            .filter(|snapshot| snapshot.revision == revision)
            .ok_or("Review the current project working set first.")?;
        let entry = snapshot
            .entries
            .iter()
            .find(|entry| {
                &entry.conversation == id && entry.state == ProjectWorkingSetState::Running
            })
            .ok_or("The selected terminal is no longer in the reviewed project.")?;
        let epoch = entry
            .epoch
            .as_deref()
            .ok_or("The selected runtime is unavailable.")?;
        ProjectTerminalTarget::new(&snapshot.root, revision, id, epoch)
    }

    fn observe(
        &mut self,
        command: WorkspaceCommand,
        observation: Observation,
        status: &str,
    ) -> Result<(), String> {
        if self.client.is_none() {
            self.client = Some(WorkspaceClient::with_ssh_host(
                self.host
                    .clone()
                    .ok_or("Connect a verified Workspace host first.")?,
            )?);
        }
        let client = self
            .client
            .as_ref()
            .ok_or("Remote Workspace unavailable.")?;
        let request = client.send(command)?;
        self.pending = Some(PendingObservation {
            request,
            scope: self.scope,
            observation,
        });
        self.status = Some(status.into());
        Ok(())
    }

    fn receive_observation(
        &mut self,
        observation: Observation,
        reply: Result<WorkspaceReply, String>,
    ) -> Result<(), String> {
        let host = self.host.as_ref().ok_or("Remote Workspace host changed.")?;
        match (observation, reply?) {
            (Observation::WorkingSet(root), WorkspaceReply::ProjectWorkingSet { snapshot }) => {
                snapshot.validate_for(&host.expected_host_id, &root)?;
                self.snapshot = Some(snapshot);
                self.status = Some("Project working set reviewed.".into());
            }
            (Observation::Terminal(target), WorkspaceReply::ProjectTerminal { snapshot }) => {
                target.verify(&snapshot, &host.expected_host_id)?;
                self.frame = Some(Box::new(snapshot.frame));
                self.status = Some("Read-only terminal screen.".into());
            }
            _ => return Err("Unexpected project observation.".into()),
        }
        Ok(())
    }
}

struct Connection {
    operations: Sender<Operation>,
    events: Receiver<Event>,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Connection {
    fn start(
        host: WorkspaceSshHost,
        target: ProjectTerminalTarget,
        generation: u32,
    ) -> Result<Self, String> {
        let (operations, requests) = bounded(INPUT_QUEUE);
        let (publish, events) = bounded(4);
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let worker = thread::Builder::new()
            .name("workspace-project-viewport".into())
            .spawn(move || {
                let result =
                    attached_view(host, target, generation, requests, &publish, &cancelled);
                if !cancelled.load(Ordering::Acquire) {
                    let status = result.unwrap_or_else(|error| error);
                    let _ = publish.try_send(Event::Ended(status));
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            operations,
            events,
            cancel,
            worker: Some(worker),
        })
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

enum Event {
    Frame(Box<WireFrame>),
    State(ViewState),
    Ended(String),
}

#[derive(PartialEq, Eq, Clone)]
struct ViewState {
    writable: bool,
    status: String,
}

fn emit(events: &Sender<Event>, event: Event) -> Result<(), String> {
    events.try_send(event).map_err(|_| {
        "The terminal view could not keep up. Reconnect to review its current screen.".into()
    })
}

fn attached_view(
    host: WorkspaceSshHost,
    target: ProjectTerminalTarget,
    generation: u32,
    requests: Receiver<Operation>,
    events: &Sender<Event>,
    cancelled: &AtomicBool,
) -> Result<String, String> {
    let (mut connection, _, mut frame) =
        host.attach_project_terminal(&target, ROWS, COLS, generation)?;
    if cancelled.load(Ordering::Acquire) {
        return Ok(String::new());
    }
    emit(events, Event::Frame(Box::new(frame.clone())))?;
    let mut waiting = Some(Instant::now() + PAINT_TIMEOUT);
    let mut next_poll = Instant::now();
    let mut state = None;
    while !cancelled.load(Ordering::Acquire) {
        let now = Instant::now();
        let deadline = waiting.unwrap_or(next_poll);
        if now >= deadline {
            if waiting.is_some() {
                return Err(
                    "Terminal paint was not confirmed. Reconnect to review its current screen."
                        .into(),
                );
            }
            let Reply::Polled { update } = connection.execute(Operation::Poll)? else {
                return Err("Workspace did not return a terminal update.".into());
            };
            if let Some(next) = update.frame {
                apply_update(&mut frame, next)?;
                emit(events, Event::Frame(Box::new(frame.clone())))?;
                waiting = Some(Instant::now() + PAINT_TIMEOUT);
            }
            if update.finished && waiting.is_none() {
                return Ok(update.status);
            }
            let reported = ViewState {
                writable: update.writable && !update.finished,
                status: update.status,
            };
            if state.as_ref() != Some(&reported) {
                emit(events, Event::State(reported.clone()))?;
                state = Some(reported);
            }
            next_poll = Instant::now() + POLL_INTERVAL;
            continue;
        }
        let operation = match requests.recv_timeout(deadline.saturating_duration_since(now)) {
            Ok(operation) => operation,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if cancelled.load(Ordering::Acquire) {
            break;
        }
        match operation {
            Operation::Ack { revision } if waiting.is_some() && revision == frame.revision => {
                if !matches!(connection.execute(operation)?, Reply::Receipt) {
                    return Err("Workspace did not acknowledge the terminal frame.".into());
                }
                waiting = None;
                next_poll = Instant::now();
            }
            Operation::Ack { .. } => return Err("Stale terminal frame acknowledgement.".into()),
            _ if state.as_ref().is_some_and(|state| state.writable) => {
                if !matches!(connection.execute(operation)?, Reply::Receipt) {
                    return Err("Workspace terminal operation was not confirmed.".into());
                }
            }
            _ => return Err("Workspace terminal input is unavailable.".into()),
        }
    }
    Ok(String::new())
}

fn apply_update(base: &mut WireFrame, update: Update) -> Result<(), String> {
    let invalid = || "Workspace terminal update did not match the painted viewport.".to_string();
    match update {
        Update::Snapshot { frame } => {
            if frame.version != VERSION
                || frame.session != base.session
                || frame.epoch != base.epoch
                || frame.revision <= base.revision
                || frame.layout < base.layout
                || (frame.layout == base.layout
                    && (frame.cols, frame.rows.len()) != (base.cols, base.rows.len()))
            {
                return Err(invalid());
            }
            *base = frame;
        }
        Update::Delta { frame } => {
            if frame.version != VERSION
                || frame.session != base.session
                || frame.epoch != base.epoch
                || frame.base_revision != base.revision
                || frame.revision <= base.revision
                || frame.layout != base.layout
                || (frame.screen.is_some() && base.screen.is_some() && frame.screen != base.screen)
                || frame.cursor_row >= base.rows.len()
                || frame.cursor_col >= base.cols
                || frame
                    .rows
                    .windows(2)
                    .any(|pair| pair[0].index >= pair[1].index)
                || frame
                    .rows
                    .iter()
                    .any(|row| row.index >= base.rows.len() || row.cells.len() != base.cols)
            {
                return Err(invalid());
            }
            for row in frame.rows {
                base.rows[row.index] = row.cells;
            }
            base.revision = frame.revision;
            base.screen = frame.screen.or(base.screen);
            base.cursor_row = frame.cursor_row;
            base.cursor_col = frame.cursor_col;
            base.cursor_visible = frame.cursor_visible;
            base.cursor_shape = frame.cursor_shape;
            base.cursor_color = frame.cursor_color;
            base.pending_wrap = frame.pending_wrap;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jterm_protocol::engine_projection::from_engine;
    use jterm_protocol::terminal::{ChangedRow, Screen, WireDelta};

    #[test]
    fn viewport_reduces_only_scoped_updates_and_accepts_a_full_screen_switch() {
        let terminal = jterm_engine::terminal::Terminal::new(2, 8).unwrap();
        let mut base = from_engine(&terminal.frame().unwrap(), &"a".repeat(32), 9).unwrap();
        let delta = |base: &WireFrame, revision, layout| Update::Delta {
            frame: WireDelta {
                version: base.version,
                session: base.session.clone(),
                epoch: base.epoch,
                base_revision: revision,
                revision: base.revision + 1,
                layout,
                screen: base.screen,
                cursor_row: 1,
                cursor_col: 2,
                cursor_visible: true,
                cursor_shape: base.cursor_shape,
                cursor_color: base.cursor_color,
                pending_wrap: false,
                rows: vec![ChangedRow {
                    index: 1,
                    cells: base.rows[1].clone(),
                }],
            },
        };
        let old = base.clone();
        let stale = delta(&base, base.revision + 2, base.layout);
        assert!(apply_update(&mut base, stale).is_err());
        let resized_delta = delta(&base, base.revision, base.layout + 1);
        assert!(apply_update(&mut base, resized_delta).is_err());
        assert_eq!(base, old);
        let update = delta(&base, base.revision, base.layout);
        apply_update(&mut base, update).unwrap();
        assert_eq!(
            (base.revision, base.cursor_row, base.cursor_col),
            (old.revision + 1, 1, 2)
        );

        let mut alternate = base.clone();
        alternate.screen = Some(Screen::Alternate);
        alternate.revision += 1;
        apply_update(
            &mut base,
            Update::Snapshot {
                frame: alternate.clone(),
            },
        )
        .unwrap();
        assert_eq!(base, alternate);
    }
}
