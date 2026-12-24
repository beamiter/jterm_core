use jterm_engine::{
    colors::TerminalDefaultColors,
    frame::{CellFrame, Delta, Limits, Stamp},
    terminal::Terminal,
};
const LIMITS: Limits = Limits {
    max_rows: 128,
    max_cols: 400,
    max_cells: 51200,
};

#[test]
fn immutable_colors_survive_theme_updates_deltas_and_history_reads() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    terminal.feed(b"one\r\ntwo\r\n").unwrap();
    let uncolored = terminal.frame().unwrap();
    assert!(uncolored.paint_colors().is_none());
    terminal.set_color_defaults(TerminalDefaultColors::default());
    let first = terminal.frame().unwrap();
    assert!(first.stamp().revision > uncolored.stamp().revision);
    assert_eq!(first.rows(), uncolored.rows());
    let before_bytes = first.retained_delivery_bytes();
    terminal.set_color_defaults(TerminalDefaultColors::default());
    assert_eq!(terminal.frame().unwrap(), first);
    terminal.feed(b"\x1b]10;?\x07").unwrap();
    assert_eq!(terminal.frame().unwrap(), first);
    let page = terminal.history_page(0, 1).unwrap();
    terminal
        .feed(b"\x1b]10;#123456\x07\x1b]4;1;#abcdef\x07")
        .unwrap();
    let next = terminal.frame().unwrap();
    assert_eq!(next.rows(), first.rows());
    assert_eq!(first.paint_colors().unwrap().dynamic_fg, None);
    assert_eq!(page.paint_colors().unwrap().dynamic_fg, None);
    assert_eq!(next.paint_colors().unwrap().dynamic_fg, Some((18, 52, 86)));
    assert_eq!(
        terminal.history_page(0, 1).unwrap().paint_colors(),
        next.paint_colors()
    );
    let delta = first.delta_to(&next).unwrap();
    assert!(delta.rows.is_empty());
    assert_eq!(first.apply(&delta, LIMITS).unwrap(), next);
    let bare = CellFrame::new(
        Stamp {
            revision: next.stamp().revision + 1,
            ..next.stamp()
        },
        next.cols(),
        next.shared_rows(),
        next.cursor(),
        LIMITS,
    )
    .unwrap();
    assert!(bare.retained_delivery_bytes() < before_bytes);
    assert_eq!(
        next.apply(&next.delta_to(&bare).unwrap(), LIMITS).unwrap(),
        bare
    );
    let raw = Delta::new(next.stamp(), bare.stamp(), next.cursor(), Vec::new());
    assert_eq!(
        next.apply(&raw, LIMITS).unwrap().paint_colors(),
        next.paint_colors()
    );
}

#[test]
fn completed_synchronized_frame_keeps_its_color_snapshot() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    terminal.set_color_defaults(TerminalDefaultColors::default());
    terminal.begin_update(true);
    terminal
        .feed(b"\x1b[?2026h\x1b]11;#112233\x07A\x1b[?2026l\x1b]11;#445566\x07B")
        .unwrap();
    let completed = terminal.take_completed_sync_frame().unwrap();
    let live = terminal.frame().unwrap();
    assert_eq!(
        completed.paint_colors().unwrap().dynamic_bg,
        Some((17, 34, 51))
    );
    assert_eq!(live.paint_colors().unwrap().dynamic_bg, Some((68, 85, 102)));
    assert_eq!(completed.rows()[0].cells[1].character, ' ');
    assert_eq!(live.rows()[0].cells[1].character, 'B');
}

