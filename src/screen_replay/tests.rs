use super::*;
use std::fmt::Write as _;

#[test]
fn live_snapshot_preserves_continuations_at_every_byte_boundary() {
    let cases: [(&[u8], &[u8]); 10] = [
        (b"12345678", b"XY"),
        ("中文abcd".as_bytes(), "汉Z".as_bytes()),
        (b"base\x1b[?1049h\x1b[2;2H\x1b[31mALT", b"!\x1b[?1049lN"),
        (b"a\x1b[2;4r\x1b[?6h\x1b[2;3H\x1b7\x1b[32mB", b"C\x1b8D"),
        (b"\x1b[3g\x1b[1;4H\x1bH\rX\tY", b"\rQ\tZ"),
        (b"\x1b[>1u\x1b[>0u\x1b=\x1b[?2004hK", b"\x1b[<1u!"),
        // Repainting a pending wrap must use the last glyph's hyperlink
        // even if OSC 8 has since selected another target.
        (b"\x1b]8;;https://a\x1b\\abcdefgh", b"Z"),
        (
            "\x1b]8;;https://a\x1b\\abcdef界\x1b]8;;https://b\x1b\\".as_bytes(),
            b"Z",
        ),
        // The saved cursor's colours and link cannot bleed onto the
        // alternate screen or into the active cursor's final glyph.
        (b"\x1b[41m\x1b7\x1b[m\x1b[?47hA", b"B"),
        (
            b"\x1b[?47h\x1b]8;;https://a\x1b\\\x1b7\x1b]8;;\x1b\\abcdefgh",
            b"\x1b8X",
        ),
    ];
    for (prefix, suffix) in cases {
        let all = [prefix, suffix].concat();
        for split in 0..=prefix.len() {
            let mut original = ScreenReplay::new(8, 5);
            original.feed(&all[..split]);
            let snapshot = original.snapshot_ansi();
            let mut restored = ScreenReplay::new(8, 5);
            restored.feed(&snapshot);
            original.feed(&all[split..]);
            restored.feed(&all[split..]);
            // Compare the current viewport and modes as well as the text.
            assert_eq!(
                restored.snapshot_ansi(),
                original.snapshot_ansi(),
                "split={split}, prefix={prefix:?}"
            );
        }
    }
}

#[test]
fn live_snapshot_resizes_without_restoring_cleared_tab_stops() {
    let mut original = ScreenReplay::new(12, 4);
    original.feed(b"\x1b[3g\x1b[1;4H\x1bH\rA\tB");
    original.resize(20, 6);
    let mut restored = ScreenReplay::new(20, 6);
    restored.feed(&original.snapshot_ansi());
    original.feed(b"\rC\tD");
    restored.feed(b"\rC\tD");
    assert_eq!(restored.snapshot_ansi(), original.snapshot_ansi());
}

#[test]
fn live_snapshot_restores_margins_when_the_viewport_grows_during_attach() {
    for margins in [b"".as_slice(), b"\x1b[2;3r".as_slice()] {
        let mut original = ScreenReplay::new(12, 4);
        original.feed(margins);

        let mut restored = ScreenReplay::new(12, 6);
        restored.feed(&original.snapshot_ansi());
        let mut expected = ScreenReplay::new(12, 6);
        expected.feed(margins);
        let scroll = b"\x1b[Hone\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\nseven";
        restored.feed(scroll);
        expected.feed(scroll);
        // A wrong bottom margin can yield identical text with more of
        // it in history and fewer lines still visible.
        assert_eq!(restored.snapshot_ansi(), expected.snapshot_ansi());
        assert_eq!(restored.finish().to_plain(), expected.finish().to_plain());
    }
}

const CODEX_16ROWS: &[u8] = include_bytes!("../../tests/fixtures/screen_replay/codex-16rows.bin");
const CODEX_40_RESIZE: &[u8] =
    include_bytes!("../../tests/fixtures/screen_replay/codex-40-resize.bin");
const CLAUDE_CLASSIC: &[u8] =
    include_bytes!("../../tests/fixtures/screen_replay/claude-classic.bin");
const CLAUDE_FULLSCREEN: &[u8] =
    include_bytes!("../../tests/fixtures/screen_replay/claude-fullscreen.bin");
const KIMI_40_RESIZE: &[u8] =
    include_bytes!("../../tests/fixtures/screen_replay/kimi-40-resize.bin");

fn replay(cols: usize, rows: usize, bytes: &[u8]) -> Replay {
    let mut replay = ScreenReplay::new(cols, rows);
    replay.feed(bytes);
    replay.finish()
}

fn plain(cols: usize, rows: usize, bytes: &[u8]) -> String {
    replay(cols, rows, bytes).to_plain()
}

/// Asserts that every needle occurs in `haystack`, in order.
fn assert_in_order(haystack: &str, needles: &[&str]) {
    let mut from = 0;
    for needle in needles {
        match haystack[from..].find(needle) {
            Some(at) => from += at + needle.len(),
            None => panic!("{needle:?} missing (or out of order) in:\n{haystack}"),
        }
    }
}

// ---- synthetic streams ---------------------------------------------------

fn cup(out: &mut Vec<u8>, row: usize, col: usize) {
    let _ = write!(StrBuf(out), "\x1b[{};{}H", row + 1, col + 1);
}

/// `write!` into a byte vector.
struct StrBuf<'a>(&'a mut Vec<u8>);

impl std::fmt::Write for StrBuf<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.extend_from_slice(s.as_bytes());
        Ok(())
    }
}

/// A codex-style inline session, following codex's `insert_history.rs`
/// (standard mode): a `viewport`-row live area that starts at the top of a
/// `rows`-row screen and is pushed down as history is inserted above it;
/// once it reaches the bottom, each batch is inserted with
/// `SetScrollRegion(1..area.top)`, `MoveTo(0, top-1)` and `\r\n` + line per
/// history line, which a real terminal turns into scrollback. After every
/// batch the viewport is redrawn; at exit it is cleared and the resume hint
/// printed. The viewport starts on row 1, under the line the command was
/// typed on (codex places it at the cursor; with the viewport at row 0 its
/// first `SetScrollRegion(1..1)` is invalid and ignored, in VTE too).
fn synth_codex(lines: usize, rows: usize, viewport: usize) -> Vec<u8> {
    let mut out = b"$ codex\r\n".to_vec();
    let mut area_top = 1usize;
    let draw_viewport = |out: &mut Vec<u8>, top: usize, tick: usize| {
        for r in 0..viewport {
            cup(out, top + r, 0);
            out.extend_from_slice(b"\x1b[K");
            let text = match r {
                0 => format!("\x1b[2m• Working ({tick}s • esc to interrupt)\x1b[0m"),
                2 => "\x1b[48;2;57;57;71m› Ask Codex to do anything\x1b[K\x1b[0m".to_string(),
                4 => "  ? for shortcuts".to_string(),
                _ => String::new(),
            };
            out.extend_from_slice(text.as_bytes());
        }
        cup(out, top + 2, 2);
    };
    draw_viewport(&mut out, area_top, 0);
    let mut next = 0;
    let mut tick = 0;
    while next < lines {
        // Batches of 1..=3 lines, like streamed answer chunks.
        let batch = (1 + tick % 3).min(lines - next);
        let cursor_top = if area_top + viewport < rows {
            let scroll = batch.min(rows - (area_top + viewport));
            let _ = write!(StrBuf(&mut out), "\x1b[{};{}r", area_top + 1, rows);
            cup(&mut out, area_top, 0);
            for _ in 0..scroll {
                out.extend_from_slice(b"\x1bM");
            }
            out.extend_from_slice(b"\x1b[r");
            let cursor_top = area_top.saturating_sub(1);
            area_top += scroll;
            cursor_top
        } else {
            area_top.saturating_sub(1)
        };
        let _ = write!(StrBuf(&mut out), "\x1b[1;{}r", area_top);
        cup(&mut out, cursor_top, 0);
        for _ in 0..batch {
            let _ = write!(
                StrBuf(&mut out),
                "\r\n\x1b[1mhistory\x1b[22m line {next:03}"
            );
            next += 1;
        }
        out.extend_from_slice(b"\x1b[r");
        tick += 1;
        draw_viewport(&mut out, area_top, tick);
    }
    cup(&mut out, area_top, 0);
    out.extend_from_slice(b"\x1b[J");
    out.extend_from_slice(b"To continue this session, run codex resume 0199\r\n");
    out
}

/// Ink's `eraseLines(n)`: clear the line, go up, … clear the first line and
/// return to column 1.
fn erase_lines(out: &mut Vec<u8>, n: usize) {
    for i in 0..n {
        out.extend_from_slice(b"\x1b[2K");
        if i + 1 < n {
            out.extend_from_slice(b"\x1b[1A");
        }
    }
    out.extend_from_slice(b"\x1b[G");
}

