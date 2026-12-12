use super::text_replay::{UTF8_REPLAY_BUDGET, UTF8_REPLAY_SLOTS};
use super::*;

fn replay_terminal(cols: usize) -> Terminal {
    let mut t = Terminal::new_host_viewport(6, cols).unwrap();
    t.enable_grapheme_clusters();
    t.enable_primary_reflow();
    t.enable_underline_colors();
    t.enable_hyperlinks(|_, _| true);
    t.observe_command_blocks();
    t.track_transcript_rows();
    t.set_history_row_limit(24);
    t.feed(b"\x1b[6;1H").unwrap();
    t
}

#[test]
fn replay_records_and_large_paints_stay_within_the_per_terminal_budget() {
    let mut t = replay_terminal(260);
    for index in 0..16 {
        // A changing literal, so these are independent entries even when
        // fixed-width decimal fields can be replayed.
        let tag = char::from(b'A' + index as u8);
        let line = format!("\x1b[1;32m{tag}: {}\x1b[m\r\n", "x".repeat(222));
        t.feed(line.repeat(2).as_bytes()).unwrap();
        let cache = &t.graphemes.as_ref().unwrap().cache;
        let (count, paints, bytes) = cache.replay.usage();
        assert!(count <= UTF8_REPLAY_SLOTS);
        assert!(bytes <= UTF8_REPLAY_BUDGET);
        if index >= UTF8_REPLAY_SLOTS {
            assert_eq!(count, UTF8_REPLAY_SLOTS);
            assert!(paints >= 2 && paints < count);
        }
    }
}

fn assert_feed_matches(fast: &mut Terminal, control: &mut Terminal, bytes: &[u8], now: Instant) {
    let reply = ordinary_feed(control, bytes, now);
    assert_eq!(fast.feed_at(bytes, now).unwrap(), reply.bytes);
    assert_batch_state(fast, control);
    let (a, b) = (&fast.vt.screen.grid, &control.vt.screen.grid);
    assert_eq!(a.identity_revision(), b.identity_revision());
    assert_eq!(a.row_ids(), b.row_ids());
    for row in 0..a.rows() {
        assert_eq!(a.wrap_margin(row), b.wrap_margin(row));
        assert_eq!(
            a.synthetic_copy_suffix_start(row),
            b.synthetic_copy_suffix_start(row)
        );
    }
    assert_eq!(
        fast.frame().unwrap().retained_delivery_bytes(),
        control.frame().unwrap().retained_delivery_bytes()
    );
    assert_eq!(
        fast.vt.screen.current_hyperlink,
        control.vt.screen.current_hyperlink
    );
    assert_eq!(
        fast.underline_pen.as_ref().map(|pen| pen.current),
        control.underline_pen.as_ref().map(|pen| pen.current)
    );
    for (a, b) in fast.history.iter().zip(control.history.iter()) {
        assert_eq!(a.is_wrapped, b.is_wrapped);
        assert_eq!(a.reflow_content_len(), b.reflow_content_len());
        assert_eq!(a.row_annotations(), b.row_annotations());
        assert_eq!(a.underline_color_runs(), b.underline_color_runs());
    }
    let (mut out, mut expected) = (Vec::new(), Vec::new());
    fast.write_retained_text(&mut out).unwrap();
    control.write_retained_text(&mut expected).unwrap();
    assert_eq!(out, expected);
}

#[test]
fn alternating_replay_lines_preserve_pen_prefix_and_extensions_at_every_split() {
    let now = Instant::now();
    let body = concat!(
        "\x1b[1;35mαβγ Καλημέρα κόσμε!\x1b[m\r\n",
        "\x1b[38;2;22;42;88mcompiled successfully at 09:45\x1b[0m\r\n",
        "\x1b[32mcafé mixed\x1b[m\r\n",
        "\x1b[38;2;31;192;57mcafé mixed\x1b[m\r\n",
        "\x1b[38;2;22;42;88m状态 解析中 👨\u{200d}🔬 cafe\u{301} complete\x1b[m\r\n",
    );
    let setup = || {
        let mut t = replay_terminal(72);
        t.feed(body.repeat(3).as_bytes()).unwrap();
        t
    };
    let warm = setup();
    let cache = &warm.graphemes.as_ref().unwrap().cache;
    let (_, populated, _) = cache.replay.usage();
    assert!(
        populated >= 4,
        "expected four independent complete paint candidates"
    );
    let next = format!("{body}\u{301}Z\x1b[6n\x1b[2b\r\n");
    for split in 0..=next.len() {
        let (mut fast, mut control) = (setup(), setup());
        control.vt.parser.set_ascii_batching(false);
        let (first, tail) = next.as_bytes().split_at(split);
        assert_feed_matches(&mut fast, &mut control, first, now);
        assert_feed_matches(&mut fast, &mut control, tail, now);
    }
}

