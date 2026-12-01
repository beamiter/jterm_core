//! E08 real Linux PTY sessions, process-scoped resources and frame loans.
//! This probe has no renderer, window, shape cache or presentation surface.

use jterm_engine::{
    frame::CellFrame,
    frame_retention::{process_frame_budget, process_frame_usage, RetainedCellFrame},
    retained_bytes::RetainedBytesBudget,
    retained_history::process_history_usage,
};
use jterm_runtime::{
    pty_session::Session, runtime_wake::WakeSink, session_actor::process_input_usage,
};
use std::{
    ffi::OsString,
    fs,
    io::{self, Write},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

const READY: &[u8] = b"\r\nE08-READY\r\n";
const PAYLOAD: &str = "public-e08 0123456789 中文 e\u{301} 👩\u{200d}💻\r\n";

fn fixture() -> io::Result<()> {
    let mut attributes = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: stdin is the fixture's own PTY slave and termios is writable.
    if unsafe { libc::tcgetattr(0, attributes.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut attributes = unsafe { attributes.assume_init() };
    unsafe { libc::cfmakeraw(&mut attributes) };
    if unsafe { libc::tcsetattr(0, libc::TCSANOW, &attributes) } != 0 {
        return Err(io::Error::last_os_error());
    }
    io::stdout().write_all(READY)?;
    for descriptor in [0, 1] {
        let flags = unsafe { libc::fcntl(descriptor, libc::F_GETFL) };
        if flags < 0
            || unsafe { libc::fcntl(descriptor, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    let payload = PAYLOAD.repeat(64).into_bytes();
    let mut pending = Vec::new();
    let mut offset = 0;
    let mut pending_payload = false;
    let mut flood = false;
    let mut idle_marker = false;
    let mut quit = false;
    let mut final_marker = false;
    let mut payload_bytes = 0usize;
    loop {
        if offset == pending.len() {
            if final_marker {
                return Ok(());
            }
            offset = 0;
            pending_payload = false;
            pending = if quit {
                final_marker = true;
                format!("\r\nE08-DONE {payload_bytes}\r\n").into_bytes()
            } else if idle_marker {
                idle_marker = false;
                format!("\r\nE08-IDLE {payload_bytes}\r\n").into_bytes()
            } else if flood {
                pending_payload = true;
                payload.clone()
            } else {
                Vec::new()
            };
        }
        let mut descriptors = [
            libc::pollfd {
                fd: 0,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: 1,
                events: if pending.is_empty() { 0 } else { libc::POLLOUT },
                revents: 0,
            },
        ];
        if unsafe { libc::poll(descriptors.as_mut_ptr(), 2, 50) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if descriptors[0].revents & libc::POLLIN != 0 {
            let mut input = [0u8; 32];
            let count = unsafe { libc::read(0, input.as_mut_ptr().cast(), input.len()) };
            if count == 0 {
                return Ok(());
            }
            if count > 0 {
                for command in &input[..count as usize] {
                    match command {
                        b'F' => flood = true,
                        b'I' => {
                            flood = false;
                            idle_marker = true;
                        }
                        b'Q' => {
                            flood = false;
                            quit = true;
                        }
                        _ => {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "unexpected fixture input",
                            ))
                        }
                    }
                }
            }
        }
        if descriptors[1].revents & libc::POLLOUT != 0 {
            let remaining = &pending[offset..];
            let count = unsafe { libc::write(1, remaining.as_ptr().cast(), remaining.len()) };
            if count > 0 {
                offset += count as usize;
                if pending_payload {
                    payload_bytes += count as usize;
                }
            } else if count < 0 && io::Error::last_os_error().kind() != io::ErrorKind::WouldBlock {
                return Err(io::Error::last_os_error());
            }
        }
    }
}

fn process_identity(pid: u32) -> (u32, u64) {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let fields: Vec<_> = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .collect();
    (pid, fields[19].parse().unwrap())
}

fn memory(pid: u32, expected: (u32, u64)) -> (u64, u64) {
    assert_eq!(
        process_identity(pid),
        expected,
        "PID identity changed before memory sample"
    );
    let contents = fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).unwrap();
    let value = |name: &str| {
        contents
            .lines()
            .find_map(|line| {
                line.strip_prefix(name).map(|value| {
                    value
                        .split_whitespace()
                        .next()
                        .unwrap()
                        .parse::<u64>()
                        .unwrap()
                        * 1024
                })
            })
            .expect("RSS/PSS unavailable")
    };
    let result = (value("Rss:"), value("Pss:"));
    assert_eq!(
        process_identity(pid),
        expected,
        "PID identity changed during memory sample"
    );
    result
}

struct LiveSession {
    session: Session,
    identity: (u32, u64),
    wakes: Arc<AtomicU64>,
    read_bytes: usize,
}

impl LiveSession {
    fn spawn() -> Result<Self, String> {
        let executable = std::env::current_exe().unwrap();
        let mut session = Session::spawn_command(
            40,
            120,
            &[executable.into_os_string(), OsString::from("--fixture")],
            None,
            &[],
        )?;
        session.set_history_row_limit(1000);
        session.enable_grapheme_clusters();
        let identity = process_identity(session.child_pid().unwrap() as u32);
        let wakes = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&wakes);
        session
            .set_output_wake(WakeSink::new(move || {
                counter.fetch_add(1, Ordering::Relaxed);
            }))
            .unwrap();
        let mut live = Self {
            session,
            identity,
            wakes,
            read_bytes: 0,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !live.session.terminal().visible_text().contains("E08-READY") {
            live.drive();
            assert!(Instant::now() < deadline, "fixture did not become ready");
            thread::sleep(Duration::from_millis(1));
        }
        Ok(live)
    }

    fn drive(&mut self) {
        self.read_bytes += self.session.drive().unwrap();
        assert!(
            self.session.write_error().is_none(),
            "runtime writer failed"
        );
        assert_eq!(self.session.dropped_reply_bytes(), 0);
    }

    fn command(&mut self, command: u8) {
        self.session.submit_input(vec![command]).unwrap();
    }

    fn finish_flood(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.drive();
            if let Some(line) = self
                .session
                .terminal()
                .visible_text()
                .lines()
                .find_map(|line| line.trim().strip_prefix("E08-IDLE "))
            {
                let payload_bytes: usize = line.parse().unwrap();
                let marker_bytes = format!("\r\nE08-IDLE {payload_bytes}\r\n").len();
                assert_eq!(
                    self.read_bytes,
                    READY.len() + payload_bytes + marker_bytes,
                    "fixture accepted output disagrees with runtime byte consumption"
                );
                return;
            }
            assert!(Instant::now() < deadline, "fixture did not stop flooding");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn close(mut self) {
        self.command(b'Q');
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.session.is_drained() {
            self.drive();
            assert!(
                Instant::now() < deadline,
                "fixture did not drain its exit tail"
            );
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(self.session.exit_code(), Some(0));
        self.session.close().unwrap();
        while self.session.cleanup_pending()
            || fs::metadata(format!("/proc/{}", self.identity.0)).is_ok()
        {
            assert!(Instant::now() < deadline, "owned child did not release");
            thread::sleep(Duration::from_millis(1));
        }
    }
}

struct SampleContext {
    start: Instant,
    self_identity: (u32, u64),
    sequence: usize,
}

impl SampleContext {
    #[allow(clippy::too_many_arguments)] // One flat resource-receipt row.
    fn record(
        &mut self,
        requested: usize,
        refused: usize,
        phase: &str,
        sessions: &[LiveSession],
        loans: usize,
        loan_bytes: usize,
        deferred: usize,
        recovered: usize,
        lifecycle: usize,
    ) {
        let (rss, pss) = memory(self.self_identity.0, self.self_identity);
        let mut child_rss = 0;
        let mut child_pss = 0;
        for live in sessions {
            let values = memory(live.identity.0, live.identity);
            child_rss += values.0;
            child_pss += values.1;
        }
        let threads = fs::read_dir("/proc/self/task").unwrap().count();
        let descriptors = fs::read_dir("/proc/self/fd").unwrap().count();
        let wakes: u64 = sessions
            .iter()
            .map(|live| live.wakes.load(Ordering::Relaxed))
            .sum();
        let bytes: usize = sessions.iter().map(|live| live.read_bytes).sum();
        let history = process_history_usage();
        let frames = process_frame_usage();
        let input = process_input_usage();
        println!("{},{},{requested},{},{refused},{phase},{threads},{descriptors},{rss},{pss},{child_rss},{child_pss},{wakes},{bytes},{},{},{},{},{},{},{loans},{loan_bytes},{deferred},{recovered},{lifecycle}",
            self.sequence, self.start.elapsed().as_nanos(), sessions.len(),
            history.retained_bytes, history.peak_retained_bytes, frames.retained_bytes,
            frames.peak_retained_bytes, input.reserved_bytes, input.peak_reserved_bytes);
        io::stdout().flush().unwrap();
        self.sequence += 1;
    }
}

fn pressure(old: CellFrame, latest: CellFrame) -> bool {
    assert_ne!(old.stamp(), latest.stamp());
    let capacity = old
        .retained_delivery_bytes()
        .max(latest.retained_delivery_bytes());
    let budget = Arc::new(RetainedBytesBudget::new(capacity));
    let mut mailbox = RetainedCellFrame::try_retain(old, &budget).unwrap();
    let borrowed = mailbox.clone();
    let expected = latest.stamp();
    let latest = mailbox.try_replace(latest).unwrap_err();
    let latest = RetainedCellFrame::try_retain(latest, &budget)
        .err()
        .expect("borrowed frame did not apply budget pressure");
    assert_eq!(
        budget.usage().retained_bytes,
        mailbox.retained_delivery_bytes()
    );
    drop(borrowed);
    mailbox.try_replace(latest).unwrap();
    assert_eq!(mailbox.stamp(), expected);
    drop(mailbox);
    assert_eq!(budget.usage().retained_bytes, 0);
    true
}

fn phase(
    context: &mut SampleContext,
    requested: usize,
    refused: usize,
    name: &str,
    sessions: &mut [LiveSession],
    seconds: f64,
    loans: &[RetainedCellFrame],
) {
    context.record(
        requested,
        refused,
        &format!("{name}_start"),
        sessions,
        loans.len(),
        loans
            .iter()
            .map(|frame| frame.retained_delivery_bytes())
            .sum(),
        0,
        0,
        0,
    );
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    let mut sample_at = Instant::now();
    while Instant::now() < deadline {
        for live in sessions.iter_mut() {
            live.drive();
        }
        if Instant::now() >= sample_at {
            context.record(
                requested,
                refused,
                name,
                sessions,
                loans.len(),
                loans
                    .iter()
                    .map(|frame| frame.retained_delivery_bytes())
                    .sum(),
                0,
                0,
                0,
            );
            sample_at = Instant::now() + Duration::from_secs(1);
        }
        thread::sleep(Duration::from_millis(5));
    }
    context.record(
        requested,
        refused,
        &format!("{name}_done"),
        sessions,
        loans.len(),
        loans
            .iter()
            .map(|frame| frame.retained_delivery_bytes())
            .sum(),
        0,
        0,
        0,
    );
}

fn run(seconds: f64, lifecycle: usize, soak_seconds: f64, soak_only: bool) {
    // Initialize the intentional process-wide cleanup worker before baselines.
    LiveSession::spawn().unwrap().close();
    thread::sleep(Duration::from_millis(20));
    let mut context = SampleContext {
        start: Instant::now(),
        self_identity: process_identity(std::process::id()),
        sequence: 0,
    };
    context.record(0, 0, "baseline", &[], 0, 0, 0, 0, 0);
    for requested in [1, 4, 16, 64].into_iter().filter(|_| !soak_only) {
        let mut sessions = Vec::new();
        let mut refused = 0;
        for _ in 0..requested {
            match LiveSession::spawn() {
                Ok(session) => sessions.push(session),
                Err(error) if error == "session capacity exhausted" => refused += 1,
                Err(error) => panic!("unexpected session refusal: {error}"),
            }
        }
        assert_eq!(sessions.len(), requested.min(32));
        assert_eq!(refused, requested.saturating_sub(32));
        let loans: Vec<_> = sessions
            .iter()
            .map(|live| {
                RetainedCellFrame::try_retain(
                    live.session.terminal().frame().unwrap(),
                    process_frame_budget(),
                )
                .unwrap()
            })
            .collect();
        phase(
            &mut context,
            requested,
            refused,
            "idle",
            &mut sessions,
            seconds,
            &loans,
        );
        for live in &mut sessions {
            live.command(b'F');
        }
        phase(
            &mut context,
            requested,
            refused,
            "flood_borrowed",
            &mut sessions,
            seconds,
            &loans,
        );
        for live in &mut sessions {
            live.command(b'I');
        }
        for live in &mut sessions {
            live.drive();
        }
        for live in &mut sessions {
            live.finish_flood();
        }
        let old: Vec<_> = loans.iter().map(|frame| (**frame).clone()).collect();
        drop(loans);
        assert_eq!(process_frame_usage().retained_bytes, 0);
        let recovered = sessions
            .iter()
            .zip(old)
            .filter(|(live, old)| pressure(old.clone(), live.session.terminal().frame().unwrap()))
            .count();
        assert_eq!(recovered, sessions.len());
        context.record(
            requested,
            refused,
            "released_recovered",
            &sessions,
            0,
            0,
            recovered,
            recovered,
            0,
        );
        for live in sessions {
            live.close();
        }
        assert_eq!(process_history_usage().retained_bytes, 0);
        assert_eq!(process_frame_usage().retained_bytes, 0);
        assert_eq!(process_input_usage().reserved_bytes, 0);
        context.record(requested, refused, "closed", &[], 0, 0, 0, 0, 0);
    }
    for cycle in 1..=lifecycle {
        LiveSession::spawn().unwrap().close();
        if cycle == lifecycle || cycle % 10 == 0 {
            context.record(1, 0, "lifecycle_closed", &[], 0, 0, 0, 0, cycle);
        }
    }
    if soak_seconds > 0.0 {
        let mut sessions: Vec<_> = (0..16).map(|_| LiveSession::spawn().unwrap()).collect();
        let loans: Vec<_> = sessions
            .iter()
            .map(|live| {
                RetainedCellFrame::try_retain(
                    live.session.terminal().frame().unwrap(),
                    process_frame_budget(),
                )
                .unwrap()
            })
            .collect();
        // One controlled producer and fifteen idle sessions during the soak.
        sessions[0].command(b'F');
        phase(
            &mut context,
            16,
            0,
            "soak_one_flood",
            &mut sessions,
            soak_seconds,
            &loans,
        );
        sessions[0].command(b'I');
        sessions[0].finish_flood();
        drop(loans);
        for live in sessions {
            live.close();
        }
        context.record(16, 0, "soak_closed", &[], 0, 0, 0, 0, lifecycle);
    }
    assert_eq!(process_history_usage().retained_bytes, 0);
    assert_eq!(process_frame_usage().retained_bytes, 0);
    assert_eq!(process_input_usage().reserved_bytes, 0);
}

fn main() {
    let arguments: Vec<_> = std::env::args().collect();
    if arguments.iter().any(|argument| argument == "--fixture") {
        fixture().unwrap();
        return;
    }
    let value = |name: &str, default: &str| {
        arguments
            .iter()
            .position(|argument| argument == name)
            .map(|index| {
                arguments
                    .get(index + 1)
                    .expect("missing argument value")
                    .as_str()
            })
            .unwrap_or(default)
            .to_owned()
    };
    let seconds: f64 = value("--seconds", "60").parse().unwrap();
    let lifecycle: usize = value("--lifecycle", "100").parse().unwrap();
    let soak: f64 = value("--soak-seconds", "0").parse().unwrap();
    assert!(seconds.is_finite() && seconds > 0.0 && seconds <= 3600.0);
    assert!(soak.is_finite() && (0.0..=86400.0).contains(&soak));
    println!("sample,elapsed_ns,requested_sessions,active_sessions,capacity_refusals,phase,probe_threads,probe_fds,probe_rss_bytes,probe_pss_bytes,fixture_rss_sum_bytes,fixture_pss_sum_bytes,wakes_total,read_bytes,history_current_bytes,history_peak_bytes,frames_current_bytes,frames_peak_bytes,input_current_bytes,input_peak_bytes,borrowed_frames,borrowed_delivery_bytes,deferred_frames,recovered_frames,lifecycle_completed");
    run(
        seconds,
        lifecycle,
        soak,
        arguments.iter().any(|argument| argument == "--soak-only"),
    );
}
