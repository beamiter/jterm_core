use jterm_engine::{frame::CellFrame, terminal::Terminal};

const MARKERS: [&str; 4] = ["AAAA1111", "BBBB2222", "CCCC3333", "DDDD4444"];
fn row(frame: &CellFrame, index: usize) -> String {
    frame.rows()[index]
        .cells
        .iter()
        .map(|cell| cell.character)
        .collect()
}
fn setup(filled: usize, cursor: usize) -> String {
    let mut packet = String::from("\x1b[?1049h");
    for (index, marker) in MARKERS.iter().take(filled).enumerate() {
        packet.push_str(&format!("\x1b[{};1H{marker}", index + 1));
    }
    packet.push_str(&format!("\x1b[{cursor};2H"));
    packet
}

#[test]
fn alternate_height_shrink_moves_only_rows_needed_to_keep_the_cursor_visible() {
    // Exact xterm398 row-selection receipts, independent of lower-row content.
    for (cursor, first_source, next_cursor) in [(1, 0, 1), (2, 0, 2), (3, 1, 2), (4, 2, 2)] {
        for filled in [2, 3, 4] {
            for fragmented in [false, true] {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.enable_primary_reflow();
                terminal.track_transcript_rows();
                if fragmented {
                    terminal.observe_command_blocks();
                }
                let packet = setup(filled, cursor);
                if fragmented {
                    for byte in packet.bytes() {
                        terminal.feed(&[byte]).unwrap();
                    }
                } else {
                    terminal.feed(packet.as_bytes()).unwrap();
                }
                let before = terminal.frame().unwrap();
                terminal.resize(2, 8).unwrap();
                let after = terminal.frame().unwrap();
                for index in 0..2 {
                    let source = first_source + index;
                    assert_eq!(
                        row(&after, index),
                        if source < filled {
                            MARKERS[source]
                        } else {
                            "        "
                        }
                    );
                    assert_eq!(after.rows()[index].cells, before.rows()[source].cells);
                }
                assert_eq!(
                    terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                    format!(
                        "\x1b[{next_cursor};2R\x1bP1$u{next_cursor};2;1;@;@;@;0;2;@;BBBB\x1b\\"
                    )
                    .as_bytes()
                );
                // Core deliberately keeps alternate rows out of primary history,
                // unlike xterm's observed resize spill into its saved lines.
                terminal.feed(b"\x1b[?1049l").unwrap();
                assert_eq!(terminal.history_rows(), 0);
                assert!(terminal.history_page(0, 1).unwrap().text.is_empty());
            }
        }
    }
}

#[test]
fn alternate_gravity_clips_saved_cursor_coordinates_without_translating_them() {
    for saved in [1, 2, 3, 4] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(setup(4, saved).as_bytes()).unwrap();
        terminal.feed(b"\x1b7\x1b[4;2H").unwrap();
        terminal.resize(2, 8).unwrap();
        terminal.feed(b"\x1b8").unwrap();
        assert_eq!(
            terminal.feed(b"\x1b[6n").unwrap(),
            format!("\x1b[{};2R", saved.min(2)).as_bytes()
        );
        let frame = terminal.frame().unwrap();
        assert_eq!(row(&frame, 0), MARKERS[2]);
        assert_eq!(row(&frame, 1), MARKERS[3]);
    }
}

#[test]
fn alternate_gravity_retains_pending_wide_and_narrow_rows_without_archiving() {
    for graphic in ["ABCDEFGH", "ABCDEF界"] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.enable_grapheme_clusters();
        terminal
            .feed(format!("\x1b[?1049h\x1b[4;1H{graphic}").as_bytes())
            .unwrap();
        let before = terminal.frame().unwrap();
        terminal.resize(2, 8).unwrap();
        let after = terminal.frame().unwrap();
        assert!(after.cursor().pending_wrap);
        assert_eq!(after.rows()[1].cells, before.rows()[3].cells);
        assert_eq!(
            terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
            b"\x1b[2;8R\x1bP1$u2;8;1;@;@;H;0;2;@;BBBB\x1b\\"
        );
        terminal.feed(b"X").unwrap();
        assert_eq!(terminal.frame().unwrap().rows()[1].cells[0].character, 'X');
        terminal.feed(b"\x1b[?1049l").unwrap();
        assert_eq!(terminal.history_rows(), 0);
    }
}

#[test]
fn discarded_top_rows_do_not_strip_retained_cluster_or_underline_annotations() {
    use jterm_engine::Color;
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal
        .feed("\x1b[?1049h\x1b[4;1H\x1b[4;58:5:42me\u{301}".as_bytes())
        .unwrap();
    let before = terminal.frame().unwrap();
    terminal.resize(2, 8).unwrap();
    let after = terminal.frame().unwrap();
    assert_eq!(after.cluster_text(1, 0), before.cluster_text(3, 0));
    assert_eq!(after.underline_color(1, 0), Some(Color::Indexed(42)));
    assert_eq!(after.rows()[1].cells, before.rows()[3].cells);
}
