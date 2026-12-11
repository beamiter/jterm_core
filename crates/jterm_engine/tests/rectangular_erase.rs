use jterm_engine::{
    frame::CellFrame, history_reflow::HistoryAnchor, terminal::Terminal, Color, UnderlineStyle,
};

fn row_text(frame: &CellFrame, row: usize) -> String {
    frame.rows()[row]
        .cells
        .iter()
        .map(|cell| cell.character)
        .collect()
}

#[test]
fn decera_is_partition_independent_and_preserves_cursor_and_line_wrapping() {
    let rectangle = b"\x1b[1;2;2;4$z";
    for split in 0..=rectangle.len() {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal
            .feed(b"\x1b[31;44;1mABCDEFGHi\x1b[2;1Habcdefgh\x1b[4;8HX")
            .unwrap();
        let before = terminal.frame().unwrap();
        assert!(before.rows()[0].wrapped && before.cursor().pending_wrap);
        terminal.feed(&rectangle[..split]).unwrap();
        terminal.feed(&rectangle[split..]).unwrap();
        let after = terminal.frame().unwrap();
        assert_eq!(row_text(&after, 0), "A   EFGH");
        assert_eq!(row_text(&after, 1), "a   efgh");
        assert_eq!(after.cursor(), before.cursor());
        assert!(after.rows()[0].wrapped);
        assert_eq!(after.rows()[0].cells[1].foreground, Color::Red);
        assert_eq!(after.rows()[0].cells[1].background, Color::Blue);
        assert!(after.rows()[0].cells[1].flags.bold());
        assert_eq!(before.delta_to(&after).unwrap().rows.len(), 2);
    }
}

#[test]
fn hosted_decera_keeps_clipped_wide_rendition_and_erases_its_content_at_every_split() {
    for (column, expected) in [
        (2, b"\x1b[0;4;36;42m\x1b[0;1;7;31;45m\x1b[1;5R".as_slice()),
        (3, b"\x1b[0;1;7;31;45m\x1b[0;4;36;42m\x1b[1;5R"),
    ] {
        let packet = format!(
            "\x1b[0;4;36;42m\x1b[1;{column};1;{column}$z\x1b[1;2;1;2#|\x1b[1;3;1;3#|\x1b[6n"
        );
        let packet = packet.as_bytes();
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(10, 40).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.enable_primary_reflow();
            terminal.enable_hyperlinks(|_, _| true);
            terminal
                .feed(
                    "\x1b[1;31;45;7mL\x1b]8;;https://example.invalid\x07界́\x1b]8;;\x07R".as_bytes(),
                )
                .unwrap();
            let before = terminal.frame().unwrap();
            assert!(before.cluster_text(0, 1).is_some());
            let mut replies = terminal.feed(&packet[..split]).unwrap();
            replies.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(replies, expected, "column {column}, split {split}");

            let after = terminal.frame().unwrap();
            assert_eq!(&row_text(&after, 0)[..4], "L  R");
            assert!(after.cluster_text(0, 1).is_none());
            for cell in &after.rows()[0].cells[1..3] {
                assert!(!cell.flags.wide() && !cell.flags.wide_continuation());
                assert!(cell.hyperlink_id.is_none());
            }
            assert_eq!(after.rows()[0].cells[0], before.rows()[0].cells[0]);
            assert_eq!(after.rows()[0].cells[3], before.rows()[0].cells[3]);
            assert_eq!(after.cursor(), before.cursor());
            assert!(before.cluster_text(0, 1).is_some());
        }
    }
}

#[test]
fn hosted_decera_retains_old_colors_only_when_the_live_pen_has_no_explicit_color() {
    for (pen, foreground, background, reply) in [
        (
            b"\x1b[0;4m".as_slice(),
            Color::Red,
            Color::Magenta,
            b"\x1b[0;4;31;45m".as_slice(),
        ),
        (
            b"\x1b[0;4;33m",
            Color::Yellow,
            Color::Default,
            b"\x1b[0;4;33m",
        ),
        (
            b"\x1b[0;4;46m",
            Color::Default,
            Color::Cyan,
            b"\x1b[0;4;46m",
        ),
    ] {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal.feed(b"\x1b[1;31;45;7mA").unwrap();
        terminal.feed(pen).unwrap();
        assert_eq!(
            terminal.feed(b"\x1b[1;1;1;1$z\x1b[1;1;1;1#|").unwrap(),
            reply
        );
        let blank = terminal.frame().unwrap().rows()[0].cells[0];
        assert_eq!(blank.character, ' ');
        assert_eq!(
            (blank.foreground, blank.background),
            (foreground, background)
        );
        assert!(!blank.flags.bold() && !blank.flags.inverse());
        assert_eq!(blank.flags.underline(), UnderlineStyle::Single);
    }
}

