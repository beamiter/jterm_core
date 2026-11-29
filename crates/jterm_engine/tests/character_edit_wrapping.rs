use jterm_engine::{frame::Limits, screen::ScreenState, terminal::Terminal};
const LIMITS: Limits = Limits {
    max_rows: 128,
    max_cols: 400,
    max_cells: 51200,
};

fn seeded(setup: &[u8]) -> Terminal {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.feed(b"ABCDEFGHI").unwrap();
    terminal.feed(setup).unwrap();
    assert!(terminal.frame().unwrap().rows()[0].wrapped);
    terminal
}

#[test]
fn character_edit_wrap_marks_follow_xterm_copy_at_every_input_split() {
    for (setup, command, copied, wrapped) in [
        (
            b"\x1b[1;3H".as_slice(),
            b"\x1b[@".as_slice(),
            "AB CDEFGI",
            true,
        ),
        (b"\x1b[1;3H", b"\x1b[2@", "AB  CDEFI", true),
        (b"\x1b[1;3H", b"\x1b[P", "ABDEFGH\nI", false),
        (b"\x1b[1;3H", b"\x1b[2P", "ABEFGH\nI", false),
        (b"\x1b[?69h\x1b[3;6s\x1b[1;3H", b"\x1b[@", "AB CDEGHI", true),
        (
            b"\x1b[?69h\x1b[3;6s\x1b[1;3H",
            b"\x1b[2@",
            "AB  CDGHI",
            true,
        ),
        (
            b"\x1b[?69h\x1b[3;6s\x1b[1;3H",
            b"\x1b[P",
            "ABDEF GH\nI",
            false,
        ),
        (
            b"\x1b[?69h\x1b[3;6s\x1b[1;3H",
            b"\x1b[2P",
            "ABEF  GH\nI",
            false,
        ),
        (
            b"\x1b[?69h\x1b[3;6s\x1b[1;6H",
            b"\x1b[65535@",
            "ABCDE GHI",
            true,
        ),
        (
            b"\x1b[?69h\x1b[3;6s\x1b[1;6H",
            b"\x1b[65535P",
            "ABCDE GH\nI",
            false,
        ),
    ] {
        for split in 0..=command.len() {
            let mut terminal = seeded(setup);
            let before = terminal.frame().unwrap();
            terminal.feed(&command[..split]).unwrap();
            terminal.feed(&command[split..]).unwrap();
            let after = terminal.frame().unwrap();
            assert_eq!(after.rows()[0].wrapped, wrapped, "{command:?} split{split}");
            assert_eq!(after.cursor(), before.cursor());
            assert!(before.rows()[0].wrapped);
            assert_eq!(
                before
                    .apply(&before.delta_to(&after).unwrap(), LIMITS)
                    .unwrap(),
                after
            );
            terminal.feed(b"\x1b[?69l\x1b[4;1H\n\n").unwrap();
            let history = terminal.history_page(0, 2).unwrap();
            assert_eq!(history.selection_text(0, 0, 1, 1).unwrap(), copied);
            assert_eq!(terminal.unsupported_count(), 0);
        }
    }
}

#[test]
fn insert_mode_preserves_partial_continuations_and_other_rows_on_print() {
    let setup = b"\x1b[?69h\x1b[3;6s\x1b[1;3H\x1b[4h";
    let mut terminal = seeded(setup);
    terminal.feed(b"Z").unwrap();
    let frame = terminal.frame().unwrap();
    assert!(frame.rows()[0].wrapped);
    assert_eq!(
        frame.rows()[0]
            .cells
            .iter()
            .map(|c| c.character)
            .collect::<String>(),
        "ABZCDEGH"
    );
    assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;4R");
    terminal.feed(b"\x1b[4l\x1b[?69l\x1b[4;1H\n\n").unwrap();
    assert_eq!(
        terminal
            .history_page(0, 2)
            .unwrap()
            .selection_text(0, 0, 1, 1)
            .unwrap(),
        "ABZCDEGHI"
    );
}

#[test]
fn rejected_character_edits_outside_horizontal_margins_leave_the_grid_unchanged() {
    for position in [b"\x1b[1;1H".as_slice(), b"\x1b[1;8H", b"\x1b[1;8HZ"] {
        for command in [
            b"\x1b[@".as_slice(),
            b"\x1b[P",
            b"\x1b[65535@",
            b"\x1b[65535P",
        ] {
            let mut terminal = seeded(b"\x1b[?69h\x1b[3;6s");
            terminal.feed(position).unwrap();
            let before = terminal.frame().unwrap();
            terminal.feed(command).unwrap();
            let after = terminal.frame().unwrap();
            if before.cursor().pending_wrap && command.ends_with(b"@") {
                let mut cursor = before.cursor();
                cursor.pending_wrap = false;
                assert_eq!(after.rows(), before.rows());
                assert_eq!(after.cursor(), cursor);
            } else {
                assert_eq!(after, before);
            }
        }
    }
}

#[test]
fn admitted_character_edits_clear_pending_wrap_but_only_deletion_breaks_the_join() {
    for (command, wrapped, copied) in [
        (b"\x1b[@".as_slice(), true, "ABCDEFGBI"),
        (b"\x1b[P".as_slice(), false, "ABCDEFGB\nI"),
    ] {
        let mut terminal = seeded(b"\x1b[1;8HZ");
        assert!(terminal.frame().unwrap().cursor().pending_wrap);
        terminal.feed(command).unwrap();
        let frame = terminal.frame().unwrap();
        assert!(!frame.cursor().pending_wrap);
        assert_eq!(frame.rows()[0].wrapped, wrapped);
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;8R");
        terminal.feed(b"B").unwrap();
        assert!(terminal.frame().unwrap().cursor().pending_wrap);
        assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;8R");
        terminal.feed(b"\x1b[4;1H\n\n").unwrap();
        assert_eq!(
            terminal
                .history_page(0, 2)
                .unwrap()
                .selection_text(0, 0, 1, 1)
                .unwrap(),
            copied
        );
    }
}

#[test]
fn character_edit_wrap_policy_reaches_primary_reflow_without_changing_native_deletion() {
    for (command, joined) in [(b"\x1b[@".as_slice(), true), (b"\x1b[P".as_slice(), false)] {
        let mut terminal = seeded(b"\x1b[?69h\x1b[3;6s\x1b[1;3H");
        terminal.enable_primary_reflow();
        terminal.feed(command).unwrap();
        terminal.resize(4, 16).unwrap();
        let frame = terminal.frame().unwrap();
        if joined {
            assert_eq!(frame.rows()[0].cells[8].character, 'I');
        } else {
            assert_eq!(frame.rows()[1].cells[0].character, 'I');
        }
    }
    let mut native = ScreenState::new(4, 8);
    native.grid.row_wrapped[0] = true;
    native.cursor_col = 2;
    native.delete_characters(1).unwrap();
    assert!(native.grid.row_wrapped[0]);
}
