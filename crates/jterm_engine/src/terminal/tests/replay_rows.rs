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
        let line = format!("\x1b[1;32m{index:02} {}\x1b[m\r\n", "x".repeat(222));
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
