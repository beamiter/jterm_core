use jterm_engine::{colors::TerminalDefaultColors, terminal::Terminal, Color};

fn terminal() -> Terminal {
    let mut terminal = Terminal::new(3, 12).unwrap();
    terminal.set_color_defaults(TerminalDefaultColors::default());
    terminal
}

#[test]
fn palette_push_pop_and_reports_preserve_paint_and_partition_order() {
    let packet = b"\x1b]10;#112233\x1b\\\x1b]11;#223344\x1b\\\x1b]12;#334455\x1b\\\x1b]4;1;#445566\x1b\\\x1b[#P\x1b[#R\x1b]10;#abcdef\x1b\\\x1b]4;1;#123456\x1b\\\x1b[#Q\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b]12;?\x1b\\\x1b]4;1;?\x1b\\\x1b[#R\x1b[6n";
    let expected = b"\x1b[?1;1#Q\x1b]10;rgb:1111/2222/3333\x1b\\\x1b]11;rgb:2222/3333/4444\x1b\\\x1b]12;rgb:3333/4444/5555\x1b\\\x1b]4;1;rgb:4444/5555/6666\x1b\\\x1b[?0;1#Q\x1b[1;12R";
    for split in 0..=packet.len() {
        let mut terminal = terminal();
        terminal.feed(b"\x1b[31;44m123456789012").unwrap();
        let before = terminal.frame().unwrap();
        let mut reply = terminal.feed(&packet[..split]).unwrap();
        reply.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(reply, expected, "split={split}");
        let after = terminal.frame().unwrap();
        assert_eq!(after.rows(), before.rows());
        assert_eq!(after.cursor(), before.cursor());
        assert_eq!(after.rows()[0].cells[0].foreground, Color::Red);
        assert_eq!(terminal.unsupported_count(), 0);
    }
}

#[test]
fn indexed_slots_zero_defaults_overflow_and_resets_match_xterm() {
    let mut terminal = terminal();
    for (packet, expected) in [
        (b"\x1b[#R".as_slice(), b"\x1b[?0;0#Q".as_slice()),
        (b"\x1b[#P\x1b[#R", b"\x1b[?1;1#Q"),
        (b"\x1b[0#P\x1b[#R", b"\x1b[?0;1#Q"),
        (b"\x1b[0#Q\x1b[#R", b"\x1b[?0;1#Q"),
        (b"\x1b[3#P\x1b[#R", b"\x1b[?3;1#Q"),
        (b"\x1b[3#Q\x1b[#R", b"\x1b[?2;1#Q"),
        (b"\x1b[#Q\x1b[#R", b"\x1b[?1;1#Q"),
        (b"\x1b[11#P\x1b[65535#Q\x1b[#R", b"\x1b[?1;1#Q"),
        (b"\x1b[;#P\x1b[#R", b"\x1b[?3;3#Q"),
    ] {
        assert_eq!(terminal.feed(packet).unwrap(), expected, "{packet:?}");
    }
    terminal.feed(&b"\x1b[#P".repeat(12)).unwrap();
    assert_eq!(terminal.feed(b"\x1b[#R").unwrap(), b"\x1b[?10;10#Q");
    assert_eq!(
        terminal
            .feed(b"\x1bc\x1b[!p\x1b[?1049h\x1b[?1049l\x1b[#R")
            .unwrap(),
        b"\x1b[?10;10#Q"
    );
    assert_eq!(
        terminal.feed(b"\x1b G\x1b[#Q\x1b[7#R").unwrap(),
        b"\x9b?9;10#Q"
    );
}

#[test]
fn saved_palette_repaints_old_frames_without_changing_host_theme_or_subscriptions() {
    let mut terminal = terminal();
    terminal.feed(b"\x1b[31mX\x1b[#P").unwrap();
    let held = terminal.frame().unwrap();
    let defaults = held.paint_colors().unwrap().defaults();
    terminal.feed(b"\x1b]4;1;#123456\x1b\\\x1b[?2031h").unwrap();
    let changed = terminal.frame().unwrap();
    assert_eq!(
        held.paint_colors().unwrap().palette_color(1),
        defaults.ansi[1]
    );
    assert_eq!(
        changed.paint_colors().unwrap().palette_color(1),
        (18, 52, 86)
    );
    let mut new_theme = defaults;
    new_theme.background = (255, 255, 255);
    assert_eq!(
        terminal.set_color_defaults_with_report(new_theme),
        Some(b"\x1b[?997;2n".as_slice())
    );
    assert!(terminal.feed(b"\x1b[#Q").unwrap().is_empty());
    let restored = terminal.frame().unwrap();
    assert_eq!(restored.rows(), held.rows());
    let colors = restored.paint_colors().unwrap();
    assert_eq!(colors.defaults(), new_theme);
    assert_eq!(colors.effective_background(), defaults.background);
    assert_eq!(colors.palette_color(1), defaults.ansi[1]);
    assert_eq!(
        changed.paint_colors().unwrap().palette_color(1),
        (18, 52, 86)
    );
}

#[test]
fn palette_namespaces_colons_and_uninitialized_slots_do_not_restore_colors() {
    let mut terminal = terminal();
    terminal.feed(b"\x1b]10;#123456\x1b\\\x1b[2#P").unwrap();
    terminal.feed(b"\x1b]10;#abcdef\x1b\\").unwrap();
    for packet in [b"\x1b[?1#Q".as_slice(), b"\x1b[1:2#Q", b"\x1b[1$Q"] {
        terminal.feed(packet).unwrap();
    }
    terminal.feed(b"\x1b[1#Q").unwrap();
    assert_eq!(
        terminal
            .frame()
            .unwrap()
            .paint_colors()
            .unwrap()
            .effective_foreground(),
        (171, 205, 239)
    );
    assert_eq!(terminal.feed(b"\x1b[#R").unwrap(), b"\x1b[?2;0#Q");
}

#[test]
fn palette_stack_restores_every_index_after_an_osc_palette_reset() {
    let mut terminal = terminal();
    let pairs = (0u16..256)
        .map(|index| {
            format!(
                "{index};#{index:02x}{:02x}{:02x}",
                (index * 3) % 256,
                (index * 7) % 256
            )
        })
        .collect::<Vec<_>>()
        .join(";");
    terminal
        .feed(format!("\x1b]4;{pairs}\x1b\\\x1b[#P\x1b]104\x1b\\").as_bytes())
        .unwrap();
    let reset = terminal.frame().unwrap();
    terminal.feed(b"\x1b[#Q").unwrap();
    let restored = terminal.frame().unwrap();
    let colors = restored.paint_colors().unwrap();
    for index in 0u16..256 {
        assert_eq!(
            colors.palette_color(index as u8),
            (
                index as u8,
                ((index * 3) % 256) as u8,
                ((index * 7) % 256) as u8
            )
        );
    }
    assert_eq!(
        reset.paint_colors().unwrap().palette_color(255),
        (238, 238, 238)
    );
    assert_eq!(terminal.unsupported_count(), 0);
}
