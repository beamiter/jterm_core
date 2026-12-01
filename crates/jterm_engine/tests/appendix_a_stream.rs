//! Handwritten Appendix A Hosted-state oracle, independent of a parser run.
use std::time::Instant;

use jterm_engine::{colors::TerminalDefaultColors, frame::Screen, terminal::Terminal, Color};

const TARGET: &str = "https://example.test/appendix-a";
const PRIMARY: &[u8] = b"one\r\ntwo\r\nsame\r\n";
const ALTERNATE: &[u8] = b"\x1b[?1049h\x1b[?25l\x1b[?2004h\x1b[He\xcc\x81\x1b[31m\x1b]8;;https://example.test/appendix-a\x07\xe7\x95\x8c\x1b]8;;\x1b\\\x1b[0m\x1b[6n\x1bP$qr\x1b\\\x1b_Gcancel\x18\x1b[2;1HABCDEFGH";
const RESTORE: &[u8] = b"\x1b[6n\x1b[?25h\x1b[?2004l\x1b[?1049lZ\x1b[6n";
const ALT_REPLY: &[u8] = b"\x1b[1;4R\x1bP1$r1;3r\x1b\\";
const RESTORE_REPLY: &[u8] = b"\x1b[2;8R\x1b[3;2R";

fn terminal() -> Terminal {
    let mut terminal = Terminal::new(3, 8).unwrap();
    terminal.enable_grapheme_clusters();
    terminal.enable_hyperlinks(|_, uri| uri == TARGET);
    terminal
}

fn feed(terminal: &mut Terminal, bytes: &[u8], cuts: &[usize], now: Instant) -> Vec<u8> {
    let mut replies = Vec::new();
    let mut start = 0;
    for end in cuts.iter().copied().chain(std::iter::once(bytes.len())) {
        replies.extend(terminal.feed_at(&bytes[start..end], now).unwrap());
        start = end;
    }
    replies
}

fn assert_primary(terminal: &Terminal, final_state: bool) {
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.stamp().screen, Screen::Primary);
    assert!(frame.cursor().visible);
    assert!(!frame.cursor().pending_wrap);
    assert_eq!(frame.cursor().row, 2);
    assert_eq!(frame.cursor().col, usize::from(final_state));
    assert!(!terminal.bracketed_paste_active());
    let lines: Vec<String> = frame
        .rows()
        .iter()
        .map(|row| row.cells.iter().map(|cell| cell.character).collect())
        .collect();
    assert_eq!(
        lines,
        [
            "two     ",
            "same    ",
            if final_state { "Z       " } else { "        " }
        ]
    );
    assert_eq!(terminal.history_extent(), 0..1);
    assert_eq!(terminal.history_page(0, 1).unwrap().text, "one");
}

fn assert_alternate(terminal: &Terminal) {
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.stamp().screen, Screen::Alternate);
    assert!(!frame.cursor().visible);
    assert!(frame.cursor().pending_wrap);
    assert_eq!((frame.cursor().row, frame.cursor().col), (1, 7));
    assert!(terminal.bracketed_paste_active());
    assert_eq!(frame.cluster_text(0, 0), Some("e\u{301}"));
    let wide = frame.rows()[0].cells[1];
    assert_eq!(wide.character, '界');
    assert_eq!(wide.foreground, Color::Red);
    assert!(frame.rows()[0].cells[2].flags.wide_continuation());
    assert_eq!(frame.hyperlink_target(wide.hyperlink_id), Some(TARGET));
}

