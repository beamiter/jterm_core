//! Independent wire expectations, not the frozen Ember differential oracle.
//! dispatch_local is Ember policy; this suite does not enable it for other hosts.
use jterm_engine::{
    parser::{Event, Parser, ParserLimits, ParserProfile, PendingKind},
    protocol_state::ProtocolState,
    screen::ScreenState,
    semantics::{dispatch_local, legacy_device_attributes_reply, Dispatch, Effect},
    TerminalGrid,
};

// Check live owners, cursor, current drawing state, both grids and protocol.
// This is a sentinel snapshot, not a claim to cover every host-owned field.
fn snapshot(screen: &ScreenState, protocol: &ProtocolState) -> String {
    let mut out = format!(
        "{:?}",
        (
            screen.origin_mode,
            screen.insert_mode,
            screen.cursor_row,
            screen.cursor_col,
            screen.pending_wrap,
            screen.use_alt_buffer,
            screen.current_fg,
            screen.current_bg,
            screen.current_flags,
            screen.cursor_shape,
            protocol,
        )
    );
    for grid in [&screen.grid, &screen.alt_grid] {
        for row in 0..grid.rows() {
            out.push_str(&format!("{:?}", &grid[row]));
        }
    }
    out
}

fn run(bytes: &[u8], cuts: &[usize], enabled: bool, handled: bool) -> Vec<Vec<u8>> {
    let mut screen = ScreenState::with_grids(TerminalGrid::new(5, 9), TerminalGrid::new(5, 9));
    screen.origin_mode = enabled;
    screen.insert_mode = enabled;
    screen.cursor_row = 2;
    screen.cursor_col = 3;
    screen.grid[2][3].character = '界';
    let mut protocol = ProtocolState::default();
    // Deliberately contradict actual mode owners. Query must use live screen state.
    if !enabled {
        protocol.modes_mut().insert(4);
        protocol.modes_mut().insert(6);
    }
    if enabled {
        protocol.modes_mut().insert(25);
    }
    // Storage presence alone is not capability support.
    for mode in [20, 1016, 65000] {
        protocol.modes_mut().insert(mode);
    }
    let before = snapshot(&screen, &protocol);
    let mut parser = Parser::with_bounded_profile(
        ParserLimits {
            pending_bytes: 128,
            kitty_recovery_bytes: 32,
        },
        ParserProfile::EmberV1,
    )
    .unwrap();
    let mut replies = vec![];
    let mut start = 0;
    let mut events = 0;
    for end in cuts.iter().copied().chain(std::iter::once(bytes.len())) {
        parser.begin_feed();
        let input = &bytes[start..end];
        let mut at = 0;
        let mut drained = false;
        for _ in 0..input.len() * 4 + 32 {
            let step = parser.next(&input[at..]);
            assert!(step.consumed <= input.len() - at);
            at += step.consumed;
            match step.event {
                Some(Event::Boundary) => (),
                Some(event) => {
                    events += 1;
                    let result = dispatch_local(&mut screen, &mut protocol, &event);
                    if handled {
                        let Dispatch::Handled(effects) = result else {
                            panic!("query unhandled")
                        };
                        assert_eq!(effects.len(), 1, "query has extra side effects");
                        let Effect::Reply(reply) = &effects[0] else {
                            panic!("not a reply")
                        };
                        replies.push(reply.clone());
                    } else {
                        assert_eq!(result, Dispatch::Unhandled);
                    }
                    assert_eq!(snapshot(&screen, &protocol), before, "query mutated state");
                }
                None => {
                    assert_eq!(at, input.len());
                    drained = true;
                    break;
                }
            }
        }
        assert!(drained, "parser did not drain");
        start = end;
    }
    assert!(events > 0, "test must reach dispatcher");
    assert_eq!(parser.pending_kind(), PendingKind::None);
    assert_eq!(parser.rejected_count(), 0);
    replies
}
fn check(bytes: &[u8], enabled: bool, handled: bool, expected: &[&[u8]]) {
    let expected: Vec<Vec<u8>> = expected.iter().map(|b| b.to_vec()).collect();
    for cut in 0..=bytes.len() {
        assert_eq!(run(bytes, &[cut], enabled, handled), expected, "cut={cut}");
    }
    let cuts: Vec<_> = (0..=bytes.len()).flat_map(|n| [n, n]).collect();
    assert_eq!(run(bytes, &cuts, enabled, handled), expected);
}

