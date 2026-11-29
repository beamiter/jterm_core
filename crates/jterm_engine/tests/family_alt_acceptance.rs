use jterm_engine::terminal::Terminal;

fn copy(terminal: &Terminal) -> Vec<u8> {
    let mut bytes = Vec::new();
    terminal.write_retained_text(&mut bytes).unwrap();
    bytes
}

fn feed(terminal: &mut Terminal, bytes: &[u8], chunk: usize) -> Vec<u8> {
    let mut replies = Vec::new();
    for part in bytes.chunks(chunk) {
        replies.extend(terminal.feed(part).unwrap());
    }
    replies
}

#[test]
fn copy_isolated_at_every_cross_alias_checkpoint() {
    for chunk in [1, 3, 7, usize::MAX] {
        let mut t = Terminal::new(3, 8).unwrap();
        t.enable_grapheme_clusters();
        t.enable_primary_reflow();
        let primary = "one\ntwo\nthree\n1234567界e\u{301}  \n$ ";
        feed(&mut t, primary.replace('\n', "\r\n").as_bytes(), chunk);
        assert!(t.history_rows() > 0);
        assert_eq!(copy(&t), primary.as_bytes());
        let original_history = t.history_extent();
        // 47 leaves A in the alt grid. 1047 sees it, then clears on exit.
        for (packet, alt, expected) in [
            ("\x1b[?47h\x1b[HA", true, "A"),
            ("\x1b[?47l", false, primary),
            ("\x1b[?1047h\x1b[1;1H", true, "A"),
            ("\x1b[?1047l", false, primary),
            ("\x1b[?47h\x1b[H", true, ""),
            ("界e\u{301}\x1b[?1049h\x1b[H", true, ""),
            ("TUI\x1b[?1047l", false, primary),
        ] {
            feed(&mut t, packet.as_bytes(), chunk);
            assert_eq!(t.alternate_screen_active(), alt, "{packet:?}");
            assert_eq!(copy(&t), expected.as_bytes(), "{packet:?}");
            if alt {
                assert_eq!(t.history_rows(), 0);
                assert_eq!(
                    t.history_extent(),
                    original_history.end..original_history.end
                );
            } else {
                assert_eq!(t.history_extent(), original_history);
            }
        }
        assert_eq!(t.unsupported_count(), 0);
    }
}

#[test]
fn hidden_primary_resize_preserves_copy_and_cursor_like_visible_resize() {
    let seed = || {
        let mut t = Terminal::new(5, 12).unwrap();
        t.enable_grapheme_clusters();
        t.enable_primary_reflow();
        let document = "arch0\r\narch1\r\narch2\r\narch3\r\n12345678901界e\u{301}  \r\n$ ";
        t.feed(document.as_bytes()).unwrap();
        t
    };
    let mut visible = seed();
    let primary = copy(&visible);
    let mut hidden = seed();
    hidden.feed(b"\x1b[?1049h\x1b[Habcdefghij").unwrap();
    for width in [7, 4, 12] {
        hidden.resize(5, width).unwrap();
        visible.resize(5, width).unwrap();
        assert!(hidden.alternate_screen_active());
        let alt = hidden.frame().unwrap();
        assert!(!alt.rows()[0].wrapped);
        assert_eq!(alt.rows()[1].cells[0].character, ' ');
        assert!(!copy(&hidden).windows(4).any(|s| s == b"arch"));
    }
    assert_eq!(copy(&hidden), b"abcd");
    hidden.feed(b"\x1b[?1049l").unwrap();
    assert_eq!(copy(&hidden), primary);
    assert_eq!(copy(&hidden), copy(&visible));
    assert_eq!(
        hidden.feed(b"\x1b[6n").unwrap(),
        visible.feed(b"\x1b[6n").unwrap()
    );
    for t in [&mut visible, &mut hidden] {
        t.feed(b"!").unwrap();
    }
    assert_eq!(copy(&hidden), copy(&visible));
    assert_eq!(
        hidden.frame().unwrap().rows(),
        visible.frame().unwrap().rows()
    );
}
