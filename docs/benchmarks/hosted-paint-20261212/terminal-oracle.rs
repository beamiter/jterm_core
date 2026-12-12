fn r4_compare_terminals(a: &Terminal, b: &Terminal) {
    let x = a.frame().unwrap();
    let y = b.frame().unwrap();
    assert_eq!(x.stamp(), y.stamp());
    assert_eq!(x.cols(), y.cols());
    assert_eq!(x.cursor(), y.cursor());
    assert_eq!(x.paint_colors(), y.paint_colors());
    for (row, (left, right)) in x.rows().iter().zip(y.rows()).enumerate() {
        assert_eq!(left.wrapped, right.wrapped, "wrap row {row}");
        for (column, (left, right)) in left.cells.iter().zip(right.cells.iter()).enumerate() {
            assert_eq!(left, right, "cell {row}:{column}");
        }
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
    assert!(x == y, "remaining full-frame metadata differs");
    assert_eq!(a.history_extent(), b.history_extent());
    assert_eq!(a.history_retained_bytes(), b.history_retained_bytes());
    assert_eq!(a.transcript_cursor(), b.transcript_cursor());
    assert_eq!(a.unsupported_events(), b.unsupported_events());
    assert_eq!(a.vt.screen.current_fg, b.vt.screen.current_fg);
    assert_eq!(a.vt.screen.current_bg, b.vt.screen.current_bg);
    assert_eq!(a.vt.screen.current_flags, b.vt.screen.current_flags);
    assert_eq!(a.vt.screen.last_printed_char, b.vt.screen.last_printed_char);
    assert_eq!(a.command_running(), b.command_running());
    let mut x = Vec::new();
    let mut y = Vec::new();
    a.write_retained_text(&mut x).unwrap();
    b.write_retained_text(&mut y).unwrap();
    assert_eq!(x, y);
    for (x, y) in a.history.iter().zip(b.history.iter()) {
        assert_eq!(x.decompress(), y.decompress());
        assert_eq!(x.search_text(), y.search_text());
        assert_eq!(x.raw_row_id(), y.raw_row_id());
        assert_eq!(
            format!("{:?}", x.row_annotations()),
            format!("{:?}", y.row_annotations())
        );
        assert_eq!(x.underline_color_runs(), y.underline_color_runs());
    }
    if a.history_rows() == 0 {
        return;
    }
    let count = a.history_rows().min(12);
    for offset in [0, (a.history_rows() - count) / 2, a.history_rows() - count] {
        let x = a.history_page(offset, count).unwrap();
        let y = b.history_page(offset, count).unwrap();
        assert_eq!(x.text, y.text);
        assert_eq!(x.paint_colors(), y.paint_colors());
        assert_eq!(
            x.copy_offsets_utf16().unwrap(),
            y.copy_offsets_utf16().unwrap()
        );
        assert_eq!(
            x.selection_text(0, 0, count, 0),
            y.selection_text(0, 0, count, 0)
        );
        let width = x.row(0).unwrap().cells.len();
        for col in [0, 1, 2, 7, 9, 15, 19, width - 1, width] {
            if col > width {
                continue;
            }
            assert_eq!(
                x.selection_text(0, col, 0, width),
                y.selection_text(0, col, 0, width)
            );
        }
    }
    let x = a.history_layout_for_viewport().unwrap();
    let y = b.history_layout_for_viewport().unwrap();
    assert_eq!(x.len(), y.len());
    for first in [0, x.len() / 2] {
        let n = (x.len() - first).min(12);
        if n == 0 {
            continue;
        }
        let x = a.projected_history_viewport_rows(&x, first, n).unwrap();
        let y = b.projected_history_viewport_rows(&y, first, n).unwrap();
        assert_eq!(x.selection_text(0, 0, n, 0), y.selection_text(0, 0, n, 0));
        assert_eq!(
            x.copy_offsets_utf16().unwrap(),
            y.copy_offsets_utf16().unwrap()
        );
        for row in 0..n {
            assert_eq!(x.row(row), y.row(row));
        }
    }
}

fn r4_feed_three(a: &mut Terminal, b: &mut Terminal, c: &mut Terminal, bytes: &[u8], now: Instant) {
    let before = a.frame().unwrap();
    b.frame().unwrap();
    c.frame().unwrap();
    let expected = ordinary_feed(b, bytes, now);
    assert_eq!(a.feed_at(bytes, now).unwrap(), expected.bytes);
    crate::screen::REVIEW_R4_COLD_ARCHIVE.with(|flag| flag.set(true));
    let actual = c.feed_at(bytes, now);
    crate::screen::REVIEW_R4_COLD_ARCHIVE.with(|flag| flag.set(false));
    assert_eq!(actual.unwrap(), expected.bytes);
    r4_compare_terminals(a, b);
    r4_compare_terminals(a, c);
    let after = a.frame().unwrap();
    if before.stamp().layout == after.stamp().layout
        && before.stamp().screen == after.stamp().screen
        && before.stamp().revision < after.stamp().revision
    {
        let delta = before.delta_to(&after).unwrap();
        assert_eq!(
            before
                .apply(
                    &delta,
                    crate::frame::Limits {
                        max_rows: 128,
                        max_cols: 400,
                        max_cells: 51200
                    }
                )
                .unwrap(),
            after
        );
    }
}

fn r4_rows(first: usize, count: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    for n in first..first + count {
        let tail = ["一丁七万", "丈三上下", "不与丑专", "且世丘丙"][n % 4];
        bytes.extend(format!("\x1b[38;2;13;79;211;48;2;7;11;19m{n:04} warm archive Unicode columns \x1b[m\x1b[38;2;7;11;19m{tail}\x1b[m\r\n").as_bytes());
    }
    bytes
}

#[test]
fn r4_hot_cold_scalar_theme_resize_and_selection_matrix() {
    let now = Instant::now();
    let operations: [&[u8]; 10] = [
        b"\x1b[6;3H\x1b[38;2;199;3;101mZ\x1b[m",
        b"\x1b[6;2;8;50;7$r",
        b"\x1b[88;6;1;8;32$x",
        b"\x1b[6;1;8;20;1;2;7;1$v",
        b"\x1b[6;2H\x1b[3@\x1b[2P\x1b[?0K",
        b"\x1b]4;2;rgb:12/34/56\x07\x1b]10;rgb:dc/ba/98\x07\x1b]11;rgb:11/22/33\x07\x1b[?5h\x1b[6n",
        b"\x1b[?5l\x1b]104;2\x07\x1b[58;2;21;43;65m\x1b[4:3m\x1b[6;8Hmark\x1b[m",
        "\x1b[?1049h👩🏽‍🔬 e\u{301} │ 界\x1b[6n\x1b[?1049l".as_bytes(),
        "\x1b[6;8H e\u{301} 1\u{fe0f}\u{20e3} 👩🏽‍💻\x1b[6n".as_bytes(),
        b"\x1b[3J\x1b]133;D;0;id=r4\x07\x1b[6n",
    ];
    for reflow in [false, true] {
        for limit in [2, 31, 128] {
            for observer in 0..3 {
                let setup = || {
                    let mut t = Terminal::new(9, 120).unwrap();
                    t.enable_grapheme_clusters();
                    t.enable_underline_colors();
                    t.enable_hosted_device_answers();
                    t.enable_hyperlinks(|_, _| true);
                    t.set_history_row_limit(limit);
                    t.track_transcript_rows();
                    t.set_color_defaults(TerminalDefaultColors::default());
                    if reflow {
                        t.enable_primary_reflow();
                    } else {
                        t.enable_history_preserving_resize();
                    }
                    if observer != 0 {
                        t.observe_command_blocks();
                    }
                    t.feed(b"\x1b[9H").unwrap();
                    t
                };
                let (mut a, mut b, mut c) = (setup(), setup(), setup());
                b.vt.parser.set_ascii_batching(false);
                if observer == 2 {
                    r4_feed_three(
                        &mut a,
                        &mut b,
                        &mut c,
                        b"\x1b]133;A\x07\x1b]133;B\x07\x1b]133;C;id=r4;cmdline_url=r4\x07",
                        now,
                    );
                }
                r4_feed_three(&mut a, &mut b, &mut c, &r4_rows(0, 96), now);
                for (step, op) in operations.iter().enumerate() {
                    eprintln!("case reflow={reflow} limit={limit} observer={observer} step={step}");
                    let old_page = a.history_page(0, a.history_rows().min(12)).unwrap();
                    let old_text = old_page
                        .selection_text(0, 0, old_page.row_count, 0)
                        .unwrap();
                    r4_feed_three(&mut a, &mut b, &mut c, op, now);
                    if step == 2 {
                        let before = a.frame().unwrap();
                        for t in [&mut a, &mut b, &mut c] {
                            assert!(t
                                .resize_with(7, 31, || Err("review rejects PTY resize".into()))
                                .is_err());
                        }
                        assert_eq!(a.frame().unwrap(), before);
                        r4_compare_terminals(&a, &b);
                        r4_compare_terminals(&a, &c);
                    }
                    if step == 4 || step == 7 {
                        for (rows, cols) in [(6, 31), (12, 120)] {
                            a.resize(rows, cols).unwrap();
                            b.resize(rows, cols).unwrap();
                            crate::screen::REVIEW_R4_COLD_ARCHIVE.with(|flag| flag.set(true));
                            c.resize(rows, cols).unwrap();
                            crate::screen::REVIEW_R4_COLD_ARCHIVE.with(|flag| flag.set(false));
                            r4_compare_terminals(&a, &b);
                            r4_compare_terminals(&a, &c);
                        }
                    }
                    assert_eq!(
                        old_page
                            .selection_text(0, 0, old_page.row_count, 0)
                            .unwrap(),
                        old_text
                    );
                    r4_feed_three(&mut a, &mut b, &mut c, &r4_rows(200 + step * 40, 32), now);
                }
            }
        }
    }
}
