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
        (b"\x1b[?45habcd\x1b[2D", (0, 3)),
        (b"abcd\x08", (0, 2)),
        (b"\x1b[?45h\x1b[?7labcd\x08", (0, 2)),
        (b"\x1b[?45habc\r\n\x08", (1, 0)),
        (b"\x1b[?45habcde\x1b[2;1H\x1b[?2D", (1, 0)),
        (b"\x1b[?45habcde\x1b[2;1H\x1b[2$D", (1, 0)),
        (b"\x1b[?45habcde\x1b[2;1H\x1b[65535D", (0, 0)),
        (b"\x1b[?45habcde\x1b[2;3r\x1b[2;1H\x08", (1, 0)),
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
        (b"\x1b[2D", 6),
        (b"\x1b[3D", 5),
        (b"\x1b[4D", 4),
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
        (b"\x1b[2;1H\x08", b"\x1b[4;8R"),
        (b"\x1b[2;1H\x1b[j", b"\x1b[4;8R"),
        (b"\x1b[1;1H\x08", b"\x1b[4;8R"),
        (b"\x1b[?45h\x1b[2;1H\x08", b"\x1b[4;8R"),
        (b"\x1b[?7l\x1b[2;1H\x08", b"\x1b[2;1R"),
        (b"\x1b[1;8HA\x08", b"\x1b[1;8R"),
        (b"\x1b[1;8HA\x1b[2D", b"\x1b[1;8R"),
        (b"\x1b[2;3r\x1b[2;1H\x08", b"\x1b[3;8R"),
        (b"\x1b[2;3r\x1b[4;1H\x08", b"\x1b[3;8R"),
        (b"\x1b[2;3r\x1b[4;1H\x1b[17D", b"\x1b[3;8R"),
        (b"\x1b[2;3r\x1b[1;1H\x08", b"\x1b[4;8R"),
        (b"\x1b[2;3r\x1b[1;4H\x1b[65535D", b"\x1b[3;5R"),
        (b"\x1b[?69h\x1b[3;6s\x1b[2;3H\x08", b"\x1b[4;6R"),
        (b"\x1b[?69h\x1b[3;6s\x1b[2;1H\x08", b"\x1b[4;6R"),
        (b"\x1b[?69h\x1b[3;6s\x1b[2;8H\x1b[6D", b"\x1b[4;6R"),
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
    assert_eq!(frame.rows()[3].cells[7].character, 'B');
    assert_eq!(frame.rows()[1].cells[0].character, ' ');
}

#[test]
fn hosted_extended_reverse_wrap_counts_pending_ascii_and_wide_cells() {
    for (setup, row, col, reported_row, reported_column) in [
        ("\x1b[2;8HX", 1, 7, 2, 8),
        ("\x1b[?69h\x1b[3;6s\x1b[2;4r\x1b[?6h\x1b[2;3H界", 2, 5, 2, 4),
    ] {
        for (count, moved) in [(1, 0), (2, 0), (3, 1)] {
            let packet = format!("\x1b[{count}D\x1b[6n");
            for split in 0..=packet.len() {
                let mut terminal = Terminal::new(5, 8).unwrap();
                terminal.feed(b"\x1b[?1045h").unwrap();
                terminal.feed(setup.as_bytes()).unwrap();
                let before = terminal.frame().unwrap();
                assert!(before.cursor().pending_wrap);
                let mut replies = terminal.feed(&packet.as_bytes()[..split]).unwrap();
                replies.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
                assert_eq!(
                    replies,
                    format!("\x1b[{reported_row};{}R", reported_column - moved).as_bytes()
                );
                let after = terminal.frame().unwrap();
                assert_eq!(after.cursor().paint_position(), (row, col - moved));
                assert!(!after.cursor().pending_wrap);
                assert_eq!(after.rows(), before.rows());
                assert_eq!(terminal.history_rows(), 0);
            }
        }
    }
}

#[test]
fn hosted_classic_reverse_wrap_uses_existing_soft_wrap_across_an_active_horizontal_margin() {
    let setup = b"\x1b[?45h\x1b[2;1HABCDEFGHI\x1b[?69h\x1b[3;6s\x1b[2;4r";
    for (command, reply, cursor) in [
        (
            b"\x1b[3;3H\x1b[D\x1b[6n".as_slice(),
            b"\x1b[2;6R".as_slice(),
            (1, 5),
        ),
        (
            b"\x1b[3;1H\x1b6\x1b[6n".as_slice(),
            b"\x1b[2;6R".as_slice(),
            (1, 5),
        ),
        (
            b"\x1b[?6h\x1b[2;1H\x08\x1b[6n".as_slice(),
            b"\x1b[1;4R".as_slice(),
            (1, 5),
        ),
        (
            b"\x1b[1;1H\x1b[D\x1b[6n".as_slice(),
            b"\x1b[2;1R".as_slice(),
            (1, 0),
        ),
    ] {
        for split in 0..=command.len() {
            let mut terminal = Terminal::new(5, 8).unwrap();
            terminal.feed(setup).unwrap();
            let before = terminal.frame().unwrap();
            assert!(before.rows()[1].wrapped);
            let mut observed = terminal.feed(&command[..split]).unwrap();
            observed.extend(terminal.feed(&command[split..]).unwrap());
            assert_eq!(observed, reply);
            let after = terminal.frame().unwrap();
            assert_eq!(after.cursor().paint_position(), cursor);
            assert_eq!(after.rows(), before.rows());
            assert_eq!(terminal.history_rows(), 0);
        }
    }
}

