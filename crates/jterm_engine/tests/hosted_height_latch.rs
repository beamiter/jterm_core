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
fn cursor_gravity_retains_the_primary_latch_in_both_resize_policies() {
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
        assert!(frame.cursor().pending_wrap);
        let text: String = frame.rows()[1]
            .cells
            .iter()
            .map(|cell| cell.character)
            .collect();
        assert_eq!(text, "ABCDEFGH");
        assert_eq!(terminal.history_rows(), 2);
        assert_eq!(terminal.history_page(0, 1).unwrap().text, "22222222");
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

#[test]
fn raw_primary_shrink_moves_only_rows_above_the_live_cursor() {
    use jterm_engine::history_reflow::HistoryAnchor;

    for keep_history in [false, true] {
        for (saved, live, expected, transferred) in [(2, 4, "BCD", 1), (5, 2, "ABC", 0)] {
            let mut terminal = Terminal::new(5, 8).unwrap();
            terminal.track_transcript_rows();
            if !keep_history {
                terminal.set_history_row_limit(0);
            }
            terminal
                .feed(b"\x1b[?47h\x1b[1;1HK\x1b[2;1HL\x1b[3;1HM\x1b[4;1HN\x1b[5;1HO\x1b[?47l")
                .unwrap();
            terminal
                .feed(b"\x1b[1;1HA\x1b[2;1HB\x1b[3;1HC\x1b[4;1HD\x1b[5;1HE")
                .unwrap();
            terminal
                .feed(format!("\x1b[{saved};7H\x1b7\x1b[{live};2H").as_bytes())
                .unwrap();
            let ambient = terminal.transcript_cursor().unwrap();
            let first = HistoryAnchor { row: 0, column: 0 };
            let departing = terminal.transcript_source_at(first).unwrap();
            let archive = if keep_history { transferred } else { 0 };
            assert!(terminal
                .resize_with(3, 6, || Err("PTY rejected resize".into()))
                .is_err());
            assert_eq!(terminal.transcript_cursor(), Some(ambient));
            assert_eq!(terminal.history_extent(), 0..0);
            terminal.resize(3, 6).unwrap();

            let frame = terminal.frame().unwrap();
            let markers: String = frame
                .rows()
                .iter()
                .map(|row| row.cells[0].character)
                .collect();
            assert_eq!(markers, expected);
            assert_eq!(frame.cursor().row, live.min(3) - 1);
            assert_eq!(terminal.history_rows(), archive);
            assert_eq!(terminal.transcript_cursor(), Some(ambient));
            assert_eq!(
                terminal.locate_transcript_source(departing),
                (keep_history || transferred == 0).then_some(first)
            );
            if archive != 0 {
                assert_eq!(terminal.history_page(0, 1).unwrap().text, "A");
            }
            terminal.feed(b"\x1b[?47h").unwrap();
            let alternate = terminal.frame().unwrap();
            let markers: String = alternate
                .rows()
                .iter()
                .map(|row| row.cells[0].character)
                .collect();
            assert_eq!(markers, if transferred == 0 { "KLM" } else { "LMN" });
            assert_eq!(terminal.history_rows(), 0);
            terminal.feed(b"\x1b[?47l").unwrap();
            assert_eq!(
                terminal.feed(b"\x1b8\x1b[6n").unwrap(),
                format!("\x1b[{};6R", saved.min(3)).as_bytes()
            );
            terminal.resize(5, 8).unwrap();
            assert_eq!(
                terminal.feed(b"\x1b8\x1b[6n").unwrap(),
                format!("\x1b[{saved};7R").as_bytes()
            );
            assert_eq!(terminal.history_rows(), archive);
        }
    }
}

#[test]
fn raw_primary_physical_width_changes_keep_the_pending_wrap() {
    for (columns, reported, expected) in [(6, 6, "ABCDEF"), (10, 8, "ABCDEFGH")] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(b"\x1b[4;1HABCDEFGH").unwrap();
        terminal.resize(2, columns).unwrap();
        assert_eq!(
            terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
            format!("\x1b[2;{reported}R\x1bP1$u2;{reported};1;@;@;H;0;2;@;BBBB\x1b\\").as_bytes()
        );
        assert!(terminal.frame().unwrap().cursor().pending_wrap);
        terminal.feed(b"X").unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.rows()[1].cells[0].character, 'X');
        let mut text = Vec::new();
        terminal.write_retained_text(&mut text).unwrap();
        assert!(String::from_utf8(text)
            .unwrap()
            .ends_with(&format!("{expected}X")));
    }
}
