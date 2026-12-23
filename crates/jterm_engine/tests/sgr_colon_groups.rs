use jterm_engine::{
    parser::{Event, Parser, ParserLimits, ParserProfile},
    protocol_state::ProtocolState,
    screen::ScreenState,
    semantics::{dispatch_local, Dispatch},
    terminal::Terminal,
    Color, StyleFlags, TerminalCell, UnderlineStyle,
};
struct Case {
    sequence: &'static [u8],
    foreground: Color,
    background: Color,
    flags: [bool; 6],
    underline: UnderlineStyle,
}
fn assert_rendition(cell: TerminalCell, expected: &Case) {
    assert_eq!(
        (cell.foreground, cell.background),
        (expected.foreground, expected.background),
        "{:?}",
        expected.sequence
    );
    let flags = cell.flags;
    assert_eq!(
        [
            flags.bold(),
            flags.dim(),
            flags.italic(),
            flags.blink(),
            flags.inverse(),
            flags.strikethrough()
        ],
        expected.flags,
        "{:?}",
        expected.sequence
    );
    assert_eq!(
        flags.underline(),
        expected.underline,
        "{:?}",
        expected.sequence
    );
}
#[test]
fn atomic_colon_groups_reach_hosted_paint_and_actual_ember_parser_at_every_split() {
    use Color::*;
    use UnderlineStyle::*;
    let cases = [
        Case {
            sequence: b"38:9:1;32",
            foreground: Green,
            background: Default,
            flags: [false; 6],
            underline: None,
        },
        Case {
            sequence: b"48:2::10:20:30:7",
            foreground: Default,
            background: Rgb(10, 20, 30),
            flags: [false; 6],
            underline: None,
        },
        Case {
            sequence: b"38:2:10;4",
            foreground: Default,
            background: Default,
            flags: [false; 6],
            underline: Single,
        },
        Case {
            sequence: b"38:5:256;3",
            foreground: Default,
            background: Default,
            flags: [false, false, true, false, false, false],
            underline: None,
        },
        Case {
            sequence: b"38:2::256:1:2;7",
            foreground: Default,
            background: Default,
            flags: [false, false, false, false, true, false],
            underline: None,
        },
        Case {
            sequence: b"38;5:123:1;3",
            foreground: Indexed(123),
            background: Default,
            flags: [false, false, true, false, false, false],
            underline: None,
        },
        Case {
            sequence: b"38;2:10:20:30;4:3",
            foreground: Rgb(10, 20, 30),
            background: Default,
            flags: [false; 6],
            underline: Curly,
        },
        Case {
            sequence: b"38;2::10:20:30:9;4:2",
            foreground: Rgb(10, 20, 30),
            background: Default,
            flags: [false; 6],
            underline: Double,
        },
        Case {
            sequence: b"4:3:1;32",
            foreground: Green,
            background: Default,
            flags: [false; 6],
            underline: Curly,
        },
        Case {
            sequence: b"4:9;5",
            foreground: Default,
            background: Default,
            flags: [false, false, false, true, false, false],
            underline: Single,
        },
        Case {
            sequence: b"1:4;32",
            foreground: Green,
            background: Default,
            flags: [true, false, false, false, false, false],
            underline: None,
        },
        Case {
            sequence: b"48:2::1:2;7",
            foreground: Default,
            background: Rgb(0, 1, 2),
            flags: [false, false, false, false, true, false],
            underline: None,
        },
        // Native semicolon conversion retains legacy byte wrapping; Hosted rejects it.
        Case {
            sequence: b"38;2;256;257;258",
            foreground: Rgb(0, 1, 2),
            background: Default,
            flags: [false; 6],
            underline: None,
        },
    ];
    for case in &cases {
        let packet = [b"\x1b[".as_slice(), case.sequence, b"m"].concat();
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(2, 8).unwrap();
            terminal.feed(&packet[..split]).unwrap();
            terminal.feed(&packet[split..]).unwrap();
            terminal.feed(b"X").unwrap();
            let hosted_cell = terminal.frame().unwrap().rows()[0].cells[0];
            if case.sequence == b"38;2;256;257;258" {
                assert_eq!(hosted_cell.foreground, Color::Default);
                assert_eq!(hosted_cell.background, Color::Default);
                assert_eq!(hosted_cell.flags, StyleFlags::default());
            } else if case.sequence == b"1:4;32" {
                assert_eq!(
                    (hosted_cell.foreground, hosted_cell.background),
                    (Color::Green, Color::Default)
                );
                assert_eq!(hosted_cell.flags, StyleFlags::default());
            } else {
                assert_rendition(hosted_cell, case);
            }
            let mut parser = Parser::with_bounded_profile(
                ParserLimits {
                    pending_bytes: 256,
                    kitty_recovery_bytes: 32,
                },
                ParserProfile::EmberV1,
            )
            .unwrap();
            let mut screen = ScreenState::new(2, 8);
            let mut protocol = ProtocolState::default();
            for chunk in [&packet[..split], &packet[split..]] {
                parser.begin_feed();
                let mut offset = 0;
                loop {
                    let step = parser.next(&chunk[offset..]);
                    offset += step.consumed;
                    match step.event {
                        Some(Event::Boundary) => {}
                        Some(event) => {
                            assert!(matches!(
                                dispatch_local(&mut screen, &mut protocol, &event),
                                Dispatch::Handled(_)
                            ));
                        }
                        Option::None => break,
                    }
                }
            }
            assert_rendition(
                TerminalCell {
                    foreground: screen.current_fg,
                    background: screen.current_bg,
                    flags: screen.current_flags,
                    ..TerminalCell::default()
                },
                case,
            );
        }
    }
}
#[test]
fn hosted_ignores_unsupported_basic_colon_groups_without_consuming_the_next_command() {
    for (pen, expected) in [("1;3;4;31;44", "0;1;4;3;32;44"), ("3;31;44", "0;3;32;44")] {
        for group in [
            "0:1", "0:", ":1", ":", "1:4", "1:", "22:1", "22:", "39:0", "7:1",
        ] {
            let packet = format!("\x1b[{pen}m\x1b[{group};32mX\x1b[1;1;1;1#|");
            let reply = format!("\x1b[{expected}m");
            for split in 0..=packet.len() {
                let mut terminal = Terminal::new(2, 8).unwrap();
                let mut output = terminal.feed(&packet.as_bytes()[..split]).unwrap();
                output.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
                assert_eq!(output, reply.as_bytes(), "{pen} {group} {split}");
            }
        }
    }
}

