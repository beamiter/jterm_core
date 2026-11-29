use jterm_engine::terminal::Terminal;

#[test]
fn hosted_ich_consumes_the_latch_outside_margins_without_erasing_cells() {
    for (graphic, right, physical, painted) in [
        ("ABCDEFGH", 8, 8, 7),
        ("ABCDEF界", 8, 8, 7),
        ("界", 2, 2, 1),
    ] {
        let setup = format!("\x1b[?69h\x1b[1;{right}s{graphic}\x1b7\x1b[3;6s\x1b8");
        for insert in [false, true] {
            let command = if insert {
                b"\x1b[@".as_slice()
            } else {
                b"\x1b[P"
            };
            for observed in [false, true] {
                for split in 0..=command.len() {
                    let mut terminal = Terminal::new(4, 8).unwrap();
                    terminal.enable_grapheme_clusters();
                    if observed {
                        terminal.observe_command_blocks();
                    }
                    // Fragment the setup too, including the wide scalar.
                    for byte in setup.bytes() {
                        terminal.feed(&[byte]).unwrap();
                    }
                    let before = terminal.frame().unwrap();
                    assert!(before.cursor().pending_wrap);
                    terminal.feed(&command[..split]).unwrap();
                    terminal.feed(&command[split..]).unwrap();
                    let after = terminal.frame().unwrap();
                    assert_eq!(after.rows(), before.rows());
                    assert_eq!(after.cursor().pending_wrap, !insert);
                    if insert {
                        assert_eq!(after.cursor().col, painted);
                    }
                    let state = if insert { '@' } else { 'H' };
                    assert_eq!(
                        terminal.feed(b"\x1b[6n\x1b[1$w").unwrap(),
                        format!(
                            "\x1b[1;{physical}R\x1bP1$u1;{physical};1;@;@;{state};0;2;@;BBBB\x1b\\"
                        )
                        .as_bytes()
                    );
                    terminal.feed(b"X").unwrap();
                    let frame = terminal.frame().unwrap();
                    let (row, col) = if insert { (0, painted) } else { (1, 2) };
                    assert_eq!(frame.rows()[row].cells[col].character, 'X');
                    let expected = if !insert {
                        "\x1b[2;4R"
                    } else if physical == 8 {
                        "\x1b[1;8R"
                    } else {
                        "\x1b[1;3R"
                    };
                    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), expected.as_bytes());
                }
            }
        }
    }
}
