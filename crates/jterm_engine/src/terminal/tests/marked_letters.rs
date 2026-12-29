use super::*;

fn prepared(cols: usize) -> Terminal {
    let mut t = Terminal::new(3, cols).unwrap();
    t.enable_grapheme_clusters();
    t.enable_primary_reflow();
    t.enable_underline_colors();
    t.enable_hyperlinks(|_, _| true);
    t.observe_command_blocks();
    t.set_history_row_limit(12);
    t.feed(b"\x1b[3;1H\r\n\x1b[4;58;5;47;32m").unwrap();
    t
}

#[test]
fn marked_letters_leave_the_final_cluster_open() {
    let mut fast = prepared(8);
    let mut slow = prepared(8);
    let now = Instant::now();
    fast.feed("a\u{301}".as_bytes()).unwrap();
    let span = "b\u{300}c\u{301}\u{302}D\u{34f}\u{36f}\u{327}";
    assert_eq!(fast.try_print_marked_letters::<false>(span), span.len());
    slow.vt.parser.set_ascii_batching(false);
    ordinary_feed(&mut slow, format!("a\u{301}{span}").as_bytes(), now);
    let held = fast.frame().unwrap();
    assert_eq!(held.cluster_text(2, 3), Some("D\u{34f}\u{36f}\u{327}"));
    assert_batch_state(&fast, &slow);
    let more = "\u{301}\x1b[3b\x1b[6n\r\n".as_bytes();
    let reply = ordinary_feed(&mut slow, more, now);
    assert_eq!(fast.feed_at(more, now).unwrap(), reply.bytes);
    assert_batch_state(&fast, &slow);
    assert_eq!(held.cluster_text(2, 3), Some("D\u{34f}\u{36f}\u{327}"));
}

#[test]
fn marked_letters_match_scalar_at_every_utf8_split_and_margin() {
    let now = Instant::now();
    let body = "A\u{301}b\u{33f}c\u{340}D\u{36f}e\u{30a}\u{301}q\u{328}\u{302}\u{321}";
    let stream = format!(
        "{body}\u{301}\u{1ab0}\x1b[2b\x1b[6n\r\n{body}♥\u{fe0f}界\r\n{body}\x1b[m\r\nend\r\n"
    );
    for cols in [3, 6, 7, 40] {
        for split in 0..=stream.len() {
            let (mut a, mut b) = (prepared(cols), prepared(cols));
            b.vt.parser.set_ascii_batching(false);
            let (head, tail) = stream.as_bytes().split_at(split);
            for part in [head, tail] {
                let replies = ordinary_feed(&mut b, part, now);
                assert_eq!(a.feed_at(part, now).unwrap(), replies.bytes);
                assert_batch_state(&a, &b);
                assert_eq!(
                    a.frame().unwrap().retained_delivery_bytes(),
                    b.frame().unwrap().retained_delivery_bytes(),
                    "split {split}"
                );
            }
        }
    }
}

