use jterm_engine::terminal::Terminal;

fn terminal(cols: usize, clusters: bool, tracked: bool) -> Terminal {
    let mut t = Terminal::new(4, cols).unwrap();
    t.enable_hyperlinks(|_, target| target.starts_with("https://example.test/"));
    if clusters {
        t.enable_grapheme_clusters();
    }
    if tracked {
        t.enable_underline_colors();
    }
    t.set_history_row_limit(16);
    t
}
fn same(a: &Terminal, b: &Terminal) {
    assert_eq!(a.unsupported_count(), b.unsupported_count());
    assert_eq!(a.history_extent(), b.history_extent());
    assert_eq!(a.history_retained_bytes(), b.history_retained_bytes());
    let (x, y) = (a.frame().unwrap(), b.frame().unwrap());
    assert_eq!(x.rows(), y.rows());
    assert_eq!(x.cursor(), y.cursor());
    assert_eq!(x.retained_delivery_bytes(), y.retained_delivery_bytes());
    assert_eq!(x.synthetic_wrap_gaps(), y.synthetic_wrap_gaps());
    for row in 0..x.rows().len() {
        assert_eq!(x.wrap_margin(row), y.wrap_margin(row));
        assert_eq!(
            x.synthetic_copy_suffix_start(row),
            y.synthetic_copy_suffix_start(row)
        );
        assert_eq!(x.underline_color_runs(row), y.underline_color_runs(row));
        for col in 0..x.cols() {
            assert_eq!(x.cluster_text(row, col), y.cluster_text(row, col));
        }
    }
    let (x, y) = (
        a.history_page(0, 16).unwrap(),
        b.history_page(0, 16).unwrap(),
    );
    assert_eq!(x.text, y.text);
    assert_eq!(x.retained_delivery_bytes(), y.retained_delivery_bytes());
    for row in 0..x.row_count {
        assert_eq!(x.row(row), y.row(row));
        assert_eq!(x.synthetic_margin_gap(row), y.synthetic_margin_gap(row));
        assert_eq!(
            x.synthetic_copy_suffix_start(row),
            y.synthetic_copy_suffix_start(row)
        );
        assert_eq!(x.underline_color_runs(row), y.underline_color_runs(row));
        for col in 0..32 {
            assert_eq!(x.cluster_text(row, col), y.cluster_text(row, col));
        }
    }
}
#[test]
fn wide_ascii_fusion_matches_byte_path_at_every_split_and_prefix() {
    let sequences = [
        "界 hello",
        "🙂 0000",
        "🙂 1234567890\u{fe0f}\u{20e3}Z",
        "界 1234\u{301}Z",
        "🙂 ab#\u{fe0f}\u{20e3}Z",
        "🙂 ab*\u{fe0f}\u{20e3}Z",
        "🙂 abc9\u{fe0e}Z",
        "👩\u{200d}💻 0000",
        "🙂 old 0286\";",
        "界 e\u{301} 🙂 old 0286\";",
        "🙂 ab\u{301}Z",
        "🙂 12\u{fe0f}\u{20e3}Z",
        "🙂 #\u{fe0f}\u{20e3}Z",
        "🙂\u{fe0e} abc",
        "⌚\u{fe0e} abc",
        "⌚ abc",
        "👩\u{200d}💻 abc",
        "🇨🇳 abc",
        "👍🏽 abc",
        "क्\u{200d}ष界 abc",
        "\u{600}🙂 abc",
        "界 hello\x1b[b",
        "🙂 hello\x1b[3b",
        "界 hello\x1b[?2027l🙂 old 2;",
    ];
    let setups = [
        "",
        "\x1b[1;38;2;51;122;173m",
        "\x1b[4:3;58:2::11:22:33m",
        "\x1b[?7l",
        "\x1b[4h",
        "\x1b[?69h\x1b[3;20s\x1b[1;3H",
        "e\u{301}界👩\u{200d}💻xxx\r",
        "界界界界\r\x1b[2C",
        "\x1b[H\x1b[3;4r\x1b[4;1H",
        "\x1b(0",
        "\x1b*0\x1bN",
        "\x1b[1\"q",
        "\x1b]8;;https://example.test/path\x1b\\",
    ];
    for cols in [12, 32] {
        for clusters in [false, true] {
            for tracked in [false, true] {
                for setup in setups {
                    for seq in sequences {
                        let raw = format!("{setup}{seq}\r\n");
                        for cut in 0..=raw.len() {
                            let mut reference = terminal(cols, clusters, tracked);
                            let mut reference_reply = Vec::new();
                            for byte in &raw.as_bytes()[..cut] {
                                reference_reply.extend(reference.feed(&[*byte]).unwrap());
                            }
                            let mut candidate = terminal(cols, clusters, tracked);
                            let mut reply = candidate.feed(&raw.as_bytes()[..cut]).unwrap();
                            assert_eq!(reply, reference_reply, "prefix {raw:?} cut{cut}");
                            same(&candidate, &reference);
                            for byte in &raw.as_bytes()[cut..] {
                                reference_reply.extend(reference.feed(&[*byte]).unwrap());
                            }
                            reply.extend(candidate.feed(&raw.as_bytes()[cut..]).unwrap());
                            assert_eq!(reply, reference_reply, "{raw:?} cut{cut}");
                            same(&candidate, &reference);
                        }
                    }
                }
            }
        }
    }
}
#[test]
fn wide_ascii_fusion_preserves_scrolling_and_physical_resize_metadata() {
    for physical in [false, true] {
        let mut a = terminal(32, true, true);
        let mut b = terminal(32, true, true);
        if physical {
            a.enable_physical_resize_history_backfill();
            b.enable_physical_resize_history_backfill();
        }
        for line in 0..48 {
            let raw =
                format!("\x1b[38;2;51;122;173m{line:04}界 e\u{301} 🙂 old 0286\";\x1b[0m\r\n");
            a.feed(raw.as_bytes()).unwrap();
            for byte in raw.as_bytes() {
                b.feed(&[*byte]).unwrap();
            }
            same(&a, &b);
            if line % 11 == 0 {
                for cols in [40, 24, 32] {
                    a.resize(4, cols).unwrap();
                    b.resize(4, cols).unwrap();
                    same(&a, &b);
                }
            }
        }
    }
}

