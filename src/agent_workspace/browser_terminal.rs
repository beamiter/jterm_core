//! Thin pipe adapter for the existing Workspace viewport lease and encoder.
use super::protocol::{read_frame_bounded, write_frame_bounded};
use super::{
    ProjectTerminalTarget, WorkspaceViewportAttachment, WorkspaceViewportOperation as Operation,
    WorkspaceViewportReply,
};
use jterm_protocol::terminal::WireFrame;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};
use std::path::Path;
use uuid::Uuid;

const SCHEMA: &str = "jterm-workspace-terminal/v1";
const MAX_REQUEST: usize = 32 * 1024;
const MAX_RESPONSE: usize = 16 * 1024 * 1024;
const MAX_TEXT: usize = 4096;

#[derive(Debug, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Poll {
        request_id: u32,
    },
    Ack {
        request_id: u32,
        revision: u32,
    },
    Key {
        request_id: u32,
        name: String,
        shift: bool,
        alt: bool,
        ctrl: bool,
    },
    Text {
        request_id: u32,
        text: String,
    },
    Paste {
        request_id: u32,
        text: String,
    },
    Resize {
        request_id: u32,
        rows: u16,
        cols: u16,
    },
    Detach {
        request_id: u32,
    },
}

impl Request {
    fn into_operation(self) -> Result<(u32, Operation), ()> {
        let pair = match self {
            Self::Poll { request_id } => (request_id, Operation::Poll),
            Self::Ack {
                request_id,
                revision,
            } => (request_id, Operation::Ack { revision }),
            Self::Key {
                request_id,
                name,
                shift,
                alt,
                ctrl,
            } if name.len() <= 64 => (
                request_id,
                Operation::Key {
                    name,
                    shift,
                    alt,
                    ctrl,
                },
            ),
            Self::Text { request_id, text } if text.len() <= MAX_TEXT => {
                (request_id, Operation::Text { text })
            }
            Self::Paste { request_id, text } if text.len() <= MAX_TEXT => {
                (request_id, Operation::Paste { text })
            }
            Self::Resize {
                request_id,
                rows,
                cols,
            } if (1..=120).contains(&rows) && (1..=256).contains(&cols) => {
                (request_id, Operation::Resize { rows, cols })
            }
            Self::Detach { request_id } => (request_id, Operation::Detach),
            _ => return Err(()),
        };
        (pair.0 != 0).then_some(pair).ok_or(())
    }
}

// Serialize directly from the wire cells. Building a JSON value tree
// first would allocate a map and owned strings for every cell.
#[derive(Serialize)]
struct Attached<'a> {
    schema: &'static str,
    kind: &'static str,
    frame: &'a WireFrame,
}

#[derive(Serialize)]
struct Reply<'a> {
    schema: &'static str,
    request_id: u32,
    result: &'a WorkspaceViewportReply,
}

const UNAVAILABLE: &str = "Browser terminal unavailable or request rejected";

/// Relay a browser view of an existing runtime without starting a host.
pub fn run_browser_terminal(
    state: &Path,
    epoch: Uuid,
    rows: u16,
    cols: u16,
    input: impl BufRead,
    output: impl Write,
) -> Result<(), &'static str> {
    let generation = (Uuid::new_v4().as_u128() as u32).max(1);
    let (attachment, _, frame) =
        WorkspaceViewportAttachment::reattach_existing(state, epoch, rows, cols, generation)
            .map_err(|_| UNAVAILABLE)?;
    run_attachment(attachment, frame, input, output).map_err(|_| UNAVAILABLE)
}

/// Relay an existing terminal selected by a reviewed project target.
pub fn run_browser_project_terminal(
    state: &Path,
    rows: u16,
    cols: u16,
    mut input: impl BufRead,
    output: impl Write,
) -> Result<(), &'static str> {
    let target: ProjectTerminalTarget = read_frame_bounded(&mut input, MAX_REQUEST)
        .map_err(|_| UNAVAILABLE)?
        .ok_or(UNAVAILABLE)?;
    target.validate().map_err(|_| UNAVAILABLE)?;
    let generation = (Uuid::new_v4().as_u128() as u32).max(1);
    let (attachment, _, frame) = WorkspaceViewportAttachment::reattach_project_existing(
        state, &target, rows, cols, generation,
    )
    .map_err(|_| UNAVAILABLE)?;
    run_attachment(attachment, frame, input, output).map_err(|_| UNAVAILABLE)
}

