use jterm_engine::{
    frame::{Error, Limits, Screen},
    terminal::Terminal,
    Color,
};
use std::sync::Arc;

fn terminal(rows: usize, cols: usize) -> Terminal {
    let mut terminal = Terminal::new(rows, cols).unwrap();
    terminal.enable_grapheme_clusters();
    terminal
}

#[test]
fn dec_mode_2027_queries_and_cursor_advance_follow_wire_order_at_every_split() {
    // DECRQM and cursor responses also observed with native libghostty-vt 1.0.2.
    let packet = concat!(
        "\x1b[?2027$p👩\u{200d}💻\x1b[6n",
        "\x1b[?2027h\x1b[?2027$p\x1b[H👩\u{200d}💻\x1b[6n",
        "\x1b[?2027:25l\x1b[?25$p\x1b[?2027:6$p\x1b[?2027;6$p\x1b[?2027$p",
        "\x1b[?2027l\x1b[?2027$p\x1b[H👩\u{200d}💻\x1b[6n"
    )
    .as_bytes();
    let expected = b"\x1b[?2027;2$y\x1b[1;5R\x1b[?2027;1$y\x1b[1;3R\x1b[?25;1$y\x1b[?2027;1$y\x1b[?2027;2$y\x1b[1;5R";
    for cut in 0..=packet.len() {
        let mut terminal = Terminal::new(3, 12).unwrap();
        assert_eq!(
            terminal.feed(b"\x1b[?2027h\x1b[?2027$p").unwrap(),
            b"\x1b[?2027;0$y"
        );
        terminal.enable_grapheme_cluster_negotiation();
        let mut replies = terminal.feed(&packet[..cut]).unwrap();
        replies.extend(terminal.feed(&packet[cut..]).unwrap());
        assert_eq!(replies, expected, "cut {cut}");
    }
}

#[test]
fn dec_mode_2027_is_session_global_and_ris_restores_the_frontend_default() {
    for initial in [false, true] {
        let mut terminal = Terminal::new(3, 12).unwrap();
        if initial {
            terminal.enable_grapheme_clusters();
        }
        terminal.enable_grapheme_cluster_negotiation();
        let (initial_reply, opposite_reply, toggle, reset): (&[u8], &[u8], &[u8], &[u8]) =
            if initial {
                (
                    b"\x1b[?2027;1$y",
                    b"\x1b[?2027;2$y",
                    b"\x1b[?2027l",
                    b"\x1b[?2027h",
                )
            } else {
                (
                    b"\x1b[?2027;2$y",
                    b"\x1b[?2027;1$y",
                    b"\x1b[?2027h",
                    b"\x1b[?2027l",
                )
            };
        let query = b"\x1b[?2027$p";
        assert_eq!(terminal.feed(query).unwrap(), initial_reply);
        terminal.feed(b"\x1b[?1049h").unwrap();
        terminal.feed(toggle).unwrap();
        terminal.feed(b"\x1b[!p\x1b[?1049l\x1b[?2027s").unwrap();
        assert_eq!(terminal.feed(query).unwrap(), opposite_reply);
        terminal.feed(reset).unwrap();
        assert_eq!(
            terminal.feed(b"\x1b[?2027r\x1b[?2027$p").unwrap(),
            opposite_reply
        );
        assert_eq!(
            terminal.feed(b"\x1bc\x1b[?2027r\x1b[?2027$p").unwrap(),
            initial_reply
        );
    }
}

