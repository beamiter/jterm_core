use jterm_engine::terminal::Terminal;

fn text(terminal: &Terminal) -> String {
    let mut output = Vec::new();
    terminal.write_retained_text(&mut output).unwrap();
    String::from_utf8(output).unwrap()
}

#[test]
fn fresh_alternate_old_lr_tail_matches_the_measured_occupancy_matrix() {
    // xterm398: lr-tail-growth/oracle.json. The operation intentionally occurs
    // before DECLRMM is enabled, proving this is retained draw provenance.
    let cases = [
        ("untouched", "", 0),
        ("literal-one", "\x1b[1;7H ", 1),
        ("literal-two", "\x1b[1;7H  ", 2),
        ("ECH-one", "\x1b[1;7H\x1b[X", 1),
        ("ECH-two", "\x1b[1;7H\x1b[2X", 0),
        ("ERA-one", "\x1b[1;7;1;7$z", 1),
        ("ERA-two", "\x1b[1;7;1;8$z", 2),
        ("FRA-one", "\x1b[32;1;7;1;7$x", 1),
        ("FRA-two", "\x1b[32;1;7;1;8$x", 2),
        ("EL0", "\x1b[1;7H\x1b[K", 0),
        ("literal-two-EL0", "\x1b[1;7H  \x1b[1;7H\x1b[K", 0),
        ("REP-one", "\x1b[1;7H \x1b[b", 2),
        ("ICH-one", "\x1b[1;7H\x1b[@", 1),
        ("DCH-one", "\x1b[1;7H\x1b[P", 0),
        ("IRM-space", "\x1b[1;7H\x1b[4h \x1b[4l", 1),
        ("SL-empty", "\x1b[1 @", 0),
        ("SR-empty", "\x1b[1 A", 0),
        ("SL-real-tail", "\x1b[1;7H  \x1b[1 @", 1),
        ("SR-real-tail", "\x1b[1;7H  \x1b[1 A", 2),
    ];
    for (name, operation, spaces) in cases {
        for reflow in [false, true] {
            for fragmented in [false, true] {
                for tracked in [false, true] {
                    let mut terminal = Terminal::new(4, 8).unwrap();
                    terminal.enable_grapheme_clusters();
                    if reflow {
                        terminal.enable_primary_reflow();
                    }
                    if tracked {
                        terminal.track_printed_spaces();
                    }
                    let packet = format!("\x1b[?1049h{operation}\x1b[?69h\x1b[3;6s\x1b[1;3HAB界");
                    if fragmented {
                        for byte in packet.bytes() {
                            terminal.feed(&[byte]).unwrap();
                        }
                    } else {
                        terminal.feed(packet.as_bytes()).unwrap();
                    }
                    assert_eq!(
                        terminal.frame().unwrap().synthetic_copy_suffix_start(0),
                        None
                    );
                    terminal.resize(4, 10).unwrap();
                    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;6R");
                    terminal.feed(b"X").unwrap();
                    let frame = terminal.frame().unwrap();
                    assert_eq!(
                        frame.synthetic_copy_suffix_start(0),
                        Some(6 + spaces),
                        "{name}"
                    );
                    assert_eq!(
                        text(&terminal),
                        format!("  AB界{}X", " ".repeat(spaces)),
                        "{name}"
                    );
                    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;2R");
                    assert_eq!(frame.rows()[0].cells.len(), 10);
                    assert_eq!(frame.rows()[1].cells[0].character, 'X');
                    terminal.feed(b"\x1b[?1049l").unwrap();
                    assert_eq!(terminal.history_rows(), 0);
                }
            }
        }
    }
}

#[test]
fn ordinary_full_width_and_unknown_alternate_keep_the_existing_copy_policy() {
    for mode in [47, 1049] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal
            .feed(format!("\x1b[?{mode}hABCDEFGH").as_bytes())
            .unwrap();
        terminal.resize(4, 10).unwrap();
        terminal.feed(b"X").unwrap();
        assert_eq!(
            terminal.frame().unwrap().synthetic_copy_suffix_start(0),
            Some(8)
        );
        assert_eq!(text(&terminal), "ABCDEFGHX");
    }
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal
        .feed("\x1b[?47h\x1b#8\x1b[2J\x1b[?47l\x1b[?47h\x1b[?69h\x1b[3;6s\x1b[1;3HAB界".as_bytes())
        .unwrap();
    terminal.resize(4, 10).unwrap();
    terminal.feed(b"X").unwrap();
    assert_eq!(
        terminal.frame().unwrap().synthetic_copy_suffix_start(0),
        Some(8)
    );
    assert_eq!(text(&terminal), "  AB界  X");
}

#[test]
fn full_width_copy_and_fresh_clear_without_lr_growth_do_not_publish_old_blanks() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[?1049hAB\x1b[1;8HXZ").unwrap();
    // Unwritten interior columns retain the preexisting full-width transcript.
    assert_eq!(text(&terminal), "AB     XZ");
    assert_eq!(
        terminal.frame().unwrap().synthetic_copy_suffix_start(0),
        None
    );
    terminal.feed(b"\x1b[?1049h").unwrap();
    terminal
        .feed("\x1b[?69h\x1b[3;6s\x1b[1;3HAB界".as_bytes())
        .unwrap();
    // The dormant certificate is not a general partial-margin wrap policy.
    terminal.feed(b"X").unwrap();
    assert_eq!(
        terminal.frame().unwrap().synthetic_copy_suffix_start(0),
        None
    );
}

#[test]
fn first_mode47_entry_certifies_virgin_blanks_after_hidden_resizes() {
    for (tail, endpoint) in [("", 6), ("\x1b[1;7H ", 7)] {
        let mut terminal = Terminal::new(3, 7).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.resize(4, 8).unwrap();
        let setup = format!("\x1b[?47h{tail}\x1b[?69h\x1b[3;6s\x1b[1;3HAB界");
        terminal.feed(setup.as_bytes()).unwrap();
        terminal.resize(4, 10).unwrap();
        terminal.feed(b"\x1b7\x1b[8G\x1b[J\x1b8X").unwrap();
        assert_eq!(
            terminal.frame().unwrap().synthetic_copy_suffix_start(0),
            Some(endpoint),
        );
        assert_eq!(
            text(&terminal),
            format!("  AB界{}X", " ".repeat(endpoint - 6))
        );
        assert_eq!(terminal.history_rows(), 0);
    }
}
