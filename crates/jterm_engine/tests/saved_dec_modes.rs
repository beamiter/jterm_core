use jterm_engine::{
    mouse::{MouseInput, MouseTracking},
    terminal::Terminal,
};

fn up(terminal: &Terminal) -> Vec<u8> {
    terminal.encode_key("ArrowUp", false, false, false).unwrap()
}

#[test]
fn hosted_save_restore_preserves_independent_modes_at_every_input_split() {
    let packet = b"\x1b[?1;2004h\x1b[?25l\x1b[?1;25;2004s\x1b[?1;2004l\x1b[?25h\x1b[?1;25r";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(4, 12).unwrap();
        terminal.feed(&packet[..split]).unwrap();
        terminal.feed(&packet[split..]).unwrap();
        assert_eq!(up(&terminal), b"\x1bOA");
        assert!(!terminal.frame().unwrap().cursor().visible);
        assert_eq!(terminal.encode_paste("test").unwrap(), b"test");
        terminal.feed(b"\x1b[?2004r").unwrap();
        assert_eq!(
            terminal.encode_paste("test").unwrap(),
            b"\x1b[200~test\x1b[201~"
        );
    }
}

#[test]
fn saved_application_cursor_values_survive_soft_and_hard_reset_until_overwritten() {
    let mut terminal = Terminal::new(4, 12).unwrap();
    terminal.feed(b"\x1b[?1h\x1b[?1r").unwrap();
    assert_eq!(up(&terminal), b"\x1bOA");
    terminal.feed(b"\x1b[?1s\x1b[!p\x1b[?1r").unwrap();
    assert_eq!(up(&terminal), b"\x1bOA");
    terminal.feed(b"\x1b[?1l\x1b[?1:7s\x1b[?1r").unwrap();
    assert_eq!(up(&terminal), b"\x1bOA");
    terminal.feed(b"\x1b[?1l\x1b[?1s\x1b[?1h\x1b[?1r").unwrap();
    assert_eq!(up(&terminal), b"\x1b[A");
    terminal.feed(b"\x1b[?1h\x1b[?1s\x1bc\x1b[?1r").unwrap();
    assert_eq!(up(&terminal), b"\x1bOA");
}

#[test]
fn saved_mouse_groups_and_alternate_aliases_restore_using_live_transitions() {
    let mut terminal = Terminal::new(4, 12).unwrap();
    terminal
        .feed(b"primary\x1b[?47halt\x1b[?1049s\x1b[?47l")
        .unwrap();
    assert!(terminal.visible_text().contains("primary"));
    terminal.feed(b"\x1b[?1047r").unwrap();
    assert!(terminal.alternate_screen_active());
    assert!(terminal.visible_text().contains("alt"));
    terminal
        .feed(b"\x1b[?47l\x1b[?47s\x1b[?47h\x1b[?1049r")
        .unwrap();
    assert!(!terminal.alternate_screen_active());
    assert!(terminal.visible_text().contains("primary"));

    terminal
        .feed(b"\x1b[?1000;1002;1006h\x1b[?1000;1005s\x1b[?1000;1002;1006l\x1b[?1003;1015h")
        .unwrap();
    let before = terminal.mouse_report_generation();
    let unsupported = terminal.unsupported_count();
    terminal.feed(b"\x1b[?1003;1015r").unwrap();
    assert_eq!(terminal.unsupported_count(), unsupported);
    assert!(terminal.mouse_report_generation() > before);
    assert!(terminal
        .encode_mouse(MouseInput::Motion(None), 2, 1, 0)
        .is_none());
    assert_eq!(
        terminal
            .encode_mouse(MouseInput::Motion(Some(0)), 2, 1, 0)
            .unwrap(),
        b"\x1b[<32;3;2M"
    );
    terminal.feed(b"\x1b[?1002l").unwrap();
    assert_eq!(terminal.encode_mouse(MouseInput::Release(0), 2, 1, 0), None);
}

