use jterm_engine::{frame::CellFrame, terminal::Terminal};

fn row(frame: &CellFrame, index: usize) -> String {
    frame.rows()[index]
        .cells
        .iter()
        .map(|cell| cell.character)
        .collect()
}

fn seeded() -> Terminal {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[1;1HABCDEFGH\x1b[2;1Habcdefgh\x1b[3;1H12345678\x1b[4;1HUVWXYZ!?\x1b[?69h\x1b[3;6s\x1b[2;3r").unwrap();
    terminal
}

#[test]
fn mode_and_margin_queries_report_defaults_and_active_limits_at_every_split() {
    let packet = b"\x1b[?69$p\x1bP$qs\x1b\\\x1b[?69h\x1b[3;6s\x1b[?69$p\x1bP$qs\x1b\\\x1b[?69l\x1bP$qs\x1b\\";
    let expected =
        b"\x1b[?69;2$y\x1bP1$r1;8s\x1b\\\x1b[?69;1$y\x1bP1$r3;6s\x1b\\\x1bP1$r1;8s\x1b\\";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(4, 8).unwrap();
        let mut replies = terminal.feed(&packet[..split]).unwrap();
        replies.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(replies, expected, "split {split}");
        assert_eq!(terminal.unsupported_count(), 0);
    }
}

#[test]
fn valid_margin_defaults_home_the_cursor_and_invalid_limits_leave_it_alone() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[?69h\x1b[3;6s\x1b[4;7H").unwrap();
    for invalid in [
        b"\x1b[3;3s".as_slice(),
        b"\x1b[6;3s",
        b"\x1b[3;6;7s",
        b"\x1b[3:6s",
        b"\x1b[3;6$s",
    ] {
        let before = terminal.frame().unwrap();
        assert!(terminal.feed(invalid).unwrap().is_empty());
        assert_eq!(terminal.frame().unwrap(), before, "{invalid:?}");
        assert_eq!(
            terminal.feed(b"\x1bP$qs\x1b\\").unwrap(),
            b"\x1bP1$r3;6s\x1b\\"
        );
    }
    for defaults in [b"\x1b[s".as_slice(), b"\x1b[0;0s", b"\x1b[1;65535s"] {
        terminal.feed(defaults).unwrap();
        assert_eq!(
            terminal.feed(b"\x1b[6n\x1bP$qs\x1b\\").unwrap(),
            b"\x1b[1;1R\x1bP1$r1;8s\x1b\\"
        );
    }
}

#[test]
fn rectangular_vertical_scrolls_preserve_outer_cells_and_history() {
    for (packet, second, third) in [
        (b"\x1b[3;3H\n".as_slice(), "ab3456gh", "12    78"),
        (b"\x1b[3;3H\x0b".as_slice(), "ab3456gh", "12    78"),
        (b"\x1b[3;3H\x0c".as_slice(), "ab3456gh", "12    78"),
        (b"\x1b[3;3H\x1bD".as_slice(), "ab3456gh", "12    78"),
        (b"\x1b[2;3H\x1bM".as_slice(), "ab    gh", "12cdef78"),
        (b"\x1b[1;1H\x1b[S".as_slice(), "ab3456gh", "12    78"),
        (b"\x1b[4;8H\x1b[T".as_slice(), "ab    gh", "12cdef78"),
        (b"\x1b[2;4H\x1b[L".as_slice(), "ab    gh", "12cdef78"),
        (b"\x1b[2;4H\x1b[M".as_slice(), "ab3456gh", "12    78"),
    ] {
        for split in 0..=packet.len() {
            let mut terminal = seeded();
            let history = terminal.history_extent();
            terminal.feed(&packet[..split]).unwrap();
            terminal.feed(&packet[split..]).unwrap();
            let frame = terminal.frame().unwrap();
            assert_eq!(row(&frame, 0), "ABCDEFGH");
            assert_eq!(row(&frame, 1), second, "{packet:?}, split {split}");
            assert_eq!(row(&frame, 2), third, "{packet:?}, split {split}");
            assert_eq!(row(&frame, 3), "UVWXYZ!?");
            assert_eq!(terminal.history_extent(), history);
        }
    }
}

#[test]
fn line_edits_return_to_left_margin_and_explicit_scrolling_keeps_the_cursor() {
    for packet in [b"\x1b[L".as_slice(), b"\x1b[M"] {
        let mut terminal = seeded();
        terminal.feed(b"\x1b[2;5H").unwrap();
        terminal.feed(packet).unwrap();
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;3R");
    }
    for packet in [b"\x1b[S".as_slice(), b"\x1b[T"] {
        let mut terminal = seeded();
        terminal.feed(b"\x1b[1;8H").unwrap();
        let before = terminal.frame().unwrap().cursor();
        terminal.feed(packet).unwrap();
        assert_eq!(terminal.frame().unwrap().cursor(), before);
    }
}

#[test]
fn indexing_and_line_edits_outside_horizontal_margins_do_not_scroll() {
    for packet in [
        b"\x1b[3;1H\n".as_slice(),
        b"\x1b[3;8H\x1bD",
        b"\x1b[2;1H\x1bM",
        b"\x1b[2;8H\x1bM",
        b"\x1b[2;1H\x1b[L",
        b"\x1b[2;8H\x1b[M",
        b"\x1b[1;3H\x1b[L",
        b"\x1b[4;3H\x1b[M",
    ] {
        let mut terminal = seeded();
        let before = terminal.frame().unwrap();
        terminal.feed(packet).unwrap();
        assert_eq!(
            terminal.frame().unwrap().rows(),
            before.rows(),
            "{packet:?}"
        );
        assert_eq!(terminal.history_extent(), 0..0);
    }
}

#[test]
fn carriage_return_and_nel_use_the_starting_column_for_scroll_admission() {
    for (column, returned) in [(1, 1), (3, 3), (5, 3), (8, 3)] {
        let mut terminal = seeded();
        terminal
            .feed(format!("\x1b[3;{column}H\r").as_bytes())
            .unwrap();
        assert_eq!(
            terminal.feed(b"\x1b[6n").unwrap(),
            format!("\x1b[3;{returned}R").as_bytes()
        );
    }
    for (column, returned, scrolls) in [(1, 1, false), (3, 3, true), (8, 3, false)] {
        let mut terminal = seeded();
        terminal
            .feed(format!("\x1b[3;{column}H\x1bE").as_bytes())
            .unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(
            row(&frame, 1),
            if scrolls { "ab3456gh" } else { "abcdefgh" }
        );
        assert_eq!(
            row(&frame, 2),
            if scrolls { "12    78" } else { "12345678" }
        );
        assert_eq!(
            terminal.feed(b"\x1b[6n").unwrap(),
            format!("\x1b[3;{returned}R").as_bytes()
        );
    }
}

#[test]
fn origin_mode_offsets_both_cup_axes_and_cpr_and_clamps_to_the_rectangle() {
    let mut terminal = seeded();
    assert_eq!(terminal.feed(b"\x1b[?6h\x1b[6n").unwrap(), b"\x1b[1;1R");
    assert_eq!(terminal.feed(b"\x1b[2;3H\x1b[6n").unwrap(), b"\x1b[2;3R");
    let cursor = terminal.frame().unwrap().cursor();
    assert_eq!((cursor.row, cursor.col), (2, 4));
    assert_eq!(
        terminal.feed(b"\x1b[999;999H\x1b[6n").unwrap(),
        b"\x1b[2;4R"
    );
    assert_eq!(
        terminal.feed(b"\x1b[?6l\x1b[4;8H\x1b[6n").unwrap(),
        b"\x1b[4;8R"
    );
    terminal.feed(b"\x1b[?6h\x1b[2;4H\x1b[2;5s").unwrap();
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;1R");
}

#[test]
fn ascii_pending_wrap_stops_at_right_margin_and_wraps_to_left_margin() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[?69h\x1b[3;6s\x1b[1;6HX").unwrap();
    assert!(terminal.frame().unwrap().cursor().pending_wrap);
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;6R");
    terminal.feed(b"Y").unwrap();
    let frame = terminal.frame().unwrap();
    assert_eq!(row(&frame, 0), "     X  ");
    assert_eq!(row(&frame, 1), "  Y     ");
    assert_eq!((frame.cursor().row, frame.cursor().col), (1, 3));
    terminal.feed(b"\x1b[?6h\x1b[1;4HZ").unwrap();
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;4R");
}

#[test]
fn character_edits_shift_only_through_the_right_margin() {
    for (packet, expected) in [
        (b"\x1b[2;4H\x1b[@".as_slice(), "abc degh"),
        (b"\x1b[2;4H\x1b[P".as_slice(), "abcef gh"),
    ] {
        let mut terminal = seeded();
        terminal.feed(packet).unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(row(&frame, 1), expected);
        assert_eq!(row(&frame, 0), "ABCDEFGH");
        assert_eq!(row(&frame, 2), "12345678");
        assert_eq!((frame.cursor().row, frame.cursor().col), (1, 3));
    }
    for packet in [b"\x1b[2;1H\x1b[@".as_slice(), b"\x1b[2;8H\x1b[P"] {
        let mut terminal = seeded();
        let before = terminal.frame().unwrap();
        terminal.feed(packet).unwrap();
        assert_eq!(terminal.frame().unwrap().rows(), before.rows());
    }
}

#[test]
fn reset_alignment_and_resize_restore_documented_margin_state() {
    for reset in [b"\x1b[!p".as_slice(), b"\x1bc"] {
        let mut terminal = seeded();
        terminal.feed(reset).unwrap();
        assert_eq!(
            terminal.feed(b"\x1b[?69$p\x1bP$qs\x1b\\").unwrap(),
            b"\x1b[?69;2$y\x1bP1$r1;8s\x1b\\"
        );
    }
    let mut terminal = seeded();
    assert_eq!(
        terminal
            .feed(b"\x1b#8\x1b[?69$p\x1bP$qs\x1b\\\x1b[6n")
            .unwrap(),
        b"\x1b[?69;1$y\x1bP1$r1;8s\x1b\\\x1b[1;1R"
    );
    let mut terminal = seeded();
    terminal.resize(5, 10).unwrap();
    assert_eq!(
        terminal.feed(b"\x1b[?69$p\x1bP$qs\x1b\\").unwrap(),
        b"\x1b[?69;1$y\x1bP1$r1;10s\x1b\\"
    );
}

#[test]
fn alternate_screen_uses_shared_horizontal_mode_and_limits() {
    let packet = b"\x1b[?69h\x1b[3;6s\x1b[?1049h\x1b[?69$p\x1bP$qs\x1b\\\x1b[2;7s\x1b[?1049l\x1b[?69$p\x1bP$qs\x1b\\";
    let expected = b"\x1b[?69;1$y\x1bP1$r3;6s\x1b\\\x1b[?69;1$y\x1bP1$r2;7s\x1b\\";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(4, 8).unwrap();
        let mut replies = terminal.feed(&packet[..split]).unwrap();
        replies.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(replies, expected, "split {split}");
        assert!(!terminal.alternate_screen_active());
    }
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal
        .feed(b"\x1b[?69h\x1b[3;6s\x1b[?1049h\x1b[?69l\x1b[?1049l")
        .unwrap();
    assert_eq!(
        terminal.feed(b"\x1b[?69$p\x1bP$qs\x1b\\").unwrap(),
        b"\x1b[?69;2$y\x1bP1$r1;8s\x1b\\"
    );
}

#[test]
fn private_mode_restore_keeps_only_the_saved_enable_bit() {
    let packet = concat!(
        "\x1b[?69s\x1b[?69h\x1b[3;6s\x1b[?69r\x1b[?69$p\x1bP$qs\x1b\\",
        "\x1b[?69h\x1b[3;6s\x1b[?69s\x1b[2;7s\x1b[?69r\x1bP$qs\x1b\\",
        "\x1b[?69l\x1b[?69r\x1b[?69$p\x1bP$qs\x1b\\"
    )
    .as_bytes();
    let expected = concat!(
        "\x1b[?69;2$y\x1bP1$r1;8s\x1b\\",
        "\x1bP1$r2;7s\x1b\\",
        "\x1b[?69;1$y\x1bP1$r1;8s\x1b\\"
    )
    .as_bytes();
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(4, 8).unwrap();
        let mut replies = terminal.feed(&packet[..split]).unwrap();
        replies.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(replies, expected, "split {split}");
    }
}

#[test]
fn wide_and_late_grapheme_wraps_preserve_cells_outside_the_rectangle() {
    for (text, cluster) in [
        ("界", None),
        ("#\u{fe0f}\u{20e3}", Some("#\u{fe0f}\u{20e3}")),
    ] {
        for split in 0..=text.len() {
            let mut terminal = seeded();
            terminal.enable_grapheme_clusters();
            terminal.feed(b"\x1b[2;6H").unwrap();
            let before = terminal.frame().unwrap();
            terminal.feed(&text.as_bytes()[..split]).unwrap();
            terminal.feed(&text.as_bytes()[split..]).unwrap();
            let frame = terminal.frame().unwrap();
            assert_eq!(
                frame.rows()[2].cells[2].character,
                text.chars().next().unwrap()
            );
            assert!(frame.rows()[2].cells[2].flags.wide());
            assert!(frame.rows()[2].cells[3].flags.wide_continuation());
            assert_eq!(frame.cluster_text(2, 2), cluster);
            assert_eq!((frame.cursor().row, frame.cursor().col), (2, 4));
            for row in 0..4 {
                assert_eq!(
                    &frame.rows()[row].cells[..2],
                    &before.rows()[row].cells[..2],
                    "left sentinel, {text:?}, split {split}"
                );
                assert_eq!(
                    &frame.rows()[row].cells[6..],
                    &before.rows()[row].cells[6..],
                    "right sentinel, {text:?}, split {split}"
                );
            }
            assert_eq!(frame.rows()[0], before.rows()[0]);
            assert_eq!(frame.rows()[3], before.rows()[3]);
            assert_eq!(terminal.history_extent(), 0..0);
        }
    }
}

#[test]
fn inserted_graphics_shift_only_inside_the_horizontal_region() {
    let mut terminal = seeded();
    terminal.feed(b"\x1b[4h\x1b[2;4HX").unwrap();
    let frame = terminal.frame().unwrap();
    assert_eq!(row(&frame, 1), "abcXdegh");
    assert_eq!(row(&frame, 0), "ABCDEFGH");
    assert_eq!(row(&frame, 2), "12345678");
    assert_eq!(row(&frame, 3), "UVWXYZ!?");
    assert_eq!((frame.cursor().row, frame.cursor().col), (1, 4));
}

#[test]
fn restored_origin_cursor_is_bounded_by_the_current_right_and_bottom_margins() {
    let packet = b"\x1b[?69h\x1b[2;7s\x1b[?6h\x1b[4;6H\x1b7\x1b[3;5s\x1b[2;3r\x1b8\x1b[6n";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(4, 8).unwrap();
        let mut reply = terminal.feed(&packet[..split]).unwrap();
        reply.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(reply, b"\x1b[2;3R", "split {split}");
        let cursor = terminal.frame().unwrap().cursor();
        assert_eq!((cursor.row, cursor.col), (2, 4));
        assert!(!cursor.pending_wrap);
    }
}

#[test]
fn restored_origin_cursor_keeps_positions_before_the_new_left_and_top_margins() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal
        .feed(b"\x1b[?69h\x1b[2;7s\x1b[?6h\x1b[1;1H\x1b7\x1b[3;5s\x1b[2;3r\x1b8")
        .unwrap();
    let cursor = terminal.frame().unwrap().cursor();
    assert_eq!((cursor.row, cursor.col), (0, 1));
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;1R");
}

#[test]
fn restored_last_column_flag_uses_the_new_margin_when_the_next_character_wraps() {
    let packet = b"\x1b[?69h\x1b[2;7s\x1b[?6h\x1b[1;6HX\x1b7\x1b[3;5s\x1b8\x1b[6n";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(4, 8).unwrap();
        let mut reply = terminal.feed(&packet[..split]).unwrap();
        reply.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(reply, b"\x1b[1;3R", "split {split}");
        let cursor = terminal.frame().unwrap().cursor();
        assert_eq!((cursor.row, cursor.col), (0, 4));
        assert!(cursor.pending_wrap);
        terminal.feed(b"Y").unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.rows()[0].cells[6].character, 'X');
        assert_eq!(frame.rows()[1].cells[2].character, 'Y');
        assert_eq!((frame.cursor().row, frame.cursor().col), (1, 3));
    }
}

#[test]
fn alternate_position_restore_uses_current_shared_horizontal_margins_and_retains_saved_wrap() {
    let packet = b"\x1b[?69h\x1b[2;7s\x1b[?6h\x1b[4;6HX\x1b[?1049h\x1b[3;5s\x1b[?1049l\x1b[6n";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(4, 8).unwrap();
        let mut reply = terminal.feed(&packet[..split]).unwrap();
        reply.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(reply, b"\x1b[4;3R", "split {split}");
        let cursor = terminal.frame().unwrap().cursor();
        assert_eq!((cursor.row, cursor.col), (3, 4));
        assert!(cursor.pending_wrap);
    }
}

#[test]
fn backward_tabs_use_the_left_margin_only_in_origin_mode() {
    for (origin, expected) in [
        (false, b"\x1b[1;1R".as_slice()),
        (true, b"\x1b[1;1R".as_slice()),
    ] {
        let packet = format!(
            "\x1b[?69h\x1b[3;10s\x1b[?6{}\x1b[1;{}H\x1b[Z\x1b[6n",
            if origin { 'h' } else { 'l' },
            if origin { 4 } else { 6 }
        );
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(4, 12).unwrap();
            let mut reply = terminal.feed(&packet.as_bytes()[..split]).unwrap();
            reply.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
            assert_eq!(reply, expected, "origin {origin}, split {split}");
            let cursor = terminal.frame().unwrap().cursor();
            assert_eq!((cursor.row, cursor.col), (0, if origin { 2 } else { 0 }));
        }
    }
}

#[test]
fn forward_tabs_from_past_the_right_margin_return_to_that_margin() {
    for tab in [b"\t".as_slice(), b"\x1b[I", b"\x1b[2I", b"\x1b[65535I"] {
        for split in 0..=tab.len() {
            let mut terminal = Terminal::new(4, 12).unwrap();
            terminal
                .feed(b"ABCDEFGHIJKL\x1b[?69h\x1b[3;10s\x1b[1;12H")
                .unwrap();
            let before = terminal.frame().unwrap();
            terminal.feed(&tab[..split]).unwrap();
            terminal.feed(&tab[split..]).unwrap();
            let after = terminal.frame().unwrap();
            assert_eq!(after.rows(), before.rows(), "{tab:?}, split {split}");
            assert_eq!((after.cursor().row, after.cursor().col), (0, 9));
            assert!(!after.cursor().pending_wrap);
            assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;10R");
        }
    }
}

#[test]
fn counted_tabs_respect_custom_stops_and_origin_relative_reports() {
    let stops =
        b"\x1b[3g\x1b[1;2H\x1bH\x1b[1;5H\x1bH\x1b[1;9H\x1bH\x1b[1;12H\x1bH\x1b[?69h\x1b[3;10s";
    for (operation, expected, column) in [
        (b"\x1b[1;4H\x1b[2I".as_slice(), b"\x1b[1;9R".as_slice(), 8),
        (b"\x1b[1;4H\x1b[3I".as_slice(), b"\x1b[1;10R".as_slice(), 9),
        (b"\x1b[1;10H\x1b[2Z".as_slice(), b"\x1b[1;5R".as_slice(), 4),
        (b"\x1b[1;10H\x1b[3Z".as_slice(), b"\x1b[1;2R".as_slice(), 1),
        (b"\x1b[1;10H\x1b[4Z".as_slice(), b"\x1b[1;1R".as_slice(), 0),
        (
            b"\x1b[?6h\x1b[1;2H\x1b[2I".as_slice(),
            b"\x1b[1;7R".as_slice(),
            8,
        ),
        (
            b"\x1b[?6h\x1b[1;8H\x1b[3Z".as_slice(),
            b"\x1b[1;1R".as_slice(),
            2,
        ),
    ] {
        for split in 0..=operation.len() {
            let mut terminal = Terminal::new(4, 12).unwrap();
            terminal.feed(stops).unwrap();
            terminal.feed(&operation[..split]).unwrap();
            terminal.feed(&operation[split..]).unwrap();
            assert_eq!(
                terminal.frame().unwrap().cursor().col,
                column,
                "{operation:?}, split {split}"
            );
            assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), expected);
        }
    }
}

