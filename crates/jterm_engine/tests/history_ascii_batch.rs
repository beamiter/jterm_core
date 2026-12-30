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

#[test]
fn similar_rows_match_bytewise_history_copy_and_edits() {
    for variant in 0..8 {
        let mut data = Vec::new();
        for n in 0..90 {
            let line = match variant {
                0 => format!(
                    "界 worker loaded e\u{301} and wrote record {n:04} to stdout {n:04}\r\n"
                ),
                1 => format!(
                    "│── worker loaded archives and wrote record {n:04} to stdout {n:04}\r\n"
                ),
                2 => {
                    format!("é worker loaded archives and wrote record {n:04} to stdout {n:04}\r\n")
                }
                3 => format!(
                    "{n:04} \x1b[31mworker \x1b[mloaded archives and wrote record {n:04}*\r\n"
                ),
                4 => format!(
                    "{n:04} \x1b[31mworker\x1b[m loaded archives record 1234 1\u{fe0f}\u{20e3}\r\n"
                ),
                5 => format!(
                    "{n:04} \x1b[31mworker\x1b[m loaded archives e\u{301} 🙂 record {n:04}#\r\n"
                ),
                6 => format!(
                    "\x1b[2m│──\x1b[m worker loaded archives record {n:04} \x1b[1m倉庫\x1b[m\r\n"
                ),
                _ => format!(
                    "\x1b[2m│──\x1b[m worker loaded archives record {n:04} \x1b[32mvalue\x1b[m\r\n"
                ),
            };
            data.extend(line.into_bytes());
        }
        data.extend_from_slice(b"\x1b[6n");
        for rows in [3, 9, 40] {
            for history in [0, 2, 64] {
                for tracked in [false, true] {
                    for observer in [false, true] {
                        let mut a = make(rows, history, observer);
                        let mut b = make(rows, history, observer);
                        if tracked {
                            a.enable_primary_reflow();
                            b.enable_primary_reflow();
                        }
                        let seed = format!("\x1b[{rows}H");
                        a.feed(seed.as_bytes()).unwrap();
                        b.feed(seed.as_bytes()).unwrap();
                        a.track_transcript_rows();
                        b.track_transcript_rows();
                        assert_eq!(
                            feed(&mut a, &data, 4096),
                            feed(&mut b, &data, 1),
                            "variant {variant}"
                        );
                        same(&a, &b);
                        sources(&a, &b, rows);
                        let (x, y) = (
                            a.history_page(0, 64).unwrap(),
                            b.history_page(0, 64).unwrap(),
                        );
                        assert_eq!(x.copy_offsets_utf16(), y.copy_offsets_utf16());
                        for operation in [
                            "\x1b[2;5H\u{301}\u{fe0f}\x1b[2P\x1b[6n",
                            "\x1b[3;3H界\x1b[1K\x1b[6n",
                            "\x1b[4:3;58:2:1:2:3m e\u{301} 👩‍💻 tail\x1b[m\r\n\x1b[6n",
                        ] {
                            assert_eq!(
                                feed(&mut a, operation.as_bytes(), 4096),
                                feed(&mut b, operation.as_bytes(), 1)
                            );
                            same(&a, &b);
                        }
                        for width in [11, 80, 120] {
                            a.resize(5, width).unwrap();
                            b.resize(5, width).unwrap();
                            same(&a, &b);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn palette_rows_can_be_archived_after_history_is_reenabled() {
    for rows in [4, 12, 40] {
        for tracked in [false, true] {
            let setup = || {
                let mut t = make(rows, 64, true);
                if tracked {
                    t.enable_primary_reflow();
                }
                t.feed(format!("\x1b[{rows}H").as_bytes()).unwrap();
                t.track_transcript_rows();
                t
            };
            let (mut a, mut b) = (setup(), setup());
            for (index, limit) in [64, 0, 64, 0, 7, 0, 64].into_iter().enumerate() {
                a.set_history_row_limit(limit);
                b.set_history_row_limit(limit);
                let mut stream = String::new();
                for n in 0..rows + 3 {
                    let text = [
                        "café",
                        "│── Δοκιμή",
                        "abc цвет",
                        " e\u{301}  ",
                        "漢字",
                        "Å ä │",
                    ][n % 6];
                    stream.push_str(&format!("\x1b[34m{index}:{n:02} \x1b[31m{text}\x1b[m\r\n"));
                }
                stream.push_str("\x1b[6n");
                assert_eq!(
                    feed(&mut a, stream.as_bytes(), 4096),
                    feed(&mut b, stream.as_bytes(), 1)
                );
                same(&a, &b);
                sources(&a, &b, rows);
                let mut text_a = Vec::new();
                let mut text_b = Vec::new();
                a.write_retained_text(&mut text_a).unwrap();
                b.write_retained_text(&mut text_b).unwrap();
                assert_eq!(text_a, text_b);
            }
            for cols in [11, 80, 120] {
                a.resize(rows, cols).unwrap();
                b.resize(rows, cols).unwrap();
                same(&a, &b);
            }
        }
    }
}

#[test]
fn narrow_batch_metadata_matches_byte_path_through_recycle_and_resize() {
    for rows in [3, 9, 40, 128] {
        for cols in [16, 64, 120, 256] {
            for history in [0, 2, 64] {
                for tracked in [false, true] {
                    let setup = || {
                        let mut t = Terminal::new(rows, cols).unwrap();
                        t.enable_grapheme_clusters();
                        t.enable_underline_colors();
                        t.set_history_row_limit(history);
                        if tracked {
                            t.enable_primary_reflow();
                        }
                        t.track_transcript_rows();
                        t
                    };
                    let (mut a, mut b) = (setup(), setup());
                    let old = format!(
                        "\x1b[4:3;58:2:19:31:47m界 e\u{301} 👩‍💻 {}\x1b[m\r\n",
                        "x".repeat(cols)
                    );
                    for _ in 0..rows + 2 {
                        feed(&mut a, old.as_bytes(), 4096);
                        feed(&mut b, old.as_bytes(), 1);
                    }
                    same(&a, &b);
                    sources(&a, &b, rows);
                    for stage in 0..3 {
                        let mut data = Vec::new();
                        for n in 0..76 {
                            let length =
                                (n * 19 + stage * 7) % (cols.saturating_sub(14).min(96) + 1);
                            let text = format!(
                                "\x1b[2m│\x1b[m \x1b[32m{n:04}\x1b[m {}\r\n",
                                "ab ".repeat(length / 3)
                            );
                            data.extend(text.into_bytes());
                        }
                        data.extend_from_slice(b"\x1b[6n");
                        assert_eq!(feed(&mut a, &data, 4096), feed(&mut b, &data, 1));
                        same(&a, &b);
                        sources(&a, &b, rows);
                    }
                    for width in [11, cols] {
                        a.resize(rows.min(9), width).unwrap();
                        b.resize(rows.min(9), width).unwrap();
                        same(&a, &b);
                    }
                }
            }
        }
    }
}

#[test]
fn split_ascii_lines_keep_pending_wrap_history_and_command_boundaries() {
    // Split before, at and after the right margin. Some batches recycle the
    // entire screen, others leave the partially painted first row visible.
    for (rows, cols) in [(3, 19), (12, 182)] {
        for history in [0, 5, 64] {
            for split in [1, cols - 1, cols, cols + 1, 2 * cols, 3 * cols - 1] {
                let setup = || {
                    let mut t = Terminal::new_host_viewport(rows, cols).unwrap();
                    t.enable_grapheme_clusters();
                    t.enable_primary_reflow();
                    t.set_history_row_limit(history);
                    t.track_transcript_rows();
                    t.observe_command_blocks();
                    t.feed(
                        format!("\x1b[{rows}H\x1b]133;A\x07$ \x1b]133;B\x07cmd\r\n\x1b]133;C;id=test;cmdline_url=cmd\x07")
                            .as_bytes(),
                    )
                    .unwrap();
                    t
                };
                let (mut batch, mut scalar) = (setup(), setup());
                let packet = format!(
                    "{}\r\nsecond\r\n{}\r\nlast\r\n\x1b]133;D;0;id=test\x07\x1b[6n",
                    "abc ".repeat(cols),
                    "x".repeat(cols + 1)
                );
                for bytes in [&packet.as_bytes()[..split], &packet.as_bytes()[split..]] {
                    assert_eq!(
                        feed(&mut batch, bytes, usize::MAX),
                        feed(&mut scalar, bytes, 1)
                    );
                    same(&batch, &scalar);
                    sources(&batch, &scalar, rows);
                }
                let blocks = batch.completed_command_blocks().unwrap();
                assert_eq!(blocks.len(), 1);
                let expected = &scalar.completed_command_blocks().unwrap()[0];
                assert!(blocks[0].output.is_ok());
                assert_eq!(blocks[0].output, expected.output);
                assert_eq!(blocks[0].output_source, expected.output_source);
                for t in [&mut batch, &mut scalar] {
                    t.resize(rows, cols - 4).unwrap();
                }
                same(&batch, &scalar);
            }
        }
    }
}

#[test]
fn partial_scroll_respects_cursor_offsets_and_wrap_mode() {
    for prefix in [
        "\x1b[8;6H",
        "\x1b[8;6H\x1b[?7l",
        "\x1b[8;120H#",
        "\x1b[8;120H#\x1b[?7l",
        "\x1b[8;119H界",
        "\x1b[8;6H\x1b[31m",
    ] {
        for len in [8, 115, 116, 250] {
            let mut batch = make(8, 16, false);
            let mut scalar = make(8, 16, false);
            let lines = format!("{}\r\nshort\r\nnext\r\n\x1b[6n", "a".repeat(len));
            for bytes in [prefix.as_bytes(), lines.as_bytes()] {
                assert_eq!(
                    feed(&mut batch, bytes, usize::MAX),
                    feed(&mut scalar, bytes, 1)
                );
                same(&batch, &scalar);
            }
        }
    }
}
