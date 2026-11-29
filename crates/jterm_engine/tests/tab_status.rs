use jterm_engine::terminal::Terminal;

#[test]
fn tab_status_roundtrip_is_fragmented_atomic_and_preserves_cursor() {
    let packet = b"\x1bP2$t1/4/9/17/9/999\x1b\\\x1b[2$w";
    for cut in 0..=packet.len() {
        let mut terminal = Terminal::new(3, 20).unwrap();
        terminal.feed(b"\x1b[2;20HX").unwrap();
        let before = terminal.frame().unwrap();
        let mut reply = terminal.feed(&packet[..cut]).unwrap();
        reply.extend(terminal.feed(&packet[cut..]).unwrap());
        assert_eq!(reply, b"\x1bP2$u1/4/9/17\x1b\\");
        assert_eq!(terminal.frame().unwrap(), before);
        for invalid in [
            b"1/0/9".as_slice(),
            b"4/",
            b"4/x",
            b"999999999999999999999999999999",
            b"/4",
        ] {
            terminal
                .feed(&[b"\x1bP2$t", invalid, b"\x1b\\"].concat())
                .unwrap();
            assert_eq!(terminal.feed(b"\x1b[2$w").unwrap(), reply);
        }
        terminal.feed(b"\x1b[3g").unwrap();
        let restore = [
            b"\x1bP2$t".as_slice(),
            &reply[5..reply.len() - 2],
            b"\x1b\\",
        ]
        .concat();
        terminal.feed(&restore).unwrap();
        terminal.feed(b"\x1b[H\t").unwrap();
        assert_eq!(terminal.frame().unwrap().cursor().col, 3);
        terminal.feed(b"\x1bP2$t\x1b\\").unwrap();
        assert_eq!(terminal.feed(b"\x1b[2$w").unwrap(), b"\x1bP2$u\x1b\\");
    }
}

#[test]
fn hosted_resize_hides_tab_stops_until_their_columns_return() {
    let query = b"\x1b[2$w\x1b[H\t\x1b[6n";
    for reflow in [false, true] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        if reflow {
            terminal.enable_primary_reflow();
        }
        terminal.feed(b"\x1b[3g").unwrap();
        terminal.resize(4, 16).unwrap();
        assert_eq!(terminal.feed(query).unwrap(), b"\x1bP2$u\x1b\\\x1b[1;16R");

        terminal.feed(b"\x1b[1;12H\x1bH").unwrap();
        terminal.resize(4, 8).unwrap();
        assert_eq!(terminal.feed(query).unwrap(), b"\x1bP2$u\x1b\\\x1b[1;8R");
        terminal.resize(4, 16).unwrap();
        assert_eq!(terminal.feed(query).unwrap(), b"\x1bP2$u12\x1b\\\x1b[1;12R");
    }
}

#[test]
fn hosted_tab_commands_update_hidden_columns_with_their_own_scope() {
    let report = b"\x1b[2$w";
    for (command, expected) in [
        (b"\x1b[3g".as_slice(), b"\x1bP2$u\x1b\\".as_slice()),
        (b"\x1b[?5W", b"\x1bP2$u\x1b\\"),
        (b"\x1b[!p", b"\x1bP2$u12\x1b\\"),
        (b"\x1bc", b"\x1bP2$u9\x1b\\"),
        (b"\x1bP2$t4\x1b\\", b"\x1bP2$u4\x1b\\"),
        (b"\x1bP2$t4/13\x1b\\", b"\x1bP2$u4/13\x1b\\"),
        (b"\x1bP2$t4/13/x\x1b\\", b"\x1bP2$u12\x1b\\"),
    ] {
        for split in 0..=command.len() {
            let mut terminal = Terminal::new(4, 16).unwrap();
            terminal.feed(b"\x1b[3g\x1b[1;12H\x1bH").unwrap();
            terminal.resize(4, 8).unwrap();
            terminal.feed(&command[..split]).unwrap();
            terminal.feed(&command[split..]).unwrap();
            terminal.resize(4, 16).unwrap();
            assert_eq!(
                terminal.feed(report).unwrap(),
                expected,
                "{command:?} split {split}"
            );
        }
    }
}
