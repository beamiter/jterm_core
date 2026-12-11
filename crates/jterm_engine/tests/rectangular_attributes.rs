use jterm_engine::{history_reflow::HistoryAnchor, terminal::Terminal, Color, UnderlineStyle};

#[test]
fn stream_attributes_distinguish_drawn_spaces_and_unoccupied_cells_across_splits() {
    let packet = b"\x1b[1;2;3;4;1$r";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal
            .feed(b"AB \x1b[1;5HE\x1b[2;1Hab cd\x1b[3;1H123456\x1b[4;8HX")
            .unwrap();
        let before = terminal.frame().unwrap();
        terminal.feed(&packet[..split]).unwrap();
        terminal.feed(&packet[split..]).unwrap();
        let marked = terminal.frame().unwrap();
        assert_eq!(marked.cursor(), before.cursor());
        let bold = |row: usize, col: usize| marked.rows()[row].cells[col].flags.bold();
        assert!(!bold(0, 0));
        assert!(bold(0, 1) && bold(0, 2) && !bold(0, 3) && bold(0, 4));
        assert!((0..5).all(|col| bold(1, col)));
        assert!((0..4).all(|col| bold(2, col)));
        assert!(!bold(2, 4));

        terminal.feed(b"\x1b[2*x\x1b[1;2;3;4;7$t").unwrap();
        let inverted = terminal.frame().unwrap();
        assert!(inverted.rows()[0].cells[3].flags.inverse());
        assert!(!inverted.rows()[0].cells[4].flags.inverse());
        terminal.feed(b"\x1b[0*x\x1b[1;4;1;4;1$r").unwrap();
        let materialized = terminal.frame().unwrap();
        assert!(materialized.rows()[0].cells[3].flags.bold());
        assert_eq!(materialized.cursor(), before.cursor());
    }
}

#[test]
fn rectangle_attributes_preserve_metadata_and_the_current_pen() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_hyperlinks(|_, _| true);
    terminal.enable_underline_colors();
    terminal.feed("\x1b[1;3;31;44;4:3;58:5:42m\x1b[1\"q\x1b]8;;https://example.invalid\x07q\u{307}界\x1b]8;;\x07\x1b[0\"q\x1b[0;32m\x1b[2*x".as_bytes()).unwrap();
    let before = terminal.frame().unwrap();
    terminal
        .feed(b"\x1b[1;1;1;1;0$r\x1b[1;2;1;2;7;7$t")
        .unwrap();
    let after = terminal.frame().unwrap();
    let cell = after.rows()[0].cells[0];
    assert!(!cell.flags.bold());
    assert!(cell.flags.italic() && cell.flags.protected());
    assert_eq!(cell.flags.underline(), UnderlineStyle::None);
    assert_eq!(after.underline_color(0, 0), Some(Color::Indexed(42)));
    assert_eq!(after.cluster_text(0, 0), Some("q\u{307}"));
    assert_eq!(
        after.hyperlink_target(cell.hyperlink_id),
        Some("https://example.invalid")
    );
    assert_eq!(after.rows()[0].cells[1..3], before.rows()[0].cells[1..3]);
    assert_eq!(after.cursor(), before.cursor());
    terminal.feed(b"\x1b[2;1HP").unwrap();
    assert_eq!(
        terminal.frame().unwrap().rows()[1].cells[0].foreground,
        Color::Green
    );
}

