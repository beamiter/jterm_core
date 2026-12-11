use jterm_engine::{terminal::Terminal, Color};
#[test]
fn hosted_column_index_is_fragmentation_independent_and_namespace_exact() {
    for backward in [true, false] {
        let packet = if backward {
            b"ABCD\r\nEFGH\x1b[1;1H\x1b[31;44m\x1b6".as_slice()
        } else {
            b"ABCD\r\nEFGH\x1b[1;4H\x1b[31;44m\x1b9".as_slice()
        };
        for split in 0..=packet.len() {
            let mut t = Terminal::new(2, 4).unwrap();
            t.feed(&packet[..split]).unwrap();
            t.feed(&packet[split..]).unwrap();
            let f = t.frame().unwrap();
            let texts = f
                .rows()
                .iter()
                .map(|r| r.cells.iter().map(|c| c.character).collect::<String>())
                .collect::<Vec<_>>();
            assert_eq!(
                texts,
                if backward {
                    vec![" ABC", " EFG"]
                } else {
                    vec!["BCD ", "FGH "]
                }
            );
            let c = f.rows()[0].cells[if backward { 0 } else { 3 }];
            assert_eq!((c.foreground, c.background), (Color::Red, Color::Blue));
        }
    }
    let mut t = Terminal::new(2, 4).unwrap();
    t.feed(b"ABCD\x1b[1;3H\x1b6").unwrap();
    assert_eq!(t.frame().unwrap().cursor().col, 1);
    t.feed(b"\x1b#6\x1b 9").unwrap();
    assert_eq!(t.frame().unwrap().cursor().col, 1);
}

#[test]
fn backward_index_consumes_pending_wrap_with_reverse_wrap_enabled() {
    let mut t = Terminal::new(2, 4).unwrap();
    t.feed(b"\x1b[?45hABCD\x1b6").unwrap();
    let f = t.frame().unwrap();
    assert_eq!(f.cursor().col, 3);
    assert!(!f.cursor().pending_wrap);
    t.feed(b"\x1b6").unwrap();
    assert_eq!(t.frame().unwrap().cursor().col, 2);
}

#[test]
fn forward_index_at_a_pending_wide_edge_shifts_without_consuming_wrap() {
    for (setup, right, left, shifted, twice) in [
        ("ABCDEF界", 8, 1, "BCDEF界", "CDEF界"),
        ("\x1b[?69h\x1b[3;6s\x1b[1;3HAB界", 6, 3, "  B界", "  界"),
        (
            "\x1b[?69h\x1b[3;8s\x1b[1;3HABCD界",
            8,
            3,
            "  BCD界",
            "  CD界",
        ),
    ] {
        let packet = format!("{setup}\x1b9\x1b[6n\x1b[1$w");
        for split in 0..=packet.len() {
            for (action, row, column, wrap, expected) in [
                ("\x1b9", 1, right, true, twice),
                ("\x1b[D", 1, right - 1, false, shifted),
                ("X", 2, left + 1, false, shifted),
            ] {
                let mut t = Terminal::new(4, 8).unwrap();
                let mut reply = t.feed(&packet.as_bytes()[..split]).unwrap();
                reply.extend(t.feed(&packet.as_bytes()[split..]).unwrap());
                let report = |row, col, pending| {
                    let latch = if pending { 'H' } else { '@' };
                    format!("\x1b[{row};{col}R\x1bP1$u{row};{col};1;@;@;{latch};0;2;@;BBBB\x1b\\")
                };
                assert_eq!(reply, report(1, right, true).as_bytes());
                let frame = t.frame().unwrap();
                assert_eq!(frame.cursor().col, right - 1);
                assert!(frame.cursor().pending_wrap);
                let read_first_row = |frame: &jterm_engine::frame::CellFrame| {
                    frame.rows()[0]
                        .cells
                        .iter()
                        .filter(|cell| !cell.flags.wide_continuation())
                        .map(|cell| cell.character)
                        .collect::<String>()
                };
                assert_eq!(read_first_row(&frame).trim_end(), shifted);

                let followup = format!("{action}\x1b[6n\x1b[1$w");
                let reply = t.feed(followup.as_bytes()).unwrap();
                assert_eq!(reply, report(row, column, wrap).as_bytes());
                let frame = t.frame().unwrap();
                assert_eq!(read_first_row(&frame).trim_end(), expected);
                if row == 2 {
                    assert_eq!(frame.rows()[1].cells[left - 1].character, 'X');
                }
            }
        }
    }
}