#[test]
fn da_queries_keep_wire_identity_and_interleave_with_other_replies() {
    // Local profiles intentionally accept nonzero and multi-parameter DA.
    // The literal identities come from both hosts' DA replies, not terminfo
    // or a claim that every advertised VT capability is implemented.
    check(
        b"\x1b[c\x1b[5n\x1b[>0c\x1b[4$p\x1bP$q\"p\x1b\\\x1b[19;8c\x1b[>91;1c",
        true,
        true,
        &[
            b"\x1b[?65;1;9c",
            b"\x1b[0n",
            b"\x1b[>1;7802;0c",
            b"\x1b[4;1$y",
            b"\x1bP1$r65;1\"p\x1b\\",
            b"\x1b[?65;1;9c",
            b"\x1b[>1;7802;0c",
        ],
    );
}

#[test]
fn da_unknown_prefixes_and_intermediates_leave_dispatch_unhandled() {
    for bytes in [b"\x1b[?0c".as_slice(), b"\x1b[0$c", b"\x1b[>0 c", b"\x1bZ"] {
        check(bytes, true, false, &[]);
    }
}

#[test]
fn da_shared_selector_matches_frozen_frost_decision() {
    // Frost 5635699, src/terminal.rs handle_escape_sequence, 'c' arm.
    for prefix in std::iter::once(None).chain((0..=u8::MAX).map(Some)) {
        for intermediates in [b"".as_slice(), b" ", b"$", b"!!"] {
            let original: Option<&[u8]> = if intermediates.is_empty() {
                match prefix {
                    None => Some(b"\x1b[?65;1;9c"),
                    Some(b'>') => Some(b"\x1b[>1;7802;0c"),
                    _ => None,
                }
            } else {
                None
            };
            assert_eq!(
                legacy_device_attributes_reply(prefix, intermediates),
                original
            );
        }
    }
}
#[test]
fn ansi_irm_and_dec_origin_report_live_state_with_exact_wire_form() {
    check(
        b"\x1b[4$p\x1b[?6$p",
        false,
        true,
        &[b"\x1b[4;2$y", b"\x1b[?6;2$y"],
    );
    check(
        b"\x1b[4$p\x1b[?6$p",
        true,
        true,
        &[b"\x1b[4;1$y", b"\x1b[?6;1$y"],
    );
}
#[test]
fn recognized_dec_cursor_visibility_reports_set_and_reset() {
    check(b"\x1b[?25$p", false, true, &[b"\x1b[?25;2$y"]);
    check(b"\x1b[?25$p", true, true, &[b"\x1b[?25;1$y"]);
}
#[test]
fn local_capability_policy_does_not_advertise_stored_unsupported_modes() {
    // 20 permanently reset and 1016 unsupported are Ember policy, not DEC mandates.
    for enabled in [false, true] {
        check(
            b"\x1b[20$p\x1b[?1016$p\x1b[?65000$p\x1b[65000$p",
            enabled,
            true,
            &[
                b"\x1b[20;4$y",
                b"\x1b[?1016;0$y",
                b"\x1b[?65000;0$y",
                b"\x1b[65000;0$y",
            ],
        );
    }
}
#[test]
fn lookalike_queries_are_not_claimed_as_decrqm() {
    for bytes in [b"\x1b[>4$p".as_slice(), b"\x1b[?6p", b"\x1b[?6$z"] {
        check(bytes, true, false, &[]);
    }
}

#[test]
fn tertiary_unit_id_is_anonymous_read_only_and_has_a_distinct_namespace() {
    for query in [b"\x1b[=c".as_slice(), b"\x1b[=0c", b"\x1b[=000c"] {
        check(query, true, true, &[b"\x1bP!|00000000\x1b\\"]);
    }
    for query in [
        b"\x1b[=1c".as_slice(),
        b"\x1b[=0;0c",
        b"\x1b[=0:0c",
        b"\x1b[=0 c",
        b"\x1b[=0$c",
    ] {
        check(query, true, false, &[]);
    }
}

