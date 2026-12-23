use jterm_engine::terminal::Terminal;
use std::collections::BTreeMap;
use unicode_width::UnicodeWidthChar;

const EMOJI_18: &str = include_str!("fixtures/emoji18.txt");

fn terminal(rows: usize, cols: usize) -> Terminal {
    let mut term = Terminal::new(rows, cols).unwrap();
    term.enable_grapheme_clusters();
    term
}

fn sequences() -> impl Iterator<Item = (&'static str, &'static str)> {
    EMOJI_18
        .lines()
        .filter(|line| !line.starts_with('#'))
        .flat_map(|line| {
            let (status, entries) = line.split_once(' ').unwrap();
            entries
                .split_ascii_whitespace()
                .map(move |entry| (status, entry))
        })
}

#[test]
fn emoji_18_complete_and_bytewise_keep_the_sequence_and_advance() {
    // Isolate each entry so standalone modifiers cannot join a previous glyph.
    for fragmented in [false, true] {
        let mut term = terminal(2, 8);
        let mut counts = BTreeMap::new();
        for (status, sequence) in sequences() {
            *counts.entry(status).or_insert(0) += 1;
            let mut scalars = sequence.chars();
            let base = scalars.next().unwrap();
            let cluster = (!scalars.as_str().is_empty()).then_some(sequence);
            // Bare text-presentation symbols keep scalar width, and a
            // keycap without VS16 retains this profile's narrow base.
            let width = match (status, scalars.next()) {
                ("unqualified", None) => base.width().unwrap(),
                ("unqualified", Some('\u{20e3}')) => 1,
                _ => 2,
            };
            let packet = format!("\x1b[H\x1b[K{sequence}!");
            let chunk = if fragmented { 1 } else { packet.len() };
            for bytes in packet.as_bytes().chunks(chunk) {
                term.feed(bytes).unwrap();
            }
            let frame = term.frame().unwrap();
            let row = &frame.rows()[0].cells;
            assert_eq!(row[0].character, base, "{sequence:?}");
            assert_eq!(frame.cluster_text(0, 0), cluster, "{sequence:?}");
            let span = frame.row_graphemes(0).next().unwrap();
            assert_eq!(span.text(), sequence);
            assert_eq!(span.cells.len(), width, "{sequence:?}");
            assert_eq!(row[0].flags.wide(), width == 2, "{sequence:?}");
            assert_eq!(row[1].flags.wide_continuation(), width == 2, "{sequence:?}");
            assert_eq!(frame.cluster_text(0, 1), None);
            assert_eq!(row[width].character, '!', "{sequence:?}");
            assert_eq!(
                frame.cursor().paint_position(),
                (0, width + 1),
                "{sequence:?}"
            );
            assert_eq!(term.unsupported_count(), 0, "{sequence:?}");
        }
        assert_eq!(
            counts,
            BTreeMap::from([
                ("fully-qualified", 3963),
                ("component", 9),
                ("minimally-qualified", 1029),
                ("unqualified", 243),
            ])
        );
    }
}

#[test]
fn unqualified_zwj_waits_for_a_known_pair_and_preserves_input_bytes() {
    for narrow in [
        "❤\u{200d}",
        "❤\u{fe0e}\u{200d}🔥",
        "❤\u{200d}❤",
        "🏳\u{200d}🐱",
    ] {
        let mut term = terminal(1, 4);
        term.feed(narrow.as_bytes()).unwrap();
        let frame = term.frame().unwrap();
        assert_eq!(frame.cluster_text(0, 0), Some(narrow));
        assert_eq!(frame.cursor().col, 1);
    }

    for (_, sequence) in
        sequences().filter(|(s, text)| *s == "unqualified" && text.contains('\u{200d}'))
    {
        let mut term = terminal(1, 4);
        term.feed(b"abcX\x1b[4G").unwrap();
        for byte in sequence.bytes() {
            term.feed(&[byte]).unwrap();
        }
        term.feed(b"\x1b[b").unwrap();
        let frame = term.frame().unwrap();
        assert_eq!(frame.cluster_text(0, 0), Some(sequence));
        assert_eq!(frame.cluster_text(0, 2), Some(sequence));
        assert!(frame.cursor().pending_wrap);
        let mut copied = Vec::new();
        term.write_retained_text(&mut copied).unwrap();
        assert_eq!(copied, format!("abcX{sequence}{sequence}").as_bytes());

        let mut clipped = terminal(2, 1);
        clipped.enable_primary_reflow();
        clipped.feed(sequence.as_bytes()).unwrap();
        clipped.resize(2, 4).unwrap();
        let restored = clipped.frame().unwrap();
        assert_eq!(restored.cluster_text(0, 0), Some(sequence));
        assert!(restored.rows()[0].cells[1].flags.wide_continuation());
    }
}

#[test]
fn renderer_sees_the_same_physical_spans_in_live_and_archived_rows() {
    fn check<'a>(mut spans: impl Iterator<Item = jterm_engine::frame::CellGrapheme<'a>>) {
        for (column, width, text) in [
            (0, 1, "A"),
            (1, 1, "e\u{301}"),
            (2, 2, "界"),
            (4, 2, "👩🏽‍💻"),
            (6, 2, "🇨🇦"),
            (8, 1, " "),
        ] {
            let span = spans.next().unwrap();
            assert_eq!(
                (span.column, span.cells.len(), span.text()),
                (column, width, text)
            );
            assert_eq!(span.cells[0].character, text.chars().next().unwrap());
            assert!(!span.cells[0].flags.wide_continuation());
        }
        assert!(spans.next().is_none());
    }
    let mut term = terminal(1, 9);
    term.feed("Ae\u{301}界👩🏽‍💻🇨🇦 ".as_bytes()).unwrap();
    let frame = term.frame().unwrap();
    term.feed(b"\r\n").unwrap();
    let page = term.history_page(0, 1).unwrap();
    check(frame.row_graphemes(0));
    check(page.row_graphemes(0));
    assert_eq!(frame.row_graphemes(1).count(), 0);
    assert_eq!(page.row_graphemes(usize::MAX).count(), 0);
    let layout = term.history_layout().unwrap();
    let mut visited = 0;
    term.visit_projected_history_text_rows(&layout, 0, 1, |row| {
        check(row.into_graphemes());
        visited += 1;
        true
    })
    .unwrap();
    assert_eq!(visited, 1);
}
