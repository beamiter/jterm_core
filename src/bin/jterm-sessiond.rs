//! Optional standalone entrypoint. Frontends also embed the same dispatcher,
//! so installing any terminal does not require installing this binary.
use std::io::{self, Write};

#[path = "jterm-sessiond/browser_catalog.rs"]
mod browser_catalog;
#[path = "jterm-sessiond/browser_terminal.rs"]
mod browser_terminal;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let flag = args.next();
    if flag
        .as_ref()
        .is_some_and(|flag| flag == "--jterm-browser-native")
    {
        let parsed = (|| {
            let state = std::path::PathBuf::from(args.next()?);
            let epoch = args.next()?.into_string().ok()?.parse().ok()?;
            (args.next().is_none() && state.is_absolute()).then_some((state, epoch))
        })();
        let Some((state, epoch)) = parsed else {
            eprintln!(
                "Usage: jterm-sessiond --jterm-browser-native ABSOLUTE_STATE_DIR RUNTIME_EPOCH"
            );
            std::process::exit(2);
        };
        if jterm_core::agent_workspace::run_browser_native(
            &state,
            epoch,
            io::stdin().lock(),
            io::stdout().lock(),
        )
        .is_err()
        {
            eprintln!("jterm-sessiond: browser native task unavailable or request unconfirmed");
            std::process::exit(1);
        }
        return;
    }
    if flag
        .as_ref()
        .is_some_and(|flag| flag == "--jterm-browser-terminal")
    {
        let parsed = (|| {
            let state = std::path::PathBuf::from(args.next()?);
            let epoch = args.next()?.into_string().ok()?.parse().ok()?;
            let rows = args.next()?.into_string().ok()?.parse().ok()?;
            let cols = args.next()?.into_string().ok()?.parse().ok()?;
            (args.next().is_none() && state.is_absolute()).then_some((state, epoch, rows, cols))
        })();
        let Some((state, epoch, rows, cols)) = parsed else {
            eprintln!("Usage: jterm-sessiond --jterm-browser-terminal ABSOLUTE_STATE_DIR RUNTIME_EPOCH ROWS COLS");
            std::process::exit(2);
        };
        if browser_terminal::run(
            &state,
            epoch,
            rows,
            cols,
            io::stdin().lock(),
            io::stdout().lock(),
        )
        .is_err()
        {
            eprintln!("jterm-sessiond: browser terminal unavailable or request rejected");
            std::process::exit(1);
        }
        return;
    }
    if flag
        .as_ref()
        .is_some_and(|flag| flag == "--jterm-browser-catalog")
    {
        let Some(state) = args.next().map(std::path::PathBuf::from) else {
            browser_catalog_usage();
        };
        if args.next().is_some() || !state.is_absolute() {
            browser_catalog_usage();
        }
        let catalog = match browser_catalog::read(&state) {
            Ok(catalog) => catalog,
            Err(error) => {
                eprintln!("jterm-sessiond: {error}");
                std::process::exit(1);
            }
        };
        if let Err(error) = browser_catalog::write(&catalog, io::stdout().lock()) {
            if error.kind() != io::ErrorKind::BrokenPipe {
                eprintln!("jterm-sessiond: browser catalog output failed");
                std::process::exit(1);
            }
        }
        return;
    }
    if flag.is_some_and(|flag| flag == "--shell-events") {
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

fn browser_catalog_usage() -> ! {
    eprintln!("Usage: jterm-sessiond --jterm-browser-catalog ABSOLUTE_STATE_DIR");
    std::process::exit(2);
}
