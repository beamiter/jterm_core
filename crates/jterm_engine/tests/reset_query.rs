#[path = "support/reset_query_reference.rs"]
mod reference;
use jterm_engine::{
    parser::{Event, StringKind},
    protocol_state::ProtocolState,
    screen::{Charset, SavedCursorState, ScreenState},
    semantics::{dispatch_frost_legacy_csi, dispatch_local, Dispatch, Effect},
    Color, CursorShape, HyperlinkId, TerminalGrid, UnderlineStyle,
};
use reference::Original;

fn csi(prefix: Option<u8>, intermediates: &[u8], params: &[u16]) -> Event<'static> {
    Event::Csi {
        raw_params: b"65535:0;1".to_vec(),
        params: params.to_vec(),
        colon_flags: vec![true; params.len()],
        private_prefix: prefix,
        intermediates: intermediates.to_vec(),
        final_byte: b'p',
    }
}
fn string(kind: StringKind, payload: &[u8], bel: bool) -> Event<'static> {
    Event::String {
        kind,
        payload: payload.to_vec().into(),
        bel_terminated: bel,
    }
}
fn seeded(seed: usize) -> Original {
    let mut s = ScreenState::with_grids(TerminalGrid::new(5, 9), TerminalGrid::new(5, 9));
    s.cursor_row = 3;
    s.cursor_col = 7;
    s.saved_cursor_row = 1;
    s.saved_cursor_col = 2;
    s.alt_cursor_row = 2;
    s.alt_cursor_col = 4;
    s.cursor_shape = [
        CursorShape::Block,
        CursorShape::Beam,
        CursorShape::Underline,
    ][seed % 3];
    s.saved_primary_cursor_shape = Some(CursorShape::Underline);
    s.current_fg = Color::Rgb(0, 128, 255);
    s.current_bg = Color::Indexed(201);
    s.current_flags.set_bold(true);
    s.current_flags.set_protected(seed & 1 != 0);
    s.current_flags.set_underline(UnderlineStyle::Curly);
    s.g0_charset = Charset::DecSpecialGraphics;
    s.g1_charset = Charset::DecSpecialGraphics;
    s.active_charset = Charset::DecSpecialGraphics;
    s.origin_mode = true;
    s.insert_mode = true;
    s.pending_wrap = true;
    s.scroll_region_top = 1;
    s.scroll_region_bottom = 3;
    s.use_alt_buffer = seed & 1 != 0;
    s.last_printed_char = Some('界');
    s.current_hyperlink = HyperlinkId::from_raw(65535);
    s.tab_stops = (0..9).map(|i| i % 3 == 1).collect();
    let saved = SavedCursorState {
        row: 2,
        col: 6,
        fg: Color::Red,
        bg: Color::Blue,
        flags: s.current_flags,
        g0: s.g0_charset,
        g1: s.g1_charset,
        active: s.active_charset,
        origin_mode: true,
        autowrap: false,
        pending_wrap: true,
    };
    s.saved_state = Some(saved.clone());
    s.saved_primary_screen_state = Some(saved);
    for (n, grid) in [&mut s.grid, &mut s.alt_grid].into_iter().enumerate() {
        for row in 0..grid.rows() {
            grid.row_wrapped[row] = row % 2 == n;
            grid.row_ids_mut()[row] = jterm_engine::RawRowId::new((100 + n * 5 + row) as u64);
            for col in 0..grid.cols() {
                grid[row][col].character =
                    char::from_u32(65 + (n * 45 + row * 9 + col) as u32).unwrap();
                grid[row][col].foreground = Color::Indexed((row * 9 + col) as u8);
                grid[row][col].hyperlink_id = HyperlinkId::from_raw((col + 1) as u16);
                grid[row][col].flags.set_protected(col % 2 == 0);
            }
        }
    }
    let mut p = ProtocolState::default();
    for mode in 0..=u16::MAX {
        if seed & 2 == 0 || mode % 2 == 0 {
            p.modes_mut().insert(mode);
        }
    }
    for value in [0, 0x8000, 0xffff, 0x4017] {
        p.push_keyboard_enhancement_flags(value);
    }
    p.switch_screen();
    for value in [0x5555, 0xaaaa, 0xfffe] {
        p.push_keyboard_enhancement_flags(value);
    }
    p.set_xterm_modify_other_keys(65535);
    p.set_xterm_format_other_keys(32768);
    Original {
        screen: s,
        protocol: p,
        global_bg: Color::Blue,
        output_buffer: b"existing-reply".to_vec(),
    }
}

