//! Literal user-visible reports plus historical Frost differential, kept separate.
use jterm_engine::{
    parser::{Event, Parser, ParserLimits},
    protocol_state::ProtocolState,
    screen::ScreenState,
    semantics::{dispatch_local, frost_legacy_cursor_position_reply, Dispatch, Effect},
};

fn ember_queries(screen: &mut ScreenState, stream: &[u8]) -> Vec<Vec<u8>> {
    let mut parser = Parser::new(ParserLimits {
        pending_bytes: 128,
        kitty_recovery_bytes: 32,
    });
    let mut protocol = ProtocolState::default();
    let mut replies = vec![];
    // Feed one byte at a time, including each CSI prefix and final byte.
    for byte in stream {
        parser.begin_feed();
        let mut input = std::slice::from_ref(byte);
        let mut drained = false;
        for _ in 0..8 {
            let step = parser.next(input);
            input = &input[step.consumed..];
            match step.event {
                Some(Event::Boundary) => (),
                Some(event) => {
                    let Dispatch::Handled(effects) = dispatch_local(screen, &mut protocol, &event)
                    else {
                        panic!("unhandled status event {event:?}");
                    };
                    for effect in effects {
                        let Effect::Reply(bytes) = effect else {
                            panic!("status query changed state: {effect:?}");
                        };
                        replies.push(bytes);
                    }
                }
                None => {
                    assert!(input.is_empty());
                    drained = true;
                    break;
                }
            }
        }
        assert!(drained, "parser did not drain this byte");
    }
    replies
}

#[test]
fn ember_cursor_report_honors_origin_and_wrap_in_both_namespaces() {
    let mut screen = ScreenState::new(6, 12);
    screen.scroll_region_top = 2;
    screen.scroll_region_bottom = 4;
    screen.cursor_row = 3;
    screen.cursor_col = 11;
    screen.origin_mode = true;
    screen.pending_wrap = true;
    assert_eq!(
        ember_queries(&mut screen, b"\x1b[5n\x1b[?6n\x1b[6n"),
        [b"\x1b[0n".as_slice(), b"\x1b[?2;13R", b"\x1b[2;13R"],
    );
    assert_eq!((screen.cursor_row, screen.cursor_col), (3, 11));
    assert!(screen.origin_mode && screen.pending_wrap);
    screen.origin_mode = false;
    screen.pending_wrap = false;
    assert_eq!(
        ember_queries(&mut screen, b"\x1b[6n"),
        [b"\x1b[4;12R".as_slice()],
    );
}

#[test]
fn frost_absolute_wire_and_legacy_width_are_explicit() {
    assert_eq!(
        frost_legacy_cursor_position_reply(3, 11, false),
        b"\x1b[4;12R"
    );
    assert_eq!(
        frost_legacy_cursor_position_reply(3, 11, true),
        b"\x1b[?4;12R"
    );
    // Out-of-grid inputs deliberately exercise the historic width distinction,
    // not an assertion that Frost can construct a screen of this size.
    assert_eq!(
        frost_legacy_cursor_position_reply(65535, 65536, false),
        b"\x1b[0;1R"
    );
    assert_eq!(
        frost_legacy_cursor_position_reply(65535, 65536, true),
        b"\x1b[?65536;65537R"
    );
}

#[test]
fn frost_wire_matches_original_host_formulas_at_boundaries() {
    // Frost 5635699, src/terminal.rs, DSR 6 and DEC-private DSR 6 arms.
    for row in [0, 1, 511, 65534, 65535, 65536] {
        for col in [0, 1, 1023, 65534, 65535, 65536] {
            assert_eq!(
                frost_legacy_cursor_position_reply(row, col, false),
                format!("\x1b[{};{}R", (row + 1) as u16, (col + 1) as u16).as_bytes()
            );
            assert_eq!(
                frost_legacy_cursor_position_reply(row, col, true),
                format!("\x1b[?{};{}R", row + 1, col + 1).as_bytes()
            );
        }
    }
}