#[test]
fn hosted_partial_horizontal_wrap_tracks_the_physical_row_through_erases_and_moves() {
    let seed = b"\x1b[?45h\x1b[?69h\x1b[5;19s\x1b[3;8r\x1b[4;5HABCDEFGHIJKLMNOP";
    let probe = b"\x1b[4;5H\x1b[D\x1b[6n\x1b[5;5H\x1b[D\x1b[6n\x1b[6;5H\x1b[D\x1b[6n";
    for (operation, expected) in [
        (
            b"\x1b[4;8H\x1b[2K".as_slice(),
            b"\x1b[4;5R\x1b[4;19R\x1b[6;5R".as_slice(),
        ),
        (b"\x1b[4;8H\x1b[K", b"\x1b[4;5R\x1b[5;5R\x1b[6;5R"),
        (b"\x1b[4;1;4;40${", b"\x1b[4;5R\x1b[4;19R\x1b[6;5R"),
        (b"\x1b[4;8H\x1b[T", b"\x1b[4;5R\x1b[4;19R\x1b[6;5R"),
        (
            b"\x1b[?69l\x1b[4;8H\x1b[T\x1b[?69h\x1b[5;19s",
            b"\x1b[4;5R\x1b[5;5R\x1b[5;19R",
        ),
        (
            b"\x1b[?69l\x1b[4;8H\x1b[S\x1b[?69h\x1b[5;19s",
            b"\x1b[3;19R\x1b[5;5R\x1b[6;5R",
        ),
    ] {
        let packet = [seed.as_slice(), operation, probe].concat();
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(10, 40).unwrap();
            let mut reply = terminal.feed(&packet[..split]).unwrap();
            reply.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(reply, expected, "operation {operation:?}");
            let frame = terminal.frame().unwrap();
            assert!(frame.rows().iter().all(|row| !row.wrapped));
            assert_eq!(terminal.history_rows(), 0);
        }
    }
}

#[test]
fn hosted_cursor_wrap_distinguishes_insert_and_delete_paths() {
    let seed = b"\x1b[?45h\x1b[?69h\x1b[5;19s\x1b[3;8r\x1b[3;5HABCDEFGHIJKLMNOP";
    let probe = b"\x1b[4;5H\x1b[D\x1b[6n";
    for (operation, wrapped) in [
        (b"\x1b[3;5H\x1b6".as_slice(), true),
        (b"\x1b[3;19H\x1b9", false),
        (b"\x1b[3;8H\x1b[ @", false),
        (b"\x1b[3;8H\x1b[ A", true),
        (b"\x1b[3;8H\x1b['}", true),
        (b"\x1b[3;8H\x1b['~", false),
        (b"\x1b[3;8H\x1b[4hY\x1b[4l", true),
        (b"\x1b[3;8H\x1b[P", false),
        (b"\x1b[3;4H\x1b[P", true),
        (b"\x1b[3;4H\x1b[X", false),
    ] {
        let packet = [seed.as_slice(), operation, probe].concat();
        let expected = if wrapped {
            b"\x1b[3;19R".as_slice()
        } else {
            b"\x1b[4;5R".as_slice()
        };
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(10, 40).unwrap();
            let mut reply = terminal.feed(&packet[..split]).unwrap();
            reply.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(reply, expected, "operation {operation:?}");
            assert!(!terminal.frame().unwrap().rows()[2].wrapped);
        }
    }
}

#[test]
fn hosted_partial_horizontal_cursor_wrap_survives_resize_with_separate_copy_rows() {
    let seed = b"\x1b[?45h\x1b[?69h\x1b[5;19s\x1b[3;8r\x1b[3;5HXXXXXXXXXXXXXXXX";
    for (rows, cols, right, bottom, expected) in [
        (10, 46, 19, 8, b"\x1b[3;19R".as_slice()),
        (10, 18, 17, 8, b"\x1b[3;17R".as_slice()),
        (7, 36, 19, 6, b"\x1b[3;19R".as_slice()),
    ] {
        for alternate in [false, true] {
            let mut terminal = Terminal::new(10, 40).unwrap();
            terminal.enable_primary_reflow();
            terminal.feed(seed).unwrap();
            assert!(!terminal.frame().unwrap().rows()[2].wrapped);
            if alternate {
                terminal
                    .feed(b"\x1b[?1049h\x1b[3;5HZZZZZZZZZZZZZZZZ")
                    .unwrap();
            }
            terminal.resize(rows, cols).unwrap();
            let probe = format!("\x1b[?69h\x1b[5;{right}s\x1b[3;{bottom}r\x1b[4;5H\x1b[D\x1b[6n");
            assert_eq!(terminal.feed(probe.as_bytes()).unwrap(), expected);
            if alternate {
                terminal.feed(b"\x1b[?1049l").unwrap();
                assert_eq!(terminal.feed(probe.as_bytes()).unwrap(), expected);
            }
            let mut text = Vec::new();
            terminal.write_retained_text(&mut text).unwrap();
            let retained = std::str::from_utf8(&text).unwrap();
            let mark_count = if alternate { 15 } else { 15.min(cols - 4) };
            let expected_rows = format!("    {}\n    X", "X".repeat(mark_count));
            assert!(retained.contains(&expected_rows), "{retained:?}");
            assert_eq!(terminal.history_rows(), 0);
        }
    }
}