#[test]
fn resolved_ink_preserves_direct_colors_across_palette_updates_and_history() {
    use jterm_engine::colors::ResolvedCellColors;
    let mut terminal = Terminal::new(2, 12).unwrap();
    terminal.enable_underline_colors();
    terminal.set_color_defaults(TerminalDefaultColors::default());
    let input = b"\x1b]4;1;#123456;241;#102030\x07\
        \x1b[4:3;31;48:2::30:1:255;58;5;241mA\
        \x1b[7;38;5;1;58:2::255:127:0mB\x1b[59mC\x1b[8mD\x1b[0m";
    for byte in input.chunks(1) {
        terminal.feed(byte).unwrap();
    }
    let frame = terminal.frame().unwrap();
    let expected = [
        ResolvedCellColors {
            foreground: (18, 52, 86),
            background: (30, 1, 255),
            underline: (16, 32, 48),
        },
        ResolvedCellColors {
            foreground: (30, 1, 255),
            background: (18, 52, 86),
            underline: (255, 127, 0),
        },
        ResolvedCellColors {
            foreground: (30, 1, 255),
            background: (18, 52, 86),
            underline: (30, 1, 255),
        },
        ResolvedCellColors {
            foreground: (18, 52, 86),
            background: (18, 52, 86),
            underline: (18, 52, 86),
        },
    ];
    terminal.feed(b"\r\nnext\r\n").unwrap();
    let history = terminal.history_page(0, 1).unwrap();
    terminal.feed(b"\x1b]4;1;#abcdef;241;#999999\x07").unwrap();
    let updated = terminal.history_page(0, 1).unwrap();
    for (col, colors) in expected.into_iter().enumerate() {
        assert_eq!(frame.resolved_colors(0, col), Some(colors));
        assert_eq!(history.resolved_colors(0, col), Some(colors));
    }
    let now = updated.resolved_colors(0, 0).unwrap();
    assert_eq!(now.foreground, (171, 205, 239));
    assert_eq!(now.background, (30, 1, 255));
    assert_eq!(now.underline, (153, 153, 153));
    assert_eq!(
        updated.resolved_colors(0, 1).unwrap().underline,
        (255, 127, 0)
    );
    assert_eq!(history.resolved_colors(1, 0), None);
    assert_eq!(frame.resolved_colors(0, usize::MAX), None);
}

#[test]
fn screen_reversal_is_applied_once_with_or_without_a_host_theme() {
    let black = (0, 0, 0);
    let white = (255, 255, 255);
    for configured in [false, true] {
        let mut terminal = Terminal::new(2, 12).unwrap();
        if configured {
            terminal.set_color_defaults(TerminalDefaultColors::default());
        }
        terminal
            .feed("\x1b[?5hA\x1b[7m界\x1b[0;30mB\x1b[38;2;0;0;0mC".as_bytes())
            .unwrap();
        let frame = terminal.frame().unwrap();
        terminal.feed(b"\r\nnext\r\n").unwrap();
        let history = terminal.history_page(0, 1).unwrap();
        terminal.feed(b"\x1b[?5l").unwrap();
        for (col, pair) in [
            (black, white),
            (white, black),
            (white, black),
            ((229, 229, 229), white),
            (black, white),
        ]
        .into_iter()
        .enumerate()
        {
            let colors = frame.resolved_colors(0, col).unwrap();
            assert_eq!((colors.foreground, colors.background), pair, "column {col}");
            assert_eq!(history.resolved_colors(0, col), Some(colors));
        }
        let restored = terminal
            .history_page(0, 1)
            .unwrap()
            .resolved_colors(0, 0)
            .unwrap();
        assert_eq!((restored.foreground, restored.background), (white, black));
    }
}

#[test]
fn truecolor_gradient_keeps_all_channel_levels_from_fragmented_sgr_to_scrollback() {
    use jterm_engine::colors::ResolvedCellColors;
    use std::fmt::Write;
    let mut input = String::from("\x1b[4:3m");
    let mut expected = Vec::new();
    for r in 0..=u8::MAX {
        let g = 255 - r;
        let b = r.rotate_left(3);
        write!(
            input,
            "\x1b[38;2;{r};{g};{b};48:2::{g}:{b}:{r};58;2;{b};{r};{g}mX"
        )
        .unwrap();
        expected.push(ResolvedCellColors {
            foreground: (r, g, b),
            background: (g, b, r),
            underline: (b, r, g),
        });
    }
    for chunk in [1, 97, input.len()] {
        let mut terminal = Terminal::new(2, 256).unwrap();
        terminal.enable_underline_colors();
        for bytes in input.as_bytes().chunks(chunk) {
            terminal.feed(bytes).unwrap();
        }
        let frame = terminal.frame().unwrap();
        terminal.feed(b"\x1b[m\r\nnext\r\n").unwrap();
        let history = terminal.history_page(0, 1).unwrap();
        for (col, &colors) in expected.iter().enumerate() {
            assert_eq!(
                frame.resolved_colors(0, col),
                Some(colors),
                "chunk {chunk} column {col}"
            );
            assert_eq!(
                history.resolved_colors(0, col),
                Some(colors),
                "chunk {chunk} column {col}"
            );
        }
    }
}