#[test]
fn reset_mode_2027_retains_zero_width_suffixes_without_changing_advance() {
    let packet = "\u{301}e\u{301}\x1b[2b♥\u{fe0f}q\u{fe0f}界\u{301}👩\u{200d}💻\x1b[6n";
    for active_before_reset in [false, true] {
        for split in 0..=packet.len() {
            let mut t = Terminal::new(2, 20).unwrap();
            if active_before_reset {
                t.enable_grapheme_clusters();
            } else {
                t.enable_grapheme_cluster_negotiation();
            }
            t.feed(b"\x1b[?2027l").unwrap();
            let (front, back) = packet.as_bytes().split_at(split);
            let mut reply = t.feed(front).unwrap();
            reply.extend(t.feed(back).unwrap());
            assert_eq!(reply, b"\x1b[1;12R", "split {split}");
            let frame = t.frame().unwrap();
            assert_eq!(frame.cluster_text(0, 0), Some("e\u{301}"));
            assert_eq!(frame.rows()[0].cells[1].character, 'e');
            assert_eq!(frame.rows()[0].cells[2].character, 'e');
            assert_eq!(frame.cluster_text(0, 1), None);
            assert_eq!(frame.cluster_text(0, 2), None);
            assert_eq!(frame.cluster_text(0, 3), Some("♥\u{fe0f}"));
            assert!(!frame.rows()[0].cells[3].flags.wide());
            assert_eq!(frame.cluster_text(0, 4), None);
            assert_eq!(frame.cluster_text(0, 5), Some("界\u{301}"));
            assert_eq!(frame.cluster_text(0, 7), Some("👩\u{200d}"));
            assert_eq!(frame.rows()[0].cells[9].character, '💻');
            assert_eq!(t.unsupported_count(), 0);
        }
    }
}

#[test]
fn reset_mode_2027_attaches_at_the_pending_wide_wrap() {
    let mut t = Terminal::new(2, 4).unwrap();
    t.enable_grapheme_cluster_negotiation();
    t.feed("AB界\u{301}".as_bytes()).unwrap();
    let frame = t.frame().unwrap();
    assert_eq!(frame.cluster_text(0, 2), Some("界\u{301}"));
    assert_eq!(frame.cluster_text(0, 3), None);
    assert!(frame.cursor().pending_wrap);
    assert_eq!(t.unsupported_count(), 0);
}

#[test]
fn dec_mode_2027_preserves_existing_glyphs_in_frames_and_history() {
    let mut terminal = Terminal::new(2, 12).unwrap();
    terminal.enable_grapheme_cluster_negotiation();
    terminal.enable_primary_reflow();
    let cluster = "क्\u{200d}ष";
    terminal
        .feed(format!("\x1b[?2027h{cluster}\x1b[?2027l").as_bytes())
        .unwrap();
    let oldest = terminal.frame().unwrap();
    assert_eq!(oldest.cluster_text(0, 0), Some(cluster));
    assert_eq!(oldest.cursor().col, 2);

    terminal.resize(2, 13).unwrap();
    assert_eq!(terminal.frame().unwrap().cluster_text(0, 0), Some(cluster));
    terminal.feed(b"\r\nZ\r\n").unwrap();
    let history = terminal.history_page(0, 1).unwrap();
    assert_eq!(history.cluster_text(0, 0), Some(cluster));
    assert_eq!(history.selection_text(0, 0, 0, 2).unwrap(), cluster);

    terminal.feed(b"\x1bc").unwrap();
    assert_eq!(terminal.history_rows(), 0);
    assert_eq!(history.cluster_text(0, 0), Some(cluster));
    assert_eq!(oldest.cluster_text(0, 0), Some(cluster));
}

#[test]
fn fragmented_combining_marks_and_emoji_join_their_physical_heads() {
    let mut enabled = terminal(2, 12);
    let mut legacy = Terminal::new(2, 12).unwrap();
    let text = "e\u{301}\u{327}👩🏽\u{200d}💻Z";
    for byte in text.as_bytes() {
        assert!(enabled.feed(&[*byte]).unwrap().is_empty());
        assert!(legacy.feed(&[*byte]).unwrap().is_empty());
    }
    let frame = enabled.frame().unwrap();
    assert_eq!(frame.cluster_text(0, 0), Some("e\u{301}\u{327}"));
    assert_eq!(frame.cluster_text(0, 1), Some("👩🏽\u{200d}💻"));
    assert_eq!(frame.cluster_text(0, 2), None);
    assert_eq!(frame.cluster_text(0, 3), None);
    assert!(frame.rows()[0].cells[1].flags.wide());
    assert!(frame.rows()[0].cells[2].flags.wide_continuation());
    assert_eq!(frame.rows()[0].cells[3].character, 'Z');
    assert_eq!(frame.cursor().col, 4);
    assert!(!frame.cursor().pending_wrap);
    assert_eq!(enabled.unsupported_count(), 0);
    assert!(enabled
        .visible_text()
        .starts_with("e\u{301}\u{327}👩🏽\u{200d}💻 Z"));
    assert!(legacy.frame().unwrap().cluster_text(0, 0).is_none());
    assert!(legacy.unsupported_count() > 0);
}