#[test]
fn hosted_terminal_version_is_explicit_and_independent_of_device_attributes() {
    use jterm_engine::terminal::Terminal;
    let mut terminal = Terminal::new(2, 12).unwrap();
    assert_eq!(terminal.feed(b"\x1b[>q\x1b[c").unwrap(), b"\x1b[?62;22c");
    terminal.enable_device_answers();
    assert_eq!(
        terminal.feed(b"\x1b[>q\x1b[c").unwrap(),
        b"\x1bP>|jterm\x1b\\\x1b[?1;2c"
    );

    let queries = b"\x1b[>q\x1b[>0q\x1b[>1q\x1b[>0:0q\x1b[>0 q\x1b[c\x1bc\x1b[>q";
    let answer = b"\x1bP>|Aether(1.2.3)\x1b\\";
    for split in 0..=queries.len() {
        let mut terminal = Terminal::new(2, 12).unwrap();
        terminal.set_terminal_version("Aether(1.2.3)").unwrap();
        for invalid in ["", "\x1b", "line\nbreak", "终端", &"N".repeat(97)] {
            assert!(terminal.set_terminal_version(invalid).is_err());
        }
        let mut replies = terminal.feed(&queries[..split]).unwrap();
        replies.extend(terminal.feed(&queries[split..]).unwrap());
        assert_eq!(
            replies,
            [
                answer.as_slice(),
                answer.as_slice(),
                b"\x1b[?62;22c",
                answer.as_slice()
            ]
            .concat(),
            "split={split}"
        );
        terminal.enable_device_answers();
        replies = terminal.feed(b"\x1b[>q\x1b[c").unwrap();
        assert_eq!(replies, [answer.as_slice(), b"\x1b[?1;2c"].concat());
    }
}

#[test]
fn hosted_termcap_name_is_ordered_bounded_and_survives_every_partition() {
    use jterm_engine::terminal::Terminal;
    let packet =
        b"\x1bP+q544e;6e616d65;436f;524742\x1b\\\x1bP+q544e;5a5a;436f\x1b\\\x1bP+q746e\x1b\\";
    let expected = b"\x1bP1+r544e=6A7465726D2D323536636F6C6F72;6e616d65=6A7465726D2D323536636F6C6F72;436f=323536;524742=38\x1b\\\x1bP1+r544e=6A7465726D2D323536636F6C6F72\x1b\\\x1bP0+r\x1b\\";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(2, 8).unwrap();
        terminal.feed(b"\x1b[31m12345678").unwrap();
        let before = terminal.frame().unwrap();
        let mut reply = terminal.feed(&packet[..split]).unwrap();
        reply.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(reply, expected, "split={split}");
        assert_eq!(terminal.frame().unwrap(), before);
        assert_eq!(terminal.negative_query_replies(), 1);
    }
    let mut terminal = Terminal::new(2, 8).unwrap();
    assert_eq!(
        terminal.feed(b"\x1b G\x1bP+q544E\x1b\\").unwrap(),
        b"\x901+r544E=6A7465726D2D323536636F6C6F72\x9c"
    );
}

#[test]
fn hosted_truecolor_queries_preserve_indexed_colors_and_expand_to_terminfo_templates() {
    use jterm_engine::terminal::Terminal;
    // Co, Tc, setrgbf, setrgbb and RGB. Boolean capabilities have no '='.
    let packet = b"\x1bP+q436f;5463;73657472676266;73657472676262;524742\x1b\\";
    let expected = b"\x1bP1+r436f=323536;5463;\
        73657472676266=1B5B33383B323B25703125643B25703225643B25703325646D;\
        73657472676262=1B5B34383B323B25703125643B25703225643B25703325646D;\
        524742=38\x1b\\";
    for split in 0..=packet.len() {
        let mut terminal = Terminal::new(2, 8).unwrap();
        let mut reply = terminal.feed(&packet[..split]).unwrap();
        reply.extend(terminal.feed(&packet[split..]).unwrap());
        assert_eq!(reply, expected, "split={split}");
        assert_eq!(terminal.negative_query_replies(), 0);
    }
    let mut terminal = Terminal::new(2, 8).unwrap();
    assert_eq!(
        terminal
            .feed(b"\x1b G\x1bP+q5463;5a5a;524742\x1b\\")
            .unwrap(),
        b"\x901+r5463\x9c"
    );
}

#[test]
fn legacy_decrqss_geometry_names_keep_their_profile_admission() {
    for enabled in [false, true] {
        check(
            b"\x1bP$qt\x1b\\\x1bP$q$|\x1b\\",
            enabled,
            true,
            &[b"\x1bP0$r\x1b\\", b"\x1bP0$r\x1b\\"],
        );
    }
}
