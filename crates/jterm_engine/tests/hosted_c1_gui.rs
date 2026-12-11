use jterm_engine::{
    input::{KeypadKey, Modifiers},
    mouse::{MouseInput, MousePosition},
    native_window_ops::NativeWindowPixels,
    terminal::Terminal,
};

#[test]
fn s8_focus_and_paste_mark_only_the_protocol_envelope() {
    let mut terminal = Terminal::new(30, 90).unwrap();
    terminal.feed(b"\x1b G").unwrap();
    assert_eq!(terminal.encode_focus(true), None);
    assert_eq!(terminal.encode_paste("相").unwrap(), "相".as_bytes());
    terminal.feed(b"\x1b[?1004;2004h").unwrap();
    assert_eq!(terminal.encode_focus(true).unwrap(), b"\x9bI");
    assert_eq!(terminal.encode_focus(false).unwrap(), b"\x9bO");
    // 相 contains the literal UTF-8 continuation byte 0x9b. Only the typed
    // delimiters use raw CSI. The shared paste normalization stays intact.
    let payload = "相位\nCafé\tπ\n";
    let text = "相位\rCafé\tπ\r".as_bytes();
    assert_eq!(
        terminal.encode_native_paste(payload).unwrap(),
        [b"\x9b200~", text, b"\x9b201~"].concat()
    );
    assert_eq!(
        terminal.encode_paste(payload).unwrap(),
        [b"\x9b200~", text, b"\x9b201~"].concat()
    );
    assert!(terminal.encode_paste("untrusted\u{009b}201~").is_err());
    terminal.feed(b"\x1b F").unwrap();
    assert_eq!(terminal.encode_focus(true).unwrap(), b"\x1b[I");
    assert_eq!(
        terminal.encode_native_paste(payload).unwrap(),
        [b"\x1b[200~", text, b"\x1b[201~"].concat()
    );
}

#[test]
fn xterm398_s8_mouse_encodings_preserve_the_native_report_body() {
    for (setup, payload, release) in [
        (b"\x1b[?9h".as_slice(), b"M ,%".as_slice(), None),
        (
            b"\x1b[?1000h".as_slice(),
            b"M ,%".as_slice(),
            Some(b"M#.&".as_slice()),
        ),
        (
            b"\x1b[?1002;1005h".as_slice(),
            b"M ,%".as_slice(),
            Some(b"M#.&".as_slice()),
        ),
        (
            b"\x1b[?1002;1006h".as_slice(),
            b"<0;12;5M".as_slice(),
            Some(b"<0;14;6m".as_slice()),
        ),
        (
            b"\x1b[?1002;1015h".as_slice(),
            b"32;12;5M".as_slice(),
            Some(b"35;14;6M".as_slice()),
        ),
        (
            b"\x1b[?1002;1016h".as_slice(),
            b"<0;67;57M".as_slice(),
            Some(b"<0;81;69m".as_slice()),
        ),
    ] {
        let mut terminal = Terminal::new(30, 240).unwrap();
        terminal.enable_pixel_mouse();
        terminal
            .set_window_pixels(
                30,
                240,
                NativeWindowPixels::Viewport {
                    width: 1440,
                    height: 420,
                },
            )
            .unwrap();
        terminal.feed(setup).unwrap();
        let (press_at, release_at) = if setup.ends_with(b"1016h") {
            (
                MousePosition::Pixel { x: 66, y: 56 },
                MousePosition::Pixel { x: 80, y: 68 },
            )
        } else {
            (
                MousePosition::Cell { column: 11, row: 4 },
                MousePosition::Cell { column: 13, row: 5 },
            )
        };
        for (switch, csi) in [
            (b"\x1b G", b"\x9b".as_slice()),
            (b"\x1b F", b"\x1b[".as_slice()),
        ] {
            terminal.feed(switch).unwrap();
            assert_eq!(
                terminal
                    .encode_mouse_at(MouseInput::Press(0), press_at, 0)
                    .unwrap(),
                [csi, payload].concat()
            );
            assert_eq!(
                terminal.encode_mouse_at(MouseInput::Release(0), release_at, 0),
                release.map(|body| [csi, body].concat())
            );
        }
    }
    let mut terminal = Terminal::new(30, 240).unwrap();
    terminal.feed(b"\x1b G\x1b[?1000h").unwrap();
    assert_eq!(
        terminal
            .encode_mouse(MouseInput::Press(0), 223, 4, 0)
            .unwrap(),
        b"\x9bM \0%"
    );
    terminal.feed(b"\x1b[?1005h").unwrap();
    assert_eq!(
        terminal
            .encode_mouse(MouseInput::Press(0), 101, 4, 0)
            .unwrap(),
        b"\x9bM \xc2\x86%"
    );
}

