use jterm_engine::{terminal::Terminal, Color};

#[test]
fn alternate_clear_phase_and_entry_position_follow_xterm_at_every_split() {
    for (packet, expected, first) in [
        (
            b"\x1b[?47hA\x1b[?47l\x1b[2;5H\x1b[?1047h\x1b[6n".as_slice(),
            b"\x1b[2;5R".as_slice(),
            'A',
        ),
        (
            b"\x1b[?1047hB\x1b[?1047l\x1b[?47h\x1b[6n",
            b"\x1b[1;2R",
            ' ',
        ),
        (b"P\x1b[2;5H\x1b[?1049h\x1b[6n", b"\x1b[2;5R", ' '),
    ] {
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            let mut replies = terminal.feed(&packet[..split]).unwrap();
            replies.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(replies, expected, "split{split}");
            assert!(terminal.alternate_screen_active());
            assert_eq!(
                terminal.frame().unwrap().rows()[0].cells[0].character,
                first
            );
            assert_eq!(terminal.unsupported_count(), 0);
        }
    }
}

#[test]
fn repeated_sets_clear_only_for_1049_without_replacing_saved_primary_position_or_stack() {
    for mode in [47, 1047, 1049] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.enable_keyboard_disambiguation();
        terminal
            .feed(format!("P\x1b[2;5H\x1b[?{mode}hA\x1b[>1u").as_bytes())
            .unwrap();
        let state = terminal.keyboard_report_state();
        let cursor = terminal.frame().unwrap().cursor();
        terminal.feed(format!("\x1b[?{mode}h").as_bytes()).unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.cursor(), cursor);
        assert_eq!(terminal.keyboard_report_state(), state);
        assert_eq!(
            frame.rows()[1].cells[4].character,
            if mode == 1049 { ' ' } else { 'A' }
        );
        if mode == 1049 {
            terminal.feed(b"\x1b[?1049l").unwrap();
            assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;5R");
            assert_eq!(terminal.frame().unwrap().rows()[0].cells[0].character, 'P');
        }
    }
}

#[test]
fn hosted_1047_1049_preserve_global_tb_lr_and_origin_while_1049_restores_position() {
    for mode in [1047, 1049] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal
            .feed(b"\x1b[?69h\x1b[3;6s\x1b[2;3r\x1b[?6h\x1b[2;3H")
            .unwrap();
        terminal.feed(format!("\x1b[?{mode}h").as_bytes()).unwrap();
        assert_eq!(
            terminal
                .feed(b"\x1b[6n\x1bP$qr\x1b\\\x1bP$qs\x1b\\")
                .unwrap(),
            b"\x1b[2;3R\x1bP1$r2;3r\x1b\\\x1bP1$r3;6s\x1b\\"
        );
        terminal.feed(b"\x1b[1;2H").unwrap();
        terminal.feed(format!("\x1b[?{mode}l").as_bytes()).unwrap();
        assert_eq!(
            terminal.feed(b"\x1b[6n").unwrap(),
            if mode == 1049 {
                b"\x1b[2;3R".as_slice()
            } else {
                b"\x1b[1;2R".as_slice()
            }
        );
        assert_eq!(
            terminal.feed(b"\x1bP$qr\x1b\\").unwrap(),
            b"\x1bP1$r2;3r\x1b\\"
        );
    }
}

#[test]
fn alternate_clear_preserves_history_and_bce_while_removing_wraps_and_decorations() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal.enable_inline_graphics((12, 24), |_, _, _| None);
    terminal.feed(b"history\r\n\r\n\r\n\r\n").unwrap();
    let history = terminal.history_page(0, 4).unwrap();
    terminal
        .feed(b"\x1b[?1047h\x1b[H\x1b[44;4;58;5;1m")
        .unwrap();
    terminal.feed("e\u{301}BCDEFGHI".as_bytes()).unwrap();
    terminal
        .feed(b"\x1b_Ga=T,i=41,f=24,s=1,v=1,c=1,r=1,C=1;/wAA\x1b\\")
        .unwrap();
    let decorated = terminal.frame().unwrap();
    assert!(decorated.rows()[0].wrapped);
    assert!(decorated.cluster_text(0, 0).is_some());
    terminal.feed(b"\x1b[?1047l\x1b[?47h").unwrap();
    let cleared = terminal.frame().unwrap();
    for row in 0..cleared.rows().len() {
        assert!(!cleared.rows()[row].wrapped);
        assert!(cleared.rows()[row]
            .cells
            .iter()
            .all(|cell| cell.character == ' ' && cell.background == Color::Blue));
        assert!(cleared.inline_images(row).next().is_none());
        assert!(cleared.row_clusters(row).next().is_none());
        assert!(cleared.underline_color_runs(row).is_empty());
    }
    terminal.feed(b"\x1b[?47l").unwrap();
    assert_eq!(terminal.history_page(0, 4).unwrap().text, history.text);
    assert!(decorated.cluster_text(0, 0).is_some());
}

#[test]
fn clearing_cancels_pending_wrap_without_homing_and_inactive_1047_reset_is_a_noop() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"\x1b[2;8HA").unwrap();
    let primary = terminal.frame().unwrap();
    terminal.feed(b"\x1b[?1047l").unwrap();
    assert_eq!(terminal.frame().unwrap(), primary);
    terminal.feed(b"\x1b[?1049h").unwrap();
    let alternate = terminal.frame().unwrap();
    assert_eq!((alternate.cursor().row, alternate.cursor().col), (1, 7));
    assert!(!alternate.cursor().pending_wrap);
    terminal.feed(b"B").unwrap();
    assert_eq!(terminal.frame().unwrap().rows()[1].cells[7].character, 'B');
    terminal.feed(b"\x1b[?1049h").unwrap();
    assert!(!terminal.frame().unwrap().cursor().pending_wrap);
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;8R");
}