#[test]
fn extent_is_preserved_on_soft_reset_and_cleared_on_ris() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[2*x\x1b[!pABCD\x1b[2;1HEFGH").unwrap();
    let before = terminal.frame().unwrap();
    for malformed in [
        b"\x1b[?1*x".as_slice(),
        b"\x1b[1:2*x",
        b"\x1b[1;2*x",
        b"\x1b[9*x",
        b"\x1b[?1;1;1;2;1$r",
        b"\x1b[1;1:2;1;2;1$r",
    ] {
        terminal.feed(malformed).unwrap();
    }
    assert_eq!(terminal.frame().unwrap(), before);
    terminal.feed(b"\x1b[1;2;2;3;1$r").unwrap();
    let rectangle = terminal.frame().unwrap();
    assert!(!rectangle.rows()[0].cells[3].flags.bold());
    assert!(!rectangle.rows()[1].cells[0].flags.bold());
    terminal
        .feed(b"\x1bcABCD\x1b[2;1HEFGH\x1b[1;2;2;3;1$r")
        .unwrap();
    let stream = terminal.frame().unwrap();
    assert!(stream.rows()[0].cells[3].flags.bold());
    assert!(stream.rows()[1].cells[0].flags.bold());
}

#[test]
fn hosted_dec_attribute_edits_keep_double_underline_across_every_split() {
    let cases = [
        (
            concat!(
                "\x1b[H\x1b[0;21;31;44mABCD\x1b[0m",
                "\x1b[1;1;1;1;4$r\x1b[1;2;1;2;24$r\x1b[1;3;1;3;4$t\x1b[1;4;1;4;0$r",
                "\x1b[1;1;1;1#|\x1b[1;2;1;2#|\x1b[1;3;1;3#|\x1b[1;4;1;4#|\x1b[6n",
            ),
            "\x1b[0;4;21;31;44m\x1b[0;21;31;44m\x1b[0;4;21;31;44m\x1b[0;21;31;44m\x1b[1;5R",
            4,
        ),
        (
            concat!(
                "\x1b[H\x1b[0;21;31;44m界\x1b[0m\x1b[2*x",
                "\x1b[1;1;1;2;4$r\x1b[1;2;1;2;24$r",
                "\x1b[1;1;1;1#|\x1b[1;2;1;2#|\x1b[1;1;1;2#|\x1b[6n",
            ),
            "\x1b[0;4;21;31;44m\x1b[0;21;31;44m\x1b[0;21;31;44m\x1b[1;3R",
            2,
        ),
        (
            concat!(
                "\x1b[H\x1b[0;1;4;5;7;21;31;44mA\x1b[0m\x1b[2*x",
                "\x1b[1;1;1;1;0$t\x1b[1;1;1;1#|\x1b[6n",
                "\x1b[1;1;1;1;4;0;4;0$t\x1b[1;1;1;1#|\x1b[6n",
                "\x1b[1;1;1;1;0$t\x1b[1;1;1;1#|\x1b[6n",
            ),
            "\x1b[0;21;31;44m\x1b[1;2R\x1b[0;21;31;44m\x1b[1;2R\x1b[0;1;4;5;7;21;31;44m\x1b[1;2R",
            1,
        ),
    ];
    for (case, (packet, expected, cursor_column)) in cases.into_iter().enumerate() {
        let packet = packet.as_bytes();
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(10, 40).unwrap();
            terminal.enable_device_answers();
            let mut replies = terminal.feed(&packet[..split]).unwrap();
            replies.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(replies, expected.as_bytes(), "case {case}, split {split}");
            let frame = terminal.frame().unwrap();
            assert_eq!((frame.cursor().row, frame.cursor().col), (0, cursor_column));
            assert!(frame.rows()[0].cells[..cursor_column]
                .iter()
                .all(|cell| cell.flags.underline() == UnderlineStyle::Double));
        }
    }
}

#[test]
fn hosted_dec_underline_edits_keep_wide_text_paint_and_side_state() {
    let mut terminal = Terminal::new(4, 12).unwrap();
    terminal.enable_device_answers();
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, _| true);
    terminal.enable_grapheme_clusters();
    terminal.enable_primary_reflow();
    terminal
        .feed(
            concat!(
                "\x1b[0;21;31;44;58:2::13:21:34m\x1b[1\"q",
                "\x1b]8;;https://example.invalid\x07界\u{301}\x1b]8;;\x07\x1b[0\"q",
                "\x1b[0;32;58:5:59m\x1b[3;3H\x1b[2*x",
            )
            .as_bytes(),
        )
        .unwrap();
    let before = terminal.frame().unwrap();
    let live_pen = concat!("\x1bP1$r0;32;58;5;59m\x1b\\", "\x1b[3;3R").as_bytes();
    let status = concat!("\x1bP$qm\x1b\\", "\x1b[6n").as_bytes();
    assert_eq!(terminal.feed(status).unwrap(), live_pen);
    for invalid in [
        b"\x1b[?1;1;1;2;4$r".as_slice(),
        b"\x1b[1;1;1;2;4:1$r",
        b"\x1b[1;1;1;2;4 $t",
    ] {
        assert!(terminal.feed(invalid).unwrap().is_empty());
        assert_eq!(terminal.frame().unwrap(), before);
    }
    let changed = terminal
        .feed(b"\x1b[1;1;1;2;4$r\x1b[1;2;1;2;24$r\x1b[1;1;1;1#|\x1b[1;2;1;2#|")
        .unwrap();
    assert_eq!(
        changed,
        b"\x1b[0;4;21;31;44;58:2::13:21:34m\x1b[0;21;31;44;58:2::13:21:34m"
    );
    let after = terminal.frame().unwrap();
    assert_eq!(after.cursor(), before.cursor());
    assert_eq!(before.cluster_text(0, 0), Some("界\u{301}"));
    assert_eq!(after.cluster_text(0, 0), before.cluster_text(0, 0));
    assert!(after.rows()[0].cells[0].flags.wide());
    assert!(after.rows()[0].cells[1].flags.wide_continuation());
    for column in 0..2 {
        let before_cell = before.rows()[0].cells[column];
        let after_cell = after.rows()[0].cells[column];
        assert!(after_cell.flags.protected());
        assert_eq!(after_cell.character, before_cell.character);
        assert_eq!(
            (after_cell.foreground, after_cell.background),
            (Color::Red, Color::Blue)
        );
        assert_eq!(after_cell.hyperlink_id, before_cell.hyperlink_id);
        assert_eq!(
            after.hyperlink_target(after_cell.hyperlink_id),
            Some("https://example.invalid")
        );
        assert_eq!(
            after.underline_color(0, column),
            Some(Color::Rgb(13, 21, 34))
        );
        assert_eq!(after_cell.flags.underline(), UnderlineStyle::Double);
    }
    assert_eq!(terminal.feed(status).unwrap(), live_pen);

    let mut expected = after.rows()[0].cells[..2].to_vec();
    for cell in &mut expected {
        cell.flags.set_protected(false);
    }
    assert_ne!(expected[0].flags, expected[1].flags);
    terminal.feed(b"\x1b[4;1H\r\nX").unwrap();
    assert_eq!(terminal.history_rows(), 1);
    for width in [12, 13] {
        terminal.resize(4, width).unwrap();
        let history = terminal.history_page(0, 1).unwrap();
        let row = history.row(0).unwrap();
        assert_eq!(&row.cells[..2], expected);
        assert_eq!(history.cluster_text(0, 0), Some("界\u{301}"));
        assert_eq!(history.selection_text(0, 0, 0, 2).unwrap(), "界\u{301}");
        for (column, cell) in row.cells[..2].iter().enumerate() {
            assert_eq!(
                history.underline_color(0, column),
                Some(Color::Rgb(13, 21, 34))
            );
            assert_eq!(
                history.hyperlink_target(cell.hyperlink_id),
                Some("https://example.invalid")
            );
        }
    }
}

