use jterm_engine::{
    frame::{CellFrame, Limits},
    terminal::Terminal,
    Color,
};

const URL: &str = "https://example.test/wide-edit";
const TEXT: &str = "界👩\u{200d}💻e\u{301}";
const EMOJI: &str = "👩\u{200d}💻";
const COMBINING: &str = "e\u{301}";

fn fixture() -> Terminal {
    let mut terminal = Terminal::new(3, 12).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal.enable_hyperlinks(|_, uri| uri == URL);
    let seed = format!(
        "A\x1b[31;44;4;58:2::1:2:3m\x1b]8;;{URL}\x07{TEXT}\x1b]8;;\x07\x1b[0m B\x1b[2;1HGUARD"
    );
    terminal.feed(seed.as_bytes()).unwrap();
    terminal
}

fn row_text(frame: &CellFrame, row: usize) -> String {
    frame.rows()[row]
        .cells
        .iter()
        .map(|cell| cell.character)
        .collect()
}

fn assert_annotated_row(
    frame: &CellFrame,
    line: &str,
    heads: [Option<usize>; 3],
    rectangular_paint: Option<(usize, usize)>,
    context: &str,
) {
    assert_eq!(row_text(frame, 0), line, "{context}");
    let [cjk, emoji, combining] = heads;
    for (column, cell) in frame.rows()[0].cells.iter().enumerate() {
        let wide_head = cjk == Some(column) || emoji == Some(column);
        let wide_tail = cjk.is_some_and(|head| head + 1 == column)
            || emoji.is_some_and(|head| head + 1 == column);
        let retained = wide_head || wide_tail || combining == Some(column);
        let filled = rectangular_paint.is_some_and(|(target, _)| column == target);
        let clipped = rectangular_paint.is_some_and(|(_, partner)| column == partner);
        let cluster = if emoji == Some(column) {
            Some(EMOJI)
        } else if combining == Some(column) {
            Some(COMBINING)
        } else {
            None
        };
        assert_eq!(cell.flags.wide(), wide_head, "{context} {column}");
        assert_eq!(
            cell.flags.wide_continuation(),
            wide_tail,
            "{context} {column}"
        );
        assert_eq!(frame.cluster_text(0, column), cluster, "{context} {column}");
        assert_eq!(
            frame.hyperlink_target(cell.hyperlink_id),
            retained.then_some(URL),
            "{context} {column}"
        );
        assert_eq!(
            frame.underline_color(0, column),
            (retained || clipped).then_some(Color::Rgb(1, 2, 3)),
            "{context} {column}"
        );
        let colors = if retained || filled || clipped {
            (Color::Red, Color::Blue)
        } else {
            (Color::Default, Color::Default)
        };
        assert_eq!(
            (cell.foreground, cell.background),
            colors,
            "{context} {column}"
        );
        if !retained {
            assert!(cell.hyperlink_id.is_none(), "{context} {column}");
        }
    }
}

fn assert_archive_copy(terminal: &mut Terminal, expected: &str) {
    terminal.feed(b"\x1b[3;1H\n").unwrap();
    assert_eq!(terminal.history_rows(), 1);
    assert_eq!(
        terminal
            .history_page(0, 1)
            .unwrap()
            .selection_text(0, 0, 1, 0)
            .unwrap(),
        expected
    );
}

