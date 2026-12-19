use super::*;

#[test]
fn plain_archive_across_screenful_batches_matches_scalar() {
    let now = Instant::now();
    for &(rows, cols, limit, local, process) in &[
        (1usize, 1usize, 5usize, 1024usize, 4096usize),
        (2, 12, 4, 320, 512),
        (3, 40, 5, 4096, 8192),
        (6, 12, 45, 2351, 2945),
        (8, 120, 4, 8192, 16384),
        (16, 72, 16, 2048, 3072),
        (32, 48, 64, 8192, 8192),
        (40, 120, 96, 65536, 65536),
        (128, 160, 96, 65536, 65536),
    ] {
        for tracked in [false, true] {
            let mut data = Vec::new();
            for n in 0..96 {
                let len = if n % 2 == 0 {
                    cols.min(128)
                } else {
                    1 + n * 17 % cols
                };
                let mut text = (0..len)
                    .map(|i| {
                        if i % 7 == 0 {
                            b' '
                        } else {
                            b'A' + ((i + n) % 26) as u8
                        }
                    })
                    .collect::<Vec<_>>();
                if n % 3 == 1 {
                    text[len - len.min(3)..].fill(b' ');
                }
                if n % 19 == 7 {
                    text.fill(b' ');
                }
                data.extend(text);
                data.extend_from_slice(b"\r\n");
            }
            let prepare = || {
                let mut t = Terminal::new(rows, cols).unwrap();
                t.enable_grapheme_clusters();
                t.enable_underline_colors();
                if tracked {
                    t.enable_primary_reflow();
                }
                t.set_history_row_limit(limit);
                let budget = Arc::new(crate::retained_history::HistoryBudget::new(process));
                let held = budget.reserve(process / 4).unwrap();
                t.history = RetainedHistory::with_process_budget(local, Arc::clone(&budget));
                t.feed(format!("\x1b[{rows};1H").as_bytes()).unwrap();
                (t, budget, held)
            };
            for size in [127, 4096, 65536] {
                let (mut a, budget, _other) = prepare();
                let (mut b, control, _held) = prepare();
                b.vt.parser.set_ascii_batching(false);
                for bytes in data.chunks(size) {
                    let replies = ordinary_feed(&mut b, bytes, now);
                    assert_eq!(a.feed_at(bytes, now).unwrap(), replies.bytes);
                }
                assert_batch_state(&a, &b);
                let (mut out, mut reference) = (Vec::new(), Vec::new());
                a.write_retained_text(&mut out).unwrap();
                b.write_retained_text(&mut reference).unwrap();
                assert_eq!(out, reference);
                assert_eq!(
                    budget.usage().retained_bytes,
                    control.usage().retained_bytes
                );
                assert_eq!(
                    budget.usage().retained_bytes,
                    a.history_retained_bytes() + process / 4
                );
                assert!(budget.usage().peak_retained_bytes <= process);
            }
        }
    }
}

fn assert_plain_scroll_state(fast: &Terminal, reference: &Terminal) {
    assert_batch_state(fast, reference);
    let (a, b) = (&fast.vt.screen.grid, &reference.vt.screen.grid);
    assert_eq!(a.identity_revision(), b.identity_revision());
    assert_eq!(a.row_ids(), b.row_ids());
    for row in 0..a.rows() {
        assert_eq!(a.wrap_margin(row), b.wrap_margin(row));
        assert_eq!(
            a.synthetic_copy_suffix_start(row),
            b.synthetic_copy_suffix_start(row)
        );
    }
    for (a, b) in fast.history.iter().zip(reference.history.iter()) {
        assert_eq!(a.is_wrapped, b.is_wrapped);
        assert_eq!(a.reference_content_len(), b.reference_content_len());
        assert_eq!(
            a.has_uncertain_reference_boundary(),
            b.has_uncertain_reference_boundary()
        );
        assert_eq!(a.reflow_content_len(), b.reflow_content_len());
        assert_eq!(a.synthetic_margin_gap(), b.synthetic_margin_gap());
        assert_eq!(
            a.synthetic_copy_suffix_start(),
            b.synthetic_copy_suffix_start()
        );
        assert_eq!(a.row_annotations(), b.row_annotations());
        assert_eq!(a.underline_color_runs(), b.underline_color_runs());
    }
    assert_eq!(
        fast.vt.screen.pending_wrap,
        reference.vt.screen.pending_wrap
    );
    assert_eq!(
        fast.vt.screen.hosted_cir_column,
        reference.vt.screen.hosted_cir_column
    );
    let (mut out, mut expected) = (Vec::new(), Vec::new());
    fast.write_retained_text(&mut out).unwrap();
    reference.write_retained_text(&mut expected).unwrap();
    assert_eq!(out, expected);
}

