#![cfg(all(target_os = "linux", feature = "linux-pty"))]

//! Independent wire expectations exercised through an actual PTY child.
use jterm_engine::colors::TerminalDefaultColors;
use jterm_runtime::{pty_session::Session, viewport::ViewportRequest};
use std::{
    ffi::OsString,
    fs,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

const CHILD: &str = r#"
import os, select, sys, termios, time, tty
from pathlib import Path

def read_reply(size):
    deadline = time.monotonic() + 5
    answer = b""
    while len(answer) < size:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([0], [], [], remaining)[0]:
            raise TimeoutError(f"PTY reply is incomplete: {answer!r}")
        answer += os.read(0, 4096)
    while select.select([0], [], [], .04)[0]:
        answer += os.read(0, 4096)
        if time.monotonic() >= deadline:
            raise TimeoutError("extra replies did not stop")
    return answer.hex()

def await_step(expected):
    assert select.select([0], [], [], 5)[0], expected
    assert os.read(0, 1) == expected, expected

def sync_scenario(output):
    os.write(1, b"A")
    await_step(b"B")
    os.write(1, b"\033[?2026h\033[1;1HB\033[2;3H\033[6n\033[?2026$p")
    output.write_text(read_reply(17) + "\n", encoding="ascii")
    await_step(b"E")
    os.write(1, b"\033[?2026l")
    await_step(b"C")
    os.write(1, b"\033[?2026h\033[1;1HC\033[?2026h")
    await_step(b"D")
    os.write(1, b"\033[?2026$p")
    with output.open("a", encoding="ascii") as wire:
        wire.write(read_reply(11) + "\n")
    os.write(1, b"\033[?2026l\033[1;2HD")
    await_step(b"R")
    os.write(1, b"\033[?2026h\033[1;1HE\033cR")
    await_step(b"X")
    os.write(1, b"\033[?2026h\033[1;1HX")

saved = termios.tcgetattr(0)
try:
    tty.setraw(0)
    if sys.argv[1] == "sync":
        sync_scenario(Path(sys.argv[3]))
        sys.exit(0)
    elif sys.argv[1] == "queries":
        os.write(1, b"\033[2;3H\033[6n\033[4;5H\033[6n"
                    b"\033]10;#112233\007\033]10;?\007\033[?7l\033[?7$p"
                    b"\033[?9999h\033[?7$p")
        replies = [read_reply(int(sys.argv[2]))]
    else:
        replies = []
        for intro in b"]P_X^":
            os.write(1, b"\033[2J\033[HAB\033" + bytes([intro]))
            os.write(1, b"x" * 4096)
            time.sleep(.04)
            os.write(1, b"x\033[H\033[6n\033\\Z\033[6n")
            replies.append(read_reply(int(sys.argv[2])))
    Path(sys.argv[3]).write_text("\n".join(replies) + "\n", encoding="ascii")
finally:
    termios.tcsetattr(0, termios.TCSANOW, saved)
"#;

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn exchange(scenario: &str, expected: &[&[u8]]) -> Session {
    let directory = std::env::temp_dir().join(format!(
        "jterm-appendix-a-{}-{scenario}",
        std::process::id()
    ));
    fs::create_dir(&directory).unwrap();
    let workspace = Scratch(directory);
    let output = workspace.0.join("wire.txt");
    let command = [
        OsString::from("/usr/bin/python3"),
        OsString::from("-c"),
        OsString::from(CHILD),
        OsString::from(scenario),
        OsString::from(expected[0].len().to_string()),
        output.clone().into_os_string(),
    ];
    let mut session = Session::spawn_command(5, 8, &command, Some(&workspace.0), &[]).unwrap();
    session.set_color_defaults(TerminalDefaultColors::default());
    let deadline = Instant::now() + Duration::from_secs(15);
    while !session.is_drained() {
        session.drive().unwrap();
        assert!(Instant::now() < deadline, "PTY child did not complete");
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        session.exit_code(),
        Some(0),
        "{}",
        session.terminal().visible_text()
    );
    let observed = fs::read_to_string(output).unwrap();
    let expected: Vec<String> = expected
        .iter()
        .map(|reply| reply.iter().map(|byte| format!("{byte:02x}")).collect())
        .collect();
    assert_eq!(observed.lines().collect::<Vec<_>>(), expected);
    println!(
        "{scenario} PTY replies: {}",
        observed.trim_end().replace('\n', " ")
    );
    session.close().unwrap();
    session
}

#[test]
fn vt002_rejected_strings_do_not_execute_embedded_commands_on_the_pty() {
    let session = exchange("control-strings", &[b"\x1b[1;4R".as_slice(); 5]);
    assert!(session.terminal().visible_text().starts_with("ABZ"));
}

#[test]
fn vt003_mixed_queries_keep_their_wire_order_on_the_pty() {
    let session = exchange(
        "queries",
        &[b"\x1b[2;3R\x1b[4;5R\x1b]10;rgb:1111/2222/3333\x07\x1b[?7;2$y\x1b[?7;2$y"],
    );
    let frame = session.terminal().frame().unwrap();
    assert_eq!((frame.cursor().row, frame.cursor().col), (3, 4));
    assert_eq!(frame.paint_colors().unwrap().dynamic_fg, Some((17, 34, 51)));
}

fn drive_until(session: &mut Session, condition: impl Fn(&Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        session.drive().unwrap();
        if condition(session) {
            return;
        }
        assert!(
            !session.is_drained() && Instant::now() < deadline,
            "PTY stalled: {}",
            session.terminal().visible_text()
        );
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn vt007_synchronized_output_keeps_pty_replies_and_releases_current_frames() {
    let directory =
        std::env::temp_dir().join(format!("jterm-appendix-a-{}-sync", std::process::id()));
    fs::create_dir(&directory).unwrap();
    let workspace = Scratch(directory);
    let output = workspace.0.join("sync-wire.txt");
    let command = [
        OsString::from("/usr/bin/python3"),
        OsString::from("-c"),
        OsString::from(CHILD),
        OsString::from("sync"),
        OsString::from("0"),
        output.clone().into_os_string(),
    ];
    let mut session = Session::spawn_command(5, 8, &command, Some(&workspace.0), &[]).unwrap();
    let request = ViewportRequest {
        top: None,
        painted_history: None,
    };
    let capture = |session: &Session| {
        request
            .capture(session.terminal(), session.is_exited())
            .unwrap()
            .map(|viewport| viewport.frame)
    };
    drive_until(&mut session, |session| {
        session.terminal().visible_text().starts_with("A")
    });
    let initial = capture(&session).unwrap();
    assert_eq!(initial.rows()[0].cells[0].character, 'A');

    assert_eq!(session.write(b"B").unwrap(), 1);
    drive_until(&mut session, |session| {
        session.terminal().visible_text().starts_with("B")
    });
    assert!(capture(&session).is_none());
    drive_until(&mut session, |_| {
        fs::metadata(&output).is_ok_and(|meta| meta.len() > 0)
    });
    let wire = fs::read_to_string(&output).unwrap();
    assert_eq!(wire.trim_end(), "1b5b323b33521b5b3f323032363b312479");
    assert_eq!(session.write(b"E").unwrap(), 1);
    drive_until(&mut session, |session| capture(session).is_some());
    let explicit_end = capture(&session).unwrap();
    assert_eq!(explicit_end.rows()[0].cells[0].character, 'B');
    assert!(explicit_end.stamp().revision > initial.stamp().revision);

    assert_eq!(session.write(b"C").unwrap(), 1);
    drive_until(&mut session, |session| {
        session.terminal().visible_text().starts_with("C")
    });
    assert!(capture(&session).is_none());
    session.resize(6, 10).unwrap();
    assert!(capture(&session).is_none());
    drive_until(&mut session, |session| capture(session).is_some());
    let watchdog = capture(&session).unwrap();
    assert_eq!(watchdog.rows().len(), 6);
    assert_eq!(watchdog.rows()[0].cells.len(), 10);
    assert_eq!(watchdog.rows()[0].cells[0].character, 'C');
    assert!(watchdog.stamp().revision > explicit_end.stamp().revision);

    assert_eq!(session.write(b"D").unwrap(), 1);
    drive_until(&mut session, |session| {
        session.terminal().visible_text().starts_with("CD")
    });
    let late_end = capture(&session).unwrap();
    assert_eq!(late_end.rows()[0].cells[1].character, 'D');
    assert!(late_end.stamp().revision > watchdog.stamp().revision);
    assert_eq!(session.write(b"R").unwrap(), 1);
    drive_until(&mut session, |session| {
        session.terminal().visible_text().starts_with("R")
    });
    let reset = capture(&session).unwrap();
    assert_eq!(reset.rows()[0].cells[1].character, ' ');

    assert_eq!(session.write(b"X").unwrap(), 1);
    drive_until(&mut session, Session::is_drained);
    assert_eq!(session.exit_code(), Some(0));
    let exit = capture(&session).unwrap();
    assert_eq!(exit.rows()[0].cells[0].character, 'X');
    assert!(exit.stamp().revision > reset.stamp().revision);
    let final_wire = fs::read_to_string(output).unwrap();
    assert_eq!(
        final_wire.lines().collect::<Vec<_>>(),
        [wire.trim_end(), "1b5b3f323032363b322479"]
    );
    println!(
        "sync PTY replies: {}; captured A -> B -> resized C -> CD -> R -> X",
        final_wire.trim_end().replace('\n', " ")
    );
    session.close().unwrap();
}
