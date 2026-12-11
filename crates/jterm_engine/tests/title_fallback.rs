use jterm_engine::{
    terminal::Terminal,
    titles::{TitleState, MAX_WINDOW_TITLE_CHARS},
};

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

#[test]
fn hosted_plain_title_validates_the_tail_beyond_its_storage_limit() {
    let capped = "a".repeat(MAX_WINDOW_TITLE_CHARS);
    let valid = format!("\x1b]0;{capped}界\x1b\\");
    let mut invalid = format!("\x1b]2;{capped}").into_bytes();
    invalid.extend_from_slice(b"\xff\x07");
    let query = b"\x1b[20t\x1b[21t";

    for (value, expected, rejected) in [
        (valid.as_bytes(), capped.as_str(), 0),
        (invalid.as_slice(), "seed", 1),
    ] {
        let report = format!("\x1b]L{expected}\x1b\\\x1b]l{expected}\x1b\\");
        for split in 0..=value.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.enable_window_updates();
            terminal.feed(b"\x1b]0;seed\x07").unwrap();
            assert_eq!(
                terminal.take_window_updates().title.as_deref(),
                Some("seed")
            );
            terminal.feed(&value[..split]).unwrap();
            terminal.feed(&value[split..]).unwrap();
            assert_eq!(terminal.feed(query).unwrap(), report.as_bytes(), "{split}");
            assert_eq!(terminal.unsupported_count(), rejected, "{split}");
            assert_eq!(
                terminal.take_window_updates().title.as_deref(),
                (rejected == 0).then_some(expected),
                "{split}"
            );
        }
    }
}

#[test]
fn hosted_title_modes_encode_hex_and_report_state_across_partitions() {
    let packet = concat!(
        "\x1b]0;seed\x07\x1bP$q>t\x1b\\",
        "\x1b[>0;1t\x1b]2;4d49584544\x07\x1b[21t",
        "\x1b[>T\x1bP$q>0t\x1b\\\x1b[>1T",
        "\x1b]2;\x07\x1b]2;41ZZ\x07\x1b[21t",
        "\x1b]2;410A42\x07\x1b[21t",
        "\x1b[>0:2T\x1bP$q>t\x1b\\",
        "\x1b[>2;3t\x1b]2;界\u{301}\x07\x1b[21t\x1bP$q>t\x1b\\",
        "\x1b[?1049h\x1bc\x1bP$q>t\x1b\\\x1b[21t",
    );
    let expected = concat!(
        "\x1bP1$r>0;0;0;0t\x1b\\\x1b]l4D49584544\x1b\\",
        "\x1bP1$r>1t\x1b\\\x1b]lMIXED\x1b\\\x1b]lA\x1b\\",
        "\x1bP1$r>0;0;0;0t\x1b\\",
        "\x1b]l界\u{301}\x1b\\\x1bP1$r>0;0;1;1t\x1b\\",
        "\x1bP1$r>0;0;0;0t\x1b\\\x1b]l界\u{301}\x1b\\",
    );
    for observe in [false, true] {
        for split in 0..=packet.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.enable_window_updates();
            if observe {
                terminal.observe_command_blocks();
            }
            let mut replies = terminal.feed(&packet.as_bytes()[..split]).unwrap();
            replies.extend(terminal.feed(&packet.as_bytes()[split..]).unwrap());
            assert_eq!(replies, expected.as_bytes(), "{split}, observe={observe}");
            assert_eq!(terminal.window_title(), Some("界\u{301}"));
        }
    }

    let mut disabled = Terminal::new(4, 8).unwrap();
    let replies = disabled
        .feed(b"\x1b[>0;1t\x1b]2;41\x07\x1b[21t\x1b[#S\x1bP$q>t\x1b\\")
        .unwrap();
    assert_eq!(replies, b"\x1bP0$r\x1b\\");
    assert_eq!(disabled.window_title(), None);
}

#[test]
fn hosted_title_stack_direct_slots_keep_the_circular_position() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_window_updates();
    let packet = concat!(
        "\x1b[#S\x1b]0;direct\x07\x1b[22;0;3t\x1b[#S",
        "\x1b]0;ordinary\x07\x1b[22;0t\x1b[#S",
        "\x1b]0;current\x07\x1b[23;0;3:1t\x1b[21t",
        "\x1b[23;0;3t\x1b[21t\x1b[#S",
        "\x1b[23;0t\x1b[21t\x1b[#S",
    );
    assert_eq!(
        terminal.feed(packet.as_bytes()).unwrap(),
        b"\x1b[0;10#S\x1b[0;10#S\x1b[1;10#S\x1b]lcurrent\x1b\\\x1b]ldirect\x1b\\\x1b[1;10#S\x1b]lordinary\x1b\\\x1b[0;10#S"
    );
    for index in 0..10 {
        terminal
            .feed(format!("\x1b]0;{index}\x07\x1b[22;0t").as_bytes())
            .unwrap();
    }
    assert_eq!(
        terminal
            .feed(b"\x1b]2;new\x07\x1b[23;0t\x1b[21t\x1b[#S\x1b[23;0;10t\x1b[21t")
            .unwrap(),
        b"\x1b]lnew\x1b\\\x1b[0;10#S\x1b]l9\x1b\\"
    );
}