/// An Ink-style session (claude classic, kimi): `lines` static lines printed
/// above a three-row composer that is erased and redrawn for each one, then
/// a final static "FINAL ANSWER" line and an unmount that erases the
/// composer.
fn synth_ink(lines: usize) -> Vec<u8> {
    const COMPOSER: &str =
        "\x1b[2m╭────────╮\x1b[0m\n│ > \x1b[7m \x1b[0m     │\n╰────────╯ ? for shortcuts\n";
    let composer_rows = COMPOSER.matches('\n').count() + 1;
    let mut out = Vec::new();
    out.extend_from_slice(COMPOSER.as_bytes());
    for i in 0..lines {
        erase_lines(&mut out, composer_rows);
        let _ = writeln!(
            StrBuf(&mut out),
            "\x1b[38;5;{}m●\x1b[39m static line {i:05}",
            i % 256
        );
        out.extend_from_slice(COMPOSER.as_bytes());
    }
    erase_lines(&mut out, composer_rows);
    out.extend_from_slice(b"FINAL ANSWER\n");
    out
}

/// A `top`/`watch` loop: home, clear, draw a frame — forever.
fn synth_clear_loop(frames: usize, style_top: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for f in 0..frames {
        if style_top {
            // top: home, then every row cleared to EOL, then ED 0 below.
            out.extend_from_slice(b"\x1b[H");
            for r in 0..8 {
                let _ = write!(StrBuf(&mut out), "frame {f:03} row {r}\x1b[K\r\n");
            }
            out.extend_from_slice(b"\x1b[J");
        } else {
            out.extend_from_slice(b"\x1b[H\x1b[2J");
            for r in 0..8 {
                let _ = write!(StrBuf(&mut out), "frame {f:03} row {r}\r\n");
            }
        }
    }
    out
}

// ---- real captures -----------------------------------------------------

#[test]
fn codex_16_rows_keeps_history_inserted_above_its_viewport() {
    let text = plain(120, 16, CODEX_16ROWS);
    assert_in_order(
        &text,
        &[
            "OpenAI Codex",
            "Tip: Try the Desktop app on Linux",
            "usage limit",
        ],
    );
    let ansi = replay(120, 16, CODEX_16ROWS).to_ansi();
    assert!(ansi.contains("Tip:"), "the card keeps the tip too");
}

#[test]
fn codex_resize_replay_yields_one_transcript() {
    // codex answers each resize with `CSI 2J CSI 3J` and a full replay; at the
    // last size the child saw (41x122) that is exactly one transcript.
    let text = plain(122, 41, CODEX_40_RESIZE);
    assert_eq!(text.matches("OpenAI Codex").count(), 1, "{text}");
}

#[test]
fn claude_fullscreen_leaves_nothing_on_the_normal_screen() {
    // claude runs in the alternate screen; the primary screen stays empty
    // (apps never capture alt-screen bytes, but the replay must not leak
    // them either).
    let out = replay(120, 41, CLAUDE_FULLSCREEN);
    assert_eq!(out.row_count(), 0, "{:?}", out.to_plain());
}

// ---- synthetic TUIs ------------------------------------------------------

#[test]
fn synthetic_codex_keeps_all_150_history_lines_in_order() {
    let stream = synth_codex(150, 40, 6);
    for bytes in [stream.clone()] {
        let out = replay(120, 40, &bytes);
        let text = out.to_plain();
        let needles: Vec<String> = (0..150).map(|i| format!("history line {i:03}")).collect();
        let refs: Vec<&str> = needles.iter().map(String::as_str).collect();
        assert_in_order(&text, &refs);
        for needle in &needles {
            assert_eq!(text.matches(needle.as_str()).count(), 1, "{needle}");
        }
        assert!(!text.contains("Working"), "stale viewport rows: {text}");
        assert!(text.ends_with("To continue this session, run codex resume 0199"));
        assert!(!out.head_dropped);
    }
}

#[test]
fn ink_session_keeps_its_tail_and_evicts_its_head_under_a_small_budget() {
    let stream = synth_ink(12_000);
    let mut replay = ScreenReplay::with_budget(120, 40, 64 * 1024);
    for chunk in stream.chunks(4093) {
        replay.feed(chunk);
    }
    let out = replay.finish();
    assert!(out.head_dropped);
    let text = out.to_plain();
    assert!(
        text.ends_with("FINAL ANSWER"),
        "{}",
        &text[text.len() - 200..]
    );
    assert!(text.contains("static line 11999"));
    assert!(!text.contains("static line 00000"));
    assert!(!text.contains("for shortcuts"), "the composer was erased");
    // Every row kept is a whole static line; eviction removes whole rows.
    let first = text.lines().next().unwrap();
    assert!(first.starts_with("● static line "), "{first:?}");
    // The budget bounds what is kept (history rows are ≤ 19 cells here).
    assert!(out.row_count() * 19 <= 64 * 1024, "{}", out.row_count());
}

#[test]
fn ink_session_fits_the_default_budget_without_dropping() {
    let out = replay(120, 40, &synth_ink(2_000));
    assert!(!out.head_dropped);
    let text = out.to_plain();
    assert!(text.starts_with("● static line 00000"));
    assert!(text.ends_with("FINAL ANSWER"));
    assert_eq!(text.lines().count(), 2_001);
}

#[test]
fn clear_loops_collapse_to_the_final_frame() {
    for style_top in [false, true] {
        let out = replay(80, 24, &synth_clear_loop(200, style_top));
        let text = out.to_plain();
        let expected: Vec<String> = (0..8).map(|r| format!("frame 199 row {r}")).collect();
        assert_eq!(text, expected.join("\n"), "style_top={style_top}");
        assert_eq!(out.row_count(), 8);
    }
}

// ---- unit behaviour ------------------------------------------------------

#[test]
fn wide_characters_take_two_cells_before_a_cha() {
    // 中文ab ends at column 6; CHA 10 lands on column 9.
    assert_eq!(plain(20, 5, "中文ab\x1b[10GX".as_bytes()), "中文ab   X");
    // A wide character that does not fit wraps whole.
    assert_eq!(plain(5, 5, "abcd中".as_bytes()), "abcd中");
    assert_eq!(replay(5, 5, "abcd中".as_bytes()).row_count(), 2);
    // Combining marks join the previous cell instead of taking a column.
    assert_eq!(plain(20, 5, "e\u{301}x\x1b[4GY".as_bytes()), "e\u{301}x Y");
}

#[test]
fn repeated_clusters_survive_split_feeds_snapshot_and_bounded_export() {
    let text = "e\u{301}界\u{302}\u{303}a\u{300}e\u{301}".repeat(12);
    let ansi = format!("\x1b[32m{text}\x1b[0m");
    let mut live = ScreenReplay::new(80, 4);
    for byte in ansi.as_bytes() {
        live.feed(std::slice::from_ref(byte));
    }
    let snapshot = live.snapshot_ansi();
    assert_eq!(
        live.snapshot_ansi_bounded(snapshot.len()).unwrap(),
        snapshot
    );
    assert!(live.snapshot_ansi_bounded(snapshot.len() - 1).is_err());
    let restored = replay(80, 4, &snapshot);
    let direct = live.finish();
    for output in [direct, restored] {
        assert_eq!(output.to_plain(), text);
        assert_eq!(output.to_ansi(), ansi);
        assert_eq!(
            output.to_ansi_with_budget(ansi.len()).as_deref(),
            Some(ansi.as_str())
        );
        assert!(output.to_ansi_with_budget(ansi.len() - 1).is_none());
    }
}

#[test]
fn autowrap_and_pending_wrap() {
    // Exactly full: the cursor parks, CR LF does not add a blank row.
    let out = replay(10, 5, b"0123456789\r\nnext");
    assert_eq!(out.to_plain(), "0123456789\nnext");
    assert_eq!(out.row_count(), 2);
    // One more character wraps, and the soft wrap joins in the text.
    let out = replay(10, 5, b"0123456789X\r\nnext");
    assert_eq!(out.to_plain(), "0123456789X\nnext");
    assert_eq!(out.row_count(), 3);
    // A CUB from the pending position moves from the last column.
    assert_eq!(plain(10, 5, b"0123456789\x1b[DZ"), "01234567Z9");
    // Without DECAWM the last column is overwritten.
    assert_eq!(plain(10, 5, b"\x1b[?7l0123456789XYZ"), "012345678Z");
    // Long output scrolls into history instead of being lost.
    let lines: String = (0..30).map(|i| format!("line {i}\r\n")).collect();
    let text = plain(20, 5, lines.as_bytes());
    assert_eq!(text.lines().count(), 30);
}

