use jterm_engine::{terminal::Terminal, titles::TitleState};

#[test]
fn hosted_title_pop_fills_only_selected_fields_from_older_frames() {
    let window = "\x1b]0;A\x07\x1b[22;2t\x1b]0;B\x07\x1b[22;1t\x1b]0;C\x07";
    let icon = "\x1b]0;A\x07\x1b[22;1t\x1b]0;B\x07\x1b[22;2t\x1b]0;C\x07";
    let query = "\x1b[20t\x1b[21t";
    let ca = "\x1b]LC\x1b\\\x1b]lA\x1b\\";
    let ac = "\x1b]LA\x1b\\\x1b]lC\x1b\\";
    for (name, packet, expected) in [
        (
            "window",
            format!("{window}\x1b[23;2t{query}"),
            ca.to_owned(),
        ),
        (
            "window-keeps-older-frame",
            format!("{window}\x1b[23;2t{query}\x1b]2;D\x07\x1b[23;2t{query}"),
            ca.repeat(2),
        ),
        ("icon", format!("{icon}\x1b[23;1t{query}"), ac.to_owned()),
        (
            "icon-keeps-older-frame",
            format!("{icon}\x1b[23;1t{query}\x1b]1;D\x07\x1b[23;1t{query}"),
            ac.repeat(2),
        ),
        (
            "both",
            format!("{window}\x1b[23;0t{query}"),
            "\x1b]LB\x1b\\\x1b]lA\x1b\\".to_owned(),
        ),
        (
            "both-repeated",
            format!("{window}\x1b[23;0t{query}\x1b]0;D\x07\x1b[23;0t{query}"),
            "\x1b]LB\x1b\\\x1b]lA\x1b\\\x1b]LD\x1b\\\x1b]lA\x1b\\".to_owned(),
        ),
        (
            "empty",
            format!("\x1b]0;C\x07\x1b[23;0t{query}"),
            "\x1b]LC\x1b\\\x1b]lC\x1b\\".to_owned(),
        ),
        (
            "matched",
            format!("\x1b]0;A\x07\x1b[22;0t\x1b]0;C\x07\x1b[23;0t{query}"),
            "\x1b]LA\x1b\\\x1b]lA\x1b\\".to_owned(),
        ),
    ] {
        for observed in [false, true] {
            for split in 0..=packet.len() {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.enable_window_updates();
                if observed {
                    terminal.observe_command_blocks();
                }
                let before = terminal.frame().unwrap();
                let mut replies = terminal.feed(&packet.as_bytes()[..split]).unwrap();
                replies.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
                assert_eq!(
                    replies,
                    expected.as_bytes(),
                    "{name} split{split} observed{observed}"
                );
                let after = terminal.frame().unwrap();
                assert_eq!(after.cursor(), before.cursor());
                assert_eq!(after.rows(), before.rows());
            }
        }
    }
}

#[test]
fn native_title_pop_keeps_its_original_missing_field_behavior() {
    let mut titles = TitleState::default();
    titles.set_osc("0", "A");
    titles.save(2);
    titles.set_osc("0", "B");
    titles.save(1);
    titles.set_osc("0", "C");
    titles.restore(2);
    assert_eq!(titles.window_title, "C");
    assert_eq!(titles.icon_title, "C");
    assert_eq!(titles.title_stack.len(), 1);
    titles.restore(2);
    assert_eq!(titles.window_title, "A");
}
