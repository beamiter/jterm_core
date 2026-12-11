use jterm_engine::{frame::CellFrame, terminal::Terminal, Color};

const MARKERS: [&str; 4] = ["AAAA1111", "BBBB2222", "CCCC3333", "DDDD4444"];
fn row(frame: &CellFrame, index: usize) -> String {
    frame.rows()[index]
        .cells
        .iter()
        .map(|cell| cell.character)
        .collect()
}
fn seed(cursor: usize) -> String {
    let mut packet = String::from("\x1b[?1049h");
    for (index, marker) in MARKERS.iter().enumerate() {
        packet.push_str(&format!("\x1b[{};1H{marker}", index + 1));
    }
    packet.push_str(&format!("\x1b[{cursor};2H"));
    packet
}
#[test]
fn simultaneous_alternate_shrink_keeps_exact_rows_in_both_resize_routes() {
    for reflow in [false, true] {
        for fragmented in [false, true] {
            for (cursor, first_source, next_cursor) in [(1, 0, 1), (2, 0, 2), (3, 1, 2), (4, 2, 2)]
            {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.track_transcript_rows();
                if reflow {
                    terminal.enable_primary_reflow();
                }
                if fragmented {
                    terminal.observe_command_blocks();
                }
                let packet = seed(cursor);
                if fragmented {
                    for byte in packet.bytes() {
                        terminal.feed(&[byte]).unwrap();
                    }
                } else {
                    terminal.feed(packet.as_bytes()).unwrap();
                }
                terminal.resize(2, 6).unwrap();
                let frame = terminal.frame().unwrap();
                assert_eq!(row(&frame, 0), &MARKERS[first_source][..6]);
                assert_eq!(row(&frame, 1), &MARKERS[first_source + 1][..6]);
                assert_eq!(
                    terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                    format!(
                        "\x1b[{next_cursor};2R\x1bP1$u{next_cursor};2;1;@;@;@;0;2;@;BBBB\x1b\\"
                    )
                    .as_bytes()
                );
                terminal.feed(b"\x1b[?1049l").unwrap();
                assert_eq!(terminal.history_rows(), 0);
            }
        }
    }
}
#[test]
fn simultaneous_shrink_keeps_and_clips_the_physical_alternate_latch() {
    for reflow in [false, true] {
        for source in [1, 4] {
            for graphic in ["ABCDEFGH", "ABCDEF界"] {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.enable_grapheme_clusters();
                if reflow {
                    terminal.enable_primary_reflow();
                }
                terminal
                    .feed(format!("{}\x1b[{source};1H{graphic}", seed(source)).as_bytes())
                    .unwrap();
                terminal.resize(2, 6).unwrap();
                let next_row = if source == 1 { 1 } else { 2 };
                assert_eq!(
                    terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                    format!("\x1b[{next_row};6R\x1bP1$u{next_row};6;1;@;@;H;0;2;@;BBBB\x1b\\")
                        .as_bytes()
                );
                terminal.feed(b"X").unwrap();
                assert_eq!(terminal.frame().unwrap().rows()[1].cells[0].character, 'X');
                assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;2R");
            }
        }
    }
}
#[test]
fn active_alternate_saved_cursor_is_only_physically_clipped() {
    for reflow in [false, true] {
        for saved in [1, 2, 3, 4] {
            let mut terminal = Terminal::new(4, 8).unwrap();
            if reflow {
                terminal.enable_primary_reflow();
            }
            terminal
                .feed(format!("{}\x1b[{saved};8H\x1b7\x1b[4;2H", seed(4)).as_bytes())
                .unwrap();
            terminal.resize(2, 6).unwrap();
            terminal.feed(b"\x1b8").unwrap();
            assert_eq!(
                terminal.feed(b"\x1b[6n").unwrap(),
                format!("\x1b[{};6R", saved.min(2)).as_bytes()
            );
        }
    }
}
#[test]
fn hidden_primary_document_and_retained_alternate_annotations_stay_independent() {
    for (primary, expected) in [
        ("abcdefghijkl", "abcdefghijkl"),
        ("\x1b[1;1HPRIMARY1\x1b[2;1HPRIMARY2", "PRIMARY1\nPRIMARY2"),
    ] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.enable_primary_reflow();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal.feed(primary.as_bytes()).unwrap();
        terminal
            .feed(format!("{}\x1b[3;6H\x1b[4;58:5:42me\u{301}\x1b[4;2H", seed(4)).as_bytes())
            .unwrap();
        let before = terminal.frame().unwrap();
        terminal.resize(2, 6).unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.cluster_text(0, 5), before.cluster_text(2, 5));
        assert_eq!(frame.underline_color(0, 5), Some(Color::Indexed(42)));
        terminal.feed(b"\x1b[?1049l").unwrap();
        let mut copied = Vec::new();
        terminal.write_retained_text(&mut copied).unwrap();
        assert_eq!(String::from_utf8(copied).unwrap(), expected);
    }
}

