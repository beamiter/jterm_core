use jterm_engine::{terminal::Terminal, Color, UnderlineStyle};

#[test]
fn deccir_round_trip_restores_position_wrap_rendition_and_gl_at_every_input_split() {
    let expected = b"\x1bP1$u2;6;1;O;A;I;1;2;@;B0BB\x1b\\";
    for split in 0..=expected.len() {
        let mut terminal = Terminal::new(4, 6).unwrap();
        terminal
            .feed(b"\x1b[2;3r\x1b[?6h\x1b)0\x0e\x1b[1;4;5;7m\x1b[1\"q\x1b[1;6H\x1bHX")
            .unwrap();
        let before = terminal.frame().unwrap();
        let tabs = terminal.feed(b"\x1b[2$w").unwrap();
        let report = terminal.feed(b"\x1b[1$w").unwrap();
        assert_eq!(report, expected);
        assert_eq!(terminal.frame().unwrap(), before);

        terminal
            .feed(b"\x1b[?6l\x0f\x1b)B\x1b[0;32m\x1b[0\"q")
            .unwrap();
        let mut restore = report.clone();
        restore[4] = b't';
        terminal.feed(&restore[..split]).unwrap();
        terminal.feed(&restore[split..]).unwrap();
        assert_eq!(terminal.frame().unwrap().cursor(), before.cursor());
        assert_eq!(terminal.feed(b"\x1b[1$w").unwrap(), report);
        assert_eq!(terminal.feed(b"\x1b[2$w").unwrap(), tabs);

        terminal.feed(b"q").unwrap();
        let frame = terminal.frame().unwrap();
        let cell = frame.rows()[2].cells[0];
        assert_eq!(cell.character, '─');
        assert_eq!(cell.foreground, Color::Green);
        assert!(cell.flags.bold() && cell.flags.blink() && cell.flags.inverse());
        assert!(cell.flags.protected());
        assert_eq!(cell.flags.underline(), UnderlineStyle::Single);
    }
}

#[test]
fn deccir_preserves_the_invoked_bank_when_designations_are_equal() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x0e\x1b7\x0f\x1b8").unwrap();
    assert_eq!(
        terminal.feed(b"\x1b[1$w").unwrap(),
        b"\x1bP1$u1;1;1;@;@;@;1;2;@;BBBB\x1b\\"
    );
    terminal.feed(b"\x1b[?1049h\x0f\x1b[?1049l\x1b)0q").unwrap();
    assert!(terminal.visible_text().starts_with('─'));
}

#[test]
fn invalid_or_cancelled_decrsps_keeps_cursor_rendition_and_tabs_unchanged() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[2;3H\x1b[31;1m\x1bH").unwrap();
    let before = terminal.frame().unwrap();
    let report = terminal.feed(b"\x1b[1$w\x1b[2$w").unwrap();
    for packet in [
        b"\x1bP1$t1;1;1;@;@;@;0;2;@;B0B?\x1b\\".as_slice(),
        b"\x1bP1$t1;1;1;@;@;@;0;2;@;BBBB\x18",
        b"\x1bP1$t99;1;1;@;@;@;0;2;@;BBBB\x1b\\",
        b"\x1bP1$t1;1;1;@;@;F;0;2;@;BBBB\x1b\\",
    ] {
        assert!(terminal.feed(packet).unwrap().is_empty());
        assert_eq!(terminal.frame().unwrap(), before);
        assert_eq!(terminal.feed(b"\x1b[1$w\x1b[2$w").unwrap(), report);
    }
}

#[test]
fn deccir_round_trips_latin1_designations_without_confusing_94_character_selectors() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal
        .feed(b"\x1b-A\x1b.A\x1b/A\x1bo\x1b|\x1bN\x1b[2;3H")
        .unwrap();
    // Positioning consumes no pending single-shift character.
    let report = terminal.feed(b"\x1b[1$w").unwrap();
    assert_eq!(report, b"\x1bP1$u2;3;1;@;@;B;3;3;N;BAAA\x1b\\");
    terminal.feed(b"\x1b)A").unwrap();
    assert_eq!(
        terminal.feed(b"\x1b[1$w").unwrap(),
        b"\x1bP1$u2;3;1;@;@;B;3;3;L;BAAA\x1b\\"
    );
    terminal
        .feed(b"\x1b)B\x1b*0\x1b+B\x1b -A\x1b.B\x1b/B\x1b(0")
        .unwrap();
    assert_eq!(
        terminal.feed(b"\x1b[1$w").unwrap(),
        b"\x1bP1$u2;3;1;@;@;B;0;3;@;0B0B\x1b\\"
    );

    let mut restore = report.clone();
    restore[4] = b't';
    terminal.feed(&restore).unwrap();
    assert_eq!(terminal.feed(b"\x1b[1$w").unwrap(), report);
}