#[test]
fn replay_does_not_replace_colored_suffixes_or_cross_state_boundaries() {
    let now = Instant::now();
    let body = "\x1b[38;2;12;31;80mcafé 中文 \x1b[1;34m👩\u{200d}🔬 result\x1b[m\r\n";
    let (mut fast, mut control) = (replay_terminal(80), replay_terminal(80));
    control.vt.parser.set_ascii_batching(false);
    for round in 0..22 {
        let pre = match round % 11 {
            1 => "\x1b[41;33m\x1b[2K\x1b[m",
            2 => "\x1b[6;65H\x1b[43mTAIL\x1b[m\x1b[6;1H",
            3 => "\x1b[6;7H界e\u{301}👨\u{200d}🚀\x1b[6;1H",
            4 => "\x1b[58;5;62m\x1b[4m",
            5 => "\x1b]8;;https://example.org/path\x07",
            6 => "\x1b]8;;\x07\x1b[?7l",
            7 => "\x1b[?7h\x1b[2;5r\x1b[5;1H",
            8 => "\x1b[r\x1b[6;1H\x1b[1;33m",
            9 => "\x1b[?1049h\x1b[6;1Halt\r\n\x1b[?1049l",
            _ => "",
        };
        let data = format!("{pre}{round:04} {body}0123 {body}9999 {body}longer {body}0132 {body}");
        for bytes in data.as_bytes().chunks(127) {
            assert_feed_matches(&mut fast, &mut control, bytes, now);
        }
        if round == 10 {
            fast.resize(6, 71).unwrap();
            control.resize(6, 71).unwrap();
        }
    }
}

fn check_number_archive(a: &Terminal, b: &Terminal) {
    use crate::grid::ScrollbackContent;
    assert_eq!(a.history.len(), b.history.len());
    for (a, b) in a.history.iter().zip(b.history.iter()) {
        match (a.content(), b.content()) {
            (ScrollbackContent::Encoded(fast), ScrollbackContent::Encoded(reference)) => {
                assert_eq!(fast, reference)
            }
            (ScrollbackContent::Plain(fast, p), ScrollbackContent::Plain(reference, q)) => {
                assert_eq!((fast, p), (reference, q))
            }
            _ => panic!("different archive formats"),
        }
    }
}

#[test]
fn replay_trailing_numbers_patch_visible_and_archived_cells() {
    let now = Instant::now();
    for body in [
        "completed out of range counter",
        "processed 👩\u{200d}🔬 café rows",
        "αβγ Ελληνικά 中文 队列",
        "AAAAA                    ",
    ] {
        let line = |field: &str| format!("\x1b[38;2;22;42;88m{body} stage {field}\x1b[m\r\n");
        let mut t = replay_terminal(90);
        // Separate feeds rule out the same-feed similar-row optimization.
        t.feed(line("00001").as_bytes()).unwrap();
        t.feed(line("00002").as_bytes()).unwrap();
        assert!(
            t.graphemes
                .as_ref()
                .unwrap()
                .cache
                .replay
                .has_current_paint(),
            "{body:?}"
        );
        let next = line("11119");
        t.vt.parser.begin_feed();
        let mut start = 0;
        if !body.as_bytes()[0].is_ascii() {
            start = t.dispatch_hosted_text(next.as_bytes(), 0, None);
            assert_eq!(start, b"\x1b[38;2;22;42;88m".len());
        }
        assert_eq!(
            t.dispatch_hosted_text(&next.as_bytes()[start..], start, None),
            next.len() - start
        );
        assert_eq!(t.vt.screen.last_printed_char, Some('9'));
        let (mut a, mut b) = (replay_terminal(90), replay_terminal(90));
        b.vt.parser.set_ascii_batching(false);
        for i in 0..31 {
            let data = line(&format!("{i:05}"));
            assert_feed_matches(&mut a, &mut b, data.as_bytes(), now);
            check_number_archive(&a, &b);
        }
        for digits in [
            "00000", "11111", "10101", "12345", "99999", "10000", "00000", "00000",
        ] {
            let data = line(digits).repeat(7);
            assert_feed_matches(&mut a, &mut b, data.as_bytes(), now);
            check_number_archive(&a, &b);
        }
    }
}

