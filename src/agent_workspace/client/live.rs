//! Local views of the existing host's live terminal list. A selection keeps
//! both identities from the snapshot. It never starts or resumes a provider.
use super::{command_request, connect, Paths, RawTerminal, WorkspaceCommand, WorkspaceReply};
use crate::agent_workspace::{ConversationId, LiveTerminalSession, RuntimeState};
use crate::review_input::safe_inline_display;
use std::io::{self, Read, Write};
use uuid::Uuid;

pub(super) enum Target {
    Exact(Uuid),
    Pick,
}

impl Target {
    pub(super) fn parse(text: &str) -> Option<Self> {
        match text {
            "--pick" => Some(Self::Pick),
            _ => Uuid::parse_str(text).ok().map(Self::Exact),
        }
    }
}

fn snapshot() -> Result<Vec<LiveTerminalSession>, String> {
    let stream = connect(&Paths::locate()?, false, None)?;
    let WorkspaceReply::LiveTerminals { sessions } =
        command_request(stream, WorkspaceCommand::ListLiveTerminals)?
    else {
        return Err("Session host did not return live terminals".into());
    };
    Ok(sessions)
}

pub(super) fn print(table: bool) -> Result<(), String> {
    let sessions = snapshot()?;
    let mut output = io::stdout().lock();
    if table {
        write_table(&sessions, &mut output).map_err(|error| error.to_string())
    } else {
        serde_json::to_writer_pretty(&mut output, &sessions).map_err(|error| error.to_string())?;
        writeln!(output).map_err(|error| error.to_string())
    }
}

fn label(row: &LiveTerminalSession) -> String {
    format!(
        "{}  {}",
        safe_inline_display(&row.provider, 32),
        safe_inline_display(&row.title, 160)
    )
}

fn write_table(sessions: &[LiveTerminalSession], mut output: impl Write) -> io::Result<()> {
    if sessions.is_empty() {
        return writeln!(output, "No live Workspace terminals.");
    }
    writeln!(
        output,
        "{:36}  {:8}  PROVIDER  TITLE",
        "RUNTIME EPOCH", "STATE"
    )?;
    for row in sessions {
        let state = match row.state {
            RuntimeState::Running => "detached",
            RuntimeState::Attached => "attached",
            _ => "inactive",
        };
        writeln!(
            output,
            "{:36}  {state:8}  {}",
            safe_inline_display(&row.epoch, 36),
            label(row)
        )?;
    }
    Ok(())
}

pub(super) fn pick() -> Result<Option<(Uuid, ConversationId)>, String> {
    let sessions = snapshot()?;
    // Only the rows shown can be selected. A new list or a restarted process
    // must not redirect a number to a different PTY after the prompt appears.
    let rows = sessions
        .iter()
        .filter(|row| row.state == RuntimeState::Running)
        .map(|row| Uuid::parse_str(&row.epoch).map(|epoch| (epoch, row)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "Session host returned an invalid runtime epoch")?;
    if rows.is_empty() {
        return Err(
            "No detached Workspace terminals. Press Ctrl+] in the attached view to detach.".into(),
        );
    }
    let _mode = RawTerminal::enter(true)?;
    let mut output = io::stdout().lock();
    let choice = choose(&rows, io::stdin().lock(), &mut output).map_err(|err| err.to_string())?;
    Ok(choice.map(|index| (rows[index].0, rows[index].1.id.clone())))
}

fn choose(
    rows: &[(Uuid, &LiveTerminalSession)],
    mut input: impl Read,
    mut output: impl Write,
) -> io::Result<Option<usize>> {
    writeln!(output, "Detached Workspace terminals\r")?;
    for (index, (epoch, row)) in rows.iter().enumerate() {
        writeln!(
            output,
            "{:>3}  {}  {}\r",
            index + 1,
            &epoch.to_string()[..8],
            label(row)
        )?;
    }
    let mut number = String::new();
    loop {
        write!(
            output,
            "Choose a terminal by number and press Enter (q to cancel) > "
        )?;
        loop {
            output.flush()?;
            let mut key = [0];
            if input.read(&mut key)? == 0 {
                return Ok(None);
            }
            match key[0] {
                b'0'..=b'9' if number.len() < 10 => {
                    let digit = char::from(key[0]);
                    number.push(digit);
                    write!(output, "{digit}")?;
                }
                8 | 127 => {
                    if number.pop().is_some() {
                        write!(output, "\x08 \x08")?;
                    }
                }
                b'\r' | b'\n' => {
                    writeln!(output, "\r")?;
                    if number.is_empty() {
                        return Ok(None);
                    }
                    if let Ok(index) = number.parse::<usize>() {
                        if (1..=rows.len()).contains(&index) {
                            return Ok(Some(index - 1));
                        }
                    }
                    writeln!(output, "Invalid selection. Choose 1 to {}.\r", rows.len())?;
                    number.clear();
                    break;
                }
                // Cancel on Esc, Ctrl+C, Ctrl+D, q and unexpected input.
                // Never reinterpret part of a paste or escape sequence.
                _ => {
                    writeln!(output, "\r")?;
                    return Ok(None);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(title: &str) -> LiveTerminalSession {
        LiveTerminalSession {
            id: ConversationId("private-identity".into()),
            epoch: Uuid::new_v4().to_string(),
            title: title.into(),
            provider: "tool".into(),
            state: RuntimeState::Running,
        }
    }

    #[test]
    fn list_and_prompt_keep_titles_single_line_and_bounded() {
        let mut session = row(&format!("项目\r\n\x1b[2J\u{202e}{}", "长".repeat(200)));
        session.provider = "a\tb\u{2066}".into();
        let mut table = Vec::new();
        write_table(std::slice::from_ref(&session), &mut table).unwrap();
        let text = String::from_utf8(table).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains("项目") && text.contains('…'));
        assert!(!text.contains("private-identity"));
        assert!(!text.contains(['\t', '\r', '\x1b', '\u{202e}', '\u{2066}']));
        assert!(text.len() < 400);
    }

    #[test]
    fn menu_selects_by_position_even_for_duplicate_titles() {
        let sessions: Vec<_> = (0..12).map(|_| row("same title")).collect();
        let rows: Vec<_> = sessions
            .iter()
            .map(|row| (Uuid::parse_str(&row.epoch).unwrap(), row))
            .collect();
        for (input, expected) in [
            ("12\r", Some(11)),
            ("0\r13\r11\n", Some(10)),
            ("1\x082\r", Some(1)),
            ("1", None),
            ("\x1b[200~2\r", None),
            ("1a2\r", None),
            ("999999999991\r", None),
        ] {
            let selected = choose(&rows, input.as_bytes(), io::sink()).unwrap();
            assert_eq!(selected, expected, "{input:?}");
        }
    }
}