#[test]
fn sgr_carries_across_rows_and_diffs_minimally() {
    let out = replay(20, 5, b"\x1b[31mred\r\nstill red\x1b[0m plain");
    assert_eq!(out.to_ansi(), "\x1b[31mred\r\nstill red\x1b[0m plain");
    // 256-colour and truecolour, `;` and `:` forms.
    let out = replay(
        20,
        5,
        b"\x1b[38;5;208ma\x1b[38:2::1:2:3mb\x1b[48;2;4;5;6mc\x1b[m",
    );
    assert_eq!(
        out.to_ansi(),
        "\x1b[38;5;208ma\x1b[38;2;1;2;3mb\x1b[48;2;4;5;6mc\x1b[0m"
    );
    // A coloured background is reset before the row break, not bled on.
    let out = replay(20, 5, b"\x1b[44mblue\r\nx\x1b[m");
    assert_eq!(out.to_ansi(), "\x1b[44mblue\x1b[0m\r\n\x1b[44mx\x1b[0m");
    // Erasing with a background paints the erased cells.
    let out = replay(6, 2, b"\x1b[41m\x1b[K\x1b[m");
    assert_eq!(out.to_ansi(), "\x1b[41m      \x1b[0m");
    assert_eq!(out.to_plain(), "");
}

#[test]
fn repeated_transitions_reuse_exact_osc_and_sgr_bytes_within_budget() {
    let open = "\x1b]8;id=1;https://example.test/路径\x1b\\";
    let close = "\x1b]8;;\x1b\\";
    let pair = format!("{open}\x1b[1;38;2;9;100;255m界{close}\x1b[0m.");
    let line = pair.repeat(24);
    let mut live = ScreenReplay::new(80, 4);
    let ansi = format!("{line}\r\n{line}");
    live.feed(ansi.as_bytes());
    let snapshot = live.snapshot_ansi();
    assert!(live.snapshot_ansi_bounded(snapshot.len() - 1).is_err());
    assert_eq!(
        live.snapshot_ansi_bounded(snapshot.len()).unwrap(),
        snapshot
    );
    let out = live.finish();
    assert_eq!(out.to_ansi(), ansi);
    assert_eq!(out.to_ansi_with_budget(ansi.len()).unwrap(), ansi);
    assert!(out.to_ansi_with_budget(ansi.len() - 1).is_none());
}

#[test]
fn repeated_and_colliding_palette_pairs_keep_both_pen_identities() {
    // More than a full cache's worth of styles, all with the same destination.
    let mut ansi = String::new();
    for index in (0..32).chain(0..32).chain((0..32).rev()) {
        write!(ansi, "\x1b[38;5;{index}mA\x1b[38;5;255mB").unwrap();
    }
    ansi.push_str("\x1b[0m");
    assert_eq!(replay(240, 2, ansi.as_bytes()).to_ansi(), ansi);
}

#[test]
fn bulk_decoding_keeps_split_controls_csi_and_invalid_utf8() {
    let mut input = format!(
        "01234567\x7f ~abc\x1b[38:2::10:99:200;4:3m{}\u{9b}0m!",
        "界📦e\u{301}".repeat(20),
    )
    .into_bytes();
    input.extend_from_slice(b"\xe4\xb8?\xff\x1b[6553501;:;3;2;1mxyz\x1b[38:2::");
    let mut whole = ScreenReplay::new(80, 6);
    whole.feed(&input);
    let snapshot = whole.snapshot_ansi();
    let ansi = whole.finish().to_ansi();
    for chunk_len in 1..=input.len() {
        let mut split = ScreenReplay::new(80, 6);
        for chunk in input.chunks(chunk_len) {
            split.feed(chunk);
        }
        assert_eq!(split.snapshot_ansi(), snapshot, "chunk={chunk_len}");
        assert_eq!(split.finish().to_ansi(), ansi, "chunk={chunk_len}");
    }
}

#[test]
fn sgr_per_cell_colours_keep_exact_decimal_parameters() {
    let mut ansi = String::new();
    for n in 0..=u8::MAX {
        write!(ansi, "\x1b[38;5;{n};48;2;{n};{};{n};58;5;{n}mX", 255 - n).unwrap();
    }
    ansi.push_str("\x1b[0m");
    let out = replay(256, 2, ansi.as_bytes());
    assert_eq!(out.to_ansi(), ansi);
    assert!(out.to_ansi_with_budget(ansi.len() - 1).is_none());
}

#[test]
fn sgr_resets_keep_relative_ties_and_use_shorter_restarts() {
    // "39;49" ties "0;1;2". Clearing intensity and adding italic, on the
    // other hand, takes fewer bytes with "0;3" than with "22;3".
    let input = b"\x1b[1;2;97;107mA\x1b[39;49mB\x1b[22;3mC\x1b[4:5mD";
    assert_eq!(
        replay(8, 2, input).to_ansi(),
        "\x1b[1;2;97;107mA\x1b[39;49mB\x1b[0;3mC\x1b[4:5mD\x1b[0m"
    );
}

#[test]
fn osc8_hyperlinks_survive_per_cell_in_to_ansi() {
    let out = replay(
        40,
        5,
        b"see \x1b]8;id=a;https://example.test/x\x1b\\docs\x1b]8;;\x1b\\ and \x1b]8;;http://b.test\x07b\r\nc\x1b]8;;\x07",
    );
    assert_eq!(
        out.to_ansi(),
        "see \x1b]8;id=a;https://example.test/x\x1b\\docs\x1b]8;;\x1b\\ and \
         \x1b]8;;http://b.test\x1b\\b\x1b]8;;\x1b\\\r\n\x1b]8;;http://b.test\x1b\\c\x1b]8;;\x1b\\"
    );
    assert_eq!(out.to_plain(), "see docs and b\nc");
}

#[test]
fn osc_runs_preserve_the_four_byte_scalar_reservation_at_the_limit() {
    // Empty metadata is not required: use a long unrecognized parameter so
    // the URI remains valid and we can distinguish acceptance from overflow.
    for (size, accepted) in [(4092, true), (4093, true), (4094, false), (9000, false)] {
        let input = format!("\x1b]8;{};u", "x".repeat(size - 4));
        let mut whole = ScreenReplay::new(16, 1);
        whole.feed(input.as_bytes());
        let mut scalar = ScreenReplay::new(16, 1);
        for b in input.as_bytes() {
            scalar.feed(std::slice::from_ref(b));
        }
        let snapshot = whole.snapshot_ansi();
        assert_eq!(snapshot, scalar.snapshot_ansi());
        assert!(snapshot.ends_with(if accepted {
            input.as_bytes()
        } else {
            b"\x1b]777;jterm-ignored;"
        }));
        // Both a BEL and a later independent hyperlink must still be parsed.
        whole.feed(b"\x07X\x1b]8;;v\x1b\\Y");
        let expected = if accepted {
            "\x1b]8;;u\x1b\\X\x1b]8;;v\x1b\\Y\x1b]8;;\x1b\\"
        } else {
            "X\x1b]8;;v\x1b\\Y\x1b]8;;\x1b\\"
        };
        assert_eq!(whole.finish().to_ansi(), expected);
    }
    // The last scalar may use the entire four-byte reservation. A
    // subsequent ASCII character must invalidate the entire link.
    for (extra, expected) in [("", "\x1b]8;;u📦\x1b\\X\x1b]8;;\x1b\\"), ("!", "X")] {
        let input = format!("\x1b]8;{};u📦{extra}\x07X", "x".repeat(4088));
        for cut in 4093..=4099 {
            let mut replay = ScreenReplay::new(16, 1);
            let (a, b) = input.as_bytes().split_at(cut);
            replay.feed(a);
            replay.feed(b);
            assert_eq!(replay.finish().to_ansi(), expected, "cut={cut}");
        }
    }
}

#[test]
fn osc_runs_and_combining_clusters_stay_independent_at_every_split() {
    let input = "e\u{301}\x1b]8;other:id=甲:s;https://example.test/界\u{9c}a\u{302}\x1b]8;;\x07\x1b]8;id=cancel;https://example.test/abort\x18b\x1b]8;;https://x.test\x1b\\z\u{304}";
    let expected = "e\u{301}\x1b]8;id=甲;https://example.test/界\x1b\\a\u{302}\x1b]8;;\x1b\\b\x1b]8;;https://x.test\x1b\\z\u{304}\x1b]8;;\x1b\\";
    for split in 0..=input.len() {
        let mut live = ScreenReplay::new(32, 1);
        live.feed(&input.as_bytes()[..split]);
        live.feed(&input.as_bytes()[split..]);
        let output = live.finish();
        assert_eq!(output.to_ansi(), expected, "split={split}");
        assert_eq!(output.to_plain(), "e\u{301}a\u{302}bz\u{304}");
    }
}