#[test]
fn replay_number_edits_recheck_lengths_boundaries_styles_and_input_splits() {
    let now = Instant::now();
    let line = |n: &str| format!("\x1b[1;36mprogress café 窗口={n}\x1b[0m\r\n");
    let warm = line("01234") + &line("56789");
    let stream = line("33210")
        + &line("55")
        + &line("012345")
        + &line("9273a")
        + &line("11111\u{fe0f}\u{20e3}")
        + "\x1b[3;4H\x1b[31mprogress café 窗口=12345\x1b[m\r\n\x1b[6n";
    for split in 0..=stream.len() {
        let (mut a, mut b) = (replay_terminal(72), replay_terminal(72));
        b.vt.parser.set_ascii_batching(false);
        let (head, tail) = stream.as_bytes().split_at(split);
        for part in [warm.as_bytes(), head, tail] {
            assert_feed_matches(&mut a, &mut b, part, now);
            check_number_archive(&a, &b);
        }
    }
}

#[test]
fn replay_fixed_width_numbers_share_one_slot_and_preserve_the_text_after_it() {
    let now = Instant::now();
    for (head, tail) in [
        ("Build ", ", artifact 包含文件 👨\u{200d}🔬 ready"),
        ("", " tags and units, Ελληνικά"),
        ("id=", ": a file, 👩\u{200d}💻"),
        ("     ", " 00000 00000 00000"),
        ("ver/", "--done"),
    ] {
        let (mut fast, mut slow) = (replay_terminal(72), replay_terminal(72));
        slow.vt.parser.set_ascii_batching(false);
        for n in 0..65 {
            let line = format!("\x1b[1;36m{head}{n:04}{tail}\x1b[m\r\n");
            assert_feed_matches(&mut fast, &mut slow, line.as_bytes(), now);
            check_number_archive(&fast, &slow);
        }
        let cache = &fast.graphemes.as_ref().unwrap().cache.replay;
        assert_eq!(cache.usage().0, 1, "{head} {tail}");
        assert!(cache.has_current_paint());
    }
}

fn mixed_replay_packet(number: usize) -> String {
    format!("\x1b[1;36mBuild {number:03}, file index 001\x1b[m\r\n\x1b[38;2;48;72;93mαβγ 状态 👩\u{200d}💻 item {number:03}\x1b[0m\r\n")
}

#[test]
fn replay_groups_consecutive_hits_and_leaves_partial_color_controls_unread() {
    let mut witness = replay_terminal(90);
    for i in 0..3 {
        witness.feed(mixed_replay_packet(i).as_bytes()).unwrap();
    }
    let packet = mixed_replay_packet(3) + &mixed_replay_packet(4);
    let partial = packet.clone() + "\x1b[38;2;48;72;";
    witness.vt.parser.begin_feed();
    assert_eq!(
        witness.dispatch_hosted_text(partial.as_bytes(), 0, None),
        packet.len()
    );
    assert_eq!(witness.vt.screen.last_printed_char, Some('4'));
    assert_eq!(witness.vt.screen.current_fg, Color::Default);
    assert_eq!(witness.frame().unwrap().cursor().col, 0);

    let now = Instant::now();
    let (mut fast, mut scalar) = (replay_terminal(90), replay_terminal(90));
    scalar.vt.parser.set_ascii_batching(false);
    for n in 0..4 {
        assert_feed_matches(
            &mut fast,
            &mut scalar,
            mixed_replay_packet(n).as_bytes(),
            now,
        );
    }
    let mut old_frames = Vec::new();
    for step in [4usize, 55, 106, 157] {
        old_frames.push((fast.frame().unwrap(), scalar.frame().unwrap()));
        let input = (step..step + 51)
            .map(mixed_replay_packet)
            .collect::<String>();
        assert_feed_matches(&mut fast, &mut scalar, input.as_bytes(), now);
        check_number_archive(&fast, &scalar);
    }
    for (a, b) in old_frames {
        assert_eq!(a, b);
    }
}