#[test]
fn hosted_decera_pins_the_wide_tail_anchor_until_the_next_margin_wrap() {
    let initial = "\x1b[?69h\x1b[4;12s\x1b[3;7r\x1b[?6h\x1b[2;1H\x1b[1;31;45;7mabcdefg界";
    let packet = b"\x1b[0;4;36;42m\x1b[2;9;2;9$z\x1b[6n\x1b[2;8;2;8#|\x1b[2;9;2;9#|Y\x1b[6n";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(10, 40).unwrap();
        terminal.enable_primary_reflow();
        terminal.feed(initial.as_bytes()).unwrap();
        assert!(terminal.frame().unwrap().cursor().pending_wrap);
        let mut replies = terminal.feed(&packet[..split]).unwrap();
        replies.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(
            replies, b"\x1b[2;9R\x1b[0;1;7;31;45m\x1b[0;4;36;42m\x1b[3;2R",
            "split {split}"
        );
        let frame = terminal.frame().unwrap();
        assert_eq!(&row_text(&frame, 3)[3..12], "abcdefg  ");
        assert_eq!(frame.rows()[4].cells[3].character, 'Y');
        assert!(!frame.cursor().pending_wrap);
    }
}

#[test]
fn decsera_preserves_rendition_and_protected_cells_and_repairs_wide_edges() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, _| true);
    terminal.feed(b"\x1b[31;44;1;4;58:2::1:2:3m\x1b]8;;https://example.invalid\x07A\x1b[1\"qB\x1b[0\"qC\x1b]8;;\x07").unwrap();
    terminal.feed("\x1b[2;1HA界B".as_bytes()).unwrap();
    let before = terminal.frame().unwrap();
    terminal.feed(b"\x1b[1;1;1;3${\x1b[2;3;2;3${").unwrap();
    let after = terminal.frame().unwrap();
    assert_eq!(row_text(&after, 0), " B      ");
    assert_eq!(row_text(&after, 1), "A  B    ");
    assert_eq!(before.cursor(), after.cursor());
    for col in [0, 2] {
        let cell = after.rows()[0].cells[col];
        assert_eq!(cell.foreground, before.rows()[0].cells[col].foreground);
        assert_eq!(cell.background, before.rows()[0].cells[col].background);
        assert!(cell.flags.bold() && cell.is_written_space());
        assert_eq!(cell.flags.underline(), UnderlineStyle::Single);
        assert!(cell.hyperlink_id.is_none());
        assert_eq!(after.underline_color(0, col), Some(Color::Rgb(1, 2, 3)));
    }
    assert_eq!(before.rows()[0].cells[1], after.rows()[0].cells[1]);
    assert!(after
        .hyperlink_target(after.rows()[0].cells[1].hyperlink_id)
        .is_some());
    assert!(!after.rows()[1].cells[1].flags.wide());
    assert!(!after.rows()[1].cells[2].flags.wide_continuation());
    for col in [1, 2] {
        let cell = after.rows()[1].cells[col];
        assert!(cell.flags.bold());
        assert_eq!(cell.flags.underline(), UnderlineStyle::Single);
        assert_eq!(after.underline_color(1, col), Some(Color::Rgb(1, 2, 3)));
    }
}