#[test]
fn plain_scroll_hard_and_soft_edges_match_scalar_across_fragments() {
    let now = Instant::now();
    let setup = |rows, cols, tracked| {
        let mut term = Terminal::new(rows, cols).unwrap();
        term.enable_grapheme_clusters();
        term.enable_underline_colors();
        term.enable_hyperlinks(|_, _| true);
        if tracked {
            term.enable_primary_reflow();
        }
        term.set_history_row_limit(73);
        term.feed(format!("\x1b[{rows};1H").as_bytes()).unwrap();
        term
    };
    let mut witness = setup(4, 4, false);
    witness.vt.parser.begin_feed();
    let sample = b"A BC D\r\nE12 34\r\n";
    assert_eq!(witness.dispatch_hosted_text(sample, 0, None), sample.len());
    assert!(witness.history.iter().last().unwrap().is_wrapped);
    for &(rows, cols) in &[
        (1, 1),
        (2, 2),
        (4, 7),
        (7, 25),
        (12, 80),
        (40, 120),
        (50, 128),
    ] {
        for tracked in [false, true] {
            let mut data = Vec::new();
            for i in 0..67 {
                let len = match i % 7 {
                    0 => cols,
                    1 => cols + 1,
                    2 => cols * 2,
                    3 => cols * 3 - 1,
                    4 => 1,
                    _ => cols + cols / 2,
                };
                data.extend((0..len).map(|col| {
                    if i % 13 == 2 || (i % 3 == 1 && (col + 1) % cols == 0) || col % 9 == 0 {
                        b' '
                    } else {
                        b'A' + ((i + col) % 26) as u8
                    }
                }));
                data.extend_from_slice(b"\r\n");
            }
            data.extend_from_slice(b"\x1b[6n\x1b[3b");
            for chunk in [cols * 2 + 3, 4096, 65536] {
                let (mut a, mut b) = (setup(rows, cols, tracked), setup(rows, cols, tracked));
                b.vt.parser.set_ascii_batching(false);
                let before = a.frame().unwrap();
                b.frame().unwrap();
                for bytes in data.chunks(chunk) {
                    let replies = ordinary_feed(&mut b, bytes, now);
                    assert_eq!(a.feed_at(bytes, now).unwrap(), replies.bytes);
                }
                assert_plain_scroll_state(&a, &b);
                let after = a.frame().unwrap();
                assert_eq!(
                    before
                        .apply(
                            &before.delta_to(&after).unwrap(),
                            Limits {
                                max_rows: rows,
                                max_cols: cols,
                                max_cells: rows * cols
                            }
                        )
                        .unwrap(),
                    after
                );
                if cols > 1 {
                    for width in [cols / 2, cols + 5] {
                        a.resize(rows, width).unwrap();
                        b.resize(rows, width).unwrap();
                        assert_plain_scroll_state(&a, &b);
                    }
                }
            }
        }
    }
}

#[test]
fn plain_scroll_large_batches_preserve_wraps_offsets_and_transcript_anchors() {
    let now = Instant::now();
    let begin = b"\x1b]133;A\x07$ \x1b]133;B\x07run\r\n\x1b]133;C;id=plain;cmdline_url=run\x07";
    let finish = b"\x1b]133;D;0;id=plain\x07\x1b[6n";
    for &(rows, cols) in &[
        (1, 3),
        (5, 7),
        (64, 17),
        (65, 24),
        (128, 38),
        (6, 254),
        (6, 400),
    ] {
        let setup = || {
            let mut t = Terminal::new_host_viewport(rows, cols).unwrap();
            t.enable_grapheme_clusters();
            t.enable_primary_reflow();
            t.observe_command_blocks();
            t.track_transcript_rows();
            t.set_history_row_limit(273);
            t.feed(format!("\x1b[{rows};1H").as_bytes()).unwrap();
            t
        };
        let (mut fast, mut scalar) = (setup(), setup());
        scalar.vt.parser.set_ascii_batching(false);
        let mut body = Vec::new();
        for i in 0..317 {
            let n = if cols >= 254 {
                cols
            } else {
                match i {
                    62 | 124 | 249 => cols * 3 + 1,
                    _ if i % 7 == 0 => cols,
                    _ => 1 + i % cols,
                }
            };
            body.extend((0..n).map(|j| {
                if j % cols + 1 == cols || j % 13 == 3 {
                    b' '
                } else {
                    b'a' + (i % 26) as u8
                }
            }));
            body.extend_from_slice(b"\r\n");
        }
        // With 254 columns the first 256 CRLF rows fill one 64 KiB feed
        // exactly. The 400-column case splits a physical row at that limit.
        let continuous = "Y".repeat(cols * 257 + 1) + "\x1b[6n\r\n";
        let held = (fast.frame().unwrap(), scalar.frame().unwrap());
        for packet in [
            begin.as_slice(),
            body.as_slice(),
            finish.as_slice(),
            continuous.as_bytes(),
        ]
        .into_iter()
        .flat_map(|part| part.chunks(MAX_FEED_BYTES))
        {
            let expected = ordinary_feed(&mut scalar, packet, now);
            assert_eq!(fast.feed_at(packet, now).unwrap(), expected.bytes);
            assert_plain_scroll_state(&fast, &scalar);
            assert_eq!(fast.transcript_cursor(), scalar.transcript_cursor());
        }
        assert_eq!(held.0, held.1);
        let a = &fast.completed_command_blocks().unwrap()[0];
        let b = &scalar.completed_command_blocks().unwrap()[0];
        assert_eq!(a.output, b.output);
        assert_eq!(a.output_source, b.output_source);
        assert_eq!(a.output_annotations, b.output_annotations);
    }
}

