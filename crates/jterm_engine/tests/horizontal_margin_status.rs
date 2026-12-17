// DECRQSS DECSLRM, XTerm control sequences, DCS $ q Pt ST.
// https://invisible-island.net/xterm/ctlseqs/ctlseqs.html
use jterm_engine::terminal::Terminal;

#[test]
fn horizontal_margin_status_reports_current_geometry_without_mutation() {
    let query = b"\x1bP$qs\x1b\\";
    for (setup, expected) in [
        (b"".as_slice(), b"\x1bP1$r1;80s\x1b\\".as_slice()),
        (b"\x1b[?69h\x1b[5;60s", b"\x1bP1$r5;60s\x1b\\"),
        (b"\x1b[?69h\x1b[5;60s\x1b[?69l", b"\x1bP1$r1;80s\x1b\\"),
        (b"\x1b[?69h\x1b[5;60s\x1b[7;7s", b"\x1bP1$r5;60s\x1b\\"),
    ] {
        for split in 0..=query.len() {
            let mut terminal = Terminal::new(24, 80).unwrap();
            terminal.feed(setup).unwrap();
            terminal.feed(b"\x1b[3;10H\x1b[31mTEXT").unwrap();
            let before = terminal.frame().unwrap();
            let mut actual = terminal.feed(&query[..split]).unwrap();
            actual.extend(terminal.feed(&query[split..]).unwrap());
            assert_eq!(actual, expected);
            assert_eq!(terminal.frame().unwrap(), before);
        }
    }
}

#[test]
fn horizontal_margin_status_respects_control_width_and_rejects_extra_bytes() {
    let mut terminal = Terminal::new(24, 80).unwrap();
    terminal.feed(b"\x1b[?69h\x1b[5;60s\x1b G").unwrap();
    assert_eq!(
        terminal.feed(b"\x1bP$qs\x1b\\").unwrap(),
        b"\x901$r5;60s\x9c"
    );
    assert_eq!(terminal.feed(b"\x1bP$qs0\x1b\\").unwrap(), b"\x900$r\x9c");
}
