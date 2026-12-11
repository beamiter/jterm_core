//! Independent literal wire fixtures for shared terminal input negotiation.
use jterm_engine::{
    input::{self, Key, Modifiers},
    mode_mutation::{apply_ember_mode, ModeNamespace},
    parser::{Event, Parser, ParserLimits, ParserProfile, PendingKind},
    protocol_state::ProtocolState,
    screen::ScreenState,
    semantics::{dispatch_frost_legacy_csi, dispatch_local, Dispatch, Effect},
};

#[test]
fn frost_decst8c_replaces_custom_stops_without_moving_cursor() {
    let mut screen = ScreenState::new(3, 25);
    screen.tab_stops.fill(true);
    screen.cursor_row = 1;
    screen.cursor_col = 24;
    screen.pending_wrap = true;
    let mut protocol = ProtocolState::default();
    assert_eq!(
        dispatch_frost_legacy_csi(
            &mut screen,
            &mut protocol,
            b"005",
            &[5],
            b'W',
            Some(b'?'),
            b""
        ),
        Dispatch::Handled(Default::default())
    );
    assert_eq!(
        screen
            .tab_stops
            .iter()
            .enumerate()
            .filter_map(|(i, &set)| set.then_some(i))
            .collect::<Vec<_>>(),
        [8, 16, 24]
    );
    assert_eq!(
        (screen.cursor_row, screen.cursor_col, screen.pending_wrap),
        (1, 24, true)
    );
    for (raw, params, prefix, intermediate) in [
        (b"0".as_slice(), vec![0], Some(b'?'), b"".as_slice()),
        (b"5;0", vec![5, 0], Some(b'?'), b""),
        (b"5:0", vec![5], Some(b'?'), b""),
        (b"5", vec![5], Some(b'?'), b"$"),
    ] {
        let before = screen.tab_stops.clone();
        assert_eq!(
            dispatch_frost_legacy_csi(
                &mut screen,
                &mut protocol,
                raw,
                &params,
                b'W',
                prefix,
                intermediate
            ),
            Dispatch::Unhandled
        );
        assert_eq!(screen.tab_stops, before);
    }
}

#[test]
fn frost_invalid_scroll_margins_keep_the_current_region_and_cursor() {
    let mut screen = ScreenState::new(5, 8);
    screen.set_scroll_region(2, 4);
    screen.cursor_row = 2;
    screen.cursor_col = 7;
    screen.pending_wrap = true;
    let mut protocol = ProtocolState::default();
    for params in [[4, 2], [3, 3], [6, 99]] {
        assert_eq!(
            dispatch_frost_legacy_csi(&mut screen, &mut protocol, b"", &params, b'r', None, b""),
            Dispatch::Handled(Default::default())
        );
        assert_eq!(
            (screen.scroll_region_top, screen.scroll_region_bottom),
            (1, 3)
        );
        assert_eq!((screen.cursor_row, screen.cursor_col), (2, 7));
        assert!(screen.pending_wrap);
    }
}

#[test]
fn frost_format_queries_preserve_tabs_and_report_active_format() {
    let mut screen = ScreenState::new(2, 16);
    let tabs = screen.tab_stops.clone();
    let mut protocol = ProtocolState::default();
    for (stored, expected) in [(0, 0), (1, 1), (2, 0)] {
        protocol.set_xterm_format_other_keys(stored);
        for (raw, params) in [(b"04".as_slice(), 4), (b"3", 3), (b"0", 0)] {
            let actual = dispatch_frost_legacy_csi(
                &mut screen,
                &mut protocol,
                raw,
                &[params],
                b'g',
                Some(b'?'),
                b"",
            );
            let expected = if params == 4 {
                Dispatch::Handled(
                    [Effect::Reply(format!("\x1b[>4;{expected}f").into_bytes())]
                        .into_iter()
                        .collect(),
                )
            } else {
                Dispatch::Handled(Default::default())
            };
            assert_eq!(actual, expected);
            assert_eq!(screen.tab_stops, tabs);
        }
    }
}

#[test]
fn frost_key_format_commands_preserve_wrap_and_cursor() {
    let mut screen = ScreenState::new(2, 4);
    let mut protocol = ProtocolState::default();
    screen.cursor_col = 3;
    screen.pending_wrap = true;
    for (raw, params, expected) in [
        (b"4;1", [4, 1], 1),
        (b"9;0", [9, 0], 1),
        (b"4;0", [4, 0], 0),
    ] {
        assert_eq!(
            dispatch_frost_legacy_csi(
                &mut screen,
                &mut protocol,
                raw,
                &params,
                b'f',
                Some(b'>'),
                b""
            ),
            Dispatch::Handled(Default::default())
        );
        assert!(screen.pending_wrap);
        assert_eq!((screen.cursor_row, screen.cursor_col), (0, 3));
        assert_eq!(protocol.xterm_format_other_keys(), expected);
    }
}