#[test]
fn hosted_distinguishes_absent_color_operands_from_empty_fields() {
    use Color::{Blue, Green, Indexed, Rgb, Yellow};
    for (sgr, foreground, background) in [
        ("38;2", Rgb(0, 0, 0), Yellow),
        ("38;2;31", Rgb(31, 0, 0), Yellow),
        ("38;2;31;44", Rgb(31, 44, 0), Yellow),
        ("38;2;0;0;0", Rgb(0, 0, 0), Yellow),
        ("38;5", Indexed(0), Yellow),
        ("48;2;9", Blue, Rgb(9, 0, 0)),
        ("48;5", Blue, Indexed(0)),
        ("38;2;", Blue, Yellow),
        ("38;2;1;;32", Blue, Yellow),
        ("38;2;1;2;;32", Green, Yellow),
        ("38;5;", Blue, Yellow),
        ("48;2;1;", Blue, Yellow),
        ("38", Blue, Yellow),
        ("38;", Blue, Yellow),
        ("38;0;32", Green, Yellow),
        ("38;7;32", Green, Yellow),
        ("38;9", Blue, Yellow),
    ] {
        let sequence = format!("\x1b[3;34;43m\x1b[{sgr}mX");
        for split in 0..=sequence.len() {
            let mut terminal = Terminal::new(2, 8).unwrap();
            terminal.feed(&sequence.as_bytes()[..split]).unwrap();
            terminal.feed(&sequence.as_bytes()[split..]).unwrap();
            let frame = terminal.frame().unwrap();
            let cell = frame.rows()[0].cells[0];
            let mut flags = StyleFlags::default();
            flags.set_italic(true);
            assert_eq!(
                (cell.foreground, cell.background, cell.flags),
                (foreground, background, flags),
                "{sgr} split {split}",
            );
        }
    }
}

#[test]
fn malformed_colon_groups_cannot_change_existing_style_through_namespaces() {
    for prefix in [b"?".as_slice(), b">", b"=", b"<"] {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal
            .feed(&[b"\x1b[".as_slice(), prefix, b"38:9:1;32m"].concat())
            .unwrap();
        terminal.feed(b"X").unwrap();
        let cell = terminal.frame().unwrap().rows()[0].cells[0];
        assert_eq!(
            (cell.foreground, cell.background, cell.flags),
            (Color::Default, Color::Default, StyleFlags::default())
        );
    }
}

