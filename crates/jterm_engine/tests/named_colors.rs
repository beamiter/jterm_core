use jterm_engine::{
    colors::{ColorState, TerminalDefaultColors},
    terminal::Terminal,
};

#[test]
fn hosted_x11_names_match_native_queries_at_every_split() {
    for (name, expected) in [
        ("RED", "ffff/0000/0000"),
        ("LightGoldenrodYellow", "fafa/fafa/d2d2"),
        ("light goldenrod yellow", "fafa/fafa/d2d2"),
        ("gray50", "7f7f/7f7f/7f7f"),
        ("grey50", "7f7f/7f7f/7f7f"),
        ("green", "0000/ffff/0000"),
        ("maroon", "b0b0/3030/6060"),
        ("RebeccaPurple", "6666/3333/9999"),
    ] {
        let packet = format!("\x1b]10;{name};{name};{name}\x07\x1b]10;?;?;?\x07");
        let reply = format!(
            "\x1b]10;rgb:{expected}\x07\x1b]11;rgb:{expected}\x07\x1b]12;rgb:{expected}\x07"
        );
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(3, 12).unwrap();
            terminal.set_color_defaults(TerminalDefaultColors::default());
            terminal.feed(b"TEXT\x1b[2;3H").unwrap();
            let before = terminal.frame().unwrap();
            let mut actual = terminal.feed(&packet.as_bytes()[..split]).unwrap();
            actual.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
            assert_eq!(actual, reply.as_bytes(), "{name} split={split}");
            let after = terminal.frame().unwrap();
            assert_eq!(after.rows(), before.rows());
            assert_eq!(after.cursor(), before.cursor());
        }
    }
}

#[test]
fn named_palette_entries_keep_pair_order_and_strict_alias_spelling() {
    let mut terminal = Terminal::new(3, 12).unwrap();
    terminal.set_color_defaults(TerminalDefaultColors::default());
    terminal.feed(b"\x1b]4;2;#112233\x07").unwrap();
    assert_eq!(terminal.feed(b"\x1b]4;1;red;2; red;3;RebeccaPurple\x1b\\\x1b]4;1;?;2;?;3;?\x1b\\").unwrap(),
        b"\x1b]4;1;rgb:ffff/0000/0000\x1b\\\x1b]4;2;rgb:1111/2222/3333\x1b\\\x1b]4;3;rgb:6666/3333/9999\x1b\\");
    for rejected in [
        "red ",
        "r e d",
        "light  goldenrod yellow",
        "light\tgoldenrod yellow",
        "red\u{a0}",
        "gray101",
        "transparent",
    ] {
        let packet = format!("\x1b]11;#112233\x07\x1b]11;{rejected}\x07\x1b]11;?\x07");
        assert_eq!(
            terminal.feed(packet.as_bytes()).unwrap(),
            b"\x1b]11;rgb:1111/2222/3333\x07",
            "{rejected:?}"
        );
    }
}

#[test]
fn named_colors_require_host_color_authority_and_leave_legacy_grammars_unchanged() {
    let mut terminal = Terminal::new(3, 12).unwrap();
    assert!(terminal
        .feed(b"\x1b]11;red\x07\x1b]11;?\x07")
        .unwrap()
        .is_empty());
    assert!(terminal.paint_colors().is_none());
    let mut legacy = ColorState::new(TerminalDefaultColors::default());
    assert!(legacy.apply_ember_osc("11", "red", b"\x07").is_empty());
    assert_eq!(legacy.dynamic_bg, None);
    assert_eq!(ColorState::parse_color_spec("red"), None);
    assert_eq!(
        jterm_engine::colors::DynamicColorState::parse_frost_color_spec("red"),
        None
    );
}
