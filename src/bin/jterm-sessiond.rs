//! Optional standalone entrypoint. Frontends also embed the same dispatcher,
//! so installing any terminal does not require installing this binary.
use std::io::{self, Write};
use std::os::fd::AsRawFd;

#[path = "jterm-sessiond/browser_catalog.rs"]
mod browser_catalog;
#[path = "jterm-sessiond/browser_mission.rs"]
mod browser_mission;
#[path = "jterm-sessiond/browser_project.rs"]
mod browser_project;
#[path = "jterm-sessiond/browser_terminal.rs"]
mod browser_terminal;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let flag = args.next();
    if flag
        .as_ref()
        .is_some_and(|flag| flag == "--jterm-browser-mission")
    {
        let parsed = (|| {
            let state = std::path::PathBuf::from(args.next()?);
            let id = args.next()?.into_string().ok()?;
            (args.next().is_none() && state.is_absolute() && browser_mission::valid_id(&id))
                .then_some((state, id))
        })();
        let Some((state, id)) = parsed else {
            eprintln!(
                "Usage: jterm-sessiond --jterm-browser-mission ABSOLUTE_STATE_DIR MISSION_ID"
            );
            std::process::exit(2);
        };
        let result = browser_mission::read(&state, &id)
            .map_err(|_| ())
            .and_then(|mission| browser_mission::write(&mission, io::stdout().lock()));
        if result.is_err() {
            eprintln!("jterm-sessiond: browser Mission unavailable");
            std::process::exit(1);
        }
        return;
    }
    if flag
        .as_ref()
        .is_some_and(|flag| flag == "--jterm-browser-project-native")
    {
        let parsed = (|| {
            let state = std::path::PathBuf::from(args.next()?);
            (args.next().is_none() && state.is_absolute()).then_some(state)
        })();
        let Some(state) = parsed else {
            eprintln!("Usage: jterm-sessiond --jterm-browser-project-native ABSOLUTE_STATE_DIR");
            std::process::exit(2);
        };
        if jterm_core::agent_workspace::run_browser_project_native(
            &state,
            io::stdin().lock(),
            io::stdout().lock(),
        )
        .is_err()
        {
            eprintln!("jterm-sessiond: browser project Agent unavailable or request rejected");
            std::process::exit(1);
        }
        return;
    }
    if flag
        .as_ref()
        .is_some_and(|flag| flag == "--jterm-browser-project")
    {
        let parsed = (|| {
            let state = std::path::PathBuf::from(args.next()?);
            let root = args.next()?.into_string().ok()?;
            (args.next().is_none() && state.is_absolute()).then_some((state, root))
        })();
        let Some((state, root)) = parsed else {
            eprintln!(
                "Usage: jterm-sessiond --jterm-browser-project ABSOLUTE_STATE_DIR ABSOLUTE_ROOT"
            );
            std::process::exit(2);
        };
        let result = browser_project::read(&state, &root)
            .map_err(|_| ())
            .and_then(|snapshot| browser_project::write(&snapshot, io::stdout().lock()));
        if result.is_err() {
            eprintln!("jterm-sessiond: browser project unavailable");
            std::process::exit(1);
        }
        return;
    }
    if flag
        .as_ref()
        .is_some_and(|flag| flag == "--jterm-browser-project-terminal")
    {
        let parsed = (|| {
            let state = std::path::PathBuf::from(args.next()?);
            let rows = args.next()?.into_string().ok()?.parse().ok()?;
            let cols = args.next()?.into_string().ok()?.parse().ok()?;
            (args.next().is_none() && state.is_absolute()).then_some((state, rows, cols))
        })();
        let Some((state, rows, cols)) = parsed else {
            eprintln!("Usage: jterm-sessiond --jterm-browser-project-terminal ABSOLUTE_STATE_DIR ROWS COLS");
            std::process::exit(2);
        };
        if browser_terminal::run_project(
            &state,
            rows,
            cols,
            io::stdin().lock(),
            io::stdout().lock(),
        )
        .is_err()
        {
            eprintln!("jterm-sessiond: browser project terminal unavailable or request rejected");
            std::process::exit(1);
        }
        return;
    }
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
    let watch_shell = flag
        .as_ref()
        .is_some_and(|flag| flag == "--watch-shell-events");
    if watch_shell || flag.is_some_and(|flag| flag == "--shell-events") {
        let Some(session_id) = args.next().and_then(|id| id.into_string().ok()) else {
            shell_events_usage();
        };
        if args.next().is_some() {
            shell_events_usage();
        }
        let result = if watch_shell {
            watch_shell_events(session_id)
        } else {
            write_shell_events(&session_id)
        };
        match result {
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
    eprintln!(
        "List running Workspace terminals with --jterm-live-sessions [--table] [--filter TEXT]"
    );
    eprintln!(
        "Continue with --jterm-reattach RUNTIME_EPOCH or --jterm-reattach --pick [--filter TEXT]"
    );
    eprintln!("For local jsh execution facts, use --shell-events SESSION_ID");
    eprintln!("For a continuous local feed, use --watch-shell-events SESSION_ID");
    std::process::exit(2);
}

fn shell_events_usage() -> ! {
    eprintln!("Usage: jterm-sessiond --shell-events SESSION_ID");
    eprintln!("   or: jterm-sessiond --watch-shell-events SESSION_ID");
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

fn watch_shell_events(session_id: String) -> io::Result<()> {
    #[derive(serde::Serialize)]
    struct Snapshot<'a> {
        schema_version: u32,
        session_id: &'a str,
        events: &'a [organism_contracts::EventEnvelope],
    }

    let mut watch = jterm_core::execution_journal::ShellEventWatch::open(session_id.clone())?;
    let stdout = io::stdout().lock();
    let mut outlet = libc::pollfd {
        fd: stdout.as_raw_fd(),
        events: 0,
        revents: 0,
    };
    let mut stdout = io::BufWriter::new(stdout);
    loop {
        if let Some(events) = watch.poll()? {
            serde_json::to_writer(
                &mut stdout,
                &Snapshot {
                    schema_version: 1,
                    session_id: &session_id,
                    events,
                },
            )?;
            stdout.write_all(b"\n")?;
            stdout.flush()?;
        }
        // A pipe whose consumer exited wakes poll even with no requested
        // events. Idle subscriptions therefore do not outlive their reader.
        // SAFETY: stdout remains open and outlet is valid for one pollfd.
        let result = unsafe { libc::poll(&mut outlet, 1, 500) };
        if result < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        } else if result > 0 {
            return Ok(());
        }
    }
}

fn browser_catalog_usage() -> ! {
    eprintln!("Usage: jterm-sessiond --jterm-browser-catalog ABSOLUTE_STATE_DIR");
    std::process::exit(2);
}