#[test]
fn vt001_partitioned_hosted_stream_matches_handwritten_state_and_wire() {
    let now = Instant::now();
    let stream = [PRIMARY, ALTERNATE, RESTORE].concat();
    let expected_replies = [ALT_REPLY, RESTORE_REPLY].concat();
    let check = |cuts: &[usize]| {
        let mut terminal = terminal();
        assert_eq!(
            feed(&mut terminal, &stream, cuts, now),
            expected_replies,
            "{cuts:?}"
        );
        assert_primary(&terminal, true);
    };
    check(&[]);
    for cut in 0..=stream.len() {
        check(&[cut]);
    }
    check(&(0..=stream.len()).collect::<Vec<_>>());

    let mut seed = 0x4a54_4301u32;
    for _ in 0..64 {
        let mut cuts = Vec::new();
        let mut at = 0;
        while at < stream.len() {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            at = (at + 1 + (seed >> 24) as usize % 11).min(stream.len());
            cuts.push(at);
        }
        check(&cuts);
    }

    // Observe the live prefix states as well as the final restored screen.
    for split in 0..=ALTERNATE.len() {
        let mut terminal = terminal();
        assert!(feed(&mut terminal, PRIMARY, &[], now).is_empty());
        assert_primary(&terminal, false);
        assert_eq!(feed(&mut terminal, ALTERNATE, &[split], now), ALT_REPLY);
        assert_alternate(&terminal);
        assert_eq!(feed(&mut terminal, RESTORE, &[], now), RESTORE_REPLY);
        assert_primary(&terminal, true);
    }
}

#[test]
fn vt003_mixed_hosted_queries_keep_the_reply_order_and_effects() {
    let stream = b"\x1b[2;3H\x1b[6n\x1b[4;5H\x1b[6n\x1b]10;#112233\x07\x1b]10;?\x07\x1b[?7l\x1b[?7$p\x1b[?9999h\x1b[?7$p";
    let expected = b"\x1b[2;3R\x1b[4;5R\x1b]10;rgb:1111/2222/3333\x07\x1b[?7;2$y\x1b[?7;2$y";
    let now = Instant::now();
    for cut in 0..=stream.len() {
        let mut terminal = Terminal::new(5, 8).unwrap();
        terminal.set_color_defaults(TerminalDefaultColors::default());
        let before = terminal.frame().unwrap();
        assert_eq!(feed(&mut terminal, stream, &[cut], now), expected);
        let after = terminal.frame().unwrap();
        assert_eq!(before.rows(), after.rows());
        assert_eq!((after.cursor().row, after.cursor().col), (3, 4));
        assert_eq!(after.paint_colors().unwrap().dynamic_fg, Some((17, 34, 51)));
        assert_eq!(terminal.unsupported_count(), 1);
    }
}

#[test]
fn vt004_hosted_pending_wrap_and_origin_scroll_stay_inside_the_margins() {
    let mut terminal = Terminal::new(3, 5).unwrap();
    terminal.feed(b"ABCDE").unwrap();
    let cursor = terminal.frame().unwrap().cursor();
    assert_eq!((cursor.row, cursor.col, cursor.pending_wrap), (0, 4, true));
    terminal.feed(b"F").unwrap();
    let frame = terminal.frame().unwrap();
    assert_eq!(frame.rows()[1].cells[0].character, 'F');
    assert!(frame.rows()[0].wrapped);

    terminal.feed(b"\x1b[1;5HZ\rG").unwrap();
    let cursor = terminal.frame().unwrap().cursor();
    assert_eq!((cursor.row, cursor.col, cursor.pending_wrap), (0, 1, false));
    assert_eq!(terminal.visible_text(), "GBCDZ\nF    \n     ");
    terminal.feed(b"\x1b[1;5HQ\nR").unwrap();
    let cursor = terminal.frame().unwrap().cursor();
    assert_eq!((cursor.row, cursor.col, cursor.pending_wrap), (1, 4, true));
    assert_eq!(terminal.visible_text(), "GBCDQ\nF   R\n     ");
    terminal.feed(b"\x1b[3;2HT").unwrap();
    let cursor = terminal.frame().unwrap().cursor();
    assert_eq!((cursor.row, cursor.col, cursor.pending_wrap), (2, 2, false));
    assert_eq!(terminal.visible_text(), "GBCDQ\nF   R\n T   ");

    terminal.feed(b"\x1bcABCDE\x1b[?7lX").unwrap();
    let cursor = terminal.frame().unwrap().cursor();
    // Hosted retains the last-column flag while wrapping is disabled.
    assert_eq!((cursor.row, cursor.col, cursor.pending_wrap), (0, 4, true));
    assert_eq!(terminal.visible_text(), "ABCDX\n     \n     ");
    terminal.feed(b"\x1b[?7hY").unwrap();
    let cursor = terminal.frame().unwrap().cursor();
    assert_eq!((cursor.row, cursor.col, cursor.pending_wrap), (1, 1, false));
    assert_eq!(terminal.visible_text(), "ABCDX\nY    \n     ");

    assert_eq!(
        terminal
            .feed(b"\x1bcTOP\x1b[2;3r\x1b[?6h\x1b[2;1H12345\x1b[6n")
            .unwrap(),
        b"\x1b[2;5R"
    );
    let cursor = terminal.frame().unwrap().cursor();
    assert_eq!((cursor.row, cursor.col, cursor.pending_wrap), (2, 4, true));
    terminal.feed(b"Z").unwrap();
    assert_eq!(terminal.visible_text(), "TOP  \n12345\nZ    ");
    assert_eq!(terminal.history_rows(), 0);
}