#[test]
fn hosted_decsera_preserves_each_wide_half_rendition_after_selective_erase() {
    for (setup, action, expected) in [
        (
            "\x1b[1;4;7;31;45m",
            "\x1b[1;2;1;2${",
            b"\x1b[0;1;4;7;31;45m\x1b[0;1;4;7;31;45m".as_slice(),
        ),
        (
            "\x1b[1;4;7;31;45m",
            "\x1b[1;3;1;3${",
            b"\x1b[0;1;4;7;31;45m\x1b[0;1;4;7;31;45m",
        ),
        (
            "\x1b[1;4;7;31;45m",
            "\x1b[1;3;1;3;24$r\x1b[1;2;1;3${",
            b"\x1b[0;1;4;7;31;45m\x1b[0;1;7;31;45m",
        ),
        (
            "\x1b[1;4;7;31;45m",
            "\x1b[1;3;1;3;0$r\x1b[1;3;1;3${",
            b"\x1b[0;1;4;7;31;45m\x1b[0;31;45m",
        ),
        (
            "\x1b[1;4;7;31;45m",
            "\x1b[1;2;1;2;24$r\x1b[1;2;1;2${",
            b"\x1b[0;1;7;31;45m\x1b[0;1;4;7;31;45m",
        ),
        (
            "\x1b[31;45m",
            "\x1b[1;2;1;2;1;7$r\x1b[1;3;1;3;4;5$r\x1b[1;3;1;3${",
            b"\x1b[0;1;7;31;45m\x1b[0;4;5;31;45m",
        ),
    ] {
        let packet = format!("{action}\x1b[1;2;1;2#|\x1b[1;3;1;3#|\x1b[6n");
        let expected = [expected, b"\x1b[1;5R"].concat();
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(2, 8).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.enable_hyperlinks(|_, _| true);
            let initial = format!("{setup}L\x1b]8;;https://example.invalid/old\x07界\u{301}\x1b]8;;\x07R\x1b[0;3;36;42m");
            terminal.feed(initial.as_bytes()).unwrap();
            let before = terminal.frame().unwrap();
            let mut reply = terminal.feed(&packet.as_bytes()[..split]).unwrap();
            reply.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
            assert_eq!(reply, expected, "action {action:?}, split {split}");
            let after = terminal.frame().unwrap();
            assert_eq!(row_text(&after, 0), "L  R    ");
            assert_eq!(after.cursor(), before.cursor());
            assert_eq!(after.cluster_text(0, 1), None);
            assert!(after.rows()[0].cells[1..3].iter().all(|cell| {
                cell.hyperlink_id.is_none()
                    && cell.is_written_space()
                    && !cell.flags.wide_continuation()
            }));
            assert_eq!(
                terminal.feed(b"\x1bP$qm\x1b\\").unwrap(),
                b"\x1bP1$r0;3;36;42m\x1b\\"
            );
        }
    }
}

#[test]
fn hosted_explicit_wide_tail_reset_survives_reflow_and_does_not_change_copy() {
    for wrapped in [false, true] {
        let text = if wrapped { "ABCDEF界Z" } else { "ABCDEF界" };
        let setup = || {
            let mut terminal = Terminal::new(3, 8).unwrap();
            terminal.enable_primary_reflow();
            terminal.set_history_row_limit(8);
            terminal
                .feed(format!("\x1b[1;4;7;31;45m{text}").as_bytes())
                .unwrap();
            terminal
        };
        let reset = b"\x1b[1;8;1;8;0$r";
        let copy = |terminal: &Terminal| {
            let mut bytes = Vec::new();
            terminal.write_retained_text(&mut bytes).unwrap();
            bytes
        };
        let mut terminal = setup();
        let expected = copy(&terminal);
        terminal.feed(reset).unwrap();
        assert_eq!(copy(&terminal), expected);
        terminal.resize(3, 10).unwrap();
        assert_eq!(copy(&terminal), expected);
        assert_eq!(
            terminal
                .feed(b"\x1b[1;8;1;8${\x1b[1;7;1;7#|\x1b[1;8;1;8#|")
                .unwrap(),
            b"\x1b[0;1;4;7;31;45m\x1b[0;31;45m"
        );

        let mut terminal = setup();
        terminal.feed(reset).unwrap();
        terminal.feed(b"\x1b[S").unwrap();
        let page = terminal.history_page(0, 1).unwrap();
        assert_eq!(page.row(0).unwrap().wrapped, wrapped);
        assert_eq!(page.selection_text(0, 6, 0, 8).unwrap(), "界");
        assert_eq!(page.selection_text(0, 7, 0, 8).unwrap(), "");
        assert_eq!(page.text, "ABCDEF界");
    }
}

