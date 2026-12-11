use jterm_engine::{native_window_ops::NativeWindowPixels, terminal::Terminal};

const QUERY: &[u8] = b"\x1b[?2048$p";
const SUBSCRIBE: &[u8] = b"\x1b[?2048h";
const INITIAL: &[u8] = b"\x1b[48;5;8;0;0t";

#[test]
fn subscription_and_mode_queries_follow_wire_order_at_every_split() {
    // `CSI 48` follows the in-band resize protocol and Ghostty's size encoder.
    let packet = b"\x1b[?2048$p\x1b[?2004;2048h\x1b[?2048$p\x1b[6n\x1b[?2048h\
                   \x1b[?2048:1l\x1b[?2048:1$p\x1b[?2048$p\x1b[?2048l\x1b[?2048$p";
    let expected = b"\x1b[?2048;2$y\x1b[48;5;8;0;0t\x1b[?2048;1$y\x1b[1;1R\x1b[48;5;8;0;0t\
                      \x1b[?2048;1$y\x1b[?2048;2$y";
    for cut in 0..=packet.len() {
        let mut terminal = Terminal::new(5, 8).unwrap();
        assert_eq!(terminal.feed(QUERY).unwrap(), b"\x1b[?2048;0$y");
        assert!(terminal.feed(SUBSCRIBE).unwrap().is_empty());
        terminal.enable_in_band_resize();
        let mut replies = terminal.feed(&packet[..cut]).unwrap();
        replies.extend(terminal.feed(&packet[cut..]).unwrap());
        assert_eq!(replies, expected, "cut {cut}");
    }
}

#[test]
fn save_soft_reset_and_alternate_keep_subscription_but_ris_retires_it() {
    let mut terminal = Terminal::new(5, 8).unwrap();
    terminal.enable_in_band_resize();
    assert_eq!(terminal.feed(SUBSCRIBE).unwrap(), INITIAL);
    assert_eq!(
        terminal
            .feed(b"\x1b[?1049h\x1b[!p\x1b[?1049l\x1b[?2048s\x1b[?2048l\x1b[?2048$p")
            .unwrap(),
        b"\x1b[?2048;2$y"
    );
    assert_eq!(terminal.feed(b"\x1b[?2048r").unwrap(), INITIAL);
    assert_eq!(
        terminal.feed(b"\x1bc\x1b[?2048r\x1b[?2048$p").unwrap(),
        b"\x1b[?2048;2$y"
    );
}

#[test]
fn host_reports_each_committed_text_area_change_with_physical_pixels() {
    let mut terminal = Terminal::new(5, 8).unwrap();
    terminal.enable_in_band_resize();
    let cell = NativeWindowPixels::Cell {
        width: 9,
        height: 18,
    };
    assert_eq!(
        terminal
            .set_window_pixels_with_report(5, 8, cell, || Ok(()))
            .unwrap(),
        None
    );
    assert_eq!(terminal.feed(SUBSCRIBE).unwrap(), b"\x1b[48;5;8;90;72t");
    let viewport = NativeWindowPixels::Viewport {
        width: 137,
        height: 149,
    };
    assert!(terminal
        .resize_with_window_report(7, 11, Some(viewport), || Err("resize refused".into()))
        .is_err());
    assert_eq!(terminal.feed(SUBSCRIBE).unwrap(), b"\x1b[48;5;8;90;72t");

    assert_eq!(
        terminal
            .resize_with_window_report(7, 11, Some(viewport), || Ok(()))
            .unwrap(),
        Some(b"\x1b[48;7;11;149;137t".to_vec())
    );
    assert_eq!(
        terminal
            .resize_with_window_report(7, 11, Some(viewport), || Ok(()))
            .unwrap(),
        None
    );
    assert_eq!(
        terminal
            .set_window_pixels_with_report(7, 11, cell, || Ok(()))
            .unwrap(),
        Some(b"\x1b[48;7;11;126;99t".to_vec())
    );
    assert_eq!(
        terminal
            .resize_with_window_report(8, 11, None, || Ok(()))
            .unwrap(),
        Some(b"\x1b[48;8;11;0;0t".to_vec())
    );
    terminal.feed(b"\x1b[?2048l").unwrap();
    assert_eq!(
        terminal
            .resize_with_window_report(5, 8, Some(cell), || Ok(()))
            .unwrap(),
        None
    );
}
