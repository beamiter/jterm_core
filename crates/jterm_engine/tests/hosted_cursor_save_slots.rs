use jterm_engine::{terminal::Terminal, Color, UnderlineStyle};

#[test]
fn restoring_a_latched_cursor_after_moving_the_left_margin_keeps_the_saved_column() {
    for (text, preceding_cell) in [("AB界", ' '), ("ABCD", 'C')] {
        let packet = format!("\x1b[?69h\x1b[1;4s\x1b[1;1H{text}\x1b7\x1b[4;8s\x1b8");
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.feed(&packet.as_bytes()[..split]).unwrap();
            terminal.feed(&packet.as_bytes()[split..]).unwrap();
            assert_eq!(
                terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                b"\x1b[1;4R\x1bP1$u1;4;1;@;@;H;0;2;@;BBBB\x1b\\",
            );
            assert_eq!(
                terminal.feed(b"\r\x1b[6nX\x1b[6n").unwrap(),
                b"\x1b[1;4R\x1b[1;5R",
            );
            let frame = terminal.frame().unwrap();
            assert_eq!(frame.rows()[0].cells[2].character, preceding_cell);
            assert_eq!(frame.rows()[0].cells[3].character, 'X');
            assert!(!frame.cursor().pending_wrap);
        }
    }
}

#[test]
fn a_smaller_right_margin_clamps_the_saved_physical_column_only_in_origin_mode() {
    for text in ["ABCDEF界", "ABCDEFGH"] {
        for left in [1, 3] {
            for origin in [false, true] {
                let mode = if origin { "\x1b[?6h" } else { "" };
                let packet = format!("\x1b[?69h\x1b[1;8s{mode}{text}\x1b7\x1b[{left};7s\x1b8");
                let report_column = if origin { 8 - left } else { 8 };
                let physical = if origin { 7 } else { 8 };
                let state = if origin { 'I' } else { 'H' };
                let report = format!(
                    "\x1b[1;{report_column}R\x1bP1$u1;{physical};1;@;@;{state};0;2;@;BBBB\x1b\\"
                );
                for (next, row, column, cell) in [
                    ("X", 2, if origin { 2 } else { left + 1 }, left),
                    ("\r", 1, if origin { 1 } else { left }, 0),
                ] {
                    let mut terminal = Terminal::new(4, 8).unwrap();
                    terminal.feed(packet.as_bytes()).unwrap();
                    assert_eq!(
                        terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                        report.as_bytes()
                    );
                    let motion = format!("{next}\x1b[6n");
                    assert_eq!(
                        terminal.feed(motion.as_bytes()).unwrap(),
                        format!("\x1b[{row};{column}R").as_bytes(),
                    );
                    let frame = terminal.frame().unwrap();
                    assert!(!frame.cursor().pending_wrap);
                    if cell != 0 {
                        assert_eq!(frame.rows()[1].cells[cell - 1].character, 'X');
                    }
                }
            }
        }
    }
}

#[test]
fn hosted_1049_uses_per_buffer_decsc_slots_at_every_input_split() {
    for (packet, expected) in [
        ("\x1b[3;6H\x1b[?1049l\x1b[6n", "\x1b[1;1R"),
        ("\x1b[2;3H\x1b7\x1b[3;6H\x1b[?1049l\x1b[6n", "\x1b[2;3R"),
        (
            "\x1b[1;2H\x1b7\x1b[2;5H\x1b[?1049h\x1b[?1049l\x1b[3;6H\x1b8\x1b[6n",
            "\x1b[2;5R",
        ),
        (
            "\x1b[2;5H\x1b[?1049h\x1b[?1049l\x1b[3;3H\x1b7\x1b[4;4H\x1b[?1049l\x1b[6n",
            "\x1b[3;3R",
        ),
        (
            "\x1b[2;5H\x1b[?1049h\x1b[3;3H\x1b7\x1b[4;4H\x1b[?1049l\x1b[6n\x1b[1;1H\x1b8\x1b[6n",
            "\x1b[2;5R\x1b[2;5R",
        ),
        (
            "\x1b[2;5H\x1b[?1049h\x1b[3;3HA\x1b[?1049h\x1b[1;1H\x1b8\x1b[6n\x1b[?1049l\x1b[6n",
            "\x1b[3;4R\x1b[2;5R",
        ),
        (
            "\x1b[2;3H\x1b7\x1b[?47h\x1b[3;4H\x1b7\x1b[?47l\x1b[4;5H\x1b[?1049l\x1b[6n",
            "\x1b[2;3R",
        ),
        ("\x1b[2;3H\x1b7\x1b[?47h\x1b8\x1b[6n", "\x1b[1;1R"),
        (
            "\x1b[2;3H\x1b7\x1b[?47h\x1b[3;4H\x1b[?1049h\x1b[?1049l\x1b[6n",
            "\x1b[2;3R",
        ),
        (
            "\x1b[2;5H\x1b[?1049h\x1b[?1049l\x1b[!p\x1b[3;6H\x1b[?1049l\x1b[6n",
            "\x1b[1;1R",
        ),
        ("\x1b[2;5H\x1b[?1049h\x1b[!p\x1b[?1049l\x1b[6n", "\x1b[2;5R"),
        (
            "\x1b[2;5H\x1b[?1049h\x1b[?1049l\x1bc\x1b[3;6H\x1b[?1049l\x1b[6n",
            "\x1b[1;1R",
        ),
        (
            "\x1b[2;7H界\x1b[?1049h\x1b[?1049l\x1b[6n\x1b[1$wB\x1b[6n",
            "\x1b[2;8R\x1bP1$u2;8;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[3;2R",
        ),
        (
            "\x1b[2;7H界\x1b[?1049h\x1b[?1049l\x1b[1;1H\x1b[?1049l\x1b[6nB\x1b[6n",
            "\x1b[2;8R\x1b[3;2R",
        ),
    ] {
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            let mut reply = terminal.feed(&packet.as_bytes()[..split]).unwrap();
            reply.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
            assert_eq!(reply, expected.as_bytes(), "{packet:?} split{split}");
            assert_eq!(terminal.unsupported_count(), 0);
        }
    }
}