#[test]
fn frost_modify_other_keys_query_reports_effective_level_and_preserves_rendition() {
    let mut screen = ScreenState::new(2, 8);
    screen.current_fg = jterm_engine::Color::Red;
    screen.current_flags.set_bold(true);
    let rendition = screen.current_flags;
    let mut protocol = ProtocolState::default();
    for (level, expected) in [
        (0, b"\x1b[>4;0m".as_slice()),
        (1, b"\x1b[>4;1m"),
        (2, b"\x1b[>4;2m"),
        (65535, b"\x1b[>4;2m"),
    ] {
        protocol.set_xterm_modify_other_keys(level);
        for raw in [b"4".as_slice(), b"04", b"0004"] {
            assert_eq!(
                dispatch_frost_legacy_csi(
                    &mut screen,
                    &mut protocol,
                    raw,
                    &[4],
                    b'm',
                    Some(b'?'),
                    b""
                ),
                Dispatch::Handled([Effect::Reply(expected.to_vec())].into_iter().collect())
            );
        }
        assert_eq!(screen.current_fg, jterm_engine::Color::Red);
        assert_eq!(screen.current_flags, rendition);
    }
}

struct Session {
    parser: Parser,
    screen: ScreenState,
    protocol: ProtocolState,
}
impl Session {
    fn new() -> Self {
        Self {
            parser: Parser::with_bounded_profile(
                ParserLimits {
                    pending_bytes: 128,
                    kitty_recovery_bytes: 32,
                },
                ParserProfile::EmberV1,
            )
            .unwrap(),
            screen: ScreenState::new(6, 12),
            protocol: ProtocolState::default(),
        }
    }
    fn feed(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.parser.begin_feed();
        let mut at = 0;
        let mut replies = vec![];
        for _ in 0..bytes.len() * 4 + 32 {
            let step = self.parser.next(&bytes[at..]);
            assert!(step.consumed <= bytes.len() - at);
            at += step.consumed;
            match step.event {
                Some(Event::Boundary) => (),
                Some(Event::Csi {
                    ref params,
                    private_prefix: Some(b'?'),
                    ref intermediates,
                    final_byte,
                    ..
                }) if params.as_slice() == [1]
                    && intermediates.is_empty()
                    && matches!(final_byte, b'h' | b'l') =>
                {
                    // Explicit narrow host admission: whole CSI mode routing is not shared.
                    assert!(apply_ember_mode(
                        &mut self.screen,
                        &mut self.protocol,
                        ModeNamespace::DecPrivate,
                        1,
                        final_byte == b'h'
                    ));
                }
                Some(event) => {
                    let Dispatch::Handled(effects) =
                        dispatch_local(&mut self.screen, &mut self.protocol, &event)
                    else {
                        panic!("host-owned event in primitive-only fixture: {event:?}")
                    };
                    for effect in effects {
                        match effect {
                            Effect::Reply(reply) => replies.push(reply),
                            // Existing dispatch emits reposition metadata for CSI f.
                            Effect::CursorReposition { .. } => (),
                            other => panic!("unexpected effect {other:?}"),
                        }
                    }
                }
                None => {
                    assert_eq!(at, bytes.len());
                    return replies;
                }
            }
        }
        panic!("parser failed to drain");
    }
    fn command(&mut self, bytes: &[u8], chunk: usize, expected_reply: &[&[u8]]) {
        let mut replies = vec![];
        for part in bytes.chunks(chunk) {
            replies.extend(self.feed(part));
        }
        assert_eq!(replies, expected_reply);
        assert_eq!(self.parser.pending_kind(), PendingKind::None);
        assert_eq!(self.parser.rejected_count(), 0);
    }
    fn cursor(&self, mods: Modifiers) -> String {
        input::legacy_function_key_sequence(Key::ArrowUp, mods, self.protocol.modes().contains(&1))
            .unwrap()
            .into_owned()
    }
    fn kitty(&self, mods: Modifiers) -> Option<String> {
        input::kitty_encode_key_event(
            Key::Character('a'),
            mods,
            self.protocol.keyboard_enhancement_flags(),
        )
    }
    fn xterm(&self, mods: Modifiers, text: char) -> Option<String> {
        input::xterm_encode_modify_other_keys(
            Key::Unidentified,
            mods,
            self.protocol.xterm_modify_other_keys(),
            self.protocol.xterm_format_other_keys(),
            false,
            Some(text),
        )
    }
}
fn ctrl() -> Modifiers {
    Modifiers {
        ctrl: true,
        ..Modifiers::default()
    }
}
fn shift() -> Modifiers {
    Modifiers {
        shift: true,
        ..Modifiers::default()
    }
}
fn alt() -> Modifiers {
    Modifiers {
        alt: true,
        ..Modifiers::default()
    }
}

