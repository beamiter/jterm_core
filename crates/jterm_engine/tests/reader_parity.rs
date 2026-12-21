//! Compare compact text and repaint paths with the published, typed cells.
use jterm_engine::{frame::Limits, terminal::Terminal};

fn verify_visible(t: &Terminal) {
    let frame = t.frame().unwrap();
    let mut expected = String::new();
    for (row, line) in frame.rows().iter().enumerate() {
        if row > 0 {
            expected.push('\n');
        }
        for (col, cell) in line.cells.iter().enumerate() {
            if let Some(cluster) = frame.cluster_text(row, col) {
                expected.push_str(cluster);
            } else {
                expected.push(cell.character);
            }
        }
    }
    assert_eq!(t.visible_text(), expected);
}

#[test]
fn visible_text_tracks_repaint_prefixes_unmodified_suffixes_and_unicode() {
    for width in [31, 32, 33, 63, 64, 65, 120, 400] {
        let mut t = Terminal::new_host_viewport(5, width).unwrap();
        t.enable_grapheme_clusters();
        t.enable_underline_colors();
        for history in [0, 360, 0] {
            t.set_history_row_limit(history);
            for col in [0, 1, 15, 30, 31, 32, 63, 64, 98] {
                let packet = format!(
                    "\x1b[H{}Ā界𠀀e\u{301}\x1b[31m{}\x1b[m\r\n",
                    "a".repeat(col),
                    "b".repeat(71)
                );
                t.feed(packet.as_bytes()).unwrap();
                verify_visible(&t);
            }
            let short = "a".repeat(width.min(65) - 2);
            for _ in 0..4 {
                t.feed(format!("\x1b[H{}", format!("{short}\r\n").repeat(4)).as_bytes())
                    .unwrap();
                verify_visible(&t);
            }
            for packet in [
                b"\x1b[3;2Hx".as_slice(),
                b"\x1b[2;8H\x1b[K",
                b"\x1b[2S",
                b"\x1b[1T",
                b"\x1b[?1049h",
                b"\x1b[?1049l",
            ] {
                t.feed(packet).unwrap();
                verify_visible(&t);
            }
        }
    }
}

#[test]
fn identical_ascii_repaint_keeps_earlier_damage_and_shared_unchanged_rows() {
    let mut t = Terminal::new(6, 80).unwrap();
    t.set_history_row_limit(0);
    let line = "0123456789 abcdefghijklmnopqrstuvwxyz  ";
    let packet = format!("\x1b[H{}", format!("{line}\r\n").repeat(5));
    for _ in 0..3 {
        t.feed(packet.as_bytes()).unwrap();
    }
    let base = t.frame().unwrap();
    // The suffix was written since the last frame. No number of subsequent
    // identical prefix writes may suppress the pending cell change.
    t.feed(b"\x1b[3;73HX").unwrap();
    for _ in 0..4 {
        t.feed(packet.as_bytes()).unwrap();
    }
    let next = t.frame().unwrap();
    assert_eq!(base.changed_row_indices(&next).unwrap(), [2]);
    assert_eq!(next.rows()[2].cells[72].character, 'X');
    for row in [0, 1, 3, 4, 5] {
        assert!(base.shares_row_paint_with(row, &next, row));
    }
    let limits = Limits {
        max_rows: 6,
        max_cols: 80,
        max_cells: 480,
    };
    assert_eq!(
        base.apply(&base.delta_to(&next).unwrap(), limits).unwrap(),
        next
    );
    verify_visible(&t);
    t.feed(packet.as_bytes()).unwrap();
    let same = t.frame().unwrap();
    assert!(same.stamp().revision > next.stamp().revision);
    assert!(next.delta_to(&same).unwrap().rows.is_empty());
    t.feed(b"\x1b[6;1H\n").unwrap();
    verify_visible(&t);
    assert_eq!(t.frame().unwrap().rows()[1].cells[72].character, 'X');
}

#[test]
fn raw_history_text_agrees_with_selection_and_exact_byte_limits() {
    for tracked in [false, true] {
        let mut t = Terminal::new(3, 100).unwrap();
        if tracked {
            t.enable_primary_reflow();
        }
        t.enable_grapheme_clusters();
        t.enable_underline_colors();
        t.enable_hyperlinks(|_, _| true);
        let rows = [
            "",
            "abc   ",
            "  ",
            "éŐ中文𠀀  ",
            "a\tbb\t",
            "\x1b[31mhello     \x1b[m",
            "\x1b[4;58;5;66merror: \x1b[0mtest  ",
            " \u{301}A \u{302}",
            "\x1b]8;;https://example.test/a\x07link\x1b]8;;\x07",
            "\x1b[38;2;183;112;9m界👩\u{200d}💻\x1b[m",
            "one\x1b[40Gx\x1b[K",
            "empty suffix\x1b[45G   ",
            "trail   \x1b[24G\x1b[44m\x1b[K\x1b[m",
            "",
            "",
        ];
        for row in rows {
            t.feed(format!("{row}\r\n").as_bytes()).unwrap();
        }
        t.feed("界".repeat(72).as_bytes()).unwrap();
        t.feed(b"\r\nend\r\n\r\n").unwrap();
        for offset in 0..=t.history_rows() {
            for size in 1..=t.history_rows() + 1 {
                let page = t.history_page(offset, size).unwrap();
                let expected = page.selection_text(0, 0, page.row_count, 0).unwrap();
                assert_eq!(page.text, expected, "{tracked} {offset} {size}");
                let _ = page.copy_offsets_utf16().unwrap();
                let len = expected.len();
                assert_eq!(
                    t.history_page_with_text_limit(offset, size, len)
                        .unwrap()
                        .unwrap()
                        .text,
                    expected
                );
                if len > 0 {
                    assert!(t
                        .history_page_with_text_limit(offset, size, len - 1)
                        .unwrap()
                        .is_none());
                }
            }
        }
    }
}

#[test]
fn raw_history_matches_known_unicode_rows_after_eviction_and_resize() {
    fn line(index: usize) -> String {
        format!("ARCH-{index:03} 界 e\u{301} 👩\u{200d}💻")
    }

    for tracked in [false, true] {
        let mut t = Terminal::new(4, 52).unwrap();
        if tracked {
            t.enable_primary_reflow();
        }
        t.enable_grapheme_clusters();
        t.set_history_row_limit(8);
        for index in 0..48 {
            t.feed(format!("{}\r\n", line(index)).as_bytes()).unwrap();
        }
        for width in [52, 31, 52] {
            t.resize(4, width).unwrap();
            assert_eq!(t.history_rows(), 8, "{tracked} {width}");
            for offset in 0..8 {
                for size in 1..=8 {
                    let end = 45_usize - offset;
                    let start = end.saturating_sub(size).max(37);
                    let expected = (start..end).map(line).collect::<Vec<_>>().join("\n");
                    let page = t.history_page(offset, size).unwrap();
                    assert_eq!(page.text, expected, "{tracked} {width} {offset} {size}");
                    assert_eq!(
                        page.selection_text(0, 0, page.row_count, 0).unwrap(),
                        expected
                    );
                    assert!(
                        t.history_page_with_text_limit(offset, size, expected.len() - 1)
                            .unwrap()
                            .is_none()
                    );
                    assert_eq!(
                        t.history_page_with_text_limit(offset, size, expected.len())
                            .unwrap()
                            .unwrap()
                            .text,
                        expected
                    );
                }
            }
        }
    }
}
