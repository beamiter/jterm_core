use jterm_engine::terminal::Terminal;
fn same(a: &Terminal, b: &Terminal) {
    assert_eq!(a.unsupported_count(), b.unsupported_count());
    assert_eq!(a.history_extent(), b.history_extent());
    assert_eq!(a.history_retained_bytes(), b.history_retained_bytes());
    let (x, y) = (a.frame().unwrap(), b.frame().unwrap());
    assert_eq!(x.rows(), y.rows());
    assert_eq!(x.cursor(), y.cursor());
    assert_eq!(x.retained_delivery_bytes(), y.retained_delivery_bytes());
    assert_eq!(x.synthetic_wrap_gaps(), y.synthetic_wrap_gaps());
    for row in 0..x.rows().len() {
        assert_eq!(x.wrap_margin(row), y.wrap_margin(row));
        assert_eq!(
            x.synthetic_copy_suffix_start(row),
            y.synthetic_copy_suffix_start(row)
        );
        assert_eq!(x.underline_color_runs(row), y.underline_color_runs(row));
        for col in 0..x.cols() {
            assert_eq!(x.cluster_text(row, col), y.cluster_text(row, col));
        }
    }
    let (x, y) = (
        a.history_page(0, 16).unwrap(),
        b.history_page(0, 16).unwrap(),
    );
    assert_eq!(x.text, y.text);
    assert_eq!(x.retained_delivery_bytes(), y.retained_delivery_bytes());
    for row in 0..x.row_count {
        assert_eq!(x.row(row), y.row(row));
        assert_eq!(x.synthetic_margin_gap(row), y.synthetic_margin_gap(row));
        assert_eq!(
            x.synthetic_copy_suffix_start(row),
            y.synthetic_copy_suffix_start(row)
        );
        assert_eq!(x.underline_color_runs(row), y.underline_color_runs(row));
        for col in 0..32 {
            assert_eq!(x.cluster_text(row, col), y.cluster_text(row, col));
        }
    }
}
fn make(cols: usize) -> Terminal {
    let mut t = Terminal::new(3, cols).unwrap();
    t.enable_grapheme_clusters();
    t.enable_underline_colors();
    t.set_history_row_limit(16);
    t
}
#[test]
fn han_groups_match_scalar_byte_feed_at_every_input_split() {
    let texts = [
        "一界中鿿一界中鿿",
        "一界中鿿一界中鿿\u{fe0e}A",
        "一界中鿿一界中鿿\u{301}A",
        "一界中鿿一界中鿿🙂 e\u{301}",
        "一界中鿿一界中鿿\x1b[3b",
        "一界中鿿一界中鿿\u{a000}漢",
    ];
    for cols in [8, 9, 12, 32, 120] {
        for style in [
            "",
            "\x1b[1;38;2;31;71;119m",
            "\x1b[4:3;58:2::11:22:33m",
            "\x1b[?7l",
            "\x1b[4h",
        ] {
            for text in texts {
                let bytes = format!("{style}{text}\r\n").into_bytes();
                for cut in 0..=bytes.len() {
                    let mut a = make(cols);
                    let mut b = make(cols);
                    let mut x = Vec::new();
                    let mut y = Vec::new();
                    x.extend(a.feed(&bytes[..cut]).unwrap());
                    for byte in &bytes[..cut] {
                        y.extend(b.feed(&[*byte]).unwrap());
                    }
                    assert_eq!(x, y);
                    same(&a, &b);
                    x.extend(a.feed(&bytes[cut..]).unwrap());
                    for byte in &bytes[cut..] {
                        y.extend(b.feed(&[*byte]).unwrap());
                    }
                    assert_eq!(x, y);
                    same(&a, &b);
                }
            }
        }
    }
}
