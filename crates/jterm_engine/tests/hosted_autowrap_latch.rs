use jterm_engine::{screen::ScreenState, terminal::Terminal};

#[test]
fn decawm_and_last_column_flag_follow_the_measured_xterm_contract() {
    let cases: &[(&str,&[u8],&[u8])] = &[
        ("ascii-toggle-no-write", b"ABCDEFGH\x1b[6n\x1b[1$w\x1b[?7$p\x1b[?7l\x1b[6n\x1b[1$w\x1b[?7$p\x1b[?7hB\x1b[6n\x1b[1$w\x1b[?7$p", b"\x1b[1;8R\x1bP1$u1;8;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[?7;1$y\x1b[1;8R\x1bP1$u1;8;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[?7;2$y\x1b[2;2R\x1bP1$u2;2;1;@;@;@;0;2;@;BBBB\x1b\\\x1b[?7;1$y"),
        ("wide-toggle-no-write", b"\x1b[2;7H\xe7\x95\x8c\x1b[?7l\x1b[6n\x1b[1$w\x1b[?7$p\x1b[?7hB\x1b[6n\x1b[1$w\x1b[?7$p", b"\x1b[2;8R\x1bP1$u2;8;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[?7;2$y\x1b[3;2R\x1bP1$u3;2;1;@;@;@;0;2;@;BBBB\x1b\\\x1b[?7;1$y"),
        ("ascii-disabled-overwrite", b"ABCDEFGH\x1b[?7lB\x1b[6n\x1b[1$w\x1b[?7$p\x1b[?7hC\x1b[6n\x1b[1$w\x1b[?7$p", b"\x1b[1;8R\x1bP1$u1;8;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[?7;2$y\x1b[2;2R\x1bP1$u2;2;1;@;@;@;0;2;@;BBBB\x1b\\\x1b[?7;1$y"),
        ("wide-disabled-overwrite", b"\x1b[2;7H\xe7\x95\x8c\x1b[?7lB\x1b[6n\x1b[1$w\x1b[?7$p\x1b[?7hC\x1b[6n\x1b[1$w\x1b[?7$p", b"\x1b[2;8R\x1bP1$u2;8;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[?7;2$y\x1b[3;2R\x1bP1$u3;2;1;@;@;@;0;2;@;BBBB\x1b\\\x1b[?7;1$y"),
        ("ascii-save-restore", b"ABCDEFGH\x1b[?7s\x1b[?7l\x1b[?7rB\x1b[6n\x1b[1$w\x1b[?7$p", b"\x1b[2;2R\x1bP1$u2;2;1;@;@;@;0;2;@;BBBB\x1b\\\x1b[?7;1$y"),
        ("disabled-before-wide", b"\x1b[?7l\x1b[2;7H\xe7\x95\x8c\x1b[6n\x1b[1$w\x1b[?7$pB\x1b[6n\x1b[1$w\x1b[?7$p", b"\x1b[2;8R\x1bP1$u2;8;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[?7;2$y\x1b[2;8R\x1bP1$u2;8;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[?7;2$y"),
        ("disabled-before-ascii", b"\x1b[?7lABCDEFGH\x1b[6n\x1b[1$w\x1b[?7$pB\x1b[6n\x1b[1$w\x1b[?7$p", b"\x1b[1;8R\x1bP1$u1;8;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[?7;2$y\x1b[1;8R\x1bP1$u1;8;1;@;@;H;0;2;@;BBBB\x1b\\\x1b[?7;2$y"),
        ("latched-nowrap-wide-nonfit", b"\x1b[?7lABCDEFGH\xe7\x95\x8c\x1b[6n\x1b[1$w\x1b[?7hB\x1b[6n\x1b[1$w", b"\x1b[1;8R\x1bP1$u1;8;1;@;@;@;0;2;@;BBBB\x1b\\\x1b[1;8R\x1bP1$u1;8;1;@;@;H;0;2;@;BBBB\x1b\\"),
        ("latched-nowrap-backtab-print", b"ABCDEFGH\x1b[?7l\x1b[ZB\x1b[6n\x1b[1$w\x1b[?7hC\x1b[6n\x1b[1$w", b"\x1b[1;2R\x1bP1$u1;2;1;@;@;@;0;2;@;BBBB\x1b\\\x1b[1;3R\x1bP1$u1;3;1;@;@;@;0;2;@;BBBB\x1b\\"),
    ];
    for &(name, packet, expected) in cases {
        for observed in [false, true] {
            for fragmented in [false, true] {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.enable_grapheme_clusters();
                if observed {
                    terminal.observe_command_blocks();
                }
                let mut replies = Vec::new();
                if fragmented {
                    for byte in packet {
                        replies.extend(terminal.feed(&[*byte]).unwrap());
                    }
                } else {
                    replies = terminal.feed(packet).unwrap();
                }
                assert_eq!(
                    replies, expected,
                    "{name} observed{observed} fragmented{fragmented}"
                );
                assert_eq!(terminal.unsupported_count(), 0);
            }
        }
    }
}