#[test]
fn fragmented_nonempty_dsr_intermediates_emit_no_reply_or_grid_change() {
    use jterm_engine::terminal::Terminal;

    let setup = b"\x1b[?2004h\x1b[2;4r\x1b[?6h\x1b[2;10HX";
    let valid = b"\x1b[5n\x1b[6n\x1b[?6n\x1b[?2004$p";
    let valid_replies = b"\x1b[0n\x1b[2;10R\x1b[?2;10;1R\x1b[?2004;1$y";
    for introduction in [b"5".as_slice(), b"6", b"?6"] {
        for intermediate in 0x20..=0x2f {
            let mut query = b"\x1b[".to_vec();
            query.extend_from_slice(introduction);
            query.extend_from_slice(&[intermediate, b'n']);
            for cut in 0..=query.len() {
                let mut terminal = Terminal::new(5, 10).unwrap();
                terminal.feed(setup).unwrap();
                let before = terminal.frame().unwrap();
                assert_eq!(before.cursor().paint_position(), (2, 9));
                assert!(before.cursor().pending_wrap);

                let mut reply = terminal.feed(&query[..cut]).unwrap();
                reply.extend(terminal.feed(&query[cut..]).unwrap());
                assert!(reply.is_empty(), "query {query:?} cut {cut}: {reply:?}");
                let after = terminal.frame().unwrap();
                assert_eq!(after.cursor(), before.cursor());
                assert_eq!(after.rows(), before.rows());
                assert_eq!(after.stamp().screen, before.stamp().screen);
                assert_eq!(after.stamp().layout, before.stamp().layout);

                assert_eq!(terminal.feed(valid).unwrap(), valid_replies);
                // Retain the first-parameter compatibility policy in the
                // original no-intermediate request family.
                assert_eq!(
                    terminal.feed(b"\x1b[6;0n\x1b[?6;0n").unwrap(),
                    b"\x1b[2;10R\x1b[?2;10;1R"
                );
            }
        }
    }
}

#[test]
fn embedded_escape_controls_keep_decsc_framing_at_every_partition() {
    for (packet, reply) in [
        (
            b"\x1b[2;3H\x1b\x077\x1b[4;5H\x1b8\x1b[6n".as_slice(),
            b"\x1b[2;3R".as_slice(),
        ),
        (b"\x1b[2;3H\x1b\x7f7\x1b[4;5H\x1b8\x1b[6n", b"\x1b[2;3R"),
        (b"\x1b[2;3H\x1b\n7\x1b[4;5H\x1b8\x1b[6n", b"\x1b[3;3R"),
    ] {
        for split in 0..=packet.len() {
            let mut terminal = jterm_engine::terminal::Terminal::new(8, 12).unwrap();
            let mut actual = terminal.feed(&packet[..split]).unwrap();
            actual.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(actual, reply, "split {split}, input {packet:?}");
            assert_eq!(terminal.unsupported_count(), 0);
            assert!(terminal
                .frame()
                .unwrap()
                .rows()
                .iter()
                .all(|row| row.cells.iter().all(|cell| cell.character == ' ')));
        }
    }
}

#[test]
fn hosted_csi_del_preserves_cursor_parameters_and_following_query_at_every_split() {
    let packet = b"\x1b[H\x1b[2\x7f;3H\x1b[6n";
    for split in 0..=packet.len() {
        let mut terminal = jterm_engine::terminal::Terminal::new(4, 8).unwrap();
        let mut reply = terminal.feed(&packet[..split]).unwrap();
        reply.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(reply, b"\x1b[2;3R", "split {split}");
        let frame = terminal.frame().unwrap();
        assert_eq!((frame.cursor().row, frame.cursor().col), (1, 2));
        assert_eq!(terminal.unsupported_count(), 0);
    }
}

#[test]
fn hosted_cpr_reports_occupied_last_cell_without_consuming_wrap_at_every_query_split() {
    use jterm_engine::terminal::Terminal;
    type CprCase<'a> = (&'a [u8], &'a str, &'a str, &'a str, &'a str, (usize, usize));
    let cases: &[CprCase<'_>] = &[
        (b"\x1b[2;8H", "A", "2;8", "2;8", "3;2", (2, 0)),
        (b"\x1b[2;7H", "界", "2;7", "2;8", "3;2", (2, 0)),
        (
            b"\x1b[?69h\x1b[3;6s\x1b[2;6H",
            "A",
            "2;6",
            "2;6",
            "3;4",
            (2, 2),
        ),
        (
            b"\x1b[?69h\x1b[3;6s\x1b[2;8H",
            "A",
            "2;8",
            "2;8",
            "3;4",
            (2, 2),
        ),
        (
            b"\x1b[?69h\x1b[3;6s\x1b[2;5H",
            "界",
            "2;5",
            "2;6",
            "3;4",
            (2, 2),
        ),
        (
            b"\x1b[?69h\x1b[3;6s\x1b[2;3r\x1b[?6h\x1b[1;4H",
            "A",
            "1;4",
            "1;4",
            "2;2",
            (2, 2),
        ),
        (
            b"\x1b[?69h\x1b[3;6s\x1b[2;3r\x1b[?6h\x1b[1;3H",
            "界",
            "1;3",
            "1;4",
            "2;2",
            (2, 2),
        ),
    ];
    let query = b"\x1b[6n\x1b[?6n\x1b[6n\x1b[?6n";
    let replies = |position: &str| format!("\x1b[{position}R\x1b[?{position};1R").into_bytes();
    for &(setup, graphic, initial, pending, after, (row, col)) in cases {
        for split in 0..=query.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.feed(setup).unwrap();
            assert_eq!(terminal.feed(b"\x1b[6n\x1b[?6n").unwrap(), replies(initial));
            terminal.feed(graphic.as_bytes()).unwrap();
            let before = terminal.frame().unwrap();
            assert!(before.cursor().pending_wrap);
            let mut reply = terminal.feed(&query[..split]).unwrap();
            reply.extend(terminal.feed(&query[split..]).unwrap());
            assert_eq!(reply, replies(pending).repeat(2), "{setup:?} split{split}");
            assert_eq!(terminal.frame().unwrap(), before);
            terminal.feed(b"B").unwrap();
            assert_eq!(terminal.feed(b"\x1b[6n\x1b[?6n").unwrap(), replies(after));
            assert_eq!(
                terminal.frame().unwrap().rows()[row].cells[col].character,
                'B'
            );
        }
    }
}

