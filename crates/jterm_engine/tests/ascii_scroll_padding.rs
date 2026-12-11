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
fn make(rows: usize, cols: usize, history: usize, physical: bool, underline: bool) -> Terminal {
    let mut t = Terminal::new(rows, cols).unwrap();
    t.enable_grapheme_clusters();
    t.set_history_row_limit(history);
    if physical {
        t.enable_physical_resize_history_backfill();
    }
    if underline {
        t.enable_underline_colors();
    }
    t
}
fn feed(t: &mut Terminal, bytes: &[u8], step: usize) -> Vec<u8> {
    let mut reply = Vec::new();
    for chunk in bytes.chunks(step) {
        reply.extend(t.feed(chunk).unwrap());
    }
    reply
}
fn wave(rows: usize, cols: usize, phase: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    for row in 0..rows * 4 {
        let len = (row * 17 + phase * 7) % (cols - 5);
        let line = format!(
            "{row:04} {}{}\r\n",
            "a".repeat(len),
            if row % 7 == 0 { " " } else { "." }
        );
        bytes.extend_from_slice(line.as_bytes());
    }
    bytes
}
#[test]
fn ascii_batch_padding_matches_scalar_feed_through_modes_resize_and_reset() {
    for rows in [4, 40, 80] {
        for cols in [12, 120] {
            for history in [0, 16] {
                for physical in [false, true] {
                    for underline in [false, true] {
                        for step in [47, 4096, usize::MAX] {
                            let mut a = make(rows, cols, history, physical, underline);
                            let mut b = make(rows, cols, history, physical, underline);
                            for phase in 0..4 {
                                let mut packet = Vec::new();
                                if phase == 1 {
                                    packet.extend_from_slice(
                                        b"\x1b[?69h\x1b[3;10s\x1b[2;3H\x1b[4:3;58:2::11:22:33m",
                                    );
                                    packet.extend_from_slice("界 e\u{301} tail".as_bytes());
                                    packet.extend_from_slice(b"\x1b[?69l\x1b[r\x1b[0m\x1b[H");
                                }
                                if phase == 2 {
                                    a.resize(rows + 1, cols + 7).unwrap();
                                    b.resize(rows + 1, cols + 7).unwrap();
                                    same(&a, &b);
                                    a.resize(rows, cols).unwrap();
                                    b.resize(rows, cols).unwrap();
                                    same(&a, &b);
                                    packet
                                        .extend_from_slice(b"\x1b[1;38;2;31;71;119;48;2;9;19;29m");
                                }
                                if phase == 3 {
                                    packet.extend_from_slice(
                                        b"\x1bc\x1b[1\"q\x1b]8;;https://example.test/\x1b\\",
                                    );
                                }
                                packet.extend_from_slice(&wave(rows, cols, phase));
                                packet.extend_from_slice(b"\x1b[0m\x1b[6n");
                                assert_eq!(feed(&mut a, &packet, step), feed(&mut b, &packet, 1));
                                same(&a, &b);
                            }
                        }
                    }
                }
            }
        }
    }
}