#[test]
fn highlight_tracking_csi_t_forms_do_not_scroll_or_enable_mouse_tracking() {
    for packet in [
        b"\x1b[0T".as_slice(),
        b"\x1b[000T",
        b"\x1b[1;2;2;1;4T",
        b"\x1b[1;0T",
        b"\x1b[;T",
        b"\x1b[1:0T",
    ] {
        for split in 0..=packet.len() {
            for rectangular in [false, true] {
                let mut terminal = seeded();
                if !rectangular {
                    terminal.feed(b"\x1b[?69l\x1b[r").unwrap();
                }
                let before = terminal.frame().unwrap();
                let history = terminal.history_extent();
                assert!(terminal.feed(&packet[..split]).unwrap().is_empty());
                assert!(terminal.feed(&packet[split..]).unwrap().is_empty());
                assert_eq!(
                    terminal.frame().unwrap(),
                    before,
                    "{packet:?} split {split}"
                );
                assert_eq!(terminal.history_extent(), history);
                assert_eq!(terminal.unsupported_count(), 1);
                assert_eq!(terminal.feed(b"\x1b[?1001$p").unwrap(), b"\x1b[?1001;2$y");
            }
        }
    }
}

#[test]
fn omitted_and_positive_singleton_csi_t_keep_rectangular_scroll_down() {
    for packet in [b"\x1b[T".as_slice(), b"\x1b[1T", b"\x1b[0001T", b"\x1b[0^"] {
        for split in 0..=packet.len() {
            let mut terminal = seeded();
            terminal.feed(&packet[..split]).unwrap();
            terminal.feed(&packet[split..]).unwrap();
            let frame = terminal.frame().unwrap();
            assert_eq!(row(&frame, 0), "ABCDEFGH");
            assert_eq!(row(&frame, 1), "ab    gh");
            assert_eq!(row(&frame, 2), "12cdef78");
            assert_eq!(row(&frame, 3), "UVWXYZ!?");
            assert_eq!(terminal.unsupported_count(), 0);
        }
    }
    let mut terminal = seeded();
    terminal.feed(b"\x1b[0S").unwrap();
    let frame = terminal.frame().unwrap();
    assert_eq!(row(&frame, 1), "ab3456gh");
    assert_eq!(row(&frame, 2), "12    78");
    assert_eq!(terminal.unsupported_count(), 0);
}

