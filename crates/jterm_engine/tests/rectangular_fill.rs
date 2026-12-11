use jterm_engine::{frame::CellFrame, terminal::Terminal, Color, UnderlineStyle};

fn row_text(frame: &CellFrame, row: usize) -> String {
    frame.rows()[row]
        .cells
        .iter()
        .map(|cell| cell.character)
        .collect()
}

#[test]
fn removing_the_pending_wide_pair_reanchors_the_caret_at_the_physical_column() {
    let full = "ABCDEF界";
    let nonright = "\x1b[?69h\x1b[3;6s\x1b[1;3HAB界\x1b[?69l";
    for (start, edit, expected, physical) in [
        (full, "\x1b[88;1;8;1;8$x", "ABCDEF X", 8),
        (full, "\x1b[88;1;7;1;7$x", "ABCDEFX ", 8),
        (full, "\x1b[1;8;1;8$z", "ABCDEF  ", 8),
        (full, "\x1b[1;8;1;8${", "ABCDEF  ", 8),
        (full, "\x1b[1;1;1;1;1;1;8;1$v", "ABCDEF A", 8),
        (nonright, "\x1b[88;1;6;1;6$x", "  AB X  ", 6),
    ] {
        let packet = format!("{start}{edit}\x1b[6n\x1b[1$w");
        let expected_report =
            format!("\x1b[1;{physical}R\x1bP1$u1;{physical};1;@;@;H;0;2;@;BBBB\x1b\\");
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            let mut reply = terminal.feed(&packet.as_bytes()[..split]).unwrap();
            reply.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
            assert_eq!(reply, expected_report.as_bytes());
            let frame = terminal.frame().unwrap();
            assert_eq!(row_text(&frame, 0), expected);
            assert_eq!((frame.cursor().row, frame.cursor().col), (0, physical - 1));
            assert!(frame.cursor().pending_wrap);
            terminal.feed(b"Y").unwrap();
            assert_eq!(terminal.frame().unwrap().rows()[1].cells[0].character, 'Y');
        }
    }
}

#[test]
fn a_preserved_wide_pair_keeps_its_paint_cursor() {
    for packet in [
        "ABCDEF界\x1b[1;7;1;8;1$r",
        "ABCDEF\x1b[1\"q界\x1b[1;8;1;8${",
        "ABCDEF界\x1b[88;2;7;2;8$x",
    ] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(packet.as_bytes()).unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.cursor().col, 6);
        assert!(frame.cursor().pending_wrap);
        assert!(frame.rows()[0].cells[6].flags.wide());
        assert!(frame.rows()[0].cells[7].flags.wide_continuation());
    }
}

#[test]
fn decfra_uses_current_rendition_and_charset_without_moving_the_cursor() {
    let packet = b"\x1b[113;1;2;2;5$x";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.enable_underline_colors();
        terminal.enable_hyperlinks(|_, _| true);
        terminal.feed(b"12345678x\x1b[2;1Habcdefgh\x1b[4;8HX\x1b[32;45;1;4;58:2::4:5:6m\x1b[1\"q\x1b(0\x1b]8;;https://example.invalid\x07").unwrap();
        let before = terminal.frame().unwrap();
        assert!(before.rows()[0].wrapped && before.cursor().pending_wrap);
        terminal.feed(&packet[..split]).unwrap();
        terminal.feed(&packet[split..]).unwrap();
        let after = terminal.frame().unwrap();
        assert_eq!(row_text(&after, 0), "1────678");
        assert_eq!(row_text(&after, 1), "a────fgh");
        assert!(after.rows()[0].wrapped);
        assert_eq!(after.cursor(), before.cursor());
        assert_eq!(before.delta_to(&after).unwrap().rows.len(), 2);
        for row in 0..2 {
            for col in 1..5 {
                let cell = after.rows()[row].cells[col];
                assert_eq!(
                    (cell.foreground, cell.background),
                    (Color::Green, Color::Magenta)
                );
                assert!(cell.flags.bold() && cell.flags.protected());
                assert_eq!(cell.flags.underline(), UnderlineStyle::Single);
                assert_eq!(after.underline_color(row, col), Some(Color::Rgb(4, 5, 6)));
                assert!(cell.hyperlink_id.is_none());
            }
        }
        terminal.feed(b"\x1b[1;2;2;5${").unwrap();
        assert_eq!(terminal.frame().unwrap(), after);
    }
}

