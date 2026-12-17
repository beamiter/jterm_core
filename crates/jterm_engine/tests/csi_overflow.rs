use jterm_engine::terminal::Terminal;

#[test]
fn csi_overflow_cannot_erase_query_or_switch_screens() {
    // Only the last parameter byte exceeds capacity. Dispatching the prefix
    // would erase the display, send a cursor reply or enter alternate screen.
    let packet = format!(
        "keep\x1b[{}20J\x1b[{}60n\x1b[?{}10490hZ\x1b[6n",
        "0".repeat(255),
        "0".repeat(255),
        "0".repeat(251)
    );
    for size in [1, 2, 7, 127, 256, packet.len()] {
        let mut terminal = Terminal::new(3, 12).unwrap();
        let mut replies = Vec::new();
        for bytes in packet.as_bytes().chunks(size) {
            replies.extend(terminal.feed(bytes).unwrap());
        }
        assert_eq!(replies, b"\x1b[1;6R");
        let frame = terminal.frame().unwrap();
        for (column, ch) in "keepZ".chars().enumerate() {
            assert_eq!(frame.rows()[0].cells[column].character, ch);
        }
    }
}