#[test]
fn replay_hits_recheck_command_lifecycle_links_and_sgr_parameters() {
    let now = Instant::now();
    let (mut fast, mut scalar) = (replay_terminal(90), replay_terminal(90));
    scalar.vt.parser.set_ascii_batching(false);
    for n in 0..3 {
        assert_feed_matches(
            &mut fast,
            &mut scalar,
            mixed_replay_packet(n).as_bytes(),
            now,
        );
    }
    let packet = mixed_replay_packet(100) + &mixed_replay_packet(101);
    for insert in [
        "\x1b[38;2;48;256;93mαβγ 状态 👩\u{200d}💻 item 003\x1b[0m\r\n",
        "\x1b]8;;https://example.org/log\x07",
        "\x1b]8;;\x07\x1b[58;5;50m\x1b[4m",
        "\x1b[1;31mBuild 006, file index 001\x1b[m\r\n",
        "\x1b[1;36mBuild 007, file index 999\x1b[m\r\n",
        "\x1b[2;5r\x1b[5;1H",
        "\x1b[r\x1b[6;1H\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=live;cmdline_url=log\x07",
    ] {
        let input = format!("{packet}{insert}{packet}\x1b[6n");
        assert_feed_matches(&mut fast, &mut scalar, input.as_bytes(), now);
        check_number_archive(&fast, &scalar);
    }
    assert_feed_matches(&mut fast, &mut scalar, b"\x1b]133;D;0;id=live\x07", now);
    let first = &fast.completed_command_blocks().unwrap()[0];
    let second = &scalar.completed_command_blocks().unwrap()[0];
    assert_eq!(first.output, second.output);
    assert_eq!(first.output_source, second.output_source);
    assert_eq!(first.output_annotations, second.output_annotations);
}

fn numbered_line(i: usize, style: &str, reset: &str) -> String {
    format!("{i:04} \x1b[{style}m进度 Café e\u{301} 👩\u{200d}🔬 ready{reset}\r\n")
}

#[test]
fn replay_accepts_both_complete_and_split_numbered_sgr_lines() {
    let now = Instant::now();
    let line = |i| numbered_line(i, "1;36", "\x1b[m");
    // Keep the samples in separate feeds. A single packet containing a
    // sequence of similar lines can be handled before replay learns them.
    let warm = [line(0), line(1), line(2)];
    let mut witness = replay_terminal(76);
    for sample in &warm {
        witness.feed(sample.as_bytes()).unwrap();
    }
    let input = line(3) + "test  \r\n" + &line(4) + "123\r\n";
    witness.vt.parser.begin_feed();
    assert_eq!(
        witness.dispatch_hosted_text(input.as_bytes(), 0, None),
        input.len()
    );
    assert_eq!(witness.vt.screen.last_printed_char, Some('3'));
    let stream = input
        + &line(5)
        + "\x1b[3b\x1b[6n\r\nabc! \x1b[1;36m进度 Café e\u{301} 👩\u{200d}🔬 ready\x1b[m\r\n";
    for split in 0..=stream.len() {
        let (mut fast, mut scalar) = (replay_terminal(76), replay_terminal(76));
        scalar.vt.parser.set_ascii_batching(false);
        let (head, tail) = stream.as_bytes().split_at(split);
        for bytes in warm.iter().map(String::as_bytes).chain([head, tail]) {
            assert_feed_matches(&mut fast, &mut scalar, bytes, now);
            check_number_archive(&fast, &scalar);
        }
    }
}

