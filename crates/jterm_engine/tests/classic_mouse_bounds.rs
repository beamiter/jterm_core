use jterm_engine::{
    mouse::{MouseInput, MousePosition},
    native_window_ops::NativeWindowPixels,
    protocol_state::TerminalModes,
    terminal::Terminal,
};

#[test]
fn hosted_classic_coordinates_use_the_xterm_sentinel_without_changing_the_other_axis() {
    let mut terminal = Terminal::new(40, 256).unwrap();
    terminal.feed(b"\x1b[?1002h").unwrap();
    let generation = terminal.mouse_report_generation();
    for (column, row, modifiers, press, release) in [
        (
            221,
            2,
            0,
            b"\x1b[M\x20\xfe\x23".as_slice(),
            b"\x1b[M\x23\xfe\x23".as_slice(),
        ),
        (222, 2, 0, b"\x1b[M\x20\xff\x23", b"\x1b[M\x23\xff\x23"),
        (223, 2, 0, b"\x1b[M\x20\0\x23", b"\x1b[M\x23\0\x23"),
        (255, 3, 0, b"\x1b[M\x20\0\x24", b"\x1b[M\x23\0\x24"),
        (223, 2, 28, b"\x1b[M\x3c\0\x23", b"\x1b[M\x3f\0\x23"),
    ] {
        assert_eq!(
            terminal
                .encode_mouse(MouseInput::Press(0), column, row, modifiers)
                .unwrap(),
            press
        );
        assert_eq!(
            terminal
                .encode_mouse(MouseInput::Release(0), column, row, modifiers)
                .unwrap(),
            release
        );
    }
    assert_eq!(
        terminal
            .encode_mouse(MouseInput::Motion(Some(0)), 223, 3, 0)
            .unwrap(),
        b"\x1b[M\x40\0\x24"
    );
    assert_eq!(terminal.mouse_report_generation(), generation);
    assert!(terminal
        .encode_mouse(MouseInput::Motion(None), 223, 3, 0)
        .is_none());
    assert!(terminal
        .encode_mouse(MouseInput::Press(0), 256, 3, 0)
        .is_none());
    assert!(terminal
        .encode_mouse(MouseInput::Press(0), 3, 40, 0)
        .is_none());
    terminal.feed(b"\x1b[?1000h").unwrap();
    assert!(terminal
        .encode_mouse(MouseInput::Motion(Some(0)), 223, 3, 0)
        .is_none());
    terminal.feed(b"\x1b[?9h").unwrap();
    assert_eq!(
        terminal
            .encode_mouse(MouseInput::Press(0), 223, 2, 28)
            .unwrap(),
        b"\x1b[M\x20\0\x23"
    );
    assert!(terminal
        .encode_mouse(MouseInput::Release(0), 223, 2, 0)
        .is_none());
}

#[test]
fn native_classic_clamping_and_other_hosted_encodings_are_unchanged() {
    let mut native = TerminalModes::default();
    native.insert(1000);
    assert_eq!(
        native.get_mouse_report(0, 223, 223).unwrap(),
        b"\x1b[M\x20\xff\xff"
    );
    let mut terminal = Terminal::new(40, 256).unwrap();
    for (mode, expected) in [
        (1005, b"\x1b[M\x20\xc4\x80\x24".as_slice()),
        (1006, b"\x1b[<0;224;4M"),
        (1015, b"\x1b[32;224;4M"),
    ] {
        terminal
            .feed(format!("\x1b[?1000;{mode}h").as_bytes())
            .unwrap();
        assert_eq!(
            terminal
                .encode_mouse(MouseInput::Press(0), 223, 3, 0)
                .unwrap(),
            expected
        );
    }
    terminal.enable_pixel_mouse();
    terminal
        .set_window_pixels(
            40,
            256,
            NativeWindowPixels::Viewport {
                width: 512,
                height: 80,
            },
        )
        .unwrap();
    terminal.feed(b"\x1b[?1016h").unwrap();
    assert_eq!(
        terminal
            .encode_mouse_at(
                MouseInput::Press(0),
                MousePosition::Pixel { x: 223, y: 63 },
                0
            )
            .unwrap(),
        b"\x1b[<0;224;64M"
    );
}