#[test]
fn hosted_cpr_after_decsc_restore_preserves_ascii_and_wide_pending_wrap() {
    use jterm_engine::terminal::Terminal;
    for setup in ["\x1b[2;8HA", "\x1b[2;7H界"] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(setup.as_bytes()).unwrap();
        let before = terminal.frame().unwrap().cursor();
        terminal.feed(b"\x1b7\x1b[1;1H\x1b8").unwrap();
        assert_eq!(terminal.frame().unwrap().cursor(), before);
        assert_eq!(
            terminal.feed(b"\x1b[6n\x1b[?6n").unwrap(),
            b"\x1b[2;8R\x1b[?2;8;1R"
        );
        terminal.feed(b"B").unwrap();
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[3;2R");
    }
}

#[test]
fn hosted_extended_cursor_report_uses_page_one_across_screens_and_splits() {
    use jterm_engine::terminal::Terminal;

    // XTerm(398) in VT420 mode and libghostty-vt 1.0.2 return these bytes.
    let packet = b"\x1b[2;40HX\x1b[6n\x1b[?6n\x1b[3;7r\x1b[?69h\x1b[4;12s\x1b[?6h\
                   \x1b[2;9HY\x1b[?6n\x1b[6nZ\x1b[?6n\x1b[?6l\
                   \x1b[?1049h\x1b[4;5H\x1b[?6n\x1b[?1049l\x1b[?6n";
    let expected = b"\x1b[2;40R\x1b[?2;40;1R\x1b[?2;9;1R\x1b[2;9R\x1b[?3;2;1R\
                      \x1b[?4;5;1R\x1b[?1;1;1R";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(10, 40).unwrap();
        let mut replies = terminal.feed(&packet[..split]).unwrap();
        replies.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(replies, expected, "split {split}");
    }
}

#[test]
fn hosted_cursor_presentation_restores_only_the_represented_single_underline_bit() {
    use jterm_engine::{terminal::Terminal, UnderlineStyle};
    let cases = [
        ("0", '@', "0m"),
        ("0", 'B', "0;4m"),
        ("0", 'C', "0;1;4m"),
        ("0", 'O', "0;1;4;5;7m"),
        ("4", '@', "0m"),
        ("4", 'B', "0;4m"),
        ("4", 'C', "0;1;4m"),
        ("4", 'O', "0;1;4;5;7m"),
        ("21", '@', "0;21m"),
        ("21", 'B', "0;4;21m"),
        ("21", 'C', "0;1;4;21m"),
        ("21", 'O', "0;1;4;5;7;21m"),
        ("4;21", '@', "0;21m"),
        ("4;21", 'B', "0;4;21m"),
        ("4;21", 'C', "0;1;4;21m"),
        ("4;21", 'O', "0;1;4;5;7;21m"),
    ];
    for (initial, rendition, sgr) in cases {
        let packet = format!(
            "\x1b[{initial}m\x1bP1$t1;1;1;{rendition};@;@;0;2;@;BBBB\x1b\\\x1b[1$wA\x1b[1;1;1;1#|"
        );
        let expected = format!("\x1bP1$u1;1;1;{rendition};@;@;0;2;@;BBBB\x1b\\\x1b[{sgr}");
        for observed in [false, true] {
            for split in 0..=packet.len() {
                let mut terminal = Terminal::new(4, 8).unwrap();
                if observed {
                    terminal.observe_command_blocks();
                }
                let mut replies = terminal.feed(&packet.as_bytes()[..split]).unwrap();
                replies.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
                assert_eq!(
                    replies,
                    expected.as_bytes(),
                    "{initial} {rendition} split{split} observed{observed}"
                );
                if initial.contains("21") {
                    assert_eq!(
                        terminal.frame().unwrap().rows()[0].cells[0]
                            .flags
                            .underline(),
                        UnderlineStyle::Double
                    );
                }
            }
        }
    }
}

