use jterm_engine::{terminal::Terminal, Color};

#[test]
fn vt006_reflow_preserves_protected_wide_glyphs_on_live_and_hidden_primary() {
    for hidden in [false, true] {
        let mut terminal = Terminal::new(24, 80).unwrap();
        terminal.enable_primary_reflow();
        terminal.enable_grapheme_clusters();
        terminal.enable_hyperlinks(|_, target| target == "https://example.test/erase");
        let text = "\x1b[2;2H\x1b[1\"q\x1b]8;;https://example.test/erase\x07\x1b[1;4;38;2;211;17;37mPPP界e\u{301}PPP\x1b]8;;\x07\x1b[0\"q\x1b[0m\x1b[2;20HUUUUUU\x1b[6;4HGUARD\x1b[2;3H";
        terminal.feed(text.as_bytes()).unwrap();
        let original = terminal.frame().unwrap();
        assert!(original.rows()[1].cells[1..10]
            .iter()
            .all(|cell| cell.flags.protected()));
        if hidden {
            terminal.feed(b"\x1b[?1049h\x1b[HALT").unwrap();
        }
        terminal.resize(29, 98).unwrap();
        if hidden {
            assert!(terminal.visible_text().starts_with("ALT"));
            terminal.feed(b"\x1b[?1049l").unwrap();
        }
        let resized = terminal.frame().unwrap();
        assert_eq!(
            resized.rows()[1].cells[1..10],
            original.rows()[1].cells[1..10],
            "hidden primary: {hidden}"
        );
        assert_eq!(resized.cluster_text(1, 6), Some("e\u{301}"));
        assert_eq!(
            resized.hyperlink_target(resized.rows()[1].cells[4].hyperlink_id),
            Some("https://example.test/erase")
        );
        assert_eq!(
            resized.rows()[1].cells[1].foreground,
            Color::Rgb(211, 17, 37)
        );
        terminal.feed(b"\x1b[2;3H\x1b[?2K").unwrap();
        let erased = terminal.frame().unwrap();
        assert_eq!(
            erased.rows()[1].cells[1..10],
            resized.rows()[1].cells[1..10]
        );
        assert_eq!(erased.rows()[1].cells[19].character, ' ');
        assert_eq!(erased.rows()[5], resized.rows()[5]);
    }
}

#[test]
fn vt006_reflow_preserves_a_protected_blank_and_a_narrowed_wide_pair() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.enable_primary_reflow();
    terminal
        .feed(b"\x1b[3;6H\x1b[1\"q \x1b[0\"q\x1b[H")
        .unwrap();
    assert!(terminal.frame().unwrap().rows()[2].cells[5]
        .flags
        .protected());
    terminal.resize(4, 12).unwrap();
    let widened = terminal.frame().unwrap();
    assert_eq!(widened.rows()[2].cells[5].character, ' ');
    assert!(widened.rows()[2].cells[5].flags.protected());

    let mut wide = Terminal::new(2, 4).unwrap();
    wide.enable_primary_reflow();
    wide.feed("\x1b[1\"q界\x1b[0\"q\x1b[H".as_bytes()).unwrap();
    wide.resize(2, 1).unwrap();
    let narrow = wide.frame().unwrap();
    assert_eq!(narrow.rows()[0].cells[0].character, '界');
    assert!(narrow.rows()[0].cells[0].flags.protected());
    wide.resize(2, 4).unwrap();
    let restored = wide.frame().unwrap();
    assert!(restored.rows()[0].cells[0].flags.wide());
    assert!(restored.rows()[0].cells[1].flags.wide_continuation());
    assert!(restored.rows()[0].cells[..2]
        .iter()
        .all(|cell| cell.flags.protected()));
    wide.feed(b"\x1b[?2J").unwrap();
    assert_eq!(
        wide.frame().unwrap().rows()[0].cells[..2],
        restored.rows()[0].cells[..2]
    );
}
