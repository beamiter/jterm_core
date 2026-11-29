use jterm_engine::{terminal::Terminal, Color};

fn reports(position: &str, state: char) -> Vec<u8> {
    format!("\x1b[{position}R\x1bP1$u{position};1;@;@;{state};0;2;@;BBBB\x1b\\").into_bytes()
}

struct MotionCase<'a> {
    setup: &'a str,
    motion: &'a [u8],
    before_b: &'a str,
    after_b: &'a str,
    latch_b: char,
    after_c: &'a str,
}

#[test]
fn physical_cursor_handoff_matches_xterm_before_and_after_following_characters() {
    let wide = "\x1b[2;7H界";
    let cases = [
        MotionCase {
            setup: wide,
            motion: b"\x08",
            before_b: "2;7",
            after_b: "2;8",
            latch_b: '@',
            after_c: "2;8",
        },
        MotionCase {
            setup: "\x1b[?45h\x1b[2;7H界",
            motion: b"\x08",
            before_b: "2;8",
            after_b: "2;8",
            latch_b: 'H',
            after_c: "3;2",
        },
        MotionCase {
            setup: "\x1b[?1045h\x1b[2;7H界",
            motion: b"\x08",
            before_b: "2;8",
            after_b: "2;8",
            latch_b: 'H',
            after_c: "3;2",
        },
        MotionCase {
            setup: wide,
            motion: b"\x1b[2D",
            before_b: "2;6",
            after_b: "2;7",
            latch_b: '@',
            after_c: "2;8",
        },
        MotionCase {
            setup: wide,
            motion: b"\x1b[A",
            before_b: "1;8",
            after_b: "1;8",
            latch_b: 'H',
            after_c: "2;2",
        },
        MotionCase {
            setup: wide,
            motion: b"\x1b[B",
            before_b: "3;8",
            after_b: "3;8",
            latch_b: 'H',
            after_c: "4;2",
        },
        MotionCase {
            setup: wide,
            motion: b"\x1b[3d",
            before_b: "3;8",
            after_b: "3;8",
            latch_b: 'H',
            after_c: "4;2",
        },
        MotionCase {
            setup: wide,
            motion: b"\n",
            before_b: "3;8",
            after_b: "3;8",
            latch_b: 'H',
            after_c: "4;2",
        },
        MotionCase {
            setup: wide,
            motion: b"\x0b",
            before_b: "3;8",
            after_b: "3;8",
            latch_b: 'H',
            after_c: "4;2",
        },
        MotionCase {
            setup: wide,
            motion: b"\x0c",
            before_b: "3;8",
            after_b: "3;8",
            latch_b: 'H',
            after_c: "4;2",
        },
        MotionCase {
            setup: wide,
            motion: b"\x1bD",
            before_b: "3;8",
            after_b: "3;8",
            latch_b: 'H',
            after_c: "4;2",
        },
        MotionCase {
            setup: wide,
            motion: b"\x1bM",
            before_b: "1;8",
            after_b: "1;8",
            latch_b: 'H',
            after_c: "2;2",
        },
        MotionCase {
            setup: wide,
            motion: b"\r",
            before_b: "2;1",
            after_b: "2;2",
            latch_b: '@',
            after_c: "2;3",
        },
        MotionCase {
            setup: wide,
            motion: b"\x1bE",
            before_b: "3;1",
            after_b: "3;2",
            latch_b: '@',
            after_c: "3;3",
        },
        MotionCase {
            setup: "\x1b[20h\x1b[2;7H界",
            motion: b"\n",
            before_b: "3;1",
            after_b: "3;2",
            latch_b: '@',
            after_c: "3;3",
        },
        MotionCase {
            setup: "\x1b[2;8HA",
            motion: b"\n",
            before_b: "3;8",
            after_b: "3;8",
            latch_b: 'H',
            after_c: "4;2",
        },
        MotionCase {
            setup: "\x1b[2;8HA",
            motion: b"\x08",
            before_b: "2;7",
            after_b: "2;8",
            latch_b: '@',
            after_c: "2;8",
        },
    ];
    for case in cases {
        for observed in [false, true] {
            for split in 0..=case.motion.len() {
                let mut terminal = Terminal::new(4, 8).unwrap();
                if observed {
                    terminal.observe_command_blocks();
                }
                terminal.enable_grapheme_clusters();
                terminal.feed(case.setup.as_bytes()).unwrap();
                terminal.feed(&case.motion[..split]).unwrap();
                terminal.feed(&case.motion[split..]).unwrap();
                assert!(!terminal.frame().unwrap().cursor().pending_wrap);
                assert_eq!(
                    terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                    reports(case.before_b, '@'),
                    "{:?} {:?} split{split}",
                    case.setup,
                    case.motion
                );
                terminal.feed(b"B").unwrap();
                assert_eq!(
                    terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                    reports(case.after_b, case.latch_b)
                );
                let (row, column) = case.before_b.split_once(';').unwrap();
                let row = row.parse::<usize>().unwrap() - 1;
                let column = column.parse::<usize>().unwrap() - 1;
                assert_eq!(
                    terminal.frame().unwrap().rows()[row].cells[column].character,
                    'B'
                );
                terminal.feed(b"C").unwrap();
                assert_eq!(
                    terminal.feed(b"\x1b[6n").unwrap(),
                    format!("\x1b[{}R", case.after_c).as_bytes()
                );
                assert_eq!(terminal.unsupported_count(), 0);
            }
        }
    }
}

