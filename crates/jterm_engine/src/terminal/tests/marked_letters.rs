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
    assert_eq!(fast.try_print_marked_letters(span), span.len());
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