#[test]
fn uniform_ascii_rows_obey_byte_budgets_and_preserve_wrap_spaces() {
    let row = "AZ~ ".repeat(64);
    let text = format!("{row}{}!", "x".repeat(255));
    let ansi = format!("\x1b[31m{text}\x1b[0m");
    let mut live = ScreenReplay::new(256, 2);
    live.feed(ansi.as_bytes());
    let snapshot = live.snapshot_ansi();
    assert_eq!(
        live.snapshot_ansi_bounded(snapshot.len()).unwrap(),
        snapshot
    );
    assert!(live.snapshot_ansi_bounded(row.len()).is_err());

    let output = live.finish();
    assert_eq!(output.to_plain(), text);
    assert_eq!(output.to_ansi_with_budget(ansi.len()).unwrap(), ansi);
    for limit in [0, row.len(), text.len(), ansi.len() - 1] {
        assert!(output.to_ansi_with_budget(limit).is_none());
    }
}

#[test]
fn styled_runs_keep_cell_boundaries_and_exact_export_budgets() {
    for n in 1..=17 {
        let a = "a".repeat(n);
        let b = "~".repeat(18 - n);
        let ansi = format!("{a}\x1b[32m{b}\x1b[0m界\te\u{301}!");
        let mut live = ScreenReplay::new(32, 2);
        live.feed(ansi.as_bytes());
        let snapshot = live.snapshot_ansi();
        assert_eq!(
            live.snapshot_ansi_bounded(snapshot.len()).unwrap(),
            snapshot
        );
        assert!(live.snapshot_ansi_bounded(snapshot.len() - 1).is_err());
        let output = live.finish();
        assert_eq!(output.to_plain(), format!("{a}{b}界\te\u{301}!"));
        assert_eq!(output.to_ansi_with_budget(ansi.len()).unwrap(), ansi);
        assert!(output.to_ansi_with_budget(ansi.len() - 1).is_none());
    }
}

#[test]
fn snapshot_addresses_every_row_on_both_screens() {
    let live = ScreenReplay::new(1, MAX_ROWS);
    let mut rows = String::new();
    for line in 1..=MAX_ROWS {
        write!(rows, "\x1b[{line};1H\x1b[0m\x1b]8;;\x1b\\").unwrap();
    }
    let snapshot = String::from_utf8(live.snapshot_ansi()).unwrap();
    assert_eq!(snapshot.matches(&rows).count(), 2);
}

#[test]
fn crlf_and_csi_pairs_match_separate_bytes_at_scroll_margins() {
    let data = b"12345678\r\n\x1b[2;3r\x1b[3;1H\x1b[44mABCDEFGH\r\nabc\r\n\x1b[?1049h\r\nalt\x1b[?1049l\x1b[0mend\r\n";
    let mut split = ScreenReplay::new(8, 4);
    for byte in data.chunks(1) {
        split.feed(byte);
    }
    let mut whole = ScreenReplay::new(8, 4);
    whole.feed(data);
    assert_eq!(whole.snapshot_ansi(), split.snapshot_ansi());
    assert_eq!(whole.finish().to_ansi(), split.finish().to_ansi());
}

#[test]
fn ascii_prefix_does_not_hide_a_style_change_or_multibyte_tail() {
    let prefix = "a".repeat(118);
    let ansi = format!("{prefix}\x1b[32m!\r\n\x1b[0m{prefix}Ł\r\n{prefix}界");
    let mut live = ScreenReplay::new(120, 3);
    live.feed(ansi.as_bytes());
    let restored = replay(120, 3, &live.snapshot_ansi());
    for output in [live.finish(), restored] {
        assert_eq!(output.to_ansi(), ansi);
        assert_eq!(
            output.to_plain(),
            format!("{prefix}!\n{prefix}Ł\n{prefix}界")
        );
    }
}

#[test]
fn ascii_prefix_keeps_absolute_tab_stops_on_a_continued_row() {
    let first = "x".repeat(24);
    let ansi = format!("{first}abc\t界\te\u{301}\x1b[31m!\x1b[0m");
    let mut live = ScreenReplay::new(24, 3);
    live.feed(ansi.as_bytes());
    let snapshot = replay(24, 3, &live.snapshot_ansi());
    // The snapshot redraws physical rows with spaces instead of smart tabs.
    assert_eq!(
        snapshot.to_plain(),
        format!("{first}\nabc     界      e\u{301}!")
    );
    let out = live.finish();
    assert_eq!(out.to_plain(), format!("{first}abc\t界\te\u{301}!"));
    assert_eq!(out.to_ansi_with_budget(ansi.len()).unwrap(), ansi);
    assert!(out.to_ansi_with_budget(first.len() + 3).is_none());
}

#[test]
fn same_pen_reopens_links_and_background_after_soft_and_hard_wraps() {
    let open = "\x1b]8;;https://a.test\x1b\\";
    let other = "\x1b]8;;https://b.test\x1b\\";
    let close = "\x1b]8;;\x1b\\";
    let mut live = ScreenReplay::new(4, 3);
    live.feed(format!("\x1b[44m{open}abcdef\r\ngh{other}ij{close}\x1b[m").as_bytes());
    let snapshot = String::from_utf8(live.snapshot_ansi()).unwrap();
    let first = format!("{open}\x1b[44mabcd{close}");
    let second = format!("{open}\x1b[44mef{close}");
    let third = format!("{open}\x1b[44mgh{other}ij{close}");
    for run in [&first, &second, &third] {
        assert!(snapshot.contains(run));
    }
    assert_eq!(
        live.finish().to_ansi(),
        format!("{first}\x1b[0m{second}\x1b[0m\r\n{third}\x1b[0m")
    );
}

#[test]
fn unknown_and_string_sequences_print_nothing() {
    let bytes = b"a\x1b]0;title\x07b\x1bP1$r0m\x1b\\c\x1b_apc\x1b\\d\x1b[?1049;2004h\x1b[>4;1m\x1b[?1l\x1b=\x1b[5 qe\x1b[38;5m";
    let out = replay(40, 5, bytes);
    // `?1049h` switched to the alternate screen: the rest landed there.
    assert_eq!(out.to_plain(), "abcd");
    let out = replay(
        40,
        5,
        b"a\x1b]0;title\x07b\x1bP1$r0m\x1b\\c\x1b_apc\x1b\\d\x1b[>4;1me\x1b[?25l\x1b[12$pf",
    );
    assert_eq!(out.to_plain(), "abcdef");
}

#[test]
fn invalid_utf8_and_split_feeds() {
    assert_eq!(plain(20, 5, b"a\xffb\xe4\xb8c"), "a\u{fffd}b\u{fffd}c");
    let bytes = synth_codex(40, 12, 4);
    let whole = plain(120, 12, &bytes);
    let mut replay = ScreenReplay::new(120, 12);
    for byte in &bytes {
        replay.feed(std::slice::from_ref(byte));
    }
    assert_eq!(replay.finish().to_plain(), whole);
    let mut replay = ScreenReplay::new(20, 5);
    for chunk in "中\x1b[3".as_bytes().chunks(1) {
        replay.feed(chunk);
    }
    replay.feed(b"1mx");
    assert_eq!(replay.finish().to_ansi(), "中\x1b[31mx\x1b[0m");
}

#[test]
fn scroll_regions_reverse_index_and_line_editing() {
    // RI at the top margin scrolls the region down, leaving rows outside it.
    let out = plain(10, 4, b"a\r\nb\r\nc\r\nd\x1b[2;3r\x1b[2;1H\x1bMX");
    assert_eq!(out, "a\nX\nb\nd");
    // A region that does not start at the top drops what scrolls out.
    let out = plain(10, 4, b"a\r\nb\r\nc\r\nd\x1b[2;3r\x1b[3;1H\nY");
    assert_eq!(out, "a\nc\nY\nd");
    // IL/DL work inside the margins.
    assert_eq!(plain(10, 4, b"a\r\nb\r\nc\x1b[2;1H\x1b[L"), "a\n\nb\nc");
    // DL on row 0 of a full-screen region sends the row to history, as VTE does.
    assert_eq!(plain(10, 4, b"a\r\nb\r\nc\x1b[1;1H\x1b[M"), "a\nb\nc");
    assert_eq!(plain(10, 4, b"a\r\nb\r\nc\x1b[2;1H\x1b[M"), "a\nc");
    // DECSTBM with bottom <= top is ignored (the cursor is not homed).
    assert_eq!(plain(10, 4, b"ab\x1b[3;3rc"), "abc");
    // ICH/DCH/ECH and REP.
    assert_eq!(plain(10, 2, b"abcdef\x1b[1;2H\x1b[2@"), "a  bcdef");
    assert_eq!(plain(10, 2, b"abcdef\x1b[1;2H\x1b[2P"), "adef");
    assert_eq!(plain(10, 2, b"abcdef\x1b[1;2H\x1b[2X"), "a  def");
    assert_eq!(plain(10, 2, b"x\x1b[3b"), "xxxx");
    // DECSC/DECRC and CSI s/u.
    assert_eq!(plain(10, 3, b"a\x1b7\r\nb\x1b8c"), "ac\nb");
    assert_eq!(plain(10, 3, b"a\x1b[s\r\nb\x1b[uc"), "ac\nb");
    // EL 1 / EL 2 and ED 1.
    assert_eq!(plain(10, 3, b"abcdef\x1b[3D\x1b[1K"), "    ef");
    assert_eq!(plain(10, 3, b"abc\r\ndef\x1b[2K"), "abc");
    assert_eq!(plain(10, 3, b"abc\r\ndefg\x1b[2D\x1b[1J"), "\n   g");
}

