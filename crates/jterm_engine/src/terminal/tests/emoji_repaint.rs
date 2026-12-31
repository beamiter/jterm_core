use super::*;

#[test]
fn spaced_keycap_caches_the_wide_cluster_and_repeats_the_separator() {
    if !graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
        return;
    }
    for base in "#*0123456789".chars() {
        let mut t = Terminal::new(2, 20).unwrap();
        t.enable_grapheme_clusters();
        let cap = format!("{base}\u{fe0f}\u{20e3}");
        let row = format!("中文 {cap} ");
        t.feed(row.as_bytes()).unwrap();
        let cache = &t.graphemes.as_ref().unwrap().cache;
        let hit = cache.emoji[cache.emoji_bucket(base)][0].as_ref().unwrap();
        assert_eq!(hit.text.as_ref(), cap);
        assert_eq!(t.vt.screen.last_printed_char, Some(' '));
        assert_eq!(t.vt.screen.cursor_col, 8);
        // A warm hit followed by a combining mark must keep the space active.
        t.feed(format!("\r\n{row}\u{301}\x1b[2b").as_bytes())
            .unwrap();
        let frame = t.frame().unwrap();
        assert_eq!(frame.cluster_text(1, 5), Some(cap.as_str()));
        assert!(frame.rows()[1].cells[6].flags.wide_continuation());
        for col in 7..10 {
            assert_eq!(frame.cluster_text(1, col), Some(" \u{301}"));
        }
    }
}

#[test]
fn later_spaced_keycaps_reach_the_composed_glyph_cache() {
    if !graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
        return;
    }
    for base in "#*0123456789".chars() {
        let mut t = Terminal::new(3, 32).unwrap();
        t.enable_grapheme_clusters();
        let first = if base == '0' { '1' } else { '0' };
        let cap = format!("{base}\u{fe0f}\u{20e3}");
        let row = format!("中文 {first}\u{fe0f}\u{20e3} {cap} \u{301}\x1b[2b");
        t.feed(row.as_bytes()).unwrap();
        let cache = &t.graphemes.as_ref().unwrap().cache;
        let hit = cache.emoji[cache.emoji_bucket(base)][0].as_ref().unwrap();
        assert_eq!(hit.text.as_ref(), cap);
        let frame = t.frame().unwrap();
        assert_eq!(frame.cluster_text(0, 8), Some(cap.as_str()));
        assert!(frame.rows()[0].cells[9].flags.wide_continuation());
        for col in 10..13 {
            assert_eq!(frame.cluster_text(0, col), Some(" \u{301}"));
        }
    }
}

#[test]
fn spaced_keycaps_match_scalar_at_every_split_and_margin() {
    let text = concat!(
        "\x1b[?2026h中文 1\u{fe0f}\u{20e3} 👩🏽\u{200d}💻 e\u{301}\x1b[?2026l\r\n",
        "中文 1\u{fe0f}\u{20e3} \u{301}\x1b[2b\x1b[6n\r\n",
        "中文 1\u{fe0f}\u{20e3}\x1b[2b\x1b[6n\r\n",
        "中文 0\u{fe0f}\u{20e3} #\u{fe0f}\u{20e3} *\u{fe0f}\u{20e3} \u{301}\x1b[2b\x1b[6n\r\n",
        "中文 #\u{20e3} *\u{fe0f}\u{20e3}\u{301} \x1b[6n"
    );
    let now = Instant::now();
    for (cols, mode) in [
        (6, ""),
        (7, ""),
        (8, ""),
        (9, ""),
        (32, ""),
        (7, "\x1b[?7l"),
        (16, "\x1b[4h"),
        (16, "\x1b[?69h\x1b[2;12s"),
        (32, "\x1b[?2027l"),
        (32, "\x1b[4;58;5;12m"),
    ] {
        for split in 0..=text.len() {
            let setup = || {
                let mut t = batch_terminal(3, cols, true, 8);
                t.feed(mode.as_bytes()).unwrap();
                t.begin_update(true);
                t
            };
            let (mut fast, mut slow) = (setup(), setup());
            slow.vt.parser.set_ascii_batching(false);
            let (head, tail) = text.as_bytes().split_at(split);
            for part in [head, tail] {
                let reply = ordinary_feed(&mut slow, part, now);
                assert_eq!(
                    fast.feed_at(part, now).unwrap(),
                    reply.bytes,
                    "{cols} {mode:?} {split}"
                );
                assert_eq!(fast.publication_held_at(now), slow.publication_held_at(now));
                assert_eq!(
                    fast.take_completed_sync_frame(),
                    slow.take_completed_sync_frame()
                );
                check_annotation_charges(&fast, &slow);
            }
        }
    }
}