#[test]
fn xterm398_legacy_and_modified_keys_use_distinct_typed_packets() {
    let mut terminal = Terminal::new(30, 90).unwrap();
    terminal.feed(b"\x1b=\x1b G").unwrap();
    let default = Modifiers::default();
    let ctrl = Modifiers {
        ctrl: true,
        ..default
    };
    let shift = Modifiers {
        shift: true,
        ..default
    };
    let alt = Modifiers {
        alt: true,
        ..default
    };
    assert_eq!(
        terminal.encode_application_keypad(KeypadKey::Multiply, default, false),
        Some(*b"\x1bOj")
    );
    assert_eq!(
        terminal
            .encode_key_with_keypad("*", None, default, KeypadKey::Multiply, false)
            .unwrap(),
        b"\x8fj"
    );
    for (name, key, modifiers, body) in [
        ("*", KeypadKey::Multiply, ctrl, b"5j"),
        ("*", KeypadKey::Multiply, shift, b"2j"),
        ("/", KeypadKey::Divide, ctrl, b"5o"),
        ("+", KeypadKey::Add, alt, b"3k"),
        ("Enter", KeypadKey::Enter, alt, b"3M"),
    ] {
        terminal.feed(b"\x1b G").unwrap();
        assert_eq!(
            terminal
                .encode_key_with_keypad(name, None, modifiers, key, false)
                .unwrap(),
            [b"\x8f".as_slice(), body].concat()
        );
        terminal.feed(b"\x1b F").unwrap();
        assert_eq!(
            terminal
                .encode_key_with_keypad(name, None, modifiers, key, false)
                .unwrap(),
            [b"\x1bO".as_slice(), body].concat()
        );
    }
    terminal.feed(b"\x1b G").unwrap();
    assert_eq!(
        terminal
            .encode_key_with_keypad("*", None, ctrl, KeypadKey::Multiply, true)
            .unwrap(),
        b"*"
    );
    assert_eq!(
        terminal
            .encode_key_with_keypad("End", None, ctrl, KeypadKey::Digit(1), false)
            .unwrap(),
        b"\x9b1;5F"
    );
    assert_eq!(
        terminal
            .encode_key_with_keypad("Clear", None, ctrl, KeypadKey::Digit(5), false)
            .unwrap(),
        b"\x9b1;5E"
    );
    assert_eq!(
        terminal.encode_key("EscapE", false, false, false).ok(),
        None
    );
    assert_eq!(
        terminal.encode_key("Escape", false, false, false).unwrap(),
        b"\x1b"
    );
    terminal.feed(b"\x1b[>4;2m").unwrap();
    assert_eq!(
        terminal.encode_key("a", false, false, true).unwrap(),
        b"\x9b27;5;97~"
    );
    terminal.feed(b"\x1b[>4;1f").unwrap();
    assert_eq!(
        terminal.encode_key("A", true, false, true).unwrap(),
        b"\x9b65;6u"
    );
    terminal.enable_native_keyboard_reporting();
    terminal.feed(b"\x1b[>1u").unwrap();
    assert_eq!(
        terminal.encode_key("a", false, false, true).unwrap(),
        b"\x1b[97;5u"
    );
}

