use jterm_engine::terminal::Terminal;

#[test]
fn tertiary_query_survives_every_partition_and_preserves_hosted_paint() {
    for query in [b"\x1b[=c".as_slice(), b"\x1b[=0c", b"\x1b[=000c"] {
        for split in 0..=query.len() {
            let mut terminal = Terminal::new(4, 16).unwrap();
            terminal.feed(b"\x1b[31;44mTEXT\x1b[2;3H").unwrap();
            let before = terminal.frame().unwrap();
            let mut reply = terminal.feed(&query[..split]).unwrap();
            reply.extend(terminal.feed(&query[split..]).unwrap());
            assert_eq!(reply, b"\x1bP!|00000000\x1b\\");
            assert_eq!(terminal.frame().unwrap(), before);
            assert_eq!(terminal.unsupported_count(), 0);
        }
    }
}

#[test]
fn device_queries_reject_nonzero_selectors_and_extended_syntax() {
    for query in [
        b"\x1b[1c".as_slice(),
        b"\x1b[>1c",
        b"\x1b[0;0c",
        b"\x1b[>0:0c",
        b"\x1b[0$c",
        b"\x1b[>0 c",
        b"\x1b[=1c",
        b"\x1b[=0;0c",
        b"\x1b[=0:0c",
        b"\x1b[=0$c",
        b"\x1b[=0 c",
    ] {
        let mut terminal = Terminal::new(4, 16).unwrap();
        assert!(terminal.feed(query).unwrap().is_empty(), "{query:?}");
        assert_eq!(terminal.unsupported_count(), 1, "{query:?}");
    }
}

#[test]
fn hosted_identity_queries_preserve_paint_across_all_partitions() {
    for (query, expected) in [
        (b"\x1b[c".as_slice(), b"\x1b[?62;22c".as_slice()),
        (b"\x1b[0c", b"\x1b[?62;22c"),
        (b"\x1b[000c", b"\x1b[?62;22c"),
        (b"\x1bZ", b"\x1b[?62;22c"),
        (b"\x1b[>c", b"\x1b[>1;0;0c"),
        (b"\x1b[>0c", b"\x1b[>1;0;0c"),
        (b"\x1b[>000c", b"\x1b[>1;0;0c"),
    ] {
        for split in 0..=query.len() {
            let mut terminal = Terminal::new(4, 8).unwrap();
            terminal.feed(b"\x1b[31;44m12345678").unwrap();
            let before = terminal.frame().unwrap();
            let mut reply = terminal.feed(&query[..split]).unwrap();
            reply.extend(terminal.feed(&query[split..]).unwrap());
            assert_eq!(reply, expected, "{query:?} split {split}");
            assert_eq!(terminal.frame().unwrap(), before);
            assert_eq!(terminal.unsupported_count(), 0);
            terminal
                .feed(b"X\x1b[6n")
                .map(|reply| assert_eq!(reply, b"\x1b[2;2R"))
                .unwrap();
        }
    }
}

#[test]
fn identity_replies_follow_negotiated_eight_bit_control_width() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    assert_eq!(
        terminal.feed(b"\x1b G\x1b[c\x1bZ\x1b[>c\x1b[=c").unwrap(),
        b"\x9b?62;22c\x9b?62;22c\x9b>1;0;0c\x90!|00000000\x9c"
    );
}

#[test]
fn legacy_identity_keeps_decid_and_primary_answers_consistent() {
    let mut terminal = Terminal::new(4, 8).unwrap();
    terminal.enable_device_answers();
    assert_eq!(
        terminal.feed(b"\x1bZ\x1b[c").unwrap(),
        b"\x1b[?1;2c\x1b[?1;2c"
    );
    terminal.enable_hosted_device_answers();
    assert_eq!(
        terminal.feed(b"\x1bZ\x1b[c").unwrap(),
        b"\x1b[?62;22c\x1b[?62;22c"
    );
}