#[test]
fn hosted_deccir_pending_wide_round_trip_keeps_paint_head_and_next_wrap() {
    for (setup, position, state, next_cpr) in [
        ("\x1b[2;8HA", "2;8", "H", "3;2"),
        ("\x1b[2;7H界", "2;8", "H", "3;2"),
        ("\x1b[?69h\x1b[3;6s\x1b[2;5H界", "2;6", "H", "3;4"),
        (
            "\x1b[?69h\x1b[3;6s\x1b[2;3r\x1b[?6h\x1b[1;3H界",
            "2;6",
            "I",
            "2;2",
        ),
    ] {
        let expected = format!("\x1bP1$u{position};1;@;@;{state};0;2;@;BBBB\x1b\\").into_bytes();
        let mut restore = expected.clone();
        restore[4] = b't';
        for split in 0..=restore.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.feed(setup.as_bytes()).unwrap();
            let before = terminal.frame().unwrap();
            assert_eq!(terminal.feed(b"\x1b[1$w").unwrap(), expected);
            assert_eq!(terminal.frame().unwrap(), before);
            terminal.feed(b"\x1b[1;1H").unwrap();
            terminal.feed(&restore[..split]).unwrap();
            terminal.feed(&restore[split..]).unwrap();
            assert_eq!(terminal.frame().unwrap().cursor(), before.cursor());
            assert_eq!(terminal.feed(b"\x1b[1$w").unwrap(), expected);
            assert_eq!(terminal.frame().unwrap().rows(), before.rows());
            terminal.feed(b"B").unwrap();
            assert_eq!(
                terminal.feed(b"\x1b[6n").unwrap(),
                format!("\x1b[{next_cpr}R").as_bytes()
            );
        }
    }
}

#[test]
fn hosted_manual_last_column_reports_retain_literal_physical_columns_and_saved_slot() {
    for (paint, column) in [("", 3), ("\x1b[2;7H界", 7), ("\x1b[2;7H界", 8)] {
        for (save, restore) in [
            (b"\x1b7".as_slice(), b"\x1b8".as_slice()),
            (b"\x1b[s", b"\x1b[u"),
            (b"\x1b[?1048h", b"\x1b[?1048l"),
        ] {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.feed(paint.as_bytes()).unwrap();
            let report = format!("\x1bP1$u2;{column};1;@;@;H;0;2;@;BBBB\x1b\\").into_bytes();
            let mut body = report.clone();
            body[4] = b't';
            terminal.feed(&body).unwrap();
            let cursor = terminal.frame().unwrap().cursor();
            assert!(cursor.pending_wrap);
            assert_eq!(terminal.feed(b"\x1b[1$w").unwrap(), report);
            assert_eq!(
                terminal.feed(b"\x1b[6n\x1b[?6n").unwrap(),
                format!("\x1b[2;{column}R\x1b[?2;{column};1R").as_bytes()
            );
            terminal
                .feed(b"\x1bP1$t99;3;1;@;@;H;0;2;@;BBBB\x1b\\")
                .unwrap();
            assert_eq!(terminal.feed(b"\x1b[1$w").unwrap(), report);
            terminal.feed(save).unwrap();
            terminal.feed(b"\x1b[1;1HQ").unwrap();
            terminal.feed(restore).unwrap();
            assert_eq!(terminal.frame().unwrap().cursor(), cursor);
            assert_eq!(terminal.feed(b"\x1b[1$w").unwrap(), report);
            terminal.feed(b"B").unwrap();
            assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[3;2R");
            // A new physical edge graphic replaces the explicit report column.
            terminal.feed(b"\x1b[2;8HZ").unwrap();
            assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;8R");
            terminal.feed(b"\x1b[!p").unwrap();
            assert!(terminal.frame().unwrap().cursor().pending_wrap);
            assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;8R");
            assert_eq!(terminal.feed(b"Y\x1b[6n").unwrap(), b"\x1b[3;2R");
        }
    }
}

#[test]
fn hosted_saved_manual_last_column_report_survives_physical_row_clamping() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal
        .feed(b"\x1bP1$t4;3;1;@;@;H;0;2;@;BBBB\x1b\\\x1b7")
        .unwrap();
    terminal.resize(3, 8).unwrap();
    terminal.feed(b"\x1b8").unwrap();
    let cursor = terminal.frame().unwrap().cursor();
    assert_eq!((cursor.row, cursor.col), (2, 2));
    assert!(cursor.pending_wrap);
    assert_eq!(
        terminal.feed(b"\x1b[6n\x1b[?6n").unwrap(),
        b"\x1b[3;3R\x1b[?3;3;1R"
    );
    assert_eq!(
        terminal.feed(b"\x1b[1$w").unwrap(),
        b"\x1bP1$u3;3;1;@;@;H;0;2;@;BBBB\x1b\\"
    );
    terminal.feed(b"B").unwrap();
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[3;2R");
}
