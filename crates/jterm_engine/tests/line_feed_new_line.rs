use jterm_engine::{
    input::{KeypadKey, Modifiers},
    terminal::Terminal,
};

#[test]
fn ansi_lnm_lists_queries_and_visible_motion_at_every_split() {
    for control in [b'\n', 0x0b, 0x0c] {
        let mut packet = b"\x1b[20$p\x1b[4;20h\x1b[20$p\x1b[4l\x1b[2;5HA".to_vec();
        packet.extend([control, b'B']);
        packet.extend(b"\x1b[6n\x1b[20l\x1b[20$p");
        for observed in [false, true] {
            for split in 0..=packet.len() {
                let mut terminal = Terminal::new(4, 8).unwrap();
                if observed {
                    terminal.observe_command_blocks();
                }
                let mut replies = terminal.feed(&packet[..split]).unwrap();
                replies.extend(terminal.feed(&packet[split..]).unwrap());
                assert_eq!(
                    replies, b"\x1b[20;2$y\x1b[20;1$y\x1b[3;2R\x1b[20;2$y",
                    "control {control}, split {split}, observed {observed}"
                );
                let frame = terminal.frame().unwrap();
                assert_eq!(frame.rows()[1].cells[4].character, 'A');
                assert_eq!(frame.rows()[2].cells[0].character, 'B');
                assert_eq!(terminal.unsupported_count(), 0);
            }
        }
    }
}

#[test]
fn lnm_indexes_before_cr_and_leaves_ind_unchanged() {
    for control in [b'\n', 0x0b, 0x0c] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal
            .feed(b"\x1b[2;1HABCDEFGH\x1b[3;1Habcdefgh\x1b[?69h\x1b[3;6s\x1b[2;3r\x1b[20h\x1b[3;8H")
            .unwrap();
        terminal.feed(&[control]).unwrap();
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[3;3R");
        let frame = terminal.frame().unwrap();
        let row: String = frame.rows()[1].cells.iter().map(|c| c.character).collect();
        assert_eq!(row, "ABCDEFGH"); // Outside right: no rectangular scroll before CR.
    }
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[20h\x1b[2;5H\x1bD").unwrap();
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[3;5R");
}

#[test]
fn lnm_reset_and_cursor_buffer_lifetimes() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal
        .feed(b"\x1b[20h\x1b7\x1b[!p\x1b8\x1b[?1049h\x1b[?1049l")
        .unwrap();
    assert_eq!(terminal.feed(b"\x1b[20$p").unwrap(), b"\x1b[20;1$y");
    terminal.feed(b"\x1bc").unwrap();
    assert_eq!(terminal.feed(b"\x1b[20$p").unwrap(), b"\x1b[20;2$y");
    terminal.feed(b"\x1b[2;5HA\nB").unwrap();
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[3;7R");
    terminal.feed(b"\x1b[20:1h").unwrap();
    assert_eq!(terminal.feed(b"\x1b[20$p").unwrap(), b"\x1b[20;2$y");
}

#[test]
fn lnm_legacy_enter_keeps_negotiated_keyboard_contracts() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    assert_eq!(
        terminal.encode_key("Enter", false, false, false).unwrap(),
        b"\r"
    );
    terminal.feed(b"\x1b[20h").unwrap();
    assert_eq!(
        terminal.encode_key("Enter", false, false, false).unwrap(),
        b"\r\n"
    );
    assert_eq!(
        terminal
            .encode_key_with_keypad("Enter", None, Modifiers::default(), KeypadKey::Enter, true)
            .unwrap(),
        b"\r\n"
    );
    terminal.feed(b"\x1b=").unwrap();
    assert_eq!(
        terminal
            .encode_key_with_keypad("Enter", None, Modifiers::default(), KeypadKey::Enter, false)
            .unwrap(),
        b"\x1bOM"
    );
    terminal.enable_keyboard_disambiguation();
    terminal.feed(b"\x1b>\x1b[>1u").unwrap();
    let kitty = terminal.encode_key("Enter", false, false, true).unwrap();
    assert_eq!(kitty, b"\x1b[13;5u");
    terminal.feed(b"\x1b[20l").unwrap();
    assert_eq!(
        terminal.encode_key("Enter", false, false, true).unwrap(),
        kitty
    );
    terminal.feed(b"\x1b[<u\x1b[>4;2m").unwrap();
    let modified = terminal.encode_key("Enter", false, true, false).unwrap();
    assert_eq!(modified, b"\x1b[27;3;13~");
    terminal.feed(b"\x1b[20h").unwrap();
    assert_eq!(
        terminal.encode_key("Enter", false, true, false).unwrap(),
        modified
    );
    terminal.feed(b"\x1b[20l").unwrap();
    assert_eq!(
        terminal.encode_key("Enter", false, false, false).unwrap(),
        b"\r"
    );
}
