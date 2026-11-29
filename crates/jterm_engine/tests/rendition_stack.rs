use jterm_engine::{terminal::Terminal, Color};

#[test]
fn hosted_stack_survives_fragmentation_screen_switch_soft_and_hard_reset() {
    let packet = b"\x1b[1;31;44m\x1b[#{\x1b[0;32m\x1b[?1049h\x1b[?1049l\x1b[!p\x1bc\x1b[#}X";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal.feed(&packet[..split]).unwrap();
        terminal.feed(&packet[split..]).unwrap();
        let frame = terminal.frame().unwrap();
        let cell = frame.rows()[0].cells[0];
        assert_eq!(
            (cell.foreground, cell.background),
            (Color::Red, Color::Blue),
            "split={split}"
        );
        assert!(cell.flags.bold());
    }
}

#[test]
fn alias_stack_survives_same_feed_ris() {
    let packet = b"\x1b[1;31;44m\x1b[#p\x1b[0;32m\x1bc\x1b[#qX";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal.feed(&packet[..split]).unwrap();
        terminal.feed(&packet[split..]).unwrap();
        let frame = terminal.frame().unwrap();
        let cell = frame.rows()[0].cells[0];
        assert_eq!(
            (cell.foreground, cell.background),
            (Color::Red, Color::Blue)
        );
        assert!(cell.flags.bold());
    }
}

#[test]
fn hosted_stack_restores_single_and_double_underline_components_independently() {
    use jterm_engine::UnderlineStyle;
    for (sequence, report, visual) in [
        ("4m\x1b[21#{\x1b[24m\x1b[#}", "0m", UnderlineStyle::None),
        ("24m\x1b[21#{\x1b[4m\x1b[#}", "0;4m", UnderlineStyle::Single),
        ("21m\x1b[4#{\x1b[24m\x1b[#}", "0m", UnderlineStyle::None),
        (
            "24m\x1b[4#{\x1b[21m\x1b[#}",
            "0;21m",
            UnderlineStyle::Double,
        ),
        (
            "4m\x1b[4#{\x1b[21m\x1b[#}",
            "0;4;21m",
            UnderlineStyle::Double,
        ),
        (
            "21m\x1b[21#{\x1b[4m\x1b[#}",
            "0;4;21m",
            UnderlineStyle::Double,
        ),
        (
            "4;21m\x1b[4#{\x1b[24m\x1b[#}",
            "0;4m",
            UnderlineStyle::Single,
        ),
        (
            "4;21m\x1b[21#{\x1b[24m\x1b[#}",
            "0;21m",
            UnderlineStyle::Double,
        ),
        (
            "4;21m\x1b[#{\x1b[24m\x1b[#}",
            "0;4;21m",
            UnderlineStyle::Double,
        ),
        ("4;21m\x1b7\x1b[0m\x1b8", "0;4;21m", UnderlineStyle::Double),
        ("21;4m\x1b7\x1b[0m\x1b8", "0;4;21m", UnderlineStyle::Double),
        ("4;21;24m", "0m", UnderlineStyle::None),
    ] {
        let packet = format!("\x1b[{sequence}A\x1b[1;1;1;1#|\x1bP$qm\x1b\\");
        let expected = format!("\x1b[{report}\x1bP1$r{report}\x1b\\");
        for observed in [false, true] {
            for split in 0..=packet.len() {
                let mut terminal = Terminal::new(2, 8).unwrap();
                if observed {
                    terminal.observe_command_blocks();
                }
                let mut replies = terminal.feed(&packet.as_bytes()[..split]).unwrap();
                replies.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
                assert_eq!(
                    replies,
                    expected.as_bytes(),
                    "{sequence:?} split{split} observed{observed}"
                );
                assert_eq!(
                    terminal.frame().unwrap().rows()[0].cells[0]
                        .flags
                        .underline(),
                    visual
                );
            }
        }
    }
}

#[test]
fn hosted_rectangle_reports_intersect_the_two_basic_underline_components() {
    for (first, second, expected) in [
        ("4;21", "21", b"\x1b[0;21m".as_slice()),
        ("4;21", "4", b"\x1b[0;4m"),
        ("4", "21", b"\x1b[0m"),
        ("21", "4", b"\x1b[0m"),
    ] {
        let mut terminal = Terminal::new(2, 8).unwrap();
        assert_eq!(
            terminal
                .feed(format!("\x1b[{first}mA\x1b[24;{second}mB\x1b[1;1;1;2#|").as_bytes())
                .unwrap(),
            expected
        );
    }
}

#[test]
fn hosted_stack_keeps_the_existing_exclusive_extended_underline_styles() {
    for style in [3, 4, 5] {
        for sequence in [
            format!("4:{style}m\x1b[4#{{\x1b[21m\x1b[#}}"),
            format!("24m\x1b[21#{{\x1b[4:{style}m\x1b[#}}"),
            format!("4;21m\x1b[4:{style}m"),
        ] {
            let mut terminal = Terminal::new(2, 8).unwrap();
            assert_eq!(
                terminal
                    .feed(format!("\x1b[{sequence}\x1bP$qm\x1b\\").as_bytes())
                    .unwrap(),
                format!("\x1bP1$r0;4:{style}m\x1b\\").as_bytes()
            );
        }
    }
}

#[test]
fn hosted_pop_ignores_scalar_arguments_and_restores_one_entry() {
    for (pop, first, second) in [
        ("#}", Color::Green, Color::Red),
        ("0#}", Color::Green, Color::Red),
        ("12#}", Color::Green, Color::Red),
        ("12;13#}", Color::Green, Color::Red),
        ("1#q", Color::Green, Color::Red),
        ("1:2#}", Color::Blue, Color::Green),
        ("1;2:3#}", Color::Blue, Color::Green),
        ("?0#}", Color::Blue, Color::Green),
    ] {
        let packet = format!("\x1b[31m\x1b[#{{\x1b[32m\x1b[#{{\x1b[34m\x1b[{pop}A\x1b[#}}B");
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(2, 8).unwrap();
            terminal.feed(&packet.as_bytes()[..split]).unwrap();
            terminal.feed(&packet.as_bytes()[split..]).unwrap();
            let frame = terminal.frame().unwrap();
            let cells = &frame.rows()[0].cells;
            assert_eq!(
                (cells[0].foreground, cells[1].foreground),
                (first, second),
                "{pop} split={split}",
            );
        }
    }
}
