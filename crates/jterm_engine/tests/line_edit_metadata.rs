use jterm_engine::{
    frame::{CellFrame, Limits},
    terminal::Terminal,
};
const LIMITS: Limits = Limits {
    max_rows: 128,
    max_cols: 400,
    max_cells: 51200,
};
fn text(frame: &CellFrame, row: usize) -> String {
    frame.rows()[row]
        .cells
        .iter()
        .map(|c| c.character)
        .collect()
}

#[test]
fn hosted_line_edits_home_the_column_and_clear_pending_wrap_at_every_split() {
    for setup in [b"\x1b[2;5H".as_slice(), b"\x1b[2;8HZ"] {
        for command in [b"\x1b[L".as_slice(), b"\x1b[M"] {
            for split in 0..=command.len() {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.feed(setup).unwrap();
                terminal.feed(&command[..split]).unwrap();
                terminal.feed(&command[split..]).unwrap();
                assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;1R");
                assert!(!terminal.frame().unwrap().cursor().pending_wrap);
                terminal.feed(b"Q").unwrap();
                assert_eq!(terminal.frame().unwrap().rows()[1].cells[0].character, 'Q');
                assert_eq!(terminal.history_rows(), 0);
            }
        }
    }
}

#[test]
fn full_width_line_edits_move_wrap_marks_and_publish_exact_deltas() {
    for (seed, command, wrapped_row, first, second) in [
        (
            b"ABCDEFGHI\x1b[1;1H".as_slice(),
            b"\x1b[L".as_slice(),
            1,
            "        ",
            "ABCDEFGH",
        ),
        (
            b"\x1b[2;1HABCDEFGHI\x1b[1;1H",
            b"\x1b[M",
            0,
            "ABCDEFGH",
            "I       ",
        ),
    ] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(seed).unwrap();
        let before = terminal.frame().unwrap();
        terminal.feed(command).unwrap();
        let next = terminal.frame().unwrap();
        for (index, row) in next.rows().iter().enumerate() {
            assert_eq!(row.wrapped, index == wrapped_row);
        }
        assert_eq!(text(&next, 0), first);
        assert_eq!(text(&next, 1), second);
        assert_eq!(
            before
                .apply(&before.delta_to(&next).unwrap(), LIMITS)
                .unwrap(),
            next
        );
        assert_eq!(terminal.history_rows(), 0);
        terminal.feed(b"\x1b[4;1H\n\n\n").unwrap();
        let page = terminal.history_page(0, 3).unwrap();
        let copied = page.selection_text(0, 0, 2, 1).unwrap();
        if wrapped_row == 1 {
            assert_eq!(copied, "\nABCDEFGHI");
        } else {
            assert_eq!(copied, "ABCDEFGHI\n ");
        }
    }
}

#[test]
fn partial_line_edits_keep_physical_wrap_marks_and_outside_cells() {
    for (command, second) in [
        (b"\x1b[L".as_slice(), "I CDEF  "),
        (b"\x1b[M".as_slice(), "I       "),
    ] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal
            .feed(b"ABCDEFGHI\x1b[?69h\x1b[3;6s\x1b[1;4H")
            .unwrap();
        terminal.feed(command).unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(text(&frame, 0), "AB    GH");
        assert_eq!(text(&frame, 1), second);
        assert!(frame.rows()[0].wrapped);
        assert!(!frame.rows()[1].wrapped);
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;3R");
    }
    for command in [b"\x1b[L".as_slice(), b"\x1b[M"] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(b"\x1b[?69h\x1b[3;6s\x1b[2;6HZ").unwrap();
        terminal.feed(command).unwrap();
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;3R");
        assert!(!terminal.frame().unwrap().cursor().pending_wrap);
    }
}

#[test]
fn line_edits_outside_scroll_margins_preserve_the_entire_frame() {
    for setup in [
        b"\x1b[2;3r\x1b[1;5H".as_slice(),
        b"\x1b[2;3r\x1b[4;5H",
        b"\x1b[?69h\x1b[3;6s\x1b[2;1H",
        b"\x1b[?69h\x1b[3;6s\x1b[2;8H",
        b"\x1b[?69h\x1b[3;6s\x1b[2;8HZ",
    ] {
        for command in [b"\x1b[L".as_slice(), b"\x1b[M"] {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.feed(setup).unwrap();
            let before = terminal.frame().unwrap();
            terminal.feed(command).unwrap();
            assert_eq!(terminal.frame().unwrap(), before);
        }
    }
}

#[test]
fn full_width_line_edit_boundaries_retain_untouched_and_moved_continuations() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"ABCDEFGHI\x1b[2;3r\x1b[2;1H\x1b[L").unwrap();
    let frame = terminal.frame().unwrap();
    assert!(frame.rows()[0].wrapped);
    assert!(!frame.rows()[1].wrapped);
    assert_eq!(text(&frame, 2), "I       ");
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal
        .feed(b"\x1b[2;1HABCDEFGHI\x1b[4;1HZ\x1b[2;3r\x1b[2;1H\x1b[L")
        .unwrap();
    let frame = terminal.frame().unwrap();
    assert!(!frame.rows()[1].wrapped);
    assert!(frame.rows()[2].wrapped);
    assert_eq!(text(&frame, 2), "ABCDEFGH");
    assert_eq!(text(&frame, 3), "Z       ");
}

#[test]
fn large_line_edit_counts_blank_only_the_admitted_region() {
    for command in [b"\x1b[65535L".as_slice(), b"\x1b[65535M"] {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal
            .feed(b"TOP\x1b[2;1HABCDEFGHI\x1b[4;1HEND\x1b[2;3r\x1b[2;5H")
            .unwrap();
        terminal.feed(command).unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(text(&frame, 0), "TOP     ");
        assert_eq!(text(&frame, 1), "        ");
        assert_eq!(text(&frame, 2), "        ");
        assert_eq!(text(&frame, 3), "END     ");
        assert!(!frame.rows()[1].wrapped && !frame.rows()[2].wrapped);
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;1R");
    }
}