#[test]
fn plain_scroll_continuous_runs_leave_the_last_grapheme_and_wrap_pending() {
    let now = Instant::now();
    for &(rows, cols) in &[
        (1, 1),
        (5, 7),
        (8, 32),
        (40, 120),
        (6, 128),
        (4, 129),
        (5, 192),
        (10, 256),
        (5, 400),
    ] {
        let setup = |history, mode| {
            let mut term = Terminal::new_host_viewport(rows, cols).unwrap();
            term.enable_grapheme_clusters();
            term.enable_underline_colors();
            term.set_history_row_limit(history);
            if mode == 1 {
                term.enable_primary_reflow();
            }
            if mode == 2 {
                term.track_transcript_rows();
            }
            if mode == 3 {
                term.enable_physical_resize_history_backfill();
            }
            term.feed(format!("\x1b[{rows};1H").as_bytes()).unwrap();
            term
        };
        let mut input = Vec::new();
        input.extend((0..cols * 140 - 1).map(|i| {
            if (i + 1) % cols == 0 || i % 17 == 3 {
                b' '
            } else {
                b'!' + (i % 91) as u8
            }
        }));
        input.push(b'#');
        for (history, mode) in [(0, 0), (77, 0), (85, 1), (41, 2), (41, 3)] {
            let (mut a, mut b) = (setup(history, mode), setup(history, mode));
            b.vt.parser.set_ascii_batching(false);
            for bytes in [
                input.as_slice(),
                "\u{fe0f}\u{20e3}\x1b[3b\x1b[6n".as_bytes(),
                "\r\n界e\u{301} \x1b[6n".as_bytes(),
                &input[..cols * 32 + 1],
                b"\x1b[?7l",
                &input[..cols * 4],
                b"\x1b[?7h\r\n",
            ] {
                let replies = ordinary_feed(&mut b, bytes, now);
                assert_eq!(a.feed_at(bytes, now).unwrap(), replies.bytes);
                assert_plain_scroll_state(&a, &b);
                assert_eq!(a.transcript_cursor(), b.transcript_cursor());
            }
        }
    }
}

#[test]
fn plain_scroll_keeps_logical_command_lines_and_marker_offsets() {
    const START: &[u8] =
        b"\x1b]133;A\x07$ \x1b]133;B\x07run\r\n\x1b]133;C;id=log;cmdline_url=run\x07";
    const END: &[u8] = b"\x1b]133;D;0;id=log\x07";
    let setup = || {
        let mut t = Terminal::new(4, 7).unwrap();
        t.enable_grapheme_clusters();
        t.enable_primary_reflow();
        t.enable_hyperlinks(|_, _| true);
        t.enable_underline_colors();
        t.observe_command_blocks();
        t.set_history_row_limit(23);
        t.feed(b"\x1b[4;1H").unwrap();
        t
    };
    let now = Instant::now();
    let mut input = b"old line\r\n".repeat(10);
    input.extend_from_slice(START);
    let begin = input.len() + b"\x1b[4;1H".len();
    let body = b"abc defghi  \r\n1234567\r\nlast line with two wraps\r\n";
    input.extend_from_slice(body);
    let end = begin + body.len();
    input.extend_from_slice(END);
    input.extend_from_slice(b"\r\nidle  \r\nlast idle cell\r\n");
    input.extend_from_slice(START);
    input.extend_from_slice(b"\x1b[31mcolor\x1b[0m\r\nabc defg \r\nlong enough to wrap\r\n");
    input.extend_from_slice(END);
    for split in 0..=input.len() {
        let (mut a, mut b) = (setup(), setup());
        b.vt.parser.set_ascii_batching(false);
        for part in [&input[..split], &input[split..]] {
            let replies = ordinary_feed(&mut b, part, now);
            assert_eq!(a.feed_at(part, now).unwrap(), replies.bytes);
            assert_plain_scroll_state(&a, &b);
            assert_eq!(a.command_prompt_ready(), b.command_prompt_ready());
        }
        let actual = a.completed_command_blocks().unwrap();
        let expected = b.completed_command_blocks().unwrap();
        assert_eq!(actual.len(), 2);
        assert_eq!(actual.len(), expected.len());
        for (x, y) in actual.iter().zip(expected) {
            assert_eq!(x.output, y.output);
            assert_eq!(x.output_source, y.output_source);
            assert_eq!(x.output_annotations, y.output_annotations);
        }
        assert_eq!(
            actual[0].output.as_deref(),
            Ok("abc defghi  \n1234567\nlast line with two wraps\n")
        );
        assert_eq!(
            actual[0].output_source.as_ref().unwrap().bytes,
            begin as u64..end as u64
        );
    }
}

