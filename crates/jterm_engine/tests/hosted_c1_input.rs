use jterm_engine::terminal::Terminal;

fn run(bytes: &[u8], cuts: impl Iterator<Item = usize>) -> (Vec<u8>, String, String) {
    let mut t = Terminal::new(4, 40).unwrap();
    t.enable_window_updates();
    assert!(t.feed(b"\x1b G\x1b F").unwrap().is_empty());
    let mut reply = Vec::new();
    let mut start = 0;
    for end in cuts.chain(std::iter::once(bytes.len())) {
        reply.extend(t.feed(&bytes[start..end]).unwrap());
        start = end;
    }
    (
        reply,
        t.window_title().unwrap().into(),
        t.frame().unwrap().rows()[0]
            .cells
            .iter()
            .map(|cell| cell.character)
            .collect::<String>()
            .trim_end()
            .into(),
    )
}

fn assert_splits(bytes: &[u8], expected: (&[u8], &str, &str)) {
    let expected = (expected.0.to_vec(), expected.1.into(), expected.2.into());
    assert_eq!(run(bytes, std::iter::empty()), expected);
    for split in 0..=bytes.len() {
        assert_eq!(run(bytes, std::iter::once(split)), expected, "cut {split}");
    }
    assert_eq!(run(bytes, 1..bytes.len()), expected, "bytewise");
}

#[test]
fn ground_c1_preserves_utf8_and_carry_at_every_word_lane() {
    for ascii in 0..24 {
        let mut packet = format!("é{}©Û", "A".repeat(ascii)).into_bytes();
        let first_line = String::from_utf8(packet.clone()).unwrap();
        packet.extend(b"\xc2\x9b2;3HX\x1b[6n");
        assert_splits(&packet, (b"\x1b[2;4R", "", &first_line));
    }
    assert_splits(b"a\x9b2;3HX\x1b[6n", (b"\x1b[2;4R", "", "a"));
    assert_splits(b"a\x9b b\x1b[6n", (b"\x1b[1;5R", "", "a\u{fffd} b"));
    assert_splits(b"A\x9cB\xc2\x9cC", (b"", "", "ABC"));
}

#[test]
fn c1_strings_keep_utf8_payload_and_escape_terminators() {
    assert_splits(
        b"\x9d2;seed\x1b\\\xc2\x9d2;updated\x1b\\Z",
        (b"", "updated", "Z"),
    );
    assert_splits(
        b"\x1b]2;seed\x07\x9d2;rejected\x9cZ\x1b[6n",
        (b"\x1b[1;1R", "seed", ""),
    );
    assert_splits(
        b"\x1b]2;seed\x07\xc2\x9d2;rejected\xc2\x9cZ\x1b[6n",
        (b"\x1b[1;1R", "seed", ""),
    );
    assert_splits(
        b"\x1b[1m\xc2\x90$qm\x1b\\Z",
        (b"\x1bP1$r0;1m\x1b\\", "", "Z"),
    );
}

#[test]
fn raw_and_encoded_single_shifts_match_escape_form() {
    assert_splits(
        b"\x1b*0\x8eqq\x1b+0\xc2\x8fqq\x1b[6n",
        (b"\x1b[1;5R", "", "─q─q"),
    );
}

#[test]
fn c1_index_tab_stop_and_ignored_strings_follow_escape_aliases() {
    for (title, raw, body) in [
        (b'D', 0x84, b"X\x1b[6n".as_slice()),
        (b'E', 0x85, b"X\x1b[6n"),
        (b'H', 0x88, b"a\r\tX\x1b[6n"),
        (b'M', 0x8d, b"X\x1b[6n"),
        (b'X', 0x98, b"hidden\x1b\\X\x1b[6n"),
        (b'^', 0x9e, b"hidden\x1b\\X\x1b[6n"),
    ] {
        let prefix = b"\x1b[3g\x1b[2;3H";
        let mut escape = prefix.to_vec();
        escape.extend([0x1b, title]);
        escape.extend(body);
        let (reply, title_after, row) = run(&escape, std::iter::empty());
        for introducer in [vec![raw], vec![0xc2, raw]] {
            let mut packet = prefix.to_vec();
            packet.extend(introducer);
            packet.extend(body);
            assert_splits(&packet, (&reply, &title_after, &row));
        }
    }
}

#[test]
fn input_negotiation_preserves_default_utf8_recovery_and_resets_on_ris() {
    let input = b"\x9b31mZ\x1b G\x1b F\x9b2;1HX\x1b[6n\x1bc\x9b31mZ\x1b[6n";
    for cut in 0..=input.len() {
        let mut terminal = Terminal::new(3, 20).unwrap();
        let mut replies = terminal.feed(&input[..cut]).unwrap();
        replies.extend(terminal.feed(&input[cut..]).unwrap());
        assert_eq!(replies, b"\x1b[2;2R\x1b[1;6R", "cut {cut}");
        let visible = terminal.visible_text();
        assert_eq!(
            visible.lines().next().unwrap().trim_end(),
            "�31mZ",
            "cut {cut}"
        );
    }
}