#[test]
fn hosted_cursor_presentation_keeps_unrepresented_local_rendition_and_underline_color() {
    use jterm_engine::{terminal::Terminal, Color, UnderlineStyle};
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_underline_colors();
    terminal
        .feed(b"\x1b[1;2;3;5;7;8;9;53;4;21;31;44;58:5:42m\x1b[1\"q")
        .unwrap();
    terminal
        .feed(b"\x1bP1$t1;1;1;@;@;@;0;2;@;BBBB\x1b\\A")
        .unwrap();
    let frame = terminal.frame().unwrap();
    let cell = frame.rows()[0].cells[0];
    assert_eq!(cell.flags.underline(), UnderlineStyle::Double);
    assert!(
        cell.flags.dim()
            && cell.flags.italic()
            && cell.flags.concealed()
            && cell.flags.strikethrough()
            && cell.flags.overline()
    );
    assert!(
        !cell.flags.bold()
            && !cell.flags.blink()
            && !cell.flags.inverse()
            && !cell.flags.protected()
    );
    assert_eq!(
        (cell.foreground, cell.background),
        (Color::Red, Color::Blue)
    );
    assert_eq!(frame.underline_color(0, 0), Some(Color::Indexed(42)));
}

#[test]
fn hosted_cursor_information_reports_single_and_double_underline_separately() {
    use jterm_engine::terminal::Terminal;
    for (sgr, rendition) in [
        ("0", '@'),
        ("4", 'B'),
        ("21", '@'),
        ("4;21", 'B'),
        ("1;21", 'A'),
        ("5;21", 'D'),
        ("4:3", 'B'),
        ("4:4", 'B'),
        ("4:5", 'B'),
    ] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        assert_eq!(
            terminal
                .feed(format!("\x1b[{sgr}m\x1b[1$w").as_bytes())
                .unwrap(),
            format!("\x1bP1$u1;1;1;{rendition};@;@;0;2;@;BBBB\x1b\\").as_bytes()
        );
    }
}

#[test]
fn hosted_relative_position_uses_the_wide_cursor_without_mutating_rows() {
    use jterm_engine::terminal::Terminal;

    for (row, packet, reply, target) in [
        (
            7,
            b"\x1b[6n\x1b[a\x1b[6n".as_slice(),
            b"\x1b[7;19R\x1b[7;20R".as_slice(),
            (6, 19),
        ),
        (8, b"\x1b[6n\x1b[e\x1b[6n", b"\x1b[8;19R\x1b[9;19R", (8, 18)),
    ] {
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(10, 40).unwrap();
            let setup = format!("\x1b[?69h\x1b[5;19s\x1b[3;8r\x1b[{row};18H界");
            terminal.feed(setup.as_bytes()).unwrap();
            let before = terminal.frame().unwrap();
            assert!(before.cursor().pending_wrap);
            let cells = &before.rows()[row - 1].cells;
            assert_eq!(cells[17].character, '界');
            assert!(cells[17].flags.wide() && cells[18].flags.wide_continuation());

            let mut actual = terminal.feed(&packet[..split]).unwrap();
            actual.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(actual, reply, "row {row}, split {split}");
            let after = terminal.frame().unwrap();
            assert_eq!(after.cursor().paint_position(), target);
            assert!(!after.cursor().pending_wrap);
            assert_eq!(after.rows(), before.rows());
            assert_eq!(terminal.history_rows(), 0);
        }
    }
}

#[test]
fn native_relative_vertical_position_keeps_legacy_scroll_margin_behavior() {
    use jterm_engine::semantics::dispatch_frost_legacy_csi;

    for frost in [false, true] {
        let mut screen = ScreenState::new(10, 40);
        screen.scroll_region_top = 2;
        screen.scroll_region_bottom = 7;
        screen.cursor_row = 6;
        screen.cursor_col = 3;
        let mut protocol = ProtocolState::default();
        let dispatch = if frost {
            dispatch_frost_legacy_csi(&mut screen, &mut protocol, b"3", &[3], b'e', None, b"")
        } else {
            dispatch_local(
                &mut screen,
                &mut protocol,
                &Event::Csi {
                    raw_params: b"3".to_vec(),
                    params: vec![3],
                    colon_flags: vec![false],
                    private_prefix: None,
                    intermediates: Vec::new(),
                    final_byte: b'e',
                },
            )
        };
        assert!(matches!(dispatch, Dispatch::Handled(_)));
        assert_eq!((screen.cursor_row, screen.cursor_col), (7, 3));
    }
}