#[test]
fn fixed_emoticon_route_preserves_hostile_split_boundaries() {
    let tails: &[&[u8]] = &[
        "A😐\u{fe0e} abc".as_bytes(),
        "A😀 abc".as_bytes(),
        "A🙏 abc".as_bytes(),
        "A🙂界 abc".as_bytes(),
        "A🙂🙂 abc".as_bytes(),
        "A🙂\u{fe0e} abc".as_bytes(),
        "A🙂\u{fe0f} abc".as_bytes(),
        "A🙂\u{1f3fb} abc".as_bytes(),
        "A🙂\u{200d}🙂 abc".as_bytes(),
        "\u{600}🙂 abc".as_bytes(),
        "e\u{301}🙂 abc".as_bytes(),
        "A🙂 12\u{fe0f}\u{20e3}".as_bytes(),
        b"A\xf0\x9f\x99\x82 1234\xff\xc0\xaf\xe2(\xa1Z",
        b"A\xf0\x9f\x99\x82 ascii\xf0\x9f",
    ];
    for cols in [1, 2, 3, 7, 32] {
        for setup in [
            "",
            "\x1b[4:3;58:2::11:22:33m",
            "\x1b[?7l",
            "\x1b[4h",
            "xxx\r",
        ] {
            for tail in tails {
                let mut raw = setup.as_bytes().to_vec();
                raw.extend_from_slice(tail);
                raw.extend_from_slice(b"\r\n\x1b[3b\r\n");
                for cut in 0..=raw.len() {
                    let mut a = terminal(cols, true, true);
                    let mut b = terminal(cols, true, true);
                    let mut reference_reply = Vec::new();
                    for byte in &raw[..cut] {
                        reference_reply.extend(a.feed(&[*byte]).unwrap());
                    }
                    let mut reply = b.feed(&raw[..cut]).unwrap();
                    assert_eq!(reply, reference_reply);
                    same(&a, &b);
                    for byte in &raw[cut..] {
                        reference_reply.extend(a.feed(&[*byte]).unwrap());
                    }
                    reply.extend(b.feed(&raw[cut..]).unwrap());
                    assert_eq!(reply, reference_reply);
                    same(&a, &b);
                }
            }
        }
    }
}

#[test]
fn palette_ascii_spans_preserve_sgr_and_hostile_split_boundaries() {
    let sequences: &[&[u8]] = &[
        b"\x1b[32m1234\x1b[0m:line\r\n",
        b"\x1b[1m\x1b[31mgrapheme\x1b[0ms\r\n",
        b"\x1b[35mpath/to/file.rs\x1b[m\r\n",
        b"\x1b[32m1234\x1b[38;2;11;22;33mxyz\x1b[0m",
        b"\x1b[32m1234\x1b[0;1mX\x1b[0m",
        b"\x1b[32m1234\x1b[999999mX",
        b"\x1b[32m1234\x1b[4:3mX",
        b"\x1b[32m1234\x1b[3bZ",
        b"\x1b[32m1234\x1b[0m\x1b[3bZ",
        "\x1b[32m1234\x1b[0m\u{fe0f}\u{20e3}Z".as_bytes(),
        "\x1b[32m12#\x1b[0m\u{301}Z".as_bytes(),
        b"\x1b[32m1234\x1b[0m\xff\xf0\x9f",
    ];
    for cols in [1, 2, 3, 7, 32] {
        for setup in [
            "",
            "\x1b[4h",
            "\x1b[?7l",
            "\x1b(0",
            "\x1b[4:3;58:2::11:22:33m",
            "界e\u{301}\r",
        ] {
            for seq in sequences {
                let mut raw = setup.as_bytes().to_vec();
                raw.extend_from_slice(seq);
                raw.extend_from_slice(b"\r\n\x1b[6n");
                for cut in 0..=raw.len() {
                    let mut reference = terminal(cols, true, true);
                    let mut candidate = terminal(cols, true, true);
                    let mut expected = Vec::new();
                    for byte in &raw[..cut] {
                        expected.extend(reference.feed(&[*byte]).unwrap());
                    }
                    let mut replies = candidate.feed(&raw[..cut]).unwrap();
                    assert_eq!(replies, expected);
                    same(&candidate, &reference);
                    for byte in &raw[cut..] {
                        expected.extend(reference.feed(&[*byte]).unwrap());
                    }
                    replies.extend(candidate.feed(&raw[cut..]).unwrap());
                    assert_eq!(replies, expected);
                    same(&candidate, &reference);
                }
            }
        }
    }
}