#[test]
fn bulk_region_scrolling_matches_single_steps_on_both_screens() {
    for screen in ["", "\x1b[?47h"] {
        for (top, bottom) in [(1, 9), (1, 5), (3, 8)] {
            for op in ['S', 'T', 'L', 'M'] {
                for count in [2, 4, 999] {
                    let mut bulk = ScreenReplay::with_budget(8, 9, 180);
                    let mut steps = ScreenReplay::with_budget(8, 9, 180);
                    let setup = format!(
                        "{screen}\x1b[HA\r\nB\r\nC\r\nD\r\nE\r\nF\r\nG\r\nH\r\nI\
                         \x1b[{top};{bottom}r\x1b[{top};1H\x1b[44m"
                    );
                    for live in [&mut bulk, &mut steps] {
                        // Start with a partially evicted deque.
                        live.feed(&b"history\r\n".repeat(37));
                        live.feed(setup.as_bytes());
                    }
                    bulk.feed(format!("\x1b[{count}{op}").as_bytes());
                    steps.feed(
                        format!("\x1b[{op}")
                            .repeat(count.min(bottom - top + 1))
                            .as_bytes(),
                    );
                    assert_eq!(
                        bulk.snapshot_ansi(),
                        steps.snapshot_ansi(),
                        "screen={screen:?}, margins={top}..={bottom}, {count}{op}"
                    );
                    let (bulk, steps) = (bulk.finish(), steps.finish());
                    assert_eq!(bulk.to_plain(), steps.to_plain());
                    assert_eq!(bulk.to_ansi(), steps.to_ansi());
                }
            }
        }
    }
}

#[test]
fn ed2_blanks_the_screen_and_ed3_drops_history() {
    let lines: String = (0..10).map(|i| format!("old {i}\r\n")).collect();
    // ED 2 keeps the history above the screen but blanks the screen.
    let text = plain(20, 4, format!("{lines}\x1b[2J\x1b[Hnew").as_bytes());
    assert!(text.starts_with("old 0\n"), "{text}");
    assert!(text.ends_with("old 6\nnew"), "{text}");
    // ED 3 then drops the history too.
    let text = plain(20, 4, format!("{lines}\x1b[2J\x1b[3J\x1b[Hnew").as_bytes());
    assert_eq!(text, "new");
}

#[test]
fn leading_untouched_rows_are_trimmed() {
    // Output that starts at an absolute row does not leave blank rows above.
    assert_eq!(plain(20, 10, b"\x1b[5;1Hfive\r\nsix"), "five\nsix");
    // Line feeds the program printed itself are kept.
    assert_eq!(plain(20, 10, b"\r\n\r\nthree"), "\n\nthree");
    assert_eq!(replay(20, 10, b"\x1b[H\x1b[2J").row_count(), 0);
}

#[test]
fn dec_special_graphics_and_tabs() {
    assert_eq!(plain(20, 2, b"\x1b(0lqk\x1b(Bx"), "┌─┐x");
    assert_eq!(plain(20, 2, b"\x1b)0\x0eq\x0fq"), "─q");
    // SO alone selects G1, which is ASCII until designated.
    assert_eq!(plain(20, 2, b"\x0eq\x0fq"), "qq");
    assert_eq!(plain(20, 2, b"a\tb"), "a\tb");
    // A tab on a default stop goes to the card as a tab, so a copy from the
    // card keeps it; one that ends elsewhere (cleared stops) stays spaces.
    assert_eq!(replay(20, 2, b"a\tb").to_ansi(), "a\tb");
    assert_eq!(
        replay(20, 2, b"\x1b[31ma\tb\x1b[m\tc").to_ansi(),
        "\x1b[31ma\x1b[0m\t\x1b[31mb\x1b[0m\tc"
    );
    assert_eq!(
        replay(20, 2, b"\x1b[3g\x1b[1;4H\x1bH\ra\tb").to_ansi(),
        "a  b"
    );
}

#[test]
fn to_ansi_keeps_soft_wraps_so_the_card_can_reflow() {
    // A full soft-wrapped row is continued, not hard-broken: the target
    // autowraps at the same width and joins the line when wider.
    let out = replay(10, 5, b"0123456789abc\r\nnext");
    assert_eq!(out.to_ansi(), "0123456789abc\r\nnext");
    // Feeding it back reproduces the same rows and logical lines.
    let again = replay(10, 5, out.to_ansi().as_bytes());
    assert_eq!(again.to_plain(), out.to_plain());
    assert_eq!(again.row_count(), out.row_count());
    // A wide character that did not fit leaves the last column free; the
    // target wraps it the same way, so the line is continued too.
    let out = replay(5, 5, "abcd中".as_bytes());
    assert_eq!(out.to_ansi(), "abcd中");
    // A short soft-wrapped row followed by a narrow one is a hard break.
    let out = replay(5, 5, "abcd中\x1b[2;1Hx".as_bytes());
    assert_eq!(out.to_ansi(), "abcd\r\nx");
    // A tab at the start of a continued row would be a no-op at the pending
    // wrap position, so it stays spaces there.
    let out = replay(16, 5, b"0123456789abcdefX\r\x1b[K\tx");
    assert_eq!(out.to_ansi(), "0123456789abcdef        x");
    let again = replay(16, 5, out.to_ansi().as_bytes());
    assert_eq!(again.to_plain(), "0123456789abcdef        x");
    assert_eq!(again.row_count(), 2);
}

#[test]
fn to_ansi_preserves_spaces_inside_soft_wrapped_lines() {
    for (cols, bytes, expected) in [
        (4, b"ab  c".as_slice(), "ab  c"),
        (4, b"    c", "    c"),
        (4, b"ab  c\r\nx", "ab  c\nx"),
        (5, "ab  中".as_bytes(), "ab  中"),
        // The wrapped row also survives being frozen into history.
        (4, b"ab  c\r\nx\r\ny\r\nz", "ab  c\nx\ny\nz"),
    ] {
        let out = replay(cols, 3, bytes);
        assert_eq!(out.to_plain(), expected);
        let ansi = out.to_ansi();
        let again = replay(cols, 3, ansi.as_bytes());
        assert_eq!(again.to_plain(), expected, "ansi={ansi:?}");
        assert_eq!(again.row_count(), out.row_count());
        assert_eq!(plain(40, 3, ansi.as_bytes()), expected);
        // Streaming boundaries must not alter the preserved spaces or wrap.
        for split in 0..=bytes.len() {
            let mut streamed = ScreenReplay::new(cols, 3);
            streamed.feed(&bytes[..split]);
            streamed.feed(&bytes[split..]);
            assert_eq!(streamed.finish().to_ansi(), ansi, "split={split}");
        }
    }
}

#[test]
fn to_ansi_still_trims_spaces_before_hard_line_breaks() {
    for bytes in [b"ab  \r\nc".as_slice(), b"ab \r\nc", b"ab\r\nc"] {
        let out = replay(4, 3, bytes);
        assert_eq!(out.to_plain(), "ab\nc");
        assert_eq!(out.to_ansi(), "ab\r\nc");
        assert_eq!(plain(4, 3, out.to_ansi().as_bytes()), "ab\nc");
    }
    let out = replay(4, 3, b"    \r\nc");
    assert_eq!(out.to_ansi(), "\r\nc");
    assert_eq!(out.to_plain(), "\nc");
}

#[test]
fn blank_history_rows_are_charged_and_evicted() {
    // Mass scrolling makes history rows that show nothing. They still cost
    // memory, so they must count against the budget and be evicted.
    let budget = 10_000;
    let mut r = ScreenReplay::with_budget(20, 10, budget);
    r.feed(b"head\r\n");
    for _ in 0..1_000 {
        r.feed(b"\x1b[999S");
    }
    r.feed(b"tail");
    let out = r.finish();
    assert!(out.head_dropped);
    assert!(
        out.row_count() <= budget / emulator::ROW_OVERHEAD_CELLS + 10,
        "{}",
        out.row_count()
    );
    assert!(out.to_plain().ends_with("tail"));
    assert!(!out.to_plain().contains("head"));
}

