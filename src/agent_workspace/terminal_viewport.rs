//! A terminal view of the Host's canonical viewport and input encoder.

use super::{
    client::connect,
    host::{AttachmentSource, Control, RuntimeHandle, RuntimeOutput},
    model::descriptor,
    ownership::Paths,
    protocol::{
        read_frame, read_frame_bounded, write_frame, Request, Response, MAX_ATTACHMENT_FRAME_BYTES,
    },
    ConversationId, RuntimeSnapshot, RuntimeState, PROTOCOL_VERSION,
};
use crate::agent_sessions::AgentSession;
use crossbeam_channel::{bounded, Receiver};
use jterm_engine::{frame::CellFrame, terminal::Terminal};
use jterm_protocol::{
    engine_projection,
    terminal::{self as wire, Update, WireFrame},
};
use jterm_runtime::session_actor::{HostedPty, SessionActor};
use serde::{Deserialize, Serialize};
use std::{
    io::BufReader,
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, tag = "operation", rename_all = "snake_case")]
pub enum WorkspaceViewportOperation {
    Poll,
    Ack {
        revision: u32,
    },
    Key {
        name: String,
        shift: bool,
        alt: bool,
        ctrl: bool,
    },
    Text {
        text: String,
    },
    Paste {
        text: String,
    },
    Resize {
        rows: u16,
        cols: u16,
    },
    Detach,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct WorkspaceViewportPoll {
    pub frame: Option<Update>,
    pub writable: bool,
    pub status: String,
    pub finished: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkspaceViewportReply {
    Receipt,
    Polled { update: WorkspaceViewportPoll },
}

/// A serialized request channel for one attached view. The Host encodes input
/// from its live modes and sends immutable viewport frames.
pub struct WorkspaceViewportAttachment {
    stream: BufReader<UnixStream>,
    client: String,
    epoch: String,
}

impl WorkspaceViewportAttachment {
    pub fn attach(
        session: &AgentSession,
        rows: u16,
        cols: u16,
        generation: u32,
    ) -> Result<(Self, RuntimeSnapshot, WireFrame), String> {
        validate_dimensions(rows, cols, generation)?;
        let mut launch = descriptor(session)?;
        let id = launch.row.id.clone();
        launch.rows = rows;
        launch.cols = cols;
        let client = uuid::Uuid::new_v4().to_string();
        let request = Request::AttachViewport {
            version: PROTOCOL_VERSION,
            launch: Box::new(launch),
            client: client.clone(),
            generation,
        };
        Self::open(request, Some(&id), client, (rows, cols), generation, None)
    }

    /// Attach a viewport to the exact runtime already observed in the catalog.
    /// The Session Host rejects a stale epoch without launching a provider.
    pub fn reattach(
        conversation: &ConversationId,
        epoch: uuid::Uuid,
        rows: u16,
        cols: u16,
        generation: u32,
    ) -> Result<(Self, RuntimeSnapshot, WireFrame), String> {
        validate_dimensions(rows, cols, generation)?;
        let client = uuid::Uuid::new_v4().to_string();
        let request = Request::Reattach {
            version: PROTOCOL_VERSION,
            epoch,
            conversation: Some(conversation.clone()),
            client: client.clone(),
            rows,
            cols,
            generation: Some(generation),
        };
        Self::open(
            request,
            Some(conversation),
            client,
            (rows, cols),
            generation,
            None,
        )
    }

    /// Connect to the exact existing CLI while its reviewed project remains current.
    /// The host never launches a provider or returns a historical screen here.
    pub fn reattach_project(
        target: &super::project_working_set::ProjectTerminalTarget,
        rows: u16,
        cols: u16,
        generation: u32,
    ) -> Result<(Self, RuntimeSnapshot, WireFrame), String> {
        Self::open_project(target, rows, cols, generation, None)
    }

    /// Attach a reviewed project terminal at a private, already-existing endpoint.
    /// The state directory and host must already exist.
    pub fn reattach_project_existing(
        state: &std::path::Path,
        target: &super::project_working_set::ProjectTerminalTarget,
        rows: u16,
        cols: u16,
        generation: u32,
    ) -> Result<(Self, RuntimeSnapshot, WireFrame), String> {
        Self::open_project(target, rows, cols, generation, Some(state))
    }

    fn open_project(
        target: &super::project_working_set::ProjectTerminalTarget,
        rows: u16,
        cols: u16,
        generation: u32,
        existing_state: Option<&std::path::Path>,
    ) -> Result<(Self, RuntimeSnapshot, WireFrame), String> {
        target.validate()?;
        validate_dimensions(rows, cols, generation)?;
        let client = uuid::Uuid::new_v4().to_string();
        let request = Request::ReattachProject {
            version: PROTOCOL_VERSION,
            target: target.clone(),
            client: client.clone(),
            rows,
            cols,
            generation,
        };
        let (attachment, snapshot, frame) = Self::open(
            request,
            Some(target.conversation()),
            client,
            (rows, cols),
            generation,
            existing_state,
        )?;
        target.validate_attachment(&snapshot, &frame, rows, cols, generation)?;
        Ok((attachment, snapshot, frame))
    }

    /// Reattach only to the selected running CLI epoch at an existing local endpoint.
    /// This path never creates directories or starts a Workspace/provider.
    pub fn reattach_existing(
        state: &std::path::Path,
        epoch: uuid::Uuid,
        rows: u16,
        cols: u16,
        generation: u32,
    ) -> Result<(Self, RuntimeSnapshot, WireFrame), String> {
        validate_dimensions(rows, cols, generation)?;
        let client = uuid::Uuid::new_v4().to_string();
        let request = Request::Reattach {
            version: PROTOCOL_VERSION,
            epoch,
            conversation: None,
            client: client.clone(),
            rows,
            cols,
            generation: Some(generation),
        };
        Self::open(request, None, client, (rows, cols), generation, Some(state))
    }

    fn open(
        request: Request,
        conversation: Option<&ConversationId>,
        client: String,
        (rows, cols): (u16, u16),
        generation: u32,
        existing_state: Option<&std::path::Path>,
    ) -> Result<(Self, RuntimeSnapshot, WireFrame), String> {
        let expected_epoch = match &request {
            Request::Reattach { epoch, .. } => Some(epoch.to_string()),
            Request::ReattachProject { target, .. } => Some(target.epoch().to_owned()),
            _ => None,
        };
        let paths = if let Some(state) = existing_state {
            Paths::existing(state.to_path_buf())?
        } else if expected_epoch.is_some() {
            Paths::locate()?
        } else {
            Paths::discover()?
        };
        let mut stream = connect(&paths, expected_epoch.is_none(), None)?;
        stream
            .set_read_timeout(Some(Duration::from_secs(if existing_state.is_some() {
                3
            } else {
                10
            })))
            .and_then(|_| stream.set_write_timeout(Some(Duration::from_secs(3))))
            .map_err(|error| error.to_string())?;
        write_frame(&mut stream, &request)?;
        let mut stream = BufReader::new(stream);
        let (snapshot, frame) = match read_frame::<Response>(&mut stream)? {
            Some(Response::ViewportAttached { snapshot, frame }) => (snapshot, *frame),
            Some(Response::Error(error)) => return Err(error),
            _ => return Err("Session Host did not confirm the viewport attachment".into()),
        };
        if conversation.is_some_and(|conversation| snapshot.id != *conversation)
            || snapshot.pid == 0
            || uuid::Uuid::parse_str(&snapshot.epoch).is_err()
            || !matches!(
                snapshot.state,
                RuntimeState::Attached | RuntimeState::Exited
            )
            || frame.session != wire_session(&snapshot)
            || frame.epoch != generation
            || frame.version != wire::VERSION
            || frame.cols != usize::from(snapshot.cols)
            || frame.rows.len() != usize::from(snapshot.rows)
            || (snapshot.state == RuntimeState::Attached
                && (snapshot.rows, snapshot.cols) != (rows, cols))
            || expected_epoch.as_ref().is_some_and(|epoch| {
                &snapshot.epoch != epoch
                    || !snapshot.is_running_cli()
                    || snapshot.state != RuntimeState::Attached
            })
        {
            return Err("Invalid Workspace viewport attachment receipt".into());
        }
        let connection = Self {
            stream,
            client,
            epoch: snapshot.epoch.clone(),
        };
        Ok((connection, snapshot, frame))
    }

    pub fn execute(
        &mut self,
        operation: WorkspaceViewportOperation,
    ) -> Result<WorkspaceViewportReply, String> {
        let request = Request::Viewport {
            client: self.client.clone(),
            epoch: self.epoch.clone(),
            operation,
        };
        write_frame(self.stream.get_mut(), &request)?;
        match read_frame::<Response>(&mut self.stream)? {
            Some(Response::Viewport(result)) => result.map(|reply| *reply),
            Some(Response::Error(error)) => Err(error),
            _ => Err("Session Host closed the viewport operation".into()),
        }
    }
}

fn validate_dimensions(rows: u16, cols: u16, generation: u32) -> Result<(), String> {
    if generation == 0 || !(1..=120).contains(&rows) || !(1..=256).contains(&cols) {
        return Err("Workspace viewport dimensions or generation are out of bounds".into());
    }
    Ok(())
}

impl Drop for WorkspaceViewportAttachment {
    fn drop(&mut self) {
        let _ = self.stream.get_mut().shutdown(Shutdown::Both);
    }
}

fn wire_session(snapshot: &RuntimeSnapshot) -> String {
    snapshot.epoch.replace('-', "")
}

/// Sample the managed worker's current canonical visible frame without taking
/// attachment ownership or advancing delivery/acknowledgement state.
pub(super) fn observe_live_viewport(
    snapshot: &RuntimeSnapshot,
    epoch: &str,
    terminal: &Terminal,
) -> Result<WireFrame, String> {
    if !snapshot.is_running_cli()
        || snapshot.cleanup_verified
        || snapshot.epoch != epoch
        || uuid::Uuid::parse_str(epoch)
            .ok()
            .is_none_or(|parsed| parsed.to_string() != epoch)
        || !super::ownership::process_matches(snapshot.pid, &snapshot.process_start)
    {
        return Err("Live managed viewport identity is unavailable or stale".into());
    }
    if terminal.publication_held() {
        return Err("Managed viewport publication is held by synchronized output".into());
    }
    let frame = terminal.frame()?;
    let observed =
        engine_projection::from_engine_for_observation(&frame, &wire_session(snapshot), 1)?;
    if terminal.publication_held()
        || !super::ownership::process_matches(snapshot.pid, &snapshot.process_start)
    {
        return Err("Live managed viewport changed while being observed".into());
    }
    Ok(observed)
}

pub(super) struct ViewportDelivery {
    generation: u32,
    accepted: Option<CellFrame>,
    flight: Option<CellFrame>,
}

impl ViewportDelivery {
    pub(super) fn attach(
        generation: u32,
        terminal: &Terminal,
        snapshot: &RuntimeSnapshot,
    ) -> Result<(Self, WireFrame), String> {
        let frame = terminal.frame()?;
        let wire = engine_projection::from_engine(&frame, &wire_session(snapshot), generation)?;
        Ok((
            Self {
                generation,
                accepted: None,
                flight: Some(frame),
            },
            wire,
        ))
    }

    pub(super) fn execute(
        &mut self,
        terminal: &Terminal,
        snapshot: &RuntimeSnapshot,
        actor: &SessionActor<HostedPty>,
        operation: WorkspaceViewportOperation,
    ) -> Result<WorkspaceViewportReply, String> {
        use WorkspaceViewportOperation as Operation;
        let bytes = match operation {
            Operation::Ack { revision } => {
                let matches = |frame: &CellFrame| frame.stamp().revision == u64::from(revision);
                if self.flight.as_ref().is_some_and(matches) {
                    self.accepted = self.flight.take();
                } else if self.flight.is_some() || !self.accepted.as_ref().is_some_and(matches) {
                    return Err("Wrong Workspace terminal frame acknowledgement".into());
                }
                return Ok(WorkspaceViewportReply::Receipt);
            }
            Operation::Poll => {
                let mut frame = None;
                if self.flight.is_none() && !terminal.publication_held() {
                    let latest = terminal.frame()?;
                    if !self
                        .accepted
                        .as_ref()
                        .is_some_and(|frame| frame.stamp() == latest.stamp())
                    {
                        frame = Some(engine_projection::update(
                            self.accepted.as_ref(),
                            &latest,
                            &wire_session(snapshot),
                            self.generation,
                        )?);
                        self.flight = Some(latest);
                    }
                }
                let writable = snapshot.state != RuntimeState::Stopping
                    && self.accepted.is_some()
                    && actor.input_backlog().is_ok();
                let status = if snapshot.state == RuntimeState::Stopping {
                    "Stopping the Workspace provider PTY.".into()
                } else if writable {
                    snapshot.detail.clone()
                } else {
                    "Workspace input lease is unavailable".into()
                };
                return Ok(WorkspaceViewportReply::Polled {
                    update: WorkspaceViewportPoll {
                        frame,
                        writable,
                        status,
                        finished: false,
                    },
                });
            }
            Operation::Resize { .. } => {
                return Err("Viewport resize requires its host coordinator".into())
            }
            Operation::Detach => return Ok(WorkspaceViewportReply::Receipt),
            Operation::Key {
                name,
                shift,
                alt,
                ctrl,
            } => terminal.encode_key(&name, shift, alt, ctrl)?,
            Operation::Text { text } => terminal.encode_text(&text)?,
            Operation::Paste { text } => {
                self.require_input(snapshot)?;
                return actor
                    .write_paste(terminal.encode_paste(&text)?)
                    .map(|()| WorkspaceViewportReply::Receipt)
                    .map_err(|error| error.to_string());
            }
        };
        self.require_input(snapshot)?;
        actor
            .write_sender()
            .try_send(bytes)
            .map(|()| WorkspaceViewportReply::Receipt)
            .map_err(|error| error.to_string())
    }

    fn require_input(&self, snapshot: &RuntimeSnapshot) -> Result<(), String> {
        if snapshot.state == RuntimeState::Stopping || self.accepted.is_none() {
            return Err(
                "Workspace input lease is unavailable or its initial frame is unacknowledged"
                    .into(),
            );
        }
        Ok(())
    }
}

fn retained_frame(output: &RuntimeOutput) -> Result<&CellFrame, String> {
    output
        .viewport
        .as_ref()
        .ok_or_else(|| "Final viewport is unavailable".into())
}

pub(super) fn retained_viewport(
    runtime: &RuntimeHandle,
    snapshot: &RuntimeSnapshot,
    generation: u32,
) -> Result<WireFrame, String> {
    let frame = retained_frame(&runtime.output.lock())?.clone();
    engine_projection::from_engine(&frame, &wire_session(snapshot), generation)
}

fn poll_retained(
    runtime: &RuntimeHandle,
    snapshot: &RuntimeSnapshot,
    generation: u32,
    awaiting_ack: bool,
    accepted: Option<u32>,
) -> Result<WorkspaceViewportReply, String> {
    // Exit publishes one immutable frame. Check its wire bounds even
    // when only status is due, and project cells outside the output lock.
    let pending = {
        let output = runtime.output.lock();
        let frame = retained_frame(&output)?;
        let (revision, _) = engine_projection::snapshot_stamp(frame)?;
        (!awaiting_ack && accepted != Some(revision)).then(|| frame.clone())
    };
    let frame = match pending {
        Some(frame) => Some(Update::Snapshot {
            frame: engine_projection::from_engine(&frame, &wire_session(snapshot), generation)?,
        }),
        None => None,
    };
    let status = match snapshot.exit_code {
        Some(code) => format!("Workspace provider exited with status {code}."),
        None => "Workspace provider exited.".into(),
    };
    Ok(WorkspaceViewportReply::Polled {
        update: WorkspaceViewportPoll {
            frame,
            writable: false,
            status,
            finished: !awaiting_ack,
        },
    })
}

pub(super) fn viewport_connection(
    mut stream: BufReader<UnixStream>,
    runtime: RuntimeHandle,
    source: Arc<AttachmentSource>,
    generation: u32,
    events: Receiver<Response>,
) -> Result<(), String> {
    use WorkspaceViewportOperation as Operation;
    let detach = || {
        if !source.closed.swap(true, Ordering::Relaxed) {
            // Wake the owner even if its PTY is idle and the socket failed
            // before the browser could send an explicit Detach request.
            let _ = runtime
                .control
                .send_timeout(Control::Detach(source.clone()), Duration::from_millis(100));
        }
    };
    let result = (|| {
        let initial = events
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| "Session Host viewport attachment is unavailable")?;
        let mut offered = match &initial {
            Response::ViewportAttached { frame, .. } => Some(frame.revision),
            _ => return Err("Missing initial Workspace viewport".into()),
        };
        write_frame(stream.get_mut(), &initial)?;
        stream
            .get_mut()
            .set_read_timeout(None)
            .map_err(|error| error.to_string())?;
        let mut accepted = None;

        while let Some(Request::Viewport {
            client: sender,
            epoch: owner,
            operation,
        }) = read_frame_bounded::<Request>(&mut stream, MAX_ATTACHMENT_FRAME_BYTES)?
        {
            if sender != source.client || owner != source.epoch {
                return Err("Stale Workspace viewport attachment".into());
            }
            if matches!(operation, Operation::Detach) {
                detach();
                return write_frame(
                    stream.get_mut(),
                    &Response::Viewport(Ok(Box::new(WorkspaceViewportReply::Receipt))),
                );
            }
            // Only polls and acknowledgements can finish after exit.
            // Move any text or paste buffer directly to the PTY worker.
            let pending = match operation {
                Operation::Poll | Operation::Ack { .. } => Some(operation.clone()),
                _ => None,
            };
            let mut result = if runtime.snapshot.lock().state.is_live() {
                let (reply, receipt) = bounded(1);
                runtime
                    .control
                    .try_send(Control::Viewport {
                        source: source.clone(),
                        operation,
                        reply,
                    })
                    .map_err(|_| "Workspace viewport is busy or closed".to_string())
                    .and_then(|()| {
                        receipt.recv_timeout(Duration::from_secs(3)).map_err(|_| {
                            "Session Host did not confirm the viewport operation".to_string()
                        })
                    })
                    .and_then(|result| result)
            } else {
                Err("Workspace viewport has closed".into())
            };
            if result.is_err() {
                let snapshot = runtime.snapshot.lock().clone();
                if snapshot.state == RuntimeState::Exited {
                    result = match pending {
                        Some(Operation::Poll) => poll_retained(
                            &runtime,
                            &snapshot,
                            generation,
                            offered.is_some(),
                            accepted,
                        ),
                        Some(Operation::Ack { revision })
                            if offered == Some(revision)
                                || (offered.is_none() && accepted == Some(revision)) =>
                        {
                            Ok(WorkspaceViewportReply::Receipt)
                        }
                        _ => result,
                    };
                } else if let Ok(Response::Error(error)) = events.try_recv() {
                    result = Err(error);
                }
            }
            if let (Some(Operation::Ack { revision }), Ok(WorkspaceViewportReply::Receipt)) =
                (&pending, &result)
            {
                accepted = Some(*revision);
                offered = None;
            }
            if let Ok(WorkspaceViewportReply::Polled { update }) = &result {
                if let Some(frame) = &update.frame {
                    offered = Some(frame.revision());
                }
            }
            write_frame(stream.get_mut(), &Response::Viewport(result.map(Box::new)))?;
        }
        Ok(())
    })();
    detach();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_workspace::ConversationId;
    use parking_lot::Mutex;
    use std::io::Write;
    use std::sync::atomic::AtomicBool;

    fn observation_snapshot() -> RuntimeSnapshot {
        RuntimeSnapshot {
            cleanup_verified: false,
            id: ConversationId("jterm:cli:v1:viewport-observation-test".into()),
            state: RuntimeState::Running,
            pid: std::process::id(),
            process_start: super::super::ownership::process_start(std::process::id()).unwrap(),
            epoch: uuid::Uuid::new_v4().to_string(),
            event_sequence: 17,
            cols: 16,
            rows: 2,
            exit_code: None,
            detail: String::new(),
        }
    }

    #[test]
    fn failed_viewport_connection_wakes_the_idle_writer() {
        let snapshot = observation_snapshot();
        let frame = Terminal::new_host_viewport(2, 16).unwrap().frame().unwrap();
        let initial = engine_projection::from_engine(&frame, &wire_session(&snapshot), 1).unwrap();
        let (control, controls) = bounded(1);
        let (output, events) = bounded(1);
        let runtime = RuntimeHandle {
            control,
            snapshot: Arc::new(Mutex::new(snapshot.clone())),
            output: Arc::new(Mutex::new(RuntimeOutput::default())),
        };
        output
            .send(Response::ViewportAttached {
                snapshot: snapshot.clone(),
                frame: Box::new(initial),
            })
            .unwrap();
        let (client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let closed = Arc::new(AtomicBool::new(false));
        let source = Arc::new(AttachmentSource {
            client: "view".into(),
            epoch: snapshot.epoch.clone(),
            closed: closed.clone(),
        });
        let connection_source = source.clone();
        let worker = std::thread::spawn(move || {
            viewport_connection(
                BufReader::new(server),
                runtime,
                connection_source,
                1,
                events,
            )
        });
        let mut client = BufReader::new(client);
        assert!(matches!(
            read_frame::<Response>(&mut client),
            Ok(Some(Response::ViewportAttached { .. }))
        ));
        let text = "状态 200".repeat(128);
        write_frame(
            client.get_mut(),
            &Request::Viewport {
                client: source.client.clone(),
                epoch: source.epoch.clone(),
                operation: WorkspaceViewportOperation::Paste { text: text.clone() },
            },
        )
        .unwrap();
        let Control::Viewport {
            source: origin,
            operation: WorkspaceViewportOperation::Paste { text: received },
            reply,
        } = controls.recv_timeout(Duration::from_secs(2)).unwrap()
        else {
            panic!("expected a paste for this socket");
        };
        assert!(Arc::ptr_eq(&origin, &source));
        assert_eq!(received, text);
        reply.send(Ok(WorkspaceViewportReply::Receipt)).unwrap();
        assert!(matches!(
            read_frame::<Response>(&mut client),
            Ok(Some(Response::Viewport(Ok(reply)))) if matches!(*reply, WorkspaceViewportReply::Receipt)
        ));

        client.get_mut().write_all(b"{\n").unwrap();
        assert!(worker.join().unwrap().is_err());
        assert!(closed.load(Ordering::Relaxed));
        assert!(matches!(
            controls.try_recv(),
            Ok(Control::Detach(origin)) if Arc::ptr_eq(&origin, &source)
        ));
    }

    #[test]
    fn observation_projects_current_visible_frame_without_advancing_runtime_or_revision() {
        let snapshot = observation_snapshot();
        let before_runtime = serde_json::to_value(&snapshot).unwrap();
        let mut terminal = Terminal::new_host_viewport(2, 16).unwrap();
        terminal.feed(b"visible").unwrap();
        let before = terminal.frame().unwrap();
        let expected =
            engine_projection::from_engine(&before, &wire_session(&snapshot), 1).unwrap();
        for _ in 0..2 {
            let observed = observe_live_viewport(&snapshot, &snapshot.epoch, &terminal).unwrap();
            assert_eq!(
                serde_json::to_value(observed).unwrap(),
                serde_json::to_value(&expected).unwrap()
            );
        }
        assert_eq!(terminal.frame().unwrap().stamp(), before.stamp());
        assert_eq!(serde_json::to_value(&snapshot).unwrap(), before_runtime);
    }

    #[test]
    fn observation_blanks_only_concealed_heads_preserving_wide_geometry_and_rendition() {
        let snapshot = observation_snapshot();
        let mut terminal = Terminal::new_host_viewport(2, 16).unwrap();
        terminal.feed("\x1b[8mSECRET界\x1b[0mV".as_bytes()).unwrap();
        let frame = terminal.frame().unwrap();
        let unmasked = engine_projection::from_engine(&frame, &wire_session(&snapshot), 1).unwrap();
        assert_eq!(unmasked.rows[0][0].text, "S");
        assert_eq!(unmasked.rows[0][6].text, "界");
        assert_eq!(unmasked.rows[0][6].width, 2);
        assert_eq!(unmasked.rows[0][7].width, 0);
        let observed = observe_live_viewport(&snapshot, &snapshot.epoch, &terminal).unwrap();
        let mut expected = unmasked.clone();
        for cell in expected.rows.iter_mut().flatten() {
            if cell.width != 0 && cell.rendition & wire::RENDITION_CONCEALED != 0 {
                cell.text = " ".into();
            }
        }
        assert_eq!(observed.rows[0][0].text, " ");
        assert_eq!(observed.rows[0][6].text, " ");
        assert_eq!(observed.rows[0][8].text, "V");
        assert_eq!(
            serde_json::to_value(observed).unwrap(),
            serde_json::to_value(expected).unwrap()
        );
        assert_eq!(terminal.frame().unwrap().stamp(), frame.stamp());
    }

    #[test]
    fn observation_refuses_stale_identity_non_cli_and_publication_held_frames() {
        let snapshot = observation_snapshot();
        let mut terminal = Terminal::new_host_viewport(2, 16).unwrap();
        assert!(observe_live_viewport(&snapshot, "stale", &terminal).is_err());
        let mut stale = snapshot.clone();
        stale.process_start.push('0');
        assert!(observe_live_viewport(&stale, &stale.epoch, &terminal).is_err());
        stale = snapshot.clone();
        stale.epoch = stale.epoch.replace('-', "");
        assert!(observe_live_viewport(&stale, &stale.epoch, &terminal).is_err());
        stale = snapshot.clone();
        stale.id = ConversationId("jterm:task:v1:viewport-observation-test".into());
        assert!(observe_live_viewport(&stale, &stale.epoch, &terminal).is_err());
        stale = snapshot.clone();
        stale.cleanup_verified = true;
        assert!(observe_live_viewport(&stale, &stale.epoch, &terminal).is_err());
        for state in [
            RuntimeState::Idle,
            RuntimeState::Stopping,
            RuntimeState::Exited,
            RuntimeState::Failed,
        ] {
            stale = snapshot.clone();
            stale.state = state;
            assert!(observe_live_viewport(&stale, &stale.epoch, &terminal).is_err());
        }
        // Pin the simulated feed clock ahead so scheduler pauses cannot expire
        // the model's ordinary 250ms synchronized-publication safety deadline.
        terminal
            .feed_bounded_at(
                b"\x1b[?2026hheld",
                std::time::Instant::now() + Duration::from_secs(60),
            )
            .unwrap();
        assert!(terminal.publication_held());
        assert!(observe_live_viewport(&snapshot, &snapshot.epoch, &terminal).is_err());
        assert!(
            terminal.publication_held(),
            "observation must not release publication"
        );
    }

    #[test]
    fn status_only_polls_still_validate_the_retained_frame() {
        let mut snapshot = observation_snapshot();
        snapshot.state = RuntimeState::Exited;
        let runtime = RuntimeHandle {
            control: bounded(1).0,
            snapshot: Arc::new(Mutex::new(snapshot.clone())),
            output: Arc::new(Mutex::new(RuntimeOutput::default())),
        };
        let oversized = Terminal::new_host_viewport(1, wire::MAX_COLUMNS + 1)
            .unwrap()
            .frame()
            .unwrap();
        let revision = u32::try_from(oversized.stamp().revision).unwrap();
        for (frame, message) in [
            (None, "Final viewport is unavailable"),
            (Some(oversized), "terminal grid exceeds wire limit"),
        ] {
            runtime.output.lock().viewport = frame;
            for (pending, accepted) in [(true, None), (false, Some(revision))] {
                assert_eq!(
                    poll_retained(&runtime, &snapshot, 1, pending, accepted).unwrap_err(),
                    message
                );
            }
        }
    }

    #[test]
    fn completed_pty_accepts_in_flight_ack_before_offering_final_viewport() {
        use WorkspaceViewportOperation as Operation;
        let mut terminal = Terminal::new(4, 10).unwrap();
        terminal.feed(b"live").unwrap();
        let first = terminal.frame().unwrap();
        terminal.feed(b" final").unwrap();
        let final_frame = terminal.frame().unwrap();
        let snapshot = RuntimeSnapshot {
            cleanup_verified: true,
            id: ConversationId("viewport-test".into()),
            state: RuntimeState::Exited,
            pid: 17,
            process_start: "test".into(),
            epoch: uuid::Uuid::new_v4().to_string(),
            event_sequence: 3,
            cols: 10,
            rows: 4,
            exit_code: Some(7),
            detail: String::new(),
        };
        let initial = engine_projection::from_engine(&first, &wire_session(&snapshot), 1).unwrap();
        let initial_revision = initial.revision;
        let (control, _worker) = bounded(1);
        let (output, events) = bounded(1);
        let runtime = RuntimeHandle {
            control,
            snapshot: Arc::new(Mutex::new(snapshot.clone())),
            output: Arc::new(Mutex::new(RuntimeOutput {
                viewport: Some(final_frame),
                ..RuntimeOutput::default()
            })),
        };
        output
            .send(Response::ViewportAttached {
                snapshot: snapshot.clone(),
                frame: Box::new(initial),
            })
            .unwrap();
        let (client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let source = Arc::new(AttachmentSource {
            client: "view".into(),
            epoch: snapshot.epoch.clone(),
            closed: Arc::new(AtomicBool::new(false)),
        });
        let worker = std::thread::spawn(move || {
            viewport_connection(BufReader::new(server), runtime, source, 1, events)
        });
        let mut client = BufReader::new(client);
        assert!(matches!(
            read_frame::<Response>(&mut client),
            Ok(Some(Response::ViewportAttached { .. }))
        ));
        let mut execute = |operation| {
            write_frame(
                client.get_mut(),
                &Request::Viewport {
                    client: "view".into(),
                    epoch: snapshot.epoch.clone(),
                    operation,
                },
            )
            .unwrap();
            match read_frame::<Response>(&mut client).unwrap().unwrap() {
                Response::Viewport(result) => result.map(|reply| *reply),
                other => panic!("unexpected viewport response {other:?}"),
            }
        };
        assert!(matches!(
            execute(Operation::Poll),
            Ok(WorkspaceViewportReply::Polled {
                update: WorkspaceViewportPoll {
                    frame: None,
                    finished: false,
                    ..
                },
            })
        ));
        assert!(execute(Operation::Ack {
            revision: initial_revision + 1
        })
        .is_err());
        assert!(matches!(
            execute(Operation::Ack {
                revision: initial_revision
            }),
            Ok(WorkspaceViewportReply::Receipt)
        ));
        let update = execute(Operation::Poll).unwrap();
        let WorkspaceViewportReply::Polled { update } = update else {
            panic!("expected final viewport");
        };
        assert!(update.finished && !update.writable);
        let revision = update.frame.unwrap().revision();
        assert!(revision > initial_revision);
        // A second poll cannot retransmit the unacknowledged final frame.
        assert!(matches!(
            execute(Operation::Poll),
            Ok(WorkspaceViewportReply::Polled {
                update: WorkspaceViewportPoll {
                    frame: None,
                    writable: false,
                    finished: false,
                    ..
                },
            })
        ));
        assert!(execute(Operation::Ack {
            revision: initial_revision
        })
        .is_err());
        for operation in [
            Operation::Paste {
                text: "late input".into(),
            },
            Operation::Resize { rows: 5, cols: 12 },
        ] {
            assert!(execute(operation).is_err());
        }
        // Neither a stale acknowledgement nor rejected input consumes
        // the final revision. A retry of its receipt is idempotent.
        for _ in 0..2 {
            assert!(matches!(
                execute(Operation::Ack { revision }),
                Ok(WorkspaceViewportReply::Receipt)
            ));
        }
        assert!(matches!(
            execute(Operation::Poll),
            Ok(WorkspaceViewportReply::Polled {
                update: WorkspaceViewportPoll {
                    frame: None,
                    finished: true,
                    ..
                },
            })
        ));
        assert!(matches!(
            execute(Operation::Detach),
            Ok(WorkspaceViewportReply::Receipt)
        ));
        worker.join().unwrap().unwrap();
    }
}
