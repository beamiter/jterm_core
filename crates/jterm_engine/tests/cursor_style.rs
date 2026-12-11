use jterm_engine::{terminal::Terminal, CursorShape};

#[test]
fn unsupported_cursor_styles_preserve_the_current_shape_across_feed_partitions() {
    let bytes = b"\x1b[6 q\x1b[260 q\x1b[8 q\x1b[65535 q\x1bP$q q\x1b\\";
    for split in 0..=bytes.len() {
        let mut terminal = Terminal::new(3, 12).unwrap();
        let mut reply = terminal.feed(&bytes[..split]).unwrap();
        reply.extend(terminal.feed(&bytes[split..]).unwrap());
        assert_eq!(reply, b"\x1bP1$r6 q\x1b\\", "split {split}");
        assert_eq!(terminal.frame().unwrap().cursor().shape, CursorShape::Beam);
        assert_eq!(
            terminal.feed(b"\x1b[4 q\x1bP$q q\x1b\\").unwrap(),
            b"\x1bP1$r4 q\x1b\\"
        );
    }
}

#[test]
fn invalid_style_values_do_not_change_a_painted_cursor_or_grid() {
    for (parameter, shape) in [
        (1, CursorShape::Block),
        (2, CursorShape::Block),
        (3, CursorShape::Underline),
        (4, CursorShape::Underline),
        (5, CursorShape::Beam),
        (6, CursorShape::Beam),
    ] {
        let mut terminal = Terminal::new(3, 12).unwrap();
        terminal
            .feed(format!("TEXT\x1b[2;3H\x1b[{parameter} q").as_bytes())
            .unwrap();
        let before = terminal.frame().unwrap();
        for invalid in [8, 9, 255, 256, 260, 261, 65535] {
            terminal
                .feed(format!("\x1b[{invalid} q").as_bytes())
                .unwrap();
            let after = terminal.frame().unwrap();
            assert_eq!(after.cursor(), before.cursor(), "style {invalid}");
            assert_eq!(after.rows(), before.rows());
            assert_eq!(after.cursor().shape, shape);
            assert_eq!(after.cursor_blink(), before.cursor_blink());
        }
    }
}

#[test]
fn cursor_style_reports_exact_blink_state_across_feed_partitions() {
    for (setting, reported, shape, blink) in [
        ("", 1, CursorShape::Block, true),
        ("0", 1, CursorShape::Block, true),
        ("1", 1, CursorShape::Block, true),
        ("2", 2, CursorShape::Block, false),
        ("3", 3, CursorShape::Underline, true),
        ("4", 4, CursorShape::Underline, false),
        ("5", 5, CursorShape::Beam, true),
        ("6", 6, CursorShape::Beam, false),
        ("7", 2, CursorShape::Block, false),
    ] {
        let bytes = format!("\x1b[5 q\x1b[{setting} q\x1bP$q q\x1b\\\x1b[?12$p");
        let mode = if blink { 1 } else { 2 };
        let expected = format!("\x1bP1$r{reported} q\x1b\\\x1b[?12;{mode}$y");
        for split in 0..=bytes.len() {
            let mut terminal = Terminal::new(3, 12).unwrap();
            let mut reply = terminal.feed(&bytes.as_bytes()[..split]).unwrap();
            reply.extend(terminal.feed(&bytes.as_bytes()[split..]).unwrap());
            assert_eq!(
                reply,
                expected.as_bytes(),
                "setting {setting}, split {split}"
            );
            let frame = terminal.frame().unwrap();
            assert_eq!(frame.cursor().shape, shape);
            assert_eq!(frame.cursor_blink(), blink);
        }
    }
}