#[test]
fn erased_and_clipped_history_releases_full_width_storage() {
    let short = 1 + emulator::ROW_OVERHEAD_CELLS;
    let mut live = ScreenReplay::with_budget(MAX_COLS, 1, MAX_COLS + 32 * short);
    live.feed(&b"\x1b[2Kx\r\n".repeat(32));
    let screen = &live.emulator.screens[0];
    assert_eq!(screen.history_cells, 32 * short);
    assert!(!live.emulator.head_dropped);
    for row in screen.lines.iter().take(32) {
        assert!(row.cells.capacity() <= short);
    }

    let mut live =
        ScreenReplay::with_budget(MAX_COLS, 1, 2 * MAX_COLS + emulator::ROW_OVERHEAD_CELLS);
    live.feed(b"x\x1b[4096Gy\r\nz");
    live.resize(1, 1);
    let screen = &live.emulator.screens[0];
    assert_eq!(screen.history_cells, short);
    assert!(screen.lines[0].cells.capacity() <= short);
    live.resize(MAX_COLS, 2);
    assert!(live.emulator.head_dropped);
    assert_eq!(live.emulator.screens[0].history_cells, 0);
    assert_eq!(live.finish().to_plain(), "z");
}

#[test]
fn a_wide_character_on_a_one_column_screen_does_not_panic() {
    for bytes in ["\x1b[?7l中x", "中\x1b[b", "中x\x1b[3b", "\x1b[?7l中\x1b[5b"] {
        let out = replay(1, 3, bytes.as_bytes());
        let _ = (out.to_plain(), out.to_ansi());
    }
    assert_eq!(plain(1, 3, "\x1b[?7l中x".as_bytes()), "x");
}

#[test]
fn needs_screen_replay_keeps_simple_output_fast_and_detects_screen_operations() {
    assert!(!stream_needs_screen_replay(
        b"plain\r\n\x1b[31mred\x1b[0m\r\n"
    ));
    assert!(!stream_needs_screen_replay(b"50%\r\x1b[K60%"));
    assert!(stream_needs_screen_replay(b"50%\r\x1b[K60%\x1b[2G\x1b[1C"));
    assert!(!stream_needs_screen_replay(
        b"\x1b[?25l\x1b[>1u\x1b[?u\x1b]8;;x\x07"
    ));
    assert!(!stream_needs_screen_replay(b"\x1b[0 q unfinished \x1b["));
    assert!(stream_needs_screen_replay(b"a\r\n\x1b[1A\x1b[2K"));
    assert!(stream_needs_screen_replay(b"\x1b[5;1H"));
    assert!(stream_needs_screen_replay(b"\x1b[1;7r"));
    assert!(stream_needs_screen_replay(b"\x1bM"));
    assert!(stream_needs_screen_replay(b"\x1b[2J"));
    assert!(stream_needs_screen_replay(CODEX_16ROWS));
    assert!(stream_needs_screen_replay(&synth_ink(3)));
    // CUD, RIS, DECSED and a C1 (U+009B) CSI move or clear the screen too.
    assert!(stream_needs_screen_replay(b"a\x1b[2Bb"));
    assert!(stream_needs_screen_replay(b"old\x1bcnew"));
    assert!(stream_needs_screen_replay(b"\x1b[?2J"));
    assert!(stream_needs_screen_replay("\u{9b}1;1HX".as_bytes()));
    // Other private CSIs and a stray 0x9B continuation byte do not.
    assert!(!stream_needs_screen_replay(b"\x1b[?1049h\x1b[?2K"));
    assert!(!stream_needs_screen_replay("\u{29b}x".as_bytes()));
    assert!(!stream_needs_screen_replay(b"\x9b1;1H"));
}

#[test]
fn horizontal_edits_and_tab_movement_replay_captured_bytes_at_every_split() {
    for (raw, expected) in [
        ("abcdef\r\x1b[2@X", "X abcdef"),
        ("abcdef\r\x1b[2P", "cdef"),
        ("abcdef\r\x1b[2X", "  cdef"),
        ("a\x1b[Ix", "a\tx"),
        ("abc\x1b[Zx", "xbc"),
    ] {
        for raw in [raw.to_string(), raw.replace("\x1b[", "\u{9b}")] {
            assert!(stream_needs_screen_replay(raw.as_bytes()), "{raw:?}");
            for split in 0..=raw.len() {
                let (prefix, suffix) = raw.as_bytes().split_at(split);
                // These are real capture bytes: the live parser forwards
                // every byte rather than consuming a semantic-only event.
                let mut parser = crate::parser::Parser::new();
                let mut events = Vec::new();
                parser.feed(prefix, &mut events);
                parser.feed(suffix, &mut events);
                let captured: Vec<u8> = events
                    .into_iter()
                    .flat_map(|event| match event {
                        crate::parser::ParserEvent::Bytes(bytes) => bytes,
                        other => panic!("unexpected capture event: {other:?}"),
                    })
                    .collect();
                assert_eq!(captured, raw.as_bytes(), "capture split={split}");
                let mut replay = ScreenReplay::new(80, 24);
                replay.feed(prefix);
                replay.feed(suffix);
                assert_eq!(
                    replay.finish().to_plain(),
                    expected,
                    "{raw:?}, split={split}"
                );
            }
        }
    }
}

#[test]
fn horizontal_cursor_motion_preserves_padding_and_pty_width_at_every_split() {
    for (cols, raw, expected) in [
        (80, "a\x1b[3Cx", "a   x"),
        (80, "\x1b[4Gx", "   x"),
        (80, "\x1b[4`x", "   x"),
        (80, "abc\x1b[2Dx", "axc"),
        // Cursor advances are clamped to the actual PTY width, not an
        // unbounded padding allocation or the finished card's later width.
        (4, "a\x1b[999999999Cx", "a  x"),
        (4, "\x1b[999999999Gx", "   x"),
        (4, "\x1b[999999999`x", "   x"),
        (4, "abc\x1b[999999999Dx", "xbc"),
    ] {
        for raw in [raw.to_string(), raw.replace("\x1b[", "\u{9b}")] {
            assert!(stream_needs_screen_replay(raw.as_bytes()), "{raw:?}");
            for split in 0..=raw.len() {
                let (prefix, suffix) = raw.as_bytes().split_at(split);
                let mut parser = crate::parser::Parser::new();
                let mut events = Vec::new();
                parser.feed(prefix, &mut events);
                parser.feed(suffix, &mut events);
                let captured: Vec<u8> = events
                    .into_iter()
                    .flat_map(|event| match event {
                        crate::parser::ParserEvent::Bytes(bytes) => bytes,
                        other => panic!("unexpected capture event: {other:?}"),
                    })
                    .collect();
                assert_eq!(captured, raw.as_bytes(), "capture split={split}");
                let mut replay = ScreenReplay::new(cols, 3);
                replay.feed(prefix);
                replay.feed(suffix);
                assert_eq!(
                    replay.finish().to_plain(),
                    expected,
                    "{raw:?}, split={split}"
                );
            }
        }
    }
}

#[test]
fn horizontal_edit_probe_ignores_private_intermediate_and_incomplete_lookalikes() {
    for final_byte in ['@', 'P', 'X', 'I', 'Z', 'C', 'D', 'G', '`'] {
        for sequence in [
            format!("\x1b[?2{final_byte}"),
            format!("\x1b[>2{final_byte}"),
            format!("\x1b[2 {final_byte}"),
            format!("\u{9b}?2{final_byte}"),
        ] {
            assert!(
                !stream_needs_screen_replay(sequence.as_bytes()),
                "{sequence:?}"
            );
        }
    }
    for sequence in ["plain\r\n", "\x1b[31mred\x1b[m", "\x1b[2", "\u{9b}2"] {
        assert!(
            !stream_needs_screen_replay(sequence.as_bytes()),
            "{sequence:?}"
        );
    }
}

#[test]
fn needs_screen_replay_detects_index_controls_and_screen_alignment() {
    for bytes in [
        "a\x1bDb", "a\x1bEb", "a\u{84}b", "a\u{85}b", "a\u{8d}b", "a\x1b#8b",
    ] {
        assert!(stream_needs_screen_replay(bytes.as_bytes()), "{bytes:?}");
    }
    // These controls change ordinary text, so callers must not use their
    // horizontal-only stripper just because no vertical CSI was present.
    assert_eq!(plain(4, 3, b"a\x1bDb"), "a\n b");
    assert_eq!(plain(4, 3, b"a\x1bEb"), "a\nb");
    assert_eq!(plain(4, 3, "a\u{8d}b".as_bytes()), " b\na");
    assert_eq!(plain(4, 3, b"a\x1b#8b"), "bEEE\nEEEE\nEEEE");
    // Preserve the cheap path for ordinary styling, unrelated Unicode and
    // non-screen controls, including C1 CSI SGR and incomplete introducers.
    for bytes in [
        "é plain\r\n\x1b[31mred\x1b[m",
        "\u{9b}31mred\u{9b}m",
        "\u{284}\u{285}\u{28d}\u{29b}",
        "\x1b]8;;https://example.test\x07link\x1b]8;;\x07",
        "\x1b#7",
    ] {
        assert!(!stream_needs_screen_replay(bytes.as_bytes()), "{bytes:?}");
    }
    for bytes in [
        b"\x84\x85\x8d\x9b".as_slice(),
        b"\xc2",
        b"\xc2\x9b",
        b"\x1b#",
    ] {
        assert!(!stream_needs_screen_replay(bytes), "{bytes:?}");
    }
}