#[test]
fn uni004_hosted_wide_edit_repairs_cells_annotations_and_copy() {
    // Physical row text contains a blank at each wide continuation. The separately
    // specified copied text omits that continuation and expands grapheme heads.
    let vectors = [
        (
            "head overwrite",
            "\x1b[1;2HX",
            "AX 👩 e B    ",
            [None, Some(3), Some(5)],
            "AX 👩\u{200d}💻e\u{301} B",
        ),
        (
            "tail overwrite",
            "\x1b[1;3HY",
            "A Y👩 e B    ",
            [None, Some(3), Some(5)],
            "A Y👩\u{200d}💻e\u{301} B",
        ),
        (
            "adjacent overwrite",
            "\x1b[1;7HZ",
            "A界 👩 eZB    ",
            [Some(1), Some(3), Some(5)],
            "A界👩\u{200d}💻e\u{301}ZB",
        ),
        (
            "head insertion",
            "\x1b[1;2H\x1b[@",
            "A 界 👩 e B   ",
            [Some(2), Some(4), Some(6)],
            "A 界👩\u{200d}💻e\u{301} B",
        ),
        (
            "tail insertion",
            "\x1b[1;3H\x1b[@",
            "A   👩 e B   ",
            [None, Some(4), Some(6)],
            "A   👩\u{200d}💻e\u{301} B",
        ),
        (
            "adjacent insertion",
            "\x1b[1;7H\x1b[@",
            "A界 👩 e  B   ",
            [Some(1), Some(3), Some(5)],
            "A界👩\u{200d}💻e\u{301}  B",
        ),
        (
            "head deletion",
            "\x1b[1;2H\x1b[P",
            "A 👩 e B     ",
            [None, Some(2), Some(4)],
            "A 👩\u{200d}💻e\u{301} B",
        ),
        (
            "tail deletion",
            "\x1b[1;3H\x1b[P",
            "A 👩 e B     ",
            [None, Some(2), Some(4)],
            "A 👩\u{200d}💻e\u{301} B",
        ),
        (
            "adjacent deletion",
            "\x1b[1;7H\x1b[P",
            "A界 👩 eB     ",
            [Some(1), Some(3), Some(5)],
            "A界👩\u{200d}💻e\u{301}B",
        ),
        (
            "rectangular tail fill",
            "\x1b[88;1;5;1;5$x",
            "A界  Xe B    ",
            [Some(1), None, Some(5)],
            "A界 Xe\u{301} B",
        ),
        (
            "rectangular head fill",
            "\x1b[88;1;2;1;2$x",
            "AX 👩 e B    ",
            [None, Some(3), Some(5)],
            "AX 👩\u{200d}💻e\u{301} B",
        ),
        (
            "rectangular adjacent fill",
            "\x1b[88;1;7;1;7$x",
            "A界 👩 eXB    ",
            [Some(1), Some(3), Some(5)],
            "A界👩\u{200d}💻e\u{301}XB",
        ),
        (
            "horizontal left scroll",
            "\x1b[2 @",
            " 👩 e B      ",
            [None, Some(1), Some(3)],
            " 👩\u{200d}💻e\u{301} B",
        ),
        (
            "horizontal right scroll",
            "\x1b[2 A",
            "  A界 👩 e B  ",
            [Some(3), Some(5), Some(7)],
            "  A界👩\u{200d}💻e\u{301} B",
        ),
    ];
    for (name, packet, line, heads, copy) in vectors {
        // A default rectangle pen preserves both colors. The clipped
        // partner also keeps its original underline paint.
        let rectangular_paint = match name {
            "rectangular tail fill" => Some((4, 3)),
            "rectangular head fill" => Some((1, 2)),
            _ => None,
        };
        for cut in 0..=packet.len() {
            let mut terminal = fixture();
            let old = terminal.frame().unwrap();
            let packet = packet.as_bytes();
            terminal.feed(&packet[..cut]).unwrap();
            terminal.feed(&packet[cut..]).unwrap();
            let current = terminal.frame().unwrap();
            assert_annotated_row(&current, line, heads, rectangular_paint, name);
            match name {
                "horizontal left scroll" => assert_eq!(row_text(&current, 1), "ARD         "),
                "horizontal right scroll" => assert_eq!(row_text(&current, 1), "  GUARD     "),
                _ => assert_eq!(current.rows()[1], old.rows()[1], "{name}"),
            }
            let limits = Limits {
                max_rows: 3,
                max_cols: 12,
                max_cells: 36,
            };
            assert_eq!(
                old.apply(&old.delta_to(&current).unwrap(), limits).unwrap(),
                current
            );
            assert_annotated_row(
                &old,
                "A界 👩 e B    ",
                [Some(1), Some(3), Some(5)],
                None,
                "retained old frame",
            );
            assert_archive_copy(&mut terminal, copy);
        }
    }
}

#[test]
fn uni004_hosted_resize_removes_truncated_grapheme_and_its_resources() {
    let mut terminal = fixture();
    terminal.resize(3, 4).unwrap();
    let narrow = terminal.frame().unwrap();
    assert_annotated_row(&narrow, "A界  ", [Some(1), None, None], None, "narrow");
    terminal.resize(3, 12).unwrap();
    assert_annotated_row(
        &terminal.frame().unwrap(),
        "A界          ",
        [Some(1), None, None],
        None,
        "expanded",
    );
    assert_archive_copy(&mut terminal, "A界");
}
