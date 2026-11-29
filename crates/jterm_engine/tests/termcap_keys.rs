use jterm_engine::terminal::Terminal;
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}
#[test]
fn hosted_key_capabilities_match_actual_unmodified_input_and_preserve_modes() {
    let keys = [
        ("ku", "kcuu1", "ArrowUp"),
        ("kd", "kcud1", "ArrowDown"),
        ("kr", "kcuf1", "ArrowRight"),
        ("kl", "kcub1", "ArrowLeft"),
        ("kh", "khome", "Home"),
        ("@7", "kend", "End"),
        ("kI", "kich1", "Insert"),
        ("kD", "kdch1", "Delete"),
        ("kP", "kpp", "PageUp"),
        ("kN", "knp", "PageDown"),
        ("k1", "kf1", "F1"),
        ("k2", "kf2", "F2"),
        ("k3", "kf3", "F3"),
        ("k4", "kf4", "F4"),
        ("k5", "kf5", "F5"),
        ("k6", "kf6", "F6"),
        ("k7", "kf7", "F7"),
        ("k8", "kf8", "F8"),
        ("k9", "kf9", "F9"),
        ("k;", "kf10", "F10"),
        ("F1", "kf11", "F11"),
        ("F2", "kf12", "F12"),
    ];
    for application in [false, true] {
        let mut terminal = Terminal::new(2, 8).unwrap();
        if application {
            terminal.feed(b"\x1b[?1h").unwrap();
        }
        terminal.feed(b"\x1b[>4;2m\x1b[>4;1f\x1b[?66h").unwrap();
        let before = terminal.frame().unwrap();
        for (short, long, key) in keys {
            let actual = terminal.encode_key(key, false, false, false).unwrap();
            for name in [short, long] {
                let encoded_name = hex(name.as_bytes());
                let query = format!("\x1bP+q{encoded_name}\x1b\\");
                let expected = format!("\x1bP1+r{encoded_name}={}\x1b\\", hex(&actual));
                for split in 0..=query.len() {
                    let mut reply = terminal.feed(&query.as_bytes()[..split]).unwrap();
                    reply.extend(terminal.feed(&query.as_bytes()[split..]).unwrap());
                    assert_eq!(
                        reply,
                        expected.as_bytes(),
                        "{name} app={application} split={split}"
                    );
                }
            }
        }
        assert_eq!(terminal.frame().unwrap(), before);
    }
}
#[test]
fn unknown_key_names_and_modified_aliases_keep_fixed_negative_policy() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    for name in ["TN", "name", "kent", "kUP", "kLFT", "kf13"] {
        let query = format!("\x1bP+q{}\x1b\\", hex(name.as_bytes()));
        assert_eq!(
            terminal.feed(query.as_bytes()).unwrap(),
            b"\x1bP0+r\x1b\\",
            "{name}"
        );
    }
}

#[test]
fn hosted_shift_tab_capabilities_follow_the_legacy_keyboard_path() {
    let query = b"\x1bP+q6b42;6B636274\x1b\\";
    let answer = b"\x1bP1+r6b42=1B5B5A;6B636274=1B5B5A\x1b\\";
    for mode in [
        b"".as_slice(),
        b"\x1b[?1h",
        b"\x1b[?66h",
        b"\x1b[>4;2m\x1b[>4;1f",
    ] {
        for split in 0..=query.len() {
            let mut terminal = Terminal::new(2, 8).unwrap();
            terminal.enable_native_keyboard_reporting();
            terminal.feed(mode).unwrap();
            assert_eq!(
                terminal.encode_key("Tab", true, false, false).unwrap(),
                b"\x1b[Z"
            );
            let mut reply = terminal.feed(&query[..split]).unwrap();
            reply.extend(terminal.feed(&query[split..]).unwrap());
            assert_eq!(reply, answer, "mode={mode:?} split={split}");
            terminal.feed(b"\x1b[=1u").unwrap();
            assert_eq!(
                terminal.encode_key("Tab", true, false, false).unwrap(),
                b"\x1b[9;2u"
            );
            assert_eq!(terminal.feed(query).unwrap(), b"\x1bP0+r\x1b\\");
        }
    }
}

#[test]
fn hosted_backarrow_capabilities_follow_the_actual_key_and_keyboard_profile() {
    let query = b"\x1bP+q6b62;6B6273\x1b\\";
    for (mode, byte) in [
        (b"".as_slice(), b'\x7f'),
        (b"\x1b[?67h", 8),
        (b"\x1b[?67l", b'\x7f'),
    ] {
        let expected = format!("\x1bP1+r6b62={byte:02X};6B6273={byte:02X}\x1b\\");
        for split in 0..=query.len() {
            let mut terminal = Terminal::new(2, 8).unwrap();
            terminal.enable_native_keyboard_reporting();
            terminal.feed(mode).unwrap();
            terminal.feed(b"\x1b[>4;2m\x1b[>4;1f\x1b[=1u").unwrap();
            assert_eq!(
                terminal
                    .encode_key("Backspace", false, false, false)
                    .unwrap(),
                [byte]
            );
            let mut reply = terminal.feed(&query[..split]).unwrap();
            reply.extend(terminal.feed(&query[split..]).unwrap());
            assert_eq!(reply, expected.as_bytes(), "mode={mode:?} split={split}");
            terminal.feed(b"\x1b[=8u").unwrap();
            assert_eq!(terminal.feed(query).unwrap(), b"\x1bP0+r\x1b\\");
        }
    }
}
