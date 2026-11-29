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
