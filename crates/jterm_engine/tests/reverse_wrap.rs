use jterm_engine::terminal::Terminal;
#[test]
fn reverse_wrap_mode_negotiation_saved_cache_and_resets_are_observable() {
    let mut terminal = Terminal::new(3, 4).unwrap();
    assert_eq!(terminal.feed(b"\x1b[?45$p").unwrap(), b"\x1b[?45;2$y");
    assert_eq!(
        terminal
            .feed(b"\x1b[?45h\x1b[?45s\x1b[?45l\x1b[?45$p\x1b[?45r\x1b[?45$p")
            .unwrap(),
        b"\x1b[?45;2$y\x1b[?45;1$y"
    );
    assert_eq!(
        terminal
            .feed(b"\x1b[!p\x1b[?45$p\x1b[?45r\x1b[?45$p")
            .unwrap(),
        b"\x1b[?45;2$y\x1b[?45;1$y"
    );
    assert_eq!(
        terminal
            .feed(b"\x1bc\x1b[?45$p\x1b[?45r\x1b[?45$p")
            .unwrap(),
        b"\x1b[?45;2$y\x1b[?45;1$y"
    );
}
#[test]
fn actual_soft_wrapping_and_cursor_back_survive_every_feed_partition() {
    for backward in [b"\x08".as_slice(), b"\x1b[D", b"\x1b[j"] {
        let packet = [b"\x1b[?45habcde\x1b[2;1H".as_slice(), backward, b"\x1b[6n"].concat();
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(3, 4).unwrap();
            let mut replies = terminal.feed(&packet[..split]).unwrap();
            replies.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(replies, b"\x1b[1;4R");
            let frame = terminal.frame().unwrap();
            assert!(frame.rows()[0].wrapped);
            assert_eq!(
                frame.rows()[0]
                    .cells
                    .iter()
                    .map(|c| c.character)
                    .collect::<String>(),
                "abcd"
            );
            assert_eq!(frame.rows()[1].cells[0].character, 'e');
        }
    }
}
#[test]
fn pending_wrap_hard_lines_off_modes_and_namespace_guards_keep_exact_positions() {
    let cases: &[(&[u8], (usize, usize))] = &[
        (b"\x1b[?45habcd\x08", (0, 3)),
        (b"\x1b[?45habcd\x1b[2D", (0, 2)),
        (b"abcd\x08", (0, 2)),
        (b"\x1b[?45h\x1b[?7labcd\x08", (0, 2)),
        (b"\x1b[?45habc\r\n\x08", (1, 0)),
        (b"\x1b[?45habcde\x1b[2;1H\x1b[?2D", (1, 0)),
        (b"\x1b[?45habcde\x1b[2;1H\x1b[2$D", (1, 0)),
        (b"\x1b[?45habcde\x1b[2;1H\x1b[65535D", (0, 0)),
        (b"\x1b[?45habcde\x1b[2;3r\x1b[2;1H\x08", (0, 3)),
    ];
    for &(packet, position) in cases {
        let mut terminal = Terminal::new(3, 4).unwrap();
        terminal.feed(packet).unwrap();
        let cursor = terminal.frame().unwrap().cursor();
        assert_eq!((cursor.row, cursor.col), position, "{packet:?}");
        assert!(!cursor.pending_wrap);
    }
}

#[test]
fn partial_horizontal_margins_consume_pending_reverse_wrap_step() {
    for (backward, expected_col) in [
        (b"\x08".as_slice(), 6),
        (b"\x1b[D", 6),
        (b"\x1b[j", 6),
        (b"\x1b[2D", 5),
        (b"\x1b[3D", 4),
        (b"\x1b[4D", 3),
    ] {
        let packet = [
            b"\x1b[?69h\x1b[3;6s\x1b[?45h\x1b[1;6HA".as_slice(),
            backward,
            b"\x1b[6n",
        ]
        .concat();
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            let mut replies = terminal.feed(&packet[..split]).unwrap();
            replies.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(
                replies,
                format!("\x1b[1;{expected_col}R").as_bytes(),
                "split {split}, {backward:?}"
            );
            assert!(!terminal.frame().unwrap().cursor().pending_wrap);
            terminal.feed(b"B").unwrap();
            let frame = terminal.frame().unwrap();
            assert_eq!(frame.rows()[0].cells[expected_col - 1].character, 'B');
            assert_eq!(
                frame.rows()[0].cells[5].character,
                if expected_col == 6 { 'B' } else { 'A' }
            );
            assert_eq!(frame.rows()[0].cells[1].character, ' ');
            assert_eq!(frame.rows()[0].cells[6].character, ' ');
            assert!(!frame.rows()[0].wrapped);
        }
    }
}

