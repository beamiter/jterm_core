use jterm_engine::{screen::ScreenState, terminal::Terminal, Color, HyperlinkId, StyleFlags};

#[test]
fn hosted_new_blanks_keep_the_measured_xterm_colors_without_pen_flags() {
    for (operation, query, row, col) in [
        ("\x1b[2J", "\x1b[1;1;1;1#|", 0, 0),
        ("\x1b[K", "\x1b[1;1;1;1#|", 0, 0),
        ("\x1b[X", "\x1b[1;1;1;1#|", 0, 0),
        ("\x1b[@", "\x1b[1;1;1;1#|", 0, 0),
        ("\x1b[P", "\x1b[1;8;1;8#|", 0, 7),
        ("\x1b[S", "\x1b[4;1;4;1#|", 3, 0),
        ("\x1b[T", "\x1b[1;1;1;1#|", 0, 0),
        ("\x1b[4;1H\n", "\x1b[4;1;4;1#|", 3, 0),
        ("\x1bM", "\x1b[1;1;1;1#|", 0, 0),
        ("\x1b[?1049h", "\x1b[1;1;1;1#|", 0, 0),
    ] {
        for observed in [false, true] {
            let packet = format!("\x1b[31;44;3;4m\x1b[1\"q{operation}{query}");
            for split in 0..=packet.len() {
                let mut terminal = Terminal::new(4, 8).unwrap();
                if observed {
                    terminal.observe_command_blocks();
                }
                let mut replies = terminal.feed(&packet.as_bytes()[..split]).unwrap();
                replies.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
                assert_eq!(
                    replies, b"\x1b[0;31;44m",
                    "{operation:?} split{split} observed{observed}"
                );
                let cell = terminal.frame().unwrap().rows()[row].cells[col];
                assert_eq!(cell.character, ' ');
                assert_eq!(
                    (cell.foreground, cell.background),
                    (Color::Red, Color::Blue)
                );
                assert_eq!(cell.flags, StyleFlags::default());
                assert_eq!(cell.hyperlink_id, HyperlinkId::NONE);
            }
        }
    }
}

#[test]
fn native_blank_rendition_keeps_its_original_foreground_and_bce_policy() {
    let mut screen = ScreenState::new(4, 8);
    screen.current_fg = Color::Red;
    screen.current_bg = Color::Blue;
    screen.current_flags.set_bold(true);
    screen.current_flags.set_protected(true);
    let blank = screen.create_blank_cell();
    assert_eq!(
        (blank.foreground, blank.background),
        (Color::Default, Color::Blue)
    );
    assert_eq!(blank.flags, StyleFlags::default());
    assert_eq!(blank.hyperlink_id, HyperlinkId::NONE);
}

#[test]
fn foreground_only_padding_survives_archive_but_still_trims_from_copy_and_reflow() {
    for (width, content) in [(8, "A"), (120, "persistent pen scrolling output")] {
        let mut terminal = Terminal::new(2, width).unwrap();
        let packet = format!("\x1b[31m\x1b[2J{content}\x1b[2;1H\n");
        terminal.feed(packet.as_bytes()).unwrap();
        let history = terminal.history_page(0, 1).unwrap();
        assert_eq!(history.text, content);
        let row = history.row(0).unwrap();
        assert_eq!(row.cells.len(), width);
        assert!(row.cells.iter().all(|cell| cell.foreground == Color::Red));
        assert!(row.cells[content.len()..]
            .iter()
            .all(|cell| cell.is_reflow_trimmable_blank()));
        let layout = terminal.history_layout().unwrap();
        let projected = terminal.projected_history_page(&layout, 0, 1).unwrap();
        assert_eq!(projected.text, content);
        assert_eq!(projected.row(0).unwrap().cells.len(), content.len());
    }
}