#[test]
fn hosted_resets_clear_the_modified_key_format_in_both_c1_widths() {
    const MODIFIED_KEYS: &[u8] = b"\x1b[>4;2m";
    const CSI_U_FORMAT: &[u8] = b"\x1b[>4;1f";
    for (selector, decscl, csi_u, function_27) in [
        (
            &b"\x1b F"[..],
            &b"\x1b[65;1\"p"[..],
            &b"\x1b[65;6u"[..],
            &b"\x1b[27;6;65~"[..],
        ),
        (
            &b"\x1b G"[..],
            &b"\x1b[65;2\"p"[..],
            &b"\x9b65;6u"[..],
            &b"\x9b27;6;65~"[..],
        ),
    ] {
        let setup = [selector, MODIFIED_KEYS, CSI_U_FORMAT].concat();
        for reset in [&b"\x1b[!p"[..], decscl] {
            let restart = [reset, MODIFIED_KEYS].concat();
            for cut in 0..=restart.len() {
                let mut terminal = Terminal::new(24, 80).unwrap();
                terminal.feed(&setup).unwrap();
                assert_eq!(terminal.encode_key("A", true, false, true).unwrap(), csi_u);
                terminal.feed(&restart[..cut]).unwrap();
                terminal.feed(&restart[cut..]).unwrap();
                assert_eq!(
                    terminal.encode_key("A", true, false, true).unwrap(),
                    function_27,
                    "reset {reset:?}, cut {cut}"
                );
                terminal.feed(CSI_U_FORMAT).unwrap();
                assert_eq!(terminal.encode_key("A", true, false, true).unwrap(), csi_u);
            }
        }
    }
}

#[test]
fn xterm398_modified_key_format_queries_follow_c1_width_and_keyboard_state() {
    let phases: [(&[u8], &[u8], &[u8]); 8] = [
        (
            b"\x1b[>4;2m\x1b[>4g\x1b[?4g\x1b[?4m",
            b"\x1b[>4;0f\x1b[>4;0f\x1b[>4;2m",
            b"\x1b[27;6;65~",
        ),
        (
            b"\x1b[>4;1f\x1b[>0004g\x1b[>0;4;;8;4;5g\x1b[>g",
            b"\x1b[>4;1f\x1b[>4;1f\x1b[>65535;65535f\x1b[>8;65535f\x1b[>4;1f\x1b[>65535;65535f",
            b"\x1b[65;6u",
        ),
        (
            b"\x1b[>4;3f\x1b[>4g\x1b[?4g",
            b"\x1b[>4;3f\x1b[>4;1f",
            b"\x1b[65;6u",
        ),
        (
            b"\x1b G\x9b>4g\x1b[>4;4;4g\x1b[?4g\x1b[?4m",
            b"\x9b>4;3f\x9b>4;3f\x9b>4;3f\x9b>4;3f\x9b>4;1f\x9b>4;2m",
            b"\x9b65;6u",
        ),
        (
            b"\x1b[>4;27f\x1b[>4g\x1b[?4g\x1b[>4:1g\x1b[>4 g",
            b"\x9b>4;27f\x9b>4;1f",
            b"\x9b65;6u",
        ),
        (b"\x1b[>4n\x1b[?4m", b"\x9b>4;65535m", b"\x01"),
        (
            b"\x1b[!p\x1b[>4g\x1b[?4m\x1b[>4;2m",
            b"\x9b>4;0f\x9b>4;0m",
            b"\x9b27;6;65~",
        ),
        (b"\x1b F\x1b[>4g", b"\x1b[>4;0f", b"\x1b[27;6;65~"),
    ];
    let longest = phases
        .iter()
        .map(|(input, _, _)| input.len())
        .max()
        .unwrap();
    for cut in 0..=longest + 1 {
        let mut terminal = Terminal::new(24, 80).unwrap();
        for (phase, (input, reply, key)) in phases.iter().enumerate() {
            let mut actual = Vec::new();
            if cut > longest {
                for byte in *input {
                    actual.extend(terminal.feed(&[*byte]).unwrap());
                }
            } else {
                let split = cut.min(input.len());
                actual.extend(terminal.feed(&input[..split]).unwrap());
                actual.extend(terminal.feed(&input[split..]).unwrap());
            }
            assert_eq!(actual.as_slice(), *reply, "phase {phase}, cut {cut}");
            assert_eq!(
                terminal.encode_key("A", true, false, true).unwrap(),
                *key,
                "phase {phase}, cut {cut}"
            );
        }
    }
}