#[test]
fn cached_emoji_displacement_matches_scalar_across_every_split() {
    const A: &str = "👩\u{200d}💻";
    const B: &str = "♥\u{fe0f}";
    let old = [A, B, A, B].join(" ");
    let replaced = [B, A, B, A].join(" ");
    let now = Instant::now();
    for shift in [0, 1, 2] {
        let setup = || {
            let mut t = Terminal::new(2, 36).unwrap();
            t.enable_grapheme_clusters();
            t.enable_primary_reflow();
            t.enable_underline_colors();
            t.set_history_row_limit(10);
            let seed = format!("{}{old}\x1b[0m\x1b[H", " ".repeat(shift));
            t.feed(seed.as_bytes()).unwrap();
            t
        };
        let mut witness = setup();
        let input = format!("{replaced} 界");
        assert_eq!(
            witness.try_print_complete_emoji(&input, '♥', true, false),
            Some((replaced.as_str(), true)),
            "shift {shift}"
        );
        assert_eq!(witness.vt.screen.cursor_col, 12);
        assert_eq!(witness.vt.screen.grid[0][12], TerminalCell::default());
        for hold in [false, true] {
            let stream =
                format!("\x1b[1;32m{input}\u{301}\x1b[2b\x1b[6n\r\n{old} ♥\u{fe0f}\r\nnext\r\n");
            for split in 0..=stream.len() {
                let (mut fast, mut slow) = (setup(), setup());
                let held = hold.then(|| (fast.frame().unwrap(), slow.frame().unwrap()));
                slow.vt.parser.set_ascii_batching(false);
                let (head, tail) = stream.as_bytes().split_at(split);
                for bytes in [head, tail] {
                    let reply = ordinary_feed(&mut slow, bytes, now);
                    assert_eq!(fast.feed_at(bytes, now).unwrap(), reply.bytes);
                    let f = fast.frame().unwrap();
                    let s = slow.frame().unwrap();
                    assert_eq!(f, s, "shift {shift}, split {split}");
                    assert_eq!(
                        f.retained_delivery_bytes(),
                        s.retained_delivery_bytes(),
                        "shift {shift}, split {split}"
                    );
                    assert_batch_state(&fast, &slow);
                }
                if let Some((a, b)) = held {
                    assert_eq!(a, b);
                    assert_eq!(a.cluster_text(0, shift), Some(A));
                }
            }
        }
    }
}

fn check_annotation_charges(fast: &Terminal, slow: &Terminal) {
    assert_batch_state(fast, slow);
    assert_eq!(
        fast.frame().unwrap().retained_delivery_bytes(),
        slow.frame().unwrap().retained_delivery_bytes()
    );
    for row in 0..fast.vt.screen.grid.rows() {
        let (a, b) = (
            fast.vt.screen.grid.row_annotations(row),
            slow.vt.screen.grid.row_annotations(row),
        );
        assert_eq!(a, b, "row {row}");
        assert_eq!(
            a.map(|v| v.retained_bytes()),
            b.map(|v| v.retained_bytes()),
            "charge at row {row}"
        );
    }
}