#[test]
fn cached_plain_rows_follow_edits_regions_and_screen_switches() {
    let now = Instant::now();
    let logged = b"0000 INFO worker wrote page at sequence 18\r\n";
    let fill = logged.repeat(29);
    let edits = [
        "\x1b[3;10H\x1b[1;31mR\x1b[m\x1b[2P\x1b[1@",
        "\x1b[2;15H界e\u{301}👩\u{200d}💻\x1b[4;45H界",
        "\x1b[3;7r\x1b[4;1H\x1b[L\x1b[M\x1b[S\x1b[T\x1b[r",
        "\x1b[2;1H\x1b[4;58;5;162mX\x1b[m\x1b[4;3H\x1b[K",
        "\x1b[?69h\x1b[5;23s\x1b[8;5Ha\r\nb\r\nc\r\n\x1b[?69l",
        "\x1b[H\x1bM\x1b[5;1H\x1b[1K\x1b[2S",
        "\x1b[?1049h\x1b[8;1Halt A\r\nalt B\r\nalt C\r\n\x1b[?1049l",
        "\x1b[4;1H\x1b]8;;https://example.com\x07link\x1b]8;;\x07",
        "\x1b[8;14H\x1b[4;34mold 界e\u{301} suffix\x1b[m",
        "\x1b[44m\x1b[2J\x1b[m",
        "\x1b[?7l\x1b[8;1Hthe long long long long long long long long long line\r\n\x1b[?7h",
        "\x1b[4h\x1b[8;1Hinsert\r\nnext\r\nstop\x1b[4l",
        "\x1b[2;1H\x1b(0qqqq\x1b(B\x1b[3;1H\t\t",
    ];
    for reflow in [false, true] {
        let setup = || {
            let mut t = Terminal::new(8, 45).unwrap();
            t.enable_grapheme_clusters();
            t.enable_hyperlinks(|_, _| true);
            t.enable_underline_colors();
            t.observe_command_blocks();
            t.set_history_row_limit(31);
            if reflow {
                t.enable_primary_reflow();
            }
            t
        };
        let (mut fast, mut scalar) = (setup(), setup());
        scalar.vt.parser.set_ascii_batching(false);
        for edit in edits {
            for part in [
                fill.as_slice(),
                edit.as_bytes(),
                b"\x1b[8;1H",
                b"short\r\n12\r\n34\r\n",
                fill.as_slice(),
            ] {
                let replies = ordinary_feed(&mut scalar, part, now);
                assert_eq!(fast.feed_at(part, now).unwrap(), replies.bytes);
                assert_plain_scroll_state(&fast, &scalar);
            }
        }
    }
}

#[test]
fn observer_pending_carriage_return_and_rolling_output_match_scalar_feed() {
    let now = Instant::now();
    let setup = || {
        let mut t = Terminal::new(3, 80).unwrap();
        t.observe_command_blocks();
        t.set_history_row_limit(61);
        t.feed(b"\x1b[3;1H\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=x;cmdline_url=run\x07")
            .unwrap();
        t
    };
    for prefix in [
        b"".as_slice(),
        b"pending\r",
        b"\x1b[?1049hfullscreen\x1b[?1049l",
    ] {
        let (mut fast, mut scalar) = (setup(), setup());
        scalar.vt.parser.set_ascii_batching(false);
        let input = b"0123456789 plain body ending with spaces   \r\n".repeat(550);
        for part in std::iter::once(prefix)
            .chain(std::iter::repeat_n(input.as_slice(), 12))
            .chain([b"\x1b]133;D;0;id=x\x07".as_slice()])
        {
            let replies = ordinary_feed(&mut scalar, part, now);
            assert_eq!(fast.feed_at(part, now).unwrap(), replies.bytes);
        }
        assert_plain_scroll_state(&fast, &scalar);
        let a = &fast.completed_command_blocks().unwrap()[0];
        let b = &scalar.completed_command_blocks().unwrap()[0];
        assert_eq!(a.output.is_err(), prefix == b"pending\r");
        assert_eq!(a.output_omitted_bytes > 0, a.output.is_ok());
        assert_eq!(a.output_omitted_bytes, b.output_omitted_bytes);
        assert_eq!(a.output, b.output);
        assert_eq!(a.output_source, b.output_source);
        assert_eq!(a.output_annotations, b.output_annotations);
    }
}

