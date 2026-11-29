use jterm_engine::{
    colors::TerminalDefaultColors,
    frame::{Delta, Limits, Stamp},
    terminal::Terminal,
};
const LIMITS: Limits = Limits {
    max_rows: 128,
    max_cols: 400,
    max_cells: 51200,
};
fn theme() -> TerminalDefaultColors {
    TerminalDefaultColors {
        foreground: (1, 2, 3),
        background: (8, 9, 10),
        cursor: (1, 2, 3),
        ..Default::default()
    }
}

#[test]
fn reversal_without_colors_recaptures_immutable_frames_and_deltas() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.feed(b"A\x1b[7mB\x1b[0;38;2;1;2;3mC").unwrap();
    let before = terminal.frame().unwrap();
    terminal.feed(b"\x1b[?5h").unwrap();
    let reversed = terminal.frame().unwrap();
    assert!(!before.reverse_video());
    assert!(reversed.reverse_video());
    assert!(reversed.paint_colors().is_none());
    assert_eq!(before.rows(), reversed.rows());
    assert!(reversed.stamp().revision > before.stamp().revision);
    let delta = before.delta_to(&reversed).unwrap();
    assert!(delta.rows.is_empty());
    assert_eq!(before.apply(&delta, LIMITS).unwrap(), reversed);
    let raw = Delta::new(
        reversed.stamp(),
        Stamp {
            revision: reversed.stamp().revision + 1,
            ..reversed.stamp()
        },
        reversed.cursor(),
        Vec::new(),
    );
    assert!(reversed.apply(&raw, LIMITS).unwrap().reverse_video());
    terminal.feed(b"\x1b[?5h\x1b[?5$p").unwrap();
    assert_eq!(terminal.frame().unwrap(), reversed);
    terminal.feed(b"\x1b[?5l").unwrap();
    let restored = terminal.frame().unwrap();
    assert!(!restored.reverse_video());
    assert_eq!(
        reversed
            .apply(&reversed.delta_to(&restored).unwrap(), LIMITS)
            .unwrap(),
        restored
    );
}

#[test]
fn dynamic_visible_slots_swap_and_writes_survive_transitions_at_every_split() {
    let packet = b"\x1b]10;#112233;#445566;#112233\x1b\\\x1b]4;0;#123456;7;#abcdef;8;#345678;15;#123123\x1b\\\x1b[?5h\x1b]10;?;?;?\x1b\\\x1b]4;0;?;7;?;8;?;15;?\x1b\\\x1b[?5$p";
    let expected = b"\x1b]10;rgb:4444/5555/6666\x1b\\\x1b]11;rgb:1111/2222/3333\x1b\\\x1b]12;rgb:4444/5555/6666\x1b\\\x1b]4;0;rgb:abab/cdcd/efef\x1b\\\x1b]4;7;rgb:1212/3434/5656\x1b\\\x1b]4;8;rgb:1212/3131/2323\x1b\\\x1b]4;15;rgb:3434/5656/7878\x1b\\\x1b[?5;1$y";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(3, 8).unwrap();
        terminal.set_color_defaults(theme());
        let before = terminal.frame().unwrap();
        let mut replies = terminal.feed(&packet[..split]).unwrap();
        replies.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(replies, expected, "split {split}");
        let reverse = terminal.frame().unwrap();
        assert_eq!(before.paint_colors().unwrap().defaults(), theme());
        assert_eq!(
            reverse.paint_colors().unwrap().defaults(),
            theme().reversed_screen()
        );
        terminal
            .feed(b"\x1b]10;#778899\x07\x1b]4;7;#223344\x07\x1b[?5l")
            .unwrap();
        let after = terminal.frame().unwrap();
        let colors = after.paint_colors().unwrap();
        assert_eq!(colors.effective_foreground(), (17, 34, 51));
        assert_eq!(colors.effective_background(), (119, 136, 153));
        assert_eq!(colors.palette_color(0), (34, 51, 68));
        assert_eq!(colors.palette_color(7), (171, 205, 239));
    }
}

#[test]
fn cursor_reset_theme_updates_and_mode_reset_lifetimes() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.set_color_defaults(theme());
    terminal.feed(b"\x1b[?5h").unwrap();
    assert_eq!(
        terminal
            .frame()
            .unwrap()
            .paint_colors()
            .unwrap()
            .effective_cursor(),
        (8, 9, 10)
    );
    terminal.feed(b"\x1b]12;#998877\x07\x1b]112\x07").unwrap();
    assert_eq!(
        terminal
            .frame()
            .unwrap()
            .paint_colors()
            .unwrap()
            .effective_cursor(),
        (1, 2, 3)
    );
    terminal
        .feed(b"\x1b[?5s\x1b[?5l\x1b[?5r\x1b[!p\x1b[?1049h\x1b[?1049l")
        .unwrap();
    assert!(terminal.frame().unwrap().reverse_video());
    let next = TerminalDefaultColors {
        foreground: (10, 20, 30),
        background: (40, 50, 60),
        cursor: (70, 80, 90),
        ..theme()
    };
    terminal.set_color_defaults(next);
    let reversed = terminal.frame().unwrap();
    assert_eq!(
        reversed.paint_colors().unwrap().defaults(),
        next.reversed_screen()
    );
    terminal.set_color_defaults(next);
    assert_eq!(terminal.frame().unwrap(), reversed);
    terminal.feed(b"\x1bc").unwrap();
    let reset = terminal.frame().unwrap();
    assert!(!reset.reverse_video());
    assert_eq!(reset.paint_colors().unwrap().defaults(), next);
    assert_eq!(reset.paint_colors().unwrap().foreground_override(), None);
    assert_eq!(terminal.feed(b"\x1b[?5$p").unwrap(), b"\x1b[?5;2$y");
    assert_eq!(terminal.feed(b"\x1b[?5r\x1b[?5$p").unwrap(), b"\x1b[?5;1$y");
    let restored = terminal.frame().unwrap();
    assert!(restored.reverse_video());
    assert_eq!(
        restored.paint_colors().unwrap().defaults(),
        next.reversed_screen()
    );
}

#[test]
fn custom_cursor_and_unconfigured_late_theme_follow_explicit_policy() {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.feed(b"\x1b[?5h").unwrap();
    terminal.set_color_defaults(theme());
    let reversed = terminal.frame().unwrap();
    assert!(reversed.reverse_video());
    assert_eq!(
        reversed.paint_colors().unwrap().defaults(),
        theme().reversed_screen()
    );
    assert_eq!(
        reversed.paint_colors().unwrap().effective_cursor(),
        theme().background
    );
    terminal.feed(b"\x1b]12;#998877\x07\x1b[?5l").unwrap();
    assert_eq!(
        terminal
            .frame()
            .unwrap()
            .paint_colors()
            .unwrap()
            .effective_cursor(),
        (153, 136, 119)
    );
    terminal.feed(b"\x1b[?5h").unwrap();
    assert_eq!(
        terminal
            .frame()
            .unwrap()
            .paint_colors()
            .unwrap()
            .effective_cursor(),
        (153, 136, 119)
    );
}
