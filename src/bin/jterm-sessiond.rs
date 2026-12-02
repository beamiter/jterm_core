//! Optional standalone entrypoint. Frontends also embed the same dispatcher,
//! so installing any terminal does not require installing this binary.
use std::io::{self, Write};

fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|flag| flag == "--shell-events") {
        let Some(session_id) = args.next().and_then(|id| id.into_string().ok()) else {
            shell_events_usage();
        };
        if args.next().is_some() {
            shell_events_usage();
        }
        match write_shell_events(&session_id) {
            Ok(()) => return,
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return,
            Err(error) => {
                eprintln!("jterm-sessiond: {error}");
                std::process::exit(1);
            }
        }
    }
    if let Some(code) = jterm_core::agent_workspace::run_embedded_if_requested() {
        std::process::exit(code);
    }
    eprintln!("jterm-sessiond: use --jterm-session-host, or launch a session from a jterm Agent Workspace sidebar");
    eprintln!("List running Workspace terminals with --jterm-live-sessions and continue one with --jterm-reattach RUNTIME_EPOCH");
    eprintln!("For local jsh execution facts, use --shell-events SESSION_ID");
    std::process::exit(2);
}

fn shell_events_usage() -> ! {
    eprintln!("Usage: jterm-sessiond --shell-events SESSION_ID");
    std::process::exit(2);
}

fn write_shell_events(session_id: &str) -> io::Result<()> {
    let events = jterm_core::execution_journal::shell_events(session_id)?;
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    for event in events {
        serde_json::to_writer(&mut stdout, &event)?;
        stdout.write_all(b"\n")?;
    }
    stdout.flush()
}