#[test]
fn plain_scroll_exports_match_physical_cells_and_scalar_copy_after_edits() {
    fn check(a: &Terminal, b: &Terminal) {
        let grid = &b.vt.screen.grid;
        let mut expected = String::new();
        for row in 0..grid.rows() {
            if row != 0 {
                expected.push('\n');
            }
            for (col, cell) in grid[row].iter().enumerate() {
                if let Some(cluster) = grid.cluster_text(row, col) {
                    expected.push_str(cluster);
                } else {
                    expected.push(cell.character);
                }
            }
        }
        assert_eq!(a.visible_text(), expected);
        let (mut actual, mut wanted) = (Vec::new(), Vec::new());
        a.write_retained_text(&mut actual).unwrap();
        b.write_retained_text(&mut wanted).unwrap();
        assert_eq!(actual, wanted);
        for limit in [0, 1, 7, wanted.len().saturating_sub(1)] {
            let mut buffer = vec![0; limit];
            assert_eq!(
                a.write_retained_text(&mut &mut buffer[..]).is_ok(),
                limit >= wanted.len()
            );
            let n = limit.min(wanted.len());
            assert_eq!(buffer[..n], wanted[..n]);
        }
    }
    let now = Instant::now();
    for cols in [7, 32, 64, 128, 129, 256] {
        for tracked in [false, true] {
            let (mut fast, mut scalar) = (
                batch_terminal(11, cols, tracked, 19),
                batch_terminal(11, cols, tracked, 19),
            );
            scalar.vt.parser.set_ascii_batching(false);
            let full = "x".repeat(cols - 2) + "  \r\n";
            let body = (full
                + "  short  \r\n"
                + &" ".repeat(cols)
                + "\r\n"
                + &"a".repeat(cols + 1)
                + " \r\n")
                .repeat(12);
            let edit = "\x1b[3;1HAe\u{301}界👨\u{200d}🔬a\u{308}b\x1b[6;2H\x1b[3P\x1b[7;2H\x1b[4X";
            let mut held = Vec::new();
            for input in [
                body.as_str(),
                "\x1b[H",
                edit,
                "\x1b[?1049hA\u{301}界 ⚡️\x1b[2;1H \t ",
                "\x1b[?1049l",
            ] {
                let before = fast.frame().unwrap();
                let reference = scalar.frame().unwrap();
                let result = ordinary_feed(&mut scalar, input.as_bytes(), now);
                assert_eq!(fast.feed_at(input.as_bytes(), now).unwrap(), result.bytes);
                check(&fast, &scalar);
                held.push((before, reference));
            }
            for width in [cols / 2, cols] {
                fast.resize(13, width).unwrap();
                scalar.resize(13, width).unwrap();
                check(&fast, &scalar);
            }
            for (a, b) in held {
                assert_eq!(a, b);
            }
        }
    }
}

#[test]
fn plain_scroll_toggles_history_without_reusing_a_stale_edge() {
    let now = Instant::now();
    for rows in [4, 40, 80] {
        for tracked in [false, true] {
            let (mut fast, mut scalar) = (
                batch_terminal(rows, 96, tracked, 0),
                batch_terminal(rows, 96, tracked, 0),
            );
            scalar.vt.parser.set_ascii_batching(false);
            let mut previous = None;
            for (step, limit) in [0, 61, 0, 0, 3, 97, 0, 1, 20].into_iter().enumerate() {
                for t in [&mut fast, &mut scalar] {
                    t.set_history_row_limit(limit);
                }
                let mut packet = String::new();
                let body = "worker returned from a scheduled job and wrote the report";
                for i in 0..rows * 2 + 5 {
                    let n = i + step * 1000;
                    if i == rows + 2 {
                        packet += &format!("{n:08} worker TAIL HAS CHANGED  \r\n");
                    } else if step % 2 == 0 {
                        packet += &format!("{n:08} {body}\r\n");
                    } else {
                        packet += &format!("{body} {n:08}\r\n");
                    }
                }
                packet += "\x1b[3A\x1b[7G\x1b[31mM\x1b[m\x1b[3B\r\x1b[6n";
                let current = fast.frame().unwrap();
                let reference = scalar.frame().unwrap();
                let expected = ordinary_feed(&mut scalar, packet.as_bytes(), now);
                assert_eq!(
                    fast.feed_at(packet.as_bytes(), now).unwrap(),
                    expected.bytes
                );
                assert_plain_scroll_state(&fast, &scalar);
                assert_eq!(fast.transcript_cursor(), scalar.transcript_cursor());
                if let Some((old, expected)) = previous {
                    assert_eq!(old, expected);
                }
                previous = Some((current, reference));
            }
        }
    }
}

#[test]
fn transcript_anchors_follow_wrapped_lines_through_eviction_and_resize() {
    let now = Instant::now();
    for rows in [1, 2, 5, 40] {
        let setup = || {
            let mut t = Terminal::new(rows, 32).unwrap();
            t.enable_grapheme_clusters();
            t.enable_primary_reflow();
            t.observe_command_blocks();
            t.set_history_row_limit(17);
            t.feed(b"before tracking\r\n").unwrap();
            t.track_transcript_rows();
            t
        };
        let (mut fast, mut scalar) = (setup(), setup());
        scalar.vt.parser.set_ascii_batching(false);
        let mut saved = Vec::new();
        for round in 0..12 {
            let input = format!(
                "{round:02} outbound data with spaces   and spill over to the next row  \r\n"
            )
            .repeat(1 + round * 3);
            saved.push(fast.transcript_cursor().unwrap());
            let expected = ordinary_feed(&mut scalar, input.as_bytes(), now);
            assert_eq!(fast.feed_at(input.as_bytes(), now).unwrap(), expected.bytes);
            if round == 4 {
                for t in [&mut fast, &mut scalar] {
                    t.resize(rows, 39).unwrap();
                    t.set_history_row_limit(5);
                }
            }
            assert_plain_scroll_state(&fast, &scalar);
            let extent = fast.history_extent();
            for row in extent.start..extent.end + rows as u64 {
                let point = HistoryAnchor { row, column: 3 };
                let anchor = fast.transcript_source_at(point);
                assert_eq!(anchor, scalar.transcript_source_at(point));
                if let Some(anchor) = anchor {
                    assert_eq!(fast.locate_transcript_source(anchor), Some(point));
                }
            }
            for &anchor in &saved {
                assert_eq!(
                    fast.locate_transcript_source(anchor),
                    scalar.locate_transcript_source(anchor)
                );
            }
        }
        assert_eq!(fast.locate_transcript_source(saved[0]), None);
    }
}

