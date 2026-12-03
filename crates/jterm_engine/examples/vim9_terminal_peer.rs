//! Controlled PTY peer for the real Vim startup acceptance test.
//! Input/output are one hex-encoded byte batch per line. Terminal parsing and
//! XTGETTCAP replies use the production engine. DA1/DA2 use the existing hosted
//! Frost/Ember selector; OSC 10/11 use a fixed fixture palette.
use jterm_engine::{
    parser::{Event, Parser, ParserLimits, StringKind},
    semantics,
    terminal::Terminal,
};
use std::io::{self, BufRead, Write};
fn main() {
    let mut t = Terminal::new(30, 120).unwrap();
    let mut p = Parser::new(ParserLimits {
        pending_bytes: 65536,
        kitty_recovery_bytes: 65536,
    });
    let mut out = io::stdout().lock();
    for l in io::stdin().lock().lines() {
        let l = l.unwrap();
        let b: Vec<u8> = (0..l.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&l[i..i + 2], 16).unwrap())
            .collect();
        let mut r = t.feed(&b).unwrap();
        p.begin_feed();
        let mut at = 0;
        while at < b.len() {
            let s = p.next(&b[at..]);
            at += s.consumed;
            if let Some(e) = s.event {
                match e {
                    Event::Csi {
                        private_prefix,
                        intermediates,
                        final_byte: b'c',
                        ..
                    } => {
                        if let Some(x) = semantics::legacy_device_attributes_reply(
                            private_prefix,
                            &intermediates,
                        ) {
                            r.extend(x);
                        }
                    }
                    Event::String {
                        kind: StringKind::Osc,
                        payload,
                        ..
                    } => match payload.as_ref() {
                        b"10;?" => r.extend(b"\x1b]10;rgb:dcdc/dcdc/dcdc\x07"),
                        b"11;?" => r.extend(b"\x1b]11;rgb:1e1e/1e1e/1e1e\x07"),
                        _ => {}
                    },
                    _ => {}
                }
            }
            if s.consumed == 0 {
                break;
            }
        }
        for x in r {
            write!(out, "{x:02x}").unwrap();
        }
        writeln!(out).unwrap();
        out.flush().unwrap();
    }
}