#[test]
fn fitting_edge_writes_keep_lcf_and_reenabling_wrap_moves_the_next_character() {
    for graphic in ["ABCDEFGH", "\x1b[1;7H界"] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(b"\x1b[?7l").unwrap();
        terminal.feed(graphic.as_bytes()).unwrap();
        assert!(terminal.frame().unwrap().cursor().pending_wrap);
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;8R");
        terminal.feed(b"B").unwrap();
        assert_eq!(terminal.frame().unwrap().rows()[0].cells[7].character, 'B');
        assert!(terminal.frame().unwrap().cursor().pending_wrap);
        terminal.feed(b"\x1b[?7hC").unwrap();
        assert_eq!(terminal.frame().unwrap().rows()[1].cells[0].character, 'C');
    }
}

#[test]
fn a_nonfitting_wide_scalar_preserves_cells_clears_lcf_and_keeps_the_physical_cursor() {
    for prefix in ["\x1b[?7lABCDEFGH", "\x1b[?7l\x1b[1;8H"] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.enable_grapheme_clusters();
        terminal.feed(prefix.as_bytes()).unwrap();
        let before = terminal.frame().unwrap();
        terminal.feed("界".as_bytes()).unwrap();
        let after = terminal.frame().unwrap();
        assert_eq!(before.rows(), after.rows());
        assert!(!after.cursor().pending_wrap);
        assert_eq!((after.cursor().row, after.cursor().col), (0, 7));
        terminal.feed(b"\x1b[?7hB").unwrap();
        assert_eq!(terminal.frame().unwrap().rows()[0].cells[7].character, 'B');
    }
}

#[test]
fn nowrap_sidecar_is_consumed_before_bulk_or_scalar_writes_and_saved_mode_restore() {
    for text in [b"B".as_slice(), b"BCDEFGHIJK"] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(b"ABCDEFGH\x1b[?7l\x1b[Z").unwrap();
        terminal.feed(text).unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.rows()[0].cells[0].character, 'B');
        if text.len() > 8 {
            assert_eq!(frame.rows()[0].cells[7].character, 'K');
        }
    }
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"ABCDEFGH\x1b[?7s\x1b[?7l\x1b[?7rB").unwrap();
    assert_eq!(terminal.frame().unwrap().rows()[1].cells[0].character, 'B');
    terminal
        .feed(b"\x1b[?7l\x1b[3;8HZ\x1b7\x1b[1;1H\x1b8")
        .unwrap();
    assert!(terminal.frame().unwrap().cursor().pending_wrap);
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[3;8R");
}

#[test]
fn one_column_bounds_and_existing_provisional_emoji_rewrite_are_retained() {
    let mut single = Terminal::new(2, 1).unwrap();
    single.feed("\x1b[?7l界".as_bytes()).unwrap();
    let frame = single.frame().unwrap();
    assert_eq!(frame.rows()[0].cells[0].character, '界');
    assert!(frame.rows()[0].cells[0].flags.wide());
    assert!(!frame.rows()[0].cells[0].flags.wide_continuation());
    assert_eq!(frame.cursor().col, 0);
    let mut emoji = Terminal::new(2, 8).unwrap();
    emoji.enable_grapheme_clusters();
    emoji
        .feed("\x1b[?7l\x1b[1;8H1\u{fe0f}\u{20e3}".as_bytes())
        .unwrap();
    let frame = emoji.frame().unwrap();
    assert_eq!(frame.cluster_text(0, 6), Some("1\u{fe0f}\u{20e3}"));
    assert!(frame.rows()[0].cells[6].flags.wide());
    assert!(frame.rows()[0].cells[7].flags.wide_continuation());
    let mut native = ScreenState::new(2, 8);
    native.cursor_col = 7;
    native.write_char_in_row('A', 1, false);
    assert!(!native.pending_wrap);
    native.write_ascii_in_row(b"B", false).unwrap();
    assert!(!native.pending_wrap);
}
