use jterm_engine::{
    frame::CellFrame, history_reflow::HistoryAnchor, terminal::Terminal, Color, UnderlineStyle,
};

fn raw_row(frame: &CellFrame, row: usize) -> String {
    frame.rows()[row]
        .cells
        .iter()
        .map(|cell| cell.character)
        .collect()
}

#[test]
fn deccra_copies_overlaps_from_pre_command_cells_at_every_input_split() {
    let packet = b"\x1b[1;1;2;5;1;2;3;1$v";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal
            .feed(b"ABCDEFGH\x1b[2;1H12345678\x1b[3;1Habcdefgh\x1b[4;1H87654321")
            .unwrap();
        let before = terminal.frame().unwrap();
        assert!(before.cursor().pending_wrap);
        terminal.feed(&packet[..split]).unwrap();
        terminal.feed(&packet[split..]).unwrap();
        let copied = terminal.frame().unwrap();
        assert_eq!(raw_row(&copied, 0), "ABCDEFGH");
        assert_eq!(raw_row(&copied, 1), "12ABCDE8");
        assert_eq!(raw_row(&copied, 2), "ab12345h");
        assert_eq!(raw_row(&copied, 3), "87654321");
        assert_eq!(copied.cursor(), before.cursor());
        assert_eq!(before.delta_to(&copied).unwrap().rows.len(), 2);
        terminal.feed(b"\x1b[2;3;2;7;1;2;1;1$v").unwrap();
        assert_eq!(raw_row(&terminal.frame().unwrap(), 1), "ABCDEDE8");
    }
}

#[test]
fn deccra_preserves_text_metadata_and_repairs_source_and_target_wide_edges() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, _| true);
    terminal.feed("\x1b[1;31;44;4;58:2::1:2:3m\x1b[1\"q\x1b]8;;https://example.invalid\x07q\u{307}界\u{301}\x1b]8;;\x07\x1b[0\"q\x1b[0m\x1b[2;1Hab界XY\x1b[3;5H".as_bytes()).unwrap();
    let before = terminal.frame().unwrap();
    assert_eq!(before.cluster_text(0, 0), Some("q\u{307}"));
    let link = before.rows()[0].cells[0].hyperlink_id;
    terminal
        .feed(b"\x1b[1;1;1;3;1;2;4;1$v\x1b[1;3;1;3;1;3;2;1$v\x1b[1;1;1;3;1;3;7;1$v")
        .unwrap();
    let after = terminal.frame().unwrap();
    assert_eq!(after.cursor(), before.cursor());
    let clipped = after.rows()[1].cells[2];
    assert_eq!(clipped.character, ' ');
    assert!(clipped.is_written_space());
    assert!(!clipped.flags.wide() && !clipped.flags.wide_continuation());
    assert_eq!(after.cluster_text(1, 3), Some("q\u{307}"));
    assert_eq!(after.cluster_text(1, 4), Some("界\u{301}"));
    assert_eq!(
        terminal
            .primary_text_range(
                HistoryAnchor { row: 1, column: 3 },
                HistoryAnchor { row: 1, column: 6 }
            )
            .unwrap(),
        "q\u{307}界\u{301}"
    );
    assert_eq!(after.rows()[1].cells[3], before.rows()[0].cells[0]);
    assert_eq!(
        after.hyperlink_target(link),
        Some("https://example.invalid")
    );
    assert!(after.rows()[1].cells[4].flags.wide());
    assert!(after.rows()[1].cells[5].flags.wide_continuation());
    assert_eq!(after.underline_color(1, 3), Some(Color::Rgb(1, 2, 3)));
    assert_eq!(after.cluster_text(2, 6), Some("q\u{307}"));
    for (source_col, col) in [(2, 1), (1, 7)] {
        let source = before.rows()[0].cells[source_col];
        let cell = after.rows()[2].cells[col];
        assert_eq!(cell.character, ' ');
        assert!(!cell.flags.wide() && !cell.flags.wide_continuation());
        assert_eq!(
            (cell.foreground, cell.background),
            (source.foreground, source.background)
        );
        assert_eq!(cell.flags.bold(), before.rows()[0].cells[1].flags.bold());
        assert!(cell.is_written_space());
        assert_eq!(cell.flags.protected(), source.flags.protected());
        assert!(cell.hyperlink_id.is_none());
        assert!(after.cluster_text(2, col).is_none());
        assert_eq!(
            after.underline_color(2, col),
            before.underline_color(0, source_col)
        );
    }
}

