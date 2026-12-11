use jterm_engine::{mouse::MouseInput, terminal::Terminal};

#[test]
fn horizontal_scroll_encodes_buttons_six_and_seven_in_each_mouse_protocol() {
    for (encoding, left, right) in [
        (0, b"\x1b[Mb$\x22".as_slice(), b"\x1b[Mc$\x22".as_slice()),
        (1005, b"\x1b[Mb$\x22", b"\x1b[Mc$\x22"),
        (1006, b"\x1b[<66;4;2M", b"\x1b[<67;4;2M"),
        (1015, b"\x1b[98;4;2M", b"\x1b[99;4;2M"),
    ] {
        for split in 0..=13 {
            let mut t = Terminal::new(5, 20).unwrap();
            let setup = format!("\x1b[?1000;{encoding}h");
            let at = split.min(setup.len());
            t.feed(&setup.as_bytes()[..at]).unwrap();
            t.feed(&setup.as_bytes()[at..]).unwrap();
            assert_eq!(
                t.encode_mouse(MouseInput::WheelLeft, 3, 1, 0).unwrap(),
                left
            );
            assert_eq!(
                t.encode_mouse(MouseInput::WheelRight, 3, 1, 0).unwrap(),
                right
            );
        }
    }
    let mut t = Terminal::new(5, 20).unwrap();
    t.feed(b"\x1b[?1000;1006h").unwrap();
    assert_eq!(
        t.encode_mouse(MouseInput::WheelLeft, 3, 1, 28).unwrap(),
        b"\x1b[<94;4;2M"
    );
    assert_eq!(
        t.encode_mouse(MouseInput::WheelRight, 3, 1, 28).unwrap(),
        b"\x1b[<95;4;2M"
    );
    t.feed(b"\x1b[?1000l\x1b[?9h").unwrap();
    assert!(t.encode_mouse(MouseInput::WheelLeft, 3, 1, 0).is_none());
}

#[test]
fn horizontal_wheel_does_not_take_vertical_alternate_cursor_fallback() {
    let mut t = Terminal::new(5, 20).unwrap();
    t.feed(b"\x1b[?1049;1007h").unwrap();
    assert_eq!(
        t.encode_mouse(MouseInput::WheelUp, 0, 0, 0).unwrap(),
        b"\x1b[A"
    );
    assert_eq!(
        t.encode_mouse(MouseInput::WheelDown, 0, 0, 0).unwrap(),
        b"\x1b[B"
    );
    assert!(t.encode_mouse(MouseInput::WheelLeft, 0, 0, 0).is_none());
    assert!(t.encode_mouse(MouseInput::WheelRight, 0, 0, 0).is_none());
    t.feed(b"\x1b[?1h").unwrap();
    assert_eq!(
        t.encode_mouse(MouseInput::WheelUp, 0, 0, 0).unwrap(),
        b"\x1bOA"
    );
    t.feed(b"\x1b[?1000;1006h").unwrap();
    assert_eq!(
        t.encode_mouse(MouseInput::WheelLeft, 0, 0, 0).unwrap(),
        b"\x1b[<66;1;1M"
    );
}