#[test]
fn uni001_hosted_utf8_recovery_cannot_hide_or_invent_a_control_sequence() {
    let input = b"A\xc3\xa9\xe7\x95\x8c\xf0\x9f\x99\x82\xe2\x82\x1b[6n\x9b31mZ";
    let now = Instant::now();
    for cut in 0..=input.len() {
        let mut terminal = Terminal::new(3, 16).unwrap();
        assert_eq!(feed(&mut terminal, input, &[cut], now), b"\x1b[1;8R");
        let frame = terminal.frame().unwrap();
        let row = &frame.rows()[0].cells;
        assert_eq!(row[1].character, 'é');
        assert_eq!(row[2].character, '界');
        assert_eq!(row[4].character, '🙂');
        assert_eq!(
            row[6..12]
                .iter()
                .map(|cell| cell.character)
                .collect::<String>(),
            "��31mZ"
        );
        assert_eq!(row[11].foreground, Color::Default);
    }
}

#[test]
fn uni001_hosted_invalid_scalars_have_literal_replacements_at_every_split() {
    let input = b"\xc0\xaf|\xe0\x80\xaf|\xed\xa0\x80|\xf0\x80\x80\xaf|\x82|\xc2\x9bQ\x1b[6n";
    let now = Instant::now();
    for cut in 0..=input.len() {
        let mut terminal = Terminal::new(2, 32).unwrap();
        let replies = feed(&mut terminal, input, &[cut], now);
        let frame = terminal.frame().unwrap();
        let row = frame.rows()[0]
            .cells
            .iter()
            .map(|cell| cell.character)
            .collect::<String>();
        // An encoded U+009B occupies no Hosted cell and cannot start CSI.
        assert_eq!(row.trim_end(), "��|���|���|����|�|Q", "cut {cut}");
        assert_eq!(replies, b"\x1b[1;20R", "cut {cut}");
    }
}

#[test]
fn uni001_hosted_empty_final_feed_and_reset_do_not_leave_a_partial_character() {
    let now = Instant::now();
    for prefix in [b"\xc2".as_slice(), b"\xe2\x82", b"\xf0\x9f\x99"] {
        let mut terminal = Terminal::new(2, 12).unwrap();
        assert!(terminal.feed(b"OLD").unwrap().is_empty());
        for byte in prefix {
            assert!(terminal
                .feed(std::slice::from_ref(byte))
                .unwrap()
                .is_empty());
        }
        assert!(terminal.feed(b"").unwrap().is_empty());
        assert_eq!(
            terminal.visible_text().lines().next().unwrap().trim_end(),
            "OLD"
        );

        let reset = b"\x1bc\x82Z\x1b[6n";
        assert_eq!(
            feed(
                &mut terminal,
                reset,
                &(0..reset.len()).collect::<Vec<_>>(),
                now
            ),
            b"\x1b[1;3R"
        );
        assert_eq!(
            terminal.visible_text().lines().next().unwrap().trim_end(),
            "�Z"
        );
    }
}
