use jterm_engine::{frame::CellFrame, terminal::Terminal, Color, TerminalCell};

fn row_text(frame: &CellFrame, row: usize) -> String {
    frame.rows()[row]
        .cells
        .iter()
        .map(|cell| cell.character)
        .collect()
}

#[test]
fn column_edits_shift_every_scrolling_row_and_its_style_without_moving_the_cursor() {
    let insert = b"\x1b[2'}";
    for split in 0..=insert.len() {
        let mut terminal = Terminal::new(4, 6).unwrap();
        terminal.enable_underline_colors();
        terminal.feed(b"ABCDEF\x1b[2;1Hab\x1b[1;31;4;58:2::8:9:10mcdef\x1b[0m\x1b[3;1H123456\x1b[4;1HUVWXYZ\x1b[2;3r\x1b[2;3H\x1b[44m").unwrap();
        let before = terminal.frame().unwrap();
        terminal.feed(&insert[..split]).unwrap();
        terminal.feed(&insert[split..]).unwrap();
        let inserted = terminal.frame().unwrap();
        assert_eq!(inserted.cursor(), before.cursor());
        assert_eq!(row_text(&inserted, 1), "ab  cd");
        assert_eq!(row_text(&inserted, 2), "12  34");
        let blank = TerminalCell {
            background: Color::Blue,
            ..TerminalCell::default()
        };
        assert_eq!(inserted.rows()[1].cells[2], blank);
        assert_eq!(inserted.rows()[1].cells[4].foreground, Color::Red);
        assert_eq!(inserted.underline_color(1, 4), Some(Color::Rgb(8, 9, 10)));
        assert_eq!(inserted.rows()[0], before.rows()[0]);
        assert_eq!(inserted.rows()[3], before.rows()[3]);

        terminal.feed(b"\x1b[0'~").unwrap();
        let deleted = terminal.frame().unwrap();
        assert_eq!(deleted.cursor(), before.cursor());
        assert_eq!(row_text(&deleted, 1), "ab cd ");
        assert_eq!(row_text(&deleted, 2), "12 34 ");
        assert_eq!(deleted.rows()[1].cells[5], blank);
        assert_eq!(deleted.underline_color(1, 3), Some(Color::Rgb(8, 9, 10)));
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;3R");
    }
}

#[test]
fn hosted_column_edits_apply_both_pen_colors_to_vacated_cells() {
    for (edit, full, partial) in [
        ("\x1b[1 @", 8, 6),
        ("\x1b[1 A", 1, 2),
        ("\x1b[1'}", 3, 3),
        ("\x1b[1'~", 8, 6),
    ] {
        for (margins, column) in [("", full), ("\x1b[?69h\x1b[2;6s", partial)] {
            let packet = format!(
                "ABCDEFGH\x1b[2;1Habcdefgh{margins}\x1b[1;3H\x1b[31;44m{edit}\x1b[1;{column};1;{column}#|"
            );
            for split in 0..=packet.len() {
                let mut terminal = Terminal::new(4, 8).unwrap();
                let mut reply = terminal.feed(&packet.as_bytes()[..split]).unwrap();
                reply.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
                assert_eq!(reply, b"\x1b[0;31;44m", "{edit:?} {margins:?} {split}");
                let frame = terminal.frame().unwrap();
                for row in &frame.rows()[..2] {
                    let cell = row.cells[column - 1];
                    assert_eq!(
                        (cell.character, cell.foreground, cell.background),
                        (' ', Color::Red, Color::Blue),
                    );
                    assert!(!cell.flags.wide() && !cell.flags.wide_continuation());
                }
                assert_eq!((frame.cursor().row, frame.cursor().col), (0, 2));
            }
        }
    }
}

#[test]
fn column_edits_are_no_ops_outside_the_region_or_with_malformed_parameters() {
    let mut terminal = Terminal::new(4, 6).unwrap();
    terminal
        .feed(b"ABCDEF\x1b[2;1Habcdef\x1b[3;1H123456\x1b[4;1HUVWXYZ\x1b[2;3r\x1b[1;3H")
        .unwrap();
    let outside = terminal.frame().unwrap();
    terminal.feed(b"\x1b['}\x1b[65535'~").unwrap();
    assert_eq!(terminal.frame().unwrap(), outside);
    terminal.feed(b"\x1b[2;3H").unwrap();
    let inside = terminal.frame().unwrap();
    for malformed in [
        b"\x1b[?1'}".as_slice(),
        b"\x1b[1:1'~",
        b"\x1b[1;1'}",
        b"\x1b[1 ~",
    ] {
        terminal.feed(malformed).unwrap();
        assert_eq!(terminal.frame().unwrap(), inside);
    }
}

#[test]
fn column_edits_on_a_pending_wide_glyph_start_at_the_physical_cursor() {
    let markers = b"\x1b[2;1Habcdefgh\x1b[3;1H12345678\x1b[4;1HUVWXYZ!?";
    for (setup, right, expected) in [
        (
            "\x1b[1;1HABCDEF界",
            8,
            ["ABCDEF  ", "abcdefg ", "1234567 ", "UVWXYZ! "],
        ),
        (
            "\x1b[?69h\x1b[3;6s\x1b[1;3HAB界",
            6,
            ["  AB    ", "abcde gh", "12345 78", "UVWXY !?"],
        ),
        (
            "\x1b[2;4r\x1b[1;1HABCDEF界",
            8,
            ["ABCDEF界 ", "abcdefgh", "12345678", "UVWXYZ!?"],
        ),
    ] {
        for operation in ["\x1b[1'}", "\x1b[1'~"] {
            let packet = format!("{setup}{operation}\x1b[6n\x1b[1$w");
            for split in 0..=packet.len() {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.feed(markers).unwrap();
                let mut reply = terminal.feed(&packet.as_bytes()[..split]).unwrap();
                reply.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
                assert_eq!(
                    reply,
                    format!("\x1b[1;{right}R\x1bP1$u1;{right};1;@;@;H;0;2;@;BBBB\x1b\\").as_bytes(),
                    "{setup:?} {operation:?} {split}",
                );
                let frame = terminal.frame().unwrap();
                for (row, text) in expected.iter().enumerate() {
                    assert_eq!(row_text(&frame, row), *text, "{operation:?} {row}");
                }
                let unchanged = expected[0].contains('界');
                assert_eq!(frame.cursor().col, right - if unchanged { 2 } else { 1 });
                assert!(frame.cursor().pending_wrap);
                assert_eq!(frame.rows()[0].cells[right - 2].flags.wide(), unchanged);
                assert_eq!(
                    frame.rows()[0].cells[right - 1].flags.wide_continuation(),
                    unchanged,
                );
            }
        }
    }
}
