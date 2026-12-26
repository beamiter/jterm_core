//! Compatibility coverage for the v3 terminal frame and event envelopes.
use jterm_protocol::terminal::{StreamEvent, Update};
use serde::de::value::MapDeserializer;
use serde::Deserialize;
use serde_json::{json, Value};

const OWNER: &str = r#"{"session":"a","epoch":2,"generation":1}"#;
const STATUS: &str = r#"{"epoch":2,"exited":false,"drained":false,"write_error":null,"dropped_reply_bytes":"0","unsupported":"0","command_blocks_enabled":false}"#;

fn payload(kind: &str) -> String {
    let cell = r##"{"text":"e","foreground":"#abcdef","background":"#123456","width":1,"style":0,"grapheme":"é"}"##;
    let cursor = r#""cursor_row":0,"cursor_col":0,"cursor_visible":true,"cursor_shape":"beam","pending_wrap":false"#;
    let header = r#""version":3,"session":"a","epoch":2"#;
    match kind {
        "snapshot" => {
            format!(r#"{{{header},"revision":5,"layout":3,"cols":1,"rows":[[{cell}]],{cursor}}}"#)
        }
        "delta" => format!(
            r#"{{{header},"base_revision":4,"revision":5,"layout":3,{cursor},"rows":[{{"index":0,"cells":[{cell}]}}]}}"#
        ),
        _ => unreachable!(),
    }
}

#[test]
fn snapshots_and_deltas_keep_legacy_field_orders_and_exact_encoding() {
    for kind in ["snapshot", "delta"] {
        let frame = payload(kind);
        let tag = format!(r#""kind":"{kind}""#);
        let data = format!(r#""frame":{frame}"#);
        let extra = r#""extension":{"nested":[1,"kind"]}"#;
        let encoded = format!("{{{tag},{data}}}");
        let expected: Update = serde_json::from_str(&encoded).unwrap();
        assert_eq!(serde_json::to_string(&expected).unwrap(), encoded);
        for input in [
            format!("{{{tag},{extra},{data}}}"),
            format!("{{{extra},{tag},{data}}}"),
            format!("{{{data},{extra},{tag}}}"),
            format!(r#"["{kind}",{frame}]"#),
        ] {
            assert_eq!(serde_json::from_str::<Update>(&input).unwrap(), expected);
            assert_eq!(
                serde_json::from_reader::<_, Update>(input.as_bytes()).unwrap(),
                expected
            );
        }
        let fields = [
            ("kind", Value::from(kind)),
            ("frame", serde_json::from_str(&frame).unwrap()),
        ];
        for first in [0, 1] {
            let map = MapDeserializer::<_, serde_json::Error>::new(
                [fields[first].clone(), fields[1 - first].clone()].into_iter(),
            );
            assert_eq!(Update::deserialize(map).unwrap(), expected);
        }
        for invalid in [
            format!("{{{tag},{data},{tag}}}"),
            format!("{{{data},{tag},{tag}}}"),
            format!("{{{tag},{data},{data}}}"),
            format!("{{{data},{data},{tag}}}"),
            format!(r#"{{"kind":{{"{kind}":null}},{data}}}"#),
            format!(r#"{{"kind":"invalid",{data}}}"#),
            format!(r#"{{{tag},"frame":null}}"#),
            encoded.replace(r#""text":"e""#, r#""text":"x""#),
        ] {
            assert!(
                serde_json::from_str::<Update>(&invalid).is_err(),
                "{invalid}"
            );
        }
    }
}

#[test]
fn stream_events_check_nested_tags_preview_and_optional_fields() {
    let view = payload("snapshot");
    let body = format!(
        r#""owner":{OWNER},"sequence":7,"frame":{{"kind":"snapshot","frame":{view}}},"preview":{{"layout":3,"frame":{view}}},"status":{STATUS}"#
    );
    let encoded = format!(r#"{{"kind":"update",{body}}}"#);
    let expected: StreamEvent = serde_json::from_str(&encoded).unwrap();
    assert_eq!(serde_json::to_string(&expected).unwrap(), encoded);
    for input in [
        format!(r#"{{{body},"kind":"update"}}"#),
        format!(r#"{{"new":[],"kind":"update",{body}}}"#),
        format!(r#"{{"kind":"update",{body},"new":42}}"#),
    ] {
        assert_eq!(
            serde_json::from_str::<StreamEvent>(&input).unwrap(),
            expected
        );
    }
    for extra in [
        r#""kind":"stopped""#,
        r#""sequence":1"#,
        r#""frame":null"#,
        r#""preview":null"#,
    ] {
        let input = format!(r#"{{"kind":"update",{body},{extra}}}"#);
        assert!(serde_json::from_str::<StreamEvent>(&input).is_err());
    }
    for input in [
        format!(r#"{{"kind":"stopped","owner":{OWNER},"message":"bye"}}"#),
        format!(r#"{{"kind":"update","owner":{OWNER},"sequence":7,"status":{STATUS}}}"#),
    ] {
        let event = serde_json::from_str::<StreamEvent>(&input).unwrap();
        assert_eq!(
            serde_json::from_value::<StreamEvent>(json!(event)).unwrap(),
            event
        );
    }
}

#[test]
fn extension_fields_must_still_contain_well_formed_json() {
    let frame = payload("snapshot");
    for extra in [
        r#""\ud800""#,
        "1e400",
        &format!("{}0{}", "[".repeat(128), "]".repeat(128)),
    ] {
        let stopped =
            format!(r#"{{"kind":"stopped","owner":{OWNER},"message":"bye","extra":{extra}}}"#);
        assert!(serde_json::from_str::<StreamEvent>(&stopped).is_err());
        let extended = frame.replacen('{', &format!(r#"{{"extra":{extra},"#), 1);
        let update = format!(r#"{{"kind":"snapshot","frame":{extended}}}"#);
        assert!(serde_json::from_str::<Update>(&update).is_err());
    }
    let mut bytes = format!(r#"{{"kind":"snapshot","frame":{frame},"extra":"?"}}"#).into_bytes();
    let at = bytes.iter().position(|byte| *byte == b'?').unwrap();
    bytes[at] = 0xff;
    assert!(serde_json::from_slice::<Update>(&bytes).is_err());
}

#[cfg(feature = "engine-projection")]
#[test]
fn equivalent_palette_changes_only_send_modified_rows_and_cursor() {
    use jterm_engine::{colors::TerminalDefaultColors, terminal::Terminal};
    use jterm_protocol::engine_projection::{from_engine, update, WIRE_COLOR_DEFAULTS};

    let mut terminal = Terminal::new(4, 12).unwrap();
    terminal.feed(b"\x1b[31mA\x1b[mB").unwrap();
    let mut base = terminal.frame().unwrap();
    terminal.set_color_defaults(TerminalDefaultColors {
        cursor: (1, 2, 3),
        ..WIRE_COLOR_DEFAULTS
    });
    for (bytes, changed) in [
        (&b""[..], None),
        (b"\x1b]4;1;#cd3131\x07", None),
        (b"\x1b]104;1\x07\x1b[2;1HC", Some(1)),
    ] {
        if !bytes.is_empty() {
            terminal.feed(bytes).unwrap();
        }
        let next = terminal.frame().unwrap();
        let Update::Delta { frame } = update(Some(&base), &next, "a", 1).unwrap() else {
            panic!("equivalent palette should retain the base rows");
        };
        assert_eq!(frame.base_revision, base.stamp().revision as u32);
        assert_eq!(frame.cursor_color, Some((1, 2, 3).into()));
        assert_eq!(frame.rows.len(), usize::from(changed.is_some()));
        let mut reconstructed = from_engine(&base, "a", 1).unwrap().rows;
        for row in frame.rows {
            assert_eq!(Some(row.index), changed);
            reconstructed[row.index] = row.cells;
        }
        assert_eq!(reconstructed, from_engine(&next, "a", 1).unwrap().rows);
        base = next;
    }
}

#[cfg(feature = "engine-projection")]
fn check_delta_rows(
    terminal: &mut jterm_engine::terminal::Terminal,
    changes: &[(&[u8], &[usize])],
) {
    use jterm_protocol::engine_projection::{from_engine, update};

    let mut base = terminal.frame().unwrap();
    let mut rows = from_engine(&base, "a", 1).unwrap().rows;
    for &(bytes, indices) in changes {
        terminal.feed(bytes).unwrap();
        let next = terminal.frame().unwrap();
        let packet = update(Some(&base), &next, "a", 1).unwrap();
        let Update::Delta { frame } = packet else {
            panic!("a sparse paint edit should not replace the entire viewport");
        };
        assert_eq!(frame.base_revision, base.stamp().revision as u32);
        assert_eq!(
            frame.rows.iter().map(|row| row.index).collect::<Vec<_>>(),
            indices
        );
        for row in frame.rows {
            rows[row.index] = row.cells;
        }
        let full = from_engine(&next, "a", 1).unwrap();
        assert_eq!(rows, full.rows);
        assert_eq!(frame.cursor_color, full.cursor_color);
        base = next;
    }
}

#[cfg(feature = "engine-projection")]
#[test]
fn palette_edits_merge_with_text_changes_without_resending_direct_rgb() {
    use jterm_protocol::engine_projection::WIRE_COLOR_DEFAULTS;
    use jterm_protocol::terminal::MAX_ROWS;

    let mut terminal = jterm_engine::terminal::Terminal::new(MAX_ROWS, 8).unwrap();
    terminal.set_color_defaults(WIRE_COLOR_DEFAULTS);
    terminal.enable_grapheme_clusters();
    // The literal RGB in row 1 initially matches the named red in row 0.
    // Row 2 uses the same palette slot as an inverse indexed background.
    terminal
        .feed(
            concat!(
                "\x1b[31me\u{301}",
                "\x1b[2;1H\x1b[38;2;205;49;49mRGB",
                "\x1b[3;1H\x1b[0;7;48;5;1m界",
                "\x1b[128;1H\x1b[0;38;5;255mZ\x1b[0m"
            )
            .as_bytes(),
        )
        .unwrap();
    check_delta_rows(
        &mut terminal,
        &[
            (b"\x1b]4;1;#123456\x07", &[0, 2]),
            (b"\x1b]4;248;#112233\x07", &[]),
            (b"\x1b]4;255;#abcdef\x07", &[127]),
            (b"\x1b]104;1;255\x07\x1b[3;5H!\x1b[2;6HX", &[0, 1, 2, 127]),
        ],
    );
}

#[cfg(feature = "engine-projection")]
#[test]
fn default_foreground_background_and_reverse_only_repaint_dependent_rows() {
    let mut terminal = jterm_engine::terminal::Terminal::new(4, 4).unwrap();
    terminal.set_color_defaults(jterm_protocol::engine_projection::WIRE_COLOR_DEFAULTS);
    terminal
        .feed(b"D\x1b[2;1H\x1b[31mABCD\x1b[3;1H\x1b[0;42mEFGH\x1b[4;1H\x1b[31mIJKL")
        .unwrap();
    check_delta_rows(
        &mut terminal,
        &[
            (b"\x1b]10;#112233\x07", &[0, 2]),
            (b"\x1b]11;#445566\x07", &[0, 1]),
            (b"\x1b[?5h", &[0, 1, 2]),
            (b"\x1b[?5l", &[0, 1, 2]),
        ],
    );
}

#[cfg(feature = "engine-projection")]
#[test]
fn v3_metadata_redraws_only_send_the_cursor_and_revision() {
    use jterm_engine::terminal::Terminal;
    use jterm_protocol::{
        engine_projection::{from_engine, update},
        terminal::{MAX_CELLS, MAX_COLUMNS, MAX_ROWS},
    };

    let mut terminal = Terminal::new(MAX_ROWS, MAX_COLUMNS).unwrap();
    let base = terminal.frame().unwrap();
    // A full redraw with blinking printed spaces changes every engine row.
    // V3 paints them exactly like the initial erase padding.
    terminal.feed(b"\x1b[5m").unwrap();
    terminal.feed(&vec![b' '; MAX_CELLS]).unwrap();
    let next = terminal.frame().unwrap();
    assert_eq!(base.changed_row_indices(&next).unwrap().len(), MAX_ROWS);
    let full = from_engine(&next, "a", 1).unwrap();
    assert_eq!(full.rows, from_engine(&base, "a", 1).unwrap().rows);
    let packet = update(Some(&base), &next, "a", 1).unwrap();
    let bytes = serde_json::to_vec(&packet).unwrap().len();
    let snapshot = serde_json::to_vec(&Update::Snapshot { frame: full })
        .unwrap()
        .len();
    println!("v3 metadata redraw: {bytes} bytes, full snapshot: {snapshot} bytes");
    let Update::Delta { frame } = packet else {
        panic!("equivalent paint should retain all rows");
    };
    assert!(frame.rows.is_empty());
    assert_eq!(frame.base_revision, base.stamp().revision as u32);
    assert_eq!(frame.revision, next.stamp().revision as u32);
    assert_eq!(
        (frame.cursor_row, frame.cursor_col),
        (MAX_ROWS - 1, MAX_COLUMNS - 1)
    );
    assert!(frame.pending_wrap);
    assert!(bytes < 512);
}

#[cfg(feature = "engine-projection")]
#[test]
fn v3_omits_unrepresented_styles_but_preserves_graphemes_and_visible_changes() {
    let mut terminal = jterm_engine::terminal::Terminal::new(4, 12).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_underline_colors();
    terminal
        .feed("\x1b[4:3;58;5;1mU\x1b[2;1H\x1b[me\u{301}\x1b[3;1HR".as_bytes())
        .unwrap();
    check_delta_rows(
        &mut terminal,
        &[
            (b"\x1b[H\x1b[4:2;58;5;2mU", &[]),
            (
                "\x1b[2;1H\x1b[m\x1b]8;;https://example.test\x07e\u{301}\x1b]8;;\x07".as_bytes(),
                &[],
            ),
            ("\x1b[2;1He\u{302}".as_bytes(), &[1]),
            (b"\x1b[H\x1b[mU\x1b[3;1H\x1b[7mR", &[0, 2]),
            (b"\x1b[3;1H\x1b[8;53mR", &[2]),
            (b"\x1b[3;1H\x1b[28mR", &[2]),
            (b"\x1b[3;1H\x1b[55mR", &[2]),
        ],
    );
}

#[cfg(feature = "engine-projection")]
#[test]
fn v3_resolves_both_palettes_when_color_sources_change() {
    let mut terminal = jterm_engine::terminal::Terminal::new(4, 8).unwrap();
    terminal.set_color_defaults(jterm_protocol::engine_projection::WIRE_COLOR_DEFAULTS);
    terminal
        .feed(b"\x1b[31mA\x1b[2;1HB\x1b[3;1H\x1b[7;44mC")
        .unwrap();
    check_delta_rows(
        &mut terminal,
        &[
            // Keep A in its original red using RGB, while B and C follow OSC 4.
            (
                b"\x1b[H\x1b[0;38;2;205;49;49mA\x1b]4;1;#123456\x07",
                &[1, 2],
            ),
            // Swap C's colors and disable inverse. V3 sees the same pair.
            (b"\x1b[3;1H\x1b[34;41mC", &[]),
            (b"\x1b[3;1H\x1b[31;44mC", &[2]),
            (b"\x1b[H\x1b[0;31mA\x1b]104;1\x07", &[1, 2]),
        ],
    );
}

#[cfg(feature = "engine-projection")]
#[test]
fn palette_overrides_may_hide_theme_changes_but_never_hide_color_changes() {
    use jterm_engine::colors::ColorState;
    use jterm_protocol::engine_projection::{same_cell_colors, WIRE_COLOR_DEFAULTS};

    let mut state = ColorState::new(WIRE_COLOR_DEFAULTS);
    for index in 0..=u8::MAX {
        state.dynamic_palette[usize::from(index)] = Some(state.palette_color(index));
    }
    state.default_colors.ansi.fill((1, 2, 3));
    assert!(same_cell_colors(None, Some(&state)));
    for at in 0..256 {
        let saved = state.dynamic_palette[at].unwrap();
        state.dynamic_palette[at] = Some((!saved.0, saved.1, saved.2));
        assert!(!same_cell_colors(Some(&state), None), "{at}");
        state.dynamic_palette[at] = Some(saved);
    }
}
