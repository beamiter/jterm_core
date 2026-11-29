use jterm_engine::{frame::Limits, terminal::Terminal};

const LIMITS: Limits = Limits {
    max_rows: 128,
    max_cols: 400,
    max_cells: 51200,
};

fn seeded(protected: bool) -> Terminal {
    let mut terminal = Terminal::new(4, 8).unwrap();
    if protected {
        terminal.feed(b"\x1b[1\"q").unwrap();
    }
    terminal.feed(b"ABCDEFGHI\x1b[1;2H").unwrap();
    assert!(terminal.frame().unwrap().rows()[0].wrapped);
    terminal
}

#[test]
fn clear_right_breaks_soft_wrapping_for_copy_and_publishes_wrap_only_changes() {
    for (packet, expected, protected) in [
        (b"\x1b[K".as_slice(), "A\nI", false),
        (b"\x1b[0K", "A\nI", false),
        (b"\x1b[X", "A CDEFGH\nI", false),
        (b"\x1b[0X", "A CDEFGH\nI", false),
        (b"\x1b[65535X", "A\nI", false),
        (b"\x1b[?K", "ABCDEFGH\nI", true),
    ] {
        for split in 0..=packet.len() {
            let mut terminal = seeded(protected);
            let before = terminal.frame().unwrap();
            terminal.feed(&packet[..split]).unwrap();
            terminal.feed(&packet[split..]).unwrap();
            let next = terminal.frame().unwrap();
            assert!(!next.rows()[0].wrapped, "{packet:?} split {split}");
            assert!(before.rows()[0].wrapped);
            assert_eq!(next.cursor(), before.cursor());
            assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[1;2R");
            let delta = before.delta_to(&next).unwrap();
            assert_eq!(delta.rows.len(), 1);
            assert_eq!(before.apply(&delta, LIMITS).unwrap(), next);
            if protected {
                assert_eq!(before.rows()[0].cells, next.rows()[0].cells);
            }
            terminal.feed(b"\x1b[4;1H\n\n").unwrap();
            let page = terminal.history_page(0, 2).unwrap();
            assert_eq!(page.selection_text(0, 0, 1, 1).unwrap(), expected);
            assert_eq!(terminal.unsupported_count(), 0);
        }
    }
}

#[test]
fn left_and_whole_line_erasure_preserve_soft_wrap_marks() {
    for packet in [b"\x1b[1K".as_slice(), b"\x1b[2K", b"\x1b[?1K", b"\x1b[?2K"] {
        for protected in [false, true] {
            let mut terminal = seeded(protected);
            let before = terminal.frame().unwrap();
            terminal.feed(packet).unwrap();
            let next = terminal.frame().unwrap();
            assert!(next.rows()[0].wrapped, "{packet:?} protected{protected}");
            assert_eq!(next.cursor(), before.cursor());
        }
    }
}

#[test]
fn clear_right_ignores_horizontal_margins_without_changing_cursor_bounds() {
    for (setup, packet, first_row, column) in [
        (
            b"\x1b[?69h\x1b[3;6s\x1b[1;4H".as_slice(),
            b"\x1b[X".as_slice(),
            "ABC EFGH",
            4,
        ),
        (b"\x1b[?69h\x1b[3;6s\x1b[1;4H", b"\x1b[K", "ABC     ", 4),
        (b"\x1b[?69h\x1b[3;6s\x1b[1;8H", b"\x1b[X", "ABCDEFG ", 8),
        (
            b"\x1b[?69h\x1b[3;6s\x1b[?6h\x1b[1;1H",
            b"\x1b[X",
            "AB DEFGH",
            1,
        ),
    ] {
        let mut terminal = seeded(false);
        terminal.feed(setup).unwrap();
        let before = terminal.frame().unwrap();
        terminal.feed(packet).unwrap();
        let next = terminal.frame().unwrap();
        assert!(!next.rows()[0].wrapped);
        assert_eq!(next.cursor(), before.cursor());
        assert_eq!(
            next.rows()[0]
                .cells
                .iter()
                .map(|c| c.character)
                .collect::<String>(),
            first_row
        );
        assert_eq!(
            terminal.feed(b"\x1b[6n").unwrap(),
            format!("\x1b[1;{column}R").as_bytes()
        );
    }
}

#[test]
fn erased_continuation_stays_a_hard_line_when_primary_grid_reflows() {
    for packet in [b"\x1b[K".as_slice(), b"\x1b[X"] {
        let mut terminal = seeded(false);
        terminal.enable_primary_reflow();
        terminal.feed(packet).unwrap();
        terminal.resize(4, 16).unwrap();
        let frame = terminal.frame().unwrap();
        assert!(!frame.rows()[0].wrapped);
        assert_eq!(frame.rows()[0].cells[8].character, ' ');
        assert_eq!(frame.rows()[1].cells[0].character, 'I');
    }
}
