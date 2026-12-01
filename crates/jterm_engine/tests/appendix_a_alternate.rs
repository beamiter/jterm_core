use jterm_engine::{frame::Screen, terminal::Terminal, Color};

fn position_and_keyboard(terminal: &mut Terminal, expected: &[u8]) {
    assert_eq!(terminal.feed(b"\x1b[6n\x1b[?u").unwrap(), expected);
}

fn assert_primary_archive(terminal: &Terminal) {
    assert_eq!(terminal.history_extent(), 0..1);
    let page = terminal.history_page(0, 1).unwrap();
    assert_eq!(page.selection_text(0, 0, 1, 0).unwrap(), "ARCHIVED");
}

#[test]
fn vt005_hosted_alternate_resize_and_soft_reset_preserve_primary_history() {
    for reflow_primary in [false, true] {
        let mut terminal = Terminal::new(5, 12).unwrap();
        terminal.enable_native_keyboard_reporting();
        if reflow_primary {
            terminal.enable_primary_reflow();
        }
        terminal
            .feed(b"ARCHIVED\x1b[5;1H\n\x1b[2;2HMAIN\x1b[3;6H\x1b[>1u")
            .unwrap();
        assert_primary_archive(&terminal);
        let retained_history = terminal.history_retained_bytes();
        assert!(retained_history > 0);

        terminal
            .feed(b"\x1b[?1049h\x1b[>8u\x1b[H\x1b[48;2;23;53;211m   \x1b[0mALT\x1b[4;7H")
            .unwrap();
        position_and_keyboard(&mut terminal, b"\x1b[4;7R\x1b[?8u");
        // An alternate viewport exposes an empty extent, without releasing
        // the primary archive or changing its absolute end.
        assert_eq!(terminal.history_extent(), 1..1);
        assert_eq!(terminal.history_retained_bytes(), retained_history);
        terminal.resize(6, 14).unwrap();
        position_and_keyboard(&mut terminal, b"\x1b[4;7R\x1b[?8u");
        let resized = terminal.frame().unwrap();
        assert_eq!(resized.stamp().screen, Screen::Alternate);
        assert_eq!(resized.rows().len(), 6);
        assert_eq!(resized.rows()[0].cells.len(), 14);
        assert!(resized.rows()[0].cells[..3]
            .iter()
            .all(|cell| cell.background == Color::Rgb(23, 53, 211)));
        assert!(terminal.visible_text().starts_with("   ALT"));

        assert_eq!(
            terminal
                .feed(b"\x1b[4h\x1b[?6h\x1b[4;7H\x1b[!p\x1b[?6$p\x1b[4$p")
                .unwrap(),
            b"\x1b[?6;2$y\x1b[4;2$y"
        );
        position_and_keyboard(&mut terminal, b"\x1b[4;7R\x1b[?8u");
        assert_eq!(terminal.frame().unwrap().rows(), resized.rows());
        assert_eq!(terminal.history_extent(), 1..1);
        assert_eq!(terminal.history_retained_bytes(), retained_history);

        terminal.feed(b"\x1b[?1049l").unwrap();
        position_and_keyboard(&mut terminal, b"\x1b[3;6R\x1b[?1u");
        assert_eq!(terminal.frame().unwrap().stamp().screen, Screen::Primary);
        assert!(terminal
            .visible_text()
            .lines()
            .any(|line| line.starts_with(" MAIN")));
        assert_primary_archive(&terminal);
        terminal.feed(b"\x1b[?47h").unwrap();
        position_and_keyboard(&mut terminal, b"\x1b[3;6R\x1b[?0u");
        assert!(terminal.visible_text().starts_with("   ALT"));

        terminal.feed(b"\x1bc").unwrap();
        position_and_keyboard(&mut terminal, b"\x1b[1;1R\x1b[?0u");
        let reset = terminal.frame().unwrap();
        assert_eq!(reset.stamp().screen, Screen::Primary);
        assert!(reset.rows().iter().all(|row| row
            .cells
            .iter()
            .all(|cell| cell.character == ' ' && cell.background == Color::Default)));
        assert_eq!(terminal.history_rows(), 0);
        terminal.feed(b"\x1b[?47h").unwrap();
        assert!(!terminal.visible_text().contains("ALT"));
        position_and_keyboard(&mut terminal, b"\x1b[1;1R\x1b[?0u");
    }
}
