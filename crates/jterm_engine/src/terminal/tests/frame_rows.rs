use super::*;

fn verify_update(old: &CellFrame, new: &CellFrame) {
    let delta = old.delta_to(new).unwrap();
    let actual = old.changed_row_indices(new).unwrap();
    assert_eq!(
        actual,
        delta.rows.iter().map(|(i, _)| *i).collect::<Vec<_>>()
    );
    let limits = Limits {
        max_rows: 128,
        max_cols: 400,
        max_cells: 128 * 400,
    };
    assert_eq!(old.apply(&delta, limits).unwrap(), *new);
}

#[test]
fn frame_identical_cells_keep_independent_clusters_and_underline_colors() {
    for capture_blank in [false, true] {
        let mut t = Terminal::new(12, 90).unwrap();
        t.enable_underline_colors();
        t.enable_grapheme_clusters();
        let blank = capture_blank.then(|| t.frame().unwrap());
        let accents = ["e\u{301}", "e\u{300}"];
        for row in 0..12 {
            t.feed(
                format!(
                    "\x1b[{};1H\x1b[4;58;5;{}m{}\x1b[m",
                    row + 1,
                    row + 8,
                    accents[row % 2]
                )
                .as_bytes(),
            )
            .unwrap();
        }
        let before = t.frame().unwrap();
        if let Some(blank) = &blank {
            verify_update(blank, &before);
            assert!(blank.rows().iter().all(|row| row.cells[0].character == ' '));
        }
        for row in 0..12 {
            assert!(Arc::ptr_eq(
                &before.rows()[0].cells,
                &before.rows()[row].cells
            ));
            assert_eq!(before.cluster_text(row, 0), Some(accents[row % 2]));
            assert_eq!(
                before.underline_color(row, 0),
                Some(Color::Indexed((row + 8) as u8))
            );
        }
        t.feed(b"\r\n").unwrap();
        let moved = t.frame().unwrap();
        verify_update(&before, &moved);
        assert_eq!(
            before.changed_row_indices(&moved).unwrap(),
            (0..12).collect::<Vec<_>>()
        );
        for row in 0..11 {
            assert_eq!(moved.cluster_text(row, 0), Some(accents[1 - row % 2]));
            assert_eq!(
                moved.underline_color(row, 0),
                Some(Color::Indexed((row + 9) as u8))
            );
            assert!(!before.shares_row_paint_with(row, &moved, row));
            assert!(before.shares_row_paint_with(row + 1, &moved, row));
        }
        t.feed(b"\x1b[4;1HZ").unwrap();
        let after = t.frame().unwrap();
        verify_update(&moved, &after);
        verify_update(&before, &after);
        assert_eq!(moved.changed_row_indices(&after).unwrap(), vec![3]);
        assert_eq!(before.cluster_text(3, 0), Some(accents[1]));
        assert_eq!(moved.cluster_text(3, 0), Some(accents[0]));
        assert_eq!(after.cluster_text(3, 0), None);
        assert_eq!(after.rows()[3].cells[0].character, 'Z');
    }
}

#[test]
fn frame_row_sharing_handles_moving_columns_and_nondefault_cells() {
    let mut t = Terminal::new_host_viewport(12, 400).unwrap();
    t.enable_grapheme_clusters();
    t.enable_hyperlinks(|_, _| true);
    let body = "q".repeat(399);
    let initial = (1..=12)
        .map(|row| format!("\x1b[{row};1H{body}"))
        .collect::<String>();
    t.feed(initial.as_bytes()).unwrap();
    let first = t.frame().unwrap();
    assert!(first
        .rows()
        .iter()
        .all(|r| Arc::ptr_eq(&r.cells, &first.rows()[0].cells)));
    let mut before = first.clone();
    for step in 0..13 {
        let mut packet = String::new();
        for row in 1..=12 {
            let column = 1 + (step * 73 + row * 37) % 399;
            let value = match (row + step) % 5 {
                0 => "\x1b[31mq\x1b[m",
                1 => "\x1b[38;2;3;4;5mq\x1b[m",
                2 => "\x1b[48;5;45mq\x1b[m",
                3 => "\x1b]8;;https://example.org/one\x07q\x1b]8;;\x07",
                _ => "Z",
            };
            packet += &format!("\x1b[{row};{column}H{value}");
        }
        t.feed(packet.as_bytes()).unwrap();
        let after = t.frame().unwrap();
        verify_update(&before, &after);
        assert_eq!(
            before.changed_row_indices(&after).unwrap(),
            (0..12).collect::<Vec<_>>()
        );
        for (i, row) in after.rows().iter().enumerate() {
            assert_eq!(row.cells.as_ref(), &t.vt.screen.grid[i]);
            assert!(!Arc::ptr_eq(&row.cells, &first.rows()[i].cells));
        }
        before = after;
    }
    assert!(first.rows().iter().all(|r| r.cells[..399]
        .iter()
        .all(|c| c.character == 'q' && c.foreground == Color::Default)));
}

#[test]
fn equal_underline_runs_share_storage_across_edits_and_scrolls() {
    for count in [1, 4, 12] {
        let mut t = Terminal::new(3, 40).unwrap();
        t.enable_underline_colors();
        let line = |glyph: char| {
            let mut text = String::new();
            for run in 0..count {
                text.push_str(&format!("\x1b[4;58;5;{}m{glyph}", 32 + run));
            }
            text + "\x1b[m"
        };
        t.feed(format!("{}\r\n{}\r\n{}", line('a'), line('b'), line('c')).as_bytes())
            .unwrap();
        let first = t.frame().unwrap();
        let original = first.underline_row(0).unwrap();
        assert_eq!(original.len(), count);
        for row in [1, 2] {
            assert!(Arc::ptr_eq(original, first.underline_row(row).unwrap()));
            assert_ne!(first.rows()[0].cells, first.rows()[row].cells);
        }

        // Only the last run differs. It must not mutate the retained slice.
        t.feed(format!("\x1b[2;{count}H\x1b[4;58;5;99mb\x1b[m").as_bytes())
            .unwrap();
        let edited = t.frame().unwrap();
        verify_update(&first, &edited);
        assert_eq!(
            edited.underline_color(1, count - 1),
            Some(Color::Indexed(99))
        );
        assert_eq!(
            first.underline_color(1, count - 1),
            Some(Color::Indexed(31 + count as u8))
        );
        assert_eq!(first.changed_row_indices(&edited).unwrap(), vec![1]);

        t.feed(format!("\x1b[3;1H\r\n{}", line('d')).as_bytes())
            .unwrap();
        let scrolled = t.frame().unwrap();
        verify_update(&edited, &scrolled);
        assert_eq!(
            scrolled.underline_color(0, count - 1),
            Some(Color::Indexed(99))
        );
        assert!(Arc::ptr_eq(original, scrolled.underline_row(1).unwrap()));
        assert!(Arc::ptr_eq(original, scrolled.underline_row(2).unwrap()));

        t.feed(b"\x1b[2J").unwrap();
        let cleared = t.frame().unwrap();
        verify_update(&scrolled, &cleared);
        assert!(cleared.shared_underline_rows().is_none());
        assert_eq!(scrolled.underline_color_runs(2).len(), count);
    }
}
