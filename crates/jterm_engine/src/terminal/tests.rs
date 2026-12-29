use super::*;
use crate::history_reflow::HistoryAnchor;

fn fill_cluster_budget_except_first_cells(terminal: &mut Terminal) {
    let full = format!("x{}\u{20dd}", "\u{301}".repeat(30));
    let partial = format!("x{}", "\u{301}".repeat(30));
    for col in 2..=49 {
        terminal.vt.screen.grid.get_mut(0, col).character = 'x';
        let text = if col == 49 { &partial } else { &full };
        terminal
            .vt
            .screen
            .grid
            .set_cluster_text(0, col, text)
            .unwrap();
    }
}

#[test]
fn rejected_repeat_attachment_uses_the_scalar_at_the_new_anchor() {
    let mut terminal = Terminal::new(2, 64).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.feed("e\u{301}".as_bytes()).unwrap();
    // Leave too little row budget to attach the repetition at column one.
    fill_cluster_budget_except_first_cells(&mut terminal);

    terminal.feed(b"\x1b[b").unwrap();
    let input = terminal.graphemes.as_mut().unwrap();
    let anchor = input.active.unwrap();
    let source = input.last_cluster.as_ref().unwrap();
    assert_eq!((anchor.row, anchor.col), (0, 1));
    assert_eq!(source.text.as_ref(), "e\u{301}");
    assert!(!source.attached);
    assert_eq!(terminal.vt.screen.grid.cluster_text(0, 1), None);
    let mut buf = [0; MAX_CLUSTER_BYTES + 4];
    assert_eq!(
        input.extension(&terminal.vt.screen.grid, anchor, 'e', '\u{302}', &mut buf),
        Some("e\u{302}")
    );
}

#[test]
fn grapheme_attachment_survives_a_rejected_same_width_extension() {
    let mut terminal = Terminal::new(2, 64).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.feed("e\u{301}".as_bytes()).unwrap();
    fill_cluster_budget_except_first_cells(&mut terminal);
    let before = terminal
        .graphemes
        .as_ref()
        .unwrap()
        .active_cluster()
        .unwrap()
        .text
        .clone();
    let unsupported = terminal.unsupported_count();

    terminal.feed("\u{302}".as_bytes()).unwrap();

    assert_eq!(terminal.unsupported_count(), unsupported + 1);
    let input = terminal.graphemes.as_ref().unwrap();
    let source = input.active_cluster().unwrap();
    assert_eq!(source.text, before);
    if let Some(before) = before.as_shared() {
        assert!(Arc::ptr_eq(before, source.text.as_shared().unwrap()));
    }
    assert_eq!(terminal.vt.screen.grid.cluster_text(0, 0), Some("e\u{301}"));
    assert_eq!(input.active.unwrap().width, 1);
}

#[test]
fn grapheme_attachment_follows_a_provisional_width_replacement() {
    let mut terminal = Terminal::new(2, 4).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.feed(b"\x1b[1;4H").unwrap();
    terminal.feed("क्".as_bytes()).unwrap();
    let before = terminal
        .graphemes
        .as_ref()
        .unwrap()
        .active_cluster()
        .unwrap()
        .text
        .clone();
    assert_eq!(terminal.vt.screen.grid.cluster_text(0, 3), Some("क्"));

    terminal.feed("ष".as_bytes()).unwrap();

    let input = terminal.graphemes.as_ref().unwrap();
    let anchor = input.active.unwrap();
    let source = input.active_cluster().unwrap();
    assert_eq!((anchor.row, anchor.col, anchor.width), (1, 0, 2));
    assert_eq!(source.text.as_ref(), "क्ष");
    assert!(!Arc::ptr_eq(
        before.as_shared().unwrap(),
        source.text.as_shared().unwrap()
    ));
    assert_eq!(terminal.vt.screen.grid.cluster_text(0, 3), None);
    assert_eq!(terminal.vt.screen.grid.cluster_text(1, 0), Some("क्ष"));

    terminal.feed("\u{301}".as_bytes()).unwrap();
    assert_eq!(
        terminal
            .graphemes
            .as_ref()
            .unwrap()
            .active_cluster()
            .unwrap()
            .text
            .as_ref(),
        "क्ष\u{301}"
    );
    assert_eq!(
        terminal.vt.screen.grid.cluster_text(1, 0),
        Some("क्ष\u{301}")
    );
}

#[test]
fn grapheme_interner_reuses_both_texts_in_a_bucket() {
    let mut cache = GraphemeCache::default();
    let first = cache.share_text("a\u{300}");
    let second = cache.share_text("a\u{308}");
    assert!(Arc::ptr_eq(&first, &cache.share_text("a\u{300}")));
    assert!(Arc::ptr_eq(&second, &cache.share_text("a\u{308}")));
    let third = cache.share_text("b\u{342}");
    assert!(Arc::ptr_eq(&third, &cache.share_text("b\u{342}")));
    assert!(Arc::ptr_eq(&second, &cache.share_text("a\u{308}")));
    assert!(!Arc::ptr_eq(&first, &cache.share_text("a\u{300}")));
}

#[test]
fn combining_mark_runs_match_scalar_dispatch_at_byte_and_row_limits() {
    let marks = "\u{301}\u{302}\u{36f}";
    for attached in ["\u{301}", marks] {
        let mut witness = Terminal::new(2, 64).unwrap();
        witness.enable_grapheme_clusters();
        witness.feed(b"a").unwrap();
        let input = format!("{attached}z");
        assert_eq!(
            witness.try_attach_combining_marks(&input, 'a', false),
            attached.len()
        );
        assert!(matches!(
            witness
                .graphemes
                .as_ref()
                .unwrap()
                .active_cluster()
                .unwrap()
                .text,
            ClusterText::Inline(_)
        ));
        let frame = witness.frame().unwrap();
        assert_eq!(
            frame.cluster_text(0, 0),
            Some(format!("a{attached}").as_str())
        );
    }

    let stream = format!(
        "a{}{marks}\x1b[b\x1b[6n\r\nx\u{301}\x1b[b\x1b[6n",
        "\u{301}".repeat(33)
    );
    for limited in [false, true] {
        let setup = || {
            let mut terminal = Terminal::new(2, 64).unwrap();
            terminal.enable_grapheme_clusters();
            if limited {
                fill_cluster_budget_except_first_cells(&mut terminal);
            }
            terminal
        };
        for split in 0..=stream.len() {
            let (mut batched, mut scalar) = (setup(), setup());
            let now = Instant::now();
            let (front, rest) = stream.as_bytes().split_at(split);
            for input in [front, rest] {
                let expected = ordinary_feed(&mut scalar, input, now);
                assert_eq!(
                    batched.feed_at(input, now).unwrap(),
                    expected.bytes,
                    "split {split}"
                );
                assert_eq!(
                    batched.frame().unwrap(),
                    scalar.frame().unwrap(),
                    "split {split}"
                );
                assert_eq!(
                    batched.unsupported_count(),
                    scalar.unsupported_count(),
                    "split {split}"
                );
            }
        }
    }
}

#[test]
fn inline_combining_marks_survive_repeat_and_history_projection() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_primary_reflow();
    terminal.feed(b"a").unwrap();
    let marks = "\u{301}\u{302}\u{36f}";
    let cluster = "a\u{301}\u{302}\u{36f}";
    assert_eq!(
        terminal.try_attach_combining_marks(marks, 'a', false),
        marks.len()
    );
    terminal.feed(b"\x1b[b\r\nnext\r\n").unwrap();
    let raw = terminal.history_page(0, 1).unwrap();
    assert_eq!(raw.cluster_text(0, 0), Some(cluster));
    assert_eq!(raw.cluster_text(0, 1), Some(cluster));

    terminal.resize(2, 1).unwrap();
    let layout = terminal.history_layout().unwrap();
    let first = terminal.projected_history_page(&layout, 0, 2).unwrap();
    assert_eq!(first.cluster_text(0, 0), Some(cluster));
    assert_eq!(first.cluster_text(1, 0), Some(cluster));
}

#[test]
fn complete_emoji_and_space_match_separate_writes_across_feed_boundaries() {
    let mut witness = Terminal::new(2, 8).unwrap();
    witness.enable_grapheme_clusters();
    assert_eq!(
        witness.try_print_complete_emoji("👩\u{200d}💻 👩\u{200d}🔬", '👩', true, false),
        Some(("👩\u{200d}💻", true))
    );
    let input = witness.graphemes.as_ref().unwrap();
    assert_eq!(input.active.unwrap().col, 2);
    assert_eq!(witness.vt.screen.last_printed_char, Some(' '));

    let mut blocked = Terminal::new(2, 8).unwrap();
    blocked.enable_grapheme_clusters();
    blocked.feed("\x1b[1;3H界\x1b[H".as_bytes()).unwrap();
    assert_eq!(
        blocked.try_print_complete_emoji("👩\u{200d}💻 👩\u{200d}🔬", '👩', true, false),
        Some(("👩\u{200d}💻", false))
    );
    assert_eq!(blocked.frame().unwrap().rows()[0].cells[2].character, '界');

    let stream = concat!(
        "\x1b7\x1b[1;4H\x1b8👩\u{200d}💻 👩\u{200d}🔬 \u{301}\x1b[b\x1b[6n\r\n",
        "👩\u{200d}💻 \u{fe0e}👩\u{200d}🔬 \u{fe0f}👩\u{200d}💻 \u{200d}👩\u{200d}🔬\r\nlast",
    );
    for (columns, setup, track_spaces, underline_colors) in [
        (
            14,
            b"\x1b[1;3;48;2;1;2;3m\x1b[1\"q".as_slice(),
            false,
            false,
        ),
        (
            14,
            b"\x1b]8;;https://example.test/\x07".as_slice(),
            true,
            false,
        ),
        (4, b"", false, false),
        (14, b"\x1b[4;58;5;33m", true, true),
        (14, b"\x1b[?1049h", false, false),
    ] {
        let setup = || {
            let mut t = Terminal::new(2, columns).unwrap();
            t.enable_grapheme_clusters();
            t.enable_hyperlinks(|_, _| true);
            if track_spaces {
                t.track_printed_spaces();
            }
            if underline_colors {
                t.enable_underline_colors();
            }
            t.feed(setup).unwrap();
            t
        };
        for split in 0..=stream.len() {
            let (mut fast, mut scalar) = (setup(), setup());
            let now = Instant::now();
            let (front, rest) = stream.as_bytes().split_at(split);
            for bytes in [front, rest] {
                let reply = ordinary_feed(&mut scalar, bytes, now);
                assert_eq!(fast.feed_at(bytes, now).unwrap(), reply.bytes);
                assert_eq!(
                    fast.frame().unwrap(),
                    scalar.frame().unwrap(),
                    "split {split}"
                );
                assert_eq!(fast.unsupported_count(), scalar.unsupported_count());
                let mut actual = Vec::new();
                let mut expected = Vec::new();
                fast.write_retained_text(&mut actual).unwrap();
                scalar.write_retained_text(&mut expected).unwrap();
                assert_eq!(actual, expected, "split {split}");
            }
        }
    }
}

#[test]
fn cached_emoji_pair_preserves_archive_and_streaming_state() {
    let heart = "♥\u{fe0f}";
    let technologist = "👩\u{200d}💻";
    let pair = "♥\u{fe0f} 👩\u{200d}💻";
    let input = format!("{pair} ✌\u{fe0f}");
    let mut witness = Terminal::new(2, 12).unwrap();
    witness.enable_grapheme_clusters();
    witness
        .feed(format!("{heart}x{technologist}x\x1b[2;1H").as_bytes())
        .unwrap();
    assert_eq!(
        witness.try_print_complete_emoji(&input, '♥', true, false),
        Some((pair, true))
    );
    let frame = witness.frame().unwrap();
    assert_eq!(frame.cursor().col, 6);
    assert_eq!(frame.cluster_text(1, 0), Some(heart));
    assert_eq!(frame.cluster_text(1, 3), Some(technologist));
    assert_eq!(witness.graphemes.as_ref().unwrap().active.unwrap().col, 5);

    let mut shared_bucket = Terminal::new(2, 12).unwrap();
    shared_bucket.enable_grapheme_clusters();
    let scientist = "👩\u{200d}🔬";
    shared_bucket
        .feed(format!("{technologist}x{scientist}x\x1b[2;1H").as_bytes())
        .unwrap();
    let pair_in_one_bucket = format!("{scientist} {technologist}");
    let input = format!("{pair_in_one_bucket} ✌\u{fe0f}");
    assert_eq!(
        shared_bucket.try_print_complete_emoji(&input, '👩', true, false),
        Some((pair_in_one_bucket.as_str(), true))
    );
    let cache = &shared_bucket.graphemes.as_ref().unwrap().cache;
    let bucket = &cache.emoji[cache.emoji_bucket('👩')];
    assert_eq!(bucket[0].as_ref().unwrap().text.as_ref(), technologist);
    assert_eq!(bucket[1].as_ref().unwrap().text.as_ref(), scientist);

    let mut budgeted = Terminal::new(2, 80).unwrap();
    budgeted.enable_grapheme_clusters();
    budgeted
        .feed(format!("{technologist}x{scientist}x\x1b[2;51H").as_bytes())
        .unwrap();
    // Leave 14 bytes in the row, enough for either cached emoji alone.
    for column in 0..48 {
        let text = format!("é{}", "\u{301}".repeat(if column < 47 { 31 } else { 24 }));
        budgeted.vt.screen.grid.get_mut(1, column).character = 'é';
        budgeted
            .vt
            .screen
            .grid
            .set_cluster_text(1, column, &text)
            .unwrap();
    }
    assert_eq!(
        budgeted.try_print_complete_emoji(&input, '👩', true, false),
        Some((scientist, true))
    );
    assert_eq!(budgeted.frame().unwrap().cursor().col, 53);
    assert_eq!(budgeted.frame().unwrap().cluster_text(1, 53), None);

    for columns in [6, 7, 12, 40] {
        let setup = || {
            let mut terminal = Terminal::new(3, columns).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.enable_hyperlinks(|_, _| true);
            terminal
                .feed(b"\x1b[1;3;48;2;1;2;3m\x1b[1\"q\x1b]8;;https://example.test/\x07")
                .unwrap();
            terminal
        };
        let stream = format!(
            "{heart}x{technologist}x\r\n{pair} \u{301}\x1b[b\x1b[6n\r\n{pair} \u{200d}\r\nlast"
        );
        for split in 0..=stream.len() {
            let (mut fast, mut scalar) = (setup(), setup());
            let now = Instant::now();
            let (front, rest) = stream.as_bytes().split_at(split);
            for bytes in [front, rest] {
                let reply = ordinary_feed(&mut scalar, bytes, now);
                assert_eq!(fast.feed_at(bytes, now).unwrap(), reply.bytes);
                assert_eq!(
                    fast.frame().unwrap(),
                    scalar.frame().unwrap(),
                    "split {split}"
                );
                assert_eq!(fast.unsupported_count(), scalar.unsupported_count());
                let (mut actual, mut expected) = (Vec::new(), Vec::new());
                fast.write_retained_text(&mut actual).unwrap();
                scalar.write_retained_text(&mut expected).unwrap();
                assert_eq!(actual, expected, "split {split}");
            }
        }
    }
}

#[test]
fn three_cached_emoji_preserve_hit_order_and_repeat() {
    let heart = "♥\u{fe0f}";
    let technologist = "👩\u{200d}💻";
    let scientist = "👩\u{200d}🔬";
    let joined = format!("{technologist} {heart} {scientist}");
    let warm = format!("{heart}x{scientist}x{technologist}x\x1b[2;1H");
    let setup = || {
        let mut terminal = Terminal::new(2, 12).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.feed(warm.as_bytes()).unwrap();
        terminal
    };
    let text = format!("{joined} ✌\u{fe0f}");
    let mut direct = setup();
    assert_eq!(
        direct.try_print_complete_emoji(&text, '👩', true, false),
        Some((joined.as_str(), true))
    );
    assert_eq!(direct.frame().unwrap().cursor().col, 9);
    assert_eq!(direct.frame().unwrap().cluster_text(1, 6), Some(scientist));
    let cache = &direct.graphemes.as_ref().unwrap().cache;
    let bucket = &cache.emoji[cache.emoji_bucket('👩')];
    assert_eq!(bucket[0].as_ref().unwrap().text.as_ref(), scientist);
    assert_eq!(bucket[1].as_ref().unwrap().text.as_ref(), technologist);

    for hits in [
        [technologist, technologist, scientist],
        [technologist, scientist, technologist],
        [technologist, scientist, scientist],
    ] {
        let mut terminal = setup();
        let joined = hits.join(" ");
        let text = format!("{joined} ✌\u{fe0f}");
        assert_eq!(
            terminal.try_print_complete_emoji(&text, '👩', true, false),
            Some((joined.as_str(), true))
        );
        let cache = &terminal.graphemes.as_ref().unwrap().cache;
        let bucket = &cache.emoji[cache.emoji_bucket('👩')];
        assert_eq!(bucket[0].as_ref().unwrap().text.as_ref(), hits[2]);
    }

    let pair = format!("{technologist} {heart}");
    let mut blocked = setup();
    blocked.feed("\x1b[2;9H界\x1b[2;1H".as_bytes()).unwrap();
    assert_eq!(
        blocked.try_print_complete_emoji(&text, '👩', true, false),
        Some((pair.as_str(), true))
    );
    assert_eq!(blocked.frame().unwrap().rows()[1].cells[8].character, '界');

    let mut budgeted = Terminal::new(2, 80).unwrap();
    budgeted.enable_grapheme_clusters();
    budgeted.feed(warm.as_bytes()).unwrap();
    budgeted.feed(b"\x1b[2;51H").unwrap();
    // The row has 22 annotation bytes left. The first two clusters use 17
    // bytes together, and the third cluster would exceed the row budget.
    for col in 0..48 {
        let prefix = format!("é{}", "\u{301}".repeat(if col < 47 { 31 } else { 20 }));
        budgeted.vt.screen.grid.get_mut(1, col).character = 'é';
        budgeted
            .vt
            .screen
            .grid
            .set_cluster_text(1, col, &prefix)
            .unwrap();
    }
    assert_eq!(
        budgeted.try_print_complete_emoji(&text, '👩', true, false),
        Some((pair.as_str(), true))
    );
    assert_eq!(budgeted.frame().unwrap().cursor().col, 56);
    assert_eq!(budgeted.frame().unwrap().cluster_text(1, 56), None);

    let stream = format!("{joined} \u{301}\x1b[b\x1b[6n\r\n{text}\r\nlast");
    for split in 0..=stream.len() {
        let (mut fast, mut scalar) = (setup(), setup());
        let (front, rest) = stream.as_bytes().split_at(split);
        let now = Instant::now();
        for bytes in [front, rest] {
            let expected = ordinary_feed(&mut scalar, bytes, now);
            assert_eq!(fast.feed_at(bytes, now).unwrap(), expected.bytes);
            assert_eq!(
                fast.frame().unwrap(),
                scalar.frame().unwrap(),
                "split {split}"
            );
            assert_eq!(
                fast.history_retained_bytes(),
                scalar.history_retained_bytes()
            );
            assert_eq!(fast.unsupported_count(), scalar.unsupported_count());
            let (mut actual, mut expected) = (Vec::new(), Vec::new());
            fast.write_retained_text(&mut actual).unwrap();
            scalar.write_retained_text(&mut expected).unwrap();
            assert_eq!(actual, expected, "split {split}");
        }
    }
}

#[test]
fn cached_emoji_runs_preserve_layout_and_underline_color_at_every_split() {
    const TECHNOLOGIST: &str = "👩\u{200d}💻";
    const SCIENTIST: &str = "👩\u{200d}🔬";
    const HEART: &str = "♥\u{fe0f}";
    let groups = [
        TECHNOLOGIST,
        HEART,
        SCIENTIST,
        HEART,
        TECHNOLOGIST,
        HEART,
        SCIENTIST,
    ];
    let joined = groups.join(" ");
    let text = format!("{joined} ✌\u{fe0f}");
    let setup = || {
        let mut terminal = Terminal::new(3, 80).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal.track_printed_spaces();
        let warmup = format!("{TECHNOLOGIST}x{SCIENTIST}x{HEART}x\x1b[58;5;33mZ\x1b[59m\x1b[3;1H");
        terminal.feed(warmup.as_bytes()).unwrap();
        terminal
    };

    let mut terminal = setup();
    assert_eq!(
        terminal.try_print_complete_emoji(&text, '👩', true, false),
        Some((joined.as_str(), true))
    );
    assert_eq!(terminal.frame().unwrap().cursor().col, 3 * groups.len());
    let cache = &terminal.graphemes.as_ref().unwrap().cache;
    assert_eq!(
        cache.emoji[cache.emoji_bucket('👩')][0]
            .as_ref()
            .unwrap()
            .text
            .as_ref(),
        SCIENTIST
    );
    assert!(terminal.vt.screen.grid.underline_colors(2).is_empty());

    let mut wide_neighbor = setup();
    wide_neighbor
        .feed("\x1b[3;12H界\x1b[3;1H".as_bytes())
        .unwrap();
    let prefix = groups[..3].join(" ");
    assert_eq!(
        wide_neighbor.try_print_complete_emoji(&text, '👩', true, false),
        Some((prefix.as_str(), true))
    );
    assert_eq!(
        wide_neighbor.frame().unwrap().rows()[2].cells[11].character,
        '界'
    );

    let mut colored = setup();
    colored.feed(b"\x1b[58;5;33m").unwrap();
    assert_eq!(
        colored.try_print_complete_emoji(&text, '👩', true, false),
        Some((TECHNOLOGIST, false))
    );
    assert_eq!(
        colored.vt.screen.grid.underline_colors(2)[0],
        Color::Indexed(33)
    );
    assert_eq!(colored.vt.screen.cursor_col, 2);

    let stream = format!("{joined} \u{301}\x1b[b\x1b[6n\r\n{text}\r\nlast");
    for split in 0..=stream.len() {
        let (mut fast, mut scalar) = (setup(), setup());
        scalar.vt.parser.set_ascii_batching(false);
        let now = Instant::now();
        let (front, back) = stream.as_bytes().split_at(split);
        for bytes in [front, back] {
            let expected = ordinary_feed(&mut scalar, bytes, now);
            assert_eq!(fast.feed_at(bytes, now).unwrap(), expected.bytes);
            assert_eq!(
                fast.frame().unwrap(),
                scalar.frame().unwrap(),
                "split {split}"
            );
            assert_eq!(
                fast.history_retained_bytes(),
                scalar.history_retained_bytes()
            );
            assert_eq!(fast.unsupported_count(), scalar.unsupported_count());
            let (mut actual, mut expected) = (Vec::new(), Vec::new());
            fast.write_retained_text(&mut actual).unwrap();
            scalar.write_retained_text(&mut expected).unwrap();
            assert_eq!(actual, expected, "split {split}");
        }
    }
}

#[test]
fn cached_final_emoji_uses_only_complete_controls_that_clear_repeat() {
    const EMOJI: &str = "👩\u{200d}💻";
    let setup = || {
        let mut terminal = Terminal::new(3, 40).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal
            .feed(format!("{EMOJI}x\x1b[2;1H").as_bytes())
            .unwrap();
        terminal
    };
    let mut witness = setup();
    assert_eq!(
        witness.try_print_complete_emoji(EMOJI, '👩', true, false),
        None
    );
    assert_eq!(
        witness.try_print_complete_emoji(EMOJI, '👩', true, true),
        Some((EMOJI, false))
    );
    assert_eq!(witness.frame().unwrap().cluster_text(1, 0), Some(EMOJI));

    let stream =
        format!("{EMOJI}\x1b[b\x1b[6n\r\n{EMOJI}\x1b[0m\x1b[2b\x1b[6n\r\n{EMOJI}\r\n\x1b[b\x1b[6n");
    for split in 0..=stream.len() {
        let (mut fast, mut scalar) = (setup(), setup());
        scalar.vt.parser.set_ascii_batching(false);
        let now = Instant::now();
        let (front, back) = stream.as_bytes().split_at(split);
        for bytes in [front, back] {
            let expected = ordinary_feed(&mut scalar, bytes, now);
            assert_eq!(
                fast.feed_at(bytes, now).unwrap(),
                expected.bytes,
                "split {split}"
            );
            assert_eq!(
                fast.frame().unwrap(),
                scalar.frame().unwrap(),
                "split {split}"
            );
            assert_eq!(
                fast.history_retained_bytes(),
                scalar.history_retained_bytes()
            );
            assert_eq!(fast.unsupported_count(), scalar.unsupported_count());
            let (mut actual, mut expected) = (Vec::new(), Vec::new());
            fast.write_retained_text(&mut actual).unwrap();
            scalar.write_retained_text(&mut expected).unwrap();
            assert_eq!(actual, expected, "split {split}");
        }
    }
}

#[test]
fn cold_final_emoji_preserves_control_and_streaming_boundaries() {
    let setup = || {
        let mut terminal = Terminal::new(3, 16).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal
    };
    let glyph = "👩\u{200d}🔬";
    let mut witness = setup();
    assert_eq!(
        witness.try_print_complete_emoji(glyph, '👩', true, false),
        None
    );
    assert_eq!(
        witness.try_print_complete_emoji(glyph, '👩', true, true),
        Some((glyph, false))
    );
    let cache = &witness.graphemes.as_ref().unwrap().cache;
    let entry = cache.emoji[cache.emoji_bucket('👩')][0].as_ref().unwrap();
    assert_eq!(entry.following, None);
    assert_eq!(entry.match_prefix(&format!("{glyph}\u{301}"), false), None);

    for glyph in [
        "👩\u{200d}🔬",
        "🧑🏽\u{200d}🚒",
        "👨\u{200d}👩\u{200d}👧\u{200d}👦",
        "☝🏼",
        "🇨🇳",
        "🏳\u{fe0f}\u{200d}🌈\u{fe0e}",
        "👍🏽\u{301}",
        "♥\u{fe0f}",
    ] {
        for close in ["\x1b[0m\x1b[b\r\n", "\r\n\x1b[b", "\u{301}\x1b[b\r\n"] {
            let stream = format!("\x1b[2;15H\x1b[38;5;33m{glyph}{close}\x1b[6nlast\r\n");
            for split in 0..=stream.len() {
                let (mut fast, mut scalar) = (setup(), setup());
                scalar.vt.parser.set_ascii_batching(false);
                let now = Instant::now();
                let (front, back) = stream.as_bytes().split_at(split);
                for bytes in [front, back] {
                    let expected = ordinary_feed(&mut scalar, bytes, now);
                    assert_eq!(fast.feed_at(bytes, now).unwrap(), expected.bytes);
                    assert_eq!(
                        fast.frame().unwrap(),
                        scalar.frame().unwrap(),
                        "{glyph:?} {close:?} split {split}"
                    );
                    assert_eq!(
                        fast.history_retained_bytes(),
                        scalar.history_retained_bytes()
                    );
                    assert_eq!(fast.unsupported_count(), scalar.unsupported_count());
                    let (mut actual, mut expected) = (Vec::new(), Vec::new());
                    fast.write_retained_text(&mut actual).unwrap();
                    scalar.write_retained_text(&mut expected).unwrap();
                    assert_eq!(actual, expected, "{glyph:?} {close:?} split {split}");
                }
            }
        }
    }
}

#[test]
fn complete_emoji_preserves_streaming_width_boundaries_and_repeat() {
    let mut witness = Terminal::new(2, 12).unwrap();
    witness.enable_grapheme_clusters();
    assert_eq!(
        witness
            .try_print_complete_emoji("♥\u{fe0f}X", '♥', false, false)
            .map(|(cluster, _)| cluster),
        Some("♥\u{fe0f}")
    );
    assert!(witness.vt.screen.grid.get(0, 1).flags.wide_continuation());
    assert_eq!(
        witness
            .try_print_complete_emoji("♥\u{fe0f}", '♥', false, false)
            .map(|(cluster, _)| cluster),
        None
    );
    assert_eq!(
        witness
            .try_print_complete_emoji("♥\u{fe0f}\u{301}", '♥', false, false)
            .map(|(cluster, _)| cluster),
        None
    );

    let stream = concat!(
        "♥\u{fe0f}x🏳\u{fe0f}\u{200d}🌈👍🏽🇨🇳 ",
        "👩\u{200d}💻\x1b[b✌\u{fe0e}x\r\n",
        "👨\u{200d}👩\u{200d}👧 #\u{fe0f}\u{20e3}💻\u{200d}r\x1b[6n",
        "\r\n👩\u{200d}💻\u{200b}\x1b[2b👩\u{200d}💻é\x1b[b\x1b[6n",
    );
    for (cols, mode, fill) in [
        (5, "", false),
        (12, "", false),
        (8, "\x1b[?7l", false),
        (8, "\x1b[4h\x1b[?69h\x1b[2;7s", false),
        (12, "\x1b*0\x1bN", false),
        (64, "\x1b[51G", true),
    ] {
        let setup = || {
            let mut terminal = Terminal::new(2, cols).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.enable_underline_colors();
            if fill {
                fill_cluster_budget_except_first_cells(&mut terminal);
            }
            terminal.feed(b"\x1b[4;58;5;12m").unwrap();
            terminal.feed(mode.as_bytes()).unwrap();
            terminal
        };
        for split in 0..=stream.len() {
            let (mut fast, mut scalar) = (setup(), setup());
            let now = Instant::now();
            let (head, tail) = stream.as_bytes().split_at(split);
            for bytes in [head, tail] {
                let expected = ordinary_feed(&mut scalar, bytes, now);
                assert_eq!(
                    fast.feed_at(bytes, now).unwrap(),
                    expected.bytes,
                    "{cols} {split}"
                );
                assert_eq!(
                    fast.frame().unwrap(),
                    scalar.frame().unwrap(),
                    "{cols} {split}"
                );
                assert_eq!(
                    fast.unsupported_count(),
                    scalar.unsupported_count(),
                    "{cols} {split}"
                );
                assert_eq!(
                    fast.history_retained_bytes(),
                    scalar.history_retained_bytes(),
                    "{cols} {split}"
                );
            }
        }
    }
}

#[test]
fn complete_emoji_cache_rechecks_changed_boundaries() {
    let mut terminal = Terminal::new(2, 64).unwrap();
    terminal.enable_grapheme_clusters();
    let cases = [
        ("👩\u{200d}X", "👩\u{200d}"),
        ("👩\u{200d}💻X", "👩\u{200d}💻"),
        ("👩\u{200d}X", "👩\u{200d}"),
        ("👩\u{200d}💻Y", "👩\u{200d}💻"),
        ("👩\u{200d}💻ζ", "👩\u{200d}💻"),
        ("👩\u{200d}💻\u{301}X", "👩\u{200d}💻\u{301}"),
        ("👩\u{200d}🚀X", "👩\u{200d}🚀"),
    ];
    for (case, (span, expected)) in cases.into_iter().enumerate() {
        assert_eq!(
            terminal
                .try_print_complete_emoji(span, '👩', false, false)
                .map(|(cluster, _)| cluster),
            Some(expected)
        );
        assert_eq!(
            terminal.vt.screen.grid.cluster_text(0, case * 2),
            Some(expected)
        );
    }
    // Finding the cached bytes alone does not prove a stream-end boundary.
    assert_eq!(
        terminal
            .try_print_complete_emoji(cases[6].1, '👩', false, false)
            .map(|(cluster, _)| cluster),
        None
    );
}

#[test]
fn complete_emoji_cache_checks_the_entire_prefix() {
    for (original, changed) in [
        ("♥\u{fe0f}", "♥\u{fe0e}"),
        ("🇨🇳", "🇨🇭"),
        ("👩\u{200d}💻", "👩\u{200d}🔬"),
        ("👩🏽\u{200d}💻", "👩🏾\u{200d}💻"),
        (
            "👨\u{200d}👩\u{200d}👧\u{200d}👦",
            "👨\u{200d}👩\u{200d}👦\u{200d}👦",
        ),
    ] {
        let cached = CompleteEmoji {
            text: ClusterText::short(original).unwrap_or_else(|| Arc::<str>::from(original).into()),
            following: Some('X'),
            simple_tail: true,
            paint: CompleteEmojiPaint::Wide,
        };
        assert_eq!(
            cached.match_prefix(&format!("{original}X"), false),
            Some(Some('X'))
        );
        assert_eq!(cached.match_prefix(&format!("{changed}X"), false), None);
        assert_eq!(cached.match_prefix(original, false), None);
        assert_eq!(cached.match_prefix(original, true), Some(None));
        assert_eq!(cached.match_prefix(changed, true), None);
    }
}

#[test]
fn completed_emoji_inline_boundary_preserves_held_frames() {
    let mut terminal = Terminal::new(2, 36).unwrap();
    terminal.enable_grapheme_clusters();
    let mut retained = Vec::new();
    for text in ["♥️", "🇨🇭", "👩🏽‍🔬", "👨‍👩‍👧‍👦", "👩🏽‍🔬"]
    {
        terminal.feed(b"\x1b[H").unwrap();
        let input = format!("{text}X");
        let base = text.chars().next().unwrap();
        assert_eq!(
            terminal.try_print_complete_emoji(&input, base, false, false),
            Some((text, false))
        );
        let row = terminal.vt.screen.grid.row_annotations(0).unwrap();
        assert_eq!(
            row.shared_text(0).is_none(),
            text.len() < size_of::<Arc<str>>()
        );
        retained.push((terminal.frame().unwrap(), text));
    }
    for (frame, text) in retained {
        assert_eq!(frame.cluster_text(0, 0), Some(text));
    }
}

#[test]
fn complete_emoji_overwrite_preserves_annotation_charge_and_held_frames() {
    let setup = || {
        let mut terminal = Terminal::new(2, 36).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal
            .feed("  ♥\u{fe0f} ☔\u{fe0f} 👩\u{200d}💻 🇨🇳 ✌🏽".as_bytes())
            .unwrap();
        terminal.feed(b"\x1b[1;1H\x1b[4;58;5;6m").unwrap();
        terminal
    };
    let mut witness = setup();
    assert_eq!(
        witness
            .try_print_complete_emoji("♥\u{fe0f}X", '♥', false, false)
            .map(|(cluster, _)| cluster),
        Some("♥\u{fe0f}")
    );
    assert_eq!(
        witness
            .try_print_complete_emoji("👩\u{200d}🔬X", '👩', false, false)
            .map(|(cluster, _)| cluster),
        Some("👩\u{200d}🔬")
    );

    let repaint = "⌚♥\u{fe0f}X☔\u{fe0f} 👩\u{200d}🔬X🇨🇭\x1b[b\r\nnext\r\n";
    for hold_frame in [false, true] {
        for split in 0..=repaint.len() {
            let (mut fast, mut scalar) = (setup(), setup());
            let old = hold_frame.then(|| (fast.frame().unwrap(), scalar.frame().unwrap()));
            let now = Instant::now();
            let (head, tail) = repaint.as_bytes().split_at(split);
            for bytes in [head, tail] {
                let expected = ordinary_feed(&mut scalar, bytes, now);
                assert_eq!(fast.feed_at(bytes, now).unwrap(), expected.bytes, "{split}");
                let (a, b) = (fast.frame().unwrap(), scalar.frame().unwrap());
                assert_eq!(a, b, "{split}");
                assert_eq!(
                    a.retained_delivery_bytes(),
                    b.retained_delivery_bytes(),
                    "{split}"
                );
                assert_eq!(
                    fast.history_retained_bytes(),
                    scalar.history_retained_bytes(),
                    "{split}"
                );
            }
            if let Some((a, b)) = old {
                assert_eq!(a, b, "{split}");
                assert_eq!(a.cluster_text(0, 2), Some("♥\u{fe0f}"));
            }
        }
    }
}

#[test]
fn repeated_emoji_keeps_shared_annotation_when_rendition_changes() {
    let mut terminal = Terminal::new(2, 36).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.feed("\x1b[38;2;10;20;30m👩🏽‍🔬A".as_bytes()).unwrap();
    let previous = terminal.frame().unwrap();
    let annotations = terminal.vt.screen.grid.row_annotations(0).unwrap().clone();
    terminal
        .feed("\x1b[H\x1b[38;2;40;50;60m👩🏽‍🔬A".as_bytes())
        .unwrap();
    let current = terminal.frame().unwrap();
    assert!(Arc::ptr_eq(
        terminal.vt.screen.grid.row_annotations(0).unwrap(),
        &annotations
    ));
    assert_eq!(previous.cluster_text(0, 0), Some("👩🏽‍🔬"));
    assert_eq!(current.cluster_text(0, 0), previous.cluster_text(0, 0));
    assert_eq!(
        previous.rows()[0].cells[0].foreground,
        Color::Rgb(10, 20, 30)
    );
    assert_eq!(
        current.rows()[0].cells[0].foreground,
        Color::Rgb(40, 50, 60)
    );
    assert_eq!(
        previous.retained_delivery_bytes(),
        current.retained_delivery_bytes()
    );
}

#[test]
fn mixed_style_archive_matches_legacy_through_copy_search_and_projection() {
    compare_archive_to_legacy("NOTICE with a sample", 3);
}

#[test]
fn wide_palette_matches_legacy_through_copy_search_and_projection() {
    compare_archive_to_legacy("NOTICE 倉庫 e\u{301} 👩\u{200d}💻 sample", 4);
}

fn compare_archive_to_legacy(message: &str, codec_version: u8) {
    use crate::ScrollbackContent;

    fn compare_pages(actual: &HistoryPage, expected: &HistoryPage) {
        assert_eq!(actual.row_count, expected.row_count);
        assert_eq!(actual.text, expected.text);
        assert_eq!(
            actual.copy_offsets_utf16().unwrap(),
            expected.copy_offsets_utf16().unwrap()
        );
        for row in 0..actual.row_count {
            assert_eq!(actual.row(row), expected.row(row));
            assert_eq!(
                actual.underline_color_runs(row),
                expected.underline_color_runs(row)
            );
            let line = actual.row(row).unwrap();
            for (column, cell) in line.cells.iter().enumerate() {
                assert_eq!(
                    actual.cluster_text(row, column),
                    expected.cluster_text(row, column)
                );
                if !cell.hyperlink_id.is_none() {
                    assert_eq!(
                        actual.hyperlink_target(cell.hyperlink_id),
                        expected.hyperlink_target(cell.hyperlink_id)
                    );
                }
            }
        }
        assert_eq!(
            actual
                .selection_text(0, 2, actual.row_count - 1, 4)
                .unwrap(),
            expected
                .selection_text(0, 2, expected.row_count - 1, 4)
                .unwrap()
        );
    }

    let terminal = || {
        let mut terminal = Terminal::new(3, 72).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal.enable_hyperlinks(|_, _| true);
        terminal.enable_primary_reflow();
        let output = format!(concat!(
            "worker wrote \x1b]8;;https://example.test/notice\x1b\\",
            "\x1b[1;4;38;2;173;122;51;58;2;10;20;30m{message}",
            "\x1b[0m\x1b]8;;\x1b\\ styled response ended here with a longer plain tail and e\u{301}  \r\n",
            "flush one\r\nflush two\r\nflush three\r\nflush four\r\n",
        ), message = message);
        terminal.feed(output.as_bytes()).unwrap();
        terminal
    };
    let mut actual = terminal();
    let mut expected = terminal();
    let archived = expected.history.iter().position(|line| {
        matches!(line.content(), ScrollbackContent::Encoded(bytes) if bytes.starts_with(&[0, b'S', codec_version]))
    }).expect("Hosted history retained a compact row");
    let original = &expected.history[archived];
    assert!(original.is_wrapped);
    assert_eq!(original.synthetic_copy_suffix_start(), None);
    let mut legacy = ScrollbackLine::compress(&original.decompress(), original.is_wrapped);
    legacy.set_raw_row_id(original.raw_row_id());
    legacy.attach_decorations(
        original.underline_color_runs().to_vec(),
        original.row_annotations().cloned(),
    );
    legacy.include_reflow_columns(original.reflow_content_len());
    assert!(expected.history.replace(archived, legacy).is_some());
    assert!(actual.history_retained_bytes() < expected.history_retained_bytes());

    let page = actual.history_page(0, 16).unwrap();
    assert!(page.text.contains("sample styled"));
    assert_eq!(
        page.underline_color(archived, 15),
        Some(Color::Rgb(10, 20, 30))
    );
    let id = page.row(archived).unwrap().cells[15].hyperlink_id;
    assert_eq!(
        page.hyperlink_target(id),
        Some("https://example.test/notice")
    );
    compare_pages(&page, &expected.history_page(0, 16).unwrap());

    let search = |terminal: &Terminal| {
        use crate::history_search::{HistorySearch, HistorySearchProgress};
        let mut search = HistorySearch::new("sample styled".into(), 8192).unwrap();
        let HistorySearchProgress::Match(found) = search.step(terminal).unwrap() else {
            panic!("search should find a match across the style boundary");
        };
        assert_eq!(&found.text[found.range.clone()], "sample styled");
        (found.offset, found.range)
    };
    assert_eq!(search(&actual), search(&expected));

    for width in [13, 96] {
        actual.resize(3, width).unwrap();
        expected.resize(3, width).unwrap();
        let layout = actual.history_layout().unwrap();
        let reference = expected.history_layout().unwrap();
        assert_eq!(layout.len(), reference.len());
        let page = actual.projected_history_page(&layout, 0, 16).unwrap();
        compare_pages(
            &page,
            &expected.projected_history_page(&reference, 0, 16).unwrap(),
        );
        for row in 0..page.row_count {
            assert_eq!(layout.anchor_at(row), reference.anchor_at(row));
        }
    }
}

fn ordinary_feed(terminal: &mut Terminal, input: &[u8], now: Instant) -> FeedReplies {
    terminal.begin_revision(terminal.revision + 1);
    let source_base = terminal
        .command_blocks
        .as_mut()
        .and_then(|blocks| blocks.begin_feed(input.len()));
    let mut replies = FeedReplies::default();
    crate::vt_state::VtState::drive(
        terminal,
        input,
        |terminal| &mut terminal.vt,
        |terminal, step| terminal.dispatch_feed_step(step, source_base, now, &mut replies),
    )
    .unwrap();
    replies
}

#[test]
fn edit_run_erase_preserves_wide_partners_wrap_and_copy_after_resize() {
    let now = Instant::now();
    for alternate in [false, true] {
        let setup = || {
            let mut term = Terminal::new(4, 8).unwrap();
            term.enable_grapheme_clusters();
            term.enable_underline_colors();
            term.track_printed_spaces();
            if alternate {
                term.feed(b"\x1b[?1049h").unwrap();
            }
            term
        };
        let (mut fast, mut ordinary) = (setup(), setup());
        for (width, text) in [
            (
                8,
                "\x1b[4;58;5;17mAB界e\u{301}XYZ9\x1b[m\x1b[1;4H\x1b[K\x1b[6n",
            ),
            (12, "\x1b[1;7H  \x1b[1;7H\x1b[0K\x1b[2;11H界\x1b[K\x1b[6n"),
            (8, "\x1b[44m\x1b[3;6H界X\x1b[3;7H\x1b[K\x1b[m\x1b[6n"),
            (16, "\x1b[H\x1b[K\x1b[2;1H\x1b[2K\x1b[4;1H\r\n\x1b[6n"),
        ] {
            fast.resize(4, width).unwrap();
            ordinary.resize(4, width).unwrap();
            let replies = ordinary_feed(&mut ordinary, text.as_bytes(), now);
            assert_eq!(fast.feed_at(text.as_bytes(), now).unwrap(), replies.bytes);
            assert_batch_state(&fast, &ordinary);
            let (mut a, mut b) = (vec![], vec![]);
            fast.write_retained_text(&mut a).unwrap();
            ordinary.write_retained_text(&mut b).unwrap();
            assert_eq!(a, b);
        }
    }
}

#[test]
fn cached_redraw_rechecks_changed_text_rendition_and_links() {
    let now = Instant::now();
    let setup = || {
        let mut term = Terminal::new(5, 48).unwrap();
        term.enable_grapheme_clusters();
        term.enable_underline_colors();
        term.enable_hyperlinks(|_, _| true);
        term.set_history_row_limit(0);
        term
    };
    let (mut fast, mut ordinary) = (setup(), setup());
    let body = "default ASCII with trailing spaces  \r\n".repeat(4);
    for control in [
        "",
        "",
        "",
        "\x1b[2;9H界",
        "\x1b[4;58;5;27m",
        "\x1b[m",
        "\x1b]8;;https://example.test/\x07",
        "\x1b]8;;\x07",
    ] {
        let packet = format!("{control}\x1b[H{body}\x1b[b\x1b[6n");
        let expected = ordinary_feed(&mut ordinary, packet.as_bytes(), now);
        assert_eq!(
            fast.feed_at(packet.as_bytes(), now).unwrap(),
            expected.bytes
        );
        assert_batch_state(&fast, &ordinary);
    }
}

#[test]
fn repaint_lines_match_scalar_with_margins_capture_and_split_controls() {
    let long = "0123456789 ABCDEFGHIJKLMNOPQRSTU"; // 32 columns
    let exact = format!("{long}   #");
    let rows = format!("{long}\r\n{exact}\r\n{long}  \r\n{exact}\r\n");
    let stream = format!(
        concat!(
            "\x1b[3;31H界界\x1b[4;9He\u{301}\x1b[H\x1b[4;58;5;33m{0}\x1b[m\x1b[6n",
            "\x1b[H{0}\x1b[H{0}\x1b[H{0}\x1b[b\x1b[6n",
            "\x1b[2;4r\x1b[?6h{0}\x1b[?6l\x1b[r\x1b[?69h\x1b[2;35s{0}\x1b[?69l",
            "\x1b[H\x1b[4h{0}\x1b[4l\x1b(0{0}\x1b(B\x1b[6n",
            "\x1b]133;A\x07$ \x1b]133;B\x07run\r\n\x1b]133;C;id=one;cmdline_url=run\x07",
            "{0}𠀀界𰀀㐀\r\n\x1b[?1049h{0}\x1b[6n\x1b[?1049l{0}\x1b]133;D;0;id=one\x07"
        ),
        rows
    );
    let now = Instant::now();
    for chunk in [1, 31, 34, 36, 37, 67, 71, 97, 143, 513, stream.len()] {
        let setup = || {
            let mut term = Terminal::new(5, 36).unwrap();
            term.enable_grapheme_clusters();
            term.enable_underline_colors();
            term.enable_primary_reflow();
            term.observe_command_blocks();
            term
        };
        let (mut fast, mut scalar) = (setup(), setup());
        scalar.vt.parser.set_ascii_batching(false);
        for part in stream.as_bytes().chunks(chunk) {
            let reply = ordinary_feed(&mut scalar, part, now);
            assert_eq!(fast.feed_at(part, now).unwrap(), reply.bytes);
            assert_batch_state(&fast, &scalar);
        }
        let a = &fast.completed_command_blocks().unwrap()[0];
        let b = &scalar.completed_command_blocks().unwrap()[0];
        assert!(a.output.is_ok());
        assert_eq!(a.output, b.output);
        assert_eq!(a.output_source, b.output_source);
        assert_eq!(a.output_annotations, b.output_annotations);
    }
}

#[test]
fn interleaved_cursor_sgr_and_wide_cells_match_scalar_at_every_cut() {
    let stream = concat!(
        "\x1b[4;58;5;33m界界\x1b[H\x1b[31m9\x1b[0m\x1b[4G \x1b[21m#\x1b[4m*\x1b[6n",
        "\x1b[2;3H\x1b[91m𠀁界㐀𰀁\u{301}\x1b[38m\x1b[2C\x1b[44m9\x1b[K\x1b[m",
        "\x1b[H\x1b[1m12\x1b[22m3\x1b[4:3m7\x1b[48;5;79m \x1b[K\x1b[m\x1b[b",
        "\x1b[3;1H\x1b[31m8\u{fe0f}\u{20e3}\x1b[1D4\x1b[?25l\x1b[6n"
    )
    .as_bytes();
    let now = Instant::now();
    for split in 0..=stream.len() {
        let setup = || {
            let mut t = Terminal::new(4, 16).unwrap();
            t.enable_grapheme_clusters();
            t.enable_underline_colors();
            t.track_printed_spaces();
            t
        };
        let (mut fast, mut scalar) = (setup(), setup());
        scalar.vt.parser.set_ascii_batching(false);
        for part in [&stream[..split], &stream[split..]] {
            let reply = ordinary_feed(&mut scalar, part, now);
            assert_eq!(fast.feed_at(part, now).unwrap(), reply.bytes);
            assert_batch_state(&fast, &scalar);
        }
    }
}

#[test]
fn cursor_runs_match_ordinary_dispatch_at_every_split() {
    let stream = concat!(
        "\x1b[H0\x1b[C1\x1b[D2\x1b[3B#\x1b[A*\x1b[Eabc\x1b[2Fq\x1b[Gz\x1b[d!\x1b[f",
        "\x1b[;9H42\x1b[2;f8\x1b[0;0H123456789012\x1b[1D9\x1b[b\x1b[6n",
        "\x1b[;H1\u{fe0f}\u{20e3}\x1b[002;001H界\x1b[2;2H5\x1b[3;3H\x1b[6n",
        "\x1b[4;58;5;33m\x1b[4;1H##\x1b[;6f*\x1b[1A7\x1b[0m",
        "\x1b[?69h\x1b[3;10s\x1b[2;4r\x1b[?6h\x1b[H12345678\x1b[3D9\x1b[999G\x1b[6n",
        "\x1b[4h\x1b[H5\x1b[C6\x1b[4l\x1b(0\x1b[Hqq\x1b[Cq\x1b(B",
        "\x1b[H123\x1b[K\x1b[4Gxxx\x1b[1K\x1b[H4\x1b[2K\x1b[1;1H#\x1b[?K\x1b[6n",
        "\x1b[1:2H\x1b[3;4;5H\x1b[0001G\x1b[1\n;2H\x1b[3$H\x1b[6n",
        "\x1b[?6l\x1b[?69l\x1b[r\x1b]133;A\x07$ \x1b]133;B\x07cmd\r\n",
        "\x1b]133;C;id=one;cmdline_url=cmd\x07before\x1b[?1049h",
        "\x1b[2;3H012\x1b[5G3\x1b[H\x1b[6n\x1b[?1049lafter\x1b]133;D;0;id=one\x07",
        "\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=two;cmdline_url=cmd\x07",
        "text\x1b[H12\x1b[1A\x1b[6n\x1b]133;D;0;id=two\x07"
    )
    .as_bytes();
    let now = Instant::now();
    for split in 0..=stream.len() {
        let setup = || {
            let mut term = Terminal::new(4, 12).unwrap();
            term.enable_grapheme_clusters();
            term.enable_underline_colors();
            term.observe_command_blocks();
            term
        };
        let (mut actual, mut expected) = (setup(), setup());
        for part in [&stream[..split], &stream[split..]] {
            let reply = ordinary_feed(&mut expected, part, now);
            assert_eq!(
                actual.feed_at(part, now).unwrap(),
                reply.bytes,
                "split {split}"
            );
            assert_eq!(
                actual.frame().unwrap(),
                expected.frame().unwrap(),
                "split {split}"
            );
            assert_eq!(actual.unsupported_events(), expected.unsupported_events());
            assert_eq!(
                actual.vt.parser.pending_kind(),
                expected.vt.parser.pending_kind()
            );
            assert_eq!(
                actual.vt.parser.has_repeat_source(),
                expected.vt.parser.has_repeat_source()
            );
            assert_eq!(
                actual.vt.screen.last_printed_char,
                expected.vt.screen.last_printed_char
            );
        }
        let blocks = actual.completed_command_blocks().unwrap();
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].output.is_ok());
        assert!(blocks[1].output.is_err());
        for (a, b) in blocks
            .iter()
            .zip(expected.completed_command_blocks().unwrap())
        {
            assert_eq!(a.output, b.output);
            assert_eq!(a.output_source, b.output_source);
        }
    }
}

#[test]
fn direct_han_prefix_matches_scalar_recovery_at_every_split() {
    let mut stream = concat!(
        "\x1b[38;2;51;122;173m一丁七万丈鿿\u{e0100}x\x1b[b\x1b[6n\r\n",
        "终端日志仓库",
    )
    .as_bytes()
    .to_vec();
    stream.extend_from_slice(b"\xe4\xb8q\xe9\x7f\xbf\xe4\x80\x80");
    stream.extend_from_slice("｜\u{600}一丁七万丈\x1b[6n\r\n".as_bytes());
    stream.extend_from_slice("一丁七万丈".repeat(13).as_bytes());
    stream.extend_from_slice(b"\xe9\xbf\x1b[b\x1b[6n");
    let setup = || {
        let mut terminal = Terminal::new(3, 100).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.vt.parser.set_ascii_batching(true);
        terminal
    };
    // The first prefix must use the direct route, including the upper edge.
    let mut witness = setup();
    let prefix = "一丁七万丈鿿";
    if graphemes::is_fixed_wide_ideograph('一') {
        assert_eq!(
            witness.try_print_han_prefix(prefix.as_bytes(), 0, None),
            prefix.len()
        );
        assert_eq!(witness.vt.screen.grid.get(0, 10).character, '鿿');
    }
    let now = Instant::now();
    for split in 0..=stream.len() {
        let (mut direct, mut scalar) = (setup(), setup());
        for part in [&stream[..split], &stream[split..]] {
            let expected = ordinary_feed(&mut scalar, part, now);
            assert_eq!(
                direct.feed_at(part, now).unwrap(),
                expected.bytes,
                "split {split}"
            );
            assert_eq!(
                direct.frame().unwrap(),
                scalar.frame().unwrap(),
                "split {split}"
            );
            assert_eq!(
                direct.history_extent(),
                scalar.history_extent(),
                "split {split}"
            );
            assert_eq!(
                format!("{:?}", direct.vt.parser.snapshot()),
                format!("{:?}", scalar.vt.parser.snapshot()),
                "split {split}"
            );
        }
    }
}

#[test]
fn hosted_cjk_runs_keep_combining_marks_jamo_and_command_offsets_at_every_cut() {
    if graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
        let mut witness = batch_terminal(3, 20, true, 16);
        let tail = "カナ、３𠀀한가";
        assert_eq!(
            witness.try_print_following_cjk('あ', &format!("{tail}\u{11a8}次"), 3, None),
            tail.len()
        );
    }
    let stream = concat!(
        "\x1b]133;A\x07$ \x1b]133;B\x07run\r\n\x1b]133;C;id=one;cmdline_url=run\x07",
        "\x1b[4;58;5;33m進捗（３２％）、ターミナル한글𠀀。\r\n\x1b]133;D;0;id=one\x07",
        "カナにか\u{3099}は\u{309a}！\x1b[b\r\n",
        "\u{1100}가각한글가\u{1161}\u{11a8}終𠀀。\u{fe00}\x1b[6n\r\n",
        "\u{600}カナ　ｶﾞかな\x1b[4h表示\x1b[4l漢字한국어\x1b[0m\x1b[6n"
    )
    .as_bytes();
    let now = Instant::now();
    for split in 0..=stream.len() {
        let setup = || {
            let mut terminal = batch_terminal(3, 13, true, 16);
            terminal.observe_command_blocks();
            terminal
        };
        let (mut fast, mut scalar) = (setup(), setup());
        scalar.vt.parser.set_ascii_batching(false);
        for part in [&stream[..split], &stream[split..]] {
            let expected = ordinary_feed(&mut scalar, part, now);
            assert_eq!(
                fast.feed_at(part, now).unwrap(),
                expected.bytes,
                "split {split}"
            );
            assert_batch_state(&fast, &scalar);
        }
        let a = &fast.completed_command_blocks().unwrap()[0];
        let b = &scalar.completed_command_blocks().unwrap()[0];
        assert!(a.output.is_ok());
        assert_eq!(a.output, b.output);
        assert_eq!(a.output_source, b.output_source);
        assert_eq!(a.output_annotations, b.output_annotations);
    }
}

#[test]
fn cjk_ascii_keeps_a_trailing_keycap_base_and_declines_the_margin() {
    if !graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
        return;
    }
    let mut t = Terminal::new(2, 20).unwrap();
    t.enable_grapheme_clusters();
    let rest = "文 a7";
    assert_eq!(t.try_print_following_cjk('中', rest, 3, None), "文 a".len());
    assert_eq!(t.vt.screen.cursor_col, 6);
    assert_eq!(t.vt.screen.last_printed_char, Some('a'));
    t.feed("\u{301}7".as_bytes()).unwrap();
    t.feed("\u{fe0f}\u{20e3}".as_bytes()).unwrap();
    let frame = t.frame().unwrap();
    assert_eq!(frame.cluster_text(0, 5), Some("a\u{301}"));
    assert_eq!(frame.cluster_text(0, 6), Some("7\u{fe0f}\u{20e3}"));

    let mut t = Terminal::new(2, 5).unwrap();
    assert_eq!(t.try_print_following_cjk('中', "文 ", 3, None), "文".len());
    assert_eq!(t.vt.screen.last_printed_char, Some('文'));
}

#[test]
fn cjk_ascii_batches_keep_the_final_anchor_and_stop_before_the_margin() {
    if !graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
        return;
    }
    let mut t = Terminal::new(2, 40).unwrap();
    t.enable_grapheme_clusters();
    let accepted = "文 a東京 xy한국 𠀀𰀀 !";
    let rest = format!("{accepted}7\u{fe0f}\u{20e3}");
    assert_eq!(
        t.try_print_following_cjk('中', &rest, 3, None),
        accepted.len()
    );
    assert_eq!(t.vt.screen.cursor_col, 24);
    assert_eq!(t.vt.screen.last_printed_char, Some('!'));
    t.feed("\u{301}7".as_bytes()).unwrap();
    t.feed("\u{fe0f}\u{20e3}".as_bytes()).unwrap();
    let frame = t.frame().unwrap();
    assert_eq!(frame.cluster_text(0, 23), Some("!\u{301}"));
    assert_eq!(frame.cluster_text(0, 24), Some("7\u{fe0f}\u{20e3}"));

    let mut t = Terminal::new(2, 13).unwrap();
    assert_eq!(
        t.try_print_following_cjk('中', "文 abc東京 ", 3, None),
        "文 abc".len()
    );
    assert_eq!(t.vt.screen.last_printed_char, Some('c'));
}

#[test]
fn cjk_ascii_batches_resume_at_group_and_glyph_capacity() {
    let now = Instant::now();
    for word in ["中文 ", "中文한 ", "中文𠀀𰀀 "] {
        let run = format!("🙂語 {}e\u{301}\x1b[b\x1b[6n\r\n", word.repeat(19));
        for cut in [1, 7, 32, 127, 128, 129, run.len()] {
            let setup = || batch_terminal(3, 200, true, 16);
            let (mut fast, mut scalar) = (setup(), setup());
            scalar.vt.parser.set_ascii_batching(false);
            for part in run.as_bytes().chunks(cut) {
                let reply = ordinary_feed(&mut scalar, part, now);
                assert_eq!(fast.feed_at(part, now).unwrap(), reply.bytes);
                assert_batch_state(&fast, &scalar);
            }
        }
    }
}

#[test]
fn cjk_ascii_matches_scalar_at_all_input_cuts() {
    let now = Instant::now();
    let text = concat!(
        "构建 ok 所用时间 33ms 退出码 success\x1b[2b\x1b[6n\r\n",
        "中文 東京 𠀀𰀀 한글가\u{11a8} かなか\u{3099}\r\n",
        "旧旧旧旧旧旧旧旧\r中文 ab東京 cd韓国 e\u{301}\x1b[b\r\n",
        "\x1b[1;38;2;12;34;56m中文 e\u{301} \x1b[b\x1b[6n\r\n",
        "端口 22 状态 A1\u{fe0f}\u{20e3} 한국 ok!\r\n",
        "\x1b]8;;https://example.test/path\x07\x1b[1\"q🙂𠀀한 ab 東京 ok 中文 #\u{fe0f}\u{20e3}\x1b[2b\r\n",
        "\x1b]8;;\x07\x1b[0\"q\x1b[4;58;5;11m更新 success\x1b[0m\r\n",
        "界界界界界\r\x1b[C東京 abc\x1b[6n\r\n",
        "\x1b(0東京 qqq\x1b(B\x1b[4h東京 label\x1b[4l\r\n",
        "\x1b[?69h\x1b[2;7s\x1b[2;2H中文 log\x1b[6n"
    );
    for cols in [7, 24] {
        for split in 0..=text.len() {
            let setup = || {
                let mut t = Terminal::new(3, cols).unwrap();
                t.enable_grapheme_clusters();
                t.enable_primary_reflow();
                t.enable_underline_colors();
                t.enable_hyperlinks(|_, _| true);
                t.set_history_row_limit(16);
                t
            };
            let (mut fast, mut scalar) = (setup(), setup());
            scalar.vt.parser.set_ascii_batching(false);
            let (head, tail) = text.as_bytes().split_at(split);
            for part in [head, tail] {
                let reply = ordinary_feed(&mut scalar, part, now);
                assert_eq!(
                    fast.feed_at(part, now).unwrap(),
                    reply.bytes,
                    "split {split}"
                );
                assert_batch_state(&fast, &scalar);
                assert_eq!(
                    fast.frame().unwrap().retained_delivery_bytes(),
                    scalar.frame().unwrap().retained_delivery_bytes()
                );
            }
        }
    }
}

#[test]
fn wide_ascii_groups_stop_before_the_margin_and_a_possible_keycap() {
    if !graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
        return;
    }
    let mut t = Terminal::new(2, 24).unwrap();
    t.enable_grapheme_clusters();
    let accepted = " a月 xyz🙂 ";
    let rest = format!("{accepted}7\u{fe0f}\u{20e3}");
    assert_eq!(t.try_print_wide_ascii('年', &rest), accepted.len());
    assert_eq!(t.vt.screen.cursor_col, 13);
    assert_eq!(t.vt.screen.last_printed_char, Some(' '));
    t.feed(b"7").unwrap();
    t.feed("\u{fe0f}\u{20e3}".as_bytes()).unwrap();
    assert_eq!(
        t.frame().unwrap().cluster_text(0, 13),
        Some("7\u{fe0f}\u{20e3}")
    );

    let mut t = Terminal::new(2, 9).unwrap();
    assert_eq!(t.try_print_wide_ascii('年', " ab月 x"), 3);
    assert_eq!(t.vt.screen.last_printed_char, Some('b'));
}

#[test]
fn wide_ascii_groups_match_ordinary_feed_across_cuts_and_repaints() {
    let now = Instant::now();
    let text = concat!(
        "年 2026 月 12 日 31 🙂 ready. 𠀀 ok e\u{301}\x1b[2b\x1b[6n\r\n",
        "界 ok月 uh🙂 a7\u{fe0f}\u{20e3}界 x😐\u{fe0e} test\r\n",
        "\x1b[1;31mあ start. 카 next! 🙂 \x1b[0m\x1b[b\r\n",
        "旧旧旧旧旧旧旧旧\r日 abc月 xyz界 o\x1b[6n\r\n"
    );
    for cols in [9, 48] {
        for split in 0..=text.len() {
            let setup = || {
                let mut t = Terminal::new(3, cols).unwrap();
                t.enable_grapheme_clusters();
                t.enable_primary_reflow();
                t.enable_underline_colors();
                t.set_history_row_limit(16);
                t.enable_hyperlinks(|_, _| true);
                t.feed(b"\x1b]8;;https://example.test/item\x07\x1b[1\"q")
                    .unwrap();
                t
            };
            let (mut fast, mut scalar) = (setup(), setup());
            scalar.vt.parser.set_ascii_batching(false);
            let (head, tail) = text.as_bytes().split_at(split);
            for part in [head, tail] {
                let reply = ordinary_feed(&mut scalar, part, now);
                assert_eq!(
                    fast.feed_at(part, now).unwrap(),
                    reply.bytes,
                    "split {split}"
                );
                assert_batch_state(&fast, &scalar);
            }
        }
    }
}

#[test]
fn wide_ascii_groups_keep_the_next_cluster_and_repeat_source_across_batch_limits() {
    let now = Instant::now();
    for count in [15, 16, 17] {
        for tracked in [false, true] {
            let setup = || batch_terminal(3, 100, tracked, 16);
            let (mut fast, mut scalar) = (setup(), setup());
            scalar.vt.parser.set_ascii_batching(false);
            let run = "界 a".repeat(count);
            for text in [
                run.as_str(),
                "\u{301}\x1b[2b\x1b[6n\r\n",
                "\x1b[4;58;5;123m🙂 xy年 ab日 cd\x1b[0m\x1b[6n",
            ] {
                let reply = ordinary_feed(&mut scalar, text.as_bytes(), now);
                assert_eq!(fast.feed_at(text.as_bytes(), now).unwrap(), reply.bytes);
                assert_batch_state(&fast, &scalar);
            }
        }
    }
}

#[test]
fn text_and_line_end_batching_matches_ordinary_dispatch_at_every_split() {
    let mut stream = concat!(
        "\x1b]133;A\x07$ \x1b]133;B\x07cmd\r\n\x1b]133;C;id=one;cmdline_url=cmd\x07",
        "0123456789AB\r\n\x1b[31mstyled 界ASCII café e\u{301}👩\u{200d}💻a\x1b[2b\x1b[0m\n\r\n",
        "界abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz0123456789",
        "abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz0123456789é中abc",
        "\x1b[6n\r\n",
        "\x1b]8;;https://example.test/wide\x07\x1b[4:3;58:2:18:50:90m\x1b[1\"q",
        "一丁七万丈龥鿿终端日志仓库建设数据\u{e0100}\x1b[3b\x1b[6n\x1b[0m\r\n",
        "ΕλλάδαЖурналשלוםسجلcafé\u{301}\x1b[2b\x1b[6n\r\n\u{600}ΑβΓδ\x1b[6n",
        "AéβЖ B界庫 C\u{301}éβЖ \u{600}éβЖ\x1b[b\x1b[6n\r\n",
        "extra a\u{301}\u{308}\u{316}\x1b[b\x1b[6n\r\n",
        "\x1b]8;;\x07\x1b[0\"q",
        "\u{0600}abcक्\u{200d}ष!?\x1b[6n\r\n\x1b]133;D;0;id=one\x07",
        "\x1b[?2026h\x1b[?69h\x1b[3;9s\x1b[?6h\x1b[20h1234567\r\n\x1b[6n",
        "\x1b[1\r\n;4H\x1b[6n\x1b[?2026l\x1b[?1049h\x1b]0;in\r\nosc\x07",
        "中abc\0\x1b[b◎d\x7f\x1b[2b界A\x1b[1;1H终端日志仓库\x1b[1;2H今天修改宽字符\x1b[6n",
        "\x1b[1;3H\x1b[38;2;145;0;22mԚфéשبرλω\u{301}\x1b[6n\x1b[b",
        "\x1b[?7l\x1b[4h\x1b[1;3H重新审查状态\x1b[4l\x1b[?7h\x1b[6n",
        "\x1b[?7l\x1b[?69h\x1b[2;8s\x1b[2;8Hé\x1b[6n\x1b[b\x1b[2;7H界\x1b[6n",
    )
    .as_bytes()
    .to_vec();
    stream.extend_from_slice(
        b"\xf0\x9f\r\ntext\x1b[b\x1b[6n\xe2\x82q\xe0\x80\x80y\xed\xa0\x80z\xf4\x90\x80\x80!\x1b[?1049l\rsolo\x1b[6n",
    );
    let now = Instant::now();
    for split in 0..=stream.len() {
        let setup = || {
            let mut terminal = Terminal::new(3, 12).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.enable_window_updates();
            terminal.observe_command_blocks();
            terminal.begin_update(true);
            terminal
        };
        let (mut expected, mut actual) = (setup(), setup());
        for chunk in [&stream[..split], &stream[split..]] {
            let old = ordinary_feed(&mut expected, chunk, now);
            let new = actual.feed_bounded_at(chunk, now).unwrap();
            assert_eq!(
                (new.bytes, new.limit_error),
                (old.bytes, old.limit_error),
                "split {split}"
            );
            assert_eq!(
                actual.frame().unwrap(),
                expected.frame().unwrap(),
                "split {split}"
            );
            assert_eq!(
                actual.take_completed_sync_frame(),
                expected.take_completed_sync_frame()
            );
            assert_eq!(actual.history_extent(), expected.history_extent());
            assert_eq!(
                actual.history_page(0, 16).unwrap().text,
                expected.history_page(0, 16).unwrap().text
            );
            assert_eq!(actual.unsupported_events(), expected.unsupported_events());
            assert_eq!(
                actual.vt.parser.has_repeat_source(),
                expected.vt.parser.has_repeat_source()
            );
            assert_eq!(
                format!("{:?}", actual.vt.parser.snapshot()),
                format!("{:?}", expected.vt.parser.snapshot())
            );
        }
        let old = &expected.completed_command_blocks().unwrap()[0];
        let new = &actual.completed_command_blocks().unwrap()[0];
        assert_eq!(new.output, old.output);
        assert_eq!(new.output_source, old.output_source);
        assert_eq!(new.output_annotations, old.output_annotations);
    }
}

#[test]
fn fixed_narrow_glyphs_match_unicode_width_and_boundaries() {
    use unicode_segmentation::GraphemeCursor;

    let glyphs: Vec<_> = (0x80..=0x7ff)
        .filter_map(char::from_u32)
        .filter(|&ch| graphemes::is_fixed_narrow(ch))
        .collect();
    let mut bytes = [0u8; 8];
    for &left in &glyphs {
        assert_eq!(left.width(), Some(1), "{left:?}");
        assert!(!graphemes::may_grow(left), "{left:?}");
        let split = left.encode_utf8(&mut bytes).len();
        assert_eq!(split, 2);
        for &right in &glyphs {
            let len = split + right.encode_utf8(&mut bytes[split..]).len();
            let pair = std::str::from_utf8(&bytes[..len]).unwrap();
            assert!(
                GraphemeCursor::new(split, len, true)
                    .is_boundary(pair, 0)
                    .unwrap(),
                "{pair:?}"
            );
        }
    }
    for &glyph in &glyphs {
        for ascii in ' '..='~' {
            for (left, right) in [(glyph, ascii), (ascii, glyph)] {
                let split = left.encode_utf8(&mut bytes).len();
                let len = split + right.encode_utf8(&mut bytes[split..]).len();
                let pair = std::str::from_utf8(&bytes[..len]).unwrap();
                assert!(
                    GraphemeCursor::new(split, len, true)
                        .is_boundary(pair, 0)
                        .unwrap(),
                    "{pair:?}"
                );
            }
        }
    }
}

#[test]
fn repeated_utf8_replays_complete_hard_line_tails() {
    const BODY: &str = "Ελλάδα café e\u{301} Журнал 🙂 倉庫 ";
    const STYLE: &[u8] = b"\x1b[1;38;2;51;122;173m";
    const RESET: &str = "\x1b[0m\r\n";
    let setup = |track_spaces| {
        let mut terminal = Terminal::new(2, 80).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        if track_spaces {
            terminal.track_printed_spaces();
        }
        terminal
    };
    let formatted = format!("{}{BODY}{RESET}", std::str::from_utf8(STYLE).unwrap());
    let mut witness = setup(true);
    witness.feed(formatted.repeat(3).as_bytes()).unwrap();
    assert!(witness
        .graphemes
        .as_ref()
        .unwrap()
        .cache
        .replay
        .has_current_paint());
    witness.feed(STYLE).unwrap();
    let tail = format!("{BODY}{RESET}");
    assert_eq!(
        witness.try_replay_utf8(tail.as_bytes(), 0),
        Some(BODY.len() + RESET.len())
    );
    witness.feed(STYLE).unwrap();
    witness.feed(b"\x1b[?7l").unwrap();
    assert_eq!(witness.try_replay_utf8(tail.as_bytes(), 0), None);
    witness.feed(b"\x1b[?7h\x1b G").unwrap();
    assert!(witness.vt.parser.admits_hosted_utf8());
    assert!(!witness.vt.parser.admits_hosted_utf8_replay());
    assert_eq!(witness.try_replay_utf8(tail.as_bytes(), 0), None);
    // S7C1T switches outgoing reports back to seven bits while the parser
    // keeps accepting C1 input until reset.
    witness.feed(b"\x1b F").unwrap();
    assert_eq!(witness.try_replay_utf8(tail.as_bytes(), 0), None);

    let mut witness = setup(true);
    witness.feed(formatted.repeat(3).as_bytes()).unwrap();
    witness.feed(b"\x1b[2;5HX\x1b[2;1H").unwrap();
    witness.feed(STYLE).unwrap();
    assert_eq!(witness.try_replay_utf8(tail.as_bytes(), 0), None);

    let mut witness = setup(true);
    witness.feed(formatted.repeat(3).as_bytes()).unwrap();
    witness.feed(b"\x1b[2;80HX\x1b[2;1H").unwrap();
    witness.feed(STYLE).unwrap();
    assert_eq!(
        witness.try_replay_utf8(tail.as_bytes(), 0),
        Some(tail.len())
    );
    assert_eq!(witness.frame().unwrap().rows()[0].cells[79].character, 'X');

    for line in [formatted, format!("{BODY}\r\n")] {
        let warmup = line.repeat(3);
        let stream = format!("{line}\x1b[6n{line}last\r\n");
        for track_spaces in [false, true] {
            for split in 0..=stream.len() {
                let (mut fast, mut scalar) = (setup(track_spaces), setup(track_spaces));
                scalar.vt.parser.set_ascii_batching(false);
                let now = Instant::now();
                let (front, back) = stream.as_bytes().split_at(split);
                for bytes in [warmup.as_bytes(), front, back] {
                    let expected = ordinary_feed(&mut scalar, bytes, now);
                    let reply = fast.feed_at(bytes, now).unwrap();
                    assert_eq!(reply, expected.bytes, "split {split}");
                    assert_eq!(
                        fast.frame().unwrap(),
                        scalar.frame().unwrap(),
                        "split {split}"
                    );
                    assert_eq!(fast.history_extent(), scalar.history_extent());
                    assert_eq!(
                        fast.history_retained_bytes(),
                        scalar.history_retained_bytes()
                    );
                    assert_eq!(fast.unsupported_count(), scalar.unsupported_count());
                    let (mut actual, mut expected) = (Vec::new(), Vec::new());
                    fast.write_retained_text(&mut actual).unwrap();
                    scalar.write_retained_text(&mut expected).unwrap();
                    assert_eq!(actual, expected, "split {split}");
                }
            }
        }
    }
}

#[test]
fn styled_utf8_tail_replay_preserves_cells_and_final_pen_at_every_split() {
    const PREFIX: &str = "\x1b[0m\x1b[2Krow \x1b[1;38;2;51;122;173m";
    const TAIL: &str = concat!(
        "倉庫 café e\u{301} 界🙂\x1b[0m + ",
        "\x1b[3;31mΕλλάδα a\u{301} 👩\u{200d}💻\x1b[22;7m\r\n",
    );
    let setup = || {
        let mut terminal = Terminal::new(2, 96).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal.track_printed_spaces();
        terminal
    };
    let line = format!("{PREFIX}{TAIL}");
    let warmup = line.repeat(3);
    let mut witness = setup();
    witness.feed(warmup.as_bytes()).unwrap();
    witness.feed(PREFIX.as_bytes()).unwrap();
    assert_eq!(
        witness.try_replay_utf8(TAIL.as_bytes(), 0),
        Some(TAIL.len())
    );
    assert_eq!(witness.vt.screen.current_fg, Color::Red);
    assert!(witness.vt.screen.current_flags.italic());
    assert!(witness.vt.screen.current_flags.inverse());

    let colored_tail = TAIL.replace("\x1b[3;31m", "\x1b[3;31;58;5;7m");
    let colored_line = format!("{PREFIX}{colored_tail}");
    // Reset the pen and clear the new row so color on the previous row is
    // the only reason this candidate cannot be replayed.
    let mut colored = setup();
    colored.feed(colored_line.repeat(3).as_bytes()).unwrap();
    colored.feed(PREFIX.as_bytes()).unwrap();
    assert_eq!(colored.try_replay_utf8(colored_tail.as_bytes(), 0), None);

    let stream = format!("{line}\x1b[3bX\x1b[6n\r\n{line}\x1b[0m");
    for split in 0..=stream.len() {
        let (mut fast, mut scalar) = (setup(), setup());
        scalar.vt.parser.set_ascii_batching(false);
        let now = Instant::now();
        let (front, back) = stream.as_bytes().split_at(split);
        for bytes in [warmup.as_bytes(), front, back] {
            let expected = ordinary_feed(&mut scalar, bytes, now);
            assert_eq!(fast.feed_at(bytes, now).unwrap(), expected.bytes);
            assert_eq!(
                fast.frame().unwrap(),
                scalar.frame().unwrap(),
                "split {split}"
            );
            assert_eq!(fast.history_extent(), scalar.history_extent());
            assert_eq!(
                fast.history_retained_bytes(),
                scalar.history_retained_bytes()
            );
            assert_eq!(fast.unsupported_count(), scalar.unsupported_count());
            assert_eq!(fast.vt.screen.current_fg, scalar.vt.screen.current_fg);
            assert_eq!(fast.vt.screen.current_bg, scalar.vt.screen.current_bg);
            assert_eq!(fast.vt.screen.current_flags, scalar.vt.screen.current_flags);
            let (mut actual, mut expected) = (Vec::new(), Vec::new());
            fast.write_retained_text(&mut actual).unwrap();
            scalar.write_retained_text(&mut expected).unwrap();
            assert_eq!(actual, expected, "split {split}");
        }
    }
}

#[test]
fn sgr_led_ascii_replay_preserves_cells_and_line_end_at_every_split() {
    const TAIL: &str = concat!(
        "\x1b[1;38;2;51;122;173mretrying the build\x1b[0m ",
        "\x1b[31m9\x1b[0m attempts \x1b[4;32mnext worker\x1b[0m\r\n",
    );
    let setup = || {
        let mut terminal = Terminal::new(2, 96).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal.track_printed_spaces();
        terminal
    };
    let warmup = (0..5).map(|i| format!("{i:04} {TAIL}")).collect::<String>();
    let mut witness = setup();
    witness.feed(warmup.as_bytes()).unwrap();
    witness.feed(b"0051 ").unwrap();
    assert!(witness.graphemes.as_ref().unwrap().active.is_some());
    let (raw, _) = witness
        .vt
        .parser
        .take_hosted_sgr(&TAIL.as_bytes()[2..], &mut [0; 12])
        .unwrap();
    assert_eq!(
        witness.try_replay_utf8(TAIL.as_bytes(), raw.len() + 3),
        Some(TAIL.len())
    );

    let mixed = TAIL.replace(" attempts ", " \x1b[2C attempts ");
    let stream = format!("0051 {TAIL}\x1b[3bX\x1b[6n\r\n0052 {mixed}0053 {TAIL}\x1b[6n");
    for split in 0..=stream.len() {
        let (mut fast, mut scalar) = (setup(), setup());
        scalar.vt.parser.set_ascii_batching(false);
        let now = Instant::now();
        let (front, back) = stream.as_bytes().split_at(split);
        for bytes in [warmup.as_bytes(), front, back] {
            let expected = ordinary_feed(&mut scalar, bytes, now);
            assert_eq!(
                fast.feed_at(bytes, now).unwrap(),
                expected.bytes,
                "split {split}"
            );
            assert_eq!(
                fast.frame().unwrap(),
                scalar.frame().unwrap(),
                "split {split}"
            );
            assert_eq!(fast.history_extent(), scalar.history_extent());
            assert_eq!(
                fast.history_retained_bytes(),
                scalar.history_retained_bytes()
            );
            assert_eq!(fast.unsupported_count(), scalar.unsupported_count());
            let (mut actual, mut expected) = (Vec::new(), Vec::new());
            fast.write_retained_text(&mut actual).unwrap();
            scalar.write_retained_text(&mut expected).unwrap();
            assert_eq!(actual, expected, "split {split}");
        }
    }
}

#[test]
fn mixed_narrow_runs_match_scalar_writes_at_every_split() {
    let stream = concat!(
        "界界界\x1b[1;2H\x1b[4:3;58;5;7;38;2;51;122;173m",
        "Ελλάδα café e\u{0301} Журнал 🙂\x1b[b\r\n",
        "Աբգ ab շ D\u{0308} ä z\x1b[4hα βγ café\x1b[4l\x1b[6n\r\n",
        "\x1b(0Ελλάδα q café\x1b(B\x1b*0\x1bNЖурнал q café\r\n",
        "\x1b[?69h\x1b[3;18s\x1b[2;17HÉté A #\u{fe0f}\u{20e3} 1\u{fe0f}\u{20e3}",
        "\x1b[?69l\u{0600}A\x1b[0mα β γ \x1b[2b\x1b[6n\r\n",
        "éaʰbЖ\u{0483}zم\u{064b} next\x1b[b\x1b[6n\r\n",
    )
    .as_bytes();
    let now = Instant::now();
    for track_spaces in [false, true] {
        for split in 0..=stream.len() {
            let setup = || {
                let mut terminal = Terminal::new(3, 24).unwrap();
                terminal.enable_grapheme_clusters();
                terminal.enable_underline_colors();
                if track_spaces {
                    terminal.track_printed_spaces();
                }
                terminal
            };
            let (mut expected, mut actual) = (setup(), setup());
            expected.vt.parser.set_ascii_batching(false);
            for chunk in [&stream[..split], &stream[split..]] {
                let old = ordinary_feed(&mut expected, chunk, now);
                let new = actual.feed_bounded_at(chunk, now).unwrap();
                assert_eq!((new.bytes, new.limit_error), (old.bytes, old.limit_error));
                assert_eq!(
                    actual.frame().unwrap(),
                    expected.frame().unwrap(),
                    "split {split}, track_spaces {track_spaces}"
                );
                assert_eq!(actual.history_extent(), expected.history_extent());
                let old_history = expected.history_page(0, 16).unwrap();
                let new_history = actual.history_page(0, 16).unwrap();
                assert_eq!(new_history.text, old_history.text);
                for row in 0..old_history.row_count {
                    assert_eq!(new_history.row(row), old_history.row(row));
                }
                assert_eq!(actual.unsupported_events(), expected.unsupported_events());
                assert_eq!(
                    actual.vt.parser.has_repeat_source(),
                    expected.vt.parser.has_repeat_source()
                );
            }
        }
    }
}

#[test]
fn ascii_scroll_batches_preserve_decorated_rows_and_history() {
    const LINE: &[u8] = b"24 columns of ASCII log!\r\n";
    const SEED: &str = concat!(
        "\x1b[1;1H界A\u{301}\x1b[2;1Hfoo\x1b[3;1Hbar\x1b[40;1H\r\n",
        "\x1b[40;18H界e\u{301}\x1b[40;1H",
    );
    let mut output = LINE.repeat(16);
    // The initial scroll and varying row lengths exercise a batch across
    // the ring's physical end, including both drawn spaces and erase padding.
    for _ in 0..13 {
        output.extend_from_slice(LINE);
        output.extend_from_slice(b"  short \r\nall spaces next\r\n    \r\n");
    }
    output.extend_from_slice(b"short \r\nshorter\r\n\x1b[0m\x1b]8;;\x07last\x1b[6n");
    let now = Instant::now();

    for (history_limit, batch_size, track_spaces, decorated) in [
        (0, 70, false, false),
        (0, 64, true, true),
        (9, 32, false, true),
        (9, 70, true, false),
    ] {
        let setup = || {
            let mut terminal = Terminal::new(40, 24).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.enable_underline_colors();
            terminal.enable_hyperlinks(|_, _| true);
            terminal.track_transcript_rows();
            if track_spaces {
                terminal.track_printed_spaces();
            }
            terminal.set_history_row_limit(history_limit);
            terminal.feed(SEED.as_bytes()).unwrap();
            if decorated {
                terminal
                    .feed(b"\x1b]8;;https://example.test/scroll\x07\x1b[4;58;5;7;38;5;19;48;5;23m")
                    .unwrap();
            }
            terminal
        };
        let mut witness = setup();
        let (text, line_end) = witness.vt.parser.take_hosted_text(&output);
        let start = text + line_end;
        assert_eq!(start, LINE.len());
        let batch_bytes: usize = output
            .split_inclusive(|&byte| byte == b'\n')
            .take(batch_size)
            .map(<[u8]>::len)
            .sum();
        assert_eq!(
            witness.scroll_ascii_lines(&output, text, 0, None),
            Some(batch_bytes - start)
        );

        for split in [0, LINE.len() - 1, LINE.len(), 18 * LINE.len(), output.len()] {
            let (mut expected, mut actual) = (setup(), setup());
            expected.vt.parser.set_ascii_batching(false);
            for chunk in [&output[..split], &output[split..]] {
                let old = ordinary_feed(&mut expected, chunk, now);
                let new = actual.feed_bounded_at(chunk, now).unwrap();
                assert_eq!((new.bytes, new.limit_error), (old.bytes, old.limit_error));
                assert_eq!(actual.frame().unwrap(), expected.frame().unwrap());
                assert_eq!(
                    actual.vt.screen.grid.row_ids(),
                    expected.vt.screen.grid.row_ids()
                );
                assert_eq!(
                    actual.history_retained_bytes(),
                    expected.history_retained_bytes()
                );
                assert_eq!(actual.history_extent(), expected.history_extent());
                let old_history = expected.history_page(0, 9).unwrap();
                let new_history = actual.history_page(0, 9).unwrap();
                assert_eq!(new_history.text, old_history.text);
                for row in 0..old_history.row_count {
                    assert_eq!(new_history.row(row), old_history.row(row));
                }
            }
        }
    }
}

#[test]
fn singleton_ascii_runs_match_scalar_writes_at_every_split() {
    let stream = concat!(
        "\x1b[1;8H\x1b[38;2;1;22;133m9\x1b[48;2;80;70;6mX\x1b[4;58;5;7m*",
        "\x1b[38;2;50;120;155;48;2;200;100;0mR\x1b[39m!\x1b[0m\x1b[6n",
        "\x1b[?69h\x1b[2;5s\x1b[1;4H\x1b[32mQ\x1b[39mA\x1b[48;2;7;8;9m3",
        "\x1b[0m\x1b[?69l\x1b[6n\x1b[2J\x1b[H",
        "\x1b[38;2;30;40;50m!\x1b[1mA\x1b[4;58;5;7mx\x1b[0m~\x1b[3b\x1b[6n",
        "\x1b[1;9H\x1b[1mZ\x1b[3m?\x1b[0mx\x1b[2b\x1b[6n",
        "\x1b(0\x1b[31mq\x1b[32mx\x1b[0m\x1b(B\x1b[2J\x1b[H",
        "界界界\x1b[1;2H\x1b[4:3;58;5;7mA\x1b[38;2;0;255;2m \x1b[b\x1b[0m\r\n",
        "\x1b[?69h\x1b[2;5s\x1b[2;5H\x1b[1\"q\x1b[1mQ\x1b[6n",
        "\x1b[2;4H\x1b[0m1\u{fe0f}\u{20e3}\x1b[b\x1b[6n\x1b[?69l",
        "\x1b[3;1H\u{0600}A\x1b[1mB\x1b[0m C\r\n\x1b[6n",
        "\x1b[2J\x1b[1;1H界界\x1b[1;2H\x1b[4;58;5;7m1\x1b[38;2;15;121;240m2",
        "\x1b[31m3\x1b[32m4\x1b[39m \x1b[4m#\x1b[22mA\x1b[0m\x1b[b\x1b[6n",
        "\x1b[1;9H\x1b[35m5\x1b[36m6\x1b[37m7\x1b[39m8\u{fe0f}\u{20e3}\x1b[b\x1b[6n",
        "\x1b[2J\x1b[1;1H界\x1b[1;2H\x1b[38;2;0;255;2m#\x1b[0m\x1b[b\x1b[6n",
        "\x1b[1;10H\x1b[4;58;5;7m9\x1b[22m\x1b[6nX\x1b[6n",
        "\x1b[2;3H\x1b[31m*\x1b[m \x1b[2;5H\x1b[31m#\x1b[?25:1h\u{fe0f}\u{20e3}\x1b[6n",
        "\x1b[3;1Ha\u{301}b\u{301}c\u{301}\x1b[3;2H\x1b[38;2;154;0;72m*\x1b[0m",
    )
    .as_bytes();
    let setup = || {
        let mut terminal = Terminal::new(3, 10).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal.track_printed_spaces();
        terminal
    };
    let now = Instant::now();
    for split in 0..=stream.len() {
        let (mut expected, mut actual) = (setup(), setup());
        expected.vt.parser.set_ascii_batching(false);
        for chunk in [&stream[..split], &stream[split..]] {
            let old = ordinary_feed(&mut expected, chunk, now);
            let new = actual.feed_bounded_at(chunk, now).unwrap();
            assert_eq!((new.bytes, new.limit_error), (old.bytes, old.limit_error));
            for row in 0..3 {
                let annotation_charge = |terminal: &Terminal| {
                    terminal
                        .vt
                        .screen
                        .grid
                        .row_annotations(row)
                        .map_or(0, |line| line.retained_bytes())
                };
                assert_eq!(
                    annotation_charge(&actual),
                    annotation_charge(&expected),
                    "annotation capacity for row {row}, split {split}"
                );
            }
            assert_eq!(
                actual.frame().unwrap(),
                expected.frame().unwrap(),
                "split {split}"
            );
            assert_eq!(actual.history_extent(), expected.history_extent());
            assert_eq!(actual.unsupported_count(), expected.unsupported_count());
            assert_eq!(
                actual.vt.parser.has_repeat_source(),
                expected.vt.parser.has_repeat_source()
            );
        }
        let grid = &actual.vt.screen.grid;
        assert_eq!(grid.cluster_text(1, 4), Some("#\u{fe0f}\u{20e3}"));
        assert_eq!(grid.cluster_text(2, 0), Some("a\u{301}"));
        assert_eq!(grid.get(2, 1).character, '*');
        assert_eq!(grid.cluster_text(2, 1), None);
        assert_eq!(grid.cluster_text(2, 2), Some("c\u{301}"));
    }
}

#[test]
fn styled_ascii_consumes_only_fitting_labels_and_complete_resets() {
    for style in [
        "1;31",
        "4;58;5;123",
        "48;5;99",
        "1;38;2;12;63;124;48;2;7;23;45",
    ] {
        let prefix = format!("\x1b[{style}m");
        for reset in ["\x1b[m", "\x1b[0m"] {
            let mut t = batch_terminal(3, 4, true, 16);
            let label = format!("{prefix}OK 2{reset}");
            let input = format!("{label}\x1b[3b!");
            assert_eq!(
                t.dispatch_hosted_text(input.as_bytes(), 0, None),
                label.len()
            );
            assert!(t.vt.screen.pending_wrap);
            assert_eq!(t.vt.screen.last_printed_char, Some('2'));
            assert!(!t.vt.parser.has_repeat_source());
            assert!(t.graphemes.as_ref().unwrap().active.is_none());
            assert_eq!(t.vt.screen.current_fg, Color::Default);
            assert_eq!(t.vt.screen.current_bg, Color::Default);
            assert_eq!(t.underline_pen.as_ref().unwrap().current, Color::Default);

            // The template builder needs a separate text span to locate
            // the digits that vary across otherwise similar rows.
            let mut template = batch_terminal(3, 12, true, 16);
            assert_eq!(
                template.dispatch_text_span::<false>(label.as_bytes(), 0, None),
                prefix.len()
            );
        }
        for tail in [
            "OK 25\x1b[m",
            "OK 2\x1b[0",
            "OK 2\x1b[31m",
            "OK 2\u{301}\x1b[m",
        ] {
            let mut t = batch_terminal(3, 4, true, 16);
            let input = format!("{prefix}{tail}");
            assert_eq!(
                t.dispatch_hosted_text(input.as_bytes(), 0, None),
                prefix.len()
            );
            assert_eq!(t.vt.screen.cursor_col, 0);
        }
    }
}

#[test]
fn styled_wide_admits_only_a_complete_reset_before_the_margin() {
    if !graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
        return;
    }
    let mut t = batch_terminal(3, 24, true, 16);
    let label = "状态 200";
    let prefix = format!("\x1b[1;31m{label}\x1b[0m");
    let input = format!("{prefix}\x1b[3b!");
    assert_eq!(
        t.dispatch_hosted_text(input.as_bytes(), 0, None),
        prefix.len()
    );
    assert_eq!(t.vt.screen.cursor_col, 8);
    assert_eq!(t.vt.screen.current_fg, Color::Default);
    assert!(!t.vt.screen.current_flags.bold());
    assert_eq!(t.vt.screen.last_printed_char, Some('0'));
    assert!(!t.vt.parser.has_repeat_source());
    assert!(t.graphemes.as_ref().unwrap().active.is_none());
    t.feed(&input.as_bytes()[prefix.len()..]).unwrap();
    assert_eq!(t.vt.screen.grid.get(2, 8).character, '!');

    for (cols, reset) in [
        (8, "\x1b[m"),
        (24, "\x1b[0"),
        (24, "\x1b[31m"),
        (24, "\x1b[0;m"),
    ] {
        let mut t = batch_terminal(3, cols, true, 16);
        t.feed(b"\x1b[1;31m").unwrap();
        let before = t.frame().unwrap();
        let tail = format!("{label}{reset}");
        assert_eq!(t.try_print_styled_wide(tail.as_bytes()), None);
        assert_eq!(t.frame().unwrap(), before);
        assert!(t.vt.screen.current_flags.bold());
    }
}

#[test]
fn styled_wide_combines_unbroken_labels_with_their_reset() {
    if !graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
        return;
    }
    for label in ["安装完成", "㐀鿿", "カナ", "한글", "🙂𠀀", "𰀀，"] {
        for reset in ["\x1b[m", "\x1b[0m"] {
            let width = label.chars().count() * 2;
            let mut t = batch_terminal(3, width + 1, true, 16);
            let prefix = format!("\x1b[1;31m{label}{reset}");
            let input = format!("{prefix}\x1b[2b!");
            assert_eq!(
                t.dispatch_hosted_text(input.as_bytes(), 0, None),
                prefix.len()
            );
            assert_eq!(t.vt.screen.cursor_col, width);
            assert_eq!(t.vt.screen.last_printed_char, label.chars().last());
            assert!(!t.vt.parser.has_repeat_source());
            assert!(!t.vt.screen.current_flags.bold());
            assert!(t.graphemes.as_ref().unwrap().active.is_none());
            let mut tight = batch_terminal(3, width, true, 16);
            tight.feed(b"\x1b[1;31m").unwrap();
            let tail = format!("{label}{reset}");
            assert_eq!(tight.try_print_styled_wide(tail.as_bytes()), None);
            assert_eq!(tight.vt.screen.cursor_col, 0);
        }
    }
}

#[test]
fn styled_wide_checks_utf8_and_lookahead_before_writing() {
    let mut t = batch_terminal(3, 160, true, 16);
    t.feed(b"\x1b[1;31m").unwrap();
    let before = t.frame().unwrap();
    let max_suffix = crate::parser::HOSTED_UTF8_LOOKAHEAD - "界".len();
    let too_long = format!("界{}\x1b[m", "a".repeat(max_suffix + 1));
    for tail in [
        b"\xe7\x95".as_slice(),
        b"\xe7\x95\x8c\xed\xa0\x80\x1b[m",
        b"\xe7\x95\x8c\xe3\x80\xff\x1b[m",
        b"\xe7\x95\x8c\xf0\x80\x80\x80\x1b[m",
        "界\x1b[m".as_bytes(),
        "界🙂\x1b[m".as_bytes(),
        b"\xe7\x20\x8c 1\x1b[m",
        b"\xf0\x9f\x99\xff 2\x1b[0m",
        "界\u{9b} 3\x1b[m".as_bytes(),
        too_long.as_bytes(),
    ] {
        assert_eq!(t.try_print_styled_wide(tail), None);
        assert_eq!(t.frame().unwrap(), before);
    }
    let fits = format!("界{}\x1b[m", "a".repeat(max_suffix));
    t.vt.parser.set_ascii_batching(false);
    assert_eq!(t.try_print_styled_wide(fits.as_bytes()), None);
    assert_eq!(t.frame().unwrap(), before);
    if graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
        t.vt.parser.set_ascii_batching(true);
        assert_eq!(t.try_print_styled_wide(fits.as_bytes()), Some(fits.len()));
    }
}

#[test]
fn styled_wide_matches_scalar_dispatch_at_every_split() {
    let mut stream = concat!(
        "\x1b[1;31m安装完成\x1b[0m\x1b[3b\u{301}\x1b[6n\r\n",
        "\x1b[4;58;5;33m🙂あ𠀀한\x1b[m\x1b[6n\r\n",
        "\x1b[1;31m状态 200\x1b[0m\x1b[3b\x1b[6n\r\n",
        "\x1b[4;58;5;33mタスク ready\x1b[m\x1b[34m🙂 X\x1b[0m\x1b[6n\r\n",
        "\x1b[1\"q\x1b]8;;https://example.test/path\x07\x1b[31m𠀀한글\x1b[m",
        "\x1b[91m界\x1b[0m\x1b[1;32m𰀀 7\x1b[0m\u{301}\x1b[b\r\n",
        "旧旧旧旧旧旧\r\x1b[33m東京 ab\x1b[m\x1b]8;;\x07\x1b[0\"q\r\n",
        "\x1b[1;31m状态 A1\u{fe0f}\u{20e3}\x1b[0m\x1b[32m🙂\u{fe0e} ok\x1b[m\r\n",
        "\x1b[31m한글가\u{11a8}\x1b[0m\x1b[4h\x1b[32m状態 ok\x1b[m\x1b[4l",
        "\x1b(0\x1b[31m中文 qqq\x1b[m\x1b(B\x1b[6n\r\n",
    )
    .as_bytes()
    .to_vec();
    stream.extend_from_slice(b"\x1b[31m\xe7\x95\x8c A\xff\x1b[0m\x1b[6n");
    let now = Instant::now();
    for cols in [8, 40] {
        for cut in 0..=stream.len() {
            let setup = || {
                let mut t = batch_terminal(3, cols, true, 16);
                t.enable_hyperlinks(|_, _| true);
                t
            };
            let (mut fast, mut scalar) = (setup(), setup());
            scalar.vt.parser.set_ascii_batching(false);
            for part in [&stream[..cut], &stream[cut..]] {
                let reply = ordinary_feed(&mut scalar, part, now);
                assert_eq!(fast.feed_at(part, now).unwrap(), reply.bytes, "split {cut}");
                assert_batch_state(&fast, &scalar);
                assert_eq!(
                    fast.vt.parser.pending_kind(),
                    scalar.vt.parser.pending_kind()
                );
            }
        }
    }
}

#[test]
fn styled_wide_keeps_observed_offsets_and_overlong_labels_on_the_streaming_path() {
    let now = Instant::now();
    for n in [15, 16, 17] {
        let text = format!(
            "\x1b]133;A\x07$ \x1b]133;B\x07run\r\n\x1b]133;C;id=one;cmdline_url=run\x07\x1b[31m{} 123\x1b[0m\x1b[32m東京 ok\x1b[m\r\n\x1b]133;D;0;id=one\x07",
            "カ".repeat(n)
        );
        for observe in [false, true] {
            let setup = || {
                let mut t = Terminal::new(4, 80).unwrap();
                t.enable_grapheme_clusters();
                if observe {
                    t.observe_command_blocks();
                }
                t
            };
            let (mut fast, mut scalar) = (setup(), setup());
            scalar.vt.parser.set_ascii_batching(false);
            let reply = ordinary_feed(&mut scalar, text.as_bytes(), now);
            assert_eq!(fast.feed_at(text.as_bytes(), now).unwrap(), reply.bytes);
            assert_batch_state(&fast, &scalar);
            if observe {
                let a = &fast.completed_command_blocks().unwrap()[0];
                let b = &scalar.completed_command_blocks().unwrap()[0];
                assert!(a.output.is_ok());
                assert_eq!(a.output, b.output);
                assert_eq!(a.output_source, b.output_source);
                assert_eq!(a.output_annotations, b.output_annotations);
            }
        }
    }
}

#[test]
fn short_sgr_single_fields_and_pairs_match_ordinary_pen_updates() {
    let now = Instant::now();
    let mut fast = batch_terminal(3, 16, true, 16);
    let mut scalar = batch_terminal(3, 16, true, 16);
    for prefix in [
        "", "0;", "1;", "2;", "3;", "4;", "5;", "6;", "7;", "8;", "9;",
    ] {
        for value in 0..=99 {
            // Include leading zeroes and incomplete color groups. The
            // suffix gives the Hosted parser a full eight-byte lookahead.
            let command = format!("\x1b[{prefix}{value:02}m");
            let input = format!("{command}label");
            let initial = b"\x1b[0;4;37;46;58;5;123m";
            for terminal in [&mut fast, &mut scalar] {
                terminal.feed_at(initial, now).unwrap();
            }
            assert_eq!(
                fast.dispatch_hosted_text(input.as_bytes(), 0, None),
                command.len(),
                "{command:?}"
            );
            ordinary_feed(&mut scalar, command.as_bytes(), now);
            assert_eq!(fast.vt.screen.current_fg, scalar.vt.screen.current_fg);
            assert_eq!(fast.vt.screen.current_bg, scalar.vt.screen.current_bg);
            assert_eq!(fast.vt.screen.current_flags, scalar.vt.screen.current_flags);
            assert_eq!(
                fast.underline_pen.as_ref().unwrap().current,
                scalar.underline_pen.as_ref().unwrap().current
            );
        }
    }
}

#[test]
fn short_sgr_indexed_colors_match_ordinary_pen_updates() {
    let now = Instant::now();
    for underline in [false, true] {
        let setup = || {
            let mut terminal = Terminal::new(3, 16).unwrap();
            if underline {
                terminal.enable_underline_colors();
            }
            terminal
        };
        let (mut fast, mut scalar) = (setup(), setup());
        for plane in [38, 48, 58] {
            for prefix in ["", "1;"] {
                for index in [0, 1, 15, 16, 99, 127, 254, 255, 256, 999] {
                    // An out-of-range index must leave the color intact
                    // while still applying an explicit leading bold.
                    let command = format!("\x1b[{prefix}{plane};5;{index:03}m");
                    for terminal in [&mut fast, &mut scalar] {
                        terminal.feed_at(b"\x1b[0;4;37;46;58;5;123m", now).unwrap();
                    }
                    assert_eq!(
                        fast.dispatch_hosted_text(command.as_bytes(), 0, None),
                        command.len(),
                        "{command:?}"
                    );
                    ordinary_feed(&mut scalar, command.as_bytes(), now);
                    assert_eq!(fast.vt.screen.current_fg, scalar.vt.screen.current_fg);
                    assert_eq!(fast.vt.screen.current_bg, scalar.vt.screen.current_bg);
                    assert_eq!(fast.vt.screen.current_flags, scalar.vt.screen.current_flags);
                    assert_eq!(
                        fast.underline_pen.as_ref().map(|pen| pen.current),
                        scalar.underline_pen.as_ref().map(|pen| pen.current)
                    );
                }
            }
        }
    }
}

#[test]
fn hosted_short_sgr_matches_ordinary_dispatch_at_every_split() {
    let stream = b"\x1b[1\"q\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=one;command=probe\x07\
        \x1b[1;38;2;12;63;124;48;2;7;23;45mOK 2\x1b[0m\
        \x1b[4;58;5;123mUL#\x1b[m\x1b[48;5;99mBG \x1b[0m\
        \x1b[1;4;38;2;0;122;51;48;2;11;0;17mA\x1b[58;2;23;45;67;21mB\
        \x1b[38;2;0;98;009;48;2;11;7;255m0\x1b[1;38;2;9;12;134;48;2;009;3;01m1\
        \x1b[38;2;1;2;3;48;2;4;5m2\x1b[38;2;1;2;3;48;2;4;5;256;22m3\
        \x1b[38;2;1;2;3;48;2;4;;5m4\x1b[1;38;2;1;2;3;48;2;1;12;1234m5\
        \x1b[38;2;1;2;255mL\x1b[48;2;000;17;173mM\x1b[58;2;002;003;254mN\
        \x1b[038;002;12;34;56mO\x1b[38;2;12;34;56;53mP\x1b[48;2;12;34mQ\
        \x1b[22m\x1b[1;38;2;0;45;255mX\x1b[22m\x1b[1;48;2;24;0;173mY\
        \x1b[22m\x1b[001;058;2;2;3;254mZ\x1b[22m\x1b[1;58;2;256;0;1ma\
        \x1b[22m\x1b[1;38;2;1;2;3;22mb\x1b[1;48;2;1;2mc\
        \x1b[38;2;1;02;003md\x1b[1;48;2;0;77;255me\x1b[1;58;2;225;0;01mf\
        \x1b[1;38;2;1234;2;3mg\x1b[1;48;2;9;8;7;22mh\x1b[1;58;2;1;;2mi\
        \x1b[48;2;1:2:3mj\x1b[38;2;12;34;56;1mk\
        \x1b[38;2;256;1;2mR\x1b[48;2;12;34;56;mS\x1b[58;2;999;255;256mT\
        \x1b[38;5;015mU\x1b[48;5;25mV\x1b[58;5;255mW\
        \x1b[4:3;38:2::12:34:56;48:5:42mC\x1b[38;2;;12;34mD\
        \x1b[48;2;256;7;0;5mE\x1b[58;2;300;1;0mF\x1b[38;5mG\
        \x1b[000mH\x1b[mI\x1b[1;2;3;4;5;7;8;9;21;22;23;24;25mJ\
        \x1b[?1049h\x1b[7malt\x1b[?1049l\x1b[1;31mK\x1b[0m\x1b]133;D;0;id=one\x07\
        \x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=two;command=break\x07\
        \x1b[?1049h\x1b[?1047l\x1b[1mZ\x1b]133;D;0;id=two\x07\
        \x1b[1;31mstatus 2\x1b[0m\x1b[3b\xef\xb8\x8f\xe2\x83\xa3\
        q\x1b[3bz\x1b[1m\x1b[2be\x1b[0m\xcc\x81\x1b[6n";
    let now = Instant::now();
    for observe in [false, true] {
        for split in 0..=stream.len() {
            let setup = || {
                let mut terminal = Terminal::new(4, 80).unwrap();
                terminal.enable_grapheme_clusters();
                terminal.enable_underline_colors();
                if observe {
                    terminal.observe_command_blocks();
                }
                terminal
            };
            let (mut expected, mut actual) = (setup(), setup());
            for chunk in [&stream[..split], &stream[split..]] {
                let old = ordinary_feed(&mut expected, chunk, now);
                let new = actual.feed_bounded_at(chunk, now).unwrap();
                assert_eq!((new.bytes, new.limit_error), (old.bytes, old.limit_error));
                assert_eq!(
                    actual.frame().unwrap(),
                    expected.frame().unwrap(),
                    "split {split}, observe {observe}"
                );
                assert_eq!(actual.unsupported_events(), expected.unsupported_events());
                assert_eq!(
                    actual.vt.parser.pending_kind(),
                    expected.vt.parser.pending_kind()
                );
                assert_eq!(
                    actual.vt.parser.has_repeat_source(),
                    expected.vt.parser.has_repeat_source()
                );
                if observe {
                    let skip = |terminal: &Terminal| {
                        terminal
                            .command_blocks
                            .as_ref()
                            .unwrap()
                            .can_skip_sgr_observation(terminal.vt.screen.use_alt_buffer)
                    };
                    assert_eq!(skip(&actual), skip(&expected), "observer at split {split}");
                }
            }
            if observe {
                let old = &expected.completed_command_blocks().unwrap()[0];
                let new = &actual.completed_command_blocks().unwrap()[0];
                assert!(new.output.is_ok());
                assert!(!new.output_annotations.as_ref().unwrap().spans.is_empty());
                assert_eq!(new.output, old.output);
                assert_eq!(new.output_source, old.output_source);
                assert_eq!(new.output_annotations, old.output_annotations);
                let old = &expected.completed_command_blocks().unwrap()[1];
                let new = &actual.completed_command_blocks().unwrap()[1];
                assert_eq!(
                    new.output,
                    Err(crate::command_blocks::OutputUnavailable::ScreenOperation)
                );
                assert_eq!(new.output, old.output);
                assert_eq!(new.output_source, old.output_source);
            }
        }
    }
}

#[test]
fn decst8c_restores_tabs_after_custom_stops_at_every_split() {
    let command = b"\x1b[?005W";
    for cut in 0..=command.len() {
        let mut terminal = Terminal::new(3, 25).unwrap();
        terminal.feed(b"\x1b[3g\x1b[4G\x1bH\x1b[2;25H").unwrap();
        terminal.feed(b"x").unwrap();
        let before = terminal.frame().unwrap();
        assert!(before.cursor().pending_wrap);
        terminal.feed(&command[..cut]).unwrap();
        terminal.feed(&command[cut..]).unwrap();
        assert_eq!(terminal.frame().unwrap(), before);
        terminal.feed(b"\r\t").unwrap();
        assert_eq!(terminal.frame().unwrap().cursor().col, 8);
        terminal.feed(b"\x1b[2I").unwrap();
        assert_eq!(terminal.frame().unwrap().cursor().col, 24);
        terminal.feed(b"\x1b[2Z").unwrap();
        assert_eq!(terminal.frame().unwrap().cursor().col, 8);
        assert_eq!(terminal.unsupported_count(), 0);
    }
}

#[test]
fn hosted_mode_controls_reject_colon_fields_at_every_split() {
    let packet = b"\x1b[?25;1049:7l\x1b[?1004:1049h\x1b[20:4h\x1b[?2048:2031h\x1b[?2027;2004:7h\
                   \x1b[?25:7$p\x1b[?1048:7$p\x1b[?7;25:6$p\x1b[4:6$p\
                   \x1b[?25$p\x1b[?7$p\x1b[?1049$p\x1b[?1004$p\x1b[20$p\x1b[4$p\
                   \x1b[?2048$p\x1b[?2027$p\x1b[?2031$p\x1b[?7;25$p";
    let expected = b"\x1b[?25;1$y\x1b[?7;1$y\x1b[?1049;2$y\x1b[?1004;2$y\x1b[20;2$y\x1b[4;2$y\
                      \x1b[?2048;2$y\x1b[?2027;2$y\x1b[?2031;2$y\x1b[?7;1$y";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(3, 12).unwrap();
        terminal.enable_in_band_resize();
        terminal.enable_grapheme_cluster_negotiation();
        terminal.set_color_defaults(TerminalDefaultColors::default());
        terminal.feed(b"primary").unwrap();
        let mut replies = terminal.feed(&packet[..split]).unwrap();
        replies.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(replies, expected, "split {split}");
        assert!(terminal.visible_text().starts_with("primary"));
        assert_eq!(terminal.unsupported_count(), 0);
    }
}

#[test]
fn malformed_mode_controls_preserve_synchronized_publication() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    let now = Instant::now();
    terminal.begin_update(true);
    terminal.feed_at(b"\x1b[?2026hA", now).unwrap();
    for byte in b"\x1b[?2026:25l" {
        assert!(terminal.feed_at(&[*byte], now).unwrap().is_empty());
    }
    assert!(terminal.publication_held_at(now));
    assert!(terminal.take_completed_sync_frame().is_none());
    terminal.feed_at(b"B\x1b[?2026lC", now).unwrap();
    assert!(!terminal.publication_held_at(now));
    let completed = terminal.take_completed_sync_frame().unwrap();
    let cells = &completed.rows()[0].cells;
    assert_eq!(
        (cells[0].character, cells[1].character, cells[2].character),
        ('A', 'B', ' ')
    );
    assert!(terminal.visible_text().starts_with("ABC"));
}

#[test]
fn malformed_mode_controls_preserve_observed_command_output() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    terminal.observe_command_blocks();
    terminal
        .feed(
            b"\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=one;command=probe\x07\
                A\x1b[?1049:7h\x1b[?25:7s\x1b[?25:7r\x1b[?25:7$pB\x1b]133;D;0;id=one\x07",
        )
        .unwrap();
    let blocks = terminal.completed_command_blocks().unwrap();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].output.as_deref(), Ok("AB"));
}

#[test]
fn cursor_save_aliases_keep_the_slot_and_report_it_across_reset() {
    const QUERY: &[u8] = b"\x1b[?1048$p";
    for save in [b"\x1b7".as_slice(), b"\x1b[s", b"\x1b[?1048h"] {
        for restore in [b"\x1b8".as_slice(), b"\x1b[u", b"\x1b[?1048l"] {
            for chunk in 1..=QUERY.len() {
                let mut terminal = Terminal::new(4, 8).unwrap();
                assert_eq!(terminal.feed(QUERY).unwrap(), b"\x1b[?1048;1$y");
                terminal.feed(b"\x1b[2;3H").unwrap();
                let saved = terminal.frame().unwrap().cursor();
                let stream = [save, QUERY, b"\x1b[4;7H", restore, QUERY].concat();
                let mut replies = Vec::new();
                for bytes in stream.chunks(chunk) {
                    replies.extend(terminal.feed(bytes).unwrap());
                }
                assert_eq!(replies, b"\x1b[?1048;1$y\x1b[?1048;1$y");
                assert_eq!(terminal.frame().unwrap().cursor(), saved);
                assert_eq!(
                    terminal
                        .feed(&[b"\x1bc".as_slice(), QUERY].concat())
                        .unwrap(),
                    b"\x1b[?1048;1$y"
                );
            }
        }
    }
}

#[test]
fn alternate_mode_queries_follow_the_live_screen_across_aliases() {
    for enter in [47, 1047, 1049] {
        for leave in [47, 1047, 1049] {
            for chunk in 1..=8 {
                let mut terminal = Terminal::new(3, 12).unwrap();
                let query = b"\x1b[?47$p\x1b[?1047$p\x1b[?1049$p";
                assert_eq!(
                    terminal.feed(query).unwrap(),
                    b"\x1b[?47;2$y\x1b[?1047;2$y\x1b[?1049;2$y"
                );
                let stream = format!("\x1b[?{enter}h");
                for bytes in stream.as_bytes().chunks(chunk) {
                    terminal.feed(bytes).unwrap();
                }
                assert!(terminal.alternate_screen_active());
                assert_eq!(
                    terminal.feed(query).unwrap(),
                    b"\x1b[?47;1$y\x1b[?1047;1$y\x1b[?1049;1$y"
                );
                let stream = format!("\x1b[?{leave}l");
                for bytes in stream.as_bytes().chunks(chunk) {
                    terminal.feed(bytes).unwrap();
                }
                assert!(!terminal.alternate_screen_active());
                assert_eq!(
                    terminal.feed(query).unwrap(),
                    b"\x1b[?47;2$y\x1b[?1047;2$y\x1b[?1049;2$y"
                );
            }
        }
    }
}

#[test]
fn invalid_scroll_margins_preserve_cursor_wrap_and_existing_region() {
    for sequence in [b"\x1b[4;2r".as_slice(), b"\x1b[3;3r", b"\x1b[6;99r"] {
        for cut in 0..=sequence.len() {
            let mut terminal = Terminal::new(5, 4).unwrap();
            terminal.feed(b"\x1b[2;4r\x1b[3;1HABCD").unwrap();
            let before = terminal.frame().unwrap();
            assert!(before.cursor().pending_wrap);
            terminal.feed(&sequence[..cut]).unwrap();
            terminal.feed(&sequence[cut..]).unwrap();
            assert_eq!(terminal.frame().unwrap(), before);
            assert_eq!(
                (
                    terminal.vt.screen.scroll_region_top,
                    terminal.vt.screen.scroll_region_bottom
                ),
                (1, 3)
            );
        }
    }
    let mut terminal = Terminal::new(5, 4).unwrap();
    terminal.feed(b"\x1b[2;4r\x1b[?6h\x1b[2;99r").unwrap();
    assert_eq!(
        (
            terminal.vt.screen.scroll_region_top,
            terminal.vt.screen.scroll_region_bottom
        ),
        (1, 4)
    );
    assert_eq!(terminal.frame().unwrap().cursor().paint_position(), (1, 0));
    terminal.feed(b"\x1b[r").unwrap();
    assert_eq!(
        (
            terminal.vt.screen.scroll_region_top,
            terminal.vt.screen.scroll_region_bottom
        ),
        (0, 4)
    );
    assert_eq!(terminal.frame().unwrap().cursor().paint_position(), (0, 0));
}

#[test]
fn key_format_queries_report_encoding_and_preserve_tabs() {
    for chunk in 1..=8 {
        let mut terminal = Terminal::new(2, 16).unwrap();
        terminal.feed(b"\x1b[>4;2m").unwrap();
        let tabs = terminal.vt.screen.tab_stops.clone();
        for (format, expected) in [(0, 0), (1, 1), (2, 1), (65535, 1), (1, 1)] {
            let stream = format!("\x1b[>4;{format}f\x1b[?04g\x1b[?3g\x1b[?0g");
            let mut reply = Vec::new();
            for bytes in stream.as_bytes().chunks(chunk) {
                reply.extend(terminal.feed(bytes).unwrap());
            }
            assert_eq!(reply, format!("\x1b[>4;{expected}f").as_bytes());
            assert_eq!(terminal.vt.screen.tab_stops, tabs);
            assert_eq!(
                terminal.encode_key("a", false, false, true).unwrap(),
                if expected == 1 {
                    b"\x1b[97;5u".as_slice()
                } else {
                    b"\x1b[27;5;97~"
                }
            );
        }
        assert!(terminal
            .feed(b"\x1b[?4:0g\x1b[?4;0g\x1b[?4 g")
            .unwrap()
            .is_empty());
        assert_eq!(terminal.vt.screen.tab_stops, tabs);
        terminal.feed(b"\t").unwrap();
        assert_eq!(terminal.frame().unwrap().cursor().col, 8);
        terminal.feed(b"\x1b[g\r\t").unwrap();
        assert_eq!(terminal.frame().unwrap().cursor().col, 15);
        terminal.feed(b"\x1b[4G\x1bH").unwrap();
        assert!(terminal.vt.screen.tab_stops[3]);
        terminal.feed(b"\x1b[3g").unwrap();
        assert!(terminal.vt.screen.tab_stops.iter().all(|stop| !stop));
    }
}

#[test]
fn key_format_negotiation_preserves_pending_wrap_and_changes_key_bytes() {
    let negotiation = b"\x1b[>4;2m\x1b[>4;1f";
    for cut in 0..=negotiation.len() {
        let mut terminal = Terminal::new(2, 4).unwrap();
        terminal.feed(b"ABCD").unwrap();
        let before = terminal.frame().unwrap();
        assert!(before.cursor().pending_wrap);
        terminal.feed(&negotiation[..cut]).unwrap();
        terminal.feed(&negotiation[cut..]).unwrap();
        assert_eq!(terminal.frame().unwrap(), before);
        assert_eq!(
            terminal.encode_key("a", false, false, true).unwrap(),
            b"\x1b[97;5u"
        );
        terminal.feed(b"X").unwrap();
        assert_eq!(terminal.visible_text(), "ABCD\nX   ");
    }
}

#[test]
fn directory_reports_keep_authority_and_ignore_invalid_paths() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    terminal.enable_window_updates();
    assert_eq!(terminal.reported_directory_uri(), None);
    terminal
        .feed(b"\x1b]7;file://ssh-host/projects/shared%20terminal\x1b\\")
        .unwrap();
    assert_eq!(
        terminal.reported_directory_uri(),
        Some("file://ssh-host/projects/shared%20terminal")
    );
    for invalid in [
        &b"\x1b]7;file://ssh-host/projects/%00\x07"[..],
        &b"\x1b]7;file://guest@ssh-host/projects\x07"[..],
        &b"\x1b]7;http://ssh-host/projects\x07"[..],
    ] {
        assert!(terminal.feed(invalid).unwrap().is_empty());
        assert_eq!(
            terminal.reported_directory_uri(),
            Some("file://ssh-host/projects/shared%20terminal")
        );
    }
}

#[test]
fn palette_queries_keep_order_and_only_changed_colors_publish() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    let initial = TerminalDefaultColors {
        background: (22, 33, 44),
        ..TerminalDefaultColors::default()
    };
    terminal.set_color_defaults(initial);
    let (initial_revision, _) = terminal.paint_colors().unwrap();
    let reply = terminal
        .feed(b"\x1b]4;202;#12e371;202;?\x07\x1b[5n\x1b]11;?\x1b\\\x1b]12;rgb:1/2/3\x07")
        .unwrap();
    assert_eq!(
        reply,
        b"\x1b]4;202;rgb:1212/e3e3/7171\x07\x1b[0n\x1b]11;rgb:1616/2121/2c2c\x1b\\"
    );
    let (changed_revision, colors) = terminal.paint_colors().unwrap();
    assert_eq!(changed_revision, initial_revision + 2);
    assert_eq!(colors.palette_color(202), (18, 227, 113));
    assert_eq!(colors.cursor_override(), Some((17, 34, 51)));
    assert_eq!(
        terminal.feed(b"\x1b]12;?\x07").unwrap(),
        b"\x1b]12;rgb:1111/2222/3333\x07"
    );
    let (still, unchanged) = terminal.paint_colors().unwrap();
    assert_eq!(still, changed_revision);
    assert!(Arc::ptr_eq(&colors, &unchanged));

    let next = TerminalDefaultColors {
        background: (1, 2, 3),
        ..initial
    };
    terminal.set_color_defaults(next);
    assert_eq!(
        terminal.paint_colors().unwrap().1.palette_color(202),
        (18, 227, 113)
    );
    terminal.feed(b"\x1b]104;202\x07\x1b]112\x07").unwrap();
    let reset = terminal.paint_colors().unwrap().1;
    assert_eq!(reset.palette_color(202), ColorState::default_256_color(202));
    assert_eq!(reset.cursor_override(), None);
    terminal.feed(b"\x1b]11;#aaaaff\x07\x1bc").unwrap();
    assert_eq!(
        terminal.paint_colors().unwrap().1.effective_background(),
        (1, 2, 3)
    );
}

#[test]
fn window_updates_share_bounded_title_state_and_keep_bell_out_of_osc() {
    let mut terminal = Terminal::new(4, 10).unwrap();
    terminal.enable_window_updates();
    terminal
        .feed("\x1b]2;title\u{202e}\x07\x1b[22;2t".as_bytes())
        .unwrap();
    let update = terminal.take_window_updates();
    assert_eq!(update.title.as_deref(), Some("title"));
    assert!(!update.bell);
    assert_eq!(terminal.window_title(), Some("title"));
    assert_eq!(
        terminal
            .feed(b"\x1b]2;other\x1b\\\x1b[23;2t\x1b[21t\x07\x07")
            .unwrap(),
        b"\x1b]ltitle\x1b\\"
    );
    let update = terminal.take_window_updates();
    assert_eq!(update.title.as_deref(), Some("title"));
    assert!(update.bell);
    let update = terminal.take_window_updates();
    assert!(update.title.is_none());
    assert!(!update.bell);
}

#[test]
fn csi_bell_and_utf8_recovery_survive_every_feed_split() {
    let bytes = "XY\x1b[2;\x073H!\x1b[9;界\x1b[6n".as_bytes();
    for cut in 0..=bytes.len() {
        let mut terminal = Terminal::new(4, 10).unwrap();
        terminal.enable_window_updates();
        let mut replies = terminal.feed(&bytes[..cut]).unwrap();
        let bell = terminal.take_window_updates().bell;
        replies.extend(terminal.feed(&bytes[cut..]).unwrap());
        assert_ne!(bell, terminal.take_window_updates().bell, "cut {cut}");
        assert_eq!(replies, b"\x1b[2;6R", "cut {cut}");
        assert_eq!(
            terminal.visible_text().lines().nth(1).unwrap().trim_end(),
            "  !界"
        );
        assert_eq!(terminal.unsupported_count(), 0, "cut {cut}");
    }
}

#[test]
fn discarded_escape_releases_a_new_query_at_every_feed_split() {
    let bytes = b"AB\x1b%%%%%%%%%\x07\r\x1b[6nZ";
    for cut in 0..=bytes.len() {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal.enable_window_updates();
        let mut replies = terminal.feed(&bytes[..cut]).unwrap();
        let bell = terminal.take_window_updates().bell;
        replies.extend(terminal.feed(&bytes[cut..]).unwrap());
        assert_ne!(bell, terminal.take_window_updates().bell, "cut {cut}");
        assert_eq!(replies, b"\x1b[1;1R", "cut {cut}");
        assert_eq!(
            terminal.visible_text().lines().next().unwrap().trim_end(),
            "ZB"
        );
    }
}

#[test]
fn focus_and_pointer_encoding_follows_negotiated_modes() {
    let mut terminal = Terminal::new(4, 10).unwrap();
    assert_eq!(terminal.encode_focus(true), None);
    assert_eq!(terminal.encode_mouse(MouseInput::Press(0), 2, 1, 0), None);
    terminal.feed(b"\x1b[?1004;1002;1006h").unwrap();
    assert_eq!(terminal.encode_focus(true), Some(b"\x1b[I".as_slice()));
    assert_eq!(terminal.encode_focus(false), Some(b"\x1b[O".as_slice()));
    assert_eq!(
        terminal
            .encode_mouse(MouseInput::Press(0), 2, 1, 16)
            .unwrap(),
        b"\x1b[<16;3;2M"
    );
    assert_eq!(
        terminal.encode_mouse(MouseInput::Motion(None), 3, 1, 0),
        None
    );
    assert_eq!(
        terminal
            .encode_mouse(MouseInput::Motion(Some(0)), 3, 1, 0)
            .unwrap(),
        b"\x1b[<32;4;2M"
    );
    assert_eq!(
        terminal
            .encode_mouse(MouseInput::Release(0), 3, 1, 0)
            .unwrap(),
        b"\x1b[<0;4;2m"
    );
    assert_eq!(
        terminal.encode_mouse(MouseInput::WheelUp, 2, 1, 0).unwrap(),
        b"\x1b[<64;3;2M"
    );
    assert_eq!(terminal.encode_mouse(MouseInput::Press(0), 10, 1, 0), None);
    terminal
        .feed(b"\x1b[?1004;1002;1006l\x1b[?1007;1049;1h")
        .unwrap();
    assert_eq!(terminal.encode_focus(false), None);
    assert_eq!(
        terminal.encode_mouse(MouseInput::WheelUp, 2, 1, 0).unwrap(),
        b"\x1bOA"
    );
    terminal.feed(b"\x1b[?1049l").unwrap();
    assert_eq!(terminal.encode_mouse(MouseInput::WheelUp, 2, 1, 0), None);
}

#[test]
fn row_effects_are_already_applied_exactly_once() {
    let mut t = Terminal::new(3, 12).unwrap();
    t.feed(b"abcdef\r\x1b[2C\x1b[2P").unwrap();
    assert!(t.visible_text().starts_with("abef"));
    t.feed(b"\x1b[2@XY").unwrap();
    assert!(t.visible_text().starts_with("abXYef"));
    t.feed(b"\x1b[2X").unwrap();
    assert!(t.visible_text().starts_with("abXY  "));
    t.feed(b"\r\x1b[2K").unwrap();
    assert!(t.visible_text().lines().next().unwrap().trim().is_empty());
}

#[test]
fn alternate_saved_slots_repeated_entry_and_resize() {
    let mut t = Terminal::new(4, 12).unwrap();
    t.feed(b"PRIMARY\x1b[31m\x1b[?1049hALT\x1b[?1048hX\x1b[?1048lY\x1b[?1049h")
        .unwrap();
    assert!(t.vt.screen.use_alt_buffer);
    assert!(t.visible_text().trim().is_empty());
    assert_eq!(t.vt.screen.cursor_col, 11);
    assert_eq!(t.frame().unwrap().stamp().screen, Screen::Alternate);
    t.resize(5, 14).unwrap();
    t.feed(b"\x1b[?7l\x1b[?1049lZ").unwrap();
    assert!(!t.vt.screen.use_alt_buffer);
    assert!(t.visible_text().starts_with("PRIMARYZ"));
    assert!(t.vt.protocol.modes().contains(&7));
    assert_eq!(t.vt.screen.current_fg, crate::Color::Red);
    assert_eq!(t.unsupported_count(), 0);
}

#[test]
fn mode47_and_1047_retain_on_entry_1047_clears_on_exit_and_slots_swap_once() {
    let mut t = Terminal::new(4, 12).unwrap();
    t.feed(b"\x1b[=2u\x1b[?47hA\x1b[=4u\x1b[?47h").unwrap();
    assert_eq!(t.vt.protocol.keyboard_enhancement_flags(), 4);
    t.feed(b"\x1b[?47l").unwrap();
    assert_eq!(t.vt.protocol.keyboard_enhancement_flags(), 2);
    t.feed(b"\x1b[?47h").unwrap();
    assert!(t.visible_text().starts_with('A'));
    t.feed(b"\x1b[?47l\x1b[?1047h").unwrap();
    assert!(t.visible_text().starts_with('A'));
    assert_eq!(t.vt.screen.cursor_col, 1);
    t.feed(b"\x1b[?1047l\x1b[?47h").unwrap();
    assert!(t.visible_text().trim().is_empty());
    assert_eq!(t.vt.screen.cursor_col, 1);
}

#[test]
fn erase_and_region_edits_use_shared_screen() {
    let mut t = Terminal::new(4, 8).unwrap();
    t.feed(b"111\r\n222\r\n333\r\n444\x1b[2;1H\x1b[L").unwrap();
    assert!(t.visible_text().lines().nth(1).unwrap().trim().is_empty());
    assert!(t.visible_text().lines().nth(2).unwrap().starts_with("222"));
    t.feed(b"\x1b[M").unwrap();
    assert!(t.visible_text().lines().nth(1).unwrap().starts_with("222"));
    t.feed(b"\x1b[2;3r\x1b[S").unwrap();
    assert!(t.visible_text().lines().next().unwrap().starts_with("111"));
    assert!(t.visible_text().lines().nth(1).unwrap().starts_with("333"));
    t.feed(b"\x1b[2J").unwrap();
    assert!(t.visible_text().trim().is_empty());
    assert_eq!(t.unsupported_count(), 0);
}

#[test]
fn ed2_replaces_protected_wide_cells_with_background_blanks() {
    let mut t = Terminal::new(2, 4).unwrap();
    t.feed("\x1b[41m\x1b[1\"q中XQ".as_bytes()).unwrap();
    assert!(t.vt.screen.pending_wrap);
    t.feed(b"\x1b[?2J").unwrap();
    assert_eq!(t.vt.screen.grid.get(0, 0).character, '中');
    let (row, col) = (t.vt.screen.cursor_row, t.vt.screen.cursor_col);
    t.feed(b"\x1b[2J").unwrap();
    assert_eq!((t.vt.screen.cursor_row, t.vt.screen.cursor_col), (row, col));
    assert!(!t.vt.screen.pending_wrap);
    for row in 0..t.vt.screen.grid.rows() {
        for col in 0..t.vt.screen.grid.cols() {
            let cell = t.vt.screen.grid.get(row, col);
            assert_eq!(cell.character, ' ');
            assert_eq!(cell.background, crate::Color::Red);
            assert_eq!(cell.flags, crate::StyleFlags::default());
        }
    }
}

#[test]
fn cleared_screens_do_not_join_new_text_using_erased_soft_wraps() {
    let mut terminal = Terminal::new(3, 4).unwrap();
    terminal.feed(b"12345").unwrap();
    assert!(terminal.frame().unwrap().rows()[0].wrapped);
    terminal.feed(b"\x1b[2J\x1b[H\r\nnew").unwrap();
    assert!(!terminal.frame().unwrap().rows()[0].wrapped);

    terminal
        .feed(b"\x1b[?1049h\x1b[H12345\x1b[?1049l\x1b[?47h")
        .unwrap();
    assert!(terminal.frame().unwrap().rows()[0].wrapped);
    terminal.feed(b"\x1b[?47l\x1b[?1049h\x1b[H\r\nalt").unwrap();
    assert!(!terminal.frame().unwrap().rows()[0].wrapped);
}

#[test]
fn display_erase_cursor_row_wrap_policy_matches_clear_right_and_clear_left() {
    let mut terminal = Terminal::new(3, 4).unwrap();
    terminal.feed(b"123456789").unwrap();
    assert!(terminal.frame().unwrap().rows()[0].wrapped);
    assert!(terminal.frame().unwrap().rows()[1].wrapped);

    // jsh uses CHA/CUU/ED to redraw its prompt after a previous long line.
    terminal.feed(b"\x1b[1G\x1b[1A\x1b[Jcmd\r\nout").unwrap();
    let frame = terminal.frame().unwrap();
    assert!(frame.rows()[0].wrapped);
    assert!(!frame.rows()[1].wrapped);
    assert_eq!(frame.rows()[1].cells[0].character, 'c');
    assert_eq!(frame.rows()[2].cells[0].character, 'o');

    terminal.feed(b"\x1b[1;2H\x1b[J").unwrap();
    assert!(!terminal.frame().unwrap().rows()[0].wrapped);
    // Re-establish a continuation before ED1: its cursor row retains the mark.
    terminal.feed(b"\x1b[HABCDE\x1b[1;4H\x1b[1J").unwrap();
    assert!(terminal.frame().unwrap().rows()[0].wrapped);

    terminal
        .feed(b"\x1b[H1\x1b[1\"q2\x1b[0\"q345\x1b[H\x1b[?2J")
        .unwrap();
    let frame = terminal.frame().unwrap();
    assert!(frame.rows()[0].wrapped);
    assert_eq!(frame.rows()[0].cells[1].character, '2');
}

#[test]
fn host_sequences_fragment_identically_and_unknown_modes_stay_visible() {
    let stream =
        b"PRIMARY\x1b[?1049h\x1b[2J\x1b[2;2HZ\x1b[3b\x1bM\x1bE\x1bD\x1b[?25l\x1b[?1049l\x1b[?9999h";
    let mut a = Terminal::new(4, 16).unwrap();
    let mut b = Terminal::new(4, 16).unwrap();
    a.feed(stream).unwrap();
    for byte in stream {
        b.feed(&[*byte]).unwrap();
    }
    assert_eq!(a.visible_text(), b.visible_text());
    assert_eq!(a.vt.screen.cursor_col, b.vt.screen.cursor_col);
    assert!(!a.frame().unwrap().cursor().visible);
    assert_eq!(a.unsupported_count(), 1);
}

#[test]
fn ascii_row_batches_match_scalar_prints_at_wraps_and_grapheme_boundaries() {
    let make = || {
        let mut terminal = Terminal::new(3, 9).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal.enable_hyperlinks(|_, target| target.starts_with("https://"));
        terminal
    };
    let mut batched = make();
    let mut scalar = make();
    for text in [
        "界界abcdefghi\r\n\x1b[4;58;2;1;2;3mstyled ascii1\u{fe0f}\u{20e3}\x1b[2b",
        "\x1b]8;;https://example.com/ascii\x07ABCDE wide row\x1b]8;;\x07",
        "\x1b[?7l\rreplace-at-the-right-margin\x1b[?7h",
        "\x1b[1;1H\x1b[4hINSERT\x1b[4l\x1b(0jklmnopq\x1b(B",
        "\x1b[1;1H\x1b[58;5;42mhello\u{301}\x1b[2b\x1b[6n",
        "\x1b[2;1H123456789X\x1b[6n",
        "\x1b[1;1H界\x1b[1;2Hab\x1b[6n",
        "\x1b[1;7H\x1b[1;4;58;2;11;22;33m00 \x1b[6nZ",
        "\x1b[2;1H\x1b]8;;https://example.com/short\x07 e\u{301}\x1b[2b\x1b]8;;\x07",
        "\x1b[3;1H\x1b[?7l12#\u{fe0f}\u{20e3}\x1b[2b\x1b[?7h\x1b[6n",
        "\x1b[2;1H\u{0600}ab\x1b[6n",
        "\x1b[1;1H界abcd\x1b[6n",
        "\x1b[2;1Hé e\u{301}\x1b[2b\x1b[6n",
        "\x1b[2;1H\u{0600}\u{0600}abcd\x1b[6n",
        "\x1b[3;6H界xy\x1b[6nZ",
    ] {
        let replies = batched.feed(text.as_bytes()).unwrap();
        let mut scalar_replies = Vec::new();
        for byte in text.bytes() {
            scalar_replies.extend(scalar.feed(&[byte]).unwrap());
        }
        assert_eq!(replies, scalar_replies);
        assert_eq!(batched.unsupported_count(), scalar.unsupported_count());
        let fast = batched.frame().unwrap();
        let slow = scalar.frame().unwrap();
        assert_eq!(fast.rows(), slow.rows());
        assert_eq!(fast.cursor(), slow.cursor());
        for (row, cells) in fast.rows().iter().enumerate() {
            assert_eq!(
                fast.underline_color_runs(row),
                slow.underline_color_runs(row)
            );
            for (column, cell) in cells.cells.iter().enumerate() {
                assert_eq!(
                    fast.cluster_text(row, column),
                    slow.cluster_text(row, column)
                );
                assert_eq!(
                    fast.hyperlink_target(cell.hyperlink_id),
                    slow.hyperlink_target(cell.hyperlink_id)
                );
            }
        }
        assert_eq!(
            batched.history_page(0, 128).unwrap().text,
            scalar.history_page(0, 128).unwrap().text
        );
    }
}

#[test]
fn repeated_ascii_lines_match_bytewise_feed_after_row_edits() {
    let line = "one complete ASCII line with interior spaces and trailing blanks   ";
    for alternate in [false, true] {
        let make = || {
            let mut terminal = Terminal::new(4, 72).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.enable_underline_colors();
            if alternate {
                terminal.feed(b"\x1b[?1049h").unwrap();
            } else {
                terminal.set_history_row_limit(0);
            }
            terminal
        };
        let mut batched = make();
        let mut bytewise = make();
        let repaint = format!("\x1b[H{line}\r\n{line}\n");
        for seq in [
            &repaint,
            &repaint,
            &repaint,
            "\x1b[1;8H\x1b[4;58;2;1;2;3m語\x1b[0m\x1b[2;12H\x1b[3P\x1bM",
            &repaint,
            &repaint,
            "\x1b[1;14H\x1b[4h++\x1b[4l\x1b[1S\x1b[1T",
            &repaint,
        ] {
            batched.feed(seq.as_bytes()).unwrap();
            for byte in seq.bytes() {
                bytewise.feed(&[byte]).unwrap();
            }
            let fast = batched.frame().unwrap();
            let slow = bytewise.frame().unwrap();
            assert_eq!(fast.rows(), slow.rows());
            assert_eq!(fast.cursor(), slow.cursor());
            for row in 0..fast.rows().len() {
                assert_eq!(
                    fast.underline_color_runs(row),
                    slow.underline_color_runs(row)
                );
            }
        }
    }
}

#[test]
fn unsupported_diagnostics_are_bounded_and_omit_payload() {
    let mut t = Terminal::new(3, 10).unwrap();
    t.feed(b"\x1b]52;c;PRIVATE_CLIPBOARD\x07").unwrap();
    for mode in 3000..3050 {
        t.feed(format!("\x1b[?{mode}h").as_bytes()).unwrap();
    }
    assert_eq!(t.unsupported_events().len(), 16);
    assert!(t
        .unsupported_events()
        .iter()
        .all(|s| s.len() < 128 && !s.contains("PRIVATE")));
    assert_eq!(t.unsupported_count(), 51);
}

#[test]
fn keyboard_mode_modifiers_and_unicode_are_rust_owned() {
    let mut t = Terminal::new(3, 10).unwrap();
    assert_eq!(
        t.encode_key("ArrowUp", false, false, false).unwrap(),
        b"\x1b[A"
    );
    t.feed(b"\x1b[?1h").unwrap();
    assert_eq!(
        t.encode_key("ArrowUp", false, false, false).unwrap(),
        b"\x1bOA"
    );
    assert_eq!(
        t.encode_key("ArrowUp", true, false, true).unwrap(),
        b"\x1b[1;6A"
    );
    assert_eq!(
        t.encode_key("界", false, true, false).unwrap(),
        "\x1b界".as_bytes()
    );
    assert_eq!(t.encode_key("c", false, false, true).unwrap(), [3]);
    assert_eq!(t.encode_key("[", false, false, true).unwrap(), [27]);
    assert_eq!(t.encode_key("Tab", true, false, false).unwrap(), b"\x1b[Z");
    assert_eq!(t.encode_key("Enter", false, false, false).unwrap(), b"\r");
    assert!(t.encode_key("界", false, false, true).is_err());
    assert!(t.encode_key("\x1b[2J", false, false, false).is_err());
    assert!(t.encode_key("Dead", false, false, false).is_err());
    t.feed(b"\x1b[=1u").unwrap();
    assert!(t.encode_key("a", false, false, false).is_err());
}

#[test]
fn application_keypad_follows_decnkm_and_yields_to_kitty_keypad_input() {
    use crate::input::{KeypadKey, Modifiers};
    let mut terminal = Terminal::new(3, 10).unwrap();
    let key = |terminal: &Terminal, name, position, num_locked| {
        terminal
            .encode_key_with_keypad(name, None, Modifiers::default(), position, num_locked)
            .unwrap()
    };

    assert_eq!(key(&terminal, "Enter", KeypadKey::Enter, false), b"\r");
    assert_eq!(
        key(&terminal, "Home", KeypadKey::Digit(7), false),
        b"\x1b[H"
    );
    assert_eq!(
        key(&terminal, "Clear", KeypadKey::Digit(5), false),
        b"\x1b[E"
    );
    for (set, reset) in [
        (b"\x1b=".as_slice(), b"\x1b>".as_slice()),
        (b"\x1b[?66h".as_slice(), b"\x1b[?66l".as_slice()),
    ] {
        for &byte in set {
            terminal.feed(&[byte]).unwrap();
        }
        assert_eq!(terminal.feed(b"\x1b[?66$p").unwrap(), b"\x1b[?66;1$y");
        assert_eq!(key(&terminal, "Enter", KeypadKey::Enter, false), b"\x1bOM");
        assert_eq!(
            key(&terminal, "Home", KeypadKey::Digit(7), false),
            b"\x1bOw"
        );
        assert_eq!(
            key(&terminal, "Clear", KeypadKey::Digit(5), false),
            b"\x1bOu"
        );
        assert_eq!(
            key(&terminal, "Delete", KeypadKey::Decimal, false),
            b"\x1bOn"
        );
        assert_eq!(key(&terminal, "+", KeypadKey::Add, false), b"\x1bOk");
        assert_eq!(key(&terminal, "7", KeypadKey::Digit(7), true), b"7");
        assert_eq!(key(&terminal, "Enter", KeypadKey::Enter, true), b"\r");
        assert_eq!(
            terminal.encode_key("Enter", false, false, false).unwrap(),
            b"\r"
        );
        assert_eq!(
            terminal.encode_key("Home", false, false, false).unwrap(),
            b"\x1b[H"
        );
        for &byte in reset {
            terminal.feed(&[byte]).unwrap();
        }
        assert_eq!(terminal.feed(b"\x1b[?66$p").unwrap(), b"\x1b[?66;2$y");
        assert_eq!(
            key(&terminal, "Home", KeypadKey::Digit(7), false),
            b"\x1b[H"
        );
    }
    terminal.enable_keyboard_disambiguation();
    terminal.feed(b"\x1b=\x1b[>1u").unwrap();
    assert_eq!(terminal.feed(b"\x1b[?u").unwrap(), b"\x1b[?1u");
    assert_eq!(
        terminal.encode_key("Enter", false, false, false).unwrap(),
        b"\r"
    );
    assert_eq!(
        key(&terminal, "Enter", KeypadKey::Enter, false),
        b"\x1b[57414u"
    );
    assert_eq!(
        key(&terminal, "Enter", KeypadKey::Enter, true),
        b"\x1b[57414;129u"
    );
    assert_eq!(
        key(&terminal, "Home", KeypadKey::Digit(7), false),
        b"\x1b[57423u"
    );
    assert_eq!(
        key(&terminal, "Delete", KeypadKey::Decimal, false),
        b"\x1b[57426u"
    );
    assert_eq!(
        key(&terminal, "Clear", KeypadKey::Digit(5), false),
        b"\x1b[E"
    );
    assert_eq!(key(&terminal, "+", KeypadKey::Add, false), b"+");
    assert_eq!(key(&terminal, "7", KeypadKey::Digit(7), true), b"7");
    assert_eq!(
        terminal
            .encode_key_with_keypad(
                "Enter",
                None,
                Modifiers {
                    ctrl: true,
                    ..Modifiers::default()
                },
                KeypadKey::Enter,
                false,
            )
            .unwrap(),
        b"\x1b[57414;5u"
    );
    terminal.feed(b"\x1b[<u").unwrap();
    assert_eq!(terminal.feed(b"\x1b[?u").unwrap(), b"\x1b[?0u");
    assert_eq!(key(&terminal, "Enter", KeypadKey::Enter, false), b"\x1bOM");
}

#[test]
fn backarrow_keys_follow_the_queried_mode_and_keyboard_negotiation() {
    let stages: &[(&[u8], bool)] = &[
        (b"\x1b[67h\x1b[?67\x18h", false), // ANSI mode and canceled CSI.
        (b"\x1b[?67h", true),
        (b"\x1b[?67s\x1b[?67l", false),
        (b"\x1b[?67r", true),
        (b"\x1b[!p\x1b[?1049h\x1b[?1049l", true),
        (b"\x1bc\x1b[?67r", false),
    ];
    for chunk in 1..=9 {
        let mut terminal = Terminal::new(3, 10).unwrap();
        for &(stage, sends_bs) in stages {
            for part in stage.chunks(chunk) {
                terminal.feed(part).unwrap();
            }
            let (status, plain, control) = if sends_bs {
                (b"\x1b[?67;1$y", 8, 127)
            } else {
                (b"\x1b[?67;2$y", 127, 8)
            };
            assert_eq!(terminal.feed(b"\x1b[?67$p").unwrap(), status);
            assert_eq!(
                terminal
                    .encode_key("Backspace", false, false, false)
                    .unwrap(),
                [plain]
            );
            assert_eq!(
                terminal
                    .encode_key("Backspace", false, false, true)
                    .unwrap(),
                [control]
            );
            assert_eq!(
                terminal
                    .encode_key("Backspace", false, true, false)
                    .unwrap(),
                [27, plain]
            );
            assert_eq!(
                terminal.encode_key("Delete", false, false, false).unwrap(),
                b"\x1b[3~"
            );
        }
        terminal.enable_keyboard_disambiguation();
        terminal.feed(b"\x1b[?67h\x1b[>4;2m\x1b[>1u").unwrap();
        assert_eq!(
            terminal
                .encode_key("Backspace", false, false, true)
                .unwrap(),
            b"\x1b[127;5u"
        );
        terminal.feed(b"\x1b[<u").unwrap();
        assert_eq!(
            terminal
                .encode_key("Backspace", false, false, true)
                .unwrap(),
            [127]
        );
        assert_eq!(
            terminal
                .encode_key("Backspace", false, false, false)
                .unwrap(),
            [8]
        );
    }
}

#[test]
fn paste_normalization_matches_literal_crlf_rules_for_mixed_utf8() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    let pieces = ["", "界", "\r", "\n", "\t"];
    for bracketed in [false, true] {
        terminal
            .feed(if bracketed {
                b"\x1b[?2004h"
            } else {
                b"\x1b[?2004l"
            })
            .unwrap();
        for first in pieces {
            for second in pieces {
                for third in pieces {
                    let input = format!("{first}{second}{third}");
                    let normalized = input
                        .replace("\r\n", "\n")
                        .replace('\r', "\n")
                        .replace('\n', "\r");
                    let expected = if bracketed {
                        format!("\x1b[200~{normalized}\x1b[201~").into_bytes()
                    } else {
                        normalized.into_bytes()
                    };
                    assert_eq!(terminal.encode_paste(&input).unwrap(), expected);
                }
            }
        }
    }
}

#[test]
fn paste_controls_markers_normalization_and_wire_bound() {
    let mut t = Terminal::new(3, 10).unwrap();
    assert_eq!(
        t.encode_paste("a\r\nb\nc\rd\t界").unwrap(),
        "a\rb\rc\rd\t界".as_bytes()
    );
    for text in ["\x1b[201~", "a\0b", "\u{0085}", "\x7f"] {
        assert!(t.encode_paste(text).is_err());
    }
    assert!(t.encode_paste(&"x".repeat(4096)).is_ok());
    assert!(t.encode_paste(&"x".repeat(4097)).is_err());
    assert_eq!(t.encode_native_paste("first\r\nsecond").unwrap(), b"first");
    assert_eq!(
        t.encode_native_paste("界\tfirst\nsecond\rthird").unwrap(),
        "界\tfirst".as_bytes()
    );
    assert_eq!(t.encode_native_paste("\r\nsecond").unwrap(), b"");
    assert_eq!(
        t.encode_native_paste("first\nsecond\u{0085}").unwrap_err(),
        "paste contains control characters"
    );
    assert!(t.encode_native_paste(&"x".repeat(4097)).is_err());
    assert_eq!(
        t.encode_native_paste(&format!("first\n{}", "x".repeat(4091)))
            .unwrap_err(),
        "paste byte limit"
    );
    t.feed(b"\x1b[?2004h").unwrap();
    assert_eq!(t.encode_paste("a\nb").unwrap(), b"\x1b[200~a\rb\x1b[201~");
    assert_eq!(t.encode_paste(&"x".repeat(4084)).unwrap().len(), 4096);
    assert!(t.encode_paste(&"x".repeat(4085)).is_err());
    let maximum = "x".repeat(MAX_STREAMED_PASTE_BYTES - 12);
    assert_eq!(
        t.encode_native_paste(&maximum).unwrap().len(),
        MAX_STREAMED_PASTE_BYTES
    );
    assert!(t.encode_native_paste(&(maximum + "x")).is_err());
    assert!(t.encode_native_paste("paste\x1b[201~").is_err());
    t.feed(b"\x1b[?2004l").unwrap();
    assert_eq!(t.encode_paste("x").unwrap(), b"x");
    assert_eq!(t.unsupported_count(), 0);
}

#[test]
fn vim_modify_other_keys_does_not_block_plain_escape_or_function_keys() {
    let mut t = Terminal::new(3, 10).unwrap();
    t.feed(b"\x1b[>4;2m").unwrap();
    assert_eq!(t.encode_key("Escape", false, false, false).unwrap(), [27]);
    assert_eq!(t.encode_key("Enter", false, false, false).unwrap(), [13]);
    assert_eq!(
        t.encode_key("ArrowUp", false, false, false).unwrap(),
        b"\x1b[A"
    );
    assert_eq!(t.encode_key("A", true, false, false).unwrap(), b"A");
    assert_eq!(
        t.encode_key("c", false, false, true).unwrap(),
        b"\x1b[27;5;99~"
    );
    assert_eq!(
        t.encode_key("Escape", false, false, true).unwrap(),
        b"\x1b[27;5;27~"
    );
    t.feed(b"\x1b[>4;1f").unwrap();
    assert_eq!(
        t.encode_key("c", false, false, true).unwrap(),
        b"\x1b[99;5u"
    );
    t.feed(b"\x1b[>4;1m").unwrap();
    assert_eq!(t.encode_key("c", false, false, true).unwrap(), [3]);
    assert_eq!(
        t.encode_key("c", false, true, false).unwrap(),
        b"\x1b[99;3u"
    );
    t.feed(b"\x1b[>4;0m").unwrap();
    assert_eq!(t.encode_key("c", false, true, false).unwrap(), b"\x1bc");
}

#[test]
fn native_key_reports_follow_mode_and_screen_generation() {
    let mut terminal = Terminal::new(4, 80).unwrap();
    terminal.enable_native_keyboard_reporting();
    assert_eq!(terminal.feed(b"\x1b[>31u\x1b[?u").unwrap(), b"\x1b[?31u");
    let (flags, generation) = terminal.keyboard_report_state();
    assert_eq!(flags, 31);
    assert_eq!(terminal.encode_text("你").unwrap(), "你".as_bytes());
    terminal.feed(b"\x1b[=0u\x1b[=31u").unwrap();
    assert_ne!(terminal.keyboard_report_state(), (flags, generation));
    let before_screen = terminal.keyboard_report_state();
    terminal.feed(b"\x1b[?1049h\x1b[=31u\x1b[?1049l").unwrap();
    assert_eq!(terminal.keyboard_report_state().0, 31);
    assert_ne!(terminal.keyboard_report_state(), before_screen);
    let before_reset = terminal.keyboard_report_state();
    terminal.feed(b"\x1bc\x1b[=31u").unwrap();
    assert_eq!(terminal.keyboard_report_state().0, 31);
    assert_ne!(terminal.keyboard_report_state(), before_reset);

    terminal.feed(b"\x1b=\x1b[=4u").unwrap();
    assert_eq!(
        terminal.encode_application_keypad(
            crate::input::KeypadKey::Digit(7),
            Default::default(),
            false
        ),
        Some(*b"\x1bOw")
    );
}

#[test]
fn native_keyboard_reports_only_disambiguation_and_keeps_ime_text_whole() {
    let mut terminal = Terminal::new(4, 80).unwrap();
    terminal.enable_keyboard_disambiguation();
    assert_eq!(terminal.feed(b"\x1b[>31u\x1b[?u").unwrap(), b"\x1b[?1u");
    assert_eq!(
        terminal.encode_key("Enter", true, false, false).unwrap(),
        b"\x1b[13;2u"
    );
    assert_eq!(
        terminal.encode_key("Enter", false, false, false).unwrap(),
        b"\r"
    );
    assert_eq!(
        terminal.encode_key("Escape", false, false, false).unwrap(),
        b"\x1b[27u"
    );
    assert_eq!(
        terminal
            .encode_key_with_base("!", Some('1'), true, true, false)
            .unwrap(),
        b"\x1b[49;4u"
    );
    assert_eq!(
        terminal.encode_text("你e\u{301}").unwrap(),
        "你e\u{301}".as_bytes()
    );

    assert_eq!(terminal.feed(b"\x1b[?1049h\x1b[?u").unwrap(), b"\x1b[?0u");
    terminal.feed(b"\x1b[=15;2u").unwrap();
    assert_eq!(terminal.feed(b"\x1b[?1049l\x1b[?u").unwrap(), b"\x1b[?1u");
    assert_eq!(terminal.feed(b"\x1b[?1049h\x1b[?u").unwrap(), b"\x1b[?0u");
    assert_eq!(
        terminal.feed(b"\x1b[?1049l\x1b[<u\x1b[?u").unwrap(),
        b"\x1b[?0u"
    );
}

#[test]
fn completed_output_annotations_follow_the_live_pen_and_link_bytes() {
    let mut terminal = Terminal::new(4, 20).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, target| target == "https://example.test/card");
    terminal.observe_command_blocks();
    let wire = "\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=one;command=first\x07\
                \x1b[1;38;2;31;171;193;4:3;58;2;2;4;6m\x1b]8;;https://example.test/card\x1b\\中\
                \x1b]8;;\x1b\\\x1b[0m plain\r\n\x1b]133;D;0;id=one\x07";
    for chunk in wire.as_bytes().chunks(3) {
        assert!(terminal.feed(chunk).unwrap().is_empty());
    }
    let block = terminal.completed_command_blocks().unwrap().back().unwrap();
    let text = block.output.as_ref().unwrap();
    assert_eq!(text, "中 plain\n");
    let annotations = block.output_annotations.as_ref().unwrap();
    assert!(annotations.valid_for(text));
    let [span] = annotations.spans.as_slice() else {
        panic!("expected one style run");
    };
    assert_eq!(&text[span.bytes.clone()], "中");
    assert_eq!(span.style.foreground, Color::Rgb(31, 171, 193));
    assert_eq!(span.style.underline_color, Color::Rgb(2, 4, 6));
    assert_eq!(span.style.flags.underline(), crate::UnderlineStyle::Curly);
    assert!(span.style.flags.bold());
    assert_eq!(&text[annotations.links[0].bytes.clone()], "中");
    assert_eq!(annotations.links[0].target, "https://example.test/card");
}

#[test]
fn hard_reset_clears_both_screens_and_live_protocol_state() {
    let mut terminal = Terminal::new(3, 20).unwrap();
    terminal.enable_keyboard_disambiguation();
    terminal.observe_command_blocks();
    terminal
        .feed(b"\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=one;command=first\x07one\r\ntwo\r\nthree\r\n\x1b]133;D;0;id=one\x07")
        .unwrap();
    let primary_end = terminal.history_extent().end;
    assert_eq!(primary_end, 1);
    assert_eq!(terminal.completed_command_blocks().unwrap().len(), 1);
    terminal
        .feed(b"\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=two;command=second\x07\x1b[>1u\x1b[?1049h\x1b[>1u\x1b[?25l\x1b[?2026h\x1b[31mALT")
        .unwrap();
    let alternate = terminal.frame().unwrap();
    assert_eq!(alternate.stamp().screen, Screen::Alternate);
    assert!(terminal.publication_held());

    assert_eq!(
        terminal
            .feed(b"\x1bc\x1b[?u\x1b[6n\x1b]133;D;0;id=two\x07")
            .unwrap(),
        b"\x1b[?0u\x1b[1;1R"
    );
    let reset = terminal.frame().unwrap();
    assert_eq!(reset.stamp().screen, Screen::Primary);
    assert!(reset.cursor().visible && !terminal.publication_held());
    assert!(reset.rows().iter().all(|row| row
        .cells
        .iter()
        .all(|cell| *cell == crate::TerminalCell::default())));
    assert_eq!(terminal.history_extent(), primary_end..primary_end);
    assert_eq!(terminal.history_retained_bytes(), 0);
    assert_eq!(terminal.completed_command_blocks().unwrap().len(), 1);
    assert!(!terminal.command_prompt_ready());
    assert_eq!(terminal.encode_key("i", false, false, true).unwrap(), b"\t");
    assert_eq!(terminal.feed(b"\x1b[?1049h\x1b[?u").unwrap(), b"\x1b[?0u");
    assert_eq!(terminal.feed(b"\x1b[>31u\x1b[?u").unwrap(), b"\x1b[?1u");
}

#[test]
fn committed_text_preserves_multiscalar_utf8_without_key_or_paste_wrapping() {
    let mut t = Terminal::new(3, 10).unwrap();
    let text = "中文e\u{301}👨\u{200d}👩";
    assert_eq!(t.encode_text(text).unwrap(), text.as_bytes());
    // Bracketed paste and modified-key protocols must not reinterpret IME.
    t.feed(b"\x1b[?2004h\x1b[>4;2m\x1b[>4;1f").unwrap();
    assert_eq!(t.encode_text(text).unwrap(), text.as_bytes());
    assert_eq!(t.encode_text("A").unwrap(), b"A");
    assert!(t.encode_text("").unwrap().is_empty());
    t.feed(b"\x1b[=8u").unwrap();
    assert!(t.encode_text(text).is_err());
    assert!(t.encode_text("").unwrap().is_empty());
    t.feed(b"\x1b[=0u").unwrap();
    assert_eq!(t.encode_text(text).unwrap(), text.as_bytes());
}

#[test]
fn committed_text_rejects_controls_and_enforces_utf8_bytes_not_scalars() {
    let t = Terminal::new(3, 10).unwrap();
    for text in ["a\nb", "\r", "\t", "\0", "\x1b[201~", "\x7f", "\u{0085}"] {
        assert!(t.encode_text(text).is_err());
    }
    assert_eq!(t.encode_text(&"é".repeat(2048)).unwrap().len(), 4096);
    assert!(t.encode_text(&"é".repeat(2049)).is_err());
    assert!(t.encode_text(&"x".repeat(4097)).is_err());
}

#[test]
fn xtgettcap_colors_report_live_capabilities_across_feed_splits() {
    let query = b"\x1bP+q436f;636F6C6F7273;524742\x1b\\";
    let reply = b"\x1bP1+r436f=323536;636F6C6F7273=323536;524742=38\x1b\\";
    for cut in 0..=query.len() {
        let mut terminal = Terminal::new(2, 4).unwrap();
        terminal.feed(b"\x1b[31mABCD").unwrap();
        let before = terminal.frame().unwrap();
        assert!(before.cursor().pending_wrap);
        let mut bytes = terminal.feed(&query[..cut]).unwrap();
        bytes.extend(terminal.feed(&query[cut..]).unwrap());
        assert_eq!(bytes, reply, "cut {cut}");
        assert_eq!(terminal.frame().unwrap(), before);
        assert_eq!(terminal.negative_query_replies(), 0);
        assert_eq!(terminal.unsupported_count(), 0);
        assert_eq!(
            terminal.feed(b"\x1bP+q524742;5a5a;436f\x1b\\").unwrap(),
            b"\x1bP1+r524742=38\x1b\\"
        );
        assert_eq!(
            terminal.feed(b"\x1bP+q5a5a\x1b\\").unwrap(),
            b"\x1bP0+r\x1b\\"
        );
        assert_eq!(terminal.negative_query_replies(), 1);
        assert_eq!(terminal.unsupported_events(), &["DCS XTGETTCAP"]);
    }
}

#[test]
fn xtgettcap_negative_reply_does_not_claim_or_reflect_capabilities() {
    let mut t = Terminal::new(3, 10).unwrap();
    assert_eq!(
        t.feed(b"\x1bP+q5a5a;436f\x1b\\").unwrap(),
        b"\x1bP0+r\x1b\\"
    );
    assert_eq!(t.negative_query_replies(), 1);
    assert_eq!(t.unsupported_count(), 1);
    assert_eq!(t.unsupported_events(), &["DCS XTGETTCAP"]);
    assert_eq!(t.feed(b"\x1b[>c").unwrap(), b"\x1b[>1;0;0c");
    let before = t.negative_query_replies();
    assert!(t.feed(b"\x1b]52;c;SECRET\x07").unwrap().is_empty());
    assert_eq!(t.negative_query_replies(), before);
    let mut fragmented = Terminal::new(3, 10).unwrap();
    let mut replies = Vec::new();
    for byte in b"\x1bP+qnot-hex\x1b\\" {
        replies.extend(fragmented.feed(&[*byte]).unwrap());
    }
    assert_eq!(replies, b"\x1bP0+r\x1b\\");
}

#[test]
fn vim_dcs_probe_is_opaque_without_reply_or_cursor_mutation() {
    let mut t = Terminal::new(3, 10).unwrap();
    t.feed(b"AB").unwrap();
    let before = t.visible_text();
    assert!(t.feed(b"\x1bPzz\x1b\\").unwrap().is_empty());
    assert_eq!(t.visible_text(), before);
    assert_eq!(t.vt.screen.cursor_col, 2);
    assert_eq!(t.unsupported_events(), &["DCS Vim compatibility probe"]);
    assert!(t
        .feed(b"\x1bPunknown_PRIVATE_payload\x1b\\")
        .unwrap()
        .is_empty());
    assert!(t
        .unsupported_events()
        .iter()
        .all(|s| !s.contains("PRIVATE") && !s.contains("prefix=")));
    assert_eq!(t.negative_query_replies(), 0);
}

#[test]
fn vim_unknown_dcs_and_intermediate_sgr_probe_preserves_style_and_cpr() {
    let mut t = Terminal::new(3, 10).unwrap();
    t.feed(b"\x1b[1;31mAB").unwrap();
    let before = t.visible_text();
    let probe = b"\x1bPzz\x1b\\\x1b[0%m\x1b[6n";
    assert_eq!(t.feed(probe).unwrap(), b"\x1b[1;3R");
    assert_eq!(t.visible_text(), before);
    assert_eq!(t.vt.screen.current_fg, crate::Color::Red);
    assert!(t.vt.screen.current_flags.bold());
    assert_eq!(t.unsupported_count(), 2);
    assert_eq!(t.negative_query_replies(), 0);
    let mut b = Terminal::new(3, 10).unwrap();
    b.feed(b"\x1b[1;31mAB").unwrap();
    let mut replies = Vec::new();
    for byte in probe {
        replies.extend(b.feed(&[*byte]).unwrap());
    }
    assert_eq!(replies, b"\x1b[1;3R");
    assert_eq!(b.vt.screen.current_fg, crate::Color::Red);
    assert!(b.vt.screen.current_flags.bold());
    assert_eq!(b.visible_text(), before);
}

#[test]
fn primary_history_captures_scroll_and_snapshot_is_immutable() {
    let mut t = Terminal::new(2, 8).unwrap();
    t.feed(b"one\r\ntwo\r\nthree\r\n").unwrap();
    assert_eq!(t.history_rows(), 2);
    let page = t.history_page(0, 128).unwrap();
    assert_eq!(page.text, "one\ntwo");
    assert_eq!(page.selection_text(0, 1, 1, 2).unwrap(), "ne\ntw");
    assert_eq!(page.selection_text(0, 0, 1, 0).unwrap(), "one\n");
    assert!(page.selection_text(0, 9, 1, 0).is_err());
    assert!(page.selection_text(1, 0, 0, 0).is_err());
    assert!(page.selection_text(0, 0, 3, 0).is_err());
    t.feed(b"four\r\n").unwrap();
    assert_eq!(page.text, "one\ntwo");
    assert_eq!(t.history_page(1, 1).unwrap().text, "two");
    assert_eq!(t.history_page(t.history_rows(), 1).unwrap().row_count, 0);
}

#[test]
fn raw_history_repeats_share_only_cells_and_preserve_row_metadata() {
    let mut terminal = Terminal::new(2, 16).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    let accents = ["e\u{301}", "e\u{300}", "e\u{302}"];
    for (i, text) in accents.iter().enumerate() {
        terminal
            .feed(format!("\x1b[4;58;5;{}m{text}\x1b[m\r\n", 32 + i).as_bytes())
            .unwrap();
    }
    terminal.feed(b"tail\r\n").unwrap();
    let page = terminal.history_page(0, 3).unwrap();
    let first = &page.row(0).unwrap().cells;
    for (i, text) in accents.iter().enumerate() {
        assert!(Arc::ptr_eq(first, &page.row(i).unwrap().cells));
        assert_eq!(page.cluster_text(i, 0), Some(*text));
        assert_eq!(
            page.underline_color(i, 0),
            Some(Color::Indexed(32 + i as u8))
        );
    }
    assert!(terminal
        .history_page_with_text_limit(0, 3, page.text.len() - 1)
        .unwrap()
        .is_none());
    terminal.set_history_row_limit(0);
    assert_eq!(page.text, accents.join("\n"));
    assert_eq!(page.selection_text(0, 0, 3, 0).unwrap(), page.text);
}

#[test]
fn raw_history_repeats_recheck_occupancy_rendition_and_page_edges() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    terminal.track_printed_spaces();
    terminal
        .feed(b"A B\r\nA B\r\nA\x1b[CB\r\n\x1b[31mA B\x1b[m\r\n\x1b[31mA B\x1b[m\r\nend\r\n")
        .unwrap();
    let page = terminal.history_page(0, 5).unwrap();
    let cells = |i| &page.row(i).unwrap().cells;
    assert!(Arc::ptr_eq(cells(0), cells(1)));
    assert!(Arc::ptr_eq(cells(3), cells(4)));
    assert!(cells(1)[1].is_written_space());
    assert!(!cells(2)[1].is_written_space());
    assert_eq!(cells(2)[0].foreground, Color::Default);
    assert_eq!(cells(3)[0].foreground, Color::Red);
    let middle = terminal.history_page(1, 3).unwrap();
    for i in 0..3 {
        assert_eq!(
            middle.row(i).unwrap().cells.as_ref(),
            terminal.history[i + 1].decompress()
        );
    }
}

#[test]
fn inline_transcript_scrolls_into_history_above_a_fixed_composer() {
    let mut terminal = Terminal::new(5, 12).unwrap();
    terminal
        .feed(b"\x1b[4;1Hcomposer\x1b[5;1Hstatus\x1b[?2026h\x1b[1;3r\x1b[1;1H")
        .unwrap();
    terminal
        .feed(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\x1b[r\x1b[?2026l")
        .unwrap();

    assert_eq!(terminal.history_page(0, 128).unwrap().text, "one\ntwo");
    let screen = terminal.visible_text();
    assert_eq!(
        screen.lines().map(str::trim_end).collect::<Vec<_>>(),
        ["three", "four", "five", "composer", "status"]
    );

    terminal.feed(b"\x1b[1;3r\x1b[S").unwrap();
    assert_eq!(terminal.history_rows(), 2);
}

#[test]
fn early_wide_wrap_keeps_copy_provenance_through_scrolling() {
    let mut terminal = Terminal::new(3, 6).unwrap();
    terminal.feed("abcde界Z".as_bytes()).unwrap();
    assert_eq!(terminal.live_margin_gaps(), 1);
    assert_eq!(terminal.frame().unwrap().rows()[0].cells[5].character, ' ');

    terminal.feed(b"\r\nx\r\ny\r\n").unwrap();
    assert_eq!(terminal.live_margin_gaps(), 0);
    let page = terminal.history_page(0, 2).unwrap();
    assert_eq!(page.synthetic_margin_gap(0), Some(5));
    assert_eq!(page.text, "abcde界Z");

    terminal.feed(b"\x1b[2J\x1b[H").unwrap();
    terminal.feed("abcde 界Z".as_bytes()).unwrap();
    assert_eq!(terminal.live_margin_gaps(), 0);
}

#[test]
fn projected_history_keeps_clusters_styles_links_and_raw_anchors_across_widths() {
    let mut terminal = Terminal::new(2, 6).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, target| target == "https://example.test/history");
    terminal
        .feed("\x1b]8;;https://example.test/history\x07a\x1b[4;58;2;9;8;7me\u{301}\x1b[0mcde界Z\x1b]8;;\x07\r\nnext\r\n".as_bytes())
        .unwrap();
    let original = terminal.history_layout().unwrap();
    assert_eq!(original.len(), 2);
    let wide = original.anchor_at(1).unwrap();
    assert_eq!(wide.column, 0);
    assert_eq!(terminal.history_page(0, 2).unwrap().text, "ae\u{301}cde界Z");

    terminal.resize(2, 4).unwrap();
    let narrow = terminal.history_layout().unwrap();
    assert_eq!(narrow.row_at(wide), 1);
    let page = terminal
        .projected_history_viewport_page(&narrow, 0, 2)
        .unwrap();
    assert_eq!(page.text, "ae\u{301}cde界Z");
    assert_eq!(page.cluster_text(0, 1), Some("e\u{301}"));
    assert!(page.row_clusters(0).eq([(1, "e\u{301}")]));
    assert!(page.row_clusters(1).next().is_none());
    assert_eq!(page.underline_color(0, 1), Some(Color::Rgb(9, 8, 7)));
    let cells = &page.row(1).unwrap().cells;
    assert!(cells[1].flags.wide());
    assert!(cells[2].flags.wide_continuation());
    assert_eq!(
        page.hyperlink_target(cells[1].hyperlink_id),
        Some("https://example.test/history")
    );
    let paint = terminal
        .projected_history_viewport_rows(&narrow, 0, 2)
        .unwrap();
    assert_eq!(paint.text.capacity(), 0);
    for row in 0..paint.row_count {
        assert!(Arc::ptr_eq(
            &paint.row(row).unwrap().cells,
            &page.row(row).unwrap().cells,
        ));
    }
    assert_eq!(paint.cluster_text(0, 1), page.cluster_text(0, 1));
    assert_eq!(paint.underline_color(0, 1), page.underline_color(0, 1));
    assert_eq!(
        paint.hyperlink_target(cells[1].hyperlink_id),
        page.hyperlink_target(cells[1].hyperlink_id),
    );
    assert_eq!(paint.selection_text(0, 0, 2, 0).unwrap(), page.text);
    assert_eq!(
        paint.copy_offsets_utf16().unwrap(),
        page.copy_offsets_utf16().unwrap(),
    );
    let bounded =
        |limit| terminal.projected_history_viewport_page_with_text_limit(&narrow, 0, 2, limit);
    assert!(bounded(page.text.len() - 1).unwrap().is_none());
    assert_eq!(bounded(page.text.len()).unwrap().unwrap().text, page.text);
    let overlap = terminal
        .projected_history_viewport_page(&narrow, 1, 1)
        .unwrap();
    assert!(Arc::ptr_eq(cells, &overlap.row(0).unwrap().cells));
    assert_eq!(overlap.text, "e界Z");
    assert_eq!(
        overlap.hyperlink_target(cells[1].hyperlink_id),
        page.hyperlink_target(cells[1].hyperlink_id)
    );
    assert!(terminal.projected_history_page(&original, 0, 2).is_err());

    terminal.resize(2, 8).unwrap();
    let wider = terminal.history_layout().unwrap();
    assert_eq!(wider.len(), 1);
    assert_eq!(wider.row_at(wide), 0);
    let widened = terminal
        .projected_history_viewport_page(&wider, 0, 1)
        .unwrap();
    assert!(terminal
        .projected_history_viewport_page(&narrow, 1, 1)
        .is_err());
    assert_eq!(widened.text, page.text);
    assert_eq!(widened.row(0).unwrap().cells.len(), 8);
    terminal.feed(b"\x1b[?1049h").unwrap();
    assert!(terminal.history_layout().unwrap().is_empty());
    assert!(terminal.projected_history_page(&wider, 0, 1).is_err());
    assert_eq!(page.text, "ae\u{301}cde界Z");
}

#[test]
fn projected_history_preserves_exact_width_wide_pairs_blank_lines_and_wraps() {
    let mut terminal = Terminal::new(2, 6).unwrap();
    terminal
        .feed("a界b界\r\n\r\nabcdefghi\r\nlast\r\n".as_bytes())
        .unwrap();

    for (columns, widths) in [(6, &[6, 0, 6, 3][..]), (4, &[4, 2, 0, 4, 4, 1][..])] {
        terminal.resize(2, columns).unwrap();
        let layout = terminal.history_layout().unwrap();
        let page = terminal
            .projected_history_page(&layout, 0, widths.len())
            .unwrap();

        assert_eq!(layout.len(), widths.len());
        assert_eq!(page.text, "a界b界\n\nabcdefghi");
        for (row, &cells) in widths.iter().enumerate() {
            assert_eq!(page.row(row).unwrap().cells.len(), cells);
        }
        let anchor = layout.anchor_at(0).unwrap();
        assert_eq!((anchor.row, anchor.column), (0, 0));
        assert!(page.row(0).unwrap().cells[2].flags.wide_continuation());
        let last_wide_row = usize::from(columns == 4);
        let last_wide = page.row(last_wide_row).unwrap();
        assert!(last_wide.cells.last().unwrap().flags.wide_continuation());
    }
}

#[test]
fn projected_hard_rows_keep_drawn_spaces_and_omit_unwritten_padding() {
    for track_spaces in [false, true] {
        let mut terminal = Terminal::new(3, 12).unwrap();
        if track_spaces {
            terminal.track_printed_spaces();
        }
        terminal.feed(b"J  \r\nK\x1b[3S").unwrap();
        for columns in [12, 9, 12] {
            terminal.resize(3, columns).unwrap();
            let layout = terminal.history_layout().unwrap();
            let page = terminal
                .projected_history_viewport_page(&layout, 0, 2)
                .unwrap();
            assert_eq!(page.text, "J  \nK", "track_spaces={track_spaces}");
            assert_eq!(page.row(0).unwrap().cells.len(), 3);
            assert_eq!(page.row(1).unwrap().cells.len(), 1);
            assert!(page.row(0).unwrap().cells[1..]
                .iter()
                .all(crate::TerminalCell::is_written_space));
            assert_eq!(
                page.copy_offsets_utf16().unwrap(),
                [vec![0, 1, 2, 3], vec![4, 5]]
            );
        }
    }
}

#[test]
fn plain_projected_history_copies_clipped_fragments_and_link_ids() {
    let mut terminal = Terminal::new(2, 6).unwrap();
    terminal.enable_hyperlinks(|_, target| target == "https://example.test/plain");
    terminal
        .feed(b"\x1b]8;;https://example.test/plain\x07abcdefghij\x1b]8;;\x07\r\nnext\r\n")
        .unwrap();
    for (width, expected_rows) in [(4, 3), (8, 2)] {
        terminal.resize(2, width).unwrap();
        let layout = terminal.history_layout().unwrap();
        let page = terminal.projected_history_page(&layout, 0, 8).unwrap();
        assert_eq!(page.text, "abcdefghij");
        assert_eq!(page.row_count, expected_rows);
        for row in 0..page.row_count {
            for cell in page.row(row).unwrap().cells.iter() {
                assert_eq!(
                    page.hyperlink_target(cell.hyperlink_id),
                    Some("https://example.test/plain")
                );
            }
        }
    }
}

#[test]
fn exceptionally_narrow_history_projection_retains_access_to_raw_rows() {
    let mut terminal = Terminal::new(1, 256).unwrap();
    let mut line = "x".repeat(256);
    line.push_str("\r\n");
    for _ in 0..299 {
        terminal.feed(line.as_bytes()).unwrap();
    }
    terminal
        .feed("\x1b[31mé\x1b[0msecond\r\n".as_bytes())
        .unwrap();
    terminal.resize(1, 1).unwrap();
    let history = terminal.history_layout().unwrap();
    assert!(history.projected.is_none());
    assert_eq!(history.len(), 300);
    assert_eq!(history.anchor_at(299).unwrap().row, 299);
    assert_eq!(
        terminal
            .projected_history_page(&history, 0, 1)
            .unwrap()
            .text
            .len(),
        256
    );
    let previous = terminal
        .projected_history_viewport_page(&history, 298, 8)
        .unwrap();
    let tail = terminal
        .projected_history_viewport_page(&history, 299, 8)
        .unwrap();
    assert!(Arc::ptr_eq(
        &previous.row(1).unwrap().cells,
        &tail.row(0).unwrap().cells
    ));
    assert_eq!(tail.text, "ésecond");
    assert_eq!((tail.row_count, tail.total_rows, tail.offset), (1, 300, 0));
    assert_eq!(tail.row(0).unwrap().cells[0].foreground, Color::Red);
    assert_eq!(tail.revision, terminal.history_page(0, 1).unwrap().revision);
    let empty = terminal.projected_history_page(&history, 300, 8).unwrap();
    assert_eq!(empty.text, "");
    assert_eq!(
        (empty.row_count, empty.total_rows, empty.offset),
        (0, 300, 0)
    );
    assert!(terminal.projected_history_page(&history, 301, 8).is_err());
    assert!(terminal.projected_history_page(&history, 0, 0).is_err());
    terminal.set_history_row_limit(299);
    assert!(terminal.projected_history_page(&history, 299, 8).is_err());
}

#[test]
fn alternate_and_interior_margins_never_archive_or_expose_primary_history() {
    let mut t = Terminal::new(3, 8).unwrap();
    t.feed(b"a\r\nb\r\nc\r\n").unwrap();
    assert_eq!(t.history_rows(), 1);
    t.feed(b"\x1b[?1049hALT\r\nX\r\nY\r\nZ\x1b[3J").unwrap();
    assert_eq!(t.history_rows(), 0);
    assert!(t.history_page(0, 128).unwrap().text.is_empty());
    assert_eq!(t.history_page(1, 128).unwrap().offset, 0);
    t.feed(b"\x1b[?1049l").unwrap();
    assert_eq!(t.history_page(0, 128).unwrap().text, "a");
    t.feed(b"\x1b[2;3r\x1b[3;1H\n\n\x1b[S").unwrap();
    assert_eq!(t.history_rows(), 1);
    t.feed(b"\x1b[3J").unwrap();
    assert_eq!(t.history_rows(), 0);
}

#[test]
fn private_ed3_clears_primary_history_without_erasing_visible_cells() {
    let sequence = b"\x1b[?3J";
    for split in 0..=sequence.len() {
        let mut terminal = Terminal::new(2, 4).unwrap();
        terminal.feed(b"old\r\nnext\r\n").unwrap();
        let retained = terminal.history_retained_bytes();
        assert!(retained > 0);
        terminal.feed(b"\x1b[?1049hALT").unwrap();
        terminal.feed(&sequence[..split]).unwrap();
        terminal.feed(&sequence[split..]).unwrap();
        assert_eq!(terminal.history_retained_bytes(), retained);
        terminal.feed(b"\x1b[?1049l").unwrap();
        assert_eq!(terminal.history_page(0, 128).unwrap().text, "old");

        terminal.feed("\x1b[1\"q中XQ".as_bytes()).unwrap();
        let history_end = terminal.history_extent().end;
        let before = terminal.frame().unwrap();
        assert!(before.cursor().pending_wrap);
        assert!(before.rows()[1].cells[0].flags.protected());
        terminal.feed(&sequence[..split]).unwrap();
        terminal.feed(&sequence[split..]).unwrap();
        assert_eq!(terminal.history_rows(), 0);
        assert_eq!(terminal.history_retained_bytes(), 0);
        assert_eq!(terminal.history_extent(), history_end..history_end);
        assert!(terminal.history_page(0, 128).unwrap().text.is_empty());
        let after = terminal.frame().unwrap();
        assert_eq!(after.rows(), before.rows());
        assert_eq!(after.cursor(), before.cursor());
        assert!(terminal.vt.screen.current_flags.protected());
        assert_eq!(terminal.unsupported_count(), 0);
    }
}

#[test]
fn history_eviction_and_page_limits_are_bounded() {
    let mut t = Terminal::new(1, 8).unwrap();
    for n in 0..1030 {
        t.feed(format!("{n}\r\n").as_bytes()).unwrap();
    }
    assert_eq!(t.history_rows(), MAX_HISTORY_ROWS);
    assert_eq!(t.history_page(1023, 1).unwrap().text, "6");
    assert_eq!(t.history_page(0, 1).unwrap().text, "1029");
    assert!(t.history_page(0, 0).is_err());
    assert!(t.history_page(0, 129).is_err());
    assert!(t.history_page(1025, 1).is_err());
}

#[test]
fn history_byte_limit_charges_decorations_and_preserves_absolute_row_ids() {
    let mut terminal = Terminal::new(1, MAX_COLS).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    let text = "e\u{301}".repeat(MAX_COLS - 4);
    for index in 0..MAX_HISTORY_ROWS {
        terminal
            .feed(format!("\x1b[4;58;2;7;8;9m{index:04}{text}\x1b[0m\r\n").as_bytes())
            .unwrap();
    }
    let extent = terminal.history_extent();
    assert_eq!(extent.end, MAX_HISTORY_ROWS as u64);
    assert!(extent.start > 0 && extent.start < extent.end);
    assert_eq!(
        terminal.history_retained_bytes(),
        terminal
            .history
            .iter()
            .map(ScrollbackLine::retained_bytes)
            .sum()
    );
    assert!(terminal.history_retained_bytes() <= crate::retained_history::RETAINED_HISTORY_BYTES);
    let last = terminal.history_page(0, 1).unwrap();
    assert_eq!(last.cluster_text(0, 4), Some("e\u{301}"));
    assert!(last.text.starts_with("1023"));

    let charged = terminal.history_retained_bytes();
    terminal.feed(b"\x1b[?1049h\x1b[3J").unwrap();
    assert_eq!(terminal.history_retained_bytes(), charged);
    assert_eq!(terminal.history_extent(), extent.end..extent.end);
    terminal.feed(b"\x1b[?1049l\x1b[3J").unwrap();
    assert_eq!(terminal.history_retained_bytes(), 0);
    assert_eq!(terminal.history_extent(), extent.end..extent.end);
    assert!(last.text.starts_with("1023"));
}

#[test]
fn history_extent_tracks_physical_rows_across_eviction_resize_and_clear() {
    let mut terminal = Terminal::new(1, 12).unwrap();
    terminal.feed(b"\x1b[31mpinned\x1b[0m\r\n").unwrap();
    assert_eq!(terminal.history_extent(), 0..1);
    let page = terminal.history_page(0, 1).unwrap();
    let row = page.row(0).unwrap();
    assert_eq!(row.cells[0].foreground, crate::Color::Red);
    assert_eq!(row.cells.len(), 12);
    assert!(page.row(1).is_none());

    terminal.resize(1, 8).unwrap();
    assert_eq!(terminal.history_extent(), 0..1);
    for _ in 0..1024 {
        terminal.feed(b"row\r\n").unwrap();
    }
    assert_eq!(terminal.history_extent(), 1..1025);
    assert_eq!(row.cells[0].character, 'p');
    terminal.feed(b"\x1b[?1049hALT\r\n\x1b[3J").unwrap();
    assert_eq!(terminal.history_extent(), 1025..1025);
    terminal.feed(b"\x1b[?1049l").unwrap();
    assert_eq!(terminal.history_extent(), 1..1025);
    terminal.feed(b"\x1b[3Jnext\r\n").unwrap();
    assert_eq!(terminal.history_extent(), 1025..1026);
    terminal.set_history_row_limit(0);
    terminal.feed(b"disabled\r\n").unwrap();
    assert_eq!(terminal.history_extent(), 1026..1026);
    assert_eq!(terminal.history_retained_bytes(), 0);
    terminal.set_history_row_limit(2);
    terminal.feed(b"a\r\nb\r\nc\r\n").unwrap();
    assert_eq!(terminal.history_extent(), 1027..1029);
    assert_eq!(terminal.history_page(0, 2).unwrap().text, "b\nc");
}

#[test]
fn process_history_pressure_expires_the_original_anchor_without_reusing_its_row() {
    use crate::retained_history::HistoryBudget;

    let mut live = Terminal::new(1, 16).unwrap();
    let mut peer = Terminal::new(1, 16).unwrap();
    let mut calibration = Terminal::new(1, 16).unwrap();
    calibration.feed(b"same\r\n").unwrap();
    let one_row = calibration.history_retained_bytes();
    let budget = Arc::new(HistoryBudget::new(one_row * 2));
    live.history = RetainedHistory::with_process_budget(one_row * 4, Arc::clone(&budget));
    peer.history = live.history.empty_sibling();
    live.track_transcript_rows();
    peer.feed(b"peer\r\n").unwrap();
    live.feed(b"same\r\n").unwrap();
    let old_point = crate::history_reflow::HistoryAnchor { row: 0, column: 0 };
    let old = live.transcript_source_at(old_point).unwrap();
    let pinned_page = live.history_page(0, 1).unwrap();
    assert_eq!(budget.usage().retained_bytes, 2 * one_row);
    assert_eq!(live.locate_transcript_source(old), Some(old_point));

    live.feed(b"next\r\n").unwrap();
    assert_eq!(live.history_extent(), 1..2);
    assert_eq!(live.locate_transcript_source(old), None);
    assert_eq!(live.history_page(0, 1).unwrap().text, "next");
    assert_eq!(peer.history_page(0, 1).unwrap().text, "peer");
    assert_eq!(pinned_page.text, "same");
    assert_eq!(budget.usage().retained_bytes, 2 * one_row);
}

#[test]
fn history_wide_softwrap_and_resize_keep_original_geometry() {
    let mut t = Terminal::new(1, 4).unwrap();
    t.feed("界abXY\r\n".as_bytes()).unwrap();
    let page = t.history_page(0, 128).unwrap();
    assert_eq!(page.text, "界abXY");
    assert_eq!(page.selection_text(0, 0, 0, 2).unwrap(), "界");
    assert_eq!(page.selection_text(0, 1, 0, 2).unwrap(), "");
    t.resize(2, 2).unwrap();
    assert_eq!(t.history_page(0, 128).unwrap().text, "界abXY");
    assert_eq!(t.history_rows(), 2);
    t.feed(b"\x1b[S").unwrap();
    assert_eq!(t.history_rows(), 3);
}

#[test]
fn shared_parser_fragmentation_and_sgr() {
    let mut a = Terminal::new(4, 40).unwrap();
    let mut b = Terminal::new(4, 40).unwrap();
    let bytes = "hello\r\n\x1b[31m世界\x1b[0m!".as_bytes();
    a.feed(bytes).unwrap();
    for byte in bytes {
        b.feed(&[*byte]).unwrap();
    }
    assert_eq!(a.visible_text(), b.visible_text());
    assert_eq!(a.vt.screen.grid[1][0].foreground, crate::Color::Red);
    assert_eq!(a.vt.screen.grid[1][0].character, '世');
}

#[test]
fn utf8_every_split_preserves_wide_frame_and_colors() {
    let bytes = "a界中\x1b[31m文\x1b[0mZ".as_bytes();
    let mut baseline = Terminal::new(3, 5).unwrap();
    baseline.feed(bytes).unwrap();
    for cut in 0..=bytes.len() {
        let mut t = Terminal::new(3, 5).unwrap();
        t.feed(&bytes[..cut]).unwrap();
        t.feed(&bytes[cut..]).unwrap();
        for row in 0..3 {
            assert_eq!(
                t.vt.screen.grid[row], baseline.vt.screen.grid[row],
                "cut={cut}"
            );
        }
        assert_eq!(
            t.frame().unwrap().cursor(),
            baseline.frame().unwrap().cursor()
        );
        assert_eq!(t.unsupported_count(), 0);
    }
}

#[test]
fn wide_overwrite_repairs_both_halves_and_wraps() {
    let mut t = Terminal::new(3, 4).unwrap();
    t.feed("界中".as_bytes()).unwrap();
    assert!(t.vt.screen.grid[0][0].flags.wide());
    assert!(t.vt.screen.grid[0][1].flags.wide_continuation());
    t.feed(b"X").unwrap();
    assert_eq!(t.vt.screen.grid[1][0].character, 'X');
    t.feed(b"\x1b[1;2HA").unwrap();
    assert_eq!(t.vt.screen.grid[0][0].character, ' ');
    assert_eq!(t.vt.screen.grid[0][1].character, 'A');
    assert!(!t.vt.screen.grid[0][1].flags.wide_continuation());
    t.feed(b"\x1b[1;3HB").unwrap();
    assert_eq!(t.vt.screen.grid[0][3].character, ' ');
    assert!(!t.vt.screen.grid[0][3].flags.wide_continuation());
    t.feed("\x1b[2;4H界".as_bytes()).unwrap();
    assert_eq!(t.vt.screen.grid[2][0].character, '界');
    assert!(t.vt.screen.grid[2][1].flags.wide_continuation());
    let before_nonfit = t.frame().unwrap();
    t.feed("\x1b[?7l\x1b[2;4H中".as_bytes()).unwrap();
    assert_eq!(t.frame().unwrap().rows(), before_nonfit.rows());
    assert_eq!((t.vt.screen.cursor_row, t.vt.screen.cursor_col), (1, 3));
    assert!(!t.vt.screen.pending_wrap);
    t.frame().unwrap();
}

#[test]
fn narrow_resize_repairs_pairs_and_single_column_retains_core_truncated_lead() {
    let mut t = Terminal::new(2, 4).unwrap();
    t.feed("ab界".as_bytes()).unwrap();
    t.resize(2, 3).unwrap();
    assert_eq!(t.vt.screen.grid[0][2].character, ' ');
    assert!(!t.vt.screen.grid[0][2].flags.wide());
    t.resize(2, 1).unwrap();
    t.feed("\x1b[H界".as_bytes()).unwrap();
    assert_eq!(t.vt.screen.grid[1][0].character, '界');
    assert!(t.vt.screen.grid[1][0].flags.wide());
    assert!(!t.vt.screen.grid[1][0].flags.wide_continuation());
    assert_eq!(t.unsupported_count(), 0);
    t.frame().unwrap();
}

#[test]
fn combining_marks_are_explicitly_unsupported_without_cursor_or_base_damage() {
    let mut t = Terminal::new(2, 4).unwrap();
    t.feed("e\u{301}\u{200d}X".as_bytes()).unwrap();
    assert_eq!(t.vt.screen.grid[0][0].character, 'e');
    assert_eq!(t.vt.screen.grid[0][1].character, 'X');
    assert_eq!(t.vt.screen.cursor_col, 2);
    assert_eq!(t.unsupported_count(), 2);
    assert_eq!(
        t.unsupported_events(),
        &["zero-width scalar / grapheme composition unsupported"]
    );
}

#[test]
fn unicode_023_halfwidth_marks_keep_four_cells_at_every_utf8_split() {
    let input = "ﾊﾟｸﾞ".as_bytes();
    for cut in 0..=input.len() {
        let mut t = Terminal::new(2, 8).unwrap();
        t.feed(&input[..cut]).unwrap();
        t.feed(&input[cut..]).unwrap();
        for (col, character) in ['ﾊ', 'ﾟ', 'ｸ', 'ﾞ'].into_iter().enumerate() {
            let cell = &t.vt.screen.grid[0][col];
            assert_eq!(cell.character, character, "cut={cut}, col={col}");
            assert!(!cell.flags.wide() && !cell.flags.wide_continuation());
        }
        let frame = t.frame().unwrap();
        assert_eq!((frame.cursor().row, frame.cursor().col), (0, 4));
        assert!(!frame.cursor().pending_wrap);
        assert_eq!(t.unsupported_count(), 0);
    }
}

#[test]
fn unicode_023_halfwidth_marks_wrap_and_backspace_after_bytewise_feed() {
    let mut t = Terminal::new(3, 4).unwrap();
    for byte in "abcﾟ".as_bytes() {
        t.feed(&[*byte]).unwrap();
    }
    let frame = t.frame().unwrap();
    assert_eq!((frame.cursor().row, frame.cursor().col), (0, 3));
    assert!(frame.cursor().pending_wrap);
    assert_eq!(frame.rows()[0].cells[3].character, 'ﾟ');
    for byte in "ﾞX".as_bytes() {
        t.feed(&[*byte]).unwrap();
    }
    assert_eq!(t.vt.screen.grid[1][0].character, 'ﾞ');
    assert_eq!(t.vt.screen.grid[1][1].character, 'X');
    t.feed(b"\x08Y").unwrap();
    let frame = t.frame().unwrap();
    assert_eq!(frame.rows()[1].cells[1].character, 'Y');
    assert_eq!((frame.cursor().row, frame.cursor().col), (1, 2));
    assert!(!frame.cursor().pending_wrap);
    assert_eq!(t.unsupported_count(), 0);
}

#[test]
fn unicode_023_zero_width_rejection_is_preserved_between_halfwidth_marks() {
    let input = "ﾟ\u{301}\u{200d}ﾞ".as_bytes();
    for cut in 0..=input.len() {
        let mut t = Terminal::new(2, 4).unwrap();
        t.feed(&input[..cut]).unwrap();
        t.feed(&input[cut..]).unwrap();
        assert_eq!(t.vt.screen.grid[0][0].character, 'ﾟ', "cut={cut}");
        assert_eq!(t.vt.screen.grid[0][1].character, 'ﾞ', "cut={cut}");
        assert_eq!(t.vt.screen.cursor_col, 2);
        assert_eq!(t.unsupported_count(), 2);
        assert_eq!(
            t.unsupported_events(),
            &["zero-width scalar / grapheme composition unsupported"]
        );
        t.frame().unwrap();
    }
}

#[test]
fn immutable_capture_shares_idle_and_unchanged_rows() {
    let mut terminal = Terminal::new(4, 6).unwrap();
    let initial = terminal.frame().unwrap();
    assert!(Arc::ptr_eq(
        &initial.shared_rows(),
        &terminal.frame().unwrap().shared_rows()
    ));

    terminal.feed(b"\x1b[3;1H").unwrap();
    let moved = terminal.frame().unwrap();
    assert_ne!(moved.stamp().revision, initial.stamp().revision);
    assert_eq!(moved.cursor().row, 2);
    assert!(Arc::ptr_eq(&moved.shared_rows(), &initial.shared_rows()));

    terminal.feed(b"X").unwrap();
    let edited = terminal.frame().unwrap();
    let delta = moved.delta_to(&edited).unwrap();
    assert_eq!(delta.rows.len(), 1);
    assert_eq!(delta.rows[0].0, 2);
    for (index, (old, new)) in moved.rows().iter().zip(edited.rows()).enumerate() {
        assert_eq!(Arc::ptr_eq(&old.cells, &new.cells), index != 2);
    }
    assert_eq!(moved.rows()[2].cells[0].character, ' ');
    assert_eq!(edited.rows()[2].cells[0].character, 'X');

    terminal.feed(b"\x1b[?1049h").unwrap();
    let alternate = terminal.frame().unwrap();
    assert_eq!(alternate.stamp().screen, Screen::Alternate);
    assert!(edited.delta_to(&alternate).is_err());

    terminal.resize(5, 8).unwrap();
    let resized = terminal.frame().unwrap();
    assert_eq!((resized.rows().len(), resized.cols()), (5, 8));
    assert!(alternate.delta_to(&resized).is_err());
}

#[test]
fn frame_reuses_moved_rows_across_scroll_batches_and_recaptures_edited_rows() {
    let mut terminal = Terminal::new(6, 12).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    terminal.enable_hyperlinks(|_, _| true);
    terminal
        .feed(
            concat!(
                "A\r\n\x1b]8;;https://example.test/b\x07\x1b[4;58;5;33mBe\u{301}",
                "\x1b[0m\x1b]8;;\x07\r\nC\r\nD\r\nE\r\nF",
            )
            .as_bytes(),
        )
        .unwrap();
    let before = terminal.frame().unwrap();
    terminal.feed(b"\x1b[4;2HX\x1b[S").unwrap();
    terminal.feed(b"\x1b[2;5r\x1b[T\x1b[5;2HQ").unwrap();
    let after = terminal.frame().unwrap();

    assert_eq!(
        after
            .rows()
            .iter()
            .map(|row| row.cells[0].character)
            .collect::<String>(),
        "B CDE "
    );
    assert!(Arc::ptr_eq(&before.rows()[1].cells, &after.rows()[0].cells));
    assert!(Arc::ptr_eq(&before.rows()[2].cells, &after.rows()[2].cells));
    assert_eq!(after.rows()[3].cells[1].character, 'X');
    assert_eq!(after.rows()[4].cells[1].character, 'Q');
    assert_eq!(before.rows()[3].cells[1].character, ' ');
    assert_eq!(before.rows()[4].cells[1].character, ' ');
    assert_eq!(after.cluster_text(0, 1), Some("e\u{301}"));
    assert_eq!(after.underline_color(0, 0), Some(Color::Indexed(33)));
    assert!(Arc::ptr_eq(
        before.underline_row(1).unwrap(),
        after.underline_row(0).unwrap()
    ));
    assert!(Arc::ptr_eq(
        &before.shared_hyperlinks().unwrap(),
        &after.shared_hyperlinks().unwrap()
    ));
    let link = after.rows()[0].cells[0].hyperlink_id;
    assert_eq!(after.hyperlink_target(link), Some("https://example.test/b"));

    terminal.feed(b"\x1b[r\x1b[S").unwrap();
    let later = terminal.frame().unwrap();
    assert!(Arc::ptr_eq(&after.rows()[3].cells, &later.rows()[2].cells));
    assert_eq!(later.hyperlink_target(link), None);
    assert_eq!(after.hyperlink_target(link), Some("https://example.test/b"));
    let limits = Limits {
        max_rows: 6,
        max_cols: 12,
        max_cells: 72,
    };
    assert_eq!(
        after
            .apply(&after.delta_to(&later).unwrap(), limits)
            .unwrap(),
        later
    );
}

#[test]
fn synchronized_capture_becomes_the_source_for_subsequent_scrolling() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"A\r\nB\r\nC\r\nD").unwrap();
    let before = terminal.frame().unwrap();
    terminal.begin_update(true);
    terminal
        .feed(b"\x1b[?2026h\x1b[S\x1b[?2026l\x1b[S")
        .unwrap();
    let completed = terminal.take_completed_sync_frame().unwrap();
    let after = terminal.frame().unwrap();
    assert_eq!(completed.rows()[0].cells[0].character, 'B');
    assert_eq!(after.rows()[0].cells[0].character, 'C');
    assert!(Arc::ptr_eq(
        &before.rows()[1].cells,
        &completed.rows()[0].cells
    ));
    assert!(Arc::ptr_eq(
        &completed.rows()[1].cells,
        &after.rows()[0].cells
    ));
}

#[test]
fn counted_scrolling_matches_single_steps_and_preserves_transcript_identity() {
    for (alternate, inset, height) in [(false, false, 5), (true, false, 5), (false, true, 3)] {
        let seeded = || {
            let mut terminal = Terminal::new(5, 8).unwrap();
            terminal.track_transcript_rows();
            if alternate {
                terminal.feed(b"\x1b[?1049h").unwrap();
            }
            terminal
                .feed("1234567界Z\r\nC\r\nD\r\nE".as_bytes())
                .unwrap();
            if inset {
                terminal.feed(b"\x1b[2;4r").unwrap();
            }
            terminal.frame().unwrap();
            terminal
        };
        for command in ['S', 'T'] {
            for count in [2, 9] {
                let mut batched = seeded();
                let mut stepped = seeded();
                batched
                    .feed(format!("\x1b[{count}{command}").as_bytes())
                    .unwrap();
                for _ in 0..count.min(height) {
                    stepped.feed(format!("\x1b[{command}").as_bytes()).unwrap();
                }
                assert_eq!(
                    batched.vt.screen.grid.row_ids(),
                    stepped.vt.screen.grid.row_ids()
                );
                assert_eq!(
                    batched.frame().unwrap().rows(),
                    stepped.frame().unwrap().rows()
                );
                let batch = batched.history_page(0, 8).unwrap();
                let steps = stepped.history_page(0, 8).unwrap();
                assert_eq!(batch.row_count, steps.row_count);
                assert_eq!(batch.text, steps.text);
                for row in 0..batch.row_count {
                    assert_eq!(
                        batch.synthetic_margin_gap(row),
                        steps.synthetic_margin_gap(row)
                    );
                }
            }
        }
    }
}

#[test]
fn full_screen_crlf_batch_matches_unbatched_state_and_frame_delta() {
    const ROWS: usize = 6;
    const COLS: usize = 12;
    let input = concat!(
        "one\r\n02  3\r\n123456789012\r\n4\r\n",
        "five 5\r\n6\r\nseven\r\n\r\n",
        "\x1b]133;D;0;id=log\x07",
        "wide ♥\u{fe0f}\r\nfirst\r\nsecond\r\nlast #\r\n",
        "\x1b[6n\x1b[4b\x1b[0mEND ",
    )
    .as_bytes();
    let setup = |history, alternate, observe| {
        let mut terminal = Terminal::new(ROWS, COLS).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal.enable_hyperlinks(|_, _| true);
        terminal.enable_primary_reflow();
        terminal.track_transcript_rows();
        terminal.set_history_row_limit(history);
        if alternate {
            terminal.feed(b"\x1b[?1049h").unwrap();
        }
        terminal
            .feed(
                concat!(
                    "\x1b[1;44;58:5:196m",
                    "\x1b]8;;https://example.org/logs\x07",
                    "1 e\u{301}\r\n2\r\n3\r\n4\r\n5\r\n6 界 suffix",
                    "\x1b[6;1H",
                )
                .as_bytes(),
            )
            .unwrap();
        if observe {
            terminal.observe_command_blocks();
            terminal
                .feed(b"\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=log;cmdline_url=log\x07")
                .unwrap();
        }
        terminal
    };

    let mut witness = setup(0, false, false);
    witness.vt.parser.begin_feed();
    assert!(witness.dispatch_hosted_text(input, 0, None) > b"one\r\n".len());

    for (history, alternate, observe) in [
        (0, false, false),
        (2, false, true),
        (40, false, false),
        (40, false, true),
        (40, true, false),
        (40, true, true),
    ] {
        for chunk_size in [1, 7, 25, input.len()] {
            let (mut batched, mut scalar) = (
                setup(history, alternate, observe),
                setup(history, alternate, observe),
            );
            let before = batched.frame().unwrap();
            scalar.frame().unwrap();
            let now = Instant::now();
            for bytes in input.chunks(chunk_size) {
                let expected = ordinary_feed(&mut scalar, bytes, now);
                assert_eq!(batched.feed_at(bytes, now).unwrap(), expected.bytes);
            }
            if observe {
                let expected = scalar.completed_command_blocks().unwrap();
                let actual = batched.completed_command_blocks().unwrap();
                assert_eq!(actual.len(), expected.len());
                for (block, old) in actual.iter().zip(expected) {
                    assert_eq!(block.output, old.output);
                    assert_eq!(block.output_source, old.output_source);
                    assert_eq!(block.output_annotations, old.output_annotations);
                }
                if !alternate {
                    assert_eq!(
                        actual.back().unwrap().output.as_deref(),
                        Ok("one\n02  3\n123456789012\n4\nfive 5\n6\nseven\n\n"),
                    );
                }
            }
            let (fast, slow) = (&batched.vt.screen.grid, &scalar.vt.screen.grid);
            assert_eq!(fast.row_ids(), slow.row_ids());
            assert_eq!(fast.identity_revision(), slow.identity_revision());
            assert_eq!(batched.history_extent(), scalar.history_extent());
            assert_eq!(
                batched.history_retained_bytes(),
                scalar.history_retained_bytes()
            );
            for (fast, slow) in batched.history.iter().zip(scalar.history.iter()) {
                assert_eq!(fast.decompress(), slow.decompress());
                assert_eq!(fast.raw_row_id(), slow.raw_row_id());
                assert_eq!(fast.row_annotations(), slow.row_annotations());
                assert_eq!(fast.underline_color_runs(), slow.underline_color_runs());
            }
            assert_eq!(batched.transcript_cursor(), scalar.transcript_cursor());
            let after = batched.frame().unwrap();
            assert_eq!(after, scalar.frame().unwrap());
            assert_eq!(
                before
                    .apply(
                        &before.delta_to(&after).unwrap(),
                        Limits {
                            max_rows: ROWS,
                            max_cols: COLS,
                            max_cells: ROWS * COLS
                        },
                    )
                    .unwrap(),
                after
            );
        }
    }
}

#[test]
fn modify_other_keys_query_tracks_the_encoder_without_painting() {
    for device_answers in [false, true] {
        for chunk in 1..=8 {
            let mut terminal = Terminal::new(2, 12).unwrap();
            if device_answers {
                terminal.enable_device_answers();
            }
            terminal.feed(b"\x1b[31;44;1mX").unwrap();
            let before = terminal.frame().unwrap();
            let rendition = terminal.vt.screen.current_flags;
            for (level, effective) in [(0, 0), (1, 1), (2, 2), (65534, 2), (65535, 65535), (0, 0)] {
                let stream = format!("\x1b[>4;{level}m\x1b[?04m");
                let mut reply = Vec::new();
                for bytes in stream.as_bytes().chunks(chunk) {
                    reply.extend(terminal.feed(bytes).unwrap());
                }
                assert_eq!(reply, format!("\x1b[>4;{effective}m").as_bytes());
                assert_eq!(terminal.frame().unwrap(), before);
                assert_eq!(terminal.vt.screen.current_flags, rendition);
                let encoded = terminal.encode_key("a", false, false, true).unwrap();
                assert_eq!(
                    encoded,
                    if effective == 2 {
                        b"\x1b[27;5;97~".as_slice()
                    } else {
                        b"\x01"
                    }
                );
            }
        }
    }
}

#[test]
fn hosted_character_size_queries_follow_the_current_grid() {
    for enable in [
        Terminal::enable_window_updates,
        Terminal::enable_device_answers,
    ] {
        let mut terminal = Terminal::new(8, 21).unwrap();
        assert!(terminal.feed(b"\x1b[18t").unwrap().is_empty());
        enable(&mut terminal);
        let before = terminal.frame().unwrap().stamp();
        let query = b"\x1b[18t";
        for cut in 0..query.len() {
            assert!(terminal.feed(&query[..cut]).unwrap().is_empty());
            assert_eq!(terminal.feed(&query[cut..]).unwrap(), b"\x1b[8;8;21t");
        }
        assert_eq!(
            terminal.feed(b"\x1b[018t\x1b[6n").unwrap(),
            b"\x1b[8;8;21t\x1b[1;1R",
        );
        assert!(terminal
            .feed(b"\x1b[?18t\x1b[18:t\x1b[18;t\x1b[18$t")
            .unwrap()
            .is_empty());
        assert_eq!(terminal.frame().unwrap().stamp(), before);

        terminal.resize(11, 95).unwrap();
        terminal.feed(b"\x1b[?1049h").unwrap();
        assert_eq!(terminal.feed(query).unwrap(), b"\x1b[8;11;95t");
    }
}

#[test]
fn hosted_pixel_queries_use_current_frontend_measurements() {
    let mut terminal = Terminal::new(24, 80).unwrap();
    terminal.enable_device_answers();
    let query = b"\x1b[14t\x1b[16t";
    assert!(terminal.feed(query).unwrap().is_empty());

    let before = terminal.frame().unwrap().stamp();
    let viewport = NativeWindowPixels::Viewport {
        width: 1920,
        height: 1152,
    };
    terminal.set_window_pixels(24, 80, viewport).unwrap();
    let expected = b"\x1b[4;1152;1920t\x1b[6;48;24t";
    assert_eq!(terminal.feed(query).unwrap(), expected);
    assert_eq!(terminal.frame().unwrap().stamp(), before);
    assert!(terminal
        .resize_with_window_pixels(12, 84, Some(viewport), || Err("pty error".into()))
        .is_err());
    assert_eq!(terminal.feed(query).unwrap(), expected);
    let empty = NativeWindowPixels::Viewport {
        width: 0,
        height: 576,
    };
    assert!(terminal
        .resize_with_window_pixels(12, 84, Some(empty), || panic!(
            "invalid pixels reached the PTY"
        ))
        .is_err());
    assert_eq!(terminal.feed(query).unwrap(), expected);

    let scale_one = NativeWindowPixels::Viewport {
        width: 960,
        height: 576,
    };
    terminal
        .resize_with_window_pixels(24, 80, Some(scale_one), || Ok(()))
        .unwrap();
    assert_eq!(
        terminal.feed(query).unwrap(),
        b"\x1b[4;576;960t\x1b[6;24;12t"
    );
    assert_eq!(terminal.frame().unwrap().stamp(), before);

    terminal.resize(12, 84).unwrap();
    assert!(terminal.feed(query).unwrap().is_empty());
    assert!(terminal.set_window_pixels(24, 80, viewport).is_err());
    let resized = NativeWindowPixels::Viewport {
        width: 1008,
        height: 288,
    };
    terminal
        .resize_with_window_pixels(12, 84, Some(resized), || Ok(()))
        .unwrap();
    terminal.feed(b"\x1b[?1049h").unwrap();
    assert_eq!(
        terminal.feed(query).unwrap(),
        b"\x1b[4;288;1008t\x1b[6;24;12t",
    );
}

#[test]
fn nonpaint_output_keeps_the_frame_revision_and_the_next_delta_base() {
    let mut terminal = Terminal::new(3, 20).unwrap();
    terminal.enable_device_answers();
    terminal.enable_window_updates();
    terminal.set_color_defaults(TerminalDefaultColors::default());
    let first = terminal.frame().unwrap();

    // Fragmented queries advance parsing and produce replies, but do not paint.
    assert!(terminal.feed(b"\x1b[").unwrap().is_empty());
    assert_eq!(terminal.frame().unwrap().stamp(), first.stamp());
    assert_eq!(terminal.feed(b"6n\x1b[c").unwrap(), b"\x1b[1;1R\x1b[?1;2c");
    assert_eq!(terminal.frame().unwrap().stamp(), first.stamp());

    terminal
        .feed(b"\x1b[?1004h\x1b]2;new title\x07\x07")
        .unwrap();
    assert_eq!(terminal.encode_focus(true), Some(b"\x1b[I".as_slice()));
    let effects = terminal.take_window_updates();
    assert!(effects.bell);
    assert_eq!(effects.title.as_deref(), Some("new title"));
    assert_eq!(terminal.frame().unwrap().stamp(), first.stamp());

    terminal.feed(b"X").unwrap();
    let edited = terminal.frame().unwrap();
    let delta = first.delta_to(&edited).unwrap();
    assert_eq!(delta.rows.len(), 1);
    assert_eq!(delta.rows[0].1.cells[0].character, 'X');

    // Theme and history consumers need a new observation even when the
    // visible cell rows still use named colors or are all blank.
    terminal.feed(b"\x1b]10;#102030\x07").unwrap();
    let recolored = terminal.frame().unwrap();
    assert!(recolored.stamp().revision > edited.stamp().revision);
    assert!(Arc::ptr_eq(&edited.shared_rows(), &recolored.shared_rows()));
    terminal.feed(b"\x1b[2J\x1b[3;1H").unwrap();
    let blank = terminal.frame().unwrap();
    terminal.feed(b"\n").unwrap();
    let scrolled = terminal.frame().unwrap();
    assert_eq!(blank.rows(), scrolled.rows());
    assert_eq!(blank.cursor(), scrolled.cursor());
    assert!(scrolled.stamp().revision > blank.stamp().revision);
    assert_eq!(terminal.history_rows(), 1);
}

#[test]
fn hosted_osc8_matches_ordinary_scanning_at_every_split() {
    let mut stream = b"Q\x1b]8;;https://x/a\x07\x1b[2bA\x1b]8;;\x1b\\B\x1b]8;k;https://x/b\x1b\\C\x1b]8;;\xff\x07D\x1b]8;;https://x/c\x18E\x1b]8;;file:///x\x07F".to_vec();
    for extra in [20, 21] {
        stream.extend_from_slice(b"\x1b]8;;https://x");
        stream.extend(std::iter::repeat_n(b'x', extra));
        stream.extend_from_slice(b"\x07X\x1b[2b");
    }
    stream.extend_from_slice(b"\x1b]8;;\x07\x1b[6n");
    let setup = || {
        let mut terminal = Terminal::new(2, 24).unwrap();
        terminal.enable_hyperlinks(|params, target| {
            params.is_empty() && target.starts_with("https://")
        });
        terminal.vt.parser = Parser::with_bounded_profile(
            ParserLimits {
                pending_bytes: 32,
                kitty_recovery_bytes: 32,
            },
            ParserProfile::EmberV1,
        )
        .unwrap();
        terminal
    };
    let now = Instant::now();
    for split in 0..=stream.len() {
        let (mut expected, mut actual) = (setup(), setup());
        for chunk in [&stream[..split], &stream[split..]] {
            let old = ordinary_feed(&mut expected, chunk, now);
            let new = actual.feed_bounded_at(chunk, now).unwrap();
            assert_eq!(
                (new.bytes, new.limit_error),
                (old.bytes, old.limit_error),
                "split {split}"
            );
            assert_eq!(
                actual.frame().unwrap(),
                expected.frame().unwrap(),
                "split {split}"
            );
            assert_eq!(
                actual.vt.screen.current_hyperlink,
                expected.vt.screen.current_hyperlink
            );
            assert_eq!(
                actual.vt.parser.rejected_count(),
                expected.vt.parser.rejected_count()
            );
            assert_eq!(
                actual.vt.parser.has_repeat_source(),
                expected.vt.parser.has_repeat_source()
            );
        }
    }
}

#[test]
fn visible_hyperlink_resources_follow_cells_across_row_edits_and_screens() {
    let mut terminal = Terminal::new(3, 20).unwrap();
    terminal.enable_hyperlinks(|_, target| target.starts_with("https://"));
    terminal.frame().unwrap();
    terminal
        .feed(b"\x1b]8;;https://example.com/one\x07A\x1b]8;;\x07\r\n\x1b]8;;https://example.com/two\x07B\x1b]8;;\x07")
        .unwrap();
    let initial = terminal.frame().unwrap();
    let one = initial.rows()[0].cells[0].hyperlink_id;
    let two = initial.rows()[1].cells[0].hyperlink_id;
    assert_eq!(
        initial.hyperlink_target(one),
        Some("https://example.com/one")
    );
    assert_eq!(
        initial.hyperlink_target(two),
        Some("https://example.com/two")
    );

    terminal.feed(b"\x1b[1;3Htext").unwrap();
    let edited = terminal.frame().unwrap();
    assert_eq!(edited.rows()[0].cells[2].character, 't');
    assert!(Arc::ptr_eq(
        &initial.shared_hyperlinks().unwrap(),
        &edited.shared_hyperlinks().unwrap()
    ));

    terminal
        .feed(b"\x1b[1;2H\x1b]8;;https://example.com/three\x07C\x1b]8;;\x07")
        .unwrap();
    let added = terminal.frame().unwrap();
    let three = added.rows()[0].cells[1].hyperlink_id;
    assert_eq!(
        added.hyperlink_target(three),
        Some("https://example.com/three")
    );
    assert_eq!(edited.hyperlink_target(three), None);

    terminal.feed(b"\x1b[H\x1b[2K").unwrap();
    let erased = terminal.frame().unwrap();
    assert_eq!(erased.hyperlink_target(one), None);
    assert_eq!(erased.hyperlink_target(three), None);
    assert_eq!(
        erased.hyperlink_target(two),
        Some("https://example.com/two")
    );
    terminal.feed(b"\x1b[?1049h").unwrap();
    assert_eq!(terminal.frame().unwrap().hyperlink_target(two), None);

    terminal.feed(b"\x1b[?1049l\x1b[S").unwrap();
    let scrolled = terminal.frame().unwrap();
    assert_eq!(scrolled.rows()[0].cells[0].hyperlink_id, two);
    assert_eq!(
        scrolled.hyperlink_target(two),
        Some("https://example.com/two")
    );
    assert_eq!(
        initial.hyperlink_target(one),
        Some("https://example.com/one")
    );
}

#[test]
fn repeated_resize_preserves_grapheme_composition_and_frame() {
    for (base, suffix, cluster) in [("e", "\u{301}", "e\u{301}"), ("❤", "\u{fe0f}", "❤\u{fe0f}")]
    {
        for fail in [false, true] {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.enable_grapheme_clusters();
            terminal.feed(base.as_bytes()).unwrap();
            let before = terminal.frame().unwrap();
            let mut calls = 0;
            let result = terminal.resize_with(4, 8, || {
                calls += 1;
                if fail {
                    Err("resize refused".into())
                } else {
                    Ok(())
                }
            });
            assert_eq!(calls, 1);
            assert_eq!(result.is_err(), fail);
            assert_eq!(terminal.frame().unwrap(), before);
            terminal.feed(suffix.as_bytes()).unwrap();
            let frame = terminal.frame().unwrap();
            assert_eq!(frame.cluster_text(0, 0), Some(cluster));
            assert!(frame.row_clusters(0).eq([(0, cluster)]));
            assert!(frame.row_clusters(1).next().is_none());
            assert_eq!(terminal.unsupported_count(), 0);
        }
    }
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.feed(b"e").unwrap();
    terminal.resize(4, 7).unwrap();
    terminal.feed("\u{301}".as_bytes()).unwrap();
    assert_eq!(terminal.frame().unwrap().cluster_text(0, 0), None);
    assert_eq!(terminal.unsupported_count(), 1);
}

#[test]
fn resize_validation_and_kernel_failure_are_atomic() {
    let mut t = Terminal::new(3, 8).unwrap();
    t.feed(b"abcdefgh").unwrap();
    let before = t.frame().unwrap();
    for (rows, cols) in [(0, 8), (3, 0), (129, 8), (3, 257), (usize::MAX, 1)] {
        assert!(t
            .resize_with(rows, cols, || panic!("invalid request reached PTY"))
            .is_err());
    }
    assert!(t
        .resize_with(1, 1, || Err("injected ioctl failure".into()))
        .is_err());
    let after = t.frame().unwrap();
    assert_eq!(after.stamp(), before.stamp());
    assert_eq!(after.cursor(), before.cursor());
    assert_eq!(after.cols(), before.cols());
    assert_eq!(after.rows(), before.rows());
    t.layout = u64::MAX;
    assert!(t
        .resize_with(1, 1, || panic!("overflow reached PTY"))
        .is_err());
    t.layout = 1;
    t.revision = u64::MAX;
    assert!(t
        .resize_with(1, 1, || panic!("overflow reached PTY"))
        .is_err());
}

#[test]
fn primary_reflow_keeps_a_live_shell_line_and_insertion_point_on_split() {
    let mut terminal = Terminal::new(6, 46).unwrap();
    terminal.enable_primary_reflow();
    let line = "new-tab-dir=[/some/path/with a space]";
    terminal.feed(format!("{line}\r\n$ ").as_bytes()).unwrap();
    let start = HistoryAnchor { row: 0, column: 0 };
    let before = terminal
        .primary_text_range(start, terminal.primary_cursor_anchor().unwrap())
        .unwrap();

    terminal.resize(6, 25).unwrap();
    assert!(terminal.frame().unwrap().rows()[0].wrapped);
    assert_eq!(terminal.primary_cursor_anchor().unwrap().row, 2);
    assert_eq!(
        terminal
            .primary_text_range(start, terminal.primary_cursor_anchor().unwrap())
            .unwrap(),
        before
    );
    terminal.resize(6, 46).unwrap();
    assert!(!terminal.frame().unwrap().rows()[0].wrapped);
    assert_eq!(terminal.primary_cursor_anchor().unwrap().row, 1);
    terminal.feed(b"next").unwrap();
    assert_eq!(
        terminal
            .primary_text_range(start, terminal.primary_cursor_anchor().unwrap())
            .unwrap(),
        format!("{line}\n$ next")
    );
}

#[test]
fn primary_reflow_preserves_wide_pairs_clusters_and_decorations_through_one_column() {
    let mut terminal = Terminal::new(20, 16).unwrap();
    terminal.enable_primary_reflow();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal
        .feed("abc\x1b[4;5;58;2;20;30;40m界e\u{301}\x1b[0m ❤\u{fe0f} end".as_bytes())
        .unwrap();
    let start = HistoryAnchor { row: 0, column: 0 };
    let expected = "abc界e\u{301} ❤\u{fe0f} end";

    terminal.resize(20, 4).unwrap();
    let frame = terminal.frame().unwrap();
    assert_eq!(terminal.live_margin_gaps() & 1, 1);
    assert!(frame.rows()[0].wrapped);
    assert!(frame.rows()[1].cells[0].flags.wide());
    assert!(frame.rows()[1].cells[1].flags.wide_continuation());
    assert!(frame.rows()[1].cells[0].flags.blink());
    assert_eq!(frame.underline_color(1, 0), Some(Color::Rgb(20, 30, 40)));
    assert_eq!(frame.cluster_text(1, 2), Some("e\u{301}"));

    for width in [1, 16, 5, 16] {
        terminal.resize(20, width).unwrap();
        assert_eq!(
            terminal
                .primary_text_range(start, terminal.primary_cursor_anchor().unwrap())
                .unwrap(),
            expected
        );
        for row in terminal.frame().unwrap().rows() {
            for (column, _) in row
                .cells
                .iter()
                .enumerate()
                .filter(|(_, cell)| cell.flags.wide())
            {
                assert!(row
                    .cells
                    .get(column + 1)
                    .is_some_and(|next| next.flags.wide_continuation()));
            }
        }
    }
    let frame = terminal.frame().unwrap();
    assert!(frame.rows()[0].cells[3].flags.wide());
    assert_eq!(frame.underline_color(0, 3), Some(Color::Rgb(20, 30, 40)));
    assert_eq!(frame.cluster_text(0, 5), Some("e\u{301}"));
}

#[test]
fn primary_reflow_archives_overflow_in_order_without_moving_existing_history() {
    let mut terminal = Terminal::new(3, 12).unwrap();
    terminal.enable_primary_reflow();
    terminal.track_transcript_rows();
    let archived_origin = terminal.transcript_cursor().unwrap();
    terminal
        .feed(b"retained\r\nabcdefghi\r\nsecond\r\n$ ")
        .unwrap();
    let prior = terminal.locate_transcript_source(archived_origin).unwrap();
    let before = terminal.history_extent();
    assert!(before.contains(&prior.row));
    let expected = "retained\nabcdefghi\nsecond\n$ ";

    for width in [4, 12, 3, 12] {
        terminal.resize(3, width).unwrap();
        assert_eq!(
            terminal.locate_transcript_source(archived_origin),
            Some(prior)
        );
        assert_eq!(
            terminal
                .primary_text_range(prior, terminal.primary_cursor_anchor().unwrap())
                .unwrap(),
            expected
        );
    }
    assert!(terminal.history_extent().end > before.end);
}

#[test]
fn primary_reflow_remaps_saved_cursor_and_preserves_the_hidden_primary_screen() {
    let mut terminal = Terminal::new(8, 20).unwrap();
    terminal.enable_primary_reflow();
    terminal.feed(b"abcdefghij\x1b[1;7H\x1b7\r\n$ ").unwrap();
    terminal.resize(8, 4).unwrap();
    terminal.feed(b"\x1b8!\r\n\x1b[6;1H$ ").unwrap();
    let start = HistoryAnchor { row: 0, column: 0 };
    let expected = terminal
        .primary_text_range(start, terminal.primary_cursor_anchor().unwrap())
        .unwrap();
    assert!(expected.starts_with("abcdef!hij\n"));

    terminal.resize(8, 20).unwrap();
    terminal.feed(b"\x1b[?1049h\x1b[HNORMALGRID").unwrap();
    terminal.resize(8, 5).unwrap();
    let alt = terminal.frame().unwrap();
    assert_eq!(
        alt.rows()[0]
            .cells
            .iter()
            .map(|cell| cell.character)
            .collect::<String>(),
        "NORMA"
    );
    assert!(!alt.rows()[0].wrapped);
    terminal.feed(b"\x1b[?1049l").unwrap();
    assert_eq!(
        terminal
            .primary_text_range(start, terminal.primary_cursor_anchor().unwrap())
            .unwrap(),
        expected
    );
}

#[test]
fn primary_reflow_preserves_virtual_cursor_space_and_deferred_wrap() {
    let mut terminal = Terminal::new(4, 10).unwrap();
    terminal.enable_primary_reflow();
    terminal.feed(b"1234\x1b[7G").unwrap();
    terminal.resize(4, 3).unwrap();
    assert_eq!(
        terminal.primary_cursor_anchor().unwrap(),
        HistoryAnchor { row: 1, column: 3 }
    );
    terminal.feed(b"!").unwrap();
    assert_eq!(
        terminal.primary_cursor_anchor().unwrap(),
        HistoryAnchor { row: 2, column: 1 }
    );
    terminal.resize(4, 10).unwrap();
    assert_eq!(
        terminal.primary_cursor_anchor().unwrap(),
        HistoryAnchor { row: 0, column: 7 }
    );
    assert_eq!(
        terminal
            .primary_text_range(
                HistoryAnchor { row: 0, column: 0 },
                terminal.primary_cursor_anchor().unwrap()
            )
            .unwrap(),
        "1234  !"
    );
}

#[test]
fn retained_text_keeps_blank_base_clusters_below_the_cursor() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.feed("\x1b[3;1H \u{301}\x1b[H".as_bytes()).unwrap();
    assert_eq!(
        terminal.frame().unwrap().cluster_text(2, 0),
        Some(" \u{301}")
    );
    let mut output = Vec::new();
    terminal.write_retained_text(&mut output).unwrap();
    assert_eq!(String::from_utf8(output).unwrap(), "\n\n \u{301}");
}

#[test]
fn retained_text_joins_plain_archive_padding_to_encoded_and_live_rows() {
    let mut terminal = Terminal::new(2, 6).unwrap();
    terminal
        .feed("ab    \x1b[31mc\x1b[0m\r\né\r\nlast".as_bytes())
        .unwrap();
    assert!(matches!(
        terminal.history[0].content(),
        crate::grid::ScrollbackContent::Plain(_, _)
    ));
    assert!(terminal.history[0].is_wrapped);
    assert!(matches!(
        terminal.history[1].content(),
        crate::grid::ScrollbackContent::Encoded(_)
    ));
    let mut output = Vec::new();
    terminal.write_retained_text(&mut output).unwrap();
    assert_eq!(String::from_utf8(output).unwrap(), "ab    c\né\nlast");
}

#[test]
fn history_search_text_matches_selection_at_every_archive_boundary() {
    for track_spaces in [false, true] {
        let mut terminal = Terminal::new(3, 6).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_hyperlinks(|_, _| true);
        if track_spaces {
            terminal.track_printed_spaces();
        }
        terminal
            .feed(
                concat!(
                    "ab    \x1b[31mC\x1b[0m\r\n\r\n",
                    "abcde界Z\r\n",
                    " \u{301}\r\n",
                    "\x1b]8;;https://example.test\x07e\u{301}\x1b]8;;\x07  \r\n",
                    "blank!  \r\nend\x1b[3S",
                )
                .as_bytes(),
            )
            .unwrap();
        terminal.resize(3, 12).unwrap();
        terminal.feed(b"new width\x1b[3S").unwrap();
        let total = terminal.history_rows();
        for end in 1..=total {
            for start in 0..end {
                let following_row = end < total;
                let sentinel = usize::from(following_row);
                let count = end - start;
                let page = terminal
                    .history_page(total - end - sentinel, count + sentinel)
                    .unwrap();
                let expected = if following_row {
                    page.selection_text(0, 0, count, 0).unwrap()
                } else {
                    page.text
                };
                let bytes = expected.len();
                assert_eq!(
                    terminal.history_search_text(start..end, following_row, bytes),
                    Some((page.revision, expected)),
                    "printed spaces {track_spaces}, range {start}..{end}"
                );
                if bytes > 0 {
                    assert!(terminal
                        .history_search_text(start..end, following_row, bytes - 1)
                        .is_none());
                }
            }
        }
    }
}

#[test]
fn archive_text_keeps_clusters_on_blanks_omitted_by_both_codecs() {
    for (styled, start) in [(false, "a"), (true, "\x1b[31ma\x1b[0m")] {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal.enable_grapheme_clusters();
        terminal
            .feed(format!("{start}\x1b[6G \u{301}\r\nnext\r\n").as_bytes())
            .unwrap();
        let archived = &terminal.history[0];
        assert_eq!(
            matches!(
                archived.content(),
                crate::grid::ScrollbackContent::Encoded(_)
            ),
            styled
        );
        let mut visited = 0;
        archived.visit_search_cells(|_, _| visited += 1);
        assert_eq!(visited, 1);
        assert_eq!(terminal.history_page(0, 1).unwrap().text, "a     \u{301}");
        let (_, search) = terminal.history_search_text(0..1, false, 16).unwrap();
        assert_eq!(search, "a     \u{301}");
        let mut export = Vec::new();
        terminal.write_retained_text(&mut export).unwrap();
        assert_eq!(String::from_utf8(export).unwrap(), "a     \u{301}\nnext\n");
    }
}

#[test]
fn streamed_archive_runs_keep_combining_marks_and_written_spaces() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.track_printed_spaces();
    terminal
        .feed("\x1b[31meee\u{301}e  \x1b[m\r\nnext\r\nlive".as_bytes())
        .unwrap();
    let archived = "eee\u{301}e  ";
    assert_eq!(terminal.history_page(0, 1).unwrap().text, archived);
    let (_, search) = terminal
        .history_search_text(0..1, false, archived.len())
        .unwrap();
    assert_eq!(search, archived);
    let mut output = Vec::new();
    terminal.write_retained_text(&mut output).unwrap();
    assert_eq!(output, format!("{archived}\nnext\nlive").as_bytes());
}

#[test]
fn compact_history_exports_trailing_written_spaces() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    terminal.track_printed_spaces();
    terminal.feed("é a  \r\nnext\r\nlive".as_bytes()).unwrap();
    assert_eq!(terminal.history_rows(), 1);
    assert!(matches!(
        terminal.history[0].content(),
        crate::grid::ScrollbackContent::Plain("é a  ", 3)
    ));
    assert_eq!(terminal.history_page(0, 1).unwrap().text, "é a  ");
    let (_, searched) = terminal.history_search_text(0..1, false, 8).unwrap();
    assert_eq!(searched, "é a  ");
    let mut output = Vec::new();
    terminal.write_retained_text(&mut output).unwrap();
    assert_eq!(output, "é a  \nnext\nlive".as_bytes());
}

#[test]
fn retained_text_copies_archived_and_live_rows_with_exact_logical_boundaries() {
    let mut terminal = Terminal::new(3, 12).unwrap();
    terminal.track_printed_spaces();
    terminal.enable_grapheme_clusters();
    let archive = (0..140)
        .map(|row| format!("archive-{row:03}\r\n"))
        .collect::<String>();
    terminal.feed(archive.as_bytes()).unwrap();
    terminal
        .feed("12345678901界e\u{301}  \r\nlive".as_bytes())
        .unwrap();
    assert!(terminal.history_rows() > 128);

    let copied = |terminal: &Terminal| {
        let mut output = Vec::new();
        terminal.write_retained_text(&mut output).unwrap();
        String::from_utf8(output).unwrap()
    };
    let primary = archive.replace("\r\n", "\n") + "12345678901界e\u{301}  \nlive";
    assert_eq!(copied(&terminal), primary);
    let mut bounded = [0; 13];
    assert_eq!(
        terminal
            .write_retained_text(&mut &mut bounded[..])
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::WriteZero
    );
    assert_eq!(&bounded, b"archive-000\na");

    terminal.feed(b"\x1b[?1049h\x1b[Hfullscreen").unwrap();
    assert_eq!(copied(&terminal), "fullscreen");
    terminal.feed(b"\x1b[?1049l").unwrap();
    assert_eq!(copied(&terminal), primary);
}

#[test]
fn native_height_shrink_retains_primary_rows_and_keeps_the_live_prompt() {
    let mut terminal = Terminal::new(5, 12).unwrap();
    terminal.enable_history_preserving_resize();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    terminal
        .feed("\x1b[4;58;2;20;30;40me\u{301}\x1b[0m\r\ntwo\r\nthree\r\nfour\r\nprompt".as_bytes())
        .unwrap();
    terminal.resize(3, 9).unwrap();
    assert_eq!(terminal.history_extent(), 0..2);
    let page = terminal.history_page(0, 2).unwrap();
    assert_eq!(page.text, "e\u{301}\ntwo");
    assert_eq!(page.row(0).unwrap().cells.len(), 12);
    assert_eq!(
        page.underline_color(0, 0),
        Some(crate::Color::Rgb(20, 30, 40))
    );
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.cursor().row, 2);
    assert_eq!(frame.rows()[2].cells[0].character, 'p');

    terminal.resize(5, 9).unwrap();
    terminal.resize(3, 9).unwrap();
    assert_eq!(terminal.history_extent(), 0..2);
    terminal.feed(b"\x1b[?1049h\x1b[3;1HALT").unwrap();
    terminal.resize(2, 9).unwrap();
    assert_eq!(terminal.history_extent(), 3..3);
    terminal.feed(b"\x1b[?1049l").unwrap();
    assert_eq!(terminal.history_extent(), 0..3);
    assert_eq!(terminal.history_page(0, 1).unwrap().text, "three");
    assert_eq!(terminal.frame().unwrap().rows()[1].cells[0].character, 'p');
}

#[test]
fn height_shrink_keeps_the_saved_prompt_origin_on_its_live_row() {
    let mut terminal = Terminal::new(6, 12).unwrap();
    terminal.enable_history_preserving_resize();
    terminal
        .feed(b"one\r\ntwo\r\noutput\r\n\x1b7prompt\r\ndraft\r\nstatus")
        .unwrap();
    terminal.resize(4, 9).unwrap();
    assert_eq!(terminal.history_extent(), 0..2);

    terminal.feed(b"\x1b8\x1b[Jrepaint").unwrap();
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.rows()[0].cells[0].character, 'o');
    assert_eq!(frame.rows()[1].cells[0].character, 'r');
    assert_eq!(frame.rows()[2].cells[0].character, ' ');
}

#[test]
fn cursor_shape_visibility_and_pending_wrap_across_resize_and_alternate() {
    use crate::CursorShape;
    let mut t = Terminal::new(3, 4).unwrap();
    for (param, shape) in [
        (0, CursorShape::Block),
        (1, CursorShape::Block),
        (2, CursorShape::Block),
        (3, CursorShape::Underline),
        (4, CursorShape::Underline),
        (5, CursorShape::Beam),
        (6, CursorShape::Beam),
    ] {
        t.feed(format!("\x1b[{param} q").as_bytes()).unwrap();
        assert_eq!(t.frame().unwrap().cursor().shape, shape);
    }
    t.feed(b"\x1b[?25labcd").unwrap();
    assert!(t.frame().unwrap().cursor().pending_wrap);
    assert!(!t.frame().unwrap().cursor().visible);
    t.resize(1, 1).unwrap();
    let frame = t.frame().unwrap();
    assert_eq!((frame.cursor().row, frame.cursor().col), (0, 0));
    assert!(frame.cursor().pending_wrap);
    assert_eq!(frame.cursor().shape, CursorShape::Beam);
    assert!(!frame.cursor().visible);
    t.feed(b"\x1b[?1049h\x1b[4 q\x1b[?25h").unwrap();
    assert_eq!(t.frame().unwrap().cursor().shape, CursorShape::Underline);
    t.resize(128, 256).unwrap();
    t.feed(b"\x1b[999;999H").unwrap();
    assert_eq!(
        (
            t.frame().unwrap().cursor().row,
            t.frame().unwrap().cursor().col
        ),
        (127, 255)
    );
    t.feed(b"\x1b[?1049l").unwrap();
    assert_eq!(t.frame().unwrap().cursor().shape, CursorShape::Beam);
    // DECTCEM is global, not part of the saved primary cursor state.
    assert!(t.frame().unwrap().cursor().visible);
    assert_eq!(
        (
            t.frame().unwrap().cursor().row,
            t.frame().unwrap().cursor().col
        ),
        (0, 0)
    );
    assert_eq!(t.unsupported_count(), 0);
}

#[test]
fn resize_and_unknown_are_explicit() {
    let mut t = Terminal::new(4, 20).unwrap();
    t.feed(b"ok\x1b[?9999h").unwrap();
    assert_eq!(t.unsupported_count(), 1);
    assert!(t.resize(0, 10).is_err());
    t.resize(5, 30).unwrap();
    let frame = t.frame().unwrap();
    assert_eq!(frame.cols(), 30);
    assert_eq!(frame.rows().len(), 5);
}

#[test]
fn wrap_scroll_and_bounds() {
    let mut t = Terminal::new(2, 3).unwrap();
    t.feed(b"abcdefg").unwrap();
    assert_eq!(t.vt.screen.grid[0][0].character, 'd');
    assert_eq!(t.vt.screen.grid[1][0].character, 'g');
    assert!(t.feed(&vec![b'a'; MAX_FEED_BYTES + 1]).is_err());
    assert!(Terminal::new(200, 30).is_err());
}

#[test]
fn owned_replies_transfer_the_first_payload_and_preserve_whole_reply_limits() {
    let reply = b"\x1b[0n".to_vec();
    let address = reply.as_ptr();
    let mut owned = FeedReplies::default();
    owned.push_owned(reply, "reply limit");
    assert_eq!(owned.bytes.as_ptr(), address);
    owned.push_owned(b"next".to_vec(), "reply limit");
    assert_eq!(owned.bytes, b"\x1b[0nnext");

    let mut oversized = Vec::with_capacity(MAX_FEED_BYTES + 1);
    oversized.extend_from_slice(b"small");
    let mut bounded = FeedReplies::default();
    bounded.push_owned(oversized, "reply limit");
    assert_eq!(bounded.bytes, b"small");
    assert!(bounded.bytes.capacity() <= MAX_FEED_BYTES);

    let mut rejected = FeedReplies::default();
    rejected.push_owned(vec![b'x'; MAX_FEED_BYTES + 1], "first refusal");
    rejected.push_owned(Vec::new(), "later refusal");
    rejected.push_owned(b"later".to_vec(), "later refusal");
    assert!(rejected.bytes.is_empty());
    assert_eq!(rejected.limit_error, Some("first refusal"));
    assert_eq!(rejected.refused_bytes, MAX_FEED_BYTES + 1 + 5);
}

#[test]
fn reply_budget_preserves_the_admitted_prefix_and_parses_the_rest_of_the_span() {
    let mut terminal = Terminal::new(2, 20).unwrap();
    const QUERY: &[u8] = b"\x1bP+q\x1b\\";
    const REPLY: &[u8] = b"\x1bP0+r\x1b\\";
    const STATUS: &[u8] = b"\x1b[0n";
    let admitted = (MAX_FEED_BYTES - STATUS.len()) / REPLY.len();
    let mut input = b"\x1b[5n".to_vec();
    input.extend(QUERY.repeat(admitted + 2));
    // This short reply would still fit, but it cannot jump over a refusal.
    input.extend_from_slice(b"\x1b[5nexit-tail\x1b[");
    let result = terminal.feed_bounded_at(&input, Instant::now()).unwrap();

    assert_eq!(&result.bytes[..STATUS.len()], STATUS);
    assert_eq!(result.bytes[STATUS.len()..], REPLY.repeat(admitted));
    assert_eq!(result.refused_bytes, REPLY.len() * 2 + STATUS.len());
    assert!(terminal.visible_text().starts_with("exit-tail"));
    assert_eq!(terminal.feed(b"5n").unwrap(), STATUS);

    let mut legacy = Terminal::new(2, 20).unwrap();
    assert_eq!(legacy.feed(&input).unwrap_err(), "reply limit");
    assert!(legacy.visible_text().starts_with("exit-tail"));
}

#[test]
fn one_complete_frame_per_poll_budget_reserves_live_revision() {
    let mut t = Terminal::new(2, 20).unwrap();
    t.begin_update(true);
    t.feed(b"\x1b[?2026hA\x1b[?2026l\x1b[?2026hB\x1b[?2026l\x1b[?2026hC")
        .unwrap();
    assert!(t.publication_held());
    let completed = t.take_completed_sync_frame().unwrap();
    assert_eq!(completed.rows()[0].cells[0].character, 'A');
    assert_eq!(completed.rows()[0].cells[1].character, ' ');
    assert!(t.revision > completed.stamp().revision);
    t.feed(b"\x1b[?2026l\x1b[?2026hD").unwrap();
    assert!(t.completed_sync_frame.is_none());
    t.vt.sync_output.started =
        Some(std::time::Instant::now() - std::time::Duration::from_millis(251));
    assert!(!t.publication_held());
    assert!(t.frame().unwrap().stamp().revision > completed.stamp().revision);
}
#[test]
fn fragmented_hold_repeated_begin_deadline_and_release() {
    let mut t = Terminal::new(2, 20).unwrap();
    let start = Instant::now();
    t.feed_at(b"\x1b[?202", start).unwrap();
    assert!(!t.publication_held_at(start));
    t.feed_at(b"6hpartial", start).unwrap();
    assert!(t.publication_held_at(start + Duration::from_millis(249)));
    let expired = start + Duration::from_millis(250);
    t.feed_at(b"\x1b[?2026h", expired).unwrap();
    assert!(!t.publication_held_at(expired));
    assert_eq!(
        t.feed_at(b"\x1b[?2026$p", expired).unwrap(),
        b"\x1b[?2026;2$y"
    );
    t.feed_at(b"\x1b[?2026l\x1b[?2026h", expired).unwrap();
    assert!(t.publication_held_at(expired));
    assert_eq!(
        t.feed_at(b"\x1b[?2026$p", expired).unwrap(),
        b"\x1b[?2026;1$y"
    );
    t.feed_at(b"\x1b[?2026l", expired).unwrap();
    assert!(!t.publication_held_at(expired));
    assert_eq!(
        t.feed_at(b"\x1b[?2026$p", expired).unwrap(),
        b"\x1b[?2026;2$y"
    );
}

#[test]
fn owner_epoch_is_stable_across_feeds_and_cannot_form_a_cross_session_delta() {
    let epoch = NonZeroU64::new(7).unwrap();
    let mut t = Terminal::with_epoch(2, 4, epoch).unwrap();
    let before = t.frame().unwrap();
    t.feed(b"hi").unwrap();
    let after = t.frame().unwrap();
    assert_eq!(before.stamp().epoch, epoch.get());
    assert_eq!(after.stamp().epoch, epoch.get());
    assert!(before.delta_to(&after).is_ok());
    let unrelated = Terminal::new(2, 4).unwrap().frame().unwrap();
    assert!(unrelated.delta_to(&after).is_err());
}

#[test]
fn oversized_strings_are_partition_independent_and_cannot_execute_nested_controls() {
    for kind in *b"]P_X^" {
        for chunk in [1, 7, 4095, 4096, 4097, 65536] {
            let mut terminal = Terminal::new(2, 16).unwrap();
            terminal.feed(b"SAFE").unwrap();
            let mut input = vec![0x1b, kind];
            input.extend(vec![b'x'; 8192]);
            input.extend(b"\x1b[2J\x1b[6n\x1bP+q5a5a");
            input.extend(vec![b'z'; 8192]);
            input.extend(b"\x1b\\OK");
            for part in input.chunks(chunk) {
                assert!(terminal.feed(part).unwrap().is_empty());
            }
            assert_eq!(terminal.vt.parser.rejected_count(), 1);
            assert_eq!(terminal.negative_query_replies(), 0);
            assert!(terminal.visible_text().starts_with("SAFEOK"));
            assert_eq!(
                terminal.feed(b"\x1bP+q5a5a\x1b\\").unwrap(),
                b"\x1bP0+r\x1b\\"
            );
        }
    }
}

#[test]
fn canceled_strings_recover_without_replaying_payload_or_replying() {
    for kind in *b"]P_X^" {
        for cancel in [0x18, 0x1a] {
            for oversize in [false, true] {
                let mut terminal = Terminal::new(2, 16).unwrap();
                let mut input = vec![0x1b, kind];
                input.extend(b"+q5a5a");
                input.extend(vec![b'x'; if oversize { 8192 } else { 20 }]);
                input.push(cancel);
                input.extend(b"RECOVERED");
                for part in input.chunks(3) {
                    assert!(terminal.feed(part).unwrap().is_empty());
                }
                assert!(terminal.visible_text().starts_with("RECOVERED"));
                assert_eq!(terminal.vt.parser.rejected_count(), u64::from(oversize));
            }
        }
    }
}

#[test]
fn dcs_exact_payload_limit_accepts_but_one_more_rejects_across_feeds() {
    for payload_len in [4095, 4096, 4097] {
        for chunk in [1, 13, 4096, 65536] {
            let mut terminal = Terminal::new(2, 16).unwrap();
            let mut input = b"\x1bP+q".to_vec();
            input.extend(vec![b'a'; payload_len - 2]);
            input.extend(b"\x1b\\");
            let mut replies = Vec::new();
            for part in input.chunks(chunk) {
                replies.extend(terminal.feed(part).unwrap());
            }
            if payload_len <= 4096 {
                assert_eq!(replies, b"\x1bP0+r\x1b\\");
                assert_eq!(terminal.vt.parser.rejected_count(), 0);
            } else {
                assert!(replies.is_empty());
                assert_eq!(terminal.vt.parser.rejected_count(), 1);
            }
        }
    }
}

#[test]
fn repeated_osc_oversize_recovers_on_bel_and_accepts_fresh_query() {
    let mut terminal = Terminal::new(2, 16).unwrap();
    terminal.feed(b"SAFE").unwrap();
    for round in 1..=2 {
        terminal.feed(b"\x1b]0;").unwrap();
        for _ in 0..1024 {
            assert!(terminal.feed(&[b'x'; 1024]).unwrap().is_empty());
        }
        assert_eq!(terminal.vt.parser.rejected_count(), round);
        assert!(terminal.feed(b"\x07OK").unwrap().is_empty());
    }
    assert!(terminal.visible_text().starts_with("SAFEOKOK"));
    assert_eq!(
        terminal.feed(b"\x1bP+q5a5a\x1b\\").unwrap(),
        b"\x1bP0+r\x1b\\"
    );
}

#[test]
fn bounded_history_text_counts_committed_bytes_and_defers_soft_wrap_padding() {
    let row = |text: &str, wrapped| HistoryCopyRow {
        row: Row {
            cells: text
                .chars()
                .map(|character| crate::TerminalCell {
                    character,
                    ..Default::default()
                })
                .collect(),
            wrapped,
        },
        underline_colors: None,
        annotations: None,
        hyperlink_ids: None,
        synthetic_gap: None,
        synthetic_copy_suffix: None,
    };
    let copy = |rows: &[HistoryCopyRow], limit| {
        let reference = extract_selection_bounded::<true, true, false>(
            rows,
            (0, 0),
            (rows.len(), 0),
            false,
            None,
            Some(limit),
        )
        .unwrap();
        let trimmed = extract_selection_bounded::<true, true, true>(
            rows,
            (0, 0),
            (rows.len(), 0),
            false,
            None,
            Some(limit),
        )
        .unwrap();
        assert_eq!(trimmed, reference);
        trimmed
    };
    let boundaries = |rows: &[HistoryCopyRow]| {
        let offsets = copy_page_offsets::<false>(rows);
        assert_eq!(copy_page_offsets::<true>(rows), offsets);
        offsets
    };
    let mut padded = [row("🐍   ", true), row("   ", false)];
    assert_eq!(copy(&padded, 4).as_deref(), Some("🐍"));
    assert_eq!(copy(&padded, 3), None);
    assert_eq!(copy(&padded[..1], 4), None);
    assert_eq!(boundaries(&padded), [vec![0, 2, 2, 2, 2], vec![2; 4]]);
    assert_eq!(boundaries(&padded[..1]), [vec![0, 2, 3, 4, 5]]);

    let mut terminal = Terminal::new(2, 4).unwrap();
    terminal.track_printed_spaces();
    terminal.feed(b" ").unwrap();
    Arc::make_mut(&mut padded[0].row.cells)[2] = terminal.frame().unwrap().rows()[0].cells[0];
    assert_eq!(copy(&padded, 4), None);
    assert_eq!(copy(&padded, 6).as_deref(), Some("🐍  "));
    assert_eq!(boundaries(&padded), [vec![0, 2, 3, 4, 4], vec![4; 4]]);

    let mut ascii_tail = [
        row("🐍", true),
        row("abcdefghijklmnop    ", true),
        row("  ", false),
    ];
    Arc::make_mut(&mut ascii_tail[1].row.cells)[16] = terminal.frame().unwrap().rows()[0].cells[0];
    assert_eq!(copy(&ascii_tail, 20), None);
    assert_eq!(
        copy(&ascii_tail, 21).as_deref(),
        Some("🐍abcdefghijklmnop ")
    );

    let separated = [row("🐍", false), row("", false)];
    assert_eq!(copy(&separated, 4), None);
    assert_eq!(copy(&separated, 5).as_deref(), Some("🐍\n"));
}

#[test]
fn mixed_copy_offsets_match_materialized_boundaries_across_reflow() {
    let check = |page: &HistoryPage| {
        let reference = page.copy_offsets_for_rows::<false>().unwrap();
        assert_eq!(copy_page_offsets::<false>(&page.rows), reference);
        assert_eq!(copy_page_offsets::<true>(&page.rows), reference);
        assert_eq!(page.copy_offsets_utf16().unwrap(), reference);
    };
    let mut terminal = Terminal::new(2, 12).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.track_printed_spaces();
    terminal
        .feed(
            concat!(
                "ascii\tX  \r\n",
                "界🦀\r\n",
                "abcde\u{301}  \r\n",
                "ABCDEFGHIJK界!\r\n",
                "👩\u{200d}💻\r\n",
                "\r\n",
                "tail   \r\n",
                "\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
    let raw = terminal.history_page(0, 32).unwrap();
    assert_eq!(raw.synthetic_margin_gap(3), Some(11));
    assert_eq!(raw.cluster_text(2, 4), Some("e\u{301}"));
    check(&raw);
    for width in [3, 5, 9, 12, 18] {
        terminal.resize(2, width).unwrap();
        let layout = terminal.history_layout().unwrap();
        let projected = terminal
            .projected_history_viewport_page(&layout, 0, layout.len())
            .unwrap();
        check(&projected);
        let paint = terminal
            .projected_history_viewport_rows(&layout, 0, layout.len())
            .unwrap();
        check(&paint);
    }
}

#[test]
fn scalar_history_offsets_match_literal_spaces_tabs_and_empty_rows() {
    let mut terminal = Terminal::new(2, 16).unwrap();
    terminal.track_printed_spaces();
    terminal.feed(b"key\tv  \r\n\r\nnext\r\nlast\r\n").unwrap();
    let page = terminal.history_page(0, 8).unwrap();
    assert_eq!(page.text, "key     v  \n\nnext");
    let reference = page.copy_offsets_for_rows::<false>().unwrap();
    assert_eq!(scalar_copy_offsets(&page.rows).as_ref(), Some(&reference));
    assert_eq!(page.copy_offsets_utf16().unwrap(), reference);
    terminal
        .feed("wide 界X\r\nafter\r\nend\r\n".as_bytes())
        .unwrap();
    let mixed = terminal.history_page(0, 8).unwrap();
    assert!(scalar_copy_offsets(&mixed.rows).is_none());
    assert_eq!(
        mixed.copy_offsets_utf16(),
        mixed.copy_offsets_for_rows::<false>()
    );
}

#[test]
fn immutable_history_copy_boundaries_use_utf16_and_never_select_padding() {
    use crate::history_reflow::HistoryAnchor;
    let mut terminal = Terminal::new(2, 6).unwrap();
    terminal.enable_grapheme_clusters();
    terminal
        .feed("🐍e\u{301}\r\n中\r\n\r\n\r\n".as_bytes())
        .unwrap();
    let page = terminal.history_page(0, 8).unwrap();
    assert_eq!(page.text, "🐍e\u{301}\n中\n");
    let offsets = page.copy_offsets_utf16().unwrap();
    assert_eq!(
        offsets,
        [
            vec![0, 2, 2, 4, 4, 4, 4],
            vec![5, 6, 6, 6, 6, 6, 6],
            vec![7; 7]
        ]
    );
    assert!(terminal.retains_history_anchor(HistoryAnchor { row: 0, column: 2 }));
    terminal.feed(b"\x1b[3J").unwrap();
    assert!(!terminal.retains_history_anchor(HistoryAnchor { row: 0, column: 2 }));
    assert_eq!(page.copy_offsets_utf16().unwrap(), offsets);
}

#[test]
fn history_selections_match_cellwise_copy_for_every_range() {
    let check = |page: HistoryPage| {
        let mut positions = Vec::new();
        for row in 0..page.row_count {
            positions.extend((0..=page.row(row).unwrap().cells.len()).map(|col| (row, col)));
        }
        positions.push((page.row_count, 0));
        for (index, &start) in positions.iter().enumerate() {
            for &end in &positions[index..] {
                // Request offsets to force per-cell lookup and retain all
                // padding until the hard break is actually encountered.
                let expected = extract_selection::<true, true>(
                    &page.rows,
                    start,
                    end,
                    false,
                    Some(&mut Vec::new()),
                );
                assert_eq!(
                    page.selection_text(start.0, start.1, end.0, end.1),
                    expected,
                    "{start:?}..{end:?}"
                );
            }
        }
    };
    let mut terminal = Terminal::new(2, 10).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.track_printed_spaces();
    terminal
        .feed(
            concat!(
                "e\u{301}a\u{308}👩\u{200d}💻i\u{302}  \r\n",
                "123456789界!\r\n",
                "a\tb\r\n",
                "\r\n",
                "end  \r\n",
                "\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
    let raw = terminal.history_page(0, 12).unwrap();
    assert_eq!(raw.synthetic_margin_gap(1), Some(9));
    assert_eq!(
        raw.selection_text(0, 2, 0, 5).unwrap(),
        "👩\u{200d}💻i\u{302}"
    );
    check(raw);
    terminal.resize(2, 6).unwrap();
    let layout = terminal.history_layout().unwrap();
    check(
        terminal
            .projected_history_viewport_page(&layout, 0, layout.len())
            .unwrap(),
    );
    check(
        terminal
            .projected_history_viewport_rows(&layout, 0, layout.len())
            .unwrap(),
    );
}

#[test]
fn partial_history_copy_skips_earlier_clusters_and_wide_continuations() {
    let mut terminal = Terminal::new(2, 12).unwrap();
    terminal.enable_grapheme_clusters();
    terminal
        .feed("e\u{301}|界u\u{308}z\r\nnext\r\nlast\r\n".as_bytes())
        .unwrap();
    let mut page = terminal.history_page(0, 8).unwrap();
    assert_eq!(page.selection_text(0, 1, 0, 6).unwrap(), "|界u\u{308}z");
    assert_eq!(page.selection_text(0, 3, 0, 5).unwrap(), "u\u{308}");

    let mut annotations = RowAnnotations::default();
    annotations.set(0, Arc::from(""));
    Arc::make_mut(&mut page.rows)[0].annotations = Some(Arc::new(annotations));
    assert_eq!(page.selection_text(0, 0, 0, 1).unwrap(), "");
}

#[test]
fn offset_only_history_copy_matches_materialized_utf16_boundaries() {
    let mut terminal = Terminal::new(2, 6).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.track_printed_spaces();
    terminal
        .feed(
            "abcde界Z\r\n🧪e\u{301}  \r\n\x1b[44m\x1b[2K\x1b[0m\r\n\r\nlast\r\nmore\r\n".as_bytes(),
        )
        .unwrap();
    let raw = terminal.history_page(0, 8).unwrap();
    assert_eq!(raw.synthetic_margin_gap(0), Some(5));

    terminal.resize(2, 4).unwrap();
    let layout = terminal.history_layout().unwrap();
    let projected = terminal
        .projected_history_page(&layout, 0, layout.len())
        .unwrap();
    for page in [raw, projected] {
        let mut offsets = Vec::new();
        let text = extract_selection::<false, false>(
            &page.rows,
            (0, 0),
            (page.row_count, 0),
            false,
            Some(&mut offsets),
        )
        .unwrap();
        assert!(text.is_empty());
        assert_eq!(offsets, page.copy_offsets_utf16().unwrap());
    }
}

#[test]
fn hosted_and_native_hold_the_identical_vt_owner_type() {
    let terminal = Terminal::new(3, 12).unwrap();
    let _: &crate::native_terminal::NativeTerminal = &terminal.vt;
    assert_eq!(
        std::any::type_name_of_val(&terminal.vt),
        std::any::type_name::<crate::vt_state::VtState>()
    );
}

#[test]
fn fragmented_private_cursor_sequences_preserve_the_last_column_and_origin() {
    for sequence in [b"\x1b[?2;2H".as_slice(), b"\x1b[2$A", b"\x1b[>2C"] {
        for cut in 0..=sequence.len() {
            let mut terminal = Terminal::new(5, 4).unwrap();
            terminal.feed(b"\x1b[2;4r\x1b[?6h\x1b[2;1HABCD").unwrap();
            let before = terminal.frame().unwrap();
            terminal.feed(&sequence[..cut]).unwrap();
            terminal.feed(&sequence[cut..]).unwrap();
            assert_eq!(terminal.frame().unwrap(), before);
            assert!(before.cursor().pending_wrap);
            terminal.feed(b"X").unwrap();
            let after = terminal.frame().unwrap();
            assert_eq!(after.rows()[2].cells[3].character, 'D');
            assert_eq!(after.rows()[3].cells[0].character, 'X');
        }
    }
}

#[test]
fn malformed_sgr_preserves_the_next_printed_cells_rendition() {
    for sequence in [
        b"\x1b[?31m".as_slice(),
        b"\x1b[31$m",
        b"\x1b[31%m",
        b"\x1b[=41m",
    ] {
        for cut in 0..=sequence.len() {
            let mut terminal = Terminal::new(2, 8).unwrap();
            terminal.feed(b"\x1b[32;44;1mA").unwrap();
            terminal.feed(&sequence[..cut]).unwrap();
            terminal.feed(&sequence[cut..]).unwrap();
            terminal.feed(b"B\x1b[31;41mC").unwrap();
            let frame = terminal.frame().unwrap();
            let cells = &frame.rows()[0].cells;
            assert_eq!(
                (cells[1].foreground, cells[1].background, cells[1].flags),
                (cells[0].foreground, cells[0].background, cells[0].flags)
            );
            assert_eq!(
                (cells[2].foreground, cells[2].background),
                (Color::Red, Color::Red)
            );
        }
    }
}

#[test]
fn modified_return_matches_xterm_legacy_and_negotiated_named_control_policy() {
    for level in 0..=2 {
        for format in 0..=1 {
            for lnm in [false, true] {
                let mut terminal = Terminal::new(3, 8).unwrap();
                terminal
                    .feed(format!("\x1b[>4;{level}m\x1b[>4;{format}f").as_bytes())
                    .unwrap();
                if lnm {
                    terminal.feed(b"\x1b[20h").unwrap();
                }
                for shift in [false, true] {
                    for alt in [false, true] {
                        for ctrl in [false, true] {
                            let modifier = 1
                                + usize::from(shift)
                                + 2 * usize::from(alt)
                                + 4 * usize::from(ctrl);
                            let expected = if level != 0 && modifier != 1 {
                                if format == 1 {
                                    format!("\x1b[13;{modifier}u").into_bytes()
                                } else {
                                    format!("\x1b[27;{modifier};13~").into_bytes()
                                }
                            } else {
                                let mut bytes = if alt { vec![0x1b] } else { Vec::new() };
                                bytes.extend(if lnm {
                                    b"\r\n".as_slice()
                                } else {
                                    b"\r".as_slice()
                                });
                                bytes
                            };
                            assert_eq!(
                                terminal.encode_key("Enter", shift, alt, ctrl).unwrap(),
                                expected,
                                "level{level} format{format} lnm{lnm} modifier{modifier}"
                            );
                            for num_locked in [false, true] {
                                let modifiers = crate::input::Modifiers {
                                    shift,
                                    alt,
                                    ctrl,
                                    super_key: false,
                                };
                                assert_eq!(
                                    terminal
                                        .encode_key_with_keypad(
                                            "Enter",
                                            None,
                                            modifiers,
                                            crate::input::KeypadKey::Enter,
                                            num_locked
                                        )
                                        .unwrap(),
                                    expected
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn modified_return_preserves_kitty_and_literal_application_keypad_precedence() {
    use crate::input::{KeypadKey, Modifiers};
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.feed(b"\x1b[20h\x1b[>4;2m\x1b=").unwrap();
    assert_eq!(
        terminal
            .encode_key_with_keypad("Enter", None, Modifiers::default(), KeypadKey::Enter, false)
            .unwrap(),
        b"\x1bOM"
    );
    assert_eq!(
        terminal
            .encode_key_with_keypad("Enter", None, Modifiers::default(), KeypadKey::Enter, true)
            .unwrap(),
        b"\r\n"
    );
    terminal.enable_keyboard_disambiguation();
    terminal.feed(b"\x1b[>1u").unwrap();
    assert_eq!(
        terminal.encode_key("Enter", true, false, false).unwrap(),
        b"\x1b[13;2u"
    );
    assert_eq!(
        terminal.encode_key("Enter", false, false, true).unwrap(),
        b"\x1b[13;5u"
    );
    assert_eq!(
        terminal.encode_key("Enter", false, false, false).unwrap(),
        b"\r\n"
    );
    terminal.feed(b"\x1b[<u").unwrap();
    assert_eq!(
        terminal.encode_key("Enter", true, false, false).unwrap(),
        b"\x1b[27;2;13~"
    );
}

#[test]
fn modified_tab_matches_xterm_named_control_matrix_without_changing_alt_policy() {
    for level in 0..=2 {
        for format in 0..=1 {
            let mut terminal = Terminal::new(3, 8).unwrap();
            terminal
                .feed(format!("\x1b[>4;{level}m\x1b[>4;{format}f").as_bytes())
                .unwrap();
            for (shift, ctrl) in [(false, false), (true, false), (false, true), (true, true)] {
                let parameter = 1 + usize::from(shift) + 4 * usize::from(ctrl);
                let expected = if ctrl && level != 0 && (!shift || level == 2) {
                    if format == 1 {
                        format!("\x1b[9;{parameter}u").into_bytes()
                    } else {
                        format!("\x1b[27;{parameter};9~").into_bytes()
                    }
                } else if shift {
                    b"\x1b[Z".to_vec()
                } else {
                    b"\t".to_vec()
                };
                assert_eq!(
                    terminal.encode_key("Tab", shift, false, ctrl).unwrap(),
                    expected,
                    "level{level} format{format} shift{shift} ctrl{ctrl}"
                );
            }
            // Existing Alt negotiation remains unchanged, including its Shift bit.
            let alt_expected = if level == 0 {
                b"\x1b\t".to_vec()
            } else if format == 1 {
                b"\x1b[9;3u".to_vec()
            } else {
                b"\x1b[27;3;9~".to_vec()
            };
            assert_eq!(
                terminal.encode_key("Tab", false, true, false).unwrap(),
                alt_expected
            );
            terminal.enable_keyboard_disambiguation();
            terminal.feed(b"\x1b[>1u").unwrap();
            assert_eq!(
                terminal.encode_key("Tab", false, false, true).unwrap(),
                b"\x1b[9;5u"
            );
            assert_eq!(
                terminal.encode_key("Tab", true, false, true).unwrap(),
                b"\x1b[9;6u"
            );
            assert_eq!(
                terminal.encode_key("Tab", true, false, false).unwrap(),
                b"\x1b[9;2u"
            );
            assert_eq!(
                terminal.encode_key("Tab", false, false, false).unwrap(),
                b"\t"
            );
        }
    }
}

#[test]
fn backspace_and_escape_match_xterm_named_control_modifier_matrix() {
    for backarrow in [false, true] {
        for level in 0..=2 {
            for format in 0..=1 {
                let mut terminal = Terminal::new(3, 8).unwrap();
                terminal
                    .feed(format!("\x1b[>4;{level}m\x1b[>4;{format}f").as_bytes())
                    .unwrap();
                if backarrow {
                    terminal.feed(b"\x1b[?67h").unwrap();
                }
                for shift in [false, true] {
                    for ctrl in [false, true] {
                        let modifier = 1 + usize::from(shift) + 4 * usize::from(ctrl);
                        let backspace = if backarrow ^ ctrl { 8 } else { 127 };
                        for (name, code, encoded) in [
                            ("Backspace", backspace, level == 2 && shift),
                            ("Escape", 27, level == 2 && (shift || ctrl)),
                        ] {
                            let expected = if encoded {
                                if format == 1 {
                                    format!("\x1b[{code};{modifier}u").into_bytes()
                                } else {
                                    format!("\x1b[27;{modifier};{code}~").into_bytes()
                                }
                            } else {
                                vec![code as u8]
                            };
                            assert_eq!(terminal.encode_key(name, shift, false, ctrl).unwrap(), expected,
                                "{name} backarrow{backarrow} level{level} format{format} shift{shift} ctrl{ctrl}");
                        }
                    }
                }
                // Preserve the existing Alt modifier branch rather than changing
                // Meta key policy while correcting the observed named controls.
                let alt_backspace = if level == 0 {
                    vec![27, if backarrow { 8 } else { 127 }]
                } else if format == 1 {
                    b"\x1b[127;3u".to_vec()
                } else {
                    b"\x1b[27;3;127~".to_vec()
                };
                assert_eq!(
                    terminal
                        .encode_key("Backspace", false, true, false)
                        .unwrap(),
                    alt_backspace
                );
                let alt_escape = if level == 0 {
                    b"\x1b\x1b".to_vec()
                } else if format == 1 {
                    b"\x1b[27;3u".to_vec()
                } else {
                    b"\x1b[27;3;27~".to_vec()
                };
                assert_eq!(
                    terminal.encode_key("Escape", false, true, false).unwrap(),
                    alt_escape
                );
                terminal.enable_keyboard_disambiguation();
                terminal.feed(b"\x1b[>1u").unwrap();
                for shift in [false, true] {
                    for ctrl in [false, true] {
                        if !shift && !ctrl {
                            continue;
                        }
                        let modifier = 1 + usize::from(shift) + 4 * usize::from(ctrl);
                        assert_eq!(
                            terminal
                                .encode_key("Backspace", shift, false, ctrl)
                                .unwrap(),
                            format!("\x1b[127;{modifier}u").as_bytes()
                        );
                        assert_eq!(
                            terminal.encode_key("Escape", shift, false, ctrl).unwrap(),
                            format!("\x1b[27;{modifier}u").as_bytes()
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn hosted_modify_other_keys_disable_status_and_input_survive_every_split() {
    for disable in [b"\x1b[>4n".as_slice(), b"\x1b[>0004n", b"\x1b[>4;65535m"] {
        let packet = [b"\x1b[>4;2m".as_slice(), disable, b"\x1b[?4m"].concat();
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(3, 8).unwrap();
            terminal.feed(b"A").unwrap();
            let before = terminal.frame().unwrap();
            let mut replies = terminal.feed(&packet[..split]).unwrap();
            replies.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(replies, b"\x1b[>4;65535m", "split{split}");
            assert_eq!(
                terminal.feed(b"\x1bP$q>4m\x1b\\").unwrap(),
                b"\x1bP1$r>4;65535m\x1b\\"
            );
            assert_eq!(terminal.frame().unwrap(), before);
            assert_eq!(
                terminal.encode_key("Enter", true, false, false).unwrap(),
                b"\r"
            );
            assert_eq!(
                terminal.encode_key("Enter", false, false, true).unwrap(),
                b"\r"
            );
            assert_eq!(terminal.encode_key("c", false, false, true).unwrap(), [3]);
            terminal.feed(b"\x1b[20h").unwrap();
            assert_eq!(
                terminal.encode_key("Enter", true, false, true).unwrap(),
                b"\r\n"
            );
            terminal.feed(b"\x1b[>4;2m").unwrap();
            assert_eq!(terminal.feed(b"\x1b[?4m").unwrap(), b"\x1b[>4;2m");
            assert_eq!(
                terminal.encode_key("Enter", false, false, true).unwrap(),
                b"\x1b[27;5;13~"
            );
        }
    }
}

#[test]
fn hosted_modify_other_keys_disable_lifetimes_namespaces_and_raw_setters() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.feed(b"\x1b[>4;2m\x1b[!p").unwrap();
    assert_eq!(terminal.feed(b"\x1b[?4m").unwrap(), b"\x1b[>4;0m");
    for reset in [b"\x1b[!p".as_slice(), b"\x1bc"] {
        terminal.feed(b"\x1b[>4;2m\x1b[>4n").unwrap();
        terminal.feed(reset).unwrap();
        assert_eq!(terminal.feed(b"\x1b[?4m").unwrap(), b"\x1b[>4;0m");
    }
    terminal.feed(b"\x1b[>4n\x1b[?1049h\x1b[?1049l").unwrap();
    assert_eq!(terminal.feed(b"\x1b[?4m").unwrap(), b"\x1b[>4;65535m");
    for invalid in [
        b"\x1b[4n".as_slice(),
        b"\x1b[?4n",
        b"\x1b[>4;0n",
        b"\x1b[>4:0n",
        b"\x1b[>4$n",
        b"\x1b[>n",
    ] {
        terminal.feed(b"\x1b[>4;2m").unwrap();
        for byte in invalid {
            terminal.feed(&[*byte]).unwrap();
        }
        assert_eq!(
            terminal.feed(b"\x1b[?4m").unwrap(),
            b"\x1b[>4;2m",
            "{invalid:?}"
        );
    }
    terminal.feed(b"\x1b[>4n").unwrap();
    terminal.enable_keyboard_disambiguation();
    terminal.feed(b"\x1b[>1u").unwrap();
    assert_eq!(
        terminal.encode_key("Enter", false, false, true).unwrap(),
        b"\x1b[13;5u"
    );
    let mut protocol = crate::protocol_state::ProtocolState::default();
    protocol.set_xterm_modify_other_keys(65535);
    assert_eq!(protocol.xterm_modify_other_keys(), 65535);
    assert_eq!(protocol.hosted_modify_other_keys(), 65535);
    protocol.disable_hosted_modify_other_keys();
    assert_eq!(protocol.xterm_modify_other_keys(), 65535);
    assert_eq!(protocol.hosted_modify_other_keys(), 0);
    protocol.set_xterm_modify_other_keys(65535);
    assert_eq!(protocol.hosted_modify_other_keys(), 65535);
}

#[test]
fn shifted_space_uses_modify_other_keys_two_without_reencoding_other_shift_text() {
    for level in 0..=2 {
        for format in 0..=1 {
            let mut terminal = Terminal::new(3, 8).unwrap();
            terminal
                .feed(format!("\x1b[>4;{level}m\x1b[>4;{format}f").as_bytes())
                .unwrap();
            let expected = if level == 2 {
                if format == 1 {
                    b"\x1b[32;2u".as_slice()
                } else {
                    b"\x1b[27;2;32~".as_slice()
                }
            } else {
                b" ".as_slice()
            };
            assert_eq!(
                terminal.encode_key(" ", true, false, false).unwrap(),
                expected
            );
            assert_eq!(terminal.encode_key(" ", false, false, false).unwrap(), b" ");
            assert_eq!(terminal.encode_key("A", true, false, false).unwrap(), b"A");
            assert_eq!(terminal.encode_key("!", true, false, false).unwrap(), b"!");
            assert_eq!(terminal.encode_text(" ").unwrap(), b" ");
            terminal.enable_keyboard_disambiguation();
            terminal.feed(b"\x1b[>1u").unwrap();
            assert_eq!(terminal.encode_key(" ", true, false, false).unwrap(), b" ");
            terminal.feed(b"\x1b[<u\x1b[>4n").unwrap();
            assert_eq!(terminal.encode_key(" ", true, false, false).unwrap(), b" ");
        }
    }
}

#[test]
fn display_erase_wrap_matrix_is_split_independent_and_keeps_cells_and_cursor_contracts() {
    for (prefix, position, erase, expected, protected_only) in [
        (
            b"".as_slice(),
            b"\x1b[2;3H".as_slice(),
            b"\x1b[J".as_slice(),
            [true, false, false, false],
            false,
        ),
        (
            b"",
            b"\x1b[2;8H",
            b"\x1b[1J",
            [false, true, true, false],
            false,
        ),
        (
            b"",
            b"\x1b[2;3H",
            b"\x1b[?J",
            [true, false, false, false],
            false,
        ),
        (
            b"\x1b[0\"q",
            b"\x1b[2;3H",
            b"\x1b[?J",
            [true, false, true, false],
            false,
        ),
        (
            b"\x1b[0\"q",
            b"\x1b[2;8H",
            b"\x1b[?1J",
            [true, true, true, false],
            false,
        ),
        (
            b"\x1b[1\"q",
            b"\x1b[2;3H",
            b"\x1b[?J",
            [true, false, true, false],
            true,
        ),
        (
            b"\x1b[1\"q",
            b"\x1b[2;8H",
            b"\x1b[?1J",
            [true, true, true, false],
            true,
        ),
        (b"", b"\x1b[H", b"\x1b[J", [false; 4], false),
        (b"", b"\x1b[4;8H", b"\x1b[1J", [false; 4], false),
        (
            b"\x1b[0\"q",
            b"\x1b[H",
            b"\x1b[?J",
            [true, true, true, false],
            false,
        ),
        (
            b"\x1b[0\"q",
            b"\x1b[4;8H",
            b"\x1b[?1J",
            [true, true, true, false],
            false,
        ),
    ] {
        for split in 0..=erase.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.feed(prefix).unwrap();
            terminal.feed(b"ABCDEFGHIJKLMNOPQRSTUVWXY").unwrap();
            terminal.feed(position).unwrap();
            let before = terminal.frame().unwrap();
            terminal.feed(&erase[..split]).unwrap();
            terminal.feed(&erase[split..]).unwrap();
            let after = terminal.frame().unwrap();
            assert_eq!(
                after
                    .rows()
                    .iter()
                    .map(|row| row.wrapped)
                    .collect::<Vec<_>>(),
                expected,
                "{prefix:?} {position:?} {erase:?} split{split}"
            );
            assert_eq!(after.cursor(), before.cursor());
            if protected_only {
                for (before, after) in before.rows().iter().zip(after.rows()) {
                    assert_eq!(before.cells, after.cells);
                }
            }
            assert_eq!(terminal.history_rows(), 0);
        }
    }
}

#[test]
fn selective_display_wrap_tracking_resets_only_on_the_verified_events() {
    for (prefix, protected_path) in [
        (b"".as_slice(), false),
        (b"\x1b[0\"q", true),
        (b"\x1b[0\"q\x1b[!p", false),
        (b"\x1b[0\"q\x1bc", false),
        (b"\x1b[0\"q\x1b[2J", true),
        (b"\x1b[0\"q\x1b[?2J", false),
        (b"\x1bP1$t1;1;1;@;A;@;0;2;@;BBBB\x1b\\", true),
        (b"\x1b[0\"q\x1bP1$t1;1;1;@;@;@;0;2;@;BBBB\x1b\\", false),
        (b"\x1b[0\"q\x1bP1$t99;1;1;@;@;@;0;2;@;BBBB\x1b\\", true),
    ] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(prefix).unwrap();
        terminal
            .feed(b"ABCDEFGHIJKLMNOPQRSTUVWXY\x1b[2;3H\x1b[?J")
            .unwrap();
        let frame = terminal.frame().unwrap();
        assert!(frame.rows()[0].wrapped);
        assert!(!frame.rows()[1].wrapped);
        assert_eq!(frame.rows()[2].wrapped, protected_path, "{prefix:?}");
    }
}

#[test]
fn invalid_decsca_does_not_select_or_retire_the_display_wrap_path() {
    for invalid in [
        b"\x1b[3\"q".as_slice(),
        b"\x1b[0;9\"q",
        b"\x1b[0:2\"q",
        b"\x1b[?0\"q",
        b"\x1b[0$\"q",
    ] {
        for enabled in [false, true] {
            for split in 0..=invalid.len() {
                let mut terminal = Terminal::new(4, 8).unwrap();
                if enabled {
                    terminal.feed(b"\x1b[0\"q").unwrap();
                }
                terminal.feed(&invalid[..split]).unwrap();
                terminal.feed(&invalid[split..]).unwrap();
                terminal
                    .feed(b"ABCDEFGHIJKLMNOPQRSTUVWXY\x1b[2;3H\x1b[?J")
                    .unwrap();
                assert_eq!(
                    terminal.frame().unwrap().rows()[2].wrapped,
                    enabled,
                    "{invalid:?} enabled{enabled} split{split}"
                );
            }
        }
    }
}

#[test]
fn display_erase_redraw_copy_keeps_the_hard_boundary_without_replacing_source_rows() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal
        .feed(b"ABCDEFGHI\x1b[1;2H\x1b[J\x1b[2;1HZ")
        .unwrap();
    terminal.feed(b"\x1b[4;1H\n\n").unwrap();
    assert_eq!(
        terminal
            .history_page(0, 2)
            .unwrap()
            .selection_text(0, 0, 1, 1)
            .unwrap(),
        "A\nZ"
    );
}

#[test]
fn hosted_alternate_clear_preserves_both_grid_identity_domains() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    for (index, id) in terminal.vt.screen.grid.row_ids_mut().iter_mut().enumerate() {
        *id = crate::grid::RawRowId::new(10 + index as u64);
    }
    for (index, id) in terminal
        .vt
        .screen
        .alt_grid
        .row_ids_mut()
        .iter_mut()
        .enumerate()
    {
        *id = crate::grid::RawRowId::new(20 + index as u64);
    }
    let primary = terminal.vt.screen.grid.row_ids().to_vec();
    let alternate = terminal.vt.screen.alt_grid.row_ids().to_vec();
    terminal.feed(b"\x1b[?1047hA\x1b[?1047l").unwrap();
    assert_eq!(terminal.vt.screen.grid.row_ids(), primary);
    assert_eq!(terminal.vt.screen.alt_grid.row_ids(), alternate);
    terminal.feed(b"\x1b[?1049hB\x1b[?1049h").unwrap();
    assert_eq!(terminal.vt.screen.grid.row_ids(), alternate);
    assert_eq!(terminal.vt.screen.alt_grid.row_ids(), primary);
}

#[test]
fn alternate_combined_resize_preserves_uncut_sources_and_renews_clipped_sources() {
    for reflow in [false, true] {
        for clipped in [false, true] {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.track_transcript_rows();
            if reflow {
                terminal.enable_primary_reflow();
            }
            let (third, fourth) = if clipped {
                ("CCCC3333", "DDDD4444")
            } else {
                ("C", "D")
            };
            terminal
                .feed(format!("\x1b[?1049h\x1b[3;1H{third}\x1b[4;1H{fourth}\x1b[4;2H").as_bytes())
                .unwrap();
            let active = terminal.vt.screen.grid.row_ids().to_vec();
            let hidden = terminal.vt.screen.alt_grid.row_ids().to_vec();
            terminal.resize(2, 6).unwrap();
            let next = terminal.vt.screen.grid.row_ids();
            for index in 0..2 {
                assert!(next[index].is_tracked());
                if clipped {
                    assert_ne!(next[index], active[index + 2]);
                } else {
                    assert_eq!(next[index], active[index + 2]);
                }
                assert!(!terminal.vt.screen.alt_grid.row_ids().contains(&next[index]));
            }
            if !reflow {
                assert_eq!(terminal.vt.screen.alt_grid.row_ids(), &hidden[2..]);
            }
        }
    }
}

#[test]
fn alternate_width_growth_keeps_retained_source_row_identities() {
    for reflow in [false, true] {
        for rows in [2, 4] {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.track_transcript_rows();
            if reflow {
                terminal.enable_primary_reflow();
            }
            terminal.feed(b"\x1b[?1049h\x1b[1;1HAAAA1111\x1b[2;1HBBBB2222\x1b[3;1HCCCC3333\x1b[4;1HDDDD4444\x1b[4;2H").unwrap();
            let old = terminal.vt.screen.grid.row_ids().to_vec();
            terminal.resize(rows, 10).unwrap();
            let first = if rows == 2 { 2 } else { 0 };
            assert_eq!(terminal.vt.screen.grid.row_ids(), &old[first..]);
        }
    }
}

#[test]
fn certified_growth_suffix_survives_history_copy_projection_and_offsets() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[?1049hABCDEFGH").unwrap();
    terminal.resize(4, 10).unwrap();
    terminal.feed(b"X").unwrap();
    let line = terminal
        .vt
        .screen
        .grid
        .archive_row_compact(0, true, &mut Vec::new());
    let source = HistoryCopyRow::from_line(&line, &mut Vec::new());
    // Exercise immutable history delivery without admitting alternate content
    // to the terminal's primary history store.
    let page = terminal
        .make_history_page::<true>(
            0,
            1,
            Arc::from([source]),
            false,
            HistoryPageText::Include(None),
        )
        .unwrap()
        .unwrap();
    assert_eq!(page.synthetic_copy_suffix_start(0), Some(8));
    assert_eq!(page.row(0).unwrap().cells.len(), 10);
    assert_eq!(page.selection_text(0, 0, 1, 0).unwrap(), "ABCDEFGH");
    let offsets = page.copy_offsets_utf16().unwrap();
    assert_eq!(&offsets[0][8..], &[8, 8, 8]);
    assert_eq!(terminal.history_rows(), 0);
}

#[test]
fn osc52_reads_are_empty_native_replies_and_writes_require_explicit_policy() {
    for allowed in [false, true] {
        for split in 0..=18 {
            let mut terminal = Terminal::new(3, 20).unwrap();
            terminal.set_remote_clipboard_write(allowed, |ch| ch == '\u{202e}');
            let stream = b"\x1b]52;c;aGk=\x07\x1b[5n";
            let split = split.min(stream.len());
            let mut reply = terminal.feed(&stream[..split]).unwrap();
            reply.extend(terminal.feed(&stream[split..]).unwrap());
            assert_eq!(reply, b"\x1b[0n");
            assert_eq!(
                terminal.take_remote_clipboard_write().as_deref(),
                allowed.then_some("hi")
            );
            // Native products alias targets and use ST even for BEL requests.
            assert_eq!(
                terminal
                    .feed(b"\x1b]52;p;?\x07\x1b]52;arbitrary;?\x1b\\\x1b[5n")
                    .unwrap(),
                b"\x1b]52;c;\x1b\\\x1b]52;c;\x1b\\\x1b[0n"
            );
            assert_eq!(terminal.take_remote_clipboard_write(), None);
        }
    }
}

#[test]
fn osc52_invalid_write_preserves_latest_bounded_effect_and_query_continuity() {
    let mut terminal = Terminal::new(3, 20).unwrap();
    terminal.set_remote_clipboard_write(true, |ch| ch == '\u{202e}');
    terminal
        .feed(b"\x1b]52;c;Zmlyc3Q=\x07\x1b]52;p;bGFzdA==\x07")
        .unwrap();
    for invalid in ["@@bad@@", "a=Gk", "/w==", "Gx==", "77+9", "4oCu"] {
        terminal
            .feed(format!("\x1b]52;c;{invalid}\x07").as_bytes())
            .unwrap();
    }
    let decoded_oversize = format!("\x1b]52;c;{}eHg=\x07", "eHh4".repeat(102400 / 3));
    for chunk in decoded_oversize.as_bytes().chunks(4093) {
        terminal.feed(chunk).unwrap();
    }
    let oversized = [
        b"\x1b]52;c;".as_slice(),
        &vec![b'W'; 140000],
        b"\x07\x1b]52;c;?\x07\x1b[5n",
    ]
    .concat();
    let mut replies = Vec::new();
    for chunk in oversized.chunks(4000) {
        replies.extend(terminal.feed(chunk).unwrap());
    }
    assert_eq!(replies, b"\x1b]52;c;\x1b\\\x1b[0n");
    assert_eq!(
        terminal.take_remote_clipboard_write().as_deref(),
        Some("last")
    );
}

#[test]
fn osc52_authorization_refresh_fences_partial_and_queued_effects() {
    let mut terminal = Terminal::new(3, 20).unwrap();
    terminal.set_remote_clipboard_write(true, |_| false);
    terminal.feed(b"\x1b]52;c;aGk=\x07\x1b]52;c;").unwrap();
    terminal.set_remote_clipboard_write(true, |_| false);
    assert_eq!(terminal.take_remote_clipboard_write(), None);
    terminal.feed(b"aGk=\x1b\\\x1b[5n").unwrap();
    assert_eq!(terminal.take_remote_clipboard_write(), None);
    terminal.feed(b"\x1b]52;c;aGk=\x07").unwrap();
    terminal.set_remote_clipboard_write(false, |_| false);
    assert_eq!(terminal.take_remote_clipboard_write(), None);
    terminal.feed(b"\x1b]52;c;aGk=\x07").unwrap();
    terminal.set_remote_clipboard_write(true, |_| false);
    assert_eq!(terminal.take_remote_clipboard_write(), None);
    terminal.feed(b"\x1b]52;c;aGk=\x07\x1bc").unwrap();
    assert_eq!(terminal.take_remote_clipboard_write(), None);
}

#[test]
fn osc52_full_size_text_and_reply_pressure_remain_bounded() {
    let mut terminal = Terminal::new(3, 20).unwrap();
    terminal.set_remote_clipboard_write(true, |_| false);
    // 4 encoded bytes decode to three ASCII bytes, exactly 100KiB with final padding.
    let encoded = format!("{}eA==", "eHh4".repeat(102400 / 3));
    let packet = format!("\x1b]52;c;{encoded}\x1b\\");
    for chunk in packet.as_bytes().chunks(4093) {
        terminal.feed(chunk).unwrap();
    }
    assert_eq!(
        terminal.take_remote_clipboard_write().unwrap().len(),
        102400
    );
    let flood = b"\x1b]52;;?\x07".repeat(7000);
    let replies = terminal.feed_bounded_at(&flood, Instant::now()).unwrap();
    assert!(replies.bytes.len() <= MAX_FEED_BYTES);
    assert!(terminal.take_remote_clipboard_write().is_none());
}

#[test]
fn osc52_enabled_preserves_generic_osc_limit_at_every_prefix_partition() {
    for prefix in ["2;", "052;c;", "520;c;", "52x;c;", "4;1;"] {
        let packet = format!("\x1b]{prefix}{}\x07\x1b[5n", "x".repeat(4100));
        for split in 0..=12 {
            let mut terminal = Terminal::new(3, 20).unwrap();
            terminal.enable_window_updates();
            terminal.set_remote_clipboard_write(true, |_| false);
            let before = terminal.vt.parser.rejected_count();
            let mut replies = terminal.feed(&packet.as_bytes()[..split]).unwrap();
            replies.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
            assert_eq!(replies, b"\x1b[0n", "{prefix} split {split}");
            assert_eq!(
                terminal.vt.parser.rejected_count(),
                before + 1,
                "{prefix} split {split}"
            );
            assert!(terminal.take_window_updates().title.is_none());
            assert!(terminal.take_remote_clipboard_write().is_none());
        }
    }
}

#[test]
fn osc52_policy_refresh_retires_only_possible_clipboard_prefixes() {
    for prefix in [
        b"\x1b]".as_slice(),
        b"\x1b]5",
        b"\x1b]52",
        b"\x1b]52;",
        b"\x1b]52;c;a",
    ] {
        let mut terminal = Terminal::new(3, 20).unwrap();
        terminal.set_remote_clipboard_write(true, |_| false);
        terminal.feed(prefix).unwrap();
        terminal.set_remote_clipboard_write(true, |_| false);
        terminal.feed(b"aGk=\x07\x1b[5n").unwrap();
        assert!(terminal.take_remote_clipboard_write().is_none());
    }
    for (head, tail, title) in [
        (
            b"\x1b]2;old".as_slice(),
            b"title\x07".as_slice(),
            "oldtitle",
        ),
        (b"\x1b]2".as_slice(), b";other\x07".as_slice(), "other"),
    ] {
        let mut terminal = Terminal::new(3, 20).unwrap();
        terminal.enable_window_updates();
        terminal.set_remote_clipboard_write(true, |_| false);
        terminal.feed(head).unwrap();
        terminal.set_remote_clipboard_write(false, |_| false);
        terminal.feed(tail).unwrap();
        assert_eq!(terminal.take_window_updates().title.as_deref(), Some(title));
    }
}

#[test]
fn osc52_authorization_refresh_preserves_unrelated_partial_color_query() {
    let mut terminal = Terminal::new(3, 20).unwrap();
    terminal.set_color_defaults(TerminalDefaultColors::default());
    terminal.set_remote_clipboard_write(true, |_| false);
    terminal.feed(b"\x1b]10;").unwrap();
    terminal.set_remote_clipboard_write(false, |_| false);
    assert_eq!(
        terminal.feed(b"?\x07\x1b[5n").unwrap(),
        b"\x1b]10;rgb:ffff/ffff/ffff\x07\x1b[0n"
    );
}

#[test]
fn physical_growth_backfills_latest_rows_and_retires_numeric_coordinates() {
    use crate::history_reflow::HistoryAnchor;

    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.enable_physical_resize_history_backfill();
    terminal.track_transcript_rows();
    terminal
        .feed(b"one\r\ntwo\r\nthree\r\nfour\r\nfive")
        .unwrap();
    assert_eq!(terminal.history_extent(), 0..2);
    let old_layout = terminal.history_layout().unwrap();
    let old_one = HistoryAnchor { row: 0, column: 0 };
    let old_two = HistoryAnchor { row: 1, column: 0 };
    let old_three = HistoryAnchor { row: 2, column: 0 };
    let one = terminal.transcript_source_at(old_one).unwrap();
    let two = terminal.transcript_source_at(old_two).unwrap();
    let three = terminal.transcript_source_at(old_three).unwrap();
    let retained_before = terminal.history_page(0, 2).unwrap();
    let history_bytes_before = terminal.history_retained_bytes();
    let before = terminal.frame().unwrap();
    assert!(terminal
        .resize_with(4, 8, || Err("PTY rejected resize".into()))
        .is_err());
    assert_eq!(terminal.frame().unwrap(), before);
    assert_eq!(terminal.history_extent(), 0..2);

    terminal.resize(4, 8).unwrap();
    assert_eq!(terminal.history_extent(), 5..6);
    let pane = terminal.frame().unwrap();
    assert_eq!(pane.rows()[0].cells[0].character, 't');
    assert_eq!(pane.cursor().row, 3);
    assert_eq!(pane.cursor().col, before.cursor().col);
    assert!(before.delta_to(&pane).is_err());
    assert_eq!(terminal.history_page(0, 1).unwrap().text, "one");
    assert_eq!(retained_before.text, "one\ntwo");
    assert!(terminal.history_retained_bytes() < history_bytes_before);
    assert!(!terminal.retains_history_anchor(old_one));
    assert!(terminal
        .projected_history_source(&old_layout, 0, 0)
        .is_none());
    assert_eq!(
        terminal.locate_transcript_source(one),
        Some(HistoryAnchor { row: 5, column: 0 })
    );
    assert_eq!(
        terminal.locate_transcript_source(two),
        Some(HistoryAnchor { row: 6, column: 0 })
    );
    assert_eq!(
        terminal.locate_transcript_source(three),
        Some(HistoryAnchor { row: 7, column: 0 })
    );
    let mut copy = Vec::new();
    terminal.write_retained_text(&mut copy).unwrap();
    assert_eq!(copy, b"one\ntwo\nthree\nfour\nfive");

    terminal.feed(b"\x1b[1;1H\x1b[M\x1b[4;1H\n").unwrap();
    assert_eq!(terminal.history_extent(), 5..7);
    assert_eq!(terminal.locate_transcript_source(two), None);
    assert_eq!(
        terminal.locate_transcript_source(three),
        Some(HistoryAnchor { row: 6, column: 0 })
    );
    assert!(!terminal.retains_history_anchor(old_two));
    assert_eq!(terminal.history_page(0, 2).unwrap().text, "one\nthree");
}

#[test]
fn physical_backfill_reuses_archive_rendition_protection_and_clusters() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    terminal.enable_physical_resize_history_backfill();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    terminal
        .feed("\x1b[1\"q\x1b[4;5;38;5;42;58;5;123me\u{301}\x1b[0\"q\x1b[0m\r\nB\r\nC".as_bytes())
        .unwrap();
    assert_eq!(terminal.history_rows(), 1);
    terminal.resize(3, 10).unwrap();
    let frame = terminal.frame().unwrap();
    let cell = frame.rows()[0].cells[0];
    assert_eq!(cell.foreground, crate::Color::Indexed(42));
    assert!(cell.flags.protected());
    assert!(cell.flags.blink());
    assert_eq!(
        frame.underline_color(0, 0),
        Some(crate::Color::Indexed(123))
    );
    assert_eq!(frame.cluster_text(0, 0), Some("e\u{301}"));
    terminal.feed(b"\x1b[1;1H\x1b[?2J").unwrap();
    assert_eq!(
        terminal.frame().unwrap().cluster_text(0, 0),
        Some("e\u{301}")
    );
}

#[test]
fn physical_backfill_leaves_primary_history_alone_while_alternate_grows() {
    let mut terminal = Terminal::new(2, 6).unwrap();
    terminal.enable_physical_resize_history_backfill();
    terminal
        .feed(b"old\r\nmain1\r\nmain2\x1b[?1049h\x1b[HALT")
        .unwrap();
    let history = terminal.history_extent();
    terminal.resize(4, 6).unwrap();
    assert_eq!(terminal.history_extent(), history);
    assert_eq!(terminal.frame().unwrap().rows()[0].cells[0].character, 'A');
    terminal.feed(b"\x1b[?1049l").unwrap();
    assert_eq!(terminal.history_page(0, 1).unwrap().text, "old");
    assert_eq!(terminal.frame().unwrap().rows()[0].cells[0].character, 'm');
}

#[test]
fn physical_backfill_keeps_reverse_wrap_separate_from_the_copy_break() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_physical_resize_history_backfill();
    terminal
        .feed(b"\x1b[?45h\x1b[?69h\x1b[3;6s\x1b[1;3HABCDE\x1b[?69l\x1b[S")
        .unwrap();
    assert_eq!(terminal.history_rows(), 1);
    terminal.resize(5, 8).unwrap();
    assert!(!terminal.frame().unwrap().rows()[0].wrapped);
    let mut copied = Vec::new();
    terminal.write_retained_text(&mut copied).unwrap();
    assert!(copied.starts_with(b"  ABCD\n  E"));
    assert_eq!(
        terminal
            .feed(b"\x1b[?69h\x1b[3;6s\x1b[2;3H\x1b[D\x1b[6n")
            .unwrap(),
        b"\x1b[1;6R"
    );
}

#[test]
fn backfill_identities_follow_width_changes_only_when_source_survives() {
    use crate::history_reflow::HistoryAnchor;

    for (source, survives) in [
        ("AB", true),
        ("AB\t", true),
        ("AB    ", false),
        ("AB\x1b[1\"q\x1b[6G \x1b[0\"q", false),
        ("ABCD界", false),
    ] {
        for staged in [false, true] {
            let mut terminal = Terminal::new(2, 8).unwrap();
            terminal.enable_physical_resize_history_backfill();
            terminal.track_transcript_rows();
            terminal
                .feed(format!("{source}\r\nB\r\nC").as_bytes())
                .unwrap();
            let anchor = terminal
                .transcript_source_at(HistoryAnchor { row: 0, column: 0 })
                .unwrap();
            if staged {
                terminal.resize(3, 8).unwrap();
            }
            terminal.resize(3, 5).unwrap();
            assert_eq!(
                terminal.locate_transcript_source(anchor).is_some(),
                survives,
                "{source:?} staged={staged}"
            );
            let row = terminal.frame().unwrap();
            assert_eq!(row.rows()[0].cells[0].character, 'A');
            assert!(!row.rows()[0].cells[4].flags.wide());
            assert!(!row.rows()[0].cells[4].flags.wide_continuation());
        }
    }
}

#[test]
fn complete_palette_lines_match_ordinary_dispatch_at_every_split() {
    const PALETTE_LINE: &[u8] =
        b"\x1b[0m\x1b[32m19\x1b[0m: a \x1b[1m\x1b[31mmatch\x1b[0m and a tail 3\r\n";
    let setup = |columns: usize, tracked: bool, observer: bool| {
        let mut terminal = Terminal::new(3, columns).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal.enable_hyperlinks(|_, _| true);
        if tracked {
            terminal.track_printed_spaces();
        }
        if observer {
            terminal.observe_command_blocks();
        }
        terminal
    };

    let mut witness = setup(64, false, false);
    assert_eq!(
        witness.vt.parser.take_hosted_sgr_reset(&PALETTE_LINE[2..]),
        Some(4)
    );
    assert_eq!(
        witness.try_write_palette_line::<false>(&PALETTE_LINE[4..]),
        Some(PALETTE_LINE.len() - 4)
    );
    assert_eq!(witness.vt.screen.grid.get(0, 0).foreground, Color::Green);
    assert_eq!(witness.vt.screen.cursor_row, 1);

    let mut stream = PALETTE_LINE.repeat(4);
    stream.extend_from_slice(b"\x1b[3b\x1b[6n\x1b[1\"q\x1b[58;5;9m");
    stream.extend_from_slice(PALETTE_LINE);
    stream.extend_from_slice(b"\x1b[0\"q\x1b]8;;https://example.test/a\x07");
    stream.extend_from_slice(PALETTE_LINE);
    stream.extend_from_slice(b"\x1b]8;;\x07\x1b[0m\x1b[32m4\tQ\r\n");
    stream.extend_from_slice("\x1b[0m\x1b[31mkeycap 1\u{fe0f}\u{20e3}\r\n".as_bytes());
    stream.extend_from_slice(b"\x1b[0m\x1b[32minvalid\xff\r\n");
    stream.extend_from_slice(b"\x1b(0\x1b[0m\x1b[31mmapped q\r\n\x1b(B");
    stream.extend_from_slice(b"\x1b[0m\x1b[32mcursor\x1b[2C move\r\n");
    stream.extend_from_slice(b"\x1b[0m\x1b[32mplain\x1b[4:3m curved\r\n");
    stream.extend_from_slice(b"old suffix\r");
    stream.extend_from_slice(PALETTE_LINE);
    stream.extend_from_slice(b"\x1b[0m\x1b[91mfinal rendition survives CRLF\r\n\x1b[3bZ\x1b[6n");

    let now = Instant::now();
    for (columns, tracked, observer) in [
        (64, false, false),
        (12, false, false),
        (64, true, false),
        (64, false, true),
    ] {
        for split in 0..=stream.len() {
            let (mut fast, mut ordinary) = (
                setup(columns, tracked, observer),
                setup(columns, tracked, observer),
            );
            ordinary.vt.parser.set_ascii_batching(false);
            for part in [&stream[..split], &stream[split..]] {
                let expected = ordinary_feed(&mut ordinary, part, now);
                let actual = fast.feed_bounded_at(part, now).unwrap();
                assert_eq!(
                    (actual.bytes, actual.limit_error),
                    (expected.bytes, expected.limit_error)
                );
                assert_eq!(
                    fast.frame().unwrap(),
                    ordinary.frame().unwrap(),
                    "width {columns}, split {split}"
                );
                assert_eq!(fast.history_extent(), ordinary.history_extent());
                assert_eq!(
                    fast.history_retained_bytes(),
                    ordinary.history_retained_bytes()
                );
                for (actual, expected) in fast.history.iter().zip(ordinary.history.iter()) {
                    assert_eq!(actual.decompress(), expected.decompress());
                    assert_eq!(actual.search_text(), expected.search_text());
                }
                assert_eq!(fast.vt.screen.current_fg, ordinary.vt.screen.current_fg);
                assert_eq!(fast.vt.screen.current_bg, ordinary.vt.screen.current_bg);
                assert_eq!(
                    fast.vt.screen.current_flags,
                    ordinary.vt.screen.current_flags
                );
                assert_eq!(
                    fast.vt.parser.has_repeat_source(),
                    ordinary.vt.parser.has_repeat_source()
                );
                assert_eq!(fast.unsupported_events(), ordinary.unsupported_events());
            }
        }
    }
}

#[test]
fn palette_unicode_lines_preserve_wide_partners_metadata_and_split_recovery() {
    if !graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
        return;
    }
    let tree = "\x1b[2m│\x1b[0m   \x1b[2m├──\x1b[0m cli \x1b[33m\x1b[2m(*)\x1b[39m\x1b[22m\r\n";
    let json =
        "  \x1b[0m\x1b[34;1m\"key\"\x1b[m\x1b[1;39m: \x1b[m\x1b[0;32m\"倉庫\"\x1b[m\x1b[1;39m,\r\n";
    let mut witness = Terminal::new(8, 36).unwrap();
    witness.enable_grapheme_clusters();
    witness.feed(b"\x1b[8;1H").unwrap();
    let multilingual = "\x1b[32mkey café\x1b[34mΔοκιμή│цвет\x1b[m\r\n";
    let words = "\x1b[35mԱԲԳ שלום سلام\x1b[m\r\n";
    for line in [
        tree,
        "\x1b[1;39m{\r\n",
        json,
        "\x1b[31m界│\x1b[m\r\n",
        multilingual,
        words,
    ] {
        assert_eq!(
            witness.try_write_palette_line::<true>(line.as_bytes()),
            Some(line.len())
        );
    }
    let mut stream =
        format!("{tree}\x1b[1;39m{{\r\n{json}{json}{json}\x1b[31m界│\x1b[m\r\n").into_bytes();
    stream.extend_from_slice(multilingual.repeat(5).as_bytes());
    stream.extend_from_slice(words.repeat(3).as_bytes());
    stream
        .extend_from_slice("\x1b[3b\x1b[6n\x1b[34mÉ\u{301}Ж\u{483}ψ\u{fe0f}\x1b[m\r\n".as_bytes());
    stream.extend_from_slice(b"\x1b[34m\xc3\x1b[m\r\n\x1b[34m\xd4\xbf\x1b[m\r\n");
    stream.extend_from_slice("\x1b[32m│\u{301}界\u{fe0f}\x1b[m\r\n".as_bytes());
    stream.extend_from_slice(b"\x1b[2m\xe2\x94\x1b[m\r\n\x1b[3b\x1b[6n");
    let now = Instant::now();
    for (cols, history, clusters, tracked) in [
        (36, 0, true, true),
        (36, 16, true, false),
        (36, 16, false, true),
        (12, 16, true, true),
    ] {
        let setup = || {
            let mut t = Terminal::new(4, cols).unwrap();
            t.set_history_row_limit(history);
            if clusters {
                t.enable_grapheme_clusters();
            }
            if tracked {
                t.enable_primary_reflow();
            }
            t.enable_underline_colors();
            t.feed(b"\x1b[4H\x1b[1\"q").unwrap();
            t
        };
        for split in 0..=stream.len() {
            let (mut fast, mut scalar) = (setup(), setup());
            scalar.vt.parser.set_ascii_batching(false);
            for part in [&stream[..split], &stream[split..]] {
                let expected = ordinary_feed(&mut scalar, part, now);
                assert_eq!(fast.feed_at(part, now).unwrap(), expected.bytes);
                assert_eq!(
                    fast.frame().unwrap(),
                    scalar.frame().unwrap(),
                    "split {split}"
                );
                assert_eq!(fast.history_extent(), scalar.history_extent());
                assert_eq!(
                    fast.history_retained_bytes(),
                    scalar.history_retained_bytes()
                );
                assert_eq!(
                    fast.vt.screen.last_printed_char,
                    scalar.vt.screen.last_printed_char
                );
                assert_eq!(fast.vt.screen.current_flags, scalar.vt.screen.current_flags);
                assert_eq!(fast.unsupported_events(), scalar.unsupported_events());
                for (a, b) in fast.history.iter().zip(scalar.history.iter()) {
                    assert_eq!(a.decompress(), b.decompress());
                    assert_eq!(a.search_text(), b.search_text());
                }
            }
        }
    }
}

#[test]
fn palette_erase_batches_preserve_wrap_flags_and_final_erase_pen() {
    const LINE: &[u8] =
        b"\x1b[35m\x1b[Kfile\x1b[m\x1b[K:\x1b[01;31m\x1b[Ktwo words\x1b[m\x1b[0K.\r\n";
    for history in [0, 2, 64] {
        let mut t = Terminal::new(6, 32).unwrap();
        t.enable_primary_reflow();
        t.observe_command_blocks();
        t.set_history_row_limit(history);
        t.feed(b"\x1b[6H").unwrap();
        t.vt.screen.grid.record_hosted_wrap(5, true);
        assert_eq!(
            t.try_write_palette_line::<true>(&LINE.repeat(4)),
            Some(LINE.len() * 4)
        );
        let grid = &t.vt.screen.grid;
        for row in 1..5 {
            assert!(!grid.row_wrapped[row] && !grid.hosted_cursor_wrapped(row));
            assert_eq!(grid.get(row, 0).foreground, Color::Magenta);
            assert_eq!(grid.get(row, 5).foreground, Color::Red);
            assert!(grid.get(row, 5).flags.bold());
            assert!(grid.get(row, 8).flags.printed_space());
            assert!(grid[row][15..]
                .iter()
                .all(|cell| *cell == TerminalCell::default()));
        }
        assert_eq!(t.history_rows(), history.min(4));

        // A reset after the last colored EL cannot change its erase cells.
        let red = b"\x1b[31m\x1b[KX\x1b[m\r\n";
        assert_eq!(t.try_write_palette_line::<true>(red), None);
        t.feed(red).unwrap();
        assert_eq!(t.vt.screen.grid.get(4, 31).foreground, Color::Red);
        assert_eq!(t.vt.screen.current_fg, Color::Default);
    }
}

#[test]
fn palette_erases_match_scalar_at_every_split_including_observed_commands() {
    let line = b"\x1b[35m\x1b[Kdata \x1b[m\x1b[K\x1b[36m\x1b[K:\x1b[m\x1b[K\x1b[01;31m\x1b[Kfile\x1b[m\x1b[K = 17\r\n";
    let mut stream = line.repeat(4);
    stream.extend_from_slice(
        b"\x1b[3b\x1b[6n\x1b[31m\x1b[KX\x1b[m\r\n\x1b[0m\x1b[32m\x1b[K!\x1b[m\x1b[K\r\n",
    );
    stream.extend_from_slice(b"\x1b]133;D;0;id=test\x07\x1b[6n");
    for (cols, history, tracked, active) in [
        (32, 0, false, false),
        (32, 2, true, false),
        (32, 16, true, true),
        (12, 16, false, false),
    ] {
        let setup = || {
            let mut t = Terminal::new(3, cols).unwrap();
            t.set_history_row_limit(history);
            t.enable_grapheme_clusters();
            t.enable_underline_colors();
            t.track_transcript_rows();
            t.observe_command_blocks();
            if tracked {
                t.enable_primary_reflow();
            }
            t.feed("\x1b[58;5;4m界 e\u{301} old tail\x1b[m\r\n\r\n\x1b[1\"q".as_bytes())
                .unwrap();
            if active {
                t.feed(b"\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=test;cmdline_url=test\x07")
                    .unwrap();
            }
            t
        };
        let now = Instant::now();
        for split in 0..=stream.len() {
            let (mut fast, mut scalar) = (setup(), setup());
            scalar.vt.parser.set_ascii_batching(false);
            for part in [&stream[..split], &stream[split..]] {
                let expected = ordinary_feed(&mut scalar, part, now);
                assert_eq!(fast.feed_at(part, now).unwrap(), expected.bytes);
                assert_eq!(
                    fast.frame().unwrap(),
                    scalar.frame().unwrap(),
                    "{cols} at {split}"
                );
                assert_eq!(fast.history_extent(), scalar.history_extent());
                assert_eq!(
                    fast.history_retained_bytes(),
                    scalar.history_retained_bytes()
                );
                assert_eq!(fast.transcript_cursor(), scalar.transcript_cursor());
                assert_eq!(fast.unsupported_events(), scalar.unsupported_events());
                for (a, b) in fast.history.iter().zip(scalar.history.iter()) {
                    assert_eq!(a.decompress(), b.decompress());
                    assert_eq!(a.search_text(), b.search_text());
                    assert_eq!(a.raw_row_id(), b.raw_row_id());
                }
            }
            if active {
                let a = fast.completed_command_blocks().unwrap().back().unwrap();
                let b = scalar.completed_command_blocks().unwrap().back().unwrap();
                assert_eq!(a.output, b.output);
                assert_eq!(a.output_source, b.output_source);
                assert_eq!(a.output_annotations, b.output_annotations);
            }
            if tracked {
                fast.resize(5, 11).unwrap();
                scalar.resize(5, 11).unwrap();
                assert_eq!(fast.frame().unwrap(), scalar.frame().unwrap());
            }
        }
    }
}

#[test]
fn palette_scroller_consumes_a_bounded_full_screen_batch() {
    const LINE: &[u8] = b"      \x1b[0m\x1b[34;1m\"id\"\x1b[0m\x1b[1;39m: 123,\r\n";
    for rows in [9, 40, 128] {
        let mut terminal = Terminal::new(rows, 64).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.set_history_row_limit(64);
        terminal
            .feed(format!("\x1b[{rows};1H\x1b[1;39m").as_bytes())
            .unwrap();
        let count = (rows - 1).min(TerminalGrid::MAX_PALETTE_SCROLL);
        assert_eq!(
            terminal.try_write_palette_line::<true>(&LINE.repeat(count + 2)),
            Some(LINE.len() * count)
        );
        assert_eq!(terminal.history_extent().end, count as u64);
        assert_eq!(
            (terminal.vt.screen.cursor_row, terminal.vt.screen.cursor_col),
            (rows - 1, 0)
        );
        assert!(terminal.vt.screen.grid.get(rows - 2, 0).flags.bold());
        assert_eq!(
            *terminal.vt.screen.grid.get(rows - 1, 0),
            TerminalCell::default()
        );
    }
}

#[test]
fn palette_scroll_keeps_single_line_dispatch_above_a_reserved_footer() {
    let mut terminal = Terminal::new(9, 64).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.set_history_row_limit(64);
    terminal.feed(b"\x1b[1;7r\x1b[7;1H\x1b[1;39m").unwrap();
    let line = b"  \x1b[0m\x1b[34;1mname\x1b[0m\x1b[1;39m: value\r\n";
    assert_eq!(
        terminal.try_write_palette_line::<true>(&line.repeat(4)),
        Some(line.len())
    );
    assert_eq!(terminal.history_extent().end, 1);
    assert_eq!(terminal.vt.screen.cursor_row, 6);
}

#[test]
fn inherited_jq_palette_lines_preserve_raw_pen_history_and_command_sources() {
    const LINE: &[u8] = b"      \x1b[0m\x1b[34;1m\"id\"\x1b[0m\x1b[1;39m: \x1b[0m\x1b[0;39m123\x1b[0m\x1b[1;39m,\r\n";
    let setup = |cols, tracked, observer| {
        let mut t = Terminal::new(3, cols).unwrap();
        t.enable_grapheme_clusters();
        t.enable_underline_colors();
        t.enable_hyperlinks(|_, _| true);
        if tracked {
            t.track_printed_spaces();
        }
        if observer {
            t.observe_command_blocks();
        }
        t
    };
    let mut witness = setup(120, false, false);
    witness.feed(b"\x1b[1;39m").unwrap();
    assert_eq!(
        witness.try_write_palette_line::<true>(LINE),
        Some(LINE.len())
    );
    assert!(witness.vt.screen.grid.get(0, 0).flags.bold());
    assert_eq!(witness.vt.screen.grid.get(0, 6).foreground, Color::Blue);
    assert!(witness.vt.screen.current_flags.bold());
    assert_eq!(witness.vt.screen.current_fg, Color::Default);

    let mut stream = b"\x1b]133;A\x07$ \x1b]133;B\x07echo old\r\n\x1b]133;C\x07old\r\n\x1b]133;D;0\x07\x1b[1;39m".to_vec();
    stream.extend_from_slice(&LINE.repeat(3));
    stream.extend_from_slice(b"\x1b[3b\x1b[6n\x1b[1;39m  \x1b[0m\x1b[0;32mkeycap1");
    stream.extend_from_slice("\u{fe0f}\u{20e3}\x1b[0m\r\n\x1b[1;39m".as_bytes());
    stream.extend_from_slice(b"  invalid\xff\0\r\n\x1b[1;39m");
    stream.extend_from_slice(LINE);
    stream.extend_from_slice(b"\x1b[1;4m  underline\r\n\x1b[0m\x1b[1;39m");
    stream.extend_from_slice(b"old suffix\r");
    stream.extend_from_slice(LINE);
    stream.extend_from_slice(b"\x1b(0\x1b[1;39m  qqq\r\n\x1b(B\x1b[1;39m");
    stream.extend_from_slice(LINE);
    stream.extend_from_slice(b"\x1b[6n");
    let now = Instant::now();
    for (cols, tracked, observer) in [
        (120, false, false),
        (12, false, false),
        (120, true, false),
        (120, false, true),
    ] {
        for split in 0..=stream.len() {
            let mut fast = setup(cols, tracked, observer);
            let mut reference = setup(cols, tracked, observer);
            reference.vt.parser.set_ascii_batching(false);
            for part in [&stream[..split], &stream[split..]] {
                let expected = ordinary_feed(&mut reference, part, now);
                let actual = fast.feed_bounded_at(part, now).unwrap();
                assert_eq!(
                    (actual.bytes, actual.limit_error),
                    (expected.bytes, expected.limit_error),
                    "reply split{split}"
                );
                assert_eq!(
                    fast.frame().unwrap(),
                    reference.frame().unwrap(),
                    "frame cols{cols} split{split}"
                );
                assert_eq!(fast.history_extent(), reference.history_extent());
                assert_eq!(
                    fast.history_retained_bytes(),
                    reference.history_retained_bytes()
                );
                for (a, b) in fast.history.iter().zip(reference.history.iter()) {
                    assert_eq!(a.decompress(), b.decompress());
                    assert_eq!(a.search_text(), b.search_text());
                }
                assert_eq!(fast.vt.screen.current_fg, reference.vt.screen.current_fg);
                assert_eq!(fast.vt.screen.current_bg, reference.vt.screen.current_bg);
                assert_eq!(
                    fast.vt.screen.current_flags,
                    reference.vt.screen.current_flags
                );
                assert_eq!(
                    fast.vt.parser.has_repeat_source(),
                    reference.vt.parser.has_repeat_source()
                );
                assert_eq!(fast.unsupported_events(), reference.unsupported_events());
                assert_eq!(fast.command_running(), reference.command_running());
                assert_eq!(
                    fast.command_prompt_ready(),
                    reference.command_prompt_ready()
                );
                if observer {
                    let a = fast.completed_command_blocks().unwrap();
                    let b = reference.completed_command_blocks().unwrap();
                    assert_eq!(a.len(), b.len());
                    for (a, b) in a.iter().zip(b.iter()) {
                        assert_eq!(a.output, b.output);
                        assert_eq!(a.output_source, b.output_source);
                        assert_eq!(a.output_annotations, b.output_annotations);
                    }
                }
            }
        }
    }
}

#[test]
fn inherited_palette_preflight_rejects_invalid_anchor_and_carry_without_mutation() {
    let line = b"  \x1b[0m\x1b[34;1mkey\x1b[0m\x1b[1;39m: 1\r\n";
    for mode in 0..3 {
        let mut t = Terminal::new(3, 64).unwrap();
        t.enable_grapheme_clusters();
        t.feed(b"\x1b[1;39m").unwrap();
        match mode {
            0 => {
                t.graphemes.as_mut().unwrap().active = Some(GraphicPosition {
                    row: usize::MAX,
                    col: usize::MAX,
                    width: 1,
                })
            }
            1 => {
                t.graphemes.as_mut().unwrap().provisional = Some(ProvisionalPrint {
                    row: 0,
                    col: 0,
                    footprint: t.vt.screen.grid.checkpoint_hosted_print(0, 0, 1, false),
                    departure: None,
                })
            }
            _ => {
                t.vt.parser.next(b"\xe2");
            }
        }
        let cell = *t.vt.screen.grid.get(0, 0);
        let flags = t.vt.screen.current_flags;
        let parser = format!("{:?}", t.vt.parser.snapshot());
        assert_eq!(t.try_write_palette_line::<true>(line), None);
        assert_eq!(*t.vt.screen.grid.get(0, 0), cell);
        assert_eq!(t.vt.screen.current_flags, flags);
        assert_eq!(format!("{:?}", t.vt.parser.snapshot()), parser);
        if mode == 0 {
            assert_eq!(
                t.graphemes.as_ref().unwrap().active.unwrap().row,
                usize::MAX
            );
        }
        if mode == 1 {
            assert!(t.graphemes.as_ref().unwrap().provisional.is_some());
        }
    }
}

#[test]
fn inherited_palette_control_only_line_falls_back_before_paint() {
    for data in [
        b"\x1b[1;39m\r\n".as_slice(),
        b"\x1b[1;39m\x1b[0m\r\n",
        b"\x1b[1;39m\x1b[34;1m\r\n",
    ] {
        let mut direct = Terminal::new(3, 64).unwrap();
        direct.enable_grapheme_clusters();
        assert_eq!(direct.try_write_palette_line::<true>(data), None);
        assert_eq!(direct.vt.screen.cursor_row, 0);
        assert_eq!(
            direct.vt.screen.current_flags,
            TerminalCell::default().flags
        );
        for split in 0..=data.len() {
            let mut fast = Terminal::new(3, 64).unwrap();
            fast.enable_grapheme_clusters();
            let mut reference = Terminal::new(3, 64).unwrap();
            reference.enable_grapheme_clusters();
            reference.vt.parser.set_ascii_batching(false);
            let now = Instant::now();
            for part in [&data[..split], &data[split..]] {
                let a = fast.feed_bounded_at(part, now).unwrap();
                let b = ordinary_feed(&mut reference, part, now);
                assert_eq!(a.bytes, b.bytes);
                assert_eq!(fast.frame().unwrap(), reference.frame().unwrap());
                assert_eq!(
                    fast.vt.screen.current_flags,
                    reference.vt.screen.current_flags
                );
                assert_eq!(fast.vt.screen.current_fg, reference.vt.screen.current_fg);
            }
        }
    }
}

#[test]
fn similar_rows_only_change_literal_graphics_and_preserve_ordered_effects() {
    const LINE: &str =
        "\x1b[1;38;2;159;120;121;48;2;16;17;18mitem_001 界 e\u{301} 🙂 part-091.\x1b[m\r\n";
    let setup = |rows, cols, limit, tracked| {
        let mut t = Terminal::new(rows, cols).unwrap();
        t.enable_grapheme_clusters();
        t.enable_underline_colors();
        t.enable_hyperlinks(|_, _| true);
        t.track_transcript_rows();
        t.observe_command_blocks();
        if tracked {
            t.enable_primary_reflow();
        }
        t.set_history_row_limit(limit);
        t.feed(format!("\x1b[{rows}H").as_bytes()).unwrap();
        t
    };
    let lines = (0..5)
        .map(|n| {
            LINE.replace("001", &format!("{n:03}"))
                .replace("091", &format!("{:03}", n * 17))
        })
        .collect::<String>();
    let mut witness = setup(6, 80, 3, true);
    assert_eq!(
        witness.try_similar_rows(lines.as_bytes(), 0, None),
        lines.len()
    );
    assert_eq!(witness.vt.screen.grid.get(4, 7).character, '4');
    assert_eq!(witness.history_rows(), 3);

    let mut stream = lines.into_bytes();
    // A changed SGR, space, multibyte scalar or control must end the batch
    // before the first byte of the differing line.
    for (old, new) in [
        ("159", "179"),
        ("item_", "item "),
        ("界", "艮"),
        ("091", "0\x071"),
    ] {
        stream.extend_from_slice(&LINE.as_bytes().repeat(2));
        stream.extend_from_slice(LINE.replace(old, new).as_bytes());
    }
    stream.extend_from_slice(b"\x1b[6n\x1b[2b\x1b[2;12H\x1b[1P\x1b[2X\x1b[6n");
    let now = Instant::now();
    for (rows, cols, limit, tracked) in [(6, 80, 0, false), (6, 80, 4, true), (3, 16, 8, true)] {
        for split in 0..=LINE.len() * 3 {
            let (mut fast, mut ordinary) = (
                setup(rows, cols, limit, tracked),
                setup(rows, cols, limit, tracked),
            );
            ordinary.vt.parser.set_ascii_batching(false);
            for part in [&stream[..split], &stream[split..]] {
                let expected = ordinary_feed(&mut ordinary, part, now);
                assert_eq!(fast.feed_at(part, now).unwrap(), expected.bytes);
                assert_eq!(
                    fast.frame().unwrap(),
                    ordinary.frame().unwrap(),
                    "split {split}"
                );
                assert_eq!(fast.history_extent(), ordinary.history_extent());
                assert_eq!(
                    fast.history_retained_bytes(),
                    ordinary.history_retained_bytes()
                );
                assert_eq!(fast.transcript_cursor(), ordinary.transcript_cursor());
                assert_eq!(fast.unsupported_events(), ordinary.unsupported_events());
                assert_eq!(
                    fast.vt.screen.last_printed_char,
                    ordinary.vt.screen.last_printed_char
                );
                for (a, b) in fast.history.iter().zip(ordinary.history.iter()) {
                    assert_eq!(a.decompress(), b.decompress());
                    assert_eq!(a.search_text(), b.search_text());
                    assert_eq!(a.raw_row_id(), b.raw_row_id());
                }
            }
            if tracked {
                for cols in [11, 52] {
                    fast.resize(5, cols).unwrap();
                    ordinary.resize(5, cols).unwrap();
                    assert_eq!(fast.frame().unwrap(), ordinary.frame().unwrap());
                }
            }
        }
    }
}

#[test]
fn similar_rows_leave_changed_framing_and_command_capture_to_the_parser() {
    const LINE: &[u8] =
        b"\x1b[38;2;111;112;113mone colored line of text with a changing field 00001.\x1b[0m\r\n";
    let setup = || {
        let mut t = Terminal::new(40, 80).unwrap();
        t.enable_grapheme_clusters();
        t.feed(b"\x1b[40H").unwrap();
        t
    };
    let mut witness = setup();
    assert_eq!(
        witness.try_similar_rows(&LINE.repeat(50), 0, None),
        LINE.len() * TerminalGrid::MAX_SIMILAR_SCROLL
    );
    for (idx, byte) in LINE.iter().enumerate() {
        let mut bytes = LINE.repeat(3);
        bytes[2 * LINE.len() + idx] = if *byte == 0x1b { b'X' } else { 0x1b };
        let mut t = setup();
        assert_eq!(
            t.try_similar_rows(&bytes, 0, None),
            2 * LINE.len(),
            "byte {idx}"
        );
    }

    let mut t = setup();
    t.observe_command_blocks();
    t.feed(b"\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=x;cmdline_url=test\x07")
        .unwrap();
    let lines = LINE.repeat(3);
    assert_eq!(t.try_similar_rows(&lines, 0, None), 0);
    t.feed(&lines).unwrap();
    t.feed(b"\x1b]133;D;0;id=x\x07").unwrap();
    let block = t.completed_command_blocks().unwrap().back().unwrap();
    assert_eq!(
        block.output.as_ref().unwrap(),
        &"one colored line of text with a changing field 00001.\n".repeat(3)
    );
    assert_eq!(
        block.output_source.as_ref().unwrap().bytes.clone().count(),
        lines.len()
    );
}

#[test]
fn similar_multilingual_logs_keep_both_counters_and_cluster_boundaries() {
    fn terminal() -> Terminal {
        let mut t = Terminal::new(5, 100).unwrap();
        t.enable_grapheme_clusters();
        t.enable_underline_colors();
        t.enable_primary_reflow();
        t.observe_command_blocks();
        t.track_transcript_rows();
        t.feed(b"\x1b[5H").unwrap();
        t
    }

    for template in [
        "Ενημέρωση café e\u{301} — журнал сохранён 🙂, counter 000\r\n",
        "000 \x1b[1;38;2;91;140;251m状态正常\u{301}\x1b[0m wrote record 000 to the queue 000\r\n",
    ] {
        let raw = (0..4)
            .map(|n| template.replace("000", &format!("{}4{}", n, n + 1)))
            .collect::<String>();
        let mut witness = terminal();
        assert_eq!(witness.try_similar_rows(raw.as_bytes(), 0, None), raw.len());
        assert_eq!(witness.vt.screen.last_printed_char, Some('4'));
        let mut stream = raw.into_bytes();
        stream.extend_from_slice(b"\x1b[3b\x1b[6n");
        stream.extend_from_slice(template.replace("000", "#\u{fe0f}\u{20e3}").as_bytes());
        stream.extend_from_slice(b"\x1b[1;1H\x1b[2K\x1b[5H");
        stream.extend_from_slice(&template.as_bytes().repeat(5));
        let now = Instant::now();
        for split in 0..=template.len() * 2 {
            let (mut fast, mut reference) = (terminal(), terminal());
            reference.vt.parser.set_ascii_batching(false);
            for part in [&stream[..split], &stream[split..]] {
                let expected = ordinary_feed(&mut reference, part, now);
                assert_eq!(fast.feed_at(part, now).unwrap(), expected.bytes);
                assert_eq!(
                    fast.frame().unwrap(),
                    reference.frame().unwrap(),
                    "split {split}"
                );
                assert_eq!(
                    fast.vt.screen.last_printed_char,
                    reference.vt.screen.last_printed_char
                );
                assert_eq!(fast.history_extent(), reference.history_extent());
                assert_eq!(
                    fast.history_retained_bytes(),
                    reference.history_retained_bytes()
                );
                assert_eq!(
                    fast.history_page(0, 32).unwrap().text,
                    reference.history_page(0, 32).unwrap().text
                );
                assert_eq!(fast.transcript_cursor(), reference.transcript_cursor());
            }
        }
    }
}

fn han_batch_line(index: usize, tail: &str) -> Vec<u8> {
    format!("{index:04} \x1b[1;38;2;51;122;173m终端日志仓库构建数据{tail}\x1b[0m\r\n").into_bytes()
}

fn assert_batch_state(fast: &Terminal, scalar: &Terminal) {
    assert_eq!(fast.vt.screen.grid.to_vec(), scalar.vt.screen.grid.to_vec());
    assert_eq!(
        fast.vt.screen.grid.row_wrapped,
        scalar.vt.screen.grid.row_wrapped
    );
    for row in 0..fast.vt.screen.grid.rows() {
        assert_eq!(
            fast.vt.screen.grid.hosted_cursor_wrapped(row),
            scalar.vt.screen.grid.hosted_cursor_wrapped(row)
        );
    }
    assert_eq!(fast.frame().unwrap(), scalar.frame().unwrap());
    assert_eq!(fast.history_extent(), scalar.history_extent());
    assert_eq!(
        fast.history_retained_bytes(),
        scalar.history_retained_bytes()
    );
    assert_eq!(
        fast.vt.screen.last_printed_char,
        scalar.vt.screen.last_printed_char
    );
    assert_eq!(fast.vt.screen.current_fg, scalar.vt.screen.current_fg);
    assert_eq!(fast.vt.screen.current_bg, scalar.vt.screen.current_bg);
    assert_eq!(fast.vt.screen.current_flags, scalar.vt.screen.current_flags);
    assert_eq!(
        fast.vt.parser.has_repeat_source(),
        scalar.vt.parser.has_repeat_source()
    );
    assert_eq!(fast.unsupported_events(), scalar.unsupported_events());
    assert_eq!(fast.history.len(), scalar.history.len());
    for (a, b) in fast.history.iter().zip(scalar.history.iter()) {
        assert_eq!(a.decompress(), b.decompress());
        assert_eq!(a.search_text(), b.search_text());
        assert_eq!(a.retained_bytes(), b.retained_bytes());
        assert_eq!(a.raw_row_id(), b.raw_row_id());
    }
}

fn batch_terminal(rows: usize, cols: usize, tracked: bool, history: usize) -> Terminal {
    let mut t = Terminal::new(rows, cols).unwrap();
    t.enable_grapheme_clusters();
    t.enable_underline_colors();
    t.set_history_row_limit(history);
    if tracked {
        t.enable_primary_reflow();
    }
    t.track_transcript_rows();
    t.feed(format!("\x1b[{rows};1H").as_bytes()).unwrap();
    t
}

#[test]
fn palette_batch_offsets_and_span_limit_survive_long_inputs() {
    // Sixteen alternating runs, ending with a default-foreground reset.
    let mut body = String::new();
    for n in 0..15 {
        body.push_str(&format!("\x1b[3{}m{n:02}", n % 8));
    }
    body.push_str("\x1b[39mX\r\n");
    let mut witness = batch_terminal(40, 96, true, 64);
    let over = format!("Y{body}");
    assert_eq!(
        witness.try_write_palette_line::<false>(over.as_bytes()),
        None
    );
    assert_eq!(witness.history_extent().end, 0);
    let mut input = body.clone();
    for n in 1..32 {
        input.push_str(if n % 2 == 0 { "\x1b[m" } else { "\x1b[0m" });
        input.push_str(&body.replace('X', if n % 2 == 0 { "E" } else { "O" }));
    }
    assert!(input.len() > 255);
    assert_eq!(
        witness.try_write_palette_line::<false>(input.as_bytes()),
        Some(input.len())
    );
    assert_eq!(witness.history_extent().end, 32);
    for row in 7..39 {
        assert_eq!(
            witness.vt.screen.grid[row][30].character,
            if row == 7 {
                'X'
            } else if row % 2 == 1 {
                'E'
            } else {
                'O'
            }
        );
    }
    let input = format!("\x1b[0m{input}\x1b[m{over}\x1b[b\x1b[6n").repeat(3);
    let now = Instant::now();
    for chunk in [1, 7, 127, 255, 511, 4096, input.len()] {
        let mut fast = batch_terminal(40, 96, true, 64);
        let mut scalar = batch_terminal(40, 96, true, 64);
        scalar.vt.parser.set_ascii_batching(false);
        for part in input.as_bytes().chunks(chunk) {
            assert_eq!(
                fast.feed_at(part, now).unwrap(),
                ordinary_feed(&mut scalar, part, now).bytes
            );
        }
        assert_batch_state(&fast, &scalar);
    }
}

#[test]
fn palette_scroller_inherits_plain_and_empty_lines_after_a_reset() {
    let first = b"\x1b[35mfile\x1b[m\x1b[1m!\r\n";
    let gap = b"\r\n--\r\n    \r\n\r\n";
    let next = b"\x1b[0m\x1b[32mh\x1b[0mello\r\n";
    let mut data = [first.as_slice(), gap, next].concat();
    data.extend_from_slice(b"this is much too long for this row\r\n");
    let mut t = batch_terminal(10, 24, true, 12);
    assert_eq!(
        t.try_write_palette_line::<false>(&data),
        Some(first.len() + gap.len() + next.len())
    );
    assert_eq!(t.history_extent().end, 6);
    let grid = &t.vt.screen.grid;
    assert_eq!(grid[3][4].character, '!');
    assert_eq!(grid[5][0].character, '-');
    assert!(grid[5][0].flags.bold());
    assert!(grid[6][3].flags.printed_space());
    assert_eq!(grid[8][0].foreground, Color::Green);
    assert!(!grid[8][0].flags.bold());
    for row in [4, 7, 9] {
        assert!(grid[row]
            .iter()
            .all(|cell| *cell == TerminalCell::default()));
    }
}

#[test]
fn palette_gaps_match_unbatched_copy_geometry_and_replies_at_every_split() {
    let mut input = concat!(
        "\x1b[0m\x1b[35mname\x1b[39m\x1b[2m<\r\n",
        "\r\n#\r\n    \r\n\r\n\x1b[3b\x1b[6n",
        "\r\n\x1b[m\x1b[32mfile\x1b[0m:\r\n\r\n",
        "abcdefghijklmnopqrstuvw\r\nabcdefghijklmnopqrstuvwx\r\n",
        "\x1b[0m\x1b[34mA\x1b[m\r\nabc\tX\r\n",
        "\x1b[0m\x1b[33mB\x1b[m\r\nabc\u{301}界\r\n",
        "\x1b[0m\x1b[31mC\x1b[m\r\n\r\n\x1b[6n",
    )
    .as_bytes()
    .to_vec();
    input.extend_from_slice(b"\x1b[0m\x1b[32mX\x1b[m\r\n\r\nbad\xff\r\n\x1b[b");
    let now = Instant::now();
    for (rows, cols, tracked, history) in [(3, 9, false, 0), (9, 24, true, 64), (8, 24, false, 3)] {
        for split in 0..=input.len() {
            let setup = || {
                let mut t = batch_terminal(rows, cols, tracked, history);
                t.observe_command_blocks();
                t.feed(b"\x1b[1\"q").unwrap();
                t
            };
            let (mut fast, mut reference) = (setup(), setup());
            reference.vt.parser.set_ascii_batching(false);
            for part in [&input[..split], &input[split..]] {
                let replies = ordinary_feed(&mut reference, part, now);
                assert_eq!(
                    fast.feed_at(part, now).unwrap(),
                    replies.bytes,
                    "split {split}"
                );
                assert_batch_state(&fast, &reference);
                let (mut a, mut b) = (Vec::new(), Vec::new());
                fast.write_retained_text(&mut a).unwrap();
                reference.write_retained_text(&mut b).unwrap();
                assert_eq!(a, b, "split {split}");
            }
        }
    }
}

#[test]
fn han_batch_replaces_complete_scalars_and_updates_the_last_graphic() {
    let mut input = Vec::new();
    for i in 0..40 {
        input.extend(han_batch_line(
            i,
            ["一丁七万", "丈三上下", "不与丑专", "且世丘丙"][i % 4],
        ));
    }
    let mut witness = batch_terminal(40, 120, false, 64);
    witness.vt.parser.begin_feed();
    let one = input.windows(2).position(|x| x == b"\r\n").unwrap() + 2;
    let consumed = witness.try_similar_rows(&input, 0, None);
    assert!(
        consumed > one,
        "changed Han rows must reach the batch writer"
    );
    let mut fast = batch_terminal(40, 120, true, 64);
    let mut scalar = batch_terminal(40, 120, true, 64);
    scalar.vt.parser.set_ascii_batching(false);
    input.extend_from_slice(b"\x1b[2b\x1b[6n");
    let now = Instant::now();
    let expected = ordinary_feed(&mut scalar, &input, now);
    assert_eq!(fast.feed_at(&input, now).unwrap(), expected.bytes);
    assert_batch_state(&fast, &scalar);
}

#[test]
fn han_batch_matches_ordinary_at_every_split_and_cluster_boundary() {
    let mut input = Vec::new();
    for i in 0..7 {
        input.extend(han_batch_line(
            i,
            ["一丁七万", "丈三上下", "不与丑专", "且世丘丙"][i % 4],
        ));
    }
    for text in [
        "0007 \x1b[38;2;51;122;173m终端日志仓库构建数据一丁七万\u{fe0f}\x1b[0m\r\n",
        "0008 \x1b[38;2;51;122;173m终端日志仓库构建数据一丁七丈\x1b[0m\u{301}\r\n",
        "0009 \x1b[38;2;51;122;173m终端日志仓库构建数据一丁七丈\x1b[0m\u{fe0e}\r\n",
        "0010 \x1b[38;2;51;122;173m\u{600}终端日志仓库构建数据一丁七万\x1b[0m\r\n",
    ] {
        input.extend_from_slice(text.as_bytes());
    }
    input.extend_from_slice(b"0011 \x1b[38;2;51;122;173m\xe4\xb8\x1b[0m\r\n\x1b[3b\x1b[6n");
    let now = Instant::now();
    for (rows, cols, tracked) in [
        (4, 96, false),
        (4, 96, true),
        (4, 12, true),
        (3, 2, false),
        (1, 1, false),
    ] {
        for cut in 0..=input.len() {
            let mut fast = batch_terminal(rows, cols, tracked, 64);
            let mut scalar = batch_terminal(rows, cols, tracked, 64);
            scalar.vt.parser.set_ascii_batching(false);
            for part in [&input[..cut], &input[cut..]] {
                let expected = ordinary_feed(&mut scalar, part, now);
                assert_eq!(
                    fast.feed_at(part, now).unwrap(),
                    expected.bytes,
                    "reply at {cut}"
                );
                assert_batch_state(&fast, &scalar);
            }
        }
    }
}

#[test]
fn han_batch_preserves_row_bytes_under_budget_and_fragmented_feeds() {
    let mut input = Vec::new();
    for i in 0..96 {
        input.extend(han_batch_line(
            i,
            ["一丁七万", "丈三上下", "不与丑专", "且世丘丙"][i % 4],
        ));
    }
    input.extend_from_slice(b"\x1b[2b\x1b[6n");
    let now = Instant::now();
    for (rows, cols, tracked, limit, local, process) in [
        (40, 120, false, 360, 8 * 1024 * 1024, 16 * 1024 * 1024),
        (9, 96, true, 64, 2048, 4096),
        (3, 12, true, 3, 512, 768),
    ] {
        for chunk in [1, 2, 3, 7, 31, 127, 511, 4096] {
            let make = || {
                let mut t = batch_terminal(rows, cols, tracked, limit);
                let budget = Arc::new(crate::retained_history::HistoryBudget::new(process));
                let other_owner = budget.reserve(process / 4).unwrap();
                t.history = RetainedHistory::with_process_budget(local, Arc::clone(&budget));
                (t, budget, other_owner)
            };
            let ((mut fast, fast_budget, _fast_other), (mut scalar, scalar_budget, _scalar_other)) =
                (make(), make());
            scalar.vt.parser.set_ascii_batching(false);
            for part in input.chunks(chunk) {
                let expected = ordinary_feed(&mut scalar, part, now);
                assert_eq!(fast.feed_at(part, now).unwrap(), expected.bytes);
            }
            assert_batch_state(&fast, &scalar);
            assert!(fast.history_retained_bytes() <= local);
            assert_eq!(
                fast_budget.usage().retained_bytes,
                fast.history_retained_bytes() + process / 4
            );
            assert_eq!(
                scalar_budget.usage().retained_bytes,
                scalar.history_retained_bytes() + process / 4
            );
            assert!(fast_budget.usage().peak_retained_bytes <= process);
            assert!(scalar_budget.usage().peak_retained_bytes <= process);
            for width in [1, 7, 96] {
                fast.resize(rows + 1, width).unwrap();
                scalar.resize(rows + 1, width).unwrap();
                assert_batch_state(&fast, &scalar);
            }
        }
    }
}

mod emoji_repaint;
mod frame_rows;
mod marked_letters;
mod plain_scroll;

#[test]
fn sgr_tail_replay_closes_prefix_before_a_leading_combining_mark() {
    const LINE: &str = "pref \x1b[1;36mready for new work\x1b[0m\r\n";
    let now = Instant::now();
    let setup = |observe| {
        let mut t = Terminal::new(3, 64).unwrap();
        t.enable_grapheme_clusters();
        t.set_history_row_limit(32);
        if observe {
            t.observe_command_blocks();
        }
        t.feed(b"\x1b[3;1H").unwrap();
        t
    };
    for observe in [false, true] {
        let mut witness = setup(observe);
        witness.feed(LINE.repeat(2).as_bytes()).unwrap();
        assert!(witness
            .graphemes
            .as_ref()
            .unwrap()
            .cache
            .replay
            .has_current_paint());
        witness.feed(LINE.as_bytes()).unwrap();
        assert!(witness.graphemes.as_ref().unwrap().active.is_none());
        for suffix in [
            "\u{301}Z",
            "\u{fe0f}\x1b[2b\x1b[6n",
            "\u{200d}👩\u{200d}💻\r\n",
        ] {
            let tail = format!("{LINE}{suffix}");
            for split in 0..=tail.len() {
                let (mut fast, mut scalar) = (setup(observe), setup(observe));
                scalar.vt.parser.set_ascii_batching(false);
                let (first, rest) = tail.as_bytes().split_at(split);
                for bytes in [LINE.repeat(2).as_bytes(), first, rest] {
                    let expected = ordinary_feed(&mut scalar, bytes, now);
                    assert_eq!(fast.feed_at(bytes, now).unwrap(), expected.bytes);
                    assert_batch_state(&fast, &scalar);
                }
                if suffix.starts_with('\u{301}') {
                    assert_eq!(fast.frame().unwrap().cluster_text(2, 4), None);
                }
            }
        }
    }
}

mod replay_rows;

mod rgb_lines;

#[test]
fn codex_state_is_bound_to_the_current_alternate_screen() {
    use crate::osc::CodexState;
    let mut t = Terminal::new(8, 24).unwrap();
    let idle = b"\x1b]7501;state=idle:app=codex\x07";
    t.feed(idle).unwrap();
    assert_eq!(t.codex_state(), None);
    t.feed(b"\x1b[?1049h\x1b]7501;state=working:app=co")
        .unwrap();
    assert_eq!(t.codex_state(), None);
    t.feed(b"dex\x1b\\").unwrap();
    assert_eq!(t.codex_state(), Some(CodexState::Working));
    t.feed(b"\x1b]7501;state=done:app=other\x07").unwrap();
    assert_eq!(t.codex_state(), Some(CodexState::Working));
    t.feed(idle).unwrap();
    assert_eq!(t.codex_state(), Some(CodexState::Idle));
    t.feed(b"\x1b[?1049l\x1b[?1049h").unwrap();
    assert_eq!(t.codex_state(), None);
    t.feed(idle).unwrap();
    t.feed(b"\x1bc").unwrap();
    assert_eq!(t.codex_state(), None);
}
