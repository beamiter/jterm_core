#[test]
fn stress_similar_rows_differential() {
    let templates = [
        "界 e\u{301} 🙂 worker loaded archives and wrote record 0123 to stdout 4\r\n",
        "é.worker loaded archives and wrote record 0123 to stdout.12345\r\n",
        "│── worker loaded archives and wrote record 0123 to stdout 7\r\n",
        "1234 \x1b[31mworker\x1b[m loaded archives and wrote record 0123.\r\n",
        "1234 \x1b[31m界\u{fe0f} e\u{301} worker\x1b[m loaded archives and wrote 0123.\r\n",
        "1234 \x1b[31m1\u{fe0f}\u{20e3} keycap \x1b[m worker loaded archives 0123.\r\n",
        "1234 \x1b[31mvalue \x1b[m worker loaded archives and wrote record 0123*#1\r\n",
        "1234 \x1b[31mvalue \x1b[m worker loaded archives and wrote record 0123 \u{600}a\r\n",
        "\x1b[38;2;51;122;173m0001 worker loaded archives and wrote record 0123 to stdout.\x1b[m\r\n",
        "\x1b[38;2;51;122;173m0001 worker 界 e\u{301} 🙂 wrote record 0123 to stdout.\x1b[m\r\n",
        "\x1b[38;2;51;122;173m0001 e\u{301} loading\x1b[m\x1b[31m 0123 archives.\x1b[m\r\n",
        "\x1b[38;2;51;122;173m0001 worker loaded\x1b[48;2;17;26;255m archives and wrote 0123.\x1b[m\r\n",
        "\x1b[38;2;51;122;173m0001 worker loaded\x1b[58;2;17;26;255m archives and wrote 0123.\x1b[m\r\n",
        "\x1b[38;2;51;122;173m0001 worker loaded\x1b[8m archives and wrote 0123.\x1b[m\r\n",
    ];
    let follow = [
        "\x1b[6n\x1b[b\r\n",
        "\x1b[2;4H\x1b[2X\x1b[2@\x1b[3P\x1b[6n",
        "\x1b[2;4H\x1b[31m界\x1b[m\r\nnext\r\n\x1b[6n",
        "\x1b[2;4H\u{301}\u{fe0f}\r\n\x1b[6n",
        "\x1b[2;1H\x1b[K\x1b[2J\x1b[6n",
        "\x1b[?1049h界\x1b[?1049l\x1b[6n",
    ];
    let mut rng = 392038123u64;
    fn next(rng: &mut u64) -> usize {
        *rng ^= *rng << 13;
        *rng ^= *rng >> 7;
        *rng ^= *rng << 17;
        *rng as usize
    }
    for case in 0..18000 {
        let rows = [3, 4, 9, 40][next(&mut rng) % 4];
        let cols = [32, 64, 80, 120][next(&mut rng) % 4];
        let history = [0, 2, 64][next(&mut rng) % 3];
        let template = templates[next(&mut rng) % templates.len()].as_bytes();
        let mut bytes = Vec::new();
        for _ in 0..2 + next(&mut rng) % 44 {
            let mut line = template.to_vec();
            for _ in 0..next(&mut rng) % 5 {
                let index = next(&mut rng) % line.len();
                let values = b"abc012 *#\r\n\x1b\xff\x80";
                line[index] = values[next(&mut rng) % values.len()];
            }
            bytes.extend(line);
        }
        bytes.extend_from_slice(follow[next(&mut rng) % follow.len()].as_bytes());
        let setup = || {
            let mut t = Terminal::new(rows, cols).unwrap();
            t.enable_grapheme_clusters();
            t.enable_underline_colors();
            if case % 2 == 0 {
                t.enable_primary_reflow();
            }
            if case % 3 == 0 {
                t.observe_command_blocks();
            }
            t.track_transcript_rows();
            t.set_history_row_limit(history);
            t.feed(format!("\x1b[{rows}H").as_bytes()).unwrap();
            t
        };
        let (mut a, mut b) = (setup(), setup());
        b.vt.parser.set_ascii_batching(false);
        let now = Instant::now();
        let chunks = if case % 2 == 0 {
            usize::MAX
        } else {
            1 + next(&mut rng) % bytes.len()
        };
        for chunk in bytes.chunks(chunks) {
            let expected = ordinary_feed(&mut b, chunk, now);
            assert_eq!(a.feed_at(chunk, now).unwrap(), expected.bytes);
            assert_eq!(
                a.frame().unwrap(),
                b.frame().unwrap(),
                "case {case}, bytes {bytes:?}"
            );
            assert_eq!(a.history_extent(), b.history_extent());
            assert_eq!(a.transcript_cursor(), b.transcript_cursor());
            for (x, y) in a.history.iter().zip(b.history.iter()) {
                assert_eq!(x.decompress(), y.decompress(), "case {case}");
                assert_eq!(x.raw_row_id(), y.raw_row_id());
            }
            assert_eq!(a.vt.screen.current_fg, b.vt.screen.current_fg);
            assert_eq!(a.vt.screen.current_bg, b.vt.screen.current_bg);
            assert_eq!(a.vt.screen.current_flags, b.vt.screen.current_flags);
            assert_eq!(a.vt.screen.last_printed_char, b.vt.screen.last_printed_char);
            assert_eq!(a.unsupported_events(), b.unsupported_events());
        }
        for width in [11, 80] {
            a.resize(5, width).unwrap();
            b.resize(5, width).unwrap();
            assert_eq!(a.frame().unwrap(), b.frame().unwrap(), "resize case {case}");
        }
    }
}