#[test]
fn decckm_negotiation_changes_plain_keys_but_not_modified_keys() {
    for chunk in 1..=32 {
        let mut s = Session::new();
        assert_eq!(s.cursor(Modifiers::default()), "\x1b[A");
        s.command(b"\x1b[?1h\x1b[?1$p", chunk, &[b"\x1b[?1;1$y"]);
        assert_eq!(s.cursor(Modifiers::default()), "\x1bOA");
        assert_eq!(s.cursor(ctrl()), "\x1b[1;5A");
        s.command(b"\x1b[?1l\x1b[?1$p", chunk, &[b"\x1b[?1;2$y"]);
        assert_eq!(s.cursor(Modifiers::default()), "\x1b[A");
        assert_eq!(s.cursor(ctrl()), "\x1b[1;5A");
        // CAN cancels the attempted enable; it must not leak into later input.
        s.command(b"\x1b[?1\x18\x1b[?1$p", chunk, &[b"\x1b[?1;2$y"]);
        assert_eq!(s.cursor(Modifiers::default()), "\x1b[A");
    }
}

#[test]
fn kitty_push_set_clear_pop_and_query_drive_literal_wire_bytes() {
    for chunk in 1..=32 {
        let mut s = Session::new();
        assert_eq!(s.kitty(ctrl()), None);
        s.command(b"\x1b[>1u\x1b[?u", chunk, &[b"\x1b[?1u"]);
        assert_eq!(s.kitty(ctrl()).as_deref(), Some("\x1b[97;5u"));
        assert_eq!(s.kitty(shift()), None);
        s.command(b"\x1b[=8;2u\x1b[?u", chunk, &[b"\x1b[?9u"]);
        assert_eq!(s.kitty(Modifiers::default()).as_deref(), Some("\x1b[97;1u"));
        s.command(b"\x1b[>0u\x1b[?u", chunk, &[b"\x1b[?0u"]);
        assert_eq!(s.kitty(ctrl()), None);
        s.command(b"\x1b[<u\x1b[?u", chunk, &[b"\x1b[?9u"]);
        s.command(b"\x1b[=8;3u\x1b[?u", chunk, &[b"\x1b[?1u"]);
        assert_eq!(s.kitty(Modifiers::default()), None);
        assert_eq!(s.kitty(alt()).as_deref(), Some("\x1b[97;3u"));
        s.command(b"\x1b[<u\x1b[?u", chunk, &[b"\x1b[?0u"]);
        assert_eq!(s.kitty(ctrl()), None);
        // Underflow stays disabled; a canceled push creates no stack entry.
        s.command(b"\x1b[>8\x18\x1b[?u", chunk, &[b"\x1b[?0u"]);
        assert!(s.protocol.keyboard_enhancement_stack().is_empty());
        assert_eq!(s.kitty(ctrl()), None);
        s.command(b"\x1b[<9u\x1b[?u", chunk, &[b"\x1b[?0u"]);
        assert!(s.protocol.keyboard_enhancement_stack().is_empty());
        assert_eq!(s.kitty(ctrl()), None);
    }
}

#[test]
fn modify_other_keys_negotiation_preserves_host_supplied_unicode() {
    for chunk in 1..=32 {
        let mut s = Session::new();
        assert_eq!(s.xterm(alt(), '界'), None);
        s.command(b"\x1b[>4;1m", chunk, &[]);
        assert_eq!(s.xterm(alt(), '界').as_deref(), Some("\x1b[27;3;30028~"));
        assert_eq!(s.xterm(shift(), '!'), None);
        s.command(b"\x1b[>4;2m", chunk, &[]);
        assert_eq!(s.xterm(shift(), '!').as_deref(), Some("\x1b[27;2;33~"));
        s.command(b"\x1b[>4;1f", chunk, &[]);
        assert_eq!(s.xterm(shift(), 'é').as_deref(), Some("\x1b[233;2u"));
        s.command(b"\x1b[>4;0m", chunk, &[]);
        assert_eq!(s.xterm(alt(), '界'), None);
        s.command(b"\x1b[>4;2\x18", chunk, &[]);
        assert_eq!(s.xterm(alt(), '界'), None);
    }
}

