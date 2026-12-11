use jterm_engine::terminal::Terminal;

// Exact per-cell DECRQCRA and CPR results from XTerm 372 in a private 8x5 PTY.
// See docs/benchmarks/horizontal-index-20261211/xterm-372.json.
#[test]
fn horizontal_index_matches_native_margin_and_deferred_wrap_behavior() {
    type Case = (
        &'static str,
        &'static [u8],
        &'static [u8],
        [&'static str; 5],
        &'static [u8],
        [&'static str; 5],
        &'static [u8],
    );
    let cases: &[Case] = &[
        ("6interior", b"\x1bc\x1b[1;1HAAAAAAAA\x1b[2;1HBBBBBBBB\x1b[3;1HCCCCCCCC\x1b[4;1HDDDDDDDD\x1b[5;1HEEEEEEEE\x1b[3;4H", b"\x1b6", ["AAAAAAAA", "BBBBBBBB", "CCCCCCCC", "DDDDDDDD", "EEEEEEEE"], b"\x1b[3;3R", ["AAAAAAAA", "BBBBBBBB", "CCQCCCCC", "DDDDDDDD", "EEEEEEEE"], b"\x1b[3;4R"),
        ("6edge", b"\x1bc\x1b[1;1HAAAAAAAA\x1b[2;1HBBBBBBBB\x1b[3;1HCCCCCCCC\x1b[4;1HDDDDDDDD\x1b[5;1HEEEEEEEE\x1b[3;1H", b"\x1b6", [" AAAAAAA", " BBBBBBB", " CCCCCCC", " DDDDDDD", " EEEEEEE"], b"\x1b[3;1R", [" AAAAAAA", " BBBBBBB", "QCCCCCCC", " DDDDDDD", " EEEEEEE"], b"\x1b[3;2R"),
        ("6rectangle", b"\x1bc\x1b[1;1HAAAAAAAA\x1b[2;1HBBBBBBBB\x1b[3;1HCCCCCCCC\x1b[4;1HDDDDDDDD\x1b[5;1HEEEEEEEE\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[3;3H", b"\x1b6", ["AAAAAAAA", "BB BBBBB", "CC CCCCC", "DD DDDDD", "EEEEEEEE"], b"\x1b[3;3R", ["AAAAAAAA", "BB BBBBB", "CCQCCCCC", "DD DDDDD", "EEEEEEEE"], b"\x1b[3;4R"),
        ("6outside-row", b"\x1bc\x1b[1;1HAAAAAAAA\x1b[2;1HBBBBBBBB\x1b[3;1HCCCCCCCC\x1b[4;1HDDDDDDDD\x1b[5;1HEEEEEEEE\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[1;3H", b"\x1b6", ["AAAAAAAA", "BBBBBBBB", "CCCCCCCC", "DDDDDDDD", "EEEEEEEE"], b"\x1b[1;3R", ["AAQAAAAA", "BBBBBBBB", "CCCCCCCC", "DDDDDDDD", "EEEEEEEE"], b"\x1b[1;4R"),
        ("6outside-col", b"\x1bc\x1b[1;1HAAAAAAAA\x1b[2;1HBBBBBBBB\x1b[3;1HCCCCCCCC\x1b[4;1HDDDDDDDD\x1b[5;1HEEEEEEEE\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[3;2H", b"\x1b6", ["AAAAAAAA", "BBBBBBBB", "CCCCCCCC", "DDDDDDDD", "EEEEEEEE"], b"\x1b[3;1R", ["AAAAAAAA", "BBBBBBBB", "QCCCCCCC", "DDDDDDDD", "EEEEEEEE"], b"\x1b[3;2R"),
        ("6pending", b"\x1bc\x1b[1;1HAAAAAAAA\x1b[2;1HBBBBBBBB\x1b[3;1HCCCCCCCC\x1b[4;1HDDDDDDDD\x1b[5;1HEEEEEEEE\x1b[3;8HZ", b"\x1b6", ["AAAAAAAA", "BBBBBBBB", "CCCCCCCZ", "DDDDDDDD", "EEEEEEEE"], b"\x1b[3;7R", ["AAAAAAAA", "BBBBBBBB", "CCCCCCQZ", "DDDDDDDD", "EEEEEEEE"], b"\x1b[3;8R"),
        ("9interior", b"\x1bc\x1b[1;1HAAAAAAAA\x1b[2;1HBBBBBBBB\x1b[3;1HCCCCCCCC\x1b[4;1HDDDDDDDD\x1b[5;1HEEEEEEEE\x1b[3;4H", b"\x1b9", ["AAAAAAAA", "BBBBBBBB", "CCCCCCCC", "DDDDDDDD", "EEEEEEEE"], b"\x1b[3;5R", ["AAAAAAAA", "BBBBBBBB", "CCCCQCCC", "DDDDDDDD", "EEEEEEEE"], b"\x1b[3;6R"),
        ("9edge", b"\x1bc\x1b[1;1HAAAAAAAA\x1b[2;1HBBBBBBBB\x1b[3;1HCCCCCCCC\x1b[4;1HDDDDDDDD\x1b[5;1HEEEEEEEE\x1b[3;8H", b"\x1b9", ["AAAAAAA ", "BBBBBBB ", "CCCCCCC ", "DDDDDDD ", "EEEEEEE "], b"\x1b[3;8R", ["AAAAAAA ", "BBBBBBB ", "CCCCCCCQ", "DDDDDDD ", "EEEEEEE "], b"\x1b[3;8R"),
        ("9rectangle", b"\x1bc\x1b[1;1HAAAAAAAA\x1b[2;1HBBBBBBBB\x1b[3;1HCCCCCCCC\x1b[4;1HDDDDDDDD\x1b[5;1HEEEEEEEE\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[3;6H", b"\x1b9", ["AAAAAAAA", "BBBBB BB", "CCCCC CC", "DDDDD DD", "EEEEEEEE"], b"\x1b[3;6R", ["AAAAAAAA", "BBBBB BB", "CCCCCQCC", "DDDDD DD", "EEEEEEEE"], b"\x1b[3;6R"),
        ("9outside-row", b"\x1bc\x1b[1;1HAAAAAAAA\x1b[2;1HBBBBBBBB\x1b[3;1HCCCCCCCC\x1b[4;1HDDDDDDDD\x1b[5;1HEEEEEEEE\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[1;6H", b"\x1b9", ["AAAAAAAA", "BBBBBBBB", "CCCCCCCC", "DDDDDDDD", "EEEEEEEE"], b"\x1b[1;6R", ["AAAAAQAA", "BBBBBBBB", "CCCCCCCC", "DDDDDDDD", "EEEEEEEE"], b"\x1b[1;6R"),
        ("9outside-col", b"\x1bc\x1b[1;1HAAAAAAAA\x1b[2;1HBBBBBBBB\x1b[3;1HCCCCCCCC\x1b[4;1HDDDDDDDD\x1b[5;1HEEEEEEEE\x1b[2;4r\x1b[?69h\x1b[3;6s\x1b[3;7H", b"\x1b9", ["AAAAAAAA", "BBBBBBBB", "CCCCCCCC", "DDDDDDDD", "EEEEEEEE"], b"\x1b[3;8R", ["AAAAAAAA", "BBBBBBBB", "CCCCCCCQ", "DDDDDDDD", "EEEEEEEE"], b"\x1b[3;8R"),
        ("9pending", b"\x1bc\x1b[1;1HAAAAAAAA\x1b[2;1HBBBBBBBB\x1b[3;1HCCCCCCCC\x1b[4;1HDDDDDDDD\x1b[5;1HEEEEEEEE\x1b[3;8HZ", b"\x1b9", ["AAAAAAA ", "BBBBBBB ", "CCCCCCZ ", "DDDDDDD ", "EEEEEEE "], b"\x1b[3;8R", ["AAAAAAA ", "BBBBBBB ", "CCCCCCZ ", "QDDDDDD ", "EEEEEEE "], b"\x1b[4;2R"),
    ];
    for &(name, setup, operation, expected, cursor, after_print, after_cursor) in cases {
        for split in 0..=operation.len() {
            for print in [false, true] {
                let mut terminal = Terminal::new(5, 8).unwrap();
                terminal.feed(setup).unwrap();
                terminal.feed(&operation[..split]).unwrap();
                terminal.feed(&operation[split..]).unwrap();
                if print {
                    terminal.feed(b"Q").unwrap();
                }
                let actual = terminal
                    .frame()
                    .unwrap()
                    .rows()
                    .iter()
                    .map(|r| r.cells.iter().map(|c| c.character).collect::<String>())
                    .collect::<Vec<_>>();
                assert_eq!(
                    actual,
                    if print { after_print } else { expected },
                    "{name} split={split} print={print}"
                );
                assert_eq!(
                    terminal.feed(b"\x1b[6n").unwrap(),
                    if print { after_cursor } else { cursor },
                    "{name} split={split} print={print}"
                );
                assert_eq!(terminal.unsupported_count(), 0);
            }
        }
    }
}

#[test]
fn horizontal_scroll_transfers_clusters_rendition_and_links_without_history() {
    use jterm_engine::Color;
    for backward in [false, true] {
        let mut terminal = Terminal::new(3, 12).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal.enable_hyperlinks(|_, _| true);
        for row in 1..=3 {
            terminal.feed(format!("\x1b[{row};1H\x1b[1;4;31;58;5;2m\x1b]8;;https://example.test/{row}\x07A\u{301}界BCDEF\x1b]8;;\x07\x1b[0m").as_bytes()).unwrap();
        }
        let before = terminal.frame().unwrap();
        terminal
            .feed(if backward {
                b"\x1b[2;1H\x1b6"
            } else {
                b"\x1b[2;12H\x1b9"
            })
            .unwrap();
        let after = terminal.frame().unwrap();
        for row in 0..3 {
            let (source, target) = if backward { (0, 1) } else { (3, 2) };
            assert_eq!(
                after.rows()[row].cells[target],
                before.rows()[row].cells[source]
            );
            assert_eq!(after.underline_color(row, target), Some(Color::Indexed(2)));
            let link = after.rows()[row].cells[target].hyperlink_id;
            assert_eq!(
                after.hyperlink_target(link),
                Some(format!("https://example.test/{}", row + 1).as_str())
            );
            if backward {
                assert_eq!(after.cluster_text(row, 1), Some("A\u{301}"));
                assert!(after.rows()[row].cells[2].flags.wide());
                assert!(after.rows()[row].cells[3].flags.wide_continuation());
            } else {
                assert!(after.rows()[row].cells[0].flags.wide());
                assert!(after.rows()[row].cells[1].flags.wide_continuation());
            }
            let blank = if backward { 0 } else { 11 };
            assert_eq!(after.rows()[row].cells[blank].character, ' ');
            assert_eq!(after.cluster_text(row, blank), None);
            assert_eq!(after.underline_color(row, blank), None);
        }
        assert_eq!(terminal.unsupported_count(), 0);
        assert_eq!(terminal.history_rows(), 0);
    }
}
