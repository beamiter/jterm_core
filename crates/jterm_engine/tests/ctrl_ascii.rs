use jterm_engine::terminal::Terminal;

#[test]
fn legacy_and_level_one_ctrl_ascii_match_the_active_xterm_layout_receipts() {
    // Literal xterm398 US XKB key injection; includes every ASCII punctuation.
    type Case = (u8, bool, &'static [u8], &'static [u8]);
    let cases: &[Case] = &[
        (
            0x21,
            true,
            b"\x21",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x33\x33\x7e",
        ), // ctrl+exclam
        (
            0x22,
            true,
            b"\x22",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x33\x34\x7e",
        ), // ctrl+quotedbl
        (
            0x23,
            true,
            b"\x23",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x33\x35\x7e",
        ), // ctrl+numbersign
        (
            0x24,
            true,
            b"\x24",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x33\x36\x7e",
        ), // ctrl+dollar
        (
            0x25,
            true,
            b"\x25",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x33\x37\x7e",
        ), // ctrl+percent
        (
            0x26,
            true,
            b"\x26",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x33\x38\x7e",
        ), // ctrl+ampersand
        (
            0x27,
            false,
            b"\x27",
            b"\x1b\x5b\x32\x37\x3b\x35\x3b\x33\x39\x7e",
        ), // ctrl+apostrophe
        (
            0x28,
            true,
            b"\x28",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x34\x30\x7e",
        ), // ctrl+parenleft
        (
            0x29,
            true,
            b"\x29",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x34\x31\x7e",
        ), // ctrl+parenright
        (
            0x2a,
            true,
            b"\x2a",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x34\x32\x7e",
        ), // ctrl+asterisk
        (
            0x2b,
            true,
            b"\x2b",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x34\x33\x7e",
        ), // ctrl+plus
        (
            0x2c,
            false,
            b"\x2c",
            b"\x1b\x5b\x32\x37\x3b\x35\x3b\x34\x34\x7e",
        ), // ctrl+comma
        (
            0x2d,
            false,
            b"\x2d",
            b"\x1b\x5b\x32\x37\x3b\x35\x3b\x34\x35\x7e",
        ), // ctrl+minus
        (
            0x2e,
            false,
            b"\x2e",
            b"\x1b\x5b\x32\x37\x3b\x35\x3b\x34\x36\x7e",
        ), // ctrl+period
        (0x2f, false, b"\x1f", b"\x1f"), // ctrl+slash
        (
            0x3a,
            true,
            b"\x3a",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x35\x38\x7e",
        ), // ctrl+colon
        (
            0x3b,
            false,
            b"\x3b",
            b"\x1b\x5b\x32\x37\x3b\x35\x3b\x35\x39\x7e",
        ), // ctrl+semicolon
        (
            0x3c,
            true,
            b"\x3c",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x36\x30\x7e",
        ), // ctrl+less
        (
            0x3d,
            false,
            b"\x3d",
            b"\x1b\x5b\x32\x37\x3b\x35\x3b\x36\x31\x7e",
        ), // ctrl+equal
        (
            0x3e,
            true,
            b"\x3e",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x36\x32\x7e",
        ), // ctrl+greater
        (
            0x3f,
            true,
            b"\x7f",
            b"\x1b\x5b\x32\x37\x3b\x36\x3b\x36\x33\x7e",
        ), // ctrl+question
        (0x40, true, b"\x00", b"\x00"),  // ctrl+at
        (0x5b, false, b"\x1b", b"\x1b"), // ctrl+bracketleft
        (0x5c, false, b"\x1c", b"\x1c"), // ctrl+backslash
        (0x5d, false, b"\x1d", b"\x1d"), // ctrl+bracketright
        (0x5e, true, b"\x1e", b"\x1e"),  // ctrl+asciicircum
        (0x5f, true, b"\x1f", b"\x1f"),  // ctrl+underscore
        (0x60, false, b"\x00", b"\x00"), // ctrl+grave
        (0x7b, true, b"\x1b", b"\x1b"),  // ctrl+braceleft
        (0x7c, true, b"\x1c", b"\x1c"),  // ctrl+bar
        (0x7d, true, b"\x1d", b"\x1d"),  // ctrl+braceright
        (0x7e, true, b"\x1e", b"\x1e"),  // ctrl+asciitilde
        (
            0x30,
            false,
            b"\x30",
            b"\x1b\x5b\x32\x37\x3b\x35\x3b\x34\x38\x7e",
        ), // ctrl+0
        (
            0x31,
            false,
            b"\x31",
            b"\x1b\x5b\x32\x37\x3b\x35\x3b\x34\x39\x7e",
        ), // ctrl+1
        (0x32, false, b"\x00", b"\x00"), // ctrl+2
        (0x33, false, b"\x1b", b"\x1b"), // ctrl+3
        (0x34, false, b"\x1c", b"\x1c"), // ctrl+4
        (0x35, false, b"\x1d", b"\x1d"), // ctrl+5
        (0x36, false, b"\x1e", b"\x1e"), // ctrl+6
        (0x37, false, b"\x1f", b"\x1f"), // ctrl+7
        (0x38, false, b"\x7f", b"\x7f"), // ctrl+8
        (
            0x39,
            false,
            b"\x39",
            b"\x1b\x5b\x32\x37\x3b\x35\x3b\x35\x37\x7e",
        ), // ctrl+9
        (0x20, false, b"\x00", b"\x00"), // ctrl+space
        (0x61, false, b"\x01", b"\x01"), // ctrl+a
        (0x41, true, b"\x01", b"\x01"),  // ctrl+shift+a
    ];
    for level in [0, 1] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal
            .feed(format!("\x1b[>4;{level}m").as_bytes())
            .unwrap();
        for &(code, shift, legacy, negotiated) in cases {
            let key = char::from(code).to_string();
            assert_eq!(
                terminal.encode_key(&key, shift, false, true).unwrap(),
                if level == 0 { legacy } else { negotiated },
                "level{level} key{key:?}"
            );
        }
        for key in ["é", "界", "❤"] {
            assert!(terminal.encode_key(key, false, false, true).is_err());
        }
    }
}