#[test]
fn marked_letter_runs_match_scalar_in_large_and_interrupted_rows() {
    let now = Instant::now();
    let mut input = Vec::new();
    for n in [2usize, 7, 31, 32, 33, 34, 63, 64, 65, 127, 128] {
        for i in 0..n {
            input.push(b'a' + (i % 26) as u8);
            for j in 0..1 + i % 3 {
                let mark = char::from_u32(0x300 + ((i * 19 + j) % 112) as u32).unwrap();
                input.extend_from_slice(mark.encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
        input.extend_from_slice(b"\x1b[2b\r\n");
    }
    for prefix in [
        "",
        "\x1b[4h",
        "\x1b[?7l",
        "\x1b[?69h\x1b[4;44s\x1b[3;4H",
        "\x1b[3;8H👨‍💻 old\x1b[3;1H",
        "\x1b]8;;https://example.org/\x07",
    ] {
        let (mut a, mut b) = (prepared(72), prepared(72));
        a.feed(prefix.as_bytes()).unwrap();
        b.feed(prefix.as_bytes()).unwrap();
        b.vt.parser.set_ascii_batching(false);
        for part in input.chunks(401) {
            let reply = ordinary_feed(&mut b, part, now);
            assert_eq!(a.feed_at(part, now).unwrap(), reply.bytes);
            assert_batch_state(&a, &b);
        }
    }
}

#[test]
fn marked_letters_replace_sparse_and_shared_annotations_without_losing_the_suffix() {
    let now = Instant::now();
    let mark = "\u{301}";
    for count in [1, 2, 3, 4, 6, 15, 31, 32] {
        let accented = format!("Q{}", mark.repeat(count));
        let repaint = format!(
            "\x1b[3;2H\x1b[1;38;2;45;67;89m{}\x1b[6n\x1b[2b",
            accented.repeat(13)
        );
        for old in ["q\u{301}x", "a\u{300}", "界👩\u{200d}💻", "x"] {
            let (mut fast, mut scalar) = (prepared(64), prepared(64));
            let seed = format!("{}\x1b[3;53Hz\u{302}", old.repeat(10));
            for t in [&mut fast, &mut scalar] {
                t.feed(seed.as_bytes()).unwrap();
            }
            scalar.vt.parser.set_ascii_batching(false);
            let held = fast.frame().unwrap();
            for bytes in [repaint.as_bytes(), b"\r\n\r\n\r\n"] {
                let reply = ordinary_feed(&mut scalar, bytes, now);
                assert_eq!(fast.feed_at(bytes, now).unwrap(), reply.bytes);
                assert_batch_state(&fast, &scalar);
                assert_eq!(
                    fast.frame().unwrap().retained_delivery_bytes(),
                    scalar.frame().unwrap().retained_delivery_bytes()
                );
            }
            assert_eq!(held.cluster_text(2, 52), Some("z\u{302}"));
            assert_eq!(
                fast.history
                    .back()
                    .unwrap()
                    .row_annotations()
                    .unwrap()
                    .text(52),
                Some("z\u{302}")
            );
        }
    }
}

#[test]
fn marked_letters_do_not_consume_a_prefix_that_needs_budget_recovery() {
    let now = Instant::now();
    let setup = || {
        let mut t = Terminal::new(2, 64).unwrap();
        t.enable_grapheme_clusters();
        fill_cluster_budget_except_first_cells(&mut t);
        t
    };
    let (mut fast, mut scalar) = (setup(), setup());
    scalar.vt.parser.set_ascii_batching(false);
    let text = "a\u{301}b\u{302}\u{303}\u{304}c\u{301}d\u{301}\x1b[2b\x1b[6n";
    let reply = ordinary_feed(&mut scalar, text.as_bytes(), now);
    assert_eq!(fast.feed_at(text.as_bytes(), now).unwrap(), reply.bytes);
    assert_batch_state(&fast, &scalar);
    assert_eq!(
        fast.frame().unwrap().retained_delivery_bytes(),
        scalar.frame().unwrap().retained_delivery_bytes()
    );
}

#[test]
fn marked_letters_keep_plain_gaps_and_leave_trailing_ascii_unconsumed() {
    let mut terminal = prepared(40);
    terminal.feed("a\u{301}".as_bytes()).unwrap();
    let prefix = " bc\u{327} 2!n\u{303}\u{301}";
    let text = format!("{prefix} plain 7\u{fe0f}\u{20e3}");
    assert_eq!(
        terminal.try_print_marked_letters::<true>(&text),
        prefix.len()
    );
    let held = terminal.frame().unwrap();
    for col in 0..8 {
        let expected = match col {
            0 => Some("a\u{301}"),
            3 => Some("c\u{327}"),
            7 => Some("n\u{303}\u{301}"),
            _ => None,
        };
        assert_eq!(held.cluster_text(2, col), expected);
    }
    terminal.feed("\u{308}".as_bytes()).unwrap();
    assert_eq!(
        terminal.frame().unwrap().cluster_text(2, 7),
        Some("n\u{303}\u{301}\u{308}")
    );
    assert_eq!(held.cluster_text(2, 7), Some("n\u{303}\u{301}"));

    // An old mark in a gap would change intermediate annotation counts.
    terminal.feed("\ra\u{301}".as_bytes()).unwrap();
    let before = terminal.frame().unwrap();
    assert_eq!(terminal.try_print_marked_letters::<true>(prefix), 0);
    assert_eq!(terminal.frame().unwrap(), before);
}

#[test]
fn spaced_marked_letters_keep_cluster_and_keycap_boundaries_across_batches() {
    let now = Instant::now();
    let max_marks = (MAX_CLUSTER_BYTES - 1) / 2;
    for columns in [31, 32, 33] {
        // The batch starts after the marked 'a'. Put 'z' on either side
        // of the 32-column limit and a provisional keycap at the margin.
        for marks in [max_marks, max_marks + 1] {
            let gap = " ".repeat(columns - 5);
            let suffix = "\u{308}".repeat(marks);
            let head = format!("a\u{301} b\u{300} c\u{301}{gap}z{suffix}7");
            let tail = "\u{fe0f}\u{20e3}\x1b[2b\x1b[6n";
            let (mut fast, mut scalar) = (prepared(columns + 2), prepared(columns + 2));
            scalar.vt.parser.set_ascii_batching(false);
            for part in [head.as_bytes(), tail.as_bytes()] {
                let reply = ordinary_feed(&mut scalar, part, now);
                assert_eq!(
                    fast.feed_at(part, now).unwrap(),
                    reply.bytes,
                    "columns={columns} marks={marks}"
                );
                assert_batch_state(&fast, &scalar);
            }
        }
    }
}

#[test]
fn spaced_marked_letters_match_scalar_at_all_splits() {
    let now = Instant::now();
    let text = concat!(
        "Cafe\u{301} de\u{301}ja\u{300} re\u{301}serve\u{301}!\x1b[2b\x1b[6n\r\n",
        "e\u{301} #x\u{306} 7*a\u{308}\u{301}\u{1ab0} 7\u{fe0f}\u{20e3}界\r\n",
        "a\u{301} b\u{32e} c\u{301} 1\u{301} d\u{301} e\u{301} f\u{301}\r\n",
        "\x1b[3;1H界界界界\rA\u{301}  b\u{301} c\u{301}\x1b[6n\r\n"
    );
    for cols in [6, 13, 40] {
        for split in 0..=text.len() {
            let (mut fast, mut scalar) = (prepared(cols), prepared(cols));
            scalar.vt.parser.set_ascii_batching(false);
            let (head, tail) = text.as_bytes().split_at(split);
            for part in [head, tail] {
                let reply = ordinary_feed(&mut scalar, part, now);
                assert_eq!(
                    fast.feed_at(part, now).unwrap(),
                    reply.bytes,
                    "split {split}"
                );
                assert_batch_state(&fast, &scalar);
                assert_eq!(
                    fast.frame().unwrap().retained_delivery_bytes(),
                    scalar.frame().unwrap().retained_delivery_bytes()
                );
            }
        }
    }
}
