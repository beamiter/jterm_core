use jterm_engine::terminal::Terminal;

fn reports(relative: usize, physical: usize, state: char) -> Vec<u8> {
    format!("\x1b[1;{relative}R\x1bP1$u1;{physical};1;@;@;{state};0;2;@;BBBB\x1b\\").into_bytes()
}

#[test]
fn hosted_tabs_keep_the_measured_physical_position_and_last_column_flag_at_every_split() {
    for (setup, tab, initial, relative, physical, state, paint, after, next_col) in [
        ("ABCDEFGH", b"\t".as_slice(), 8, 8, 8, 'H', 7, "2;2", 0),
        ("ABCDEFGH", b"\x1b[I", 8, 8, 8, 'H', 7, "2;2", 0),
        ("ABCDEFGH", b"\x1b[Z", 8, 1, 1, 'H', 0, "2;2", 0),
        (
            "\x1b[?69h\x1b[3;6s\x1b[1;6HA",
            b"\t",
            6,
            6,
            6,
            'H',
            5,
            "2;4",
            2,
        ),
        (
            "\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;4HA",
            b"\x1b[Z",
            4,
            1,
            3,
            'I',
            2,
            "2;2",
            2,
        ),
        (
            "\x1b[3g\x1b[1;7H\x1bH\x1b[1;7H界",
            b"\x1b[Z",
            8,
            7,
            7,
            'H',
            6,
            "2;2",
            0,
        ),
    ] {
        for observed in [false, true] {
            for split in 0..=tab.len() {
                let mut terminal = Terminal::new(4, 8).unwrap();
                if observed {
                    terminal.observe_command_blocks();
                }
                terminal.feed(setup.as_bytes()).unwrap();
                let first_physical = if state == 'I' { 6 } else { initial };
                assert_eq!(
                    terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                    reports(initial, first_physical, state)
                );
                let before = terminal.frame().unwrap();
                terminal.feed(&tab[..split]).unwrap();
                terminal.feed(&tab[split..]).unwrap();
                let current = terminal.frame().unwrap();
                assert!(current.cursor().pending_wrap);
                assert_eq!((current.cursor().row, current.cursor().col), (0, paint));
                assert_eq!(current.rows(), before.rows());
                assert_eq!(
                    terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                    reports(relative, physical, state)
                );
                terminal.feed(b"B").unwrap();
                assert_eq!(
                    terminal.feed(b"\x1b[6n").unwrap(),
                    format!("\x1b[{after}R").as_bytes()
                );
                assert_eq!(
                    terminal.frame().unwrap().rows()[1].cells[next_col].character,
                    'B'
                );
                assert_eq!(terminal.unsupported_count(), 0);
            }
        }
    }
}

#[test]
fn inverse_tab_motion_updates_the_explicit_column_and_saved_sidecar() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal
        .feed("\x1b[3g\x1b[1;7H\x1bH\x1b[1;7H界\x1b[Z".as_bytes())
        .unwrap();
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;7R");
    terminal.feed(b"\x1b[I").unwrap();
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;8R");
    assert_eq!(terminal.frame().unwrap().cursor().col, 6);
    terminal.feed(b"\x1b[Z\x1b7\x1b[3;4H\x1b8").unwrap();
    assert_eq!(
        terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
        reports(7, 7, 'H')
    );
    terminal.feed(b"B").unwrap();
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;2R");

    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal
        .feed(b"\x1bP1$t1;3;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[Z\t")
        .unwrap();
    assert_eq!(
        terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
        reports(8, 8, 'H')
    );
}

#[test]
fn unadmitted_tab_namespaces_and_cancelled_csi_keep_the_latch_and_sidecar() {
    for invalid in [
        b"\x1b[?2I".as_slice(),
        b"\x1b[>2Z",
        b"\x1b[2 I",
        b"\x1b[2$Z",
        b"\x1b[2\x18",
    ] {
        for split in 0..=invalid.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.feed(b"ABCDEFGH\x1b[Z").unwrap();
            let before = terminal.frame().unwrap();
            terminal.feed(&invalid[..split]).unwrap();
            terminal.feed(&invalid[split..]).unwrap();
            assert_eq!(terminal.frame().unwrap(), before);
            assert_eq!(
                terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                reports(1, 1, 'H')
            );
            terminal.feed(b"B").unwrap();
            assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;2R");
        }
    }
}

#[test]
fn counted_tabs_are_bounded_and_nonpending_motion_still_prints_at_the_stop() {
    for operation in [b"\x1b[65535Z".as_slice(), b"\x1b[2Z"] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(b"ABCDEFGH").unwrap();
        terminal.feed(operation).unwrap();
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;1R");
        assert!(terminal.frame().unwrap().cursor().pending_wrap);
    }
    let mut terminal = Terminal::new(4, 16).unwrap();
    terminal.feed(b"A\tB").unwrap();
    assert!(!terminal.frame().unwrap().cursor().pending_wrap);
    assert_eq!(terminal.frame().unwrap().rows()[0].cells[8].character, 'B');
}
