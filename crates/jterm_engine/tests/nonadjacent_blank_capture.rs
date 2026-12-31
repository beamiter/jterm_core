use jterm_engine::{frame::Limits, terminal::Terminal, TerminalCell};
use std::sync::Arc;

#[test]
fn disjoint_blank_rows_share_cells_but_not_written_or_styled_spaces() {
    let mut terminal = Terminal::new(8, 64).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal
        .feed(b"\x1b[2;1Htext\x1b[4;1H\x1b[41m \x1b[0m\x1b[6;1H \x1b[8;1H")
        .unwrap();
    let first = terminal.frame().unwrap();
    for index in [2, 4, 6, 7] {
        assert!(
            Arc::ptr_eq(&first.rows()[0].cells, &first.rows()[index].cells),
            "row {index}"
        );
    }
    for index in [1, 3, 5] {
        assert!(
            !Arc::ptr_eq(&first.rows()[0].cells, &first.rows()[index].cells),
            "row {index}"
        );
        assert!(first.rows()[index]
            .cells
            .iter()
            .any(|c| *c != TerminalCell::default()));
    }
    let saved: Vec<Vec<TerminalCell>> = first.rows().iter().map(|row| row.cells.to_vec()).collect();
    terminal
        .feed("\x1b[3;1H界e\u{301}\x1b[7;1Hnext".as_bytes())
        .unwrap();
    let next = terminal.frame().unwrap();
    let limits = Limits {
        max_rows: 8,
        max_cols: 64,
        max_cells: 512,
    };
    assert_eq!(
        first
            .apply(&first.delta_to(&next).unwrap(), limits)
            .unwrap(),
        next
    );
    assert!(first
        .rows()
        .iter()
        .zip(&saved)
        .all(|(row, previous)| row.cells.as_ref() == previous.as_slice()));
    for index in [0, 2, 4, 6, 7] {
        assert!(first.rows()[index]
            .cells
            .iter()
            .all(|c| *c == TerminalCell::default()));
    }
    assert!(!Arc::ptr_eq(&first.rows()[2].cells, &next.rows()[2].cells));
    assert!(!Arc::ptr_eq(&first.rows()[6].cells, &next.rows()[6].cells));
    assert_eq!(next.rows()[2].cells[0].character, '界');
    assert!(next.rows()[2].cells[1].flags.wide_continuation());
    assert_eq!(next.row_clusters(2).next(), Some((2, "e\u{301}")));

    terminal.feed(b"\x1b[3;1H\x1b[2K\x1b[7;1H\x1b[2K").unwrap();
    let cleared = terminal.frame().unwrap();
    for row in [2, 6] {
        assert!(cleared.rows()[row]
            .cells
            .iter()
            .all(|c| *c == TerminalCell::default()));
    }
    // A complete default erase certifies zero bounds (a partial erase
    // may retain a conservative, nonzero bound).
    terminal.feed(b"\x1b[2J").unwrap();
    let full_clear = terminal.frame().unwrap();
    for row in [1, 3, 5] {
        assert!(Arc::ptr_eq(
            &first.rows()[0].cells,
            &full_clear.rows()[row].cells
        ));
    }
    terminal.resize(8, 80).unwrap();
    let resized = terminal.frame().unwrap();
    assert_eq!(resized.cols(), 80);
    assert_eq!(first.cols(), 64);
    assert!(first
        .rows()
        .iter()
        .zip(&saved)
        .all(|(row, previous)| row.cells.as_ref() == previous.as_slice()));
    assert!(resized.rows().iter().all(|row| row.cells.len() == 80));
}

#[test]
fn blank_cache_keeps_screen_stamps_and_old_widths_independent() {
    use jterm_engine::frame::Screen;
    let mut t = Terminal::new(6, 40).unwrap();
    t.enable_grapheme_clusters();
    t.feed(b"\x1b[2;1Hprimary").unwrap();
    let primary = t.frame().unwrap();
    t.feed(b"\x1b[?1049h\x1b[2;1Halternate").unwrap();
    let alternate = t.frame().unwrap();
    assert_eq!(primary.stamp().screen, Screen::Primary);
    assert_eq!(alternate.stamp().screen, Screen::Alternate);
    assert!(primary.delta_to(&alternate).is_err());
    assert_eq!(primary.rows()[1].cells[0].character, 'p');
    assert_eq!(alternate.rows()[1].cells[0].character, 'a');
    assert_eq!(
        primary.rows()[0].cells.as_ref(),
        alternate.rows()[0].cells.as_ref()
    );
    t.feed(b"\x1b[?1049l").unwrap();
    let restored = t.frame().unwrap();
    assert_eq!(restored.stamp().screen, Screen::Primary);
    assert_eq!(restored.rows()[1].cells, primary.rows()[1].cells);
    t.resize(6, 80).unwrap();
    let wide = t.frame().unwrap();
    assert_eq!(wide.cols(), 80);
    assert!(wide.rows().iter().all(|row| row.cells.len() == 80));
    assert_eq!(primary.cols(), 40);
    assert_eq!(alternate.cols(), 40);
    assert_eq!(primary.rows()[1].cells[0].character, 'p');
    assert_eq!(alternate.rows()[1].cells[0].character, 'a');
}