#[test]
fn hosted_decfra_applies_live_rendition_and_preserves_an_all_default_color_pair() {
    for (pen, expected_colors, reply) in [
        (
            b"\x1b[0;4m".as_slice(),
            (Color::Red, Color::Magenta),
            b"\x1b[0;4;31;45m".as_slice(),
        ),
        (
            b"\x1b[0;4;33m",
            (Color::Yellow, Color::Default),
            b"\x1b[0;4;33m",
        ),
        (
            b"\x1b[0;4;46m",
            (Color::Default, Color::Cyan),
            b"\x1b[0;4;46m",
        ),
    ] {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal.feed(b"\x1b[1;31;45;7mA").unwrap();
        terminal.feed(pen).unwrap();
        assert_eq!(
            terminal.feed(b"\x1b[88;1;1;1;1$x\x1b[1;1;1;1#|").unwrap(),
            reply
        );
        let cell = terminal.frame().unwrap().rows()[0].cells[0];
        assert_eq!(cell.character, 'X');
        assert_eq!((cell.foreground, cell.background), expected_colors);
        assert!(!cell.flags.bold() && !cell.flags.inverse());
        assert_eq!(cell.flags.underline(), UnderlineStyle::Single);
    }
}

#[test]
fn hosted_decfra_blanks_clipped_wide_partners_with_their_previous_paint() {
    for (column, text, expected) in [
        (
            2,
            "Lé R",
            b"\x1b[0;4;36;42m\x1b[0;1;7;31;45m\x1b[1;5R".as_slice(),
        ),
        (3, "L éR", b"\x1b[0;1;7;31;45m\x1b[0;4;36;42m\x1b[1;5R"),
    ] {
        let packet = format!("\x1b[233;1;{column};1;{column}$x\x1b[1;2;1;2#|\x1b[1;3;1;3#|\x1b[6n");
        let packet = packet.as_bytes();
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(2, 8).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.enable_hyperlinks(|_, _| true);
            let initial = concat!(
                "\x1b[1;31;45;7mL\x1b[1\"q",
                "\x1b]8;;https://example.invalid/old\x07界\u{301}\x1b]8;;\x07R",
                "\x1b[0\"q\x1b[0;4;36;42m\x1b]8;;https://example.invalid/current\x07",
            );
            terminal.feed(initial.as_bytes()).unwrap();
            let before = terminal.frame().unwrap();
            assert!(before.cluster_text(0, 1).is_some());
            assert!(!before.rows()[0].cells[1].hyperlink_id.is_none());
            let mut replies = terminal.feed(&packet[..split]).unwrap();
            replies.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(replies, expected, "column {column}, split {split}");

            let after = terminal.frame().unwrap();
            assert!(row_text(&after, 0).starts_with(text));
            assert!(after.cluster_text(0, 1).is_none());
            assert_eq!(after.rows()[0].cells[0], before.rows()[0].cells[0]);
            assert_eq!(after.rows()[0].cells[3], before.rows()[0].cells[3]);
            assert_eq!(after.cursor(), before.cursor());
            for (col, cell) in after.rows()[0].cells.iter().enumerate().take(3).skip(1) {
                assert!(!cell.flags.wide() && !cell.flags.wide_continuation());
                assert!(cell.hyperlink_id.is_none());
                assert_eq!(cell.flags.protected(), col != column - 1);
            }
            terminal.feed(b"\x1b[1\"q\x1b[89;1;1;1;1$xZ").unwrap();
            let after = terminal.frame().unwrap();
            assert_eq!(after.rows()[0].cells[0].character, 'Y');
            assert!(after.rows()[0].cells[0].flags.protected());
            assert!(after.rows()[0].cells[0].hyperlink_id.is_none());
            assert!(!after.rows()[0].cells[4].hyperlink_id.is_none());
        }
    }
}