#[test]
fn split_ascii_packets_match_scalar_through_reflow_and_history_eviction() {
    let now = Instant::now();
    for (rows, cols) in [(1, 1), (3, 7), (8, 129), (50, 182), (40, 400), (81, 257)] {
        for tracked in [false, true] {
            let setup = || {
                let mut terminal = Terminal::new_host_viewport(rows, cols).unwrap();
                terminal.enable_grapheme_clusters();
                terminal.enable_underline_colors();
                terminal.set_history_row_limit(9);
                terminal.track_transcript_rows();
                if tracked {
                    terminal.enable_primary_reflow();
                }
                terminal.feed(format!("\x1b[{rows};1H").as_bytes()).unwrap();
                terminal
            };
            let (mut fast, mut scalar) = (setup(), setup());
            scalar.vt.parser.set_ascii_batching(false);
            let mut seed = 0x19d2_7593u32;
            for (step, length) in [
                cols,
                cols * 4 + 7,
                4096,
                4093,
                2 * cols + 1,
                cols / 2,
                4096,
                3 * cols + 5,
                4095,
                4097,
                cols * 2,
            ]
            .into_iter()
            .enumerate()
            {
                let mut part = Vec::new();
                match step {
                    2 => part.extend_from_slice(b"\r\n"),
                    3 => part.extend_from_slice(b"\x1b[6n\x1b[2b"),
                    4 => part.extend_from_slice("界\u{301} ".as_bytes()),
                    5 => part.extend_from_slice(b"\r\x1b[31mred\x1b[m"),
                    6 => part.extend_from_slice(b"\r\n\x1b[4m\x1b[58;5;2m_\x1b[0m"),
                    8 => part.extend_from_slice(b"\r\n\x1b[?7l"),
                    9 => part.extend_from_slice(b"\x1b[?7h\r\n"),
                    _ => {}
                }
                for index in 0..length {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    part.push(if (index + 1) % cols == 0 || seed & 7 == 0 {
                        b' '
                    } else {
                        b'!' + ((seed >> 16) % 94) as u8
                    });
                }
                let before = fast.frame().unwrap();
                let expected = ordinary_feed(&mut scalar, &part, now);
                assert_eq!(fast.feed_at(&part, now).unwrap(), expected.bytes);
                assert_plain_scroll_state(&fast, &scalar);
                assert_eq!(fast.transcript_cursor(), scalar.transcript_cursor());
                let after = fast.frame().unwrap();
                if before.stamp() != after.stamp() {
                    let limits = Limits {
                        max_rows: rows,
                        max_cols: cols,
                        max_cells: rows * cols,
                    };
                    assert_eq!(
                        before
                            .apply(&before.delta_to(&after).unwrap(), limits)
                            .unwrap(),
                        after
                    );
                }
            }
            if cols > 1 && cols < 256 {
                for next in [cols / 2, cols] {
                    fast.resize(rows, next).unwrap();
                    scalar.resize(rows, next).unwrap();
                    assert_plain_scroll_state(&fast, &scalar);
                }
            }
        }
    }
}

#[test]
fn unobserved_bursts_with_mixed_edits_match_scalar_before_and_after_delivery() {
    let now = Instant::now();
    let edits: &[&[u8]] = &[
        b"\x1b[3;9H\x1b[5@XY\x1b[2P\x1b[3X\x1b[6n",
        "\x1b[4;3H\x1b[1;32m状态\x1b[0me\u{301}🙂".as_bytes(),
        b"\x1b[2;7r\x1b[7;4H\x1b[3S\x1b[2T\x1b[r",
        b"\x1b[3;2H\x1b[2L\x1b[4;8H\x1b[M\x1b[K",
        b"\x1b[?1049h\x1b[Halternate\x1b[?1049l\x1b[6n",
        b"\x1b[2;4H\x1b[38;2;23;111;77mRGB\x1b[m\x1b[2b",
        b"\x1b[3;5H\x1b[2K\x1b[2J",
    ];
    for (rows, cols) in [(9, 40), (17, 182), (40, 400)] {
        let new = || {
            let mut term = Terminal::new_host_viewport(rows, cols).unwrap();
            term.enable_grapheme_clusters();
            term.enable_primary_reflow();
            term.enable_device_answers();
            term.enable_underline_colors();
            term.track_transcript_rows();
            term.set_history_row_limit(37);
            term
        };
        let (mut fast, mut slow) = (new(), new());
        slow.vt.parser.set_ascii_batching(false);
        let mut seed = 0x85af_b36du32;
        for (round, edit) in edits.iter().cycle().take(2 * edits.len()).enumerate() {
            let old_frame = fast.frame().unwrap();
            let saved = old_frame
                .rows()
                .iter()
                .map(|r| r.cells.to_vec())
                .collect::<Vec<_>>();
            let mut data = format!("\x1b[{rows};1H").into_bytes();
            for i in 0..2 * rows + 3 {
                let len = match (i + round) % 5 {
                    0 => cols * 2 + 3,
                    1 => cols - 1,
                    2 => cols,
                    _ => 1 + (i * 13) % cols,
                };
                for _ in 0..len {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    data.push(if seed % 11 < 3 {
                        b' '
                    } else {
                        b'!' + ((seed >> 16) % 94) as u8
                    });
                }
                data.extend_from_slice(b"\r\n");
            }
            // Let several generations of physical rows scroll through without
            // a frame read. The first observation follows a non-batched edit.
            let packet = [4096, cols * rows, data.len()][round % 3];
            for chunk in data.chunks(packet).chain(std::iter::once(*edit)) {
                let replies = ordinary_feed(&mut slow, chunk, now);
                assert_eq!(fast.feed_at(chunk, now).unwrap(), replies.bytes);
            }
            assert_plain_scroll_state(&fast, &slow);
            for (row, before) in old_frame.rows().iter().zip(&saved) {
                assert_eq!(row.cells.as_ref(), before);
            }
            if round % 4 == 2 {
                for width in [cols - 3, cols] {
                    fast.resize(rows, width).unwrap();
                    slow.resize(rows, width).unwrap();
                    assert_plain_scroll_state(&fast, &slow);
                }
            }
        }
    }
}

