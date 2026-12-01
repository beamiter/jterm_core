#![cfg(all(target_os = "linux", feature = "linux-pty"))]

//! Independent wire expectations exercised through an actual PTY child.
use jterm_engine::colors::TerminalDefaultColors;
use jterm_runtime::pty_session::Session;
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

saved = termios.tcgetattr(0)
try:
    tty.setraw(0)
    if sys.argv[1] == "queries":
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