#[test]
fn decfra_checks_parameter_namespace_and_clamps_relative_origin() {
    let mut terminal = Terminal::new(5, 6).unwrap();
    terminal
        .feed(
            b"111111\x1b[2;1H222222\x1b[3;1H333333\x1b[4;1H444444\x1b[5;1H555555\x1b[2;4r\x1b[?6h",
        )
        .unwrap();
    let before = terminal.frame().unwrap();
    for invalid in [
        b"\x1b[?65;1;1;1;1$x".as_slice(),
        b"\x1b[65:1;1;1;1$x",
        b"\x1b[65;1;1;1;1;1$x",
        b"\x1b[65;1;1;1;1 $x",
        b"\x1b[31;1;1;1;1$x",
        b"\x1b[127;1;1;1;1$x",
        b"\x1b[159;1;1;1;1$x",
        b"\x1b[769;1;1;1;1$x",
        b"\x1b[30028;1;1;1;1$x",
        b"\x1b[55296;1;1;1;1$x",
        b"\x1b[65534;1;1;1;1$x",
        b"\x1b[65535;1;1;1;1$x",
        b"\x1b[128512;1;1;1;1$x",
    ] {
        terminal.feed(invalid).unwrap();
        assert_eq!(terminal.frame().unwrap(), before);
    }
    terminal.feed(b"\x1b[;1;2;99;3$x").unwrap();
    let after = terminal.frame().unwrap();
    assert_eq!(row_text(&after, 0), "111111");
    assert_eq!(row_text(&after, 1), "2  222");
    assert_eq!(row_text(&after, 2), "3  333");
    assert_eq!(row_text(&after, 3), "4  444");
    assert_eq!(row_text(&after, 4), "555555");
    assert_eq!(after.cursor(), before.cursor());
}

#[test]
fn decfra_stamps_single_column_unicode_without_moving_the_cursor() {
    let packet = b"ABCDEFGH\x1b[2;4H\x1b(0\x1b[256;1;2;1;3$x\x1b[937;1;8;1;8$x\x1b[6n";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal.enable_primary_reflow();
        let mut response = terminal.feed(&packet[..split]).unwrap();
        response.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(response, b"\x1b[2;4R", "{split}");
        let frame = terminal.frame().unwrap();
        assert_eq!(row_text(&frame, 0), "AĀĀDEFGΩ");
        assert!(frame.rows()[0]
            .cells
            .iter()
            .all(|cell| !cell.flags.wide() && !cell.flags.wide_continuation()));

        terminal.feed(b"\x1b[2;1H\n").unwrap();
        assert_eq!(terminal.history_page(0, 1).unwrap().text, "AĀĀDEFGΩ");
    }
}

#[test]
fn decfra_uses_each_gr_lock_with_gl_and_utf8_unchanged_at_every_input_split() {
    let packet = concat!(
        "\x1b)0\x1b*B\x1b+0\x1b|qñ",
        "\x1b[241;2;1;2;1$x",
        "\x1b}\x1b[241;2;2;2;2$x",
        "\x1b~\x1b[241;2;3;2;3$x",
        "\x1b[160;2;4;2;4$x\x1b[255;2;5;2;5$x",
        "\x1b[223;2;6;2;6$x",
    )
    .as_bytes();
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(3, 6).unwrap();
        terminal.feed(&packet[..split]).unwrap();
        terminal.feed(&packet[split..]).unwrap();
        let after = terminal.frame().unwrap();
        assert_eq!(row_text(&after, 0), "qñ    ", "split {split}");
        assert_eq!(row_text(&after, 1), "─ñ─  ß", "split {split}");
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;3R");
    }
}

#[test]
fn decfra_reads_the_pending_gl_shift_without_consuming_it_or_using_it_for_gr() {
    let mut terminal = Terminal::new(3, 6).unwrap();
    terminal
        .feed(b"\x1b*0\x1b+B\x1b}\x1bO\x1b[241;2;1;2;1$x")
        .unwrap();
    assert_eq!(
        terminal.feed(b"\x1b[1$w").unwrap(),
        b"\x1bP1$u1;1;1;@;@;D;0;2;@;BB0B\x1b\\"
    );
    terminal.feed(b"\x1bN\x1b[113;2;2;2;2$xqq").unwrap();
    let after = terminal.frame().unwrap();
    assert_eq!(row_text(&after, 0), "─q    ");
    assert_eq!(row_text(&after, 1), "──    ");
}