#[test]
fn repaint_preserves_cluster_capacity_on_resize_and_alternating_indents() {
    const SYMBOLS: [&str; 8] = [
        "👩\u{200d}💻",
        "♥\u{fe0f}",
        "👩\u{200d}🔬",
        "🏳\u{fe0f}\u{200d}🌈",
        "👍🏽",
        "🇨🇭",
        "🇨🇳",
        "✌🏽",
    ];
    let now = Instant::now();
    for n in [2usize, 3, 4, 5, 7, 8, 9, 12, 15, 16, 17] {
        for hold in [false, true] {
            let cols = n * 3 + 7;
            let setup = || {
                let mut t = Terminal::new(3, cols).unwrap();
                t.enable_grapheme_clusters();
                t.enable_underline_colors();
                t.enable_hyperlinks(|_, _| true);
                t.set_history_row_limit(8);
                t.observe_command_blocks();
                if n % 2 == 0 {
                    t.enable_primary_reflow();
                }
                t
            };
            let (mut fast, mut slow) = (setup(), setup());
            slow.vt.parser.set_ascii_batching(false);
            for round in 0..18 {
                let held = hold.then(|| (fast.frame().unwrap(), slow.frame().unwrap()));
                let indent = [0, 1, 2, 1, 0, 2][round % 6];
                let count = if round % 7 == 1 { n + 1 } else { n };
                let symbols = (0..count)
                    .map(|i| SYMBOLS[(round + i * 5) % SYMBOLS.len()])
                    .collect::<Vec<_>>()
                    .join(" ");
                let pen = match round % 10 {
                    4 => "\x1b[4;58;5;106m",
                    8 => "\x1b[2;38;2;73;90;13m",
                    _ => "\x1b[1;32m",
                };
                let input = format!(
                    "\x1b[H{}{pen}{symbols} \u{301}x\x1b[m\x1b[K\x1b[6n",
                    " ".repeat(indent)
                );
                let reply = ordinary_feed(&mut slow, input.as_bytes(), now);
                assert_eq!(fast.feed_at(input.as_bytes(), now).unwrap(), reply.bytes);
                check_annotation_charges(&fast, &slow);
                if let Some((left, right)) = held {
                    assert_eq!(left, right);
                }
            }
            for t in [&mut fast, &mut slow] {
                t.resize(4, cols - 1).unwrap();
            }
            check_annotation_charges(&fast, &slow);
            let tail = b"\x1b[4;1H\r\nagain\r\nmore\r\n";
            let reply = ordinary_feed(&mut slow, tail, now);
            assert_eq!(fast.feed_at(tail, now).unwrap(), reply.bytes);
            check_annotation_charges(&fast, &slow);
        }
    }
}

#[test]
fn idle_text_acceleration_stops_at_the_next_observed_command() {
    let now = Instant::now();
    let start = "\x1b]133;A\x07$ \x1b]133;B\x07run\r\n\x1b]133;C;id=u;cmdline_url=run\x07";
    let end = "\x1b]133;D;0;id=u\x07";
    let title = "\x1b]8;;https://example.org/path\x07";
    let plain = "\x1b[1;32m日志状态 明细 abc αβγ 🙂\x1b[m\r\n";
    let warmup = format!("{}{title}warm\x1b]8;;\x07\r\n", plain.repeat(9));
    let stream=format!("{start}{plain}{title}link\x1b]8;;\x07\r\n{end}{plain}{start}中文 1\u{fe0f}\u{20e3} 👩\u{200d}💻 ♥\u{fe0f} 🌈\r\n{end}界\x1b[6n");
    let setup = || {
        let mut t = Terminal::new(3, 64).unwrap();
        t.enable_grapheme_clusters();
        t.enable_underline_colors();
        t.enable_hyperlinks(|_, _| true);
        t.enable_primary_reflow();
        t.set_history_row_limit(12);
        t.observe_command_blocks();
        t.feed(warmup.as_bytes()).unwrap();
        t
    };
    for split in 0..=stream.len() {
        let (mut fast, mut slow) = (setup(), setup());
        slow.vt.parser.set_ascii_batching(false);
        let (head, tail) = stream.as_bytes().split_at(split);
        for bytes in [head, tail] {
            let replies = ordinary_feed(&mut slow, bytes, now);
            assert_eq!(fast.feed_at(bytes, now).unwrap(), replies.bytes);
            check_annotation_charges(&fast, &slow);
        }
        let records = fast.completed_command_blocks().unwrap();
        let oracle = slow.completed_command_blocks().unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records.len(), oracle.len());
        assert_eq!(
            records[0].output.as_deref(),
            Ok("日志状态 明细 abc αβγ 🙂\nlink\n")
        );
        for (a, b) in records.iter().zip(oracle) {
            assert_eq!(a.output, b.output);
            assert_eq!(a.output_source, b.output_source);
            assert_eq!(a.output_annotations, b.output_annotations);
        }
    }
}