#[test]
fn x10_and_vt200_tracking_have_independent_save_slots() {
    let mut terminal = Terminal::new(4, 12).unwrap();
    terminal
        .feed(b"\x1b[?9h\x1b[?9s\x1b[?1002h\x1b[?1000s\x1b[?9;1002l\x1b[?9r")
        .unwrap();
    assert_eq!(
        terminal.mouse_report_profile().unwrap().tracking,
        MouseTracking::PressOnly
    );
    terminal.feed(b"\x1b[?1003r").unwrap();
    assert_eq!(
        terminal.mouse_report_profile().unwrap().tracking,
        MouseTracking::Drag
    );
    terminal.feed(b"\x1b[?1002l").unwrap();
    assert_eq!(terminal.mouse_report_profile(), None);
}

#[test]
fn hosted_ris_resets_live_modes_before_restoring_only_durable_saved_groups() {
    // The expected state pairs are direct xterm398 DECRQM receipts with
    // cursorBlink=false and alternateScroll=false, matching Hosted defaults.
    for (mode, saved, before, after) in [
        (1, true, 2, 1),
        (6, true, 2, 1),
        (7, false, 1, 2),
        (12, true, 2, 1),
        (25, false, 1, 2),
        (1004, true, 2, 1),
        (1007, true, 2, 1),
        (9, true, 2, 1),
        (1000, true, 2, 1),
        (1002, true, 2, 1),
        (1003, true, 2, 1),
        (47, true, 2, 1),
        (1047, true, 2, 1),
        (1049, true, 2, 1),
        (45, true, 2, 1),
        (42, true, 2, 1),
        (69, true, 2, 1),
        (1045, true, 2, 1),
        (5, true, 2, 1),
        // These groups keep the established Hosted hard-reset policy.
        (66, true, 2, 2),
        (67, true, 2, 2),
        (2004, true, 2, 2),
        (1005, true, 2, 2),
        (1006, true, 2, 2),
        (1015, true, 2, 2),
    ] {
        let enable = if saved { 'h' } else { 'l' };
        let disable = if saved { 'l' } else { 'h' };
        let packet = format!("\x1b[?{mode}{enable}\x1b[?{mode}s\x1b[?{mode}{disable}\x1b]2;cache-witness\x07\x1bc\x1b[?{mode}$p\x1b[?{mode}r\x1b[?{mode}$p");
        let expected = format!("\x1b[?{mode};{before}$y\x1b[?{mode};{after}$y");
        for observed in [false, true] {
            for fragmented in [false, true] {
                let mut terminal = Terminal::new(4, 8).unwrap();
                if observed {
                    terminal.observe_command_blocks();
                }
                let mut replies = Vec::new();
                if fragmented {
                    for byte in packet.bytes() {
                        replies.extend(terminal.feed(&[byte]).unwrap());
                    }
                } else {
                    replies = terminal.feed(packet.as_bytes()).unwrap();
                }
                assert_eq!(
                    replies,
                    expected.as_bytes(),
                    "mode{mode} observed{observed} fragmented{fragmented}"
                );
            }
        }
    }
}

#[test]
fn durable_mode_saves_do_not_retain_live_mouse_alternate_or_cursor_state() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal
        .feed(b"primary\x1b[2;3H\x1b7\x1b[?1004;1000;1006;1049h\x1b[?1004;1000;1049s\x1bc")
        .unwrap();
    assert!(!terminal.alternate_screen_active());
    assert_eq!(terminal.frame().unwrap().cursor().row, 0);
    assert_eq!(terminal.frame().unwrap().cursor().col, 0);
    assert_eq!(
        terminal
            .feed(b"\x1b[?1004$p\x1b[?1000$p\x1b[?1006$p\x1b[?1049$p")
            .unwrap(),
        b"\x1b[?1004;2$y\x1b[?1000;2$y\x1b[?1006;2$y\x1b[?1049;2$y"
    );
    terminal.feed(b"\x1b8").unwrap();
    assert_eq!(terminal.frame().unwrap().cursor().col, 0);
    assert_eq!(terminal.frame().unwrap().cursor().row, 0);
    terminal.feed(b"\x1b[?1004;1000;1049r").unwrap();
    assert!(terminal.alternate_screen_active());
    assert!(!terminal.visible_text().contains("primary"));
    assert_eq!(
        terminal
            .feed(b"\x1b[?1004$p\x1b[?1000$p\x1b[?1006$p")
            .unwrap(),
        b"\x1b[?1004;1$y\x1b[?1000;1$y\x1b[?1006;2$y"
    );
}
