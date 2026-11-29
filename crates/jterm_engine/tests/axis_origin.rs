use jterm_engine::{screen::ScreenState, terminal::Terminal};

#[test]
fn hosted_absolute_axis_commands_normalize_the_other_origin_axis_at_every_split() {
    for origin in [false, true] {
        for (command, row, column, relative_row, relative_column) in [
            (
                "\x1b[2G",
                if origin { 1 } else { 0 },
                if origin { 3 } else { 1 },
                1,
                3,
            ),
            (
                "\x1b[2`",
                if origin { 1 } else { 0 },
                if origin { 3 } else { 1 },
                1,
                3,
            ),
            (
                "\x1b[2d",
                if origin { 2 } else { 1 },
                if origin { 2 } else { 0 },
                2,
                2,
            ),
        ] {
            let setup = format!(
                "\x1b[?69h\x1b[1;8s{}\x1b[H\x1b7\x1b[2;4r\x1b[3;8s\x1b8",
                if origin { "\x1b[?6h" } else { "" }
            );
            let packet = format!("{setup}{command}X\x1b[6n\x1b[1$w");
            let expected = if origin {
                format!(
                    "\x1b[{relative_row};{relative_column}R\x1bP1$u{};{};1;@;@;A;0;2;@;BBBB\x1b\\",
                    row + 1,
                    column + 2
                )
            } else {
                format!(
                    "\x1b[{};{}R\x1bP1$u{};{};1;@;@;@;0;2;@;BBBB\x1b\\",
                    row + 1,
                    column + 2,
                    row + 1,
                    column + 2
                )
            };
            for observed in [false, true] {
                for split in 0..=packet.len() {
                    let mut terminal = Terminal::new(4, 8).unwrap();
                    if observed {
                        terminal.observe_command_blocks();
                    }
                    let mut replies = terminal.feed(&packet.as_bytes()[..split]).unwrap();
                    replies.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
                    assert_eq!(
                        replies,
                        expected.as_bytes(),
                        "origin{origin} command{command:?} split{split}"
                    );
                    let frame = terminal.frame().unwrap();
                    assert_eq!(frame.rows()[row].cells[column].character, 'X');
                    assert_eq!(
                        frame
                            .rows()
                            .iter()
                            .flat_map(|row| row.cells.iter())
                            .filter(|cell| cell.character == 'X')
                            .count(),
                        1
                    );
                }
            }
        }
    }
}

#[test]
fn invalid_absolute_axis_namespaces_do_not_reposition_the_restored_cursor() {
    for command in ["\x1b[?2G", "\x1b[>2`", "\x1b[?2d", "\x1b[2 G", "\x1b[2 d"] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal
            .feed(b"\x1b[?69h\x1b[1;8s\x1b[?6h\x1b[H\x1b7\x1b[2;4r\x1b[3;8s\x1b8")
            .unwrap();
        let before = terminal.frame().unwrap();
        terminal.feed(command.as_bytes()).unwrap();
        let after = terminal.frame().unwrap();
        assert_eq!(after.cursor(), before.cursor(), "{command:?}");
        assert_eq!(after.rows(), before.rows());
    }
}

#[test]
fn native_axis_setters_keep_their_original_independent_axis_behavior() {
    let mut screen = ScreenState::new(4, 8);
    screen.origin_mode = true;
    screen.scroll_region_top = 1;
    screen.scroll_region_bottom = 3;
    screen.cursor_row = 0;
    screen.set_cursor_column(2);
    assert_eq!(screen.cursor_row, 0);
}
