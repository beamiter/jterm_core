use jterm_engine::{grid::RawRowId, screen::ScreenState, terminal::Terminal};

#[test]
fn retained_rows_keep_the_height_only_latch_and_physical_column() {
    for (graphic, column) in [("ABCDEFGH", 8), ("ABCDEF界", 8), ("AB界", 6)] {
        for alternate in [false, true] {
            for (source_row, rows) in [(1, 5), (2, 3)] {
                for fragmented in [false, true] {
                    for backward in [false, true] {
                        let mut terminal = Terminal::new(4, 8).unwrap();
                        terminal.enable_grapheme_clusters();
                        if fragmented {
                            terminal.observe_command_blocks();
                        }
                        let setup = format!(
                            "{}{}\x1b[{source_row};{}H{graphic}",
                            if alternate { "\x1b[?1049h" } else { "" },
                            if column == 6 {
                                "\x1b[?69h\x1b[3;6s"
                            } else {
                                ""
                            },
                            if column == 6 { 3 } else { 1 }
                        );
                        if fragmented {
                            for byte in setup.bytes() {
                                terminal.feed(&[byte]).unwrap();
                            }
                        } else {
                            terminal.feed(setup.as_bytes()).unwrap();
                        }
                        let before = terminal.frame().unwrap();
                        terminal.resize(rows, 8).unwrap();
                        let after = terminal.frame().unwrap();
                        assert!(after.cursor().pending_wrap);
                        assert_eq!(after.cursor().col, before.cursor().col);
                        assert_eq!(
                            after.rows()[source_row - 1].cells,
                            before.rows()[source_row - 1].cells
                        );
                        let query = b"\x1b[6n\x1b[1$w";
                        assert_eq!(terminal.feed(query).unwrap(), format!("\x1b[{source_row};{column}R\x1bP1$u{source_row};{column};1;@;@;H;0;2;@;BBBB\x1b\\").as_bytes());
                        if backward {
                            terminal.feed(b"\x1b[D").unwrap();
                            assert_eq!(
                                terminal.feed(b"\x1b[6n").unwrap(),
                                format!("\x1b[{source_row};{}R", column - 1).as_bytes()
                            );
                            assert!(!terminal.frame().unwrap().cursor().pending_wrap);
                        } else {
                            terminal.feed(b"X").unwrap();
                            let frame = terminal.frame().unwrap();
                            assert_eq!(frame.rows()[source_row].cells[0].character, 'X');
                            assert_eq!(
                                frame.rows()[source_row - 1].cells,
                                before.rows()[source_row - 1].cells
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn history_transfer_retains_the_latch_but_a_cropped_cursor_row_does_not() {
    for preserve in [false, true] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        if preserve {
            terminal.enable_history_preserving_resize();
        }
        terminal
            .feed(b"\x1b[2;1H22222222\x1b[4;1HABCDEFGH")
            .unwrap();
        terminal.resize(2, 8).unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.cursor().row, 1);
        assert_eq!(frame.cursor().pending_wrap, preserve);
        let text: String = frame.rows()[1]
            .cells
            .iter()
            .map(|cell| cell.character)
            .collect();
        // Xterm's bottom-retaining resize matches the history-preserving owner.
        // The existing top-retaining crop is deliberately outside this patch.
        assert_eq!(text, if preserve { "ABCDEFGH" } else { "22222222" });
    }
}

#[test]
fn native_height_only_resize_still_clears_its_latch() {
    let mut screen = ScreenState::new(4, 8);
    screen.cursor_col = 7;
    screen.pending_wrap = true;
    assert!(screen
        .resize_geometry(5, 8, 0, || RawRowId::UNTRACKED)
        .is_some());
    assert!(!screen.pending_wrap);
}
