use jterm_engine::terminal::Terminal;

#[test]
fn explicit_empty_osc52_set_requires_write_authority_at_every_split() {
    for packet in [
        b"\x1b]52;c;\x07".as_slice(),
        b"\x1b]52;c;\x1b\\",
        b"\x9d52;c;\x1b\\",
        b"\xc2\x9d52;c;\x1b\\",
    ] {
        for allowed in [false, true] {
            for split in 0..=packet.len() {
                let mut terminal = Terminal::new(3, 20).unwrap();
                terminal.set_remote_clipboard_write(allowed, |_| false);
                terminal
                    .feed(b"\x1b G\x1b[31mTEXT\x1b]52;c;U0VFRA==\x07")
                    .unwrap();
                let before = terminal.frame().unwrap();
                assert!(terminal.feed(&packet[..split]).unwrap().is_empty());
                assert!(terminal.feed(&packet[split..]).unwrap().is_empty());
                assert_eq!(
                    terminal.take_remote_clipboard_write().as_deref(),
                    allowed.then_some(""),
                    "packet={packet:?} allowed={allowed} split={split}"
                );
                assert!(terminal.take_remote_clipboard_query().is_none());
                assert_eq!(terminal.frame().unwrap(), before);
            }
        }
    }
}

#[test]
fn empty_set_and_authorized_query_have_independent_effects() {
    let mut terminal = Terminal::new(3, 20).unwrap();
    terminal.set_remote_clipboard_access(true, true, |_| false);
    terminal.feed(b"\x1b]52;c;\x07\x1b]52;c;?\x1b\\").unwrap();
    assert_eq!(terminal.take_remote_clipboard_write().as_deref(), Some(""));
    let query = terminal.take_remote_clipboard_query().unwrap();
    assert!(terminal.complete_remote_clipboard_query(&query));
    terminal
        .feed(b"\x1b]52;c;U0VFRA==\x07\x1b]52;c\x07\x1b]52;c;!\x07")
        .unwrap();
    assert_eq!(
        terminal.take_remote_clipboard_write().as_deref(),
        Some("SEED")
    );
}

#[test]
fn refreshing_authority_retires_partial_and_queued_clear_effects() {
    let mut terminal = Terminal::new(3, 20).unwrap();
    terminal.set_remote_clipboard_write(true, |_| false);
    terminal.feed(b"\x1b]52;c;").unwrap();
    terminal.set_remote_clipboard_write(true, |_| false);
    terminal.feed(b"\x07").unwrap();
    assert!(terminal.take_remote_clipboard_write().is_none());
    terminal.feed(b"\x1b]52;c;\x07").unwrap();
    terminal.set_remote_clipboard_write(false, |_| false);
    assert!(terminal.take_remote_clipboard_write().is_none());
}