#[test]
fn hosted_xtreportsgr_reads_the_intact_wide_tail_and_honors_explicit_tail_resets() {
    const SETUP: &str = concat!(
        "\x1b[2*x\x1b[0;1;4;21;38:2::11:22:33;48:5:240;58:2::17:93:141m",
        "界\u{301}A\x1b[0m\x1b[3;2H",
    );
    const BOTH: &str = "\x1b[0;1;4;21;38:2::11:22:33;48:5:240;58:2::17:93:141m";
    const TAIL_RESET: &str = "\x1b[0;21;38:2::11:22:33;48:5:240;58:2::17:93:141m";
    let packets = [
        (
            b"\x1b[1;2;1;2#|\x1b[1;1;1;3#|\x1b[1;1;1;4#|\x1b[6n".as_slice(),
            false,
            [BOTH, BOTH, "\x1b[0m", "\x1b[3;2R"].concat(),
        ),
        (
            b"\x1b[1;2;1;2;0$r\x1b[1;2;1;2#|\x1b[1;1;1;2#|\x1b[1;1;1;1#|\x1b[6n".as_slice(),
            true,
            [TAIL_RESET, TAIL_RESET, BOTH, "\x1b[3;2R"].concat(),
        ),
    ];
    for (packet, edit, expected) in packets {
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.enable_device_answers();
            terminal.enable_grapheme_clusters();
            terminal.enable_underline_colors();
            terminal.feed(SETUP.as_bytes()).unwrap();
            let held = terminal.frame().unwrap();
            let mut replies = terminal.feed(&packet[..split]).unwrap();
            replies.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(replies, expected.as_bytes(), "edit {edit}, split {split}");
            let current = terminal.frame().unwrap();
            assert_eq!(current.cursor(), held.cursor());
            assert_eq!(current.cluster_text(0, 0), Some("界\u{301}"));
            assert_eq!(current.rows()[0].cells[0], held.rows()[0].cells[0]);
            assert_eq!(current.underline_color(0, 1), Some(Color::Rgb(17, 93, 141)));
            if edit {
                assert_eq!(
                    current.rows()[0].cells[1].flags.underline(),
                    UnderlineStyle::Double
                );
            } else {
                assert_eq!(current, held);
            }
        }
    }
}