#[test]
fn kitty_event_only_punctuation_preserves_legacy_press_and_reports_holds() {
    use input::{KeyboardLocks, KittyEventType, KittyTextKey};
    use jterm_engine::terminal::Terminal;
    let locks = KeyboardLocks::default();
    for (base, shifted, shift, alt, press, repeat) in [
        (
            ',',
            None,
            false,
            false,
            b",".as_slice(),
            b"\x1b[44;5:2u".as_slice(),
        ),
        ('.', None, false, true, b"\x1b.", b"\x1b[46;7:2u"),
        ('~', None, false, false, b"\x1e", b"\x1b[126;5:2u"),
        (',', Some('<'), true, false, b"<", b"\x1b[44;6:2u"),
        ('a', Some('A'), true, false, b"\x1b[97;6u", b"\x1b[97;6:2u"),
    ] {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal.enable_native_keyboard_reporting();
        assert_eq!(terminal.feed(b"\x1b[>2u\x1b[?u").unwrap(), b"\x1b[?2u");
        let flags = terminal.keyboard_report_state().0;
        let modifiers = Modifiers {
            ctrl: true,
            shift,
            alt,
            ..Modifiers::default()
        };
        let report = input::kitty_text_report(
            KittyTextKey {
                base,
                shifted,
                base_layout: None,
            },
            modifiers,
            flags,
        )
        .unwrap();
        assert_eq!(
            report
                .encode(KittyEventType::Press, modifiers, locks, flags, None)
                .unwrap(),
            press
        );
        assert_eq!(
            report
                .encode(KittyEventType::Repeat, modifiers, locks, flags, None)
                .unwrap(),
            repeat
        );
        let release = format!("\x1b[{};1:3u", u32::from(base)).into_bytes();
        assert_eq!(
            report
                .encode(
                    KittyEventType::Release,
                    Modifiers::default(),
                    locks,
                    flags,
                    None
                )
                .unwrap(),
            release
        );
    }
}

#[test]
fn kitty_legacy_press_gives_way_to_alternate_keys_and_lock_modifiers() {
    use input::{KeyboardLocks, KittyEventType, KittyTextKey};
    let modifiers = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    let key = KittyTextKey {
        base: 'a',
        shifted: Some('A'),
        base_layout: Some('q'),
    };
    let report = input::kitty_text_report(key, modifiers, 6).unwrap();
    assert_eq!(
        report
            .encode(
                KittyEventType::Press,
                modifiers,
                KeyboardLocks::default(),
                6,
                None
            )
            .unwrap(),
        b"\x1b[97::113;5u"
    );
    let report = input::kitty_text_report(key, modifiers, 2).unwrap();
    assert_eq!(
        report
            .encode(
                KittyEventType::Press,
                modifiers,
                KeyboardLocks {
                    caps_lock: true,
                    num_lock: false
                },
                2,
                None
            )
            .unwrap(),
        b"\x1b[97;69u"
    );
    assert_eq!(
        report
            .encode(
                KittyEventType::Press,
                modifiers,
                KeyboardLocks {
                    caps_lock: false,
                    num_lock: true
                },
                2,
                None
            )
            .unwrap(),
        b"\x1b[97;133u"
    );
}

#[test]
fn alternate_only_functional_reports_require_actual_lock_fields() {
    use input::{KeyboardLocks, KittyEventType};
    let modifiers = Modifiers::default();
    let caps = KeyboardLocks {
        caps_lock: true,
        num_lock: false,
    };
    let num = KeyboardLocks {
        caps_lock: false,
        num_lock: true,
    };
    let both = KeyboardLocks {
        caps_lock: true,
        num_lock: true,
    };
    for (key, locks, expected) in [
        (Key::F1, caps, b"\x1b[1;65P".as_slice()),
        (Key::F3, caps, b"\x1b[13;65~"),
        (Key::F8, num, b"\x1b[19;129~"),
        (Key::ArrowUp, num, b"\x1b[1;129A"),
        (Key::Home, both, b"\x1b[1;193H"),
    ] {
        assert!(input::kitty_named_report(key, modifiers, 4).is_none());
        let report = input::kitty_named_report_with_locks(key, modifiers, locks, 4).unwrap();
        for event in [KittyEventType::Press, KittyEventType::Repeat] {
            assert_eq!(
                report.encode(event, modifiers, locks, 4, None).unwrap(),
                expected
            );
        }
        assert!(report
            .encode(KittyEventType::Release, modifiers, locks, 4, None)
            .is_none());
        assert!(
            input::kitty_named_report_with_locks(key, modifiers, KeyboardLocks::default(), 4)
                .is_none()
        );
        assert!(input::kitty_named_report_with_locks(key, modifiers, locks, 0).is_none());
    }
    for key in [
        Key::Enter,
        Key::Tab,
        Key::Backspace,
        Key::Escape,
        Key::Character('a'),
    ] {
        assert!(input::kitty_named_report_with_locks(key, modifiers, both, 4).is_none());
    }
}

