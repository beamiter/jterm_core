use jterm_engine::{history_reflow::HistoryAnchor, terminal::Terminal};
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
        a.history_page(0, 64).unwrap(),
        b.history_page(0, 64).unwrap(),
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
fn make(rows: usize, history: usize, observer: bool) -> Terminal {
    let mut t = Terminal::new(rows, 120).unwrap();
    t.enable_grapheme_clusters();
    t.enable_underline_colors();
    t.set_history_row_limit(history);
    if observer {
        t.observe_command_blocks();
    }
    t
}
fn feed(t: &mut Terminal, bytes: &[u8], step: usize) -> Vec<u8> {
    let mut reply = Vec::new();
    for part in bytes.chunks(step) {
        reply.extend(t.feed(part).unwrap());
    }
    reply
}
fn sources(a: &Terminal, b: &Terminal, rows: usize) {
    assert_eq!(a.transcript_cursor(), b.transcript_cursor());
    let range = a.history_extent();
    for row in range.start..range.end + rows as u64 {
        let point = HistoryAnchor { row, column: 0 };
        let (x, y) = (a.transcript_source_at(point), b.transcript_source_at(point));
        assert_eq!(x, y);
        if let (Some(x), Some(y)) = (x, y) {
            assert_eq!(a.locate_transcript_source(x), Some(point));
            assert_eq!(b.locate_transcript_source(y), Some(point));
        }
    }
}
#[test]
fn larger_retained_batches_match_byte_path_and_keep_transcript_identities() {
    for rows in [10, 40, 80] {
        for history in [1, 8, 16, 64] {
            for observer in [false, true] {
                for step in [7, 47, 4096, usize::MAX] {
                    let mut a = make(rows, history, observer);
                    let mut b = make(rows, history, observer);
                    for _ in 0..rows {
                        let raw = "界 e\u{301} 👩🏽\u{200d}💻 old\r\n".as_bytes();
                        feed(&mut a, raw, step);
                        feed(&mut b, raw, 1);
                    }
                    a.track_transcript_rows();
                    b.track_transcript_rows();
                    same(&a, &b);
                    sources(&a, &b, rows);
                    for phase in 0..3 {
                        let mut raw = Vec::new();
                        for line in 0..160 {
                            let len = (line * 17 + phase * 11) % 110;
                            raw.extend_from_slice(
                                format!(
                                    "{line:04} {}{}\r\n",
                                    "a".repeat(len),
                                    if line % 7 == 0 { " " } else { "." }
                                )
                                .as_bytes(),
                            );
                        }
                        raw.extend_from_slice(b"\x1b[6n");
                        assert_eq!(feed(&mut a, &raw, step), feed(&mut b, &raw, 1));
                        same(&a, &b);
                        sources(&a, &b, rows);
                    }
                }
            }
        }
    }
}

#[test]
fn palette_scrolls_match_byte_path_with_clipped_tails_and_transcript_rows() {
    const INHERITED: &[u8] = b"      \x1b[0m\x1b[34;1m\"id\"\x1b[0m\x1b[1;39m: 123,\r\n";
    const RESET: &[u8] = b"\x1b[0m  \x1b[1m\x1b[31mmatch\x1b[0m and suffix\r\n";
    let mut input = b"\x1b[1;39m".to_vec();
    input.extend(INHERITED.repeat(30));
    input.extend_from_slice(b"  \x1b[32mgreen erase pen\r\n\x1b[0m\r\n");
    input.extend(RESET.repeat(30));
    input.extend_from_slice(b"\x1b[3b\x1b[6n");

    for rows in [2, 3, 9, 40] {
        for limit in [2, 64] {
            for observer in [false, true] {
                for step in [7, 59, 4096] {
                    let mut batched = make(rows, limit, observer);
                    let mut streamed = make(rows, limit, observer);
                    let old = "\x1b[4:3m\x1b[58;2;8;9;10m界 e\u{301} 👩🏽\u{200d}💻 old cells beyond the new short paragraph\x1b[0m\r\n";
                    for _ in 0..rows {
                        feed(&mut batched, old.as_bytes(), step);
                        feed(&mut streamed, old.as_bytes(), 1);
                    }
                    assert_eq!(
                        feed(&mut batched, &input, step),
                        feed(&mut streamed, &input, 1)
                    );
                    same(&batched, &streamed);
                    batched.track_transcript_rows();
                    streamed.track_transcript_rows();
                    assert_eq!(
                        feed(&mut batched, &input, step),
                        feed(&mut streamed, &input, 1)
                    );
                    same(&batched, &streamed);
                    sources(&batched, &streamed, rows);
                }
            }
        }
    }
}