#[test]
fn saved_drawing_state_underline_and_charset_banks_remain_buffer_local() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_underline_colors();
    terminal.feed(b"\x1b[31;1;4m\x1b[58;2;1;2;3m\x1b(0\x1b[2;3H\x1b7\x1b[?47h\x1b[0;32;3m\x1b[58;2;4;5;6m\x1b(B\x1b[3;4H\x1b7\x1b[?47l\x1b[?1049lq").unwrap();
    let primary = terminal.frame().unwrap();
    let cell = primary.rows()[1].cells[2];
    assert_eq!(cell.character, '─');
    assert_eq!(cell.foreground, Color::Red);
    assert!(cell.flags.bold());
    assert_eq!(cell.flags.underline(), UnderlineStyle::Single);
    assert_eq!(primary.underline_color(1, 2), Some(Color::Rgb(1, 2, 3)));
    terminal.feed(b"\x1b[?47h\x1b8q").unwrap();
    let alternate = terminal.frame().unwrap();
    assert_eq!(alternate.rows()[2].cells[3].character, 'q');
    assert_eq!(alternate.rows()[2].cells[3].foreground, Color::Green);
    assert!(alternate.rows()[2].cells[3].flags.italic());
    assert_eq!(alternate.underline_color(2, 3), Some(Color::Rgb(4, 5, 6)));

    terminal
        .feed(b"\x1b[?47l\x1b*0\x1b/A\x1bo\x1b|\x1bN\x1b[2;3H\x1b7")
        .unwrap();
    let report = terminal.feed(b"\x1b[1$w").unwrap();
    terminal
        .feed(b"\x1b[?47h\x1bP1$t1;1;1;@;@;@;0;2;@;BBBB\x1b\\\x1b7\x1b[?47l\x1b[?1049l")
        .unwrap();
    assert_eq!(terminal.feed(b"\x1b[1$w").unwrap(), report);
}

#[test]
fn every_save_alias_can_replace_the_primary_slot_after_a_1049_exit() {
    for save in [b"\x1b7".as_slice(), b"\x1b[s", b"\x1b[?1048h"] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal
            .feed(b"\x1b[2;5H\x1b[?1049h\x1b[?1049l\x1b[3;3H")
            .unwrap();
        terminal.feed(save).unwrap();
        terminal.feed(b"\x1b[1;1H\x1b[?1049l").unwrap();
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[3;3R");
    }
}

#[test]
fn manual_physical_cir_column_and_wide_latch_survive_banked_save_and_repeat_reset() {
    for column in [7, 8] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed("\x1b[2;7H界".as_bytes()).unwrap();
        let report = format!("\x1bP1$t2;{column};1;@;@;H;0;2;@;BBBB\x1b\\");
        terminal.feed(report.as_bytes()).unwrap();
        terminal
            .feed(b"\x1b[?1049h\x1bP1$t2;3;1;@;@;H;0;2;@;BBBB\x1b\\\x1b7\x1b[?1049l")
            .unwrap();
        assert_eq!(
            terminal.feed(b"\x1b[6n").unwrap(),
            format!("\x1b[2;{column}R").as_bytes()
        );
        assert!(terminal.frame().unwrap().cursor().pending_wrap);
        terminal.feed(b"\x1b[1;1H\x1b[?1049l").unwrap();
        assert_eq!(
            terminal.feed(b"\x1b[6n").unwrap(),
            format!("\x1b[2;{column}R").as_bytes()
        );
        terminal.feed(b"B").unwrap();
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[3;2R");
    }
}

#[test]
fn hidden_primary_reflow_repositions_its_inactive_retained_save() {
    let prepare = || {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal.enable_primary_reflow();
        terminal.feed(b"ABCDEFGHIJK\x1b7").unwrap();
        terminal
    };
    let mut visible = prepare();
    visible.resize(3, 4).unwrap();
    visible.feed(b"\x1b8").unwrap();
    let expected = visible.feed(b"\x1b[6n").unwrap();
    let mut hidden = prepare();
    hidden.feed(b"\x1b[?1049h\x1b[1;1H\x1b7").unwrap();
    hidden.resize(3, 4).unwrap();
    hidden.feed(b"\x1b[?1049l").unwrap();
    assert_eq!(hidden.feed(b"\x1b[6n").unwrap(), expected);
    assert_eq!(
        hidden.frame().unwrap().rows(),
        visible.frame().unwrap().rows()
    );
}