#[test]
fn partial_horizontal_reverse_wrap_keeps_off_and_nonpending_policies() {
    for (setup, backward, expected) in [
        (
            b"\x1b[1;6HA".as_slice(),
            b"\x08".as_slice(),
            b"\x1b[1;5R".as_slice(),
        ),
        (b"\x1b[?45h\x1b[?7l\x1b[1;6HA", b"\x08", b"\x1b[1;5R"),
        (b"\x1b[?45h\x1b[2;3H", b"\x08", b"\x1b[2;3R"),
        (b"\x1b[?45h\x1b[2;5H", b"\x1b[2D", b"\x1b[2;3R"),
    ] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(b"\x1b[?69h\x1b[3;6s").unwrap();
        terminal.feed(setup).unwrap();
        terminal.feed(backward).unwrap();
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), expected);
    }
}

#[test]
fn extended_reverse_wrap_reports_saves_and_resets_independently() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    assert_eq!(terminal.feed(b"\x1b[?1045$p").unwrap(), b"\x1b[?1045;2$y");
    terminal
        .feed(b"\x1b[?45;1045h\x1b[?45;1045s\x1b[?45;1045l\x1b[?1045r")
        .unwrap();
    assert_eq!(
        terminal.feed(b"\x1b[?45$p\x1b[?1045$p").unwrap(),
        b"\x1b[?45;2$y\x1b[?1045;1$y"
    );
    terminal.feed(b"\x1b[!p").unwrap();
    assert_eq!(terminal.feed(b"\x1b[?1045$p").unwrap(), b"\x1b[?1045;2$y");
    terminal.feed(b"\x1b[?1045r").unwrap();
    assert_eq!(terminal.feed(b"\x1b[?1045$p").unwrap(), b"\x1b[?1045;1$y");
    assert_eq!(
        terminal
            .feed(b"\x1bc\x1b[?1045$p\x1b[?1045r\x1b[?1045$p")
            .unwrap(),
        b"\x1b[?1045;2$y\x1b[?1045;1$y"
    );
}

#[test]
fn extended_reverse_wrap_literal_geometry_and_pending_cases_at_every_split() {
    let cases: &[(&[u8], &[u8])] = &[
        (b"\x1b[2;1H\x08", b"\x1b[1;8R"),
        (b"\x1b[2;1H\x1b[j", b"\x1b[1;8R"),
        (b"\x1b[1;1H\x08", b"\x1b[4;8R"),
        (b"\x1b[?45h\x1b[2;1H\x08", b"\x1b[1;8R"),
        (b"\x1b[?7l\x1b[2;1H\x08", b"\x1b[2;1R"),
        (b"\x1b[1;8HA\x08", b"\x1b[1;8R"),
        (b"\x1b[1;8HA\x1b[2D", b"\x1b[1;7R"),
        (b"\x1b[2;3r\x1b[2;1H\x08", b"\x1b[3;8R"),
        (b"\x1b[2;3r\x1b[4;1H\x08", b"\x1b[3;8R"),
        (b"\x1b[2;3r\x1b[4;1H\x1b[17D", b"\x1b[3;8R"),
        (b"\x1b[2;3r\x1b[1;1H\x08", b"\x1b[1;1R"),
        (b"\x1b[2;3r\x1b[1;4H\x1b[65535D", b"\x1b[1;1R"),
        (b"\x1b[?69h\x1b[3;6s\x1b[2;3H\x08", b"\x1b[1;6R"),
        (b"\x1b[?69h\x1b[3;6s\x1b[2;1H\x08", b"\x1b[1;6R"),
        (b"\x1b[?69h\x1b[3;6s\x1b[2;8H\x1b[6D", b"\x1b[1;6R"),
        (b"\x1b[?69h\x1b[3;6s\x1b[2;3r\x1b[2;3H\x08", b"\x1b[3;6R"),
        (
            b"\x1b[?69h\x1b[3;6s\x1b[2;3r\x1b[2;3H\x1b[65535D",
            b"\x1b[2;4R",
        ),
        (b"\x1b[?69h\x1b[3;6s\x1b[1;6HA\x08", b"\x1b[1;6R"),
        (
            b"\x1b[?69h\x1b[3;6s\x1b[2;3r\x1b[?6h\x1b[2;1H\x08",
            b"\x1b[1;4R",
        ),
    ];
    for &(body, expected) in cases {
        let packet = [b"\x1b[?1045h".as_slice(), body, b"\x1b[6n"].concat();
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            let mut replies = terminal.feed(&packet[..split]).unwrap();
            replies.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(replies, expected, "split {split}, body {body:?}");
            assert!(!terminal.frame().unwrap().cursor().pending_wrap);
            assert_eq!(terminal.unsupported_count(), 0);
        }
    }
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[?1045h\x1b[2;1H\x08B").unwrap();
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.rows()[0].cells[7].character, 'B');
    assert_eq!(frame.rows()[1].cells[0].character, ' ');
}