#[test]
fn hosted_deccra_keeps_paint_on_both_outside_wide_partners() {
    let edits = b"\x1b[1;1;1;1;1;2;2;1$v\x1b[1;1;1;1;1;3;1;1$v\x1b[2;1;2;1;5$r\x1b[3;2;3;2;5$r";
    for split in 0..=edits.len() {
        let mut terminal = Terminal::new(4, 12).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal.enable_hyperlinks(|_, _| true);
        const STYLE: &str = "\x1b[0;1;4;21;31;45;58:2::11:22:33m";
        const LINK: &str = "\x1b]8;;https://example.test/wide\x07";
        const END_LINK: &str = "\x1b]8;;\x07";
        terminal
            .feed(
                format!(
                    "Q\x1b[1\"q\x1b[2;1H{STYLE}{LINK}界\u{301}{END_LINK}R\x1b[3;1H{STYLE}{LINK}界\u{301}{END_LINK}R\x1b[0\"q\x1b[m\x1b[2*x\x1b[3;2;3;2;24$r\x1b[0*x\x1b[4;10H",
                )
                .as_bytes(),
            )
            .unwrap();
        let held = terminal.frame().unwrap();
        terminal.feed(&edits[..split]).unwrap();
        terminal.feed(&edits[split..]).unwrap();
        let frame = terminal.frame().unwrap();

        assert_eq!(frame.cursor(), held.cursor());
        assert!(raw_row(&frame, 1).starts_with(" QR"));
        assert!(raw_row(&frame, 2).starts_with("Q R"));
        for (row, partner, replaced) in [(1, 0, 1), (2, 1, 0)] {
            let cell = frame.rows()[row].cells[partner];
            assert!(cell.is_written_space());
            assert!(!cell.flags.wide() && !cell.flags.wide_continuation());
            assert!(cell.flags.bold() && cell.flags.blink() && cell.flags.protected());
            assert_eq!(cell.flags.underline(), UnderlineStyle::Double);
            assert_eq!(
                (cell.foreground, cell.background),
                (Color::Red, Color::Magenta)
            );
            assert_eq!(
                frame.underline_color(row, partner),
                Some(Color::Rgb(11, 22, 33))
            );
            assert_eq!(frame.underline_color(row, replaced), None);
            assert!(cell.hyperlink_id.is_none());
            assert!(frame.cluster_text(row, 0).is_none());
            assert_eq!(held.cluster_text(row, 0), Some("界\u{301}"));
        }
    }
}

#[test]
fn deccra_clamps_pages_and_relative_coordinates_and_rejects_malformed_parameters() {
    let mut terminal = Terminal::new(5, 6).unwrap();
    terminal
        .feed(
            b"111111\x1b[2;1H222222\x1b[3;1H333333\x1b[4;1H444444\x1b[5;1H555555\x1b[2;4r\x1b[?6h",
        )
        .unwrap();
    let before = terminal.frame().unwrap();
    for invalid in [
        b"\x1b[?1;1;1;2;1;3;5;1$v".as_slice(),
        b"\x1b[1:1;1;2;1;3;5;1$v",
        b"\x1b[1;1;1;2;1;3;5;1;1$v",
        b"\x1b[1;1;1;2;1;3;5;1 $v",
        b"\x1b[2;1;1;2;1;3;5;1$v",
    ] {
        terminal.feed(invalid).unwrap();
        assert_eq!(terminal.frame().unwrap(), before);
    }
    terminal.feed(b"\x1b[1;1;1;2;99;3;5;99$v").unwrap();
    let after = terminal.frame().unwrap();
    assert_eq!(raw_row(&after, 0), "111111");
    assert_eq!(raw_row(&after, 3), "444422");
    assert_eq!(raw_row(&after, 4), "555555");
    assert_eq!(after.cursor(), before.cursor());
}

#[test]
fn deccra_preflights_the_combined_text_budget_before_any_row_changes() {
    let mut terminal = Terminal::new(4, 128).unwrap();
    terminal.enable_grapheme_clusters();
    let cluster = format!("q{}", "\u{307}".repeat(25));
    let rich_row = cluster.repeat(60);
    let content = format!("{}\x1b[2;1H{rich_row}\x1b[4;65H{rich_row}", "a".repeat(60));
    terminal.feed(content.as_bytes()).unwrap();
    let before = terminal.frame().unwrap();
    assert_eq!(before.cluster_text(1, 59), Some(cluster.as_str()));
    assert_eq!(before.cluster_text(3, 123), Some(cluster.as_str()));
    terminal.feed(b"\x1b[1;1;2;60;1;3;1;1$v").unwrap();
    assert_eq!(terminal.frame().unwrap(), before);
}

#[test]
fn hosted_deccra_materializes_tab_padding_at_the_destination_and_keeps_source_provenance() {
    let packet = b"\x1b[1;1;1;8;1;2;1;1$v\x1b[1;2;1;8;7$r\x1b[2;2;2;8;7$r\x1b[1;2;1;8#|\x1b[2;2;2;8#|\x1b[6n";
    let text_range = |terminal: &Terminal, row, start, end| {
        terminal.primary_text_range(
            HistoryAnchor { row, column: start },
            HistoryAnchor { row, column: end },
        )
    };
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(4, 12).unwrap();
        terminal.enable_primary_reflow();
        terminal.enable_device_answers();
        terminal.feed(b"A\t\x1b[3;2H").unwrap();
        let held = terminal.frame().unwrap();
        let mut replies = terminal.feed(&packet[..split]).unwrap();
        replies.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(replies, b"\x1b[0m\x1b[0;7m\x1b[3;2R", "split {split}");
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.cursor(), held.cursor());
        assert_eq!(frame.rows()[0].cells, held.rows()[0].cells);
        assert!(frame.rows()[0].cells[1..8]
            .iter()
            .all(|c| !c.is_written_space()));
        assert!(frame.rows()[1].cells[1..8]
            .iter()
            .all(|c| c.is_written_space()));
        assert_eq!(
            text_range(&terminal, 0, 1, 8).unwrap_err(),
            "terminal range has tab expansion"
        );
        assert_eq!(text_range(&terminal, 1, 1, 8).unwrap(), "       ");
        assert_eq!(text_range(&terminal, 1, 0, 8).unwrap(), "A       ");

        terminal.feed(b"\x1b[4;1H\r\nX\r\nY").unwrap();
        assert_eq!(terminal.history_rows(), 2);
        let history = terminal.history_page(0, 2).unwrap();
        assert_eq!(history.selection_text(1, 0, 1, 8).unwrap(), "A       ");
        assert_eq!(
            text_range(&terminal, 0, 1, 8).unwrap_err(),
            "terminal range has tab expansion"
        );
        assert_eq!(text_range(&terminal, 1, 0, 8).unwrap(), "A       ");
    }
}