fn run_attachment(
    mut attachment: WorkspaceViewportAttachment,
    frame: WireFrame,
    mut input: impl BufRead,
    mut output: impl Write,
) -> Result<(), ()> {
    write_frame_bounded(
        &mut output,
        &Attached {
            schema: SCHEMA,
            kind: "attached",
            frame: &frame,
        },
        MAX_RESPONSE,
    )
    .map_err(|_| ())?;
    drop(frame);
    let mut previous = 0;
    loop {
        let Some(request) =
            read_frame_bounded::<Request>(&mut input, MAX_REQUEST).map_err(|_| ())?
        else {
            return Ok(());
        };
        let (request_id, operation) = request.into_operation()?;
        if request_id <= previous {
            return Err(());
        }
        previous = request_id;
        let detach = matches!(operation, Operation::Detach);
        let mut result = attachment.execute(operation).map_err(|_| ())?;
        if let WorkspaceViewportReply::Polled { update } = &mut result {
            update.status = crate::review_input::safe_inline_display(
                &crate::redact::redact_secrets(&update.status),
                256,
            );
        }
        write_frame_bounded(
            &mut output,
            &Reply {
                schema: SCHEMA,
                request_id,
                result: &result,
            },
            MAX_RESPONSE,
        )
        .map_err(|_| ())?;
        if detach {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn request_contract_rejects_selectors_unknown_fields_and_oversize_text() {
        for value in [
            serde_json::json!({"request_id":1,"operation":"poll","runtime_epoch":"other"}),
            serde_json::json!({"request_id":1,"operation":"exec","command":"true"}),
            serde_json::json!({"request_id":1,"operation":"resize","rows":0,"cols":80}),
            serde_json::json!({"request_id":1,"operation":"text","text":"x".repeat(MAX_TEXT+1)}),
        ] {
            assert!(serde_json::from_value::<Request>(value)
                .ok()
                .and_then(|r| r.into_operation().ok())
                .is_none());
        }
    }
    #[test]
    fn browser_frames_keep_the_json_contract_and_newline_budget() {
        let mut terminal = jterm_engine::terminal::Terminal::new(2, 8).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.feed("e\u{301}界".as_bytes()).unwrap();
        let frame =
            jterm_protocol::engine_projection::from_engine(&terminal.frame().unwrap(), "pane", 1)
                .unwrap();
        let attached = Attached {
            schema: SCHEMA,
            kind: "attached",
            frame: &frame,
        };
        let mut output = Vec::new();
        write_frame_bounded(&mut output, &attached, MAX_RESPONSE).unwrap();
        let expected = serde_json::json!({"schema":SCHEMA,"kind":"attached","frame":frame});
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
            expected
        );
        let size = output.len();
        output.clear();
        assert!(write_frame_bounded(&mut output, &attached, size - 1).is_err());
        assert!(output.is_empty());
        write_frame_bounded(&mut output, &attached, size).unwrap();

        let result = WorkspaceViewportReply::Receipt;
        let reply = Reply {
            schema: SCHEMA,
            request_id: 1,
            result: &result,
        };
        write_frame_bounded(&mut output, &reply, MAX_RESPONSE).unwrap();
        assert_eq!(output.iter().filter(|b| **b == b'\n').count(), 2);
        let mut input = output.as_slice();
        assert_eq!(
            read_frame_bounded::<serde_json::Value>(&mut input, size).unwrap(),
            Some(expected)
        );
        assert_eq!(
            read_frame_bounded::<serde_json::Value>(&mut input, size).unwrap(),
            Some(serde_json::json!({"schema":SCHEMA,"request_id":1,"result":{"kind":"receipt"}}))
        );
        assert!(input.is_empty());
    }

    #[test]
    fn project_first_request_is_bounded_and_never_initializes_a_missing_host() {
        let state = std::env::temp_dir().join(format!("jterm-browser-project-{}", Uuid::new_v4()));
        let target = serde_json::json!({
            "root": "/tmp/project",
            "revision": "a".repeat(64),
            "conversation": "jterm:cli:v1:project-fixture",
            "epoch": Uuid::new_v4().to_string(),
        });
        for value in [
            target.clone(),
            serde_json::json!({"root":"/tmp/project","operation":"launch"}),
            serde_json::json!({"root":"/tmp/project","padding":"x".repeat(MAX_REQUEST)}),
        ] {
            let mut input = serde_json::to_vec(&value).unwrap();
            input.push(b'\n');
            let mut output = Vec::new();
            assert!(
                run_browser_project_terminal(&state, 24, 80, input.as_slice(), &mut output)
                    .is_err()
            );
            assert!(output.is_empty());
            assert!(!state.exists());
        }
        let partial = serde_json::to_vec(&target).unwrap();
        assert!(
            run_browser_project_terminal(&state, 24, 80, partial.as_slice(), Vec::new()).is_err()
        );
        assert!(!state.exists());
    }
}