#[test]
fn frost_cursor_keyboard_and_inline_edits_keep_the_legacy_state() {
    let mut screen = ScreenState::with_grids(TerminalGrid::new(3, 6), TerminalGrid::new(3, 6));
    let mut protocol = ProtocolState::default();
    protocol.modes_mut().insert(7);
    screen.cursor_row = 1;
    screen.cursor_col = 3;
    screen.current_fg = Color::Red;
    screen.pending_wrap = true;
    assert_eq!(
        dispatch_frost_legacy_csi(&mut screen, &mut protocol, b"", &[], b's', None, b""),
        Dispatch::Handled(Default::default()),
    );
    protocol.modes_mut().remove(&7);
    screen.cursor_row = 2;
    screen.cursor_col = 1;
    screen.current_fg = Color::Blue;
    screen.pending_wrap = false;
    dispatch_frost_legacy_csi(&mut screen, &mut protocol, b"", &[], b'u', None, b"");
    assert_eq!((screen.cursor_row, screen.cursor_col), (1, 3));
    assert_eq!(screen.current_fg, Color::Red);
    assert!(screen.pending_wrap);
    assert!(!protocol.modes().contains(&7));

    dispatch_frost_legacy_csi(
        &mut screen,
        &mut protocol,
        b"3",
        &[3],
        b'u',
        Some(b'>'),
        b"",
    );
    let Dispatch::Handled(reply) =
        dispatch_frost_legacy_csi(&mut screen, &mut protocol, b"", &[], b'u', Some(b'?'), b"")
    else {
        panic!("Frost keyboard flags query was unhandled");
    };
    assert_eq!(reply.as_slice(), &[Effect::Reply(b"\x1b[?3u".to_vec())]);

    screen.grid[1][2].character = 'a';
    screen.grid[1][3].character = 'b';
    screen.grid[1][4].character = 'c';
    let Dispatch::Handled(edit) =
        dispatch_frost_legacy_csi(&mut screen, &mut protocol, b"", &[], b'K', None, b"")
    else {
        panic!("Frost erase in line was unhandled");
    };
    assert!(matches!(edit.as_slice(), [Effect::Row(row)] if row.row == 1));
    assert_eq!(screen.grid[1][2].character, 'a');
    assert_eq!(screen.grid[1][3].character, ' ');
    assert_eq!(screen.grid[1][4].character, ' ');
    assert!(screen.pending_wrap);
}

fn snapshot(t: &Original) -> Vec<String> {
    let s = &t.screen;
    let mut out = Vec::new();
    macro_rules! fields { ($($field:ident),* $(,)?) => { $(out.push(format!("{}={:?}", stringify!($field), s.$field));)* }; }
    fields!(
        use_alt_buffer,
        cursor_row,
        cursor_col,
        saved_cursor_row,
        saved_cursor_col,
        alt_cursor_row,
        alt_cursor_col,
        cursor_shape,
        saved_primary_cursor_shape,
        saved_state,
        saved_primary_screen_state,
        insert_mode,
        last_printed_char,
        origin_mode,
        tab_stops,
        pending_wrap,
        current_fg,
        current_bg,
        current_flags,
        current_hyperlink,
        scroll_region_top,
        scroll_region_bottom,
        g0_charset,
        g1_charset,
        active_charset
    );
    for grid in [&s.grid, &s.alt_grid] {
        out.push(format!(
            "{:?}",
            (
                grid.rows(),
                grid.cols(),
                grid.to_vec(),
                &grid.row_wrapped,
                grid.row_ids()
            )
        ));
    }
    out.push(format!(
        "{:?}|{:?}|{:?}",
        t.protocol, t.global_bg, t.output_buffer
    ));
    out
}
fn run(t: &mut Original, event: &Event<'_>) -> Vec<Effect> {
    let Dispatch::Handled(effects) = dispatch_local(&mut t.screen, &mut t.protocol, event) else {
        panic!("unhandled {event:?}")
    };
    let effects = effects.into_vec();
    for effect in &effects {
        match effect {
            Effect::GlobalBackground(c) => t.global_bg = *c,
            Effect::Reply(bytes) => t.output_buffer.extend(bytes),
            _ => panic!("unexpected effect {effect:?}"),
        }
    }
    effects
}

