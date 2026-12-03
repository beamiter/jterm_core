//! Interactive access to an existing native Agent through the owning host.
//! Both local and authenticated SSH invocations use the same local socket.
use super::client::{command_request, connect};
use super::ownership::Paths;
use super::{
    NativeControlLease, NativeFollowUpText, NativeSnapshot, RunningNativeSession, WorkspaceCommand,
    WorkspaceReply,
};
use crate::agent_task::{NativePromptPolicy, NATIVE_AGENT_FOLLOW_UP_MAX_BYTES};
use crate::review_input::{safe_inline_display, safe_multiline_display};
use std::io::{self, BufRead, IsTerminal, Read, Write};
use uuid::Uuid;

fn request(paths: &Paths, command: WorkspaceCommand) -> Result<WorkspaceReply, String> {
    command_request(connect(paths, false, None)?, command)
}

pub(super) fn print_validation_events() -> Result<(), String> {
    const MAX_BINDING_BYTES: u64 = 4096;
    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .take(MAX_BINDING_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_BINDING_BYTES {
        return Err("Workspace binding exceeds 4096 bytes".into());
    }
    let binding: crate::agent_task::EvaTaskBinding =
        serde_json::from_slice(&bytes).map_err(|_| "Expected an Eva handoff binding on stdin")?;
    binding.validate().map_err(|error| error.to_string())?;
    let paths = Paths::existing(Paths::locate()?.state)?;
    let WorkspaceReply::EvaHandoff { evidence } = request(
        &paths,
        WorkspaceCommand::InspectEvaHandoffWithShellValidation {
            binding: binding.clone(),
        },
    )?
    else {
        return Err("Workspace did not return handoff evidence".into());
    };
    let events = match evidence {
        Some(proof) => proof.validation_events(&binding)?,
        None => vec![],
    };
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, &events).map_err(|error| error.to_string())?;
    writeln!(output).map_err(|error| error.to_string())
}

fn running(paths: &Paths) -> Result<Vec<RunningNativeSession>, String> {
    match request(paths, WorkspaceCommand::ListRunningNative)? {
        WorkspaceReply::RunningNative { sessions } => Ok(sessions),
        _ => Err("Session host did not return running native Agents".into()),
    }
}

pub(super) fn print_running() -> Result<(), String> {
    let sessions = running(&Paths::locate()?)?;
    let mut output = io::stdout().lock();
    serde_json::to_writer_pretty(&mut output, &sessions).map_err(|error| error.to_string())?;
    writeln!(output).map_err(|error| error.to_string())
}

pub(super) fn continue_session(epoch: Uuid) -> Result<(), String> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(
            "An interactive terminal is required. Use ssh -t for an SSH connection.".into(),
        );
    }
    let paths = Paths::locate()?;
    let session = running(&paths)?
        .into_iter()
        .find(|session| session.runtime_epoch == epoch)
        .ok_or("No running native Agent matches this runtime epoch")?;
    let WorkspaceReply::Native {
        snapshot,
        control: Some(control),
    } = request(
        &paths,
        WorkspaceCommand::AttachRunningNative {
            id: session.id,
            epoch,
            view: Uuid::new_v4().to_string(),
        },
    )?
    else {
        return Err("Session host did not grant native control".into());
    };

    let result = interact(&paths, &control, epoch, snapshot);
    let detached = request(&paths, WorkspaceCommand::DetachNative { control });
    result.and(detached.map(|_| ()))
}