#[test]
fn resync_skips_a_cut_sequence_or_character() {
    assert_eq!(resync_ring_head(b"8;29Hrest\x1b[1mx"), b"\x1b[1mx");
    assert_eq!(resync_ring_head(b"tail of line\nnext\x1b[m"), b"next\x1b[m");
    assert_eq!(resync_ring_head(b"\xb8\xadtext"), b"text");
    assert_eq!(resync_ring_head(b"\x1b[m"), b"\x1b[m");
    assert_eq!(resync_ring_head(b""), b"");
}

#[test]
fn degenerate_geometry_is_clamped() {
    let out = replay(0, 0, b"ab");
    assert_eq!((out.to_plain().as_str(), out.row_count()), ("ab", 2));
    let out = ScreenReplay::with_budget(10, 3, 0);
    let mut out = out;
    out.feed(b"1\r\n2\r\n3\r\n4\r\n5");
    let out = out.finish();
    assert!(out.head_dropped);
    assert_eq!(out.to_plain(), "3\n4\n5");
}

/// `cargo test --release --lib screen_replay::tests::replays_8_mib_quickly -- --ignored --nocapture`
#[test]
#[ignore]
fn replays_8_mib_quickly() {
    let mut stream = Vec::new();
    let codex = synth_codex(2_000, 40, 6);
    let ink = synth_ink(5_000);
    while stream.len() < 8 << 20 {
        stream.extend_from_slice(&codex);
        stream.extend_from_slice(&ink);
        stream.extend_from_slice(CODEX_16ROWS);
    }
    stream.truncate(8 << 20);
    let started = std::time::Instant::now();
    let mut replay = ScreenReplay::new(120, 40);
    for chunk in stream.chunks(32 << 10) {
        replay.feed(chunk);
    }
    let out = replay.finish();
    let replayed = started.elapsed();
    let plain = out.to_plain();
    let ansi = out.to_ansi();
    let total = started.elapsed();
    eprintln!(
        "8 MiB: replay {replayed:?}, replay+serialise {total:?}, {} rows, {} plain bytes, {} ansi bytes, head_dropped={}",
        out.row_count(),
        plain.len(),
        ansi.len(),
        out.head_dropped
    );
    if !cfg!(debug_assertions) {
        assert!(replayed.as_millis() < 100, "{replayed:?}");
    }

    // Worst cases for the side tables: a distinct truecolour pen and a
    // distinct hyperlink every few cells (compaction must keep this linear).
    let mut hostile = Vec::new();
    let mut n = 0u32;
    while hostile.len() < 8 << 20 {
        let _ = write!(
            StrBuf(&mut hostile),
            "\x1b[38;2;{};{};{}mab\x1b]8;;https://x.test/{n}\x1b\\cd\x1b]8;;\x1b\\{}",
            n & 255,
            (n >> 8) & 255,
            (n >> 16) & 255,
            if n % 30 == 29 { "\r\n" } else { "" }
        );
        n += 1;
    }
    let started = std::time::Instant::now();
    let mut replay = ScreenReplay::new(120, 40);
    replay.feed(&hostile);
    let out = replay.finish();
    eprintln!(
        "8 MiB of distinct pens and links: {:?}, {} rows",
        started.elapsed(),
        out.row_count()
    );
}

// ---- differential test against real libvte -------------------------------

/// Normalises a text export for comparison: trailing blanks per line and
/// leading/trailing blank lines are presentation details that VTE's export
/// and `to_plain` legitimately treat differently (VTE exports the rows up to
/// its cursor, keeps written trailing spaces, and writes never-written cells
/// inside a row as NUL where `to_plain` writes a space).
fn normalise(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = text
        .split('\n')
        .map(|l| {
            l.replace('\0', " ")
                .trim_end_matches([' ', '\t'])
                .to_string()
        })
        .collect();
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    let first = lines
        .iter()
        .position(|l| !l.is_empty())
        .unwrap_or(lines.len());
    lines.drain(..first);
    lines
}

struct DiffCase {
    name: String,
    bytes: Vec<u8>,
    cols: usize,
    rows: usize,
    /// VTE-side resizes: (byte offset, cols, rows). The replay runs at the
    /// last geometry, like an app that only knows the final winsize.
    resizes: Vec<(usize, usize, usize)>,
}

fn diff_case(name: &str, cols: usize, rows: usize, bytes: impl Into<Vec<u8>>) -> DiffCase {
    DiffCase {
        name: name.to_string(),
        bytes: bytes.into(),
        cols,
        rows,
        resizes: Vec::new(),
    }
}

fn differential_cases() -> Vec<DiffCase> {
    let lines: String = (0..30).map(|i| format!("line {i}\r\n")).collect();
    let mut cases = vec![
        diff_case("codex-16rows", 120, 16, CODEX_16ROWS),
        DiffCase {
            resizes: vec![(17884, 120, 41), (46533, 122, 41)],
            ..diff_case("codex-40-resize", 120, 40, CODEX_40_RESIZE)
        },
        DiffCase {
            resizes: vec![(1833, 118, 41)],
            ..diff_case("claude-classic", 118, 41, CLAUDE_CLASSIC)
        },
        DiffCase {
            resizes: vec![(1774, 120, 41)],
            ..diff_case("kimi-40-resize", 120, 40, KIMI_40_RESIZE)
        },
        diff_case("synth-codex", 120, 40, synth_codex(150, 40, 6)),
        diff_case("synth-codex-small", 60, 12, synth_codex(80, 12, 4)),
        diff_case("synth-ink", 120, 40, synth_ink(300)),
        diff_case("scrolling", 20, 5, lines.clone()),
        diff_case("wrap", 10, 4, "0123456789X\r\n0123456789\r\nabc中文字符宽度测试end"),
        diff_case("pending-wrap-edits", 10, 4, "0123456789\x1b[K\r\n0123456789\x1b[DZ\r\nabcdefghij\x1b[1@"),
        diff_case("nowrap", 10, 4, "\x1b[?7l0123456789XYZ\r\nabc"),
        diff_case("cjk-cha", 20, 4, "中文ab\x1b[10GX\r\n中文\x1b[2G文\r\nab\x1b[1;4H中"),
        diff_case("combining", 20, 4, "e\u{301}x\x1b[4GY\r\n\u{301}start\r\n0123456789012345678e\u{301}\u{302}"),
        diff_case("region-ri", 10, 4, "a\r\nb\r\nc\r\nd\x1b[2;3r\x1b[2;1H\x1bMX"),
        diff_case("region-lf", 10, 4, "a\r\nb\r\nc\r\nd\x1b[2;3r\x1b[3;1H\nY\x1b[r"),
        diff_case("region-top", 10, 5, format!("{lines}\x1b[1;3r\x1b[3;1H\nX\nY\nZ\x1b[r")),
        diff_case("region-bad", 10, 4, "ab\x1b[3;3rc\x1b[0;0rd\x1b[;r\x1b[4;99rX"),
        diff_case("il-dl", 10, 5, "a\r\nb\r\nc\r\nd\x1b[2;1H\x1b[L\x1b[4;1H\x1b[2M\x1b[1;1H\x1b[M"),
        diff_case("su-sd", 10, 5, "a\r\nb\r\nc\r\nd\r\ne\x1b[2S\x1b[3T\x1b[2;4r\x1b[S"),
        diff_case("ich-dch-ech-rep", 12, 3, "abcdef\x1b[1;2H\x1b[2@\r\nabcdef\x1b[2;2H\x1b[2P\r\nabcdef\x1b[3;2H\x1b[2Xx\x1b[3b"),
        diff_case("save-restore", 10, 4, "a\x1b7\r\nb\x1b8c\x1b[s\r\n\r\nd\x1b[ue\x1b[31m\x1b7\x1b[m\x1b8x"),
        diff_case("el-ed", 10, 4, "abcdef\x1b[3D\x1b[1K\r\nabc\r\ndef\x1b[2K\r\nxyz\x1b[1D\x1b[1J\x1b[4;1Hlast\x1b[4;3H\x1b[J"),
        diff_case("ed3", 10, 4, format!("{lines}\x1b[3Jafter")),
        diff_case("cursor-moves", 20, 6, "\x1b[3;5Ha\x1b[2Ab\x1b[5Bc\x1b[3Cd\x1b[10De\x1b[2Ef\x1b[3Fg\x1b[7Gh\x1b[4di\x1b[15`j\x1b[99;99Hk\x1b[0;0Hl"),
        diff_case("hpr-vpr", 20, 5, "q\x1b[5aX\x1b[2eY"),
        diff_case("tabs", 30, 4, "a\tb\tc\r\n\tx\x1b[2Iy\x1b[Zz\r\nabc\x1b[3g\x1bH\x1b[1;1H\tT\x1b[3;3H\x1bH\r\t!"),
        diff_case("origin", 20, 6, "\x1b[3;5r\x1b[?6h\x1b[1;1Ho\x1b[9;1Hp\x1b[?6lq"),
        diff_case("irm", 10, 3, "abcdef\x1b[1;2H\x1b[4hXY\x1b[4lZ"),
        diff_case("dec-graphics", 20, 3, "\x1b(0lqqk\x1b(B\r\n\x0eqx\x0fqx\r\n\x1b)0\x0elqk\x0f"),
        diff_case("strings", 20, 3, "a\x1b]0;title\x07b\x1bP1$r0m\x1b\\c\x1b_apc\x1b\\d\x1b^pm\x1b\\e\x1bXsos\x1b\\f\x1b]8;;http://x\x1b\\g\x1b]8;;\x1b\\"),
        diff_case("unknown", 20, 3, "a\x1b[>4;1mb\x1b[?25lc\x1b[12$pd\x1b[5 qe\x1b#8f\x1b%Gg\x1b[?2026hh\x1b[=5ui\x1b[<1u"),
        diff_case("invalid-utf8", 20, 3, b"a\xffb\xe4\xb8c\xed\xa0\x80d\xf0\x9f\x98e\xc0\xafz".to_vec()),
        diff_case("c0-controls", 20, 3, "a\x07b\x08\x08c\x0bd\x0ce\x00f\x7fg\x1a\x18h"),
        diff_case("alt-screen", 20, 4, "before\r\n\x1b[?1049halt\x1b[2;1Hscreen\x1b[?1049lafter\r\n\x1b[?47hx\x1b[?47ly\x1b[?1047hz\x1b[?1047lw"),
        diff_case("decstr-ris", 20, 4, "\x1b[2;3r\x1b[?7l\x1b[!pabc\x1b[31mred\x1bcfresh"),
        diff_case("wide-edge", 5, 4, "abcd中\r\nab中cd\x1b[1;3Hx\r\n\x1b[3;5H中"),
        diff_case("bg-erase", 10, 3, "\x1b[41m\x1b[K\x1b[m\r\n\x1b[44mab\x1b[2Jx"),
        diff_case("reverse-index-scrollback", 10, 4, format!("{lines}\x1b[H\x1bM\x1bMtop")),
        diff_case("nel-ind", 10, 3, "a\x1bDb\x1bEc\u{85}d\x1bDe\x1bDf"),
    ];
    for c in &mut cases {
        if c.name.starts_with("codex-40") {
            // The replay knows only the last winsize the child saw.
            c.cols = 122;
            c.rows = 41;
        }
        if c.name.starts_with("kimi") {
            c.rows = 41;
        }
    }
    cases
}

