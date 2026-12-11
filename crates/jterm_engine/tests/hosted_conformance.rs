use jterm_engine::terminal::Terminal;

#[test]
fn decscl_resets_attributes_while_retaining_cursor_cells_and_history() {
    let mut terminal = Terminal::new(6, 20).unwrap();
    terminal.enable_underline_colors();
    terminal
        .feed(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\nseven")
        .unwrap();
    let rows = terminal.history_rows();
    let bytes = terminal.history_retained_bytes();
    assert!(rows > 0 && bytes > 0);
    terminal
        .feed(b"\x1b[4;6r\x1b[?6h\x1b[2;3H\x1b[1;31;58;5;2m\x1b[?25l")
        .unwrap();
    let before = terminal.frame().unwrap();

    assert_eq!(
        terminal
            .feed(b"\x1b[64;2\"p\x1b[6n\x1b[?6$p\x1b[?25$p\x1bP$qm\x1b\\\x1bP$q\"p\x1b\\")
            .unwrap(),
        b"\x9b5;3R\x9b?6;2$y\x9b?25;1$y\x901$r0m\x9c\x901$r64;0\"p\x9c"
    );
    let after = terminal.frame().unwrap();
    assert_eq!(before.rows(), after.rows());
    assert_eq!(
        before.cursor().paint_position(),
        after.cursor().paint_position()
    );
    assert_eq!(
        (terminal.history_rows(), terminal.history_retained_bytes()),
        (rows, bytes)
    );
    assert_eq!(terminal.feed(b"\x1b8\x1b[6n").unwrap(), b"\x9b1;1R");
}

#[test]
fn selectors_obey_negotiated_levels_and_ris_restores_seven_bit_width() {
    let mut terminal = Terminal::new(6, 20).unwrap();
    let got = terminal
        .feed(b"\x1b[61;2\"p\x1b G\x1b[5n\x1bP$q\"p\x1b\\\x1b[62;0\"p\x1b[5n\x1bc\x1bP$q\"p\x1b\\")
        .unwrap();
    assert_eq!(got, b"\x1b[0n\x9b0n\x1bP1$r62;1\"p\x1b\\");
}

#[test]
fn ansi_sublevel_gates_locking_shifts_without_resetting_drawing_state() {
    let mut terminal = Terminal::new(6, 20).unwrap();
    terminal
        .feed(b"\x1b*0\x1b[1m\x1b L\x1bnq\x1bNq\x1b N\x1bnq")
        .unwrap();
    let frame = terminal.frame().unwrap();
    assert!(frame.rows()[0].cells[..3]
        .iter()
        .all(|cell| cell.flags.bold()));
    assert_eq!(
        frame.rows()[0].cells[..3]
            .iter()
            .map(|cell| cell.character)
            .collect::<String>(),
        "q──"
    );
}
