use jterm_engine::{terminal::Terminal, Color, UnderlineStyle};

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