#[test]
fn private_blink_mode_and_cursor_style_share_state_and_restore_independently() {
    let bytes = concat!(
        "\x1bP$q q\x1b\\\x1b[?12$p",
        "\x1b[3 q\x1b[?12l\x1bP$q q\x1b\\",
        "\x1b[?12s\x1b[?12h\x1bP$q q\x1b\\",
        "\x1b[?12r\x1bP$q q\x1b\\\x1b[?12$p",
        "\x1b[5 q\x1b[?12s\x1b[6 q\x1b[?12r\x1bP$q q\x1b\\"
    );
    let expected = concat!(
        "\x1bP1$r2 q\x1b\\\x1b[?12;2$y",
        "\x1bP1$r4 q\x1b\\",
        "\x1bP1$r3 q\x1b\\",
        "\x1bP1$r4 q\x1b\\\x1b[?12;2$y",
        "\x1bP1$r5 q\x1b\\"
    );
    for split in 0..=bytes.len() {
        let mut terminal = Terminal::new(3, 12).unwrap();
        let mut reply = terminal.feed(&bytes.as_bytes()[..split]).unwrap();
        reply.extend(terminal.feed(&bytes.as_bytes()[split..]).unwrap());
        assert_eq!(reply, expected.as_bytes(), "split {split}");
    }
}

#[test]
fn resets_restore_the_initial_steady_block_cursor() {
    for reset in ["\x1bc", "\x1b[!p"] {
        let packet = format!("\x1b[5 q{reset}\x1bP$q q\x1b\\\x1b[?12$p");
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(3, 12).unwrap();
            let mut reply = terminal.feed(&packet.as_bytes()[..split]).unwrap();
            reply.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
            assert_eq!(reply, b"\x1bP1$r2 q\x1b\\\x1b[?12;2$y");
            let frame = terminal.frame().unwrap();
            assert_eq!(frame.cursor().shape, CursorShape::Block);
            assert!(!frame.cursor_blink());
        }
    }
}

#[test]
fn cursor_position_restore_and_plain_buffer_swaps_keep_live_style() {
    for save in ["\x1b7", "\x1b[s", "\x1b[?1048h"] {
        let restore = match save {
            "\x1b7" => "\x1b8",
            "\x1b[s" => "\x1b[u",
            _ => "\x1b[?1048l",
        };
        let mut terminal = Terminal::new(3, 12).unwrap();
        terminal
            .feed(format!("\x1b[3 q{save}\x1b[6 q{restore}").as_bytes())
            .unwrap();
        assert_eq!(
            terminal.feed(b"\x1bP$q q\x1b\\").unwrap(),
            b"\x1bP1$r6 q\x1b\\"
        );
    }
    for mode in [47, 1047, 1049] {
        for style in [3, 4] {
            let packet = format!(
                "\x1b[{style} q\x1b[?{mode}h\x1b[5 q\x1b[?{mode}l\x1bP$q q\x1b\\\x1b[?12$p"
            );
            let shape = if mode == 1049 { style } else { 5 };
            let mode_state = if shape == 4 { 2 } else { 1 };
            let expected = format!("\x1bP1$r{shape} q\x1b\\\x1b[?12;{mode_state}$y");
            for split in 0..=packet.len() {
                let mut terminal = Terminal::new(3, 12).unwrap();
                let mut reply = terminal.feed(&packet.as_bytes()[..split]).unwrap();
                reply.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
                assert_eq!(
                    reply,
                    expected.as_bytes(),
                    "mode {mode}, style {style}, split {split}"
                );
            }
        }
    }
}

#[test]
fn csi_parameters_after_intermediates_do_not_apply_cursor_style() {
    for malformed in [
        b"\x1b[ 4q".as_slice(),
        b"\x1b[1 4q",
        b"\x1b[ ;4q",
        b"\x1b[ :4q",
    ] {
        let packet = [b"\x1b[6 q".as_slice(), malformed, b"\x1bP$q q\x1b\\"].concat();
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(3, 12).unwrap();
            let mut reply = terminal.feed(&packet[..split]).unwrap();
            reply.extend(terminal.feed(&packet[split..]).unwrap());
            assert_eq!(
                reply, b"\x1bP1$r6 q\x1b\\",
                "split {split}, malformed {malformed:?}"
            );
            terminal.feed(b"\x1b[4 q").unwrap();
            assert_eq!(
                terminal.feed(b"\x1bP$q q\x1b\\").unwrap(),
                b"\x1bP1$r4 q\x1b\\"
            );
        }
    }
}
