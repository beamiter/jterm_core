use jterm_engine::colors::TerminalDefaultColors;
use jterm_engine::terminal::Terminal;

const QUERY: &[u8] = b"\x1b[?996n";
const DARK: &[u8] = b"\x1b[?997;1n";
const LIGHT: &[u8] = b"\x1b[?997;2n";

fn light() -> TerminalDefaultColors {
    TerminalDefaultColors {
        foreground: (0, 0, 0),
        background: (255, 255, 255),
        ..TerminalDefaultColors::default()
    }
}

#[test]
fn color_scheme_query_and_mode_follow_wire_order_across_every_split() {
    // Wire protocol from Contour's color-palette update notifications extension.
    let input = b"\x1b[?2031$p\x1b[?996n\x1b[?2031h\x1b[?2031$p\
                  \x1b]11;#ffffff\x07\x1b[?996n\x1b[?2031l\x1b[?2031$p\
                  \x1b]111\x1b\\\x1b[?996n\x1b[6n";
    let expected = b"\x1b[?2031;2$y\x1b[?997;1n\x1b[?2031;1$y\x1b[?997;2n\
                     \x1b[?2031;2$y\x1b[?997;1n\x1b[1;1R";
    for cut in 0..=input.len() {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal.set_color_defaults(TerminalDefaultColors::default());
        let mut replies = terminal.feed(&input[..cut]).unwrap();
        replies.extend(terminal.feed(&input[cut..]).unwrap());
        assert_eq!(replies, expected, "cut {cut}");
        assert_eq!(terminal.unsupported_count(), 0);
    }
}

#[test]
fn color_scheme_query_requires_the_private_dsr_and_host_colors() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    assert_eq!(
        terminal.feed(b"\x1b[?2031h\x1b[?2031$p\x1b[?996n").unwrap(),
        b"\x1b[?2031;0$y"
    );
    assert_eq!(terminal.set_color_defaults_with_report(light()), None);
    let malformed = b"\x1b[996n\x1b[>996n\x1b[?996!n\x1b[?996;0n\
                      \x1b[?996:0n\x1b[?997;1n\x1b[?996n\x1b[?2031$p";
    let mut replies = Vec::new();
    for byte in malformed {
        replies.extend(terminal.feed(std::slice::from_ref(byte)).unwrap());
    }
    assert_eq!(replies, b"\x1b[?997;2n\x1b[?2031;2$y");
}

#[test]
fn subscribed_theme_changes_use_the_effective_background_through_resets() {
    let mut terminal = Terminal::new(2, 8).unwrap();
    let dark = TerminalDefaultColors::default();
    assert_eq!(terminal.set_color_defaults_with_report(light()), None);
    assert_eq!(terminal.set_color_defaults_with_report(dark), None);
    assert!(terminal.feed(b"\x1b[?2031h").unwrap().is_empty());
    assert_eq!(
        terminal.set_color_defaults_with_report(light()),
        Some(LIGHT)
    );
    assert_eq!(terminal.set_color_defaults_with_report(light()), None);
    let another_light = TerminalDefaultColors {
        background: (230, 230, 230),
        ..light()
    };
    assert_eq!(terminal.set_color_defaults_with_report(another_light), None);
    assert!(terminal.feed(b"\x1b]11;#ffffff\x07").unwrap().is_empty());
    assert_eq!(terminal.set_color_defaults_with_report(dark), None);
    assert_eq!(terminal.feed(QUERY).unwrap(), LIGHT);
    assert!(terminal.feed(b"\x1b]111\x07").unwrap().is_empty());
    assert_eq!(terminal.feed(QUERY).unwrap(), DARK);

    assert!(terminal.feed(b"\x1b[?1049h\x1b[!p").unwrap().is_empty());
    assert_eq!(
        terminal.set_color_defaults_with_report(light()),
        Some(LIGHT)
    );
    assert!(terminal.feed(b"\x1b[?1049l\x1b[?2031l").unwrap().is_empty());
    assert_eq!(terminal.set_color_defaults_with_report(dark), None);
    assert!(terminal.feed(b"\x1b[?2031h\x1bc").unwrap().is_empty());
    assert_eq!(terminal.set_color_defaults_with_report(light()), None);
    assert_eq!(
        terminal.feed(b"\x1b[?2031$p\x1b[?996n").unwrap(),
        b"\x1b[?2031;2$y\x1b[?997;2n"
    );
}