fn interact(
    paths: &Paths,
    control: &NativeControlLease,
    epoch: Uuid,
    mut snapshot: Box<NativeSnapshot>,
) -> Result<(), String> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    const HELP: &str = "Enter show, send TEXT, or detach.";
    writeln!(output, "{HELP}").map_err(|error| error.to_string())?;
    display(&mut output, &snapshot).map_err(|error| error.to_string())?;
    loop {
        let Some(line) = read_line(&mut input, &mut output, "native> ")? else {
            return Ok(());
        };
        match line.as_str() {
            "detach" => return Ok(()),
            "show" => {
                let WorkspaceReply::Native {
                    snapshot: current, ..
                } = request(
                    paths,
                    WorkspaceCommand::ReadRunningNative {
                        control: control.clone(),
                        epoch,
                    },
                )?
                else {
                    return Err("Session host did not return the current native turn".into());
                };
                snapshot = current;
                display(&mut output, &snapshot).map_err(|error| error.to_string())?;
            }
            command if command.starts_with("send ") => {
                if !snapshot.can_prompt {
                    writeln!(output, "Use show when the Agent reaches a review point.")
                        .map_err(|error| error.to_string())?;
                    continue;
                }
                let text = &command["send ".len()..];
                let policy = NativePromptPolicy {
                    share_command_context: true,
                    redact_secrets: true,
                };
                let preview =
                    match crate::agent_task::native::build_native_follow_up_prompt(text, policy) {
                        Ok(prompt) => {
                            safe_multiline_display(&prompt.text, NATIVE_AGENT_FOLLOW_UP_MAX_BYTES)
                        }
                        Err(error) => {
                            writeln!(output, "{error}").map_err(|error| error.to_string())?;
                            continue;
                        }
                    };
                writeln!(output, "\n{preview}\n").map_err(|error| error.to_string())?;
                let Some(confirmation) = read_line(
                    &mut input,
                    &mut output,
                    "Share this follow-up with the Agent in the current task context? [y/N] ",
                )?
                else {
                    return Ok(());
                };
                if confirmation != "y" {
                    continue;
                }
                match request(paths, WorkspaceCommand::PromptRunningNative {
                    control: control.clone(),
                    epoch,
                    sequence: snapshot.sequence,
                    operation: Uuid::new_v4().to_string(),
                    text: NativeFollowUpText(text.into()),
                }) {
                    Ok(WorkspaceReply::Native { snapshot: current, .. }) => {
                        snapshot = current;
                        snapshot.can_prompt = false;
                        writeln!(output, "Follow-up accepted. Use show to read the turn.")
                    }
                    Ok(_) => return Err("Session host did not confirm the follow-up. Use show before sending again.".into()),
                    Err(error) => {
                        snapshot.can_prompt = false;
                        let error = safe_inline_display(&error, 1024);
                        writeln!(output, "Follow-up unconfirmed. Use show before sending again. {error}")
                    }
                }.map_err(|error| error.to_string())?;
            }
            _ => writeln!(output, "{HELP}").map_err(|error| error.to_string())?,
        }
    }
}

fn read_line(
    input: &mut impl BufRead,
    output: &mut impl Write,
    prompt: &str,
) -> Result<Option<String>, String> {
    write!(output, "{prompt}")
        .and_then(|()| output.flush())
        .map_err(|error| error.to_string())?;
    let mut line = String::new();
    let limit = NATIVE_AGENT_FOLLOW_UP_MAX_BYTES + "send \r\n".len();
    let size = input
        .take((limit + 1) as u64)
        .read_line(&mut line)
        .map_err(|error| error.to_string())?;
    if size == 0 {
        return Ok(None);
    }
    if size > limit || !line.ends_with('\n') {
        return Err("Incomplete or oversized native command".into());
    }
    line.pop();
    if line.ends_with('\r') {
        line.pop();
    }
    Ok(Some(line))
}

fn display(output: &mut impl Write, snapshot: &NativeSnapshot) -> io::Result<()> {
    let title = crate::redact::redact_secrets(&snapshot.task.title);
    writeln!(
        output,
        "{} ({})",
        safe_inline_display(&title, 240),
        snapshot.task.status.label()
    )?;
    if let Some(view) = &snapshot.view {
        let text = crate::redact::redact_secrets(&view.agent_text);
        writeln!(output, "{}", safe_multiline_display(&text, 16 * 1024))?;
        if !view.pending_approvals.is_empty() {
            writeln!(
                output,
                "Pending review. Detach to respond in a native task window."
            )?;
        }
    }
    if snapshot.can_prompt {
        writeln!(output, "Ready for a follow-up.")?;
    }
    Ok(())
}