#[test]
fn contextual_graphemes_retain_left_context_and_break_before_the_next_glyph() {
    for cluster in ["한", "क्\u{200d}ष", "🇨🇳", "👩🏽\u{200d}💻", "禰\u{e0100}"]
    {
        let text = format!("{cluster}界");
        for split in 0..=text.len() {
            let mut terminal = terminal(2, 8);
            let (before, after) = text.as_bytes().split_at(split);
            terminal.feed(before).unwrap();
            terminal.feed(after).unwrap();
            let frame = terminal.frame().unwrap();
            let context = format!("{text:?} with a split at {split}");
            assert_eq!(frame.cluster_text(0, 0), Some(cluster), "{context}");
            let cells = &frame.rows()[0].cells;
            let next = 1 + usize::from(cells[0].flags.wide());
            assert_eq!(cells[next].character, '界', "{context}");
            assert_eq!(frame.cluster_text(0, next), None, "{context}");
            assert_eq!(terminal.unsupported_count(), 0, "{context}");
        }
    }
}

#[test]
fn wide_emoji_sequences_use_pairs_and_keep_deferred_wrap() {
    let mut terminal = terminal(2, 6);
    terminal.feed("❤️#️⃣🇺🇸".as_bytes()).unwrap();
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.cluster_text(0, 0), Some("❤️"));
    assert_eq!(frame.cluster_text(0, 2), Some("#️⃣"));
    assert_eq!(frame.cluster_text(0, 4), Some("🇺🇸"));
    assert_eq!(frame.cursor().col, 4);
    assert!(frame.cursor().pending_wrap);
    for pair in frame.rows()[0].cells.chunks_exact(2) {
        assert!(pair[0].flags.wide());
        assert!(pair[1].flags.wide_continuation());
    }
    terminal.feed(b"Z").unwrap();
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.rows()[1].cells[0].character, 'Z');
    assert!(frame.rows()[0].wrapped);
}

#[test]
fn text_only_changes_preserve_the_base_row_and_publish_through_sync_delta() {
    let mut terminal = terminal(2, 8);
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, uri| uri.starts_with("https://"));
    terminal.begin_update(true);
    terminal
        .feed(b"\x1b[?2026h\x1b[4;58;5;2m\x1b]8;;https://example.test/a\x07A")
        .unwrap();
    let before = terminal.frame().unwrap();
    terminal.feed("\u{301}\x1b[?2026l".as_bytes()).unwrap();
    let completed = terminal.take_completed_sync_frame().unwrap();
    assert!(Arc::ptr_eq(
        &before.rows()[0].cells,
        &completed.rows()[0].cells
    ));
    assert_eq!(before.cluster_text(0, 0), None);
    assert_eq!(completed.cluster_text(0, 0), Some("A\u{301}"));
    assert_eq!(completed.underline_color(0, 0), Some(Color::Indexed(2)));
    let link = completed.rows()[0].cells[0].hyperlink_id;
    assert_eq!(
        completed.hyperlink_target(link),
        Some("https://example.test/a")
    );

    let limits = Limits {
        max_rows: 2,
        max_cols: 8,
        max_cells: 16,
    };
    let delta = before.delta_to(&completed).unwrap();
    assert_eq!(delta.rows.len(), 1);
    assert_eq!(before.apply(&delta, limits).unwrap(), completed);
    let mut corrupt = delta;
    let mut mismatched = corrupt.rows[0].1.cells.to_vec();
    mismatched[0].character = 'B';
    corrupt.rows[0].1.cells = mismatched.into();
    assert_eq!(before.apply(&corrupt, limits), Err(Error::Bounds));

    terminal.feed(b"\rA").unwrap();
    let after = terminal.frame().unwrap();
    assert_eq!(after.cluster_text(0, 0), None);
    let delta = completed.delta_to(&after).unwrap();
    assert_eq!(completed.apply(&delta, limits).unwrap(), after);
    assert_eq!(completed.cluster_text(0, 0), Some("A\u{301}"));
}