#[test]
fn hosted_rejects_complete_out_of_range_semicolon_colors_and_continues_sgr() {
    for selector in [38, 48] {
        for operands in [
            "5;256",
            "5;65535",
            "2;256;1;2",
            "2;1;256;2",
            "2;1;2;256",
            "2;65535;65535;65535",
        ] {
            for observed in [false, true] {
                let packet = format!("\x1b[31;44m\x1b[{selector};{operands};1;3mX\x1bP$qm\x1b\\");
                for split in 0..=packet.len() {
                    let mut terminal = Terminal::new(4, 8).unwrap();
                    if observed {
                        terminal.observe_command_blocks();
                    }
                    let mut replies = terminal.feed(&packet.as_bytes()[..split]).unwrap();
                    replies.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
                    assert_eq!(
                        replies, b"\x1bP1$r0;1;3;31;44m\x1b\\",
                        "{packet:?} split{split} observed{observed}"
                    );
                    let cell = terminal.frame().unwrap().rows()[0].cells[0];
                    assert_eq!(
                        (cell.foreground, cell.background),
                        (Color::Red, Color::Blue)
                    );
                    assert!(cell.flags.bold() && cell.flags.italic());
                    assert_eq!(terminal.unsupported_count(), 0);
                }
            }
        }
    }
}

#[test]
fn hosted_accepts_color_boundaries_and_later_valid_color_after_rejection() {
    for (sequence, foreground, background) in [
        (
            "38;5;255;48;2;255;0;255",
            Color::Indexed(255),
            Color::Rgb(255, 0, 255),
        ),
        (
            "38;5;0;48;2;0;255;0",
            Color::Indexed(0),
            Color::Rgb(0, 255, 0),
        ),
        ("38;5;256;32", Color::Green, Color::Blue),
        ("48;2;1;256;2;45", Color::Red, Color::Magenta),
    ] {
        for observed in [false, true] {
            let mut terminal = Terminal::new(4, 8).unwrap();
            if observed {
                terminal.observe_command_blocks();
            }
            terminal
                .feed(format!("\x1b[31;44m\x1b[{sequence}mX").as_bytes())
                .unwrap();
            let cell = terminal.frame().unwrap().rows()[0].cells[0];
            assert_eq!(
                (cell.foreground, cell.background),
                (foreground, background),
                "{sequence}"
            );
        }
    }
}

#[test]
fn hosted_underline_colors_own_their_operands_even_when_disabled() {
    use Color::{Indexed, Rgb};
    let unchanged = Indexed(19);
    for (sgr, expected) in [
        ("58;2;256;1;2", unchanged),
        ("58;2;1;65535;2", unchanged),
        ("58;2;1;2;256", unchanged),
        ("58;2;1;2;256:7", unchanged),
        ("58;2;1;2;3:8", Rgb(1, 2, 3)),
        ("58;5;22:1", Indexed(22)),
        ("58;5;256", unchanged),
        ("58;5;", unchanged),
        ("58;2;1;;3", unchanged),
        ("58;0", unchanged),
        ("58;7", unchanged),
        ("58;5", Indexed(0)),
        ("58;2;1;3", Rgb(1, 3, 0)),
        ("58;2;255;0;254", Rgb(255, 0, 254)),
        ("58;5;255", Indexed(255)),
        ("58;2;256;1;2;58;5;22", Indexed(22)),
    ] {
        let sequence = format!("\x1b[31;44;4:3;58;5;19m\x1b[{sgr}mX");
        for split in 0..=sequence.len() {
            for enabled in [false, true] {
                let mut terminal = Terminal::new(2, 8).unwrap();
                if enabled {
                    terminal.enable_underline_colors();
                }
                let (left, right) = sequence.as_bytes().split_at(split);
                terminal.feed(left).unwrap();
                terminal.feed(right).unwrap();
                let frame = terminal.frame().unwrap();
                let cell = frame.rows()[0].cells[0];
                let mut flags = StyleFlags::default();
                flags.set_underline(UnderlineStyle::Curly);
                assert_eq!(
                    (
                        cell.foreground,
                        cell.background,
                        cell.flags,
                        frame.underline_color(0, 0)
                    ),
                    (Color::Red, Color::Blue, flags, enabled.then_some(expected)),
                    "{sgr} split {split} enabled {enabled}"
                );
            }
        }
    }
}