#[test]
fn alternate_only_modified_f3_uses_its_canonical_number() {
    use input::{KeyboardLocks, KittyEventType};
    for (modifiers, expected) in [
        (
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
            b"\x1b[13;2~".as_slice(),
        ),
        (
            Modifiers {
                alt: true,
                ..Modifiers::default()
            },
            b"\x1b[13;3~",
        ),
        (
            Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
            b"\x1b[13;5~",
        ),
    ] {
        let report = input::kitty_named_report(Key::F3, modifiers, 4).unwrap();
        assert_eq!(
            report
                .encode(
                    KittyEventType::Press,
                    modifiers,
                    KeyboardLocks::default(),
                    4,
                    None
                )
                .unwrap(),
            expected
        );
        assert!(input::kitty_named_report(Key::F3, modifiers, 0).is_none());
    }
}

#[test]
fn non_ascii_legacy_chords_use_pc101_only_for_the_press() {
    use input::{KeyboardLocks, KittyEventType, KittyTextKey};
    let key = KittyTextKey {
        base: 'с',
        shifted: Some('С'),
        base_layout: Some('c'),
    };
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    let locks = KeyboardLocks::default();
    let report = input::kitty_text_report(key, ctrl, 2).unwrap();
    assert_eq!(
        report
            .encode(KittyEventType::Press, ctrl, locks, 2, None)
            .unwrap(),
        b"\x03"
    );
    assert_eq!(
        report
            .encode(KittyEventType::Repeat, ctrl, locks, 2, None)
            .unwrap(),
        b"\x1b[1089;5:2u"
    );
    assert_eq!(
        report
            .encode(KittyEventType::Release, ctrl, locks, 2, None)
            .unwrap(),
        b"\x1b[1089;5:3u"
    );
    assert_eq!(
        report
            .encode(
                KittyEventType::Press,
                ctrl,
                KeyboardLocks {
                    caps_lock: true,
                    num_lock: false
                },
                2,
                None
            )
            .unwrap(),
        b"\x1b[1089;69u"
    );
    let report = input::kitty_text_report(key, ctrl, 3).unwrap();
    assert_eq!(
        report
            .encode(KittyEventType::Press, ctrl, locks, 3, None)
            .unwrap(),
        b"\x1b[1089;5u"
    );
    let report = input::kitty_text_report(key, ctrl, 6).unwrap();
    assert_eq!(
        report
            .encode(KittyEventType::Press, ctrl, locks, 6, None)
            .unwrap(),
        b"\x1b[1089::99;5u"
    );
}

#[test]
fn alternate_only_non_text_selection_keeps_required_metadata() {
    use input::{KeyboardLocks, KittyEventType, KittyTextKey};
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    let locks = KeyboardLocks::default();
    let key = KittyTextKey {
        base: 'с',
        shifted: Some('С'),
        base_layout: Some('c'),
    };
    let report = input::kitty_text_report(key, ctrl, 4).unwrap();
    assert_eq!(
        report
            .encode(KittyEventType::Press, ctrl, locks, 4, None)
            .unwrap(),
        b"\x1b[1089::99;5u"
    );
    let key = KittyTextKey {
        base: 'с',
        shifted: None,
        base_layout: None,
    };
    let report = input::kitty_text_report(key, ctrl, 4).unwrap();
    assert_eq!(
        report
            .encode(KittyEventType::Press, ctrl, locks, 4, None)
            .unwrap(),
        b"\x1b[1089;5u"
    );
    let key = KittyTextKey {
        base: 'a',
        shifted: Some('A'),
        base_layout: Some('a'),
    };
    assert!(input::kitty_text_report(key, ctrl, 4).is_none());
    let caps = KeyboardLocks {
        caps_lock: true,
        num_lock: false,
    };
    let report = input::kitty_text_report_with_locks(key, ctrl, caps, 4).unwrap();
    assert_eq!(
        report
            .encode(KittyEventType::Press, ctrl, caps, 4, None)
            .unwrap(),
        b"\x1b[97;69u"
    );
    assert!(input::kitty_text_report_with_locks(key, Modifiers::default(), caps, 4).is_none());
}