#[test]
fn rectangular_coordinates_follow_origin_and_reject_malformed_or_reversed_ranges() {
    let mut terminal = Terminal::new(5, 6).unwrap();
    terminal
        .feed(
            b"111111\x1b[2;1H222222\x1b[3;1H333333\x1b[4;1H444444\x1b[5;1H555555\x1b[2;4r\x1b[?6h",
        )
        .unwrap();
    let before = terminal.frame().unwrap();
    for invalid in [
        b"\x1b[?1;2;2;3$z".as_slice(),
        b"\x1b[1:2;2;3$z",
        b"\x1b[1;2;2;3;4$z",
        b"\x1b[2;2;1;3$z",
        b"\x1b[1;2;2;3z",
    ] {
        terminal.feed(invalid).unwrap();
        assert_eq!(terminal.frame().unwrap(), before);
    }
    terminal.feed(b"\x1b[1;2;99;3$z").unwrap();
    let after = terminal.frame().unwrap();
    assert_eq!(row_text(&after, 0), "111111");
    assert_eq!(row_text(&after, 1), "2  222");
    assert_eq!(row_text(&after, 2), "3  333");
    assert_eq!(row_text(&after, 3), "4  444");
    assert_eq!(row_text(&after, 4), "555555");
    assert_eq!(after.cursor(), before.cursor());
}

#[test]
fn hosted_decsera_materializes_only_the_addressed_tab_cells_across_every_split() {
    let packet = b"\x1b[1;4;1;4${\x1b[1;3;1;5;7$r\x1b[1;3;1;3#|\x1b[1;4;1;4#|\x1b[1;5;1;5#|\x1b[6n";
    let text = |terminal: &Terminal, start, end| {
        terminal.primary_text_range(
            HistoryAnchor {
                row: 0,
                column: start,
            },
            HistoryAnchor {
                row: 0,
                column: end,
            },
        )
    };
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(2, 12).unwrap();
        terminal.enable_primary_reflow();
        terminal.enable_device_answers();
        terminal.feed(b"A\tB").unwrap();
        let held = terminal.frame().unwrap();
        assert_eq!(
            text(&terminal, 3, 4).unwrap_err(),
            "terminal range has tab expansion"
        );
        let mut replies = terminal.feed(&packet[..split]).unwrap();
        replies.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(
            replies, b"\x1b[0m\x1b[0;7m\x1b[0m\x1b[1;10R",
            "split {split}"
        );
        let after = terminal.frame().unwrap();
        assert_eq!(after.cursor(), held.cursor());
        assert_eq!(after.rows()[0].cells[2], held.rows()[0].cells[2]);
        assert_eq!(after.rows()[0].cells[4], held.rows()[0].cells[4]);
        assert!(after.rows()[0].cells[3].is_written_space());
        assert!(!held.rows()[0].cells[3].is_written_space());
        assert_eq!(text(&terminal, 3, 4).unwrap(), " ");
        assert_eq!(
            text(&terminal, 2, 3).unwrap_err(),
            "terminal range has tab expansion"
        );
    }
}

#[test]
fn hosted_decsera_keeps_trailing_drawn_blanks_and_their_paint_in_history() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.enable_primary_reflow();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, _| true);
    let packet = concat!(
        "\x1b[1;4;31;45;58:2::12:34:56mL\x1b]8;;https://example.invalid\x07界\u{301}\x1b]8;;\x07",
        "\x1b[0m\x1b[1;3;1;3${\x1b[1;2;1;3;7$r\x1b[3;1H\r\nnext",
    );
    terminal.feed(packet.as_bytes()).unwrap();
    let page = terminal.history_page(0, 1).unwrap();
    assert_eq!(page.text, "L  ");
    assert_eq!(page.selection_text(0, 0, 0, 3).unwrap(), "L  ");
    assert!(page.cluster_text(0, 1).is_none());
    for (offset, cell) in page.row(0).unwrap().cells[1..3].iter().enumerate() {
        assert!(cell.is_written_space() && cell.flags.bold() && cell.flags.inverse());
        assert_eq!(cell.flags.underline(), UnderlineStyle::Single);
        assert_eq!(
            (cell.foreground, cell.background),
            (Color::Red, Color::Magenta)
        );
        assert!(cell.hyperlink_id.is_none());
        assert_eq!(
            page.underline_color(0, offset + 1),
            Some(Color::Rgb(12, 34, 56))
        );
    }
}