#[test]
fn replay_distinguishes_preexisting_blanks_from_colored_scroll_padding() {
    let now = Instant::now();
    for style in ["1;36", "35;42", "7;38;2;17;33;22;48;5;8", "4;41", "1;3"] {
        let line = |i| numbered_line(i, style, "");
        let (mut fast, mut scalar) = (replay_terminal(81), replay_terminal(81));
        scalar.vt.parser.set_ascii_batching(false);
        // Seed the cache on rows with the inherited rendition and erase color.
        let warm = (1..=54).map(line).collect::<String>();
        let more = (66..=111).map(line).collect::<String>();
        let mut witness = replay_terminal(81);
        witness.feed(warm.as_bytes()).unwrap();
        let pair = line(55) + &line(56);
        witness.vt.parser.begin_feed();
        assert_eq!(
            witness.dispatch_hosted_text(pair.as_bytes(), 0, None),
            pair.len(),
            "{style}"
        );
        // Move the same pen onto a default row, then onto a row with a
        // different erased suffix. Each exact prefix has a distinct archive.
        let changed = format!(
            "\x1b[m\x1b[2K\x1b[{style}m{}\x1b[34;47m\x1b[2K\x1b[m\x1b[{style}m{}",
            line(60),
            line(61)
        );
        for input in [&warm, &changed, &more] {
            assert_feed_matches(&mut fast, &mut scalar, input.as_bytes(), now);
            check_number_archive(&fast, &scalar);
        }
        for cols in [28, 92, 53] {
            fast.resize(8, cols).unwrap();
            scalar.resize(8, cols).unwrap();
            assert_feed_matches(&mut fast, &mut scalar, b"\x1b[6n", now);
        }
    }
}

#[test]
fn replay_interleaves_full_width_and_trailing_spaces_with_styled_rows() {
    let now = Instant::now();
    for &(rows, cols) in &[(3, 43), (5, 64), (24, 128), (40, 129), (43, 260)] {
        for mode in 0..3 {
            let make = || {
                let mut t = Terminal::new_host_viewport(rows, cols).unwrap();
                t.enable_grapheme_clusters();
                t.enable_underline_colors();
                t.track_transcript_rows();
                t.set_history_row_limit(53);
                if mode == 1 {
                    t.enable_primary_reflow();
                }
                if mode == 2 {
                    t.enable_physical_resize_history_backfill();
                }
                t.feed(format!("\x1b[{rows};1H").as_bytes()).unwrap();
                t
            };
            let (mut fast, mut scalar) = (make(), make());
            scalar.vt.parser.set_ascii_batching(false);
            let line = |i| numbered_line(i, "32", "\x1b[0m");
            let held = (fast.frame().unwrap(), scalar.frame().unwrap());
            let mut batch = String::new();
            for i in 0..92 {
                batch += &line(i);
                batch += &format!("{} \r\n", "x".repeat(cols - 1));
                batch += &format!("var {i:02}{}\r\n", " ".repeat(i % 25));
                if i == 3 || i == 72 || i == 91 {
                    assert_feed_matches(&mut fast, &mut scalar, batch.as_bytes(), now);
                    check_number_archive(&fast, &scalar);
                    batch.clear();
                }
            }
            assert_eq!(held.0, held.1);
            let end = line(100) + &"q".repeat(cols + 1) + "\r\n" + &line(101) + "\x1b[6n";
            assert_feed_matches(&mut fast, &mut scalar, end.as_bytes(), now);
        }
    }
}