#[test]
fn controls_end_continuation_and_rep_repeats_the_complete_graphic() {
    let mut terminal = terminal(3, 8);
    terminal.feed("a\u{301}\x1b[2b".as_bytes()).unwrap();
    let first = terminal.frame().unwrap();
    for col in 0..3 {
        assert_eq!(first.cluster_text(0, col), Some("a\u{301}"));
    }
    terminal.feed("\x1b[D\u{301}".as_bytes()).unwrap();
    let second = terminal.frame().unwrap();
    assert_eq!(second.cluster_text(0, 2), Some("a\u{301}"));
    assert_eq!(second.cursor().col, 2);
    terminal.feed(b"b").unwrap();
    terminal.resize(3, 9).unwrap();
    terminal.feed("\u{301}".as_bytes()).unwrap();
    assert_eq!(terminal.frame().unwrap().cluster_text(0, 2), None);
    assert_eq!(terminal.unsupported_count(), 2);
}

#[test]
fn repeated_graphic_accepts_combining_text_without_becoming_a_new_repeat_source() {
    let packet = "a\x1b[2b\u{301}\x1b[2b";
    for split in 0..=packet.len() {
        let mut terminal = terminal(3, 8);
        terminal.feed(&packet.as_bytes()[..split]).unwrap();
        terminal.feed(&packet.as_bytes()[split..]).unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.cursor().col, 3, "split {split}");
        assert_eq!(frame.cluster_text(0, 2), Some("a\u{301}"), "split {split}");
    }
}

#[test]
fn horizontal_edits_and_resize_move_or_erase_the_matching_cluster() {
    let mut terminal = terminal(4, 8);
    terminal
        .feed("A\u{301}界\u{301}B\u{300}".as_bytes())
        .unwrap();
    terminal.feed(b"\x1b[1;2H\x1b[@").unwrap();
    let shifted = terminal.frame().unwrap();
    assert_eq!(shifted.cluster_text(0, 0), Some("A\u{301}"));
    assert_eq!(shifted.cluster_text(0, 2), Some("界\u{301}"));
    assert_eq!(shifted.cluster_text(0, 3), None);
    assert_eq!(shifted.cluster_text(0, 4), Some("B\u{300}"));
    terminal.feed(b"\x1b[1;4H\x1b[P").unwrap();
    let repaired = terminal.frame().unwrap();
    assert_eq!(repaired.rows()[0].cells[2].character, ' ');
    assert_eq!(repaired.cluster_text(0, 2), None);
    assert_eq!(repaired.cluster_text(0, 3), Some("B\u{300}"));
    terminal
        .feed("\x1b[4h\x1b[H界\u{301}\x1b[4l".as_bytes())
        .unwrap();
    let inserted = terminal.frame().unwrap();
    assert_eq!(inserted.cluster_text(0, 0), Some("界\u{301}"));
    assert_eq!(inserted.cluster_text(0, 2), Some("A\u{301}"));
    assert_eq!(inserted.cluster_text(0, 5), Some("B\u{300}"));
    terminal.resize(4, 1).unwrap();
    assert_eq!(terminal.frame().unwrap().cluster_text(0, 0), None);
    terminal.resize(4, 8).unwrap();
    assert_eq!(terminal.frame().unwrap().cluster_text(0, 2), None);
    assert_eq!(inserted.cluster_text(0, 0), Some("界\u{301}"));
}

