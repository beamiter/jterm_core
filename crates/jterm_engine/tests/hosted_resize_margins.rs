use jterm_engine::{grid::RawRowId, screen::ScreenState, terminal::Terminal};

const QUERY: &[u8] = b"\x1b[6n\x1b[1$w\x1b[?6$p\x1b[?69$p\x1bP$qr\x1b\\\x1bP$qs\x1b\\";

#[test]
fn hosted_geometry_changes_reset_active_origin_and_margins_like_xterm() {
    for lr in [false, true] {
        let setup = format!(
            "{}\x1b[2;3r\x1b[?6h\x1b[2;2H",
            if lr { "\x1b[?69h\x1b[3;6s" } else { "" }
        );
        for (rows, cols) in [(4, 10), (5, 8), (5, 10), (4, 8)] {
            for reflow in [false, true] {
                for fragmented in [false, true] {
                    let mut terminal = Terminal::new(4, 8).unwrap();
                    if reflow {
                        terminal.enable_primary_reflow();
                    }
                    if fragmented {
                        terminal.observe_command_blocks();
                        for byte in setup.bytes() {
                            terminal.feed(&[byte]).unwrap();
                        }
                    } else {
                        terminal.feed(setup.as_bytes()).unwrap();
                    }
                    terminal.resize(rows, cols).unwrap();
                    let changed = (rows, cols) != (4, 8);
                    let physical_column = if lr { 4 } else { 2 };
                    let (row, column, state, origin, vertical, horizontal) = if changed {
                        (
                            3,
                            physical_column,
                            '@',
                            2,
                            format!("1;{rows}"),
                            format!("1;{cols}"),
                        )
                    } else {
                        (
                            2,
                            2,
                            'A',
                            1,
                            "2;3".into(),
                            if lr { "3;6".into() } else { "1;8".into() },
                        )
                    };
                    let expected = format!("\x1b[{row};{column}R\x1bP1$u3;{physical_column};1;@;@;{state};0;2;@;BBBB\x1b\\\x1b[?6;{origin}$y\x1b[?69;{}$y\x1bP1$r{vertical}r\x1b\\\x1bP1$r{horizontal}s\x1b\\", if lr { 1 } else { 2 });
                    assert_eq!(
                        terminal.feed(QUERY).unwrap(),
                        expected.as_bytes(),
                        "LR{lr} {rows}x{cols} reflow{reflow} fragmented{fragmented}"
                    );
                    if changed {
                        terminal.feed(b"\x1b[1;1HX").unwrap();
                        assert_eq!(terminal.frame().unwrap().rows()[0].cells[0].character, 'X');
                        if rows == 5 {
                            terminal.feed(b"\x1b[3;1H\nY").unwrap();
                            assert_eq!(terminal.frame().unwrap().rows()[3].cells[0].character, 'Y');
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn failed_hosted_resize_does_not_reset_active_margin_state() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal
        .feed(b"\x1b[?69h\x1b[3;6s\x1b[2;3r\x1b[?6h\x1b[2;2H")
        .unwrap();
    let before = terminal.feed(QUERY).unwrap();
    assert!(terminal
        .resize_with(5, 10, || Err("PTY refused resize".into()))
        .is_err());
    assert_eq!(terminal.feed(QUERY).unwrap(), before);
}

#[test]
fn native_physical_resize_preserves_its_partial_margins_and_origin() {
    let mut screen = ScreenState::new(4, 8);
    screen.origin_mode = true;
    screen.scroll_region_top = 1;
    screen.scroll_region_bottom = 2;
    assert!(screen
        .resize_geometry(5, 10, 0, || RawRowId::UNTRACKED)
        .is_some());
    assert!(screen.origin_mode);
    assert_eq!(
        (screen.scroll_region_top, screen.scroll_region_bottom),
        (1, 2)
    );
}
