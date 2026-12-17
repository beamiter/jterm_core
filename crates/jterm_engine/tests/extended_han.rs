use jterm_engine::terminal::Terminal;

#[test]
fn extended_han_wrap_history_and_combining_are_partition_independent() {
    let line = "㐀界𠀀界𠀁𠀂𠀃㐁界𰀀\u{301}界abc";
    let input = format!("{}\x1b[6n", format!("{line}\r\n").repeat(40));
    let mut reference = Terminal::new(3, 19).unwrap();
    reference.enable_grapheme_clusters();
    // One-byte feeds prevent runs of following decoded scalars from batching.
    let mut expected_replies = Vec::new();
    for byte in input.as_bytes() {
        expected_replies.extend(reference.feed(&[*byte]).unwrap());
    }
    let expected_frame = reference.frame().unwrap();
    let expected_history = reference.history_page(0, reference.history_rows()).unwrap();
    assert!(reference.history_rows() > 40);
    assert!(expected_history.text.contains("𠀀"));
    assert!(expected_history.text.contains("𰀀\u{301}"));
    for size in [2, 3, 4, 7, 19, 128, 511, input.len()] {
        let mut terminal = Terminal::new(3, 19).unwrap();
        terminal.enable_grapheme_clusters();
        let mut replies = Vec::new();
        for chunk in input.as_bytes().chunks(size) {
            replies.extend(terminal.feed(chunk).unwrap());
        }
        assert_eq!(replies, expected_replies, "chunk {size}");
        assert_eq!(terminal.history_extent(), reference.history_extent());
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.rows(), expected_frame.rows(), "chunk {size}");
        assert_eq!(
            terminal
                .history_page(0, reference.history_rows())
                .unwrap()
                .text,
            expected_history.text,
            "chunk {size}"
        );
    }
}
