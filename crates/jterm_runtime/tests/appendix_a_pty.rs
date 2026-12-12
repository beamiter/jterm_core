#![cfg(all(target_os = "linux", feature = "linux-pty"))]

//! Independent wire expectations exercised through an actual PTY child.
use jterm_engine::{
    colors::TerminalDefaultColors, native_window_ops::NativeWindowPixels, Color, UnderlineStyle,
};
use jterm_runtime::{pty_session::Session, viewport::ViewportRequest};
use std::{
    ffi::OsString,
    fs,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

const CHILD: &str = r#"
import fcntl, os, select, struct, sys, termios, time, tty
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

def write_shapes(packet, reply_size):
    replies = []
    for chunk in (len(packet), 1):
        for offset in range(0, len(packet), chunk):
            os.write(1, packet[offset:offset + chunk])
            if chunk == 1:
                time.sleep(.002)
        replies.append(read_reply(reply_size))
    return replies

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
    elif sys.argv[1] == "device-identity":
        packet = (b"\033[2;3HX\033[c\033[>c\033Z\033[6n"
                  b"\033 G\033[c\033[>c\033Z\033[6n\033 F")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "sgr-status":
        packet = b"\033[2;3H\033[1;4;38;2;11;22;33;48;5;240mA\033P$qm\033\\\033[6n"
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "named-colors":
        packet = (b"\033[2;3HX\033]10;red;LightGoldenrodYellow;gray50\007"
                  b"\033]4;1;RebeccaPurple\007\033]10;?;?;?\007\033]4;1;?\007\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "rectangular-bounds":
        packet = (b"\033c\033[1;1HABCDEFGH\033[5;1Habcdefgh\033[3;4H"
                  b"\033[88;6;1;99;99$x\033[1;9;99;99$z"
                  b"\033[1;1;1;2;1;6;1;1$v\033[1;1;1;2;1;1;9;1$v"
                  b"\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "page-geometry":
        packet = (b"\033[2;4r\033[?6h\033[2;3HX"
                  b"\033P$qt\033\\\033P$q$|\033\\\033P$q*|\033\\\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "palette-stack":
        packet = (b"\033[2;3H\033[31mX"
                  b"\033]10;#112233\033\\\033]11;#223344\033\\"
                  b"\033]12;#334455\033\\\033]4;1;#445566\033\\"
                  b"\033[#P\033[#R\033]10;#abcdef\033\\\033]4;1;#123456\033\\\033[#Q"
                  b"\033]10;?\033\\\033]11;?\033\\\033]12;?\033\\\033]4;1;?\033\\"
                  b"\033[#R\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "history-backfill":
        assert os.ttyname(0).startswith("/dev/pts/")
        def size():
            return struct.unpack("HHHH", fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8)))[:2]
        assert size() == (3, 8)
        os.write(1, b"A\r\nB\r\nC\r\nD\r\nE\033[6n")
        replies = [read_reply(6)]
        Path(sys.argv[3]).with_suffix(".ready").touch()
        deadline = time.monotonic() + 5
        while size() != (4, 8):
            if time.monotonic() >= deadline:
                raise TimeoutError(size())
            time.sleep(.01)
        os.write(1, b"\033[6n")
        replies.append(read_reply(6))
    elif sys.argv[1] == "active-primary-resize":
        assert os.ttyname(0).startswith("/dev/pts/")
        def size():
            return struct.unpack("HHHH", fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8)))[:2]
        assert size() == (5, 8)
        seed = (b"\033[1;1HA\033[1;8Ha\033[2;1HB\033[2;8Hb\033[3;1HC\033[4;1HD"
                b"\033[5;1HE\033[4;7H\0337\033[5;8HX")
        report = b"\033[6n\033[1$w"
        os.write(1, seed + report)
        reply_size = int(sys.argv[2])
        replies = [read_reply(reply_size)]
        Path(sys.argv[3]).with_suffix(".ready").touch()
        deadline = time.monotonic() + 5
        while size() != (3, 6):
            if time.monotonic() >= deadline:
                raise TimeoutError(size())
            time.sleep(.01)
        os.write(1, report + b"\0338" + report)
        replies.append(read_reply(2 * reply_size))
    elif sys.argv[1] == "hidden-primary-resize":
        assert os.ttyname(0).startswith("/dev/pts/")
        def size():
            return struct.unpack("HHHH", fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8)))[:2]
        assert size() == (5, 8)
        seed = (b"\033[1;1HA\033[2;1HB\033[3;1HC\033[4;1HD\033[5;1HE\033[5;2H\033[?1049h"
                b"\033[1;1HK\033[2;1HL\033[3;1HM\033[4;1HN\033[5;1HO\033[5;3H\033[6n")
        os.write(1, seed)
        replies = [read_reply(6)]
        Path(sys.argv[3]).with_suffix(".ready").touch()
        deadline = time.monotonic() + 5
        while size() != (3, 8):
            if time.monotonic() >= deadline:
                raise TimeoutError(size())
            time.sleep(.01)
        os.write(1, b"\033[6n\033[?1049l\033[6n")
        replies.append(read_reply(12))
    elif sys.argv[1] == "partial-horizontal-reverse-wrap":
        assert os.ttyname(0).startswith("/dev/pts/")
        packet = (b"\033[?69l\033[r\033[2J\033[?45l\033[?69h\033[3;6s\033[2;4r"
                  b"\033[2;3HABCDE\033[3;3H\033[D\033[6n\033[?45h\033[3;3H\033[D\033[6n"
                  b"\033[?1049h\033[3;3H\033[D\033[6n\033[?1049l\033[3;3H\033[D\033[6n"
                  b"\033[2;4H\033[2K\033[3;3H\033[D\033[6n\033[2;4H\033[0K\033[3;3H\033[D\033[6n"
                  b"\033[4;3HFFFF\033[6nG\033[6n\033[4;3H\033[D\033[6n\033[5;3H\033[D\033[6nY\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "classic-reverse-wrap":
        assert os.ttyname(0).startswith("/dev/pts/")
        packet = (b"\033[?69l\033[r\033[2J\033[?45h\033[2;1HXXXXXXXXX\033[?69h\033[3;6s\033[2;4r\033[3;3H\033[1D\033[6n"
                  b"\033[1;1H\010\033[6n\033[1;1H\0336\033[6n\033[3;5H" + "界".encode()
                  + b"\033[6n\033[1$w\033[2D\033[6n\033[1$wY\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "extended-reverse-wrap":
        assert os.ttyname(0).startswith("/dev/pts/")
        packet = (b"\033[?1045h\033[?69h\033[3;6s\033[3;4r\033[1;1H\033[6n\033[1D\033[6n"
                  b"\033[2;1H\010\033[6n\033[2;1H\0336\033[6n\033[2;7H" + "界".encode()
                  + b"\033[6n\033[1$w\033[2D\033[6n\033[1$wY\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "column-index-edge":
        assert os.ttyname(0).startswith("/dev/pts/")
        packet = (b"\033[?69h\033[3;6s\033[2;4r\033[?6l\033[?1045h\033[3;1H\0336\033[6n"
                  b"\033[3;7H" + "界".encode() + b"\033[6n\033[1$w\0339\033[6n\033[1$wY\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "relative-position":
        assert os.ttyname(0).startswith("/dev/pts/")
        wide = "界".encode()
        packet = (b"\033[?69h\033[3;6s\033[2;4r\033[?6l\033[3;5H" + wide + b"\033[6n\033[a\033[6n"
                  b"\033[4;5H" + wide + b"\033[6n\033[e\033[6n\033[?6h\033[2;3H"
                  b"\033[3a\033[3e\033[6n\033[?6l\033[3;5H\033[5C\033[5B\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "rectangular-fill":
        packet = (b"\033[H\033[0;1;31;45;7mA\033[1;34;42mB\033[0;4m"
                  b"\033[88;1;1;1;2$x\033[1;1;1;1#|\033[1;2;1;2#|\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "rectangular-selective-erase":
        line = "L界R".encode()
        packet = (b"\033[H\033[0;1;4;7;31;45m" + line + b"\033[2;1H" + line
                  + b"\033[2;3;2;3;0$r\033[1;2;1;2${\033[2;3;2;3${"
                    b"\033[1;2;1;2#|\033[1;3;1;3#|\033[2;2;2;2#|\033[2;3;2;3#|\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "rectangular-underline":
        assert os.ttyname(0).startswith("/dev/pts/")
        packet = (b"\033[H\033[0;21;31;44m" + "界".encode() +
                  b"\033[0m\033[2*x\033[1;1;1;2;4$r\033[1;2;1;2;24$r"
                  b"\033[1;1;1;1#|\033[1;2;1;2#|\033[1;1;1;2#|\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "rectangular-conceal":
        assert os.ttyname(0).startswith("/dev/pts/")
        packet = (b"\033[H\033[0;1;31;45mABCD\033[0;32;46m"
                  b"\033[1;1;1;1;8;28;8$r\033[1;2;1;2;8;8$t\033[1;3;1;3;8;28$r\033[1;4;1;4;8;28;8;8$t"
                  b"\033[1;1;1;1#|\033[1;2;1;2#|\033[1;3;1;3#|\033[1;4;1;4#|\033P$qm\033\\\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "selective-rectangle-drawn-blanks":
        assert os.ttyname(0).startswith("/dev/pts/")
        packet = (b"\033[1;1H\033[1;4;31;45mL" + "界R".encode() + b"\033[0m"
                  b"\033[1;3;1;3;0$r\033[2;1HA\t\033[3;4H\033[0;32;46m\033[6n\033P$qm\033\\"
                  b"\033[1;2;1;2${\033[1;2;1;3;5$r\033[2;5;2;5${\033[2;4;2;6;7$r"
                  b"\033[1;2;1;2#|\033[1;3;1;3#|\033[2;4;2;4#|\033[2;5;2;5#|\033[2;6;2;6#|\033[6n\033P$qm\033\\")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "rectangular-copy-clipped-source":
        assert os.ttyname(0).startswith("/dev/pts/")
        packet = (b"\033[H\033[1;4;31;44m" + "界A".encode() + b"\033[m"
                  b"\033[3;1HA\t\033[4;3H\033[0;32m\033P$qm\033\\\033[6n"
                  b"\033[1;2;1;2;1;2;3;1$v\033[2;3;2;3#|"
                  b"\033[3;3;3;3;1;2;4;1$v\033[2;4;2;4;7$r\033[3;3;3;3#|\033[2;4;2;4#|"
                  b"\033P$qm\033\\\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "wide-rendition-report":
        assert os.ttyname(0).startswith("/dev/pts/")
        packet = (b"\033[H\033[0;1;4;31;44m" + "界A".encode() + b"\033[0m"
                  b"\033[1;1;1;1#|\033[1;2;1;2#|\033[1;1;1;2#|\033[1;1;1;4#|"
                  b"\033[1;2;1;2;0$r\033[1;2;1;2#|\033[1;1;1;2#|\033[6n")
        replies = write_shapes(packet, int(sys.argv[2]))
    elif sys.argv[1] == "grapheme-mode":
        query = b"\033[?2027$p"
        text = "👩\u200d💻".encode()
        os.write(1, query + text + b"\033[6n\033[?2027h\033[2;1H" + query + text + b"\033[6n")
        replies = [read_reply(int(sys.argv[2]))]
    elif sys.argv[1] == "color-scheme":
        def expect(reply):
            assert read_reply(len(reply)) == reply.hex(), reply

        os.write(1, b"\033[?996n\033[?2031h\033[?2031$p")
        expect(b"\033[?997;1n\033[?2031;1$y")
        os.write(1, b"SUBSCRIBED")
        expect(b"\033[?997;2n")
        os.write(1, b"\033[?996n\033[?2031l\033[?2031$p")
        expect(b"\033[?997;2n\033[?2031;2$y")
        os.write(1, b" UNSUBSCRIBED")
        await_step(b"B")
        os.write(1, b"\033[?996n")
        expect(b"\033[?997;1n")
        sys.exit(0)
    elif sys.argv[1] == "resize-reports":
        def expect(reply):
            assert read_reply(len(reply)) == reply.hex(), reply

        def kernel_size():
            return struct.unpack("HHHH", fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8)))

        os.write(1, b"\033[?2048$p\033[?2048h\033[?2048h\033[?2048$p")
        initial = b"\033[48;5;28;0;0t"
        expect(b"\033[?2048;2$y" + initial + initial + b"\033[?2048;1$y")
        os.write(1, b"SUBSCRIBED")
        expect(b"\033[48;7;12;140;120t")
        assert kernel_size() == (7, 12, 120, 140), kernel_size()
        os.write(1, b"\r\nUPDATED")
        expect(b"\033[48;7;12;147;132t")
        assert kernel_size() == (7, 12, 132, 147), kernel_size()
        os.write(1, b"\r\nPRESERVE")
        await_step(b"C")
        assert kernel_size() == (7, 12, 132, 147), kernel_size()
        os.write(1, b"\033[?2048l\033[?2048$p")
        expect(b"\033[?2048;2$y")
        os.write(1, b"\r\nOFF")
        await_step(b"B")
        assert kernel_size() == (8, 16, 0, 0), kernel_size()
        sys.exit(0)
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

#[test]
fn hosted_device_identity_preserves_query_order_and_control_width_on_the_pty() {
    let reply =
        b"\x1b[?62;22c\x1b[>1;0;0c\x1b[?62;22c\x1b[2;4R\x9b?62;22c\x9b>1;0;0c\x9b?62;22c\x9b2;4R";
    let session = exchange("device-identity", &[reply.as_slice(); 2]);
    let frame = session.terminal().frame().unwrap();
    assert_eq!(frame.rows()[1].cells[2].character, 'X');
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn sgr_status_keeps_extended_params_grouped_across_pty_writes() {
    let reply = b"\x1bP1$r0;1;4;38:2::11:22:33;48:5:240m\x1b\\\x1b[2;4R";
    let session = exchange("sgr-status", &[reply.as_slice(); 2]);
    let frame = session.terminal().frame().unwrap();
    let cell = frame.rows()[1].cells[2];
    assert_eq!(cell.character, 'A');
    assert!(cell.flags.bold());
    assert_eq!(cell.flags.underline(), UnderlineStyle::Single);
    assert_eq!(cell.foreground, Color::Rgb(11, 22, 33));
    assert_eq!(cell.background, Color::Indexed(240));
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn rectangular_fill_reports_preserved_paint_on_the_pty() {
    let reply = b"\x1b[0;4;31;45m\x1b[0;4;34;42m\x1b[1;3R";
    let session = exchange("rectangular-fill", &[reply.as_slice(); 2]);
    let frame = session.terminal().frame().unwrap();
    for (cell, (fg, bg)) in frame.rows()[0]
        .cells
        .iter()
        .zip([(Color::Red, Color::Magenta), (Color::Blue, Color::Green)])
    {
        assert_eq!(cell.character, 'X');
        assert_eq!((cell.foreground, cell.background), (fg, bg));
        assert_eq!(cell.flags.underline(), UnderlineStyle::Single);
        assert!(!cell.flags.bold() && !cell.flags.inverse());
    }
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn selective_rectangle_erase_reports_each_wide_half_paint_on_the_pty() {
    let reply = b"\x1b[0;1;4;7;31;45m\x1b[0;1;4;7;31;45m\x1b[0;1;4;7;31;45m\x1b[0;31;45m\x1b[2;5R";
    let session = exchange("rectangular-selective-erase", &[reply.as_slice(); 2]);
    let frame = session.terminal().frame().unwrap();
    for row in 0..2 {
        assert_eq!(frame.rows()[row].cells[0].character, 'L');
        assert_eq!(frame.rows()[row].cells[3].character, 'R');
        for column in 1..3 {
            let cell = frame.rows()[row].cells[column];
            let styled = (row, column) != (1, 2);
            assert_eq!(cell.character, ' ');
            assert!(!cell.flags.wide() && !cell.flags.wide_continuation());
            assert!(cell.foreground == Color::Red && cell.background == Color::Magenta);
            assert_eq!(cell.flags.bold() && cell.flags.inverse(), styled);
            assert_eq!(cell.flags.underline() == UnderlineStyle::Single, styled);
        }
    }
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn partial_horizontal_reverse_wrap_preserves_physical_line_state_on_the_pty() {
    let reply = concat!(
        "\x1b[3;3R\x1b[2;6R\x1b[3;3R\x1b[2;6R\x1b[2;6R\x1b[3;3R",
        "\x1b[4;6R\x1b[4;4R\x1b[4;3R\x1b[4;6R\x1b[4;6R",
    );
    let session = exchange("partial-horizontal-reverse-wrap", &[reply.as_bytes(); 2]);
    let terminal = session.terminal();
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.rows()[3].cells[2].character, 'G');
    assert_eq!(frame.rows()[3].cells[5].character, 'Y');
    assert_eq!(frame.rows()[4].cells[2].character, ' ');
    assert!(frame.rows().iter().all(|row| !row.wrapped));
    assert_eq!(terminal.history_rows(), 0);
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn classic_reverse_wrap_replies_for_margins_and_pending_wide_on_the_pty() {
    let reply = b"\x1b[2;6R\x1b[2;1R\x1b[2;1R\x1b[3;6R\x1bP1$u3;6;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[3;6R\x1bP1$u3;6;1;@;@;@;0;2;@;BBBB\x1b\\\x1b[3;6R";
    let session = exchange("classic-reverse-wrap", &[reply.as_slice(); 2]);
    let terminal = session.terminal();
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.rows()[2].cells[5].character, 'Y');
    assert_eq!(frame.rows()[3].cells[2].character, ' ');
    assert_eq!(terminal.history_rows(), 0);
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn extended_reverse_wrap_reports_page_edge_and_counts_pending_wide_on_the_pty() {
    let reply = b"\x1b[1;1R\x1b[5;6R\x1b[5;6R\x1b[5;6R\x1b[2;8R\x1bP1$u2;8;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[2;8R\x1bP1$u2;8;1;@;@;@;0;2;@;BBBB\x1b\\\x1b[2;8R";
    let session = exchange("extended-reverse-wrap", &[reply.as_slice(); 2]);
    let terminal = session.terminal();
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.cursor().paint_position(), (1, 7));
    assert_eq!(frame.rows()[1].cells[7].character, 'Y');
    assert_eq!(frame.rows()[2].cells[2].character, ' ');
    assert_eq!(terminal.history_rows(), 0);
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn column_index_at_physical_edges_returns_exact_cursor_and_wrap_replies_on_the_pty() {
    let reply = concat!(
        "\x1b[2;6R\x1b[3;8R\x1bP1$u3;8;1;@;@;H;0;2;@;BBBB\x1b\\",
        "\x1b[3;8R\x1bP1$u3;8;1;@;@;@;0;2;@;BBBB\x1b\\\x1b[3;8R",
    );
    let session = exchange("column-index-edge", &[reply.as_bytes(); 2]);
    let terminal = session.terminal();
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.cursor().paint_position(), (2, 7));
    assert_eq!(frame.rows()[2].cells[7].character, 'Y');
    assert_eq!(frame.rows()[3].cells[2].character, ' ');
    assert_eq!(terminal.history_rows(), 0);
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn relative_position_uses_page_bounds_after_wide_glyphs_on_the_pty() {
    let reply = b"\x1b[3;6R\x1b[3;7R\x1b[4;6R\x1b[5;6R\x1b[3;4R\x1b[4;6R";
    let session = exchange("relative-position", &[reply.as_slice(); 2]);
    let terminal = session.terminal();
    let frame = terminal.frame().unwrap();
    for row in [2, 3] {
        let cells = &frame.rows()[row].cells;
        assert_eq!(cells[4].character, '界');
        assert!(cells[4].flags.wide() && cells[5].flags.wide_continuation());
    }
    assert_eq!(frame.cursor().paint_position(), (3, 5));
    assert!(!frame.cursor().pending_wrap);
    assert_eq!(terminal.history_rows(), 0);
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn rectangular_attribute_edit_reports_independent_double_underline_on_the_pty() {
    let reply = b"\x1b[0;4;21;31;44m\x1b[0;21;31;44m\x1b[0;21;31;44m\x1b[1;3R";
    let session = exchange("rectangular-underline", &[reply.as_slice(); 2]);
    let frame = session.terminal().frame().unwrap();
    let pair = &frame.rows()[0].cells[..2];
    assert_eq!(pair[0].character, '界');
    assert!(pair[0].flags.wide() && pair[1].flags.wide_continuation());
    for cell in pair {
        assert_eq!(cell.flags.underline(), UnderlineStyle::Double);
        assert_eq!(
            (cell.foreground, cell.background),
            (Color::Red, Color::Blue)
        );
    }
    assert_eq!((frame.cursor().row, frame.cursor().col), (0, 2));
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn rectangular_conceal_replies_and_glyphs_survive_pty_fragmentation() {
    let reply = concat!(
        "\x1b[0;1;8;31;45m\x1b[0;1;31;45m\x1b[0;1;31;45m\x1b[0;1;8;31;45m",
        "\x1bP1$r0;32;46m\x1b\\\x1b[1;5R",
    );
    let session = exchange("rectangular-conceal", &[reply.as_bytes(); 2]);
    let frame = session.terminal().frame().unwrap();
    let cells = &frame.rows()[0].cells[..4];
    for (cell, (glyph, hidden)) in
        cells
            .iter()
            .zip([('A', true), ('B', false), ('C', false), ('D', true)])
    {
        assert_eq!(cell.character, glyph);
        assert_eq!(cell.flags.concealed(), hidden);
        assert!(cell.flags.bold());
        assert_eq!(
            (cell.foreground, cell.background),
            (Color::Red, Color::Magenta)
        );
    }
    assert_eq!((frame.cursor().row, frame.cursor().col), (0, 4));
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn selective_rectangle_blanks_participate_in_stream_attributes_on_the_pty() {
    let reply = concat!(
        "\x1b[3;4R\x1bP1$r0;32;46m\x1b\\",
        "\x1b[0;1;4;5;31;45m\x1b[0;5;31;45m\x1b[0m\x1b[0;7m\x1b[0m",
        "\x1b[3;4R\x1bP1$r0;32;46m\x1b\\",
    );
    let session = exchange("selective-rectangle-drawn-blanks", &[reply.as_bytes(); 2]);
    let frame = session.terminal().frame().unwrap();
    assert!(session.terminal().visible_text().starts_with("L  R"));
    for cell in &frame.rows()[0].cells[1..3] {
        assert!(cell.is_written_space() && cell.flags.blink());
        assert!(!cell.flags.wide() && !cell.flags.wide_continuation());
        assert_eq!(
            (cell.foreground, cell.background),
            (Color::Red, Color::Magenta)
        );
    }
    assert!(
        frame.rows()[1].cells[4].flags.inverse() && frame.rows()[1].cells[4].is_written_space()
    );
    assert!(
        !frame.rows()[1].cells[3].is_written_space()
            && !frame.rows()[1].cells[5].is_written_space()
    );
    assert_eq!((frame.cursor().row, frame.cursor().col), (2, 3));
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn rectangular_copy_clipped_source_style_and_tab_occupancy_survive_pty_fragmentation() {
    let reply = concat!(
        "\x1bP1$r0;32m\x1b\\",
        "\x1b[4;3R",
        "\x1b[0;1;4;31;44m\x1b[0m\x1b[0;7m",
        "\x1bP1$r0;32m\x1b\\",
        "\x1b[4;3R",
    );
    let session = exchange("rectangular-copy-clipped-source", &[reply.as_bytes(); 2]);
    let frame = session.terminal().frame().unwrap();
    assert_eq!(frame.rows()[0].cells[0].character, '界');
    assert!(
        frame.rows()[0].cells[0].flags.wide() && frame.rows()[0].cells[1].flags.wide_continuation()
    );
    let tail = frame.rows()[1].cells[2];
    assert!(tail.is_written_space() && tail.flags.bold());
    assert_eq!(tail.flags.underline(), UnderlineStyle::Single);
    assert_eq!(
        (tail.foreground, tail.background),
        (Color::Red, Color::Blue)
    );
    assert!(
        frame.rows()[1].cells[3].is_written_space() && frame.rows()[1].cells[3].flags.inverse()
    );
    assert!(!frame.rows()[2].cells[2].is_written_space());
    assert_eq!((frame.cursor().row, frame.cursor().col), (3, 2));
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn wide_rendition_report_preserves_tail_inheritance_and_resets_on_the_pty() {
    let reply = concat!(
        "\x1b[0;1;4;31;44m\x1b[0;1;4;31;44m\x1b[0;1;4;31;44m\x1b[0m",
        "\x1b[0;31;44m\x1b[0;31;44m\x1b[1;4R",
    );
    let session = exchange("wide-rendition-report", &[reply.as_bytes(); 2]);
    let frame = session.terminal().frame().unwrap();
    let cells = &frame.rows()[0].cells[..3];
    assert_eq!((cells[0].character, cells[2].character), ('界', 'A'));
    assert!(cells[0].flags.wide() && cells[1].flags.wide_continuation());
    assert!(cells[0].flags.bold() && !cells[1].flags.bold());
    assert_eq!(cells[0].flags.underline(), UnderlineStyle::Single);
    assert_eq!(cells[1].flags.underline(), UnderlineStyle::None);
    for cell in cells {
        assert_eq!(
            (cell.foreground, cell.background),
            (Color::Red, Color::Blue)
        );
    }
    assert_eq!((frame.cursor().row, frame.cursor().col), (0, 3));
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn grapheme_mode_negotiation_changes_cursor_columns_on_the_pty() {
    let session = exchange(
        "grapheme-mode",
        &[b"\x1b[?2027;2$y\x1b[1;5R\x1b[?2027;1$y\x1b[2;3R"],
    );
    let frame = session.terminal().frame().unwrap();
    assert_eq!(frame.cluster_text(0, 0), Some("👩\u{200d}"));
    assert_eq!(frame.rows()[0].cells[2].character, '💻');
    assert_eq!(frame.cluster_text(1, 0), Some("👩\u{200d}💻"));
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
fn color_scheme_subscription_delivers_theme_changes_to_the_pty_child() {
    let command = ["/usr/bin/python3", "-c", CHILD, "color-scheme"].map(OsString::from);
    let mut session = Session::spawn_command(5, 28, &command, None, &[]).unwrap();
    let dark = TerminalDefaultColors::default();
    session.set_color_defaults(dark);
    drive_until(&mut session, |session| {
        session.terminal().visible_text().starts_with("SUBSCRIBED")
    });
    session.set_color_defaults(TerminalDefaultColors {
        background: (255, 255, 255),
        ..dark
    });
    drive_until(&mut session, |session| {
        session.terminal().visible_text().contains("UNSUBSCRIBED")
    });
    session.set_color_defaults(dark);
    assert_eq!(session.write(b"B").unwrap(), 1);
    drive_until(&mut session, Session::is_drained);
    assert_eq!(
        session.exit_code(),
        Some(0),
        "{}",
        session.terminal().visible_text()
    );
    assert_eq!(session.dropped_reply_bytes(), 0);
    session.close().unwrap();
}

#[test]
fn active_primary_shrink_preserves_pty_latch_saved_cursor_and_history_policy() {
    let pre = b"\x1b[5;8R\x1bP1$u5;8;1;@;@;H;0;2;@;BBBB\x1b\\";
    let post = concat!(
        "\x1b[3;6R\x1bP1$u3;6;1;@;@;H;0;2;@;BBBB\x1b\\",
        "\x1b[3;6R\x1bP1$u3;6;1;@;@;@;0;2;@;BBBB\x1b\\",
    );
    let expected_wire: Vec<String> = [pre.as_slice(), post.as_bytes()]
        .iter()
        .map(|reply| reply.iter().map(|byte| format!("{byte:02x}")).collect())
        .collect();
    for (history, copied_text) in [(true, "A      a\nB      b\nC\nD\nE"), (false, "C\nD\nE")] {
        let directory = std::env::temp_dir().join(format!(
            "jterm-appendix-a-{}-active-primary-resize-{history}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let workspace = Scratch(directory);
        let output = workspace.0.join("resize-wire.txt");
        let command = [
            OsString::from("/usr/bin/python3"),
            OsString::from("-c"),
            OsString::from(CHILD),
            OsString::from("active-primary-resize"),
            OsString::from(pre.len().to_string()),
            output.clone().into_os_string(),
        ];
        let mut session = Session::spawn_command(5, 8, &command, Some(&workspace.0), &[]).unwrap();
        if !history {
            session.set_history_row_limit(0);
        }
        drive_until(&mut session, |_| output.with_extension("ready").is_file());
        assert_eq!(session.terminal().history_rows(), 0);
        session.resize(3, 6).unwrap();
        drive_until(&mut session, Session::is_drained);
        assert_eq!(session.exit_code(), Some(0));
        let terminal = session.terminal();
        let frame = terminal.frame().unwrap();
        let markers: String = frame
            .rows()
            .iter()
            .map(|row| row.cells[0].character)
            .collect();
        assert_eq!(markers, "CDE");
        assert_eq!(terminal.history_rows(), if history { 2 } else { 0 });
        let mut copied = Vec::new();
        terminal.write_retained_text(&mut copied).unwrap();
        assert_eq!(String::from_utf8(copied).unwrap(), copied_text);
        let observed = fs::read_to_string(output).unwrap();
        assert_eq!(observed.lines().collect::<Vec<_>>(), expected_wire);
        println!(
            "active primary resize PTY history={history}: {}",
            observed.trim_end().replace('\n', " ")
        );
        assert_eq!(session.dropped_reply_bytes(), 0);
        session.close().unwrap();
    }
}

#[test]
fn hidden_primary_height_shrink_restores_pty_cursor_and_cells() {
    for (profile, retained_rows) in [("physical", 0), ("history-preserving", 2), ("reflow", 2)] {
        let directory = std::env::temp_dir().join(format!(
            "jterm-appendix-a-{}-hidden-primary-resize-{profile}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let workspace = Scratch(directory);
        let output = workspace.0.join("resize-wire.txt");
        let command = [
            OsString::from("/usr/bin/python3"),
            OsString::from("-c"),
            OsString::from(CHILD),
            OsString::from("hidden-primary-resize"),
            OsString::from("0"),
            output.clone().into_os_string(),
        ];
        let mut session = Session::spawn_command(5, 8, &command, Some(&workspace.0), &[]).unwrap();
        match profile {
            "history-preserving" => session.enable_history_preserving_resize(),
            "reflow" => session.enable_primary_reflow(),
            _ => {}
        }
        let first_column = |session: &Session| -> String {
            session
                .terminal()
                .frame()
                .unwrap()
                .rows()
                .iter()
                .map(|row| row.cells[0].character)
                .collect()
        };
        drive_until(&mut session, |_| output.with_extension("ready").is_file());
        let terminal = session.terminal();
        assert!(terminal.alternate_screen_active());
        assert_eq!(terminal.history_rows(), 0);
        assert_eq!(first_column(&session), "KLMNO");
        session.resize(3, 8).unwrap();
        drive_until(&mut session, Session::is_drained);
        assert_eq!(session.exit_code(), Some(0));
        let terminal = session.terminal();
        assert!(!terminal.alternate_screen_active());
        assert_eq!(first_column(&session), "CDE", "{profile}");
        assert_eq!(terminal.history_rows(), retained_rows, "{profile}");
        let mut copied = Vec::new();
        terminal.write_retained_text(&mut copied).unwrap();
        let expected = if retained_rows == 0 {
            "C\nD\nE"
        } else {
            "A\nB\nC\nD\nE"
        };
        assert_eq!(String::from_utf8(copied).unwrap(), expected, "{profile}");
        let observed = fs::read_to_string(output).unwrap();
        assert_eq!(
            observed.lines().collect::<Vec<_>>(),
            ["1b5b353b3352", "1b5b333b33521b5b333b3252"]
        );
        println!(
            "hidden primary {profile} resize PTY replies: {}",
            observed.trim_end().replace('\n', " ")
        );
        assert_eq!(session.dropped_reply_bytes(), 0);
        session.close().unwrap();
    }
}

#[test]
fn in_band_resize_reports_follow_committed_kernel_geometry() {
    let command = ["/usr/bin/python3", "-c", CHILD, "resize-reports"].map(OsString::from);
    let mut session = Session::spawn_command(5, 28, &command, None, &[]).unwrap();
    drive_until(&mut session, |session| {
        session.terminal().visible_text().contains("SUBSCRIBED")
    });
    session
        .resize_with_window_pixels(
            7,
            12,
            Some(NativeWindowPixels::Cell {
                width: 10,
                height: 20,
            }),
        )
        .unwrap();
    drive_until(&mut session, |session| {
        session.terminal().visible_text().contains("UPDATED")
    });
    session
        .set_window_pixels(
            7,
            12,
            NativeWindowPixels::Viewport {
                width: 132,
                height: 147,
            },
        )
        .unwrap();
    drive_until(&mut session, |session| {
        session.terminal().visible_text().contains("PRESERVE")
    });
    session.resize(7, 12).unwrap();
    assert_eq!(session.write(b"C").unwrap(), 1);
    drive_until(&mut session, |session| {
        session.terminal().visible_text().contains("OFF")
    });
    session.resize(8, 16).unwrap();
    assert_eq!(session.write(b"B").unwrap(), 1);
    drive_until(&mut session, Session::is_drained);
    assert_eq!(
        session.exit_code(),
        Some(0),
        "{}",
        session.terminal().visible_text()
    );
    assert_eq!(session.dropped_reply_bytes(), 0);
    session.close().unwrap();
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

#[test]
fn physical_growth_backfills_saved_rows_on_the_real_pty() {
    let directory = std::env::temp_dir().join(format!(
        "jterm-appendix-a-{}-history-backfill",
        std::process::id()
    ));
    fs::create_dir(&directory).unwrap();
    let workspace = Scratch(directory);
    let output = workspace.0.join("resize-wire.txt");
    let command = [
        OsString::from("/usr/bin/python3"),
        OsString::from("-c"),
        OsString::from(CHILD),
        OsString::from("history-backfill"),
        OsString::from("0"),
        output.clone().into_os_string(),
    ];
    let mut session = Session::spawn_command(3, 8, &command, Some(&workspace.0), &[]).unwrap();
    session.enable_physical_resize_history_backfill();
    drive_until(&mut session, |_| output.with_extension("ready").is_file());
    assert_eq!(session.terminal().history_page(0, 2).unwrap().text, "A\nB");
    session.resize(4, 8).unwrap();
    drive_until(&mut session, Session::is_drained);
    assert_eq!(session.exit_code(), Some(0));
    let terminal = session.terminal();
    let markers: String = terminal
        .frame()
        .unwrap()
        .rows()
        .iter()
        .map(|row| row.cells[0].character)
        .collect();
    assert_eq!(markers, "BCDE");
    assert_eq!(terminal.history_page(0, 1).unwrap().text, "A");
    let mut copied = Vec::new();
    terminal.write_retained_text(&mut copied).unwrap();
    assert_eq!(copied, b"A\nB\nC\nD\nE");
    let observed = fs::read_to_string(output).unwrap();
    assert_eq!(
        observed.lines().collect::<Vec<_>>(),
        ["1b5b333b3252", "1b5b343b3252"]
    );
    assert_eq!(session.dropped_reply_bytes(), 0);
    session.close().unwrap();
}

#[test]
fn hosted_termcap_name_matches_the_runtime_term_in_a_real_pty() {
    let child = r#"
import os, select, termios, time, tty
saved = termios.tcgetattr(0)
try:
    tty.setraw(0)
    assert os.ttyname(0).startswith('/dev/pts/')
    name = os.environ['TERM'].encode().hex().upper().encode()
    cases = [
        (b'\x1bP+q544e;6e616d65;436f\x1b\\', b'\x1bP1+r544e=' + name + b';6e616d65=' + name + b';436f=323536\x1b\\'),
        (b'\x1bP+q5a5a;544e\x1b\\', b'\x1bP0+r\x1b\\'),
    ]
    for chunk in (4096, 1):
        for query, expected in cases:
            for offset in range(0, len(query), chunk):
                os.write(1, query[offset:offset+chunk])
                if chunk == 1:
                    time.sleep(.001)
            actual = b''
            deadline = time.monotonic() + 5
            while len(actual) < len(expected):
                assert select.select([0], [], [], max(0, deadline-time.monotonic()))[0], actual
                actual += os.read(0, 4096)
            assert actual == expected, (os.environ['TERM'], expected, actual)
    os.write(1, b'TERMCAP_NAME_MATCHES_TERM')
finally:
    termios.tcsetattr(0, termios.TCSANOW, saved)
"#;
    let argv = ["/usr/bin/python3", "-c", child].map(OsString::from);
    let environment: Vec<_> = jterm_runtime::terminal_profile::environment()
        .into_iter()
        .map(|(name, value)| (OsString::from(name), OsString::from(value)))
        .collect();
    let mut session = Session::spawn_command(5, 80, &argv, None, &environment).unwrap();
    drive_until(&mut session, Session::is_drained);
    assert_eq!(
        session.exit_code(),
        Some(0),
        "{}",
        session.terminal().visible_text()
    );
    assert!(session
        .terminal()
        .visible_text()
        .contains("TERMCAP_NAME_MATCHES_TERM"));
    assert_eq!(session.dropped_reply_bytes(), 0);
    session.close().unwrap();
}

#[test]
fn palette_stack_restores_theme_colors_and_preserves_pty_paint() {
    let reply = b"\x1b[?1;1#Q\x1b]10;rgb:1111/2222/3333\x1b\\\x1b]11;rgb:2222/3333/4444\x1b\\\x1b]12;rgb:3333/4444/5555\x1b\\\x1b]4;1;rgb:4444/5555/6666\x1b\\\x1b[?0;1#Q\x1b[2;4R";
    let session = exchange("palette-stack", &[reply.as_slice(); 2]);
    let frame = session.terminal().frame().unwrap();
    assert_eq!(frame.rows()[1].cells[2].character, 'X');
    assert_eq!(frame.rows()[1].cells[2].foreground, Color::Red);
    let colors = frame.paint_colors().unwrap();
    assert_eq!(colors.effective_foreground(), (17, 34, 51));
    assert_eq!(colors.effective_background(), (34, 51, 68));
    assert_eq!(colors.effective_cursor(), (51, 68, 85));
    assert_eq!(colors.palette_color(1), (68, 85, 102));
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn decrqss_logical_page_geometry_matches_xterm_on_the_real_pty() {
    let reply = b"\x1bP1$r24t\x1b\\\x1bP1$r80$|\x1b\\\x1bP1$r5*|\x1b\\\x1b[2;4R";
    let session = exchange("page-geometry", &[reply.as_slice(); 2]);
    assert_eq!(
        session.terminal().frame().unwrap().rows()[2].cells[2].character,
        'X'
    );
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn authorized_empty_clipboard_set_crosses_the_actual_pty_as_a_clear_effect() {
    let child = r#"
import os, select, termios, tty
saved = termios.tcgetattr(0)
try:
    tty.setraw(0)
    os.write(1, b'CLIP_READY\r\n')
    assert os.read(0, 1) == b'B'
    for index, end in enumerate((b'\x07', b'\x1b\\')):
        os.write(1, b'\x1b]52;c;U0VFRA==\x07\x1b]52;c;' + end + b'\x1b[5n')
        reply = b''
        while len(reply) < 4:
            assert select.select([0], [], [], 3)[0], reply
            reply += os.read(0, 4096)
        assert reply == b'\x1b[0n', reply
        os.write(1, f'\r\nEMPTY_{index}\r\n'.encode())
        assert os.read(0, 1) == b'B'
    os.write(1, b'EMPTY_DONE')
finally:
    termios.tcsetattr(0, termios.TCSANOW, saved)
"#;
    for allowed in [false, true] {
        let argv = ["/usr/bin/python3", "-c", child].map(OsString::from);
        let mut session = Session::spawn_command(5, 40, &argv, None, &[]).unwrap();
        drive_until(&mut session, |s| {
            s.terminal().visible_text().contains("CLIP_READY")
        });
        session.set_remote_clipboard_write(allowed, |_| false);
        session.submit_input(b"B".to_vec()).unwrap();
        for stage in ["EMPTY_0", "EMPTY_1"] {
            drive_until(&mut session, |s| {
                s.terminal().visible_text().contains(stage)
            });
            assert_eq!(
                session.take_remote_clipboard_write().as_deref(),
                allowed.then_some("")
            );
            session.submit_input(b"B".to_vec()).unwrap();
        }
        drive_until(&mut session, Session::is_drained);
        assert_eq!(session.exit_code(), Some(0));
        assert_eq!(session.dropped_reply_bytes(), 0);
        assert!(session.terminal().visible_text().contains("EMPTY_DONE"));
        session.close().unwrap();
    }
}

#[test]
fn off_page_rectangular_edits_preserve_paint_on_the_real_pty() {
    let session = exchange("rectangular-bounds", &[b"\x1b[3;4R".as_slice(); 2]);
    let frame = session.terminal().frame().unwrap();
    for (row, expected) in [(0, "ABCDEFGH"), (4, "abcdefgh")] {
        let text = frame.rows()[row]
            .cells
            .iter()
            .map(|cell| cell.character)
            .collect::<String>();
        assert_eq!(text, expected);
    }
    assert_eq!(session.terminal().history_rows(), 0);
    assert_eq!(session.dropped_reply_bytes(), 0);
}

#[test]
fn named_osc_colors_match_xterm411_through_the_hosted_pty() {
    let reply = b"\x1b]10;rgb:ffff/0000/0000\x07\x1b]11;rgb:fafa/fafa/d2d2\x07\x1b]12;rgb:7f7f/7f7f/7f7f\x07\x1b]4;1;rgb:6666/3333/9999\x07\x1b[2;4R";
    let session = exchange("named-colors", &[reply.as_slice(); 2]);
    let frame = session.terminal().frame().unwrap();
    assert_eq!(frame.rows()[1].cells[2].character, 'X');
    let colors = frame.paint_colors().unwrap();
    assert_eq!(colors.effective_foreground(), (255, 0, 0));
    assert_eq!(colors.effective_background(), (250, 250, 210));
    assert_eq!(colors.effective_cursor(), (127, 127, 127));
    assert_eq!(colors.palette_color(1), (102, 51, 153));
    assert_eq!(session.dropped_reply_bytes(), 0);
}