#[test]
fn history_keeps_soft_wrap_physical_selection_and_archived_clusters() {
    let mut terminal = terminal(2, 4);
    terminal
        .feed("A\u{301}BC界\u{301}D\r\nE\r\nF".as_bytes())
        .unwrap();
    let before = terminal.history_page(0, 2).unwrap();
    assert_eq!(before.text, "A\u{301}BC界\u{301}D");
    assert_eq!(before.cluster_text(0, 0), Some("A\u{301}"));
    assert_eq!(before.cluster_text(1, 0), Some("界\u{301}"));
    assert_eq!(before.cluster_text(1, 1), None);
    assert_eq!(before.selection_text(0, 1, 1, 2).unwrap(), "BC界\u{301}");
    assert_eq!(terminal.history_extent(), 0..2);
    terminal
        .feed("\x1b[?1049h\x1b[HA\u{308}".as_bytes())
        .unwrap();
    let alternate = terminal.frame().unwrap();
    assert_eq!(alternate.stamp().screen, Screen::Alternate);
    assert_eq!(alternate.cluster_text(0, 0), Some("A\u{308}"));
    assert_eq!(terminal.history_extent(), 2..2);
    terminal.resize(2, 6).unwrap();
    terminal.feed(b"\x1b[?1049l").unwrap();
    assert_eq!(terminal.history_page(0, 2).unwrap().text, before.text);
    terminal.feed(b"\x1b[3J").unwrap();
    assert!(terminal.history_page(0, 2).unwrap().text.is_empty());
    assert_eq!(before.cluster_text(0, 0), Some("A\u{301}"));
}

#[test]
fn individual_and_row_text_budgets_keep_the_accepted_prefix() {
    let mut terminal = terminal(2, 64);
    let oversized = format!("e{}", "\u{301}".repeat(40));
    let bounded = format!("e{}", "\u{301}".repeat(31));
    terminal.feed(oversized.as_bytes()).unwrap();
    assert_eq!(
        terminal.frame().unwrap().cluster_text(0, 0),
        Some(bounded.as_str())
    );
    assert_eq!(terminal.unsupported_count(), 9);
    terminal.feed(b"\r\x1b[2K").unwrap();
    terminal.feed(bounded.repeat(52).as_bytes()).unwrap();
    let frame = terminal.frame().unwrap();
    let remainder = format!("e{}", "\u{301}".repeat(23));
    assert_eq!(frame.cluster_text(0, 47), Some(bounded.as_str()));
    assert_eq!(frame.cluster_text(0, 48), Some(remainder.as_str()));
    assert_eq!(frame.cluster_text(0, 49), None);
    assert_eq!(frame.cursor().col, 52);
}

#[test]
fn overlong_joiner_sequence_restarts_at_a_printable_head_and_preserves_rep() {
    let prefix = "👩\u{200d}".repeat(9);
    let input = format!("{prefix}🚒\x1b[b🙂X");
    for cut in 0..=input.len() {
        let mut t = terminal(2, 16);
        t.feed(&input.as_bytes()[..cut]).unwrap();
        t.feed(&input.as_bytes()[cut..]).unwrap();
        assert_eq!(t.unsupported_count(), 0, "cut {cut}");
        let f = t.frame().unwrap();
        assert_eq!(f.cluster_text(0, 0), Some(prefix.as_str()));
        let cells = &f.rows()[0].cells;
        assert_eq!(cells[2].character, '🚒');
        assert_eq!(cells[4].character, '🚒');
        assert_eq!(cells[6].character, '🙂');
        assert_eq!(cells[8].character, 'X');
        assert_eq!(f.cursor().col, 9);
    }
}