#[test]
fn hidden_physical_primary_follows_live_alternate_gravity() {
    for mode in [47, 1047, 1049] {
        for (saved_row, active_row, first_source) in [(1, 4, 2), (4, 1, 0)] {
            for columns in [8, 6] {
                let mut terminal = Terminal::new(4, 8).unwrap();
                for (index, marker) in MARKERS.iter().enumerate() {
                    terminal
                        .feed(format!("\x1b[{};1H{marker}", index + 1).as_bytes())
                        .unwrap();
                }
                terminal
                    .feed(
                        format!("\x1b[{saved_row};8H\x1b7\x1b[?{mode}h\x1b[{active_row};3HZ")
                            .as_bytes(),
                    )
                    .unwrap();
                terminal.resize(2, columns).unwrap();
                let active_row = active_row.min(2);
                let saved_row = saved_row.min(2);
                let exit_reply = terminal
                    .feed(format!("\x1b[?{mode}l\x1b[6n\x1b8\x1b[6n").as_bytes())
                    .unwrap();
                let (restored_row, restored_col) = if mode == 1049 {
                    (saved_row, columns)
                } else {
                    (active_row, 4)
                };
                assert_eq!(
                    exit_reply,
                    format!("\x1b[{restored_row};{restored_col}R\x1b[{saved_row};{columns}R")
                        .as_bytes()
                );
                let frame = terminal.frame().unwrap();
                assert_eq!(row(&frame, 0), MARKERS[first_source][..columns]);
                assert_eq!(row(&frame, 1), MARKERS[first_source + 1][..columns]);
                assert_eq!(terminal.history_extent(), 0..0);
            }
        }
    }
}

#[test]
fn hidden_document_height_shrink_preserves_primary_rows_and_saved_prompt() {
    use jterm_engine::history_reflow::HistoryAnchor;

    for reflow in [false, true] {
        let prepare = || {
            let mut terminal = Terminal::new(5, 12).unwrap();
            terminal.enable_history_preserving_resize();
            if reflow {
                terminal.enable_primary_reflow();
            }
            terminal.track_transcript_rows();
            terminal.enable_grapheme_clusters();
            terminal.enable_underline_colors();
            terminal
                .feed(
                    "old\r\n\x1b[4;58:5:42me\u{301}\x1b[0m\r\ntwo\r\nthree\r\nfour\r\nprompt\x1b7"
                        .as_bytes(),
                )
                .unwrap();
            terminal
        };
        let mut visible = prepare();
        let mut hidden = prepare();
        let first_archived = HistoryAnchor { row: 1, column: 0 };
        let prompt = hidden.transcript_cursor().unwrap();
        let styled_row = hidden.transcript_source_at(first_archived).unwrap();

        hidden.feed(b"\x1b[?1049h\x1b[1;1HALT").unwrap();
        hidden.resize(3, 12).unwrap();
        assert_eq!(hidden.history_extent(), 3..3);
        assert!(hidden.locate_transcript_source(styled_row).is_none());
        assert!(hidden.visible_text().starts_with("ALT"));

        hidden.feed(b"\x1b[?1049l").unwrap();
        visible.resize(3, 12).unwrap();
        assert_eq!(hidden.history_extent(), visible.history_extent());
        assert_eq!(
            hidden.frame().unwrap().rows(),
            visible.frame().unwrap().rows()
        );
        assert_eq!(hidden.feed(b"\x1b[6n").unwrap(), b"\x1b[3;7R");
        assert_eq!(hidden.transcript_cursor(), Some(prompt));
        assert_eq!(
            hidden.locate_transcript_source(styled_row),
            Some(first_archived)
        );
        let archive = hidden.history_page(0, 3).unwrap();
        assert_eq!(archive.text, "old\ne\u{301}\ntwo");
        assert_eq!(archive.underline_color(1, 0), Some(Color::Indexed(42)));
    }
}