#[test]
fn frost_csi_retains_absolute_cursor_and_ordered_mode_replies() {
    let mut terminal = seeded(0);
    let dispatch = |terminal: &mut Original, cmd, prefix, intermediates: &[u8], params: &[u16]| {
        dispatch_frost_legacy_csi(
            &mut terminal.screen,
            &mut terminal.protocol,
            b"",
            params,
            cmd,
            prefix,
            intermediates,
        )
    };
    let unchanged = snapshot(&terminal);
    let Dispatch::Handled(reply) = dispatch(&mut terminal, b'n', Some(b'?'), b"", &[6]) else {
        panic!("Frost DECXCPR request was unhandled");
    };
    assert_eq!(reply.as_slice(), [Effect::Reply(b"\x1b[?4;8R".to_vec())]);
    let Dispatch::Handled(reply) = dispatch(&mut terminal, b'p', Some(b'?'), b"$", &[6, 1007, 7])
    else {
        panic!("Frost DECRQM list was unhandled");
    };
    assert_eq!(
        reply.as_slice(),
        [Effect::Reply(
            b"\x1b[?6;1$y\x1b[?1007;1$y\x1b[?7;1$y".to_vec()
        )]
    );

    for cmd in *b"jk" {
        assert_eq!(
            dispatch(&mut terminal, cmd, None, b"", &[2]),
            Dispatch::Unhandled
        );
    }
    assert_eq!(
        dispatch(&mut terminal, b'r', Some(b'?'), b"", &[1049]),
        Dispatch::Unhandled
    );
    assert_eq!(
        dispatch(&mut terminal, b'n', Some(b'?'), b"", &[996]),
        Dispatch::Unhandled
    );
    assert_eq!(snapshot(&terminal), unchanged);

    terminal.protocol.modes_mut().remove(&1007);
    let Dispatch::Handled(effects) = dispatch(&mut terminal, b'p', None, b"!", &[]) else {
        panic!("Frost DECSTR was unhandled");
    };
    assert_eq!(
        effects.as_slice(),
        [Effect::GlobalBackground(Color::Default)]
    );
    assert!(terminal.protocol.modes().contains(&1));
    assert!(terminal.protocol.modes().contains(&66));
    assert!(!terminal.protocol.modes().contains(&1007));
    assert!(!terminal.screen.pending_wrap);
}