#[test]
fn overlong_joiner_sequence_round_trips_through_wrap_selection_and_history() {
    let text = format!("{}🚒🙂X", "👩\u{200d}".repeat(24));
    let input = format!("{text}\r\nY\r\nZ");
    for size in [1, 2, 3, 7, 63, 64, 65, 4096] {
        let mut t = terminal(2, 6);
        for chunk in input.as_bytes().chunks(size) {
            t.feed(chunk).unwrap();
        }
        assert_eq!(t.unsupported_count(), 0, "chunk {size}");
        let page = t.history_page(0, 2).unwrap();
        assert_eq!(page.text, text, "chunk {size}");
        assert_eq!(page.selection_text(0, 0, 1, 3).unwrap(), text);
        for column in [0, 2, 4] {
            assert!(page.cluster_text(0, column).unwrap().len() <= 64);
        }
    }
}

#[test]
fn vte_profile_uses_scalar_widths_and_only_archives_primary_ed2() {
    let mut t = terminal(3, 16);
    t.feed(b"private\x1b[2J").unwrap();
    assert_eq!(t.history_rows(), 0);
    t.enable_vte_compatibility();
    t.feed(b"\x1bc").unwrap();
    let sample = "👩\u{200d}💻";
    t.feed(sample.as_bytes()).unwrap();
    let f = t.frame().unwrap();
    assert_eq!(f.cluster_text(0, 0), Some("👩\u{200d}"));
    assert_eq!(f.rows()[0].cells[2].character, '💻');
    assert_eq!(f.cursor().col, 4);
    t.feed(b"\x1b[2J").unwrap();
    assert_eq!(t.history_rows(), 1);
    assert_eq!(t.history_page(0, 1).unwrap().text, sample);
    t.feed(b"\x1b[?1049hother\x1b[2J\x1b[?1049l").unwrap();
    assert_eq!(t.history_rows(), 1);
    t.feed(b"\x1b[Hsecond\x1b[3J\x1b[2J").unwrap();
    assert_eq!(t.history_rows(), 3);
    assert_eq!(t.history_page(2, 1).unwrap().text, "second");
    t.feed(b"\x1b[2J\x1b[3J").unwrap();
    assert_eq!(t.history_rows(), 0);
    t.feed(b"\x1b[?2027h\x1b[H").unwrap();
    t.feed(sample.as_bytes()).unwrap();
    assert_eq!(t.frame().unwrap().cursor().col, 2);
    t.feed(b"\x1bc").unwrap();
    t.feed(sample.as_bytes()).unwrap();
    assert_eq!(t.frame().unwrap().cursor().col, 4);
    t.feed(b"\x1b[2J").unwrap();
    assert_eq!(t.history_rows(), 1);
}

#[test]
fn full_annotation_row_cannot_swallow_the_next_pictograph() {
    let accents = format!("e{}", "\u{301}".repeat(31)).repeat(48);
    let prefix = format!("{accents}x\u{301}{}", "👩\u{200d}".repeat(6));
    assert_eq!(prefix.len(), 3069);
    let text = format!("{prefix}🚒🙂X");
    for chunk in [1, text.len()] {
        let mut t = terminal(2, 120);
        for bytes in text.as_bytes().chunks(chunk) {
            t.feed(bytes).unwrap();
        }
        assert_eq!(t.unsupported_count(), 0);
        let frame = t.frame().unwrap();
        assert_eq!(frame.rows()[0].cells[51].character, '🚒');
        assert_eq!(frame.rows()[0].cells[53].character, '🙂');
        assert_eq!(frame.rows()[0].cells[55].character, 'X');
        t.feed(b"\r\nA\r\nB").unwrap();
        assert_eq!(t.history_page(0, 1).unwrap().text, text);
    }
}

#[test]
fn vte_ed2_archives_full_screen_with_partial_vertical_margins() {
    for margins in ["1;2", "2;3"] {
        let mut t = Terminal::new(3, 12).unwrap();
        t.enable_vte_compatibility();
        let text = format!("one\r\ntwo\x1b[{margins}r\x1b[2J");
        t.feed(text.as_bytes()).unwrap();
        assert_eq!(t.history_rows(), 3);
        assert_eq!(t.history_page(0, 3).unwrap().text, "one\ntwo\n");
        t.feed(b"\x1b[3J").unwrap();
        assert_eq!(t.history_rows(), 0);
    }
}
