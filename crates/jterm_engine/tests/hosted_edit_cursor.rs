use jterm_engine::terminal::Terminal;

#[test]
fn edits_and_erases_retain_the_wide_last_cells_physical_column() {
    for command in ["@", "P", "X", "K", "1K", "2K", "J", "1J", "2J"] {
        for margins in [false, true] {
            for fragmented in [false, true] {
                for observed in [false, true] {
                    let mut terminal = Terminal::new(4, 8).unwrap();
                    terminal.enable_grapheme_clusters();
                    if observed {
                        terminal.observe_command_blocks();
                    }
                    let (prefix, column) = if margins {
                        ("\x1b[?69h\x1b[3;6s\x1b[1;3HAB界", 6)
                    } else {
                        ("ABCDEF界", 8)
                    };
                    let packet = format!("{prefix}\x1b[{command}\x1b[6n\x1b[1$w");
                    let mut replies = Vec::new();
                    if fragmented {
                        for byte in packet.bytes() {
                            replies.extend(terminal.feed(&[byte]).unwrap());
                        }
                    } else {
                        replies = terminal.feed(packet.as_bytes()).unwrap();
                    }
                    let expected =
                        format!("\x1b[1;{column}R\x1bP1$u1;{column};1;@;@;@;0;2;@;BBBB\x1b\\");
                    assert_eq!(
                        replies,
                        expected.as_bytes(),
                        "{command} margins{margins} fragmented{fragmented} observed{observed}"
                    );
                    let erased = terminal.frame().unwrap();
                    assert!(!erased.cursor().pending_wrap);
                    if matches!(command, "@" | "P" | "X" | "K" | "J") {
                        let start = if margins { 2 } else { 0 };
                        for (offset, ch) in
                            (if margins { "AB" } else { "ABCDEF" }).chars().enumerate()
                        {
                            assert_eq!(erased.rows()[0].cells[start + offset].character, ch);
                        }
                    }
                    terminal.feed(b"Z").unwrap();
                    let frame = terminal.frame().unwrap();
                    assert_eq!(frame.rows()[0].cells[column - 1].character, 'Z');
                    assert!(frame.cursor().pending_wrap);
                    assert_eq!(
                        terminal.feed(b"\x1b[6n").unwrap(),
                        format!("\x1b[1;{column}R").as_bytes()
                    );
                    if margins && !command.ends_with('J') {
                        assert!(frame.rows()[0].cells[6..]
                            .iter()
                            .all(|cell| cell.character == ' '));
                    }
                }
            }
        }
    }
}

#[test]
fn protected_only_selective_erasure_keeps_the_measured_latch_policy() {
    for (command, pending) in [
        ("?K", false),
        ("?1K", true),
        ("?2K", true),
        ("?J", false),
        ("?1J", true),
        ("?2J", false),
    ] {
        for fragmented in [false, true] {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.feed("\x1b[1\"qABCDEF界".as_bytes()).unwrap();
            let before = terminal.frame().unwrap();
            let packet = format!("\x1b[{command}\x1b[6n\x1b[1$w");
            let mut replies = Vec::new();
            if fragmented {
                for byte in packet.bytes() {
                    replies.extend(terminal.feed(&[byte]).unwrap());
                }
            } else {
                replies = terminal.feed(packet.as_bytes()).unwrap();
            }
            let state = if pending { 'H' } else { '@' };
            assert_eq!(
                replies,
                format!("\x1b[1;8R\x1bP1$u1;8;1;@;A;{state};0;2;@;BBBB\x1b\\").as_bytes(),
                "{command}"
            );
            assert_eq!(
                terminal.frame().unwrap().rows()[0].cells,
                before.rows()[0].cells
            );
            terminal.feed(b"Z").unwrap();
            let frame = terminal.frame().unwrap();
            assert_eq!(
                frame.rows()[usize::from(pending)].cells[if pending { 0 } else { 7 }].character,
                'Z'
            );
        }
    }
}