#[test]
fn decstr_matches_frozen_host_and_retains_all_unrelated_state() {
    for seed in 0..8 {
        for params in [vec![], vec![0], vec![1, 65535, 0]] {
            let mut actual = seeded(seed);
            let mut expected = seeded(seed);
            expected.frozen_soft_reset();
            // Reverse-wrap45 is newly supported and DECSTR restores its
            // default off setting; the frozen pre-support oracle has no rule.
            expected.protocol.modes_mut().remove(&45);
            expected.protocol.modes_mut().remove(&12);
            expected.screen.cursor_shape = CursorShape::default();
            assert_eq!(
                run(&mut actual, &csi(None, b"!", &params)),
                [Effect::GlobalBackground(Color::Default)]
            );
            assert!(!actual.protocol.modes().contains(&45));
            assert_eq!(snapshot(&actual), snapshot(&expected));
            for mode in 0..=u16::MAX {
                assert_eq!(
                    actual.protocol.modes().contains(&mode),
                    expected.protocol.modes().contains(&mode),
                    "mode {mode}"
                );
            }
            // Repeating DECSTR still emits the host background assignment.
            assert_eq!(
                run(&mut actual, &csi(None, b"!", &params)),
                [Effect::GlobalBackground(Color::Default)]
            );
            assert_eq!(snapshot(&actual), snapshot(&expected));
        }
    }
}
#[test]
fn decrqss_all_selectors_reply_exactly_without_state_mutation() {
    for seed in 0..6 {
        for selector in [
            b"m".as_slice(),
            b"r",
            b" q",
            b"\"q",
            b"\"p",
            b"",
            b"unknown",
            b"m\0",
            b"m;",
            b"\xff",
        ] {
            for bel in [false, true] {
                let mut actual = seeded(seed);
                let mut expected = seeded(seed);
                if selector == b" q" {
                    // The frozen cursor reporter describes the steady variants.
                    // cursor_style.rs exercises the blinking variants.
                    actual.protocol.modes_mut().remove(&12);
                    expected.protocol.modes_mut().remove(&12);
                }
                expected.frozen_handle_decrqss(selector);
                let payload = [b"$q".as_slice(), selector].concat();
                let effects = run(&mut actual, &string(StringKind::Dcs, &payload, bel));
                assert_eq!(
                    effects,
                    [Effect::Reply(
                        expected.output_buffer[b"existing-reply".len()..].to_vec()
                    )]
                );
                assert_eq!(snapshot(&actual), snapshot(&expected));
            }
        }
    }
}
#[test]
fn dispatch_requires_exact_decstr_shape_or_dcs_query_prefix() {
    let mut t = seeded(3);
    let mut events = vec![
        csi(Some(b'?'), b"!", &[]),
        csi(Some(b'>'), b"!", &[1]),
        csi(None, b"!!", &[]),
        csi(None, b" !", &[]),
        csi(None, b"", &[]),
        string(StringKind::Dcs, b"x$qm", false),
        string(StringKind::Dcs, b"$", false),
        string(StringKind::Dcs, b"", false),
    ];
    for kind in [
        StringKind::Osc,
        StringKind::Apc,
        StringKind::Sos,
        StringKind::Pm,
    ] {
        events.push(string(kind, b"$qm", false));
    }
    for event in events {
        let before = snapshot(&t);
        assert_eq!(
            dispatch_local(&mut t.screen, &mut t.protocol, &event),
            Dispatch::Unhandled,
            "{event:?}"
        );
        assert_eq!(snapshot(&t), before);
    }
}
#[test]
fn sgr_query_matches_frozen_flags_colors_and_deterministic_adversarial_combinations() {
    let mut colors = vec![
        Color::Default,
        Color::Black,
        Color::Red,
        Color::Green,
        Color::Yellow,
        Color::Blue,
        Color::Magenta,
        Color::Cyan,
        Color::White,
        Color::BrightBlack,
        Color::BrightRed,
        Color::BrightGreen,
        Color::BrightYellow,
        Color::BrightBlue,
        Color::BrightMagenta,
        Color::BrightCyan,
        Color::BrightWhite,
    ];
    colors.extend((0..=255).map(Color::Indexed));
    for r in [0, 1, 127, 128, 254, 255] {
        for g in [0, 128, 255] {
            for b in [0, 128, 255] {
                colors.push(Color::Rgb(r, g, b));
            }
        }
    }
    let mut actual = seeded(0);
    let mut expected = seeded(0);
    let mut random = 0xdeadbeef_u64;
    for case in 0..4096 {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
        for t in [&mut actual, &mut expected] {
            let f = &mut t.screen.current_flags;
            f.set_bold(case & 1 != 0);
            f.set_dim(case & 2 != 0);
            f.set_italic(case & 4 != 0);
            f.set_blink(case & 8 != 0);
            f.set_inverse(case & 16 != 0);
            f.set_strikethrough(case & 32 != 0);
            f.set_protected(case & 64 != 0);
            f.set_wide(case & 128 != 0);
            f.set_wide_continuation(case & 256 != 0);
            f.set_underline(
                [
                    UnderlineStyle::None,
                    UnderlineStyle::Single,
                    UnderlineStyle::Double,
                    UnderlineStyle::Curly,
                    UnderlineStyle::Dotted,
                    UnderlineStyle::Dashed,
                ][case % 6],
            );
            t.screen.current_fg = colors[case % colors.len()];
            t.screen.current_bg = colors[if case < colors.len() {
                colors.len() - 1 - case
            } else {
                (random >> 32) as usize % colors.len()
            }];
            t.output_buffer.clear();
        }
        expected.frozen_handle_decrqss(b"m");
        assert_eq!(
            run(&mut actual, &string(StringKind::Dcs, b"$qm", false)),
            [Effect::Reply(expected.output_buffer.clone())],
            "case {case}"
        );
        assert_eq!(snapshot(&actual), snapshot(&expected), "case {case}");
    }
}

