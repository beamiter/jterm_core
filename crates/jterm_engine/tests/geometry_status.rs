use jterm_engine::terminal::Terminal;

#[test]
fn decrqss_page_geometry_keeps_logical_columns_and_minimum_lines() {
    let queries = b"\x1bP$qt\x1b\\\x1bP$q$|\x1b\\\x1bP$q*|\x1b\\\x1b[6n";
    for (rows, columns, expected) in [
        (
            5,
            28,
            b"\x1bP1$r24t\x1b\\\x1bP1$r80$|\x1b\\\x1bP1$r5*|\x1b\\\x1b[3;3R".as_slice(),
        ),
        (
            24,
            80,
            b"\x1bP1$r24t\x1b\\\x1bP1$r80$|\x1b\\\x1bP1$r24*|\x1b\\\x1b[3;3R",
        ),
        (
            30,
            132,
            b"\x1bP1$r30t\x1b\\\x1bP1$r80$|\x1b\\\x1bP1$r30*|\x1b\\\x1b[3;3R",
        ),
    ] {
        for split in 0..=queries.len() {
            let mut terminal = Terminal::new(rows, columns).unwrap();
            terminal
                .feed(b"\x1b[31;44mTEXT\x1b[2;4r\x1b[?6h\x1b[3;3H")
                .unwrap();
            let before = terminal.frame().unwrap();
            let mut replies = terminal.feed(&queries[..split]).unwrap();
            replies.extend(terminal.feed(&queries[split..]).unwrap());
            assert_eq!(replies, expected, "{rows}x{columns} split={split}");
            assert_eq!(terminal.frame().unwrap(), before);
            assert_eq!(terminal.unsupported_count(), 0);
        }
    }
}

#[test]
fn decrqss_page_geometry_tracks_resize_and_negotiated_control_width() {
    let mut terminal = Terminal::new(5, 28).unwrap();
    terminal.feed(b"\x1b[?1049h").unwrap();
    terminal.resize(30, 100).unwrap();
    assert_eq!(
        terminal
            .feed(b"\x1b G\x1bP$qt\x1b\\\x1bP$q$|\x1b\\\x1bP$q*|\x1b\\")
            .unwrap(),
        b"\x901$r30t\x9c\x901$r80$|\x9c\x901$r30*|\x9c"
    );
    assert_eq!(
        terminal.feed(b"\x1bP$qt0\x1b\\\x1bP$q$|;\x1b\\").unwrap(),
        b"\x900$r\x9c\x900$r\x9c"
    );
}

#[test]
fn logical_columns_report_preserves_the_unsupported_deccolm_transition() {
    let mut terminal = Terminal::new(5, 132).unwrap();
    terminal.feed(b"TEXT\x1b[2;3H").unwrap();
    let before = terminal.frame().unwrap();
    let expected = b"\x1b[?3;0$y\x1bP1$r80$|\x1b\\";
    assert_eq!(
        terminal.feed(b"\x1b[?3$p\x1bP$q$|\x1b\\").unwrap(),
        expected
    );
    terminal.feed(b"\x1b[?3h").unwrap();
    assert_eq!(
        terminal.feed(b"\x1b[?3$p\x1bP$q$|\x1b\\").unwrap(),
        expected
    );
    assert_eq!(terminal.frame().unwrap(), before);
    assert_eq!(terminal.unsupported_count(), 1);
}