#[test]
fn numbered_screen_refresh_reuses_only_the_printed_prefix() {
    let row =
        |n: usize| format!("{n:04} \x1b[1;38;2;51;122;173m仓库 café e\u{301} 界🙂\x1b[m  done\r\n");
    let table: String = (0..5).map(row).collect();
    let ready = || {
        let mut terminal = Terminal::new(7, 80).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.enable_underline_colors();
        terminal.enable_device_answers();
        terminal.enable_primary_reflow();
        terminal.track_transcript_rows();
        terminal.set_history_row_limit(16);
        terminal
    };
    let mut warm = ready();
    // Each trailing cell and row identity belongs to its original row.
    for index in 1..=5 {
        warm.feed(format!("\x1b[{index};77H!{index}").as_bytes())
            .unwrap();
    }
    warm.feed(b"\x1b[H").unwrap();
    warm.feed(table.as_bytes()).unwrap();
    warm.feed(b"\x1b[H").unwrap();
    let ids = warm.vt.screen.grid.row_ids().to_vec();
    let changed: String = (2000..2005).map(row).collect();
    assert_eq!(
        warm.try_similar_rows(changed.as_bytes(), 0, None),
        changed.len()
    );
    assert_eq!(warm.history_rows(), 0);
    assert_eq!(warm.vt.screen.cursor_row, 5);
    assert_eq!(warm.vt.screen.grid.row_ids(), ids);
    for index in 0..5 {
        let cells = &warm.vt.screen.grid[index];
        assert_eq!(cells[0].character, '2');
        assert_eq!(cells[3].character, char::from(b'0' + index as u8));
        assert_eq!(cells[77].character, char::from(b'1' + index as u8));
    }
    // A changed color, number length, spacing or grapheme stops before
    // the first non-equivalent line. The ordinary dispatcher owns its CRLF.
    for rewrite in [
        row(1).replace("51;", "52;"),
        row(1).replace("0001", "00011"),
        row(1).replace("0001 ", "0001!"),
        row(1).replace("e\u{301}", "e\u{300}"),
    ] {
        warm.feed(b"\x1b[H").unwrap();
        let lines = format!("{}{}{}{}", row(7), row(8), rewrite, row(9));
        assert_eq!(
            warm.try_similar_rows(lines.as_bytes(), 0, None),
            2 * row(0).len()
        );
    }
}

#[test]
fn numbered_refresh_accepts_a_matching_bottom_body_and_keeps_its_tail_live() {
    let table = |rows, suffix: &str| {
        (0..rows)
            .map(|n| {
                format!(
                    "{n:03} \x1b[1;38;2;51;122;173m终端日志仓库构建审查状态数据输出\x1b[m{suffix}"
                )
            })
            .collect::<Vec<_>>()
            .join("\r\n")
    };
    let setup = |rows| {
        let mut t = Terminal::new(rows, 80).unwrap();
        t.enable_grapheme_clusters();
        t.enable_device_answers();
        t.enable_primary_reflow();
        t.track_transcript_rows();
        t.set_history_row_limit(7);
        t
    };
    let now = Instant::now();
    for suffix in ["", "X", " ", "界"] {
        let lines = table(40, suffix);
        let mut direct = setup(40);
        direct.vt.parser.begin_feed();
        assert_eq!(
            direct.try_similar_rows(lines.as_bytes(), 0, None),
            lines.len()
        );
        assert_eq!(direct.vt.screen.cursor_row, 39);
        let mut fast = setup(40);
        let mut slow = setup(40);
        slow.vt.parser.set_ascii_batching(false);
        let repeated = format!("{lines}\x1b[6n\x1b[2b\x1b[H{lines}");
        for packet in [
            repeated.as_bytes(),
            "\u{301}\x1b[2b\x1b[6n".as_bytes(),
            b"\r\n\x1b[H".as_slice(),
        ] {
            let expected = ordinary_feed(&mut slow, packet, now);
            assert_eq!(fast.feed_at(packet, now).unwrap(), expected.bytes);
            assert_plain_scroll_state(&fast, &slow);
        }
    }
    let table = table(4, "X");
    let bottom = table.rfind("003 ").unwrap();
    for cut in bottom..=table.len() {
        let (mut fast, mut slow) = (setup(4), setup(4));
        slow.vt.parser.set_ascii_batching(false);
        let (left, right) = table.as_bytes().split_at(cut);
        for packet in [left, right, "\u{301}\x1b[2b\x1b[6n".as_bytes()] {
            let expected = ordinary_feed(&mut slow, packet, now);
            assert_eq!(fast.feed_at(packet, now).unwrap(), expected.bytes);
            assert_plain_scroll_state(&fast, &slow);
        }
    }
}