#[test]
fn ctrl_ascii_retains_mok_disable_format_and_kitty_precedence() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[>4;1m").unwrap();
    assert_eq!(
        terminal.encode_key("-", false, false, true).unwrap(),
        b"\x1b[27;5;45~"
    );
    terminal.feed(b"\x1b[>4n").unwrap();
    assert_eq!(terminal.encode_key("-", false, false, true).unwrap(), b"-");
    assert_eq!(
        terminal.encode_key("`", false, true, true).unwrap(),
        b"\x1b\0"
    );
    for (key, shift, regular, csi_u) in [
        (
            "`",
            false,
            b"\x1b[27;5;96~".as_slice(),
            b"\x1b[96;5u".as_slice(),
        ),
        ("~", true, b"\x1b[27;6;126~", b"\x1b[126;6u"),
        ("/", false, b"\x1b[27;5;47~", b"\x1b[47;5u"),
        ("-", false, b"\x1b[27;5;45~", b"\x1b[45;5u"),
        ("{", true, b"\x1b[27;6;123~", b"\x1b[123;6u"),
        ("0", false, b"\x1b[27;5;48~", b"\x1b[48;5u"),
    ] {
        terminal.feed(b"\x1b[>4;2m\x1b[>4;0f").unwrap();
        assert_eq!(
            terminal.encode_key(key, shift, false, true).unwrap(),
            regular
        );
        terminal.feed(b"\x1b[>4;1f").unwrap();
        assert_eq!(terminal.encode_key(key, shift, false, true).unwrap(), csi_u);
    }
    terminal.feed(b"\x1b[>4;2m\x1b[>4;0f").unwrap();
    terminal.enable_keyboard_disambiguation();
    terminal.feed(b"\x1b[>1u").unwrap();
    assert_eq!(
        terminal.encode_key("`", false, false, true).unwrap(),
        b"\x1b[96;5u"
    );
    assert_eq!(
        terminal.encode_key("-", false, false, true).unwrap(),
        b"\x1b[45;5u"
    );
}
