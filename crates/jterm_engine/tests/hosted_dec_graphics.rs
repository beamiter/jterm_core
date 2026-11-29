use jterm_engine::{screen::Charset, terminal::Terminal};

#[test]
fn dec_graphics_underscore_writes_an_ordinary_space_through_each_gl_bank() {
    for graphic in [
        "\x1b(0_\x1b(B",
        "\x1b)0\x0e_\x0f",
        "\x1b*0\x1bN_",
        "\x1b+0\x1bO_",
        "\x1b[?42h\x1b(0_\x1b(B",
    ] {
        let packet = format!("A{graphic}B_\x1b[6n");
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(2, 8).unwrap();
            terminal.enable_primary_reflow();
            let mut reply = terminal.feed(&packet.as_bytes()[..split]).unwrap();
            reply.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
            assert_eq!(reply, b"\x1b[1;5R");
            let frame = terminal.frame().unwrap();
            let cells = &frame.rows()[0].cells;
            assert_eq!(
                cells[..4]
                    .iter()
                    .map(|cell| cell.character)
                    .collect::<String>(),
                "A B_"
            );
            assert!(!cells[1].is_reflow_trimmable_blank());

            terminal.feed(b"\x1b[2;1H\n").unwrap();
            assert_eq!(terminal.history_page(0, 1).unwrap().text, "A B_");
        }
    }
    assert_eq!(Charset::DecSpecialGraphics.translate('_'), '_');
}

#[test]
fn dec_graphics_blank_is_a_repeat_source_until_charset_restoration() {
    for (restore, count, reply) in [
        ("", 4, b"\x1b[1;6R".as_slice()),
        ("\x1b(B", 1, b"\x1b[1;3R".as_slice()),
    ] {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal.enable_primary_reflow();
        let packet = format!("A\x1b(0_{restore}\x1b[3b\x1b[6n");
        assert_eq!(terminal.feed(packet.as_bytes()).unwrap(), reply);
        let frame = terminal.frame().unwrap();
        let cells = &frame.rows()[0].cells;
        assert!(cells[1..=count]
            .iter()
            .all(|cell| cell.character == ' ' && !cell.is_reflow_trimmable_blank()));
        assert!(cells[count + 1].is_reflow_trimmable_blank());
    }
}

#[test]
fn decfra_numeric_gl_underscore_uses_single_shift_without_consuming_it() {
    let packet = b"ABC\x1b[2;4H\x1b*0\x1bN\x1b[95;1;2;1;2$x\x1b[6n__\x1b[6n";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(2, 8).unwrap();
        let mut reply = terminal.feed(&packet[..split]).unwrap();
        reply.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(reply, b"\x1b[2;4R\x1b[2;6R");
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.rows()[0].cells[1].character, ' ');
        assert_eq!(frame.rows()[1].cells[3].character, ' ');
        assert_eq!(frame.rows()[1].cells[4].character, '_');
        assert_eq!(frame.rows()[0].cells[2].character, 'C');
    }
}