#[test]
fn backward_index_on_a_pending_wide_tail_inside_two_column_margins_moves_without_shifting() {
    for (mode, column) in [("", 3), ("\x1b[?45h", 4)] {
        let mut t = Terminal::new(4, 8).unwrap();
        let packet = format!("{mode}\x1b[?69h\x1b[3;4s\x1b[1;3H界\x1b6\x1b[6n");
        assert_eq!(
            t.feed(packet.as_bytes()).unwrap(),
            format!("\x1b[1;{column}R").as_bytes()
        );
        let frame = t.frame().unwrap();
        assert!(!frame.cursor().pending_wrap);
        assert_eq!(frame.rows()[0].cells[2].character, '界');
        assert!(frame.rows()[0].cells[3].flags.wide_continuation());
    }
}

#[test]
fn forward_index_at_the_physical_right_edge_consumes_ascii_and_wide_wrap() {
    let packet = b"\x1b9\x1b[6n\x1b[1$w";
    for (graphic, column) in [("X", 8), ("界", 7)] {
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(5, 8).unwrap();
            let setup = format!("\x1b[?69h\x1b[3;6s\x1b[2;4r\x1b[3;{column}H{graphic}");
            terminal.feed(setup.as_bytes()).unwrap();
            let before = terminal.frame().unwrap();
            assert!(before.cursor().pending_wrap);
            let mut reply = terminal.feed(&packet[..split]).unwrap();
            reply.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(reply, b"\x1b[3;8R\x1bP1$u3;8;1;@;@;@;0;2;@;BBBB\x1b\\");
            let after = terminal.frame().unwrap();
            assert!(!after.cursor().pending_wrap);
            assert_eq!(after.cursor().paint_position(), (2, 7));
            assert_eq!(after.rows(), before.rows());

            assert_eq!(terminal.feed(b"Y\x1b[6n").unwrap(), b"\x1b[3;8R");
            let written = terminal.frame().unwrap();
            assert_eq!(written.rows()[2].cells[7].character, 'Y');
            assert_eq!(written.rows()[3], before.rows()[3]);
            assert_eq!(terminal.history_rows(), 0);
        }
    }
}

#[test]
fn back_index_at_the_physical_left_edge_uses_extended_reverse_wrap() {
    let packet = b"\x1b6\x1b[6n";
    for prior_wrap in [false, true] {
        for (modes, expected, cursor) in [
            ("\x1b[?1045h", b"\x1b[3;6R".as_slice(), (2, 5)),
            ("\x1b[?1045h\x1b[?7l", b"\x1b[4;1R".as_slice(), (3, 0)),
            ("", b"\x1b[4;1R".as_slice(), (3, 0)),
        ] {
            for split in 0..=packet.len() {
                let mut terminal = Terminal::new(5, 8).unwrap();
                let content = if prior_wrap {
                    b"\x1b[3;1HABCDEFGHI".as_slice()
                } else {
                    b"\x1b[3;1HABC".as_slice()
                };
                terminal.feed(content).unwrap();
                let setup = format!("\x1b[?69h\x1b[3;6s\x1b[2;4r{modes}\x1b[4;1H");
                terminal.feed(setup.as_bytes()).unwrap();
                let before = terminal.frame().unwrap();
                assert_eq!(before.rows()[2].wrapped, prior_wrap);
                let mut reply = terminal.feed(&packet[..split]).unwrap();
                reply.extend(terminal.feed(&packet[split..]).unwrap());
                assert_eq!(reply, expected, "{modes:?}, split {split}");
                let after = terminal.frame().unwrap();
                assert_eq!(after.cursor().paint_position(), cursor);
                assert!(!after.cursor().pending_wrap);
                assert_eq!(after.rows(), before.rows());
                assert_eq!(terminal.history_rows(), 0);
            }
        }
    }
}