#[test]
fn hosted_declrmm_reset_preserves_the_latch_physical_column_and_paint_head() {
    for (graphic, paint) in [("ABCD", 5), ("AB界", 4)] {
        for observed in [false, true] {
            for fragmented in [false, true] {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.enable_grapheme_clusters();
                if observed {
                    terminal.observe_command_blocks();
                }
                terminal
                    .feed(format!("\x1b[?69h\x1b[3;6s\x1b[1;3H{graphic}").as_bytes())
                    .unwrap();
                let before = terminal.frame().unwrap();
                assert_eq!(before.cursor().col, paint);
                for command in [b"\x1b[?69l".as_slice(), b"\x1b[?69l"] {
                    if fragmented {
                        for byte in command {
                            terminal.feed(&[*byte]).unwrap();
                        }
                    } else {
                        terminal.feed(command).unwrap();
                    }
                    let after = terminal.frame().unwrap();
                    assert_eq!(after.cursor(), before.cursor());
                    assert_eq!(after.rows(), before.rows());
                    assert_eq!(
                        terminal.feed(b"\x1b[6n\x1b[1$w\x1b[?69$p").unwrap(),
                        b"\x1b[1;6R\x1bP1$u1;6;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[?69;2$y"
                    );
                }
                terminal.feed(b"Z").unwrap();
                let after = terminal.frame().unwrap();
                assert_eq!(after.rows()[1].cells[0].character, 'Z');
                assert_eq!(after.rows()[0].cells, before.rows()[0].cells);
                assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;2R");
            }
        }
    }
}

#[test]
fn declrmm_enable_and_internal_soft_reset_keep_their_existing_contracts() {
    for setup in ["ABCDEF界", "\x1b[?69h\x1b[3;6s\x1b[1;3HAB界"] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(setup.as_bytes()).unwrap();
        let before = terminal.frame().unwrap();
        terminal.feed(b"\x1b[?69h").unwrap();
        assert_eq!(terminal.frame().unwrap().cursor(), before.cursor());
        terminal.feed(b"\x1b[!p").unwrap();
        assert!(!terminal.frame().unwrap().cursor().pending_wrap);
        assert_eq!(terminal.feed(b"\x1b[?69$p").unwrap(), b"\x1b[?69;2$y");
    }
}