#[test]
fn hosted_rectangular_conceal_composes_in_order_and_keeps_text_across_every_split() {
    let packet = concat!(
        "\x1b[1;1;1;1;8;28;8$r\x1b[1;2;1;2;8;8$t\x1b[1;3;1;3;8;28$r\x1b[1;4;1;4;8;28;8;8$t",
        "\x1b[1;1;1;1#|\x1b[1;2;1;2#|\x1b[1;3;1;3#|\x1b[1;4;1;4#|\x1bP$qm\x1b\\\x1b[6n",
    )
    .as_bytes();
    let reply = concat!(
        "\x1b[0;1;8;31;45m\x1b[0;1;31;45m\x1b[0;1;31;45m\x1b[0;1;8;31;45m",
        "\x1bP1$r0;32;46m\x1b\\\x1b[1;5R",
    );
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(3, 8).unwrap();
        terminal.enable_device_answers();
        terminal.feed(b"\x1b[0;1;31;45mABCD\x1b[0;32;46m").unwrap();
        let held = terminal.frame().unwrap();
        let mut replies = terminal.feed(&packet[..split]).unwrap();
        replies.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(replies, reply.as_bytes(), "split {split}");
        let painted = terminal.frame().unwrap();
        assert_eq!(painted.cursor(), held.cursor());
        for (column, concealed) in [true, false, false, true].into_iter().enumerate() {
            let mut expected = held.rows()[0].cells[column];
            expected.flags.set_concealed(concealed);
            assert_eq!(painted.rows()[0].cells[column], expected);
        }
        assert_eq!(
            terminal
                .primary_text_range(
                    HistoryAnchor { row: 0, column: 0 },
                    HistoryAnchor { row: 0, column: 4 }
                )
                .unwrap(),
            "ABCD"
        );
        terminal.feed(b"\x1b[3;1H\r\nnext").unwrap();
        let history = terminal.history_page(0, 1).unwrap();
        assert_eq!(history.selection_text(0, 0, 0, 4).unwrap(), "ABCD");
        assert_eq!(
            &history.row(0).unwrap().cells[..4],
            &painted.rows()[0].cells[..4]
        );
    }
}

#[test]
fn hosted_rectangular_conceal_preserves_protected_wide_geometry_and_explicit_tail_paint() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, _| true);
    let setup = concat!(
        "\x1b[1;4;31;45;58:2::12:34:56m\x1b[1\"qL",
        "\x1b]8;;https://example.invalid/pair\x07界\u{301}\x1b]8;;\x07R\x1b[0\"q\x1b[0;32m",
    );
    terminal.feed(setup.as_bytes()).unwrap();
    let held = terminal.frame().unwrap();
    let result = terminal
        .feed(b"\x1b[1;3;1;3;8$r\x1b[1;3;1;3;1;2;3;1$v\x1b[1;3;1;3${")
        .unwrap();
    assert!(result.is_empty());
    let concealed = terminal.frame().unwrap();
    let lead = concealed.rows()[0].cells[1];
    let tail = concealed.rows()[0].cells[2];
    let copied = concealed.rows()[1].cells[2];
    assert!(lead.flags.wide() && lead.flags.protected() && !lead.flags.concealed());
    assert!(tail.flags.wide_continuation() && tail.flags.protected() && tail.flags.concealed());
    assert!(copied.is_written_space() && copied.flags.protected() && copied.flags.concealed());
    assert_eq!(
        (copied.foreground, copied.background),
        (Color::Red, Color::Magenta)
    );
    assert!(copied.hyperlink_id.is_none());
    assert_eq!(
        concealed.underline_color(1, 2),
        Some(Color::Rgb(12, 34, 56))
    );
    assert_eq!(
        concealed.hyperlink_target(lead.hyperlink_id),
        Some("https://example.invalid/pair")
    );
    assert_eq!(concealed.cluster_text(0, 1), Some("界\u{301}"));
    assert_eq!(concealed.cursor(), held.cursor());
    terminal.feed(b"\x1b[1;3;1;3;28$r").unwrap();
    let revealed = terminal.frame().unwrap();
    assert_eq!(revealed.rows()[0].cells[1], lead);
    assert!(!revealed.rows()[0].cells[2].flags.concealed());
    assert_eq!(revealed.cluster_text(0, 1), held.cluster_text(0, 1));
    assert_eq!(revealed.cursor(), held.cursor());
}