#[test]
fn saved_wide_latches_and_saved_materialized_positions_restore_through_every_alias() {
    for (save, restore) in [
        (b"\x1b7".as_slice(), b"\x1b8".as_slice()),
        (b"\x1b[s", b"\x1b[u"),
        (b"\x1b[?1048h", b"\x1b[?1048l"),
    ] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed("\x1b[2;7H界".as_bytes()).unwrap();
        terminal.feed(save).unwrap();
        terminal.feed(b"\n\x1b[1;1H").unwrap();
        terminal.feed(restore).unwrap();
        assert!(terminal.frame().unwrap().cursor().pending_wrap);
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;8R");
        terminal.feed(b"\n").unwrap();
        terminal.feed(save).unwrap();
        terminal.feed(b"\x1b[1;1H").unwrap();
        terminal.feed(restore).unwrap();
        assert!(!terminal.frame().unwrap().cursor().pending_wrap);
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[3;8R");
        terminal.feed(b"BC").unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.rows()[2].cells[7].character, 'B');
        assert_eq!(frame.rows()[3].cells[0].character, 'C');
    }
}

#[test]
fn motion_handoff_uses_explicit_midcolumn_and_tab_sidecars_without_reprojecting_them() {
    for setup in ["ABCDEFGH\x1b[Z", "\x1bP1$t1;1;1;@;@;H;0;2;@;BBBB\x1b\\"] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(setup.as_bytes()).unwrap();
        terminal.feed(b"\x08").unwrap();
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;1R");
        assert!(!terminal.frame().unwrap().cursor().pending_wrap);
    }
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal
        .feed(b"\x1bP1$t1;3;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[2d")
        .unwrap();
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;3R");
    assert!(!terminal.frame().unwrap().cursor().pending_wrap);
    terminal.feed("\x1b[2;7H界\x1b[3;4H".as_bytes()).unwrap();
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[3;4R");
}

#[test]
fn handoff_preserves_origin_margins_scroll_admission_and_current_rendition() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[1;1HABCDEFGH\x1b[2;1Habcdefgh\x1b[3;1H12345678\x1b[4;1HUVWXYZ!?\x1b[?69h\x1b[3;6s\x1b[2;3r\x1b[?6h\x1b[31;44m\x1b[2;3H").unwrap();
    terminal.feed("界\n".as_bytes()).unwrap();
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;4R");
    let before = terminal.frame().unwrap();
    assert_eq!(
        before.rows()[0]
            .cells
            .iter()
            .map(|c| c.character)
            .collect::<String>(),
        "ABCDEFGH"
    );
    assert_eq!(
        before.rows()[3]
            .cells
            .iter()
            .map(|c| c.character)
            .collect::<String>(),
        "UVWXYZ!?"
    );
    assert_eq!(before.rows()[1].cells[4].character, '界');
    assert!(before.rows()[1].cells[5].flags.wide_continuation());
    terminal.feed(b"B").unwrap();
    let after = terminal.frame().unwrap();
    assert_eq!(after.rows()[2].cells[5].character, 'B');
    assert_eq!(after.rows()[2].cells[5].foreground, Color::Red);
    assert_eq!(after.rows()[2].cells[5].background, Color::Blue);
    assert_eq!(terminal.history_rows(), 0);
}

#[test]
fn next_line_homing_and_line_feed_newline_keep_their_two_stage_column_order() {
    for setup in [
        "\x1b[2;7H界",
        "\x1b[2;8HA",
        "\x1bP1$t2;3;1;@;@;H;0;2;@;BBBB\x1b\\",
    ] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(setup.as_bytes()).unwrap();
        terminal.feed(b"\x1bE").unwrap();
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[3;1R");
        assert!(!terminal.frame().unwrap().cursor().pending_wrap);
        terminal.feed(b"B").unwrap();
        assert_eq!(terminal.frame().unwrap().rows()[2].cells[0].character, 'B');
    }
    for control in [b'\n', 0x0b, 0x0c] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed("\x1b[20h\x1b[2;7H界".as_bytes()).unwrap();
        terminal.feed(&[control]).unwrap();
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[3;1R");
    }
}