#[test]
fn numbered_refresh_matches_scalar_for_every_split_and_mixed_row_state() {
    let now = Instant::now();
    for body in [
        "\x1b[1;38;2;173;122;51mNOTICE\x1b[m completed step in this column",
        "\x1b[1;38;2;51;122;173m倉庫 café e\u{301} 界🙂\x1b[0m",
    ] {
        let table = |base| {
            (base..base + 4)
                .map(|n| format!("{n:04} {body}\r\n"))
                .collect::<String>()
        };
        let repeated = table(1200);
        let setup = format!("{}\x1b[H", table(0));
        for cut in 0..=repeated.len() {
            let create = || {
                let mut t = Terminal::new(6, 64).unwrap();
                t.enable_grapheme_clusters();
                t.enable_underline_colors();
                t.enable_device_answers();
                t.track_transcript_rows();
                t.set_history_row_limit(7);
                if cut % 2 == 0 {
                    t.enable_primary_reflow();
                }
                t
            };
            let (mut fast, mut scalar) = (create(), create());
            scalar.vt.parser.set_ascii_batching(false);
            let split = repeated.as_bytes().split_at(cut);
            for packet in [
                setup.as_bytes(),
                split.0,
                split.1,
                b"\x1b[6n\x1b[2bX\r\n\x1b[2S".as_slice(),
            ] {
                let expected = ordinary_feed(&mut scalar, packet, now);
                assert_eq!(fast.feed_at(packet, now).unwrap(), expected.bytes);
                assert_plain_scroll_state(&fast, &scalar);
            }
        }
        for edit in [
            "\x1b[2;60Hsuffix",
            "\x1b[2;60He\u{301}",
            "\x1b[2;3H\x1b[58;2;11;22;33mred\x1b[m",
            "\x1b[2;46H界",
            "\x1b[2;4r",
            "\x1b[4h",
            "\x1b[?7l",
            "\x1b[?1049h",
            "\x1b]133;C;id=redraw\x07",
        ] {
            let create = || {
                let mut t = Terminal::new(6, 64).unwrap();
                t.enable_grapheme_clusters();
                t.enable_underline_colors();
                t.enable_device_answers();
                t.track_transcript_rows();
                t.set_history_row_limit(7);
                t.observe_command_blocks();
                t
            };
            let (mut fast, mut scalar) = (create(), create());
            scalar.vt.parser.set_ascii_batching(false);
            let input = format!("{edit}\x1b[H{repeated}\x1b[6n\x1b[2bX");
            for packet in [
                setup.as_bytes(),
                input.as_bytes(),
                b"\x1b[?1049l\x1b]133;D;0;id=redraw\x07\x1b[2S".as_slice(),
            ] {
                let expected = ordinary_feed(&mut scalar, packet, now);
                assert_eq!(fast.feed_at(packet, now).unwrap(), expected.bytes);
                assert_plain_scroll_state(&fast, &scalar);
            }
        }
    }
}

#[test]
fn numbered_refresh_never_skips_observed_text_or_a_cursor_report() {
    let mut t = Terminal::new(10, 72).unwrap();
    t.enable_grapheme_clusters();
    t.enable_device_answers();
    t.observe_command_blocks();
    t.feed(b"\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=n;cmdline_url=report\x07")
        .unwrap();
    let mut input = String::new();
    let mut expected = String::new();
    for row in 0..5 {
        input.push_str(&format!(
            "{row:04} \x1b[32mOK\x1b[0m\x20test passed and the worker returned to the queue.\r\n"
        ));
        expected.push_str(&format!(
            "{row:04} OK test passed and the worker returned to the queue.\n"
        ));
    }
    assert_eq!(t.try_similar_rows(input.as_bytes(), 0, None), 0);
    t.feed(input.as_bytes()).unwrap();
    t.feed(b"\x1b]133;D;0;id=n\x07").unwrap();
    let block = t.completed_command_blocks().unwrap().back().unwrap();
    assert_eq!(block.output.as_ref().unwrap(), &expected);
    assert_eq!(
        block.output_source.as_ref().unwrap().bytes.clone().count(),
        input.len()
    );
    t.feed(b"\x1b[H").unwrap();
    let mut reported = input;
    let third = reported.find("0002").unwrap();
    reported.insert_str(third, "\x1b[6n");
    assert_eq!(t.feed(reported.as_bytes()).unwrap(), b"\x1b[3;1R");
}
