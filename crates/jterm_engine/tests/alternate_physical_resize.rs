use jterm_engine::terminal::Terminal;

#[test]
fn alternate_width_resizes_preserve_physical_wrap_and_explicit_motion_clears_it() {
    for (graphic, physical) in [("ABCDEFGH", 8), ("ABCDEF界", 8), ("AB界", 6)] {
        for (rows, cols) in [(4, 10), (4, 6), (4, 8), (2, 10)] {
            for reflow in [false, true] {
                for fragmented in [false, true] {
                    for move_cursor in [false, true] {
                        let mut terminal = Terminal::new(4, 8).unwrap();
                        terminal.enable_grapheme_clusters();
                        if reflow {
                            terminal.enable_primary_reflow();
                        }
                        if fragmented {
                            terminal.observe_command_blocks();
                        }
                        let setup = format!(
                            "\x1b[?1049h{}{}",
                            if physical == 6 {
                                "\x1b[?69h\x1b[3;6s\x1b[1;3H"
                            } else {
                                ""
                            },
                            graphic
                        );
                        if fragmented {
                            for byte in setup.bytes() {
                                terminal.feed(&[byte]).unwrap();
                            }
                        } else {
                            terminal.feed(setup.as_bytes()).unwrap();
                        }
                        terminal.resize(rows, cols).unwrap();
                        let column = physical.min(cols);
                        assert_eq!(
                            terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                            format!("\x1b[1;{column}R\x1bP1$u1;{column};1;@;@;H;0;2;@;BBBB\x1b\\")
                                .as_bytes()
                        );
                        if move_cursor {
                            // VPA to the existing row consumes the latch, even
                            // though it makes no physical row movement.
                            terminal.feed(b"\x1b[1d").unwrap();
                            assert_eq!(
                                terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                                format!(
                                    "\x1b[1;{column}R\x1bP1$u1;{column};1;@;@;@;0;2;@;BBBB\x1b\\"
                                )
                                .as_bytes()
                            );
                            terminal.feed(b"X").unwrap();
                            assert_eq!(
                                terminal.frame().unwrap().rows()[0].cells[column - 1].character,
                                'X'
                            );
                        } else {
                            terminal.feed(b"X").unwrap();
                            let left = if (rows, cols) == (4, 8) && physical == 6 {
                                2
                            } else {
                                0
                            };
                            assert_eq!(
                                terminal.frame().unwrap().rows()[1].cells[left].character,
                                'X'
                            );
                        }
                        terminal.feed(b"\x1b[?1049l").unwrap();
                        assert_eq!(terminal.history_rows(), 0);
                    }
                }
            }
        }
    }
}

#[test]
fn wider_and_shorter_alternate_keeps_clipped_cursor_rows_and_pending_position() {
    for reflow in [false, true] {
        for (graphic, physical) in [("ABCDEFGH", 8), ("ABCDEF界", 8), ("AB界", 6)] {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.enable_grapheme_clusters();
            if reflow {
                terminal.enable_primary_reflow();
            }
            let setup = format!(
                "\x1b[?1049h{}\x1b[4;{}H{graphic}",
                if physical == 6 {
                    "\x1b[?69h\x1b[3;6s"
                } else {
                    ""
                },
                if physical == 6 { 3 } else { 1 }
            );
            terminal.feed(setup.as_bytes()).unwrap();
            terminal.resize(2, 10).unwrap();
            assert_eq!(
                terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                format!("\x1b[2;{physical}R\x1bP1$u2;{physical};1;@;@;H;0;2;@;BBBB\x1b\\")
                    .as_bytes()
            );
            terminal.feed(b"X").unwrap();
            assert_eq!(terminal.frame().unwrap().rows()[1].cells[0].character, 'X');
            assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;2R");
        }
    }
}

#[test]
fn width_growth_keeps_saved_alternate_coordinates_and_hidden_primary_document() {
    for (primary, expected) in [
        ("abcdefghijkl", "abcdefghijkl"),
        ("\x1b[1;1HPRIMARY1\x1b[2;1HPRIMARY2", "PRIMARY1\nPRIMARY2"),
    ] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.enable_primary_reflow();
        terminal.feed(primary.as_bytes()).unwrap();
        terminal
            .feed(b"\x1b[?1049h\x1b[2;8H\x1b7\x1b[3;1Hthird\x1b[4;1Hfourth\x1b[4;2H")
            .unwrap();
        terminal.resize(2, 10).unwrap();
        assert_eq!(terminal.frame().unwrap().rows()[0].cells[0].character, 't');
        assert_eq!(terminal.frame().unwrap().rows()[1].cells[0].character, 'f');
        terminal.feed(b"\x1b8").unwrap();
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;8R");
        terminal.feed(b"\x1b[?1049l").unwrap();
        let mut text = Vec::new();
        terminal.write_retained_text(&mut text).unwrap();
        assert_eq!(String::from_utf8(text).unwrap(), expected);
    }
}

#[test]
fn old_edge_wrap_after_growth_keeps_the_existing_physical_transcript_geometry() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_primary_reflow();
    terminal.feed(b"\x1b[?1049hABCDEFGH").unwrap();
    terminal.resize(4, 10).unwrap();
    terminal.feed(b"X").unwrap();
    let mut text = Vec::new();
    terminal.write_retained_text(&mut text).unwrap();
    // Xterm copies ABCDEFGHX here. Core retains the new physical columns
    // before a soft seam; its single-cell wide-gap proof cannot encode this
    // two-column resized suffix. This patch fixes cursor/latch, not copy policy.
    assert_eq!(text, b"ABCDEFGH  X");
}
