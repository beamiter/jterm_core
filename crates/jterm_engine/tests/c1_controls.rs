use jterm_engine::colors::TerminalDefaultColors;
use jterm_engine::terminal::{Terminal, MAX_FEED_BYTES};
use std::time::Instant;

const S8C1T: &[u8] = b"\x1b G";

#[test]
fn negotiation_frames_each_reply_in_order_across_feed_boundaries() {
    let aperture = b"\x1b_Ga=q,i=31,f=24,s=1,v=1;AAAA\x1b\\";
    let input = [
        b"\x1b[6n\x1b G\x1b[6n\x1bP$q\"p\x1b\\\x1b]4;0;?;7;?\x1b\\",
        "\x1b]0;λ😀\x07\x1b[20t\x1b[21t".as_bytes(),
        aperture,
        b"\x1b[?u\x1b[!p\x1b[6n\x1b F\x1b[6n\x1b G\x1bc\x1b[6n",
    ]
    .concat();
    for observe in [false, true] {
        let terminal = || {
            let mut terminal = Terminal::new(2, 24).unwrap();
            terminal.enable_window_updates();
            terminal.enable_inline_graphics((8, 16), |_, _, _| None);
            terminal.enable_native_keyboard_reporting();
            terminal.set_color_defaults(TerminalDefaultColors::default());
            if observe {
                terminal.observe_command_blocks();
            }
            terminal
        };
        let graphics = terminal().feed(aperture).unwrap();
        assert!(graphics.starts_with(b"\x1b_G") && graphics.ends_with(b"\x1b\\"));
        let expected = [
            b"\x1b[1;1R\x9b1;1R\x901$r65;0\"p\x9c\x9d4;0;rgb:0000/0000/0000\x9c\x9d4;7;rgb:e5e5/e5e5/e5e5\x9c",
            "\x1b]Lλ😀\x1b\\\x1b]lλ😀\x1b\\".as_bytes(),
            &graphics,
            b"\x1b[?0u\x9b1;1R\x1b[1;1R\x1b[1;1R",
        ]
        .concat();
        for cut in 0..=input.len() {
            let mut terminal = terminal();
            let mut bytes = terminal.feed(&input[..cut]).unwrap();
            bytes.extend(terminal.feed(&input[cut..]).unwrap());
            assert_eq!(bytes, expected, "split {cut}, observer {observe}");
        }
    }
}

#[test]
fn compacted_reply_bytes_are_charged_before_admission() {
    let mut terminal = Terminal::new(24, 80).unwrap();
    terminal.enable_window_updates();
    let mut input = b"\x1b G\x1b[24;80H".to_vec();
    let queries = 15_000;
    input.extend(b"\x1b[6n".repeat(queries));
    input.extend_from_slice(b"\x1b]2;after-refusal\x07");
    let result = terminal.feed_bounded_at(&input, Instant::now()).unwrap();
    let reply = b"\x9b24;80R";
    let admitted = MAX_FEED_BYTES / reply.len();
    assert_eq!(result.bytes, reply.repeat(admitted));
    assert_eq!(result.refused_bytes, (queries - admitted) * reply.len());
    assert_eq!(terminal.window_title(), Some("after-refusal"));
}

#[test]
fn reply_and_functional_key_framing_capture_the_negotiated_mode() {
    let mut terminal = Terminal::new(2, 20).unwrap();
    terminal.set_remote_clipboard_access_framed(true, false, |_| false);
    terminal
        .feed(b"\x1b G\x1b]52;c;?\x07\x1b F\x1b]52;c;?\x1b\\")
        .unwrap();
    let first = terminal.take_remote_clipboard_query().unwrap();
    assert_eq!(first.frame().response("x"), b"\x9d52;c;eA==\x07");
    assert!(terminal.complete_remote_clipboard_query(&first));
    let second = terminal.take_remote_clipboard_query().unwrap();
    terminal.feed(S8C1T).unwrap();
    assert_eq!(second.frame().response(""), b"\x1b]52;c;\x1b\\");
    assert!(!terminal.retire_remote_clipboard_read_frames().is_empty());
    assert!(!terminal.complete_remote_clipboard_query(&second));
    assert_eq!(
        terminal.encode_key("ArrowUp", false, false, false).unwrap(),
        b"\x9bA"
    );
    assert_eq!(
        terminal.encode_key("F1", false, false, false).unwrap(),
        b"\x8fP"
    );
    assert_eq!(
        terminal.encode_key("[", false, true, false).unwrap(),
        b"\x1b["
    );
    terminal.feed(b"\x1b[?1h").unwrap();
    assert_eq!(
        terminal.encode_key("ArrowUp", false, false, false).unwrap(),
        b"\x8fA"
    );
}

#[test]
fn decscl_keeps_the_live_wrap_and_saves_it_at_home() {
    const DECSCL: &[u8] = b"\x1b[65;1\"p";
    for (prefix, replies, saved, paint) in [
        (
            &b"\x1b[2;80HV"[..],
            &b"\x1b[2;80R\x1b[3;2R"[..],
            &b"\x1b[1;1R\x1b[2;2R"[..],
            Some((1, 79, 'V', 2)),
        ),
        (
            "\x1b[2;79H你".as_bytes(),
            b"\x1b[2;80R\x1b[3;2R",
            b"\x1b[1;1R\x1b[2;2R",
            Some((1, 78, '你', 2)),
        ),
        (
            b"\x1b[?69h\x1b[5;10s\x1b[4;10HV",
            b"\x1b[4;10R\x1b[5;2R",
            b"\x1b[1;1R\x1b[2;2R",
            Some((3, 9, 'V', 4)),
        ),
        (
            b"\x1b[6;5HV",
            b"\x1b[6;6R\x1b[6;7R",
            b"\x1b[1;1R\x1b[1;2R",
            None,
        ),
    ] {
        for (following, expected) in [
            (&b"\x1b[6nK\x1b[6n"[..], replies),
            (&b"\x1b8\x1b[6nK\x1b[6n"[..], saved),
        ] {
            let input = [prefix, DECSCL, following].concat();
            for cut in 0..=input.len() {
                let mut terminal = Terminal::new(24, 80).unwrap();
                let mut actual = terminal.feed(&input[..cut]).unwrap();
                actual.extend(terminal.feed(&input[cut..]).unwrap());
                assert_eq!(
                    actual, expected,
                    "prefix {prefix:?}, following {following:?}, cut {cut}"
                );
                if let Some((y, x, character, next_row)) = paint {
                    if following[1] != b'8' {
                        let frame = terminal.frame().unwrap();
                        assert_eq!(frame.rows()[y].cells[x].character, character);
                        assert_eq!(frame.rows()[next_row].cells[0].character, 'K');
                    }
                }
            }
        }
    }
}

#[test]
fn decscl_clears_extended_reverse_wrap_even_without_classic_wrap() {
    let input = b"\x1b[?1045h\x1b[H\x1b[65;1\"p\x1b[1D\x1b[6n\x1b[?1045$p";
    for cut in 0..=input.len() {
        let mut terminal = Terminal::new(24, 80).unwrap();
        let mut actual = terminal.feed(&input[..cut]).unwrap();
        actual.extend(terminal.feed(&input[cut..]).unwrap());
        assert_eq!(actual, b"\x1b[1;1R\x1b[?1045;2$y", "cut {cut}");
    }
}