#[test]
fn stress_similar_rows_hit_and_every_split() {
    let input = concat!(
        "\x1b[38;2;51;122;173m0001 worker loaded 界 e\u{301} 🙂 and wrote 0123.\x1b[m\r\n",
        "\x1b[38;2;51;122;173m0002 worker loaded 界 e\u{301} 🙂 and wrote 0124.\x1b[m\r\n",
        "\x1b[38;2;51;122;173m0003 worker loaded 界 e\u{301} 🙂 and wrote 0125.\x1b[m\r\n",
        "\x1b[38;2;51;122;173m0004 worker loaded 界 e\u{301} 🙂 and wrote 0126.\x1b[m\r\n",
        "\x1b[6n\x1b[2b\x1b[3;8H\x1b[2X\x1b[2@界\x1b[2P\r\n\x1b[6n"
    )
    .as_bytes();
    let setup = |observe: bool| {
        let mut t = Terminal::new(9, 80).unwrap();
        t.enable_grapheme_clusters();
        t.enable_primary_reflow();
        t.enable_underline_colors();
        t.track_transcript_rows();
        t.set_history_row_limit(20);
        if observe {
            t.observe_command_blocks();
        }
        t.feed(b"\x1b[9H").unwrap();
        t
    };
    let mut witness = setup(false);
    let len = witness.try_similar_rows(input, 0, None);
    assert_eq!(
        len,
        input
            .iter()
            .enumerate()
            .filter(|(_, x)| **x == b'\n')
            .nth(3)
            .unwrap()
            .0
            + 1
    );
    let now = Instant::now();
    for observe in [false, true] {
        for split in 0..=input.len() {
            let (mut a, mut b) = (setup(observe), setup(observe));
            b.vt.parser.set_ascii_batching(false);
            for chunk in [&input[..split], &input[split..]] {
                let expected = ordinary_feed(&mut b, chunk, now);
                assert_eq!(a.feed_at(chunk, now).unwrap(), expected.bytes);
                assert_eq!(a.frame().unwrap(), b.frame().unwrap(), "split {split}");
                assert_eq!(a.history_retained_bytes(), b.history_retained_bytes());
                assert_eq!(a.transcript_cursor(), b.transcript_cursor());
                for (x, y) in a.history.iter().zip(b.history.iter()) {
                    assert_eq!(x.decompress(), y.decompress());
                    assert_eq!(x.raw_row_id(), y.raw_row_id());
                }
            }
            for width in [12, 80] {
                a.resize(6, width).unwrap();
                b.resize(6, width).unwrap();
                assert_eq!(a.frame().unwrap(), b.frame().unwrap());
            }
        }
    }
}

#[test]
fn stress_every_printable_substitution() {
    let templates = [
        "界 e\u{301} 🙂 worker loaded archives and wrote record 0123 to stdout 4\r\n",
        "é.worker loaded archives and wrote record 0123 to stdout.12345\r\n",
        "│── worker loaded archives and wrote record 0123 to stdout 7\r\n",
        "1234 \x1b[31mworker\x1b[m loaded archives and wrote record 0123.\r\n",
        "1234 \x1b[31m界\u{fe0f} e\u{301} worker\x1b[m loaded archives and wrote 0123.\r\n",
        "1234 \x1b[31m1\u{fe0f}\u{20e3} keycap \x1b[m worker loaded archives 0123.\r\n",
        "1234 \x1b[31mvalue \x1b[m worker loaded archives and wrote record 0123*#1\r\n",
        "1234 \x1b[31mvalue \x1b[m worker loaded archives and wrote record 0123 \u{600}a\r\n",
        "\x1b[38;2;51;122;173m0001 worker loaded archives and wrote record 0123 to stdout.\x1b[m\r\n",
        "\x1b[38;2;51;122;173m0001 worker 界 e\u{301} 🙂 wrote record 0123 to stdout.\x1b[m\r\n",
        "\x1b[38;2;51;122;173m0001 worker value_123\x1b[m\x1b[1;48;2;255;17;20m changed_123 界 value_234.\x1b[m\r\n",
    ];
    let now = Instant::now();
    for template in templates {
        let raw = template.as_bytes();
        for position in 0..raw.len() {
            for replacement in 33..=126 {
                let mut altered = raw.to_vec();
                altered[position] = replacement;
                let data = [raw, altered.as_slice(), raw, b"\x1b[6n"].concat();
                let setup = || {
                    let mut t = Terminal::new(9, 120).unwrap();
                    t.enable_grapheme_clusters();
                    t.enable_primary_reflow();
                    t.enable_underline_colors();
                    t.set_history_row_limit(4);
                    t.feed(b"\x1b[9H").unwrap();
                    t
                };
                let (mut a, mut b) = (setup(), setup());
                b.vt.parser.set_ascii_batching(false);
                let expected = ordinary_feed(&mut b, &data, now);
                assert_eq!(a.feed_at(&data, now).unwrap(), expected.bytes);
                assert_eq!(
                    a.frame().unwrap(),
                    b.frame().unwrap(),
                    "pos {position} to {replacement}, template {template:?}"
                );
                for (x, y) in a.history.iter().zip(b.history.iter()) {
                    assert_eq!(x.decompress(), y.decompress());
                }
                let (x, y) = (a.history_page(0, 9).unwrap(), b.history_page(0, 9).unwrap());
                assert_eq!(x.text, y.text);
                assert_eq!(x.copy_offsets_utf16(), y.copy_offsets_utf16());
            }
        }
    }
}
