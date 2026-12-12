use super::*;

fn setup(rows: usize, cols: usize, tracked: bool, observe: bool) -> Terminal {
    let mut t = Terminal::new(rows, cols).unwrap();
    t.enable_grapheme_clusters();
    t.enable_underline_colors();
    t.enable_hyperlinks(|_, _| true);
    t.set_history_row_limit(17);
    if tracked {
        t.enable_primary_reflow();
        t.track_transcript_rows();
    }
    if observe {
        t.observe_command_blocks();
    }
    t.feed(format!("\x1b[{rows};1H\r\n").as_bytes()).unwrap();
    t
}

fn compare(fast: &mut Terminal, slow: &mut Terminal, bytes: &[u8], now: Instant) {
    let replies = ordinary_feed(slow, bytes, now);
    assert_eq!(fast.feed_at(bytes, now).unwrap(), replies.bytes);
    assert_batch_state(fast, slow);
    assert_eq!(fast.vt.screen.grid.row_ids(), slow.vt.screen.grid.row_ids());
    assert_eq!(
        fast.vt.screen.grid.identity_revision(),
        slow.vt.screen.grid.identity_revision()
    );
    assert_eq!(fast.transcript_cursor(), slow.transcript_cursor());
    assert_eq!(
        fast.frame().unwrap().retained_delivery_bytes(),
        slow.frame().unwrap().retained_delivery_bytes()
    );
    for (a, b) in fast.history.iter().zip(slow.history.iter()) {
        assert_eq!(a.is_wrapped, b.is_wrapped);
        assert_eq!(a.reflow_content_len(), b.reflow_content_len());
        assert_eq!(a.row_annotations(), b.row_annotations());
    }
    let (mut a, mut b) = (Vec::new(), Vec::new());
    fast.write_retained_text(&mut a).unwrap();
    slow.write_retained_text(&mut b).unwrap();
    assert_eq!(a, b);
}

#[test]
fn rgb_log_batch_closes_complete_rows_and_stops_at_partial_controls() {
    let now = Instant::now();
    let lines = concat!(
        "\x1b[38;2;18;76;255m  alpha 汉字  item=1\x1b[m\r\n",
        "\x1b[38;2;7;0;002m首 beta  9 文\x1b[0m\r\n",
        "\x1b[38;2;84;76;125mA仓B库C文D件E管F理G系H统\x1b[m\r\n"
    );
    let mut witness = setup(8, 80, true, true);
    witness.vt.parser.begin_feed();
    let fragment = format!("{lines}\x1b[38;2;4;44;40mnext 字\x1b[m\r");
    if crate::graphemes::CORE_HAN_HAS_FIXED_LAYOUT {
        assert_eq!(
            witness.dispatch_hosted_text(fragment.as_bytes(), 0, None),
            lines.len()
        );
    }
    let data =
        format!("{lines}\x1b[38;2;4;44;40mnext 字 \x1b[m\r\n\x1b[6n\x1b[2b#\u{fe0f}\u{20e3}\r\n");
    for tracked in [false, true] {
        for split in 0..=data.len() {
            let (mut fast, mut slow) = (setup(8, 80, tracked, true), setup(8, 80, tracked, true));
            slow.vt.parser.set_ascii_batching(false);
            let (first, rest) = data.as_bytes().split_at(split);
            compare(&mut fast, &mut slow, first, now);
            compare(&mut fast, &mut slow, rest, now);
        }
    }
}

#[test]
fn rgb_logs_preserve_eligibility_boundaries_and_scrollback() {
    let now = Instant::now();
    let mut data = Vec::new();
    for i in 0..138 {
        let main = match i % 31 {
            4 => "中文调色界面窗口命令列表".to_string(),
            7 => "a e\u{301} 👩\u{200d}💻".to_string(),
            10 => "\x1b[4;58;5;23munderline 界".to_string(),
            21 => "  中文尾巴    ".to_string(),
            _ => format!("{} file 模块{i:04}", "ab c".repeat(1 + i % 20)),
        };
        data.extend(format!("\x1b[38;2;{};21;77m{main}\x1b[m\r\n", i % 251).as_bytes());
    }
    for &(rows, cols) in &[(1, 8), (3, 18), (7, 42), (40, 120), (128, 160)] {
        for prefix in [
            "",
            "\x1b[?7l",
            "\x1b[4h",
            "\x1b[?1049h",
            "\x1b[?69h\x1b[2;7s",
            "\x1b[2;31r",
            "\x1b]8;;https://example.org/log\x07",
        ] {
            let (mut a, mut b) = (setup(rows, cols, true, true), setup(rows, cols, true, true));
            a.feed(prefix.as_bytes()).unwrap();
            b.feed(prefix.as_bytes()).unwrap();
            b.vt.parser.set_ascii_batching(false);
            for part in data.chunks(4096) {
                compare(&mut a, &mut b, part, now);
            }
        }
    }
}