// Generate mixed packets deterministically so an extended run can be repeated
// without an external corpus. Include sparse edits of recently replayed lines
// while a reader may still own a previous frame.
#[test]
fn replay_mixed_sequences_match_scalar() {
    let now = Instant::now();
    let samples = std::env::var("JTERM_REPLAY_CASES")
        .map(|value| value.parse::<u64>().expect("positive replay case count"))
        .unwrap_or(32);
    assert!(samples > 0);
    let mut checked = 0;
    for seed in 1..=samples {
        eprintln!("replay seed {seed}");
        let mut bits = seed;
        // Xorshift64 with a nonzero per-case seed.
        let mut next = |cap: usize| -> usize {
            bits ^= bits << 13;
            bits ^= bits >> 7;
            bits ^= bits << 17;
            (bits % (cap as u64)) as usize
        };
        let rows = 2 + next(38);
        let cols = [
            17, 32, 46, 61, 64, 68, 78, 93, 96, 106, 120, 128, 129, 197, 253, 400,
        ][next(16)];
        let limit = [1, 3, 19, 33, 51][next(5)];
        let mode = next(4);
        let make = || {
            let mut t = Terminal::new_host_viewport(rows, cols).unwrap();
            t.enable_grapheme_clusters();
            t.enable_underline_colors();
            t.enable_hyperlinks(|_, _| true);
            t.track_transcript_rows();
            if mode == 1 {
                t.enable_primary_reflow();
            } else if mode == 2 {
                t.enable_physical_resize_history_backfill();
            } else if mode == 3 {
                t.enable_history_preserving_resize();
            }
            if seed % 3 == 0 {
                t.observe_command_blocks();
            }
            t.set_history_row_limit(limit);
            t.feed(format!("\x1b[{rows};1H").as_bytes()).unwrap();
            t
        };
        let (mut a, mut b) = (make(), make());
        b.vt.parser.set_ascii_batching(false);
        let styles = [
            "1;36",
            "32",
            "7;41",
            "1;33;44",
            "38;2;32;55;76",
            "38;5;184",
            "4;58;5;3",
            "4;7;2;31",
            "1;3;37",
            "22;31",
            "0",
            "35;5;7",
        ];
        let data = [
            "test done",
            "编译测试 李👨\u{200d}🔬 张 e\u{301}",
            "café touché",
            "directory\\target/  ",
            " 000 000 00",
            "e\u{301}x α\u{300} ⏱\u{FE0F}",
            "👩\u{200d}💻 👩\u{200d}💻 👩\u{200d}💻",
            "OK➡️⚡️",
            "00 00\x1b[33m------\x1b[0m z",
            "test\x1b[2Ccursor!",
            "👨\u{200d}🔬",
        ];
        let extras = [
            "\x1b[m",
            "\x1b[0m",
            "",
            "\x1b[39m",
            "\x1b[3;31m",
            "\x1b[0m\x1b[0m",
        ];

        let mut held = None;
        for _ in 0..10 {
            let style = styles[next(styles.len())];
            let text = data[next(data.len())];
            let end = extras[next(extras.len())];
            let digits = 1 + next(16);
            let kind = next(4);
            let mut batch = Vec::new();
            for i in 0..(6 + next(32)) {
                let n = next(1usize << 29);
                let number = format!("{n:016}");
                let id = &number[16 - digits..];
                let row = match kind {
                    0 => format!("{id} \x1b[{style}m{text}{end}\r\n"),
                    1 => format!("\x1b[{style}mBuild {id}, artifact={text}{end}\r\n"),
                    2 => format!("\x1b[{style}m{text} value: {id}{end}\r\n"),
                    _ => format!("\x1b[{style}m{text}{end}\r\n"),
                };
                batch.extend_from_slice(row.as_bytes());
                if i > 3 && next(4) == 0 {
                    let plain =
                        format!("{}{}\r\n", "y".repeat(1 + next(cols)), " ".repeat(next(4)));
                    batch.extend_from_slice(plain.as_bytes());
                }
            }
            let post = [
                "\x1b[m\x1b[6n",
                "\x1b[3b\x1b[6n",
                "\x1b[2A\x1b[3G\x1b[4X\x1b[2B\r",
                "\x1b[2K\x1b[38;2;1;2;3m",
                "\x1b[2A\x1b[5Gx\u{301}\x1b[2B\r",
                "\x1b[2A\x1b[6G\x1b[2P\x1b[2B\r",
                "\x1b[2A\x1b[2G\x1b[2@\x1b[2B\r",
                "\x1b[0m\x1b[34;47m\x1b[2K\x1b[m",
                "\x1b[3D\x1b[0K",
                "\x1b[2A\x1b[3G\x1b[m\x1b[2B\r\n",
            ];
            batch.extend_from_slice(post[next(post.len())].as_bytes());
            let mut rest = &batch[..];
            if next(2) == 0 {
                held = Some((a.frame().unwrap(), b.frame().unwrap()));
            }
            while !rest.is_empty() {
                let chunk = if next(2) == 1 {
                    rest.len()
                } else {
                    1 + next(130).min(rest.len() - 1)
                };
                let bytes = &rest[..chunk];
                rest = &rest[chunk..];
                assert_feed_matches(&mut a, &mut b, bytes, now);
                check_number_archive(&a, &b);
                if let Some((old, expected)) = &held {
                    assert_eq!(old, expected);
                }
                checked += 1;
            }
        }
    }
    eprintln!("checked {checked} input packets in {samples} sequences");
}
