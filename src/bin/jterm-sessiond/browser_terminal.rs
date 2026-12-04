//! Thin pipe adapter for the existing Workspace viewport lease and encoder.
use jterm_core::agent_workspace::{
    ProjectTerminalTarget, WorkspaceViewportAttachment, WorkspaceViewportOperation as Operation,
    WorkspaceViewportReply,
};
use jterm_protocol::terminal::WireFrame;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Read, Write};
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

fn message(output: &mut impl Write, value: &impl Serialize) -> Result<(), ()> {
    let encoded = serde_json::to_vec(value).map_err(|_| ())?;
    if encoded.len() + 1 > MAX_RESPONSE {
        return Err(());
    }
    output
        .write_all(&encoded)
        .and_then(|_| output.write_all(b"\n"))
        .and_then(|_| output.flush())
        .map_err(|_| ())
}

pub(super) fn run(
    state: &Path,
    epoch: Uuid,
    rows: u16,
    cols: u16,
    input: impl BufRead,
    output: impl Write,
) -> Result<(), ()> {
    let generation = (Uuid::new_v4().as_u128() as u32).max(1);
    let (attachment, _, frame) =
        WorkspaceViewportAttachment::reattach_existing(state, epoch, rows, cols, generation)
            .map_err(|_| ())?;
    run_attachment(attachment, frame, input, output)
}

pub(super) fn run_project(
    state: &Path,
    rows: u16,
    cols: u16,
    mut input: impl BufRead,
    output: impl Write,
) -> Result<(), ()> {
    let line = read_line(&mut input)?.ok_or(())?;
    let target: ProjectTerminalTarget = serde_json::from_slice(&line).map_err(|_| ())?;
    target.validate().map_err(|_| ())?;
    let generation = (Uuid::new_v4().as_u128() as u32).max(1);
    let (attachment, _, frame) = WorkspaceViewportAttachment::reattach_project_existing(
        state, &target, rows, cols, generation,
    )
    .map_err(|_| ())?;
    run_attachment(attachment, frame, input, output)
}

fn read_line(input: &mut impl BufRead) -> Result<Option<Vec<u8>>, ()> {
    let mut line = Vec::new();
    let count = input
        .take((MAX_REQUEST + 1) as u64)
        .read_until(b'\n', &mut line)
        .map_err(|_| ())?;
    if count == 0 {
        return Ok(None);
    }
    if line.len() > MAX_REQUEST || !line.ends_with(b"\n") {
        return Err(());
    }
    Ok(Some(line))
}

fn run_attachment(
    mut attachment: WorkspaceViewportAttachment,
    frame: WireFrame,
    mut input: impl BufRead,
    mut output: impl Write,
) -> Result<(), ()> {
    message(
        &mut output,
        &serde_json::json!({"schema":SCHEMA,"kind":"attached","frame":frame}),
    )?;
    let mut previous = 0;
    loop {
        let Some(line) = read_line(&mut input)? else {
            return Ok(());
        };
        let request: Request = serde_json::from_slice(&line).map_err(|_| ())?;
        let (request_id, operation) = request.into_operation()?;
        if request_id <= previous {
            return Err(());
        }
        previous = request_id;
        let detach = matches!(operation, Operation::Detach);
        let mut result = attachment.execute(operation).map_err(|_| ())?;
        if let WorkspaceViewportReply::Polled { update } = &mut result {
            update.status = jterm_core::review_input::safe_inline_display(
                &jterm_core::redact::redact_secrets(&update.status),
                256,
            );
        }
        message(
            &mut output,
            &serde_json::json!({"schema":SCHEMA,"request_id":request_id,"result":result}),
        )?;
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
    fn output_is_one_bounded_json_line() {
        let mut output = Vec::new();
        message(
            &mut output,
            &serde_json::json!({"schema":SCHEMA,"request_id":1,"result":{"kind":"receipt"}}),
        )
        .unwrap();
        assert_eq!(output.iter().filter(|b| **b == b'\n').count(), 1);
        assert!(serde_json::from_slice::<serde_json::Value>(&output).is_ok());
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
            assert!(run_project(&state, 24, 80, input.as_slice(), &mut output).is_err());
            assert!(output.is_empty());
            assert!(!state.exists());
        }
        let partial = serde_json::to_vec(&target).unwrap();
        assert!(run_project(&state, 24, 80, partial.as_slice(), Vec::new()).is_err());
        assert!(!state.exists());
    }
}