/// Cases whose ED 2 makes the replay differ from VTE by design (VTE scrolls
/// the cleared screen into history); for those only the replay's lines must
/// be a suffix of VTE's.
fn uses_ed2(bytes: &[u8]) -> bool {
    bytes.windows(4).any(|w| w == b"\x1b[2J")
}

/// Differential check against real libvte 0.76 through
/// tests/fixtures/screen_replay/vte_export.py. Needs python3-gi with Vte 3.91
/// and a display: run it through the headless wrapper, e.g.
/// `headless-gtk.sh cargo test --lib screen_replay::tests::vte_differential_matches_real_vte -- --ignored --exact`.
/// One libvte input: bytes, starting cols and rows, and resizes
/// `(byte offset, cols, rows)`.
type VteInput<'a> = (&'a [u8], usize, usize, &'a [(usize, usize, usize)]);

/// Feeds each `(bytes, cols, rows, resizes)` to a real libvte through
/// vte_export.py and returns its text exports in order.
fn vte_exports(tag: &str, inputs: &[VteInput<'_>]) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!("screen-replay-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut manifest = String::new();
    for (i, (bytes, cols, rows, resizes)) in inputs.iter().enumerate() {
        let path = dir.join(format!("case{i}.bin"));
        std::fs::write(&path, bytes).unwrap();
        let _ = write!(manifest, "{} {cols} {rows}", path.display());
        for (off, c, r) in *resizes {
            let _ = write!(manifest, " {off}:{c}:{r}");
        }
        manifest.push('\n');
    }
    let manifest_path = dir.join("manifest");
    std::fs::write(&manifest_path, manifest).unwrap();
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/screen_replay/vte_export.py"
    );
    let output = std::process::Command::new("python3")
        .arg(script)
        .arg("--batch")
        .arg(&manifest_path)
        .output()
        .expect("run python3");
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        output.status.success(),
        "vte_export.py failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut rest = &output.stdout[..];
    let mut exports = Vec::new();
    for _ in inputs {
        let newline = rest.iter().position(|&b| b == b'\n').unwrap();
        let len: usize = std::str::from_utf8(&rest[..newline])
            .unwrap()
            .parse()
            .unwrap();
        exports.push(String::from_utf8_lossy(&rest[newline + 1..newline + 1 + len]).into_owned());
        rest = &rest[newline + 1 + len..];
    }
    exports
}

/// Differential check against real libvte 0.76 through
/// tests/fixtures/screen_replay/vte_export.py. Needs python3-gi with Vte 3.91
/// and a display: run it through the headless wrapper, e.g.
/// `headless-gtk.sh cargo test --lib screen_replay::tests::vte_differential_matches_real_vte -- --ignored --exact`.
#[test]
#[ignore]
fn vte_differential_matches_real_vte() {
    let cases = differential_cases();
    let inputs: Vec<_> = cases
        .iter()
        .map(|case| {
            // Every capture with resizes started at ptycap.py's default 120x40.
            let (cols, rows) = if case.resizes.is_empty() {
                (case.cols, case.rows)
            } else {
                (120, 40)
            };
            (&case.bytes[..], cols, rows, &case.resizes[..])
        })
        .collect();
    let exports = vte_exports("diff", &inputs);
    let mut failures = Vec::new();
    for (case, vte) in cases.iter().zip(&exports) {
        let ours = normalise(&plain(case.cols, case.rows, &case.bytes));
        let theirs = normalise(vte);
        let ok = if uses_ed2(&case.bytes) {
            theirs.ends_with(&ours)
        } else {
            theirs == ours
        };
        if !ok {
            let at = ours
                .iter()
                .zip(&theirs)
                .position(|(a, b)| a != b)
                .unwrap_or(ours.len().min(theirs.len()));
            failures.push(format!(
                "{}: {} vs {} lines, first difference at line {at}:\n  ours: {:?}\n  vte:  {:?}",
                case.name,
                ours.len(),
                theirs.len(),
                ours.get(at),
                theirs.get(at)
            ));
        } else {
            eprintln!("{}: {} lines match", case.name, ours.len());
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The card side: `to_ansi` fed to a real libvte of the replay's width must
/// export the same logical lines as `to_plain` (soft wraps rejoined, so the
/// card can reflow). Tabs VTE could not store as tabs come back as spaces, so
/// whitespace runs are compared collapsed. Same wrapper as above.
#[test]
#[ignore]
fn to_ansi_round_trips_through_real_vte() {
    let cases = differential_cases();
    let replays: Vec<Replay> = cases
        .iter()
        .map(|case| replay(case.cols, case.rows, &case.bytes))
        .collect();
    let ansi: Vec<String> = replays.iter().map(Replay::to_ansi).collect();
    let inputs: Vec<_> = cases
        .iter()
        .zip(&ansi)
        .map(|(case, ansi)| (ansi.as_bytes(), case.cols, case.rows, &[][..]))
        .collect();
    let exports = vte_exports("ansi", &inputs);
    let collapse = |lines: Vec<String>| -> Vec<String> {
        lines
            .into_iter()
            .map(|l| {
                l.split([' ', '\t'])
                    .filter(|w| !w.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect()
    };
    let mut failures = Vec::new();
    for ((case, out), vte) in cases.iter().zip(&replays).zip(&exports) {
        let ours = collapse(normalise(&out.to_plain()));
        let theirs = collapse(normalise(vte));
        if ours != theirs {
            failures.push(format!(
                "{}:\n  ours: {ours:?}\n  vte:  {theirs:?}",
                case.name
            ));
        } else {
            eprintln!("{}: {} lines match", case.name, ours.len());
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