#[test]
fn default_and_protected_only_sgr_reply_remains_zero_m() {
    for protected in [false, true] {
        let mut actual = seeded(0);
        let mut expected = seeded(0);
        for t in [&mut actual, &mut expected] {
            t.screen.current_fg = Color::Default;
            t.screen.current_bg = Color::Default;
            t.screen.current_flags = Default::default();
            t.screen.current_flags.set_protected(protected);
            t.output_buffer.clear();
        }
        expected.frozen_handle_decrqss(b"m");
        assert_eq!(expected.output_buffer, b"\x1bP1$r0m\x1b\\");
        assert_eq!(
            run(&mut actual, &string(StringKind::Dcs, b"$qm", false)),
            [Effect::Reply(expected.output_buffer.clone())]
        );
        assert_eq!(snapshot(&actual), snapshot(&expected));
    }
}

#[test]
fn hosted_decstr_keeps_the_physical_latch_across_reset_bounds() {
    use jterm_engine::terminal::Terminal;

    for (setup, physical, paint) in [
        ("ABCDEFGH", 8, 7),
        ("ABCDEF界", 8, 6),
        ("\x1b[?7lABCDEFGH", 8, 7),
        ("\x1b[?69h\x1b[3;6s\x1b[1;3HAB界", 6, 4),
        ("\x1b[3g\x1b[1;4H\x1bH\x1b[1;1HABCDEF界\x1b[Z", 4, 3),
    ] {
        for observed in [false, true] {
            for fragmented in [false, true] {
                let mut terminal = Terminal::new(4, 8).unwrap();
                terminal.enable_grapheme_clusters();
                if observed {
                    terminal.observe_command_blocks();
                }
                terminal.feed(setup.as_bytes()).unwrap();
                let before = terminal.frame().unwrap();
                assert_eq!(before.cursor().col, paint);
                let packet = b"\x1b[!p\x1b[6n\x1b[1$w\x1b[?69$p\x1b[?7$p";
                let mut replies = Vec::new();
                if fragmented {
                    for byte in packet {
                        replies.extend(terminal.feed(&[*byte]).unwrap());
                    }
                } else {
                    replies = terminal.feed(packet).unwrap();
                }
                assert_eq!(replies, format!("\x1b[1;{physical}R\x1bP1$u1;{physical};1;@;@;H;0;2;@;BBBB\x1b\\\x1b[?69;2$y\x1b[?7;1$y").as_bytes(), "{setup:?} observed{observed} fragmented{fragmented}");
                let after = terminal.frame().unwrap();
                assert_eq!(after.cursor().col, paint);
                assert!(after.cursor().pending_wrap);
                assert_eq!(after.rows(), before.rows());
                // Repeating the reset preserves the rebound physical sidecar.
                terminal.feed(b"\x1b[!p").unwrap();
                assert_eq!(
                    terminal.feed(b"\x1b[6n").unwrap(),
                    format!("\x1b[1;{physical}R").as_bytes()
                );
                terminal.feed(b"Z").unwrap();
                let after = terminal.frame().unwrap();
                assert_eq!(after.rows()[1].cells[0].character, 'Z');
                assert_eq!(after.rows()[0].cells, before.rows()[0].cells);
                assert_eq!(terminal.feed(b"\x1b[6n").unwrap(), b"\x1b[2;2R");
            }
        }
    }
}
