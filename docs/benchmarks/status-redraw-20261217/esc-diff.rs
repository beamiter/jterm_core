use jterm_engine::parser::{Event, Parser, ParserLimits, ParserProfile};
use std::fmt::Write;
fn hash(h: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *h = (*h ^ u64::from(b)).wrapping_mul(1099511628211);
    }
}
fn feed(p: &mut Parser, input: &[u8], h: &mut u64, steps: &mut u64) {
    p.begin_feed();
    let mut at = 0;
    for _ in 0..input.len() * 6 + 64 {
        let s = p.next(&input[at..]);
        let mut line = format!(
            "{} {:?} {:?} {}",
            s.consumed, s.event, s.capture, s.abandoned_apc
        );
        if let Some(Event::Csi { raw_params, .. }) = &s.event {
            write!(line, " raw={raw_params:?}").unwrap();
        }
        if let Some(Event::String { payload, .. }) = &s.event {
            write!(
                line,
                " borrowed={}",
                matches!(payload, std::borrow::Cow::Borrowed(_))
            )
            .unwrap();
        }
        at += s.consumed;
        let done = s.event.is_none();
        write!(line, " {:?} {}\n", p.snapshot(), p.rejected_count()).unwrap();
        hash(h, line.as_bytes());
        *steps += 1;
        if done {
            assert_eq!(at, input.len());
            return;
        }
    }
    panic!("parser failed progress");
}
fn main() {
    let mut inputs = Vec::new();
    for b in 0..=255 {
        for tail in [
            b"Z".as_slice(),
            b"\x1b7\x1b8\x1bc",
            b"\x18\x1b[2;3H\xc3\xa9",
            b"\x1b]0;title\x07\x1b\\",
        ] {
            let mut s = vec![0x1b, b];
            s.extend_from_slice(tail);
            inputs.push(s);
        }
    }
    inputs.extend([
        b"\xf0\x9f\x1b7\x1b8\x99\x82".to_vec(),
        b"\x1b[2\x1b7\x1b8\x1b[6n".to_vec(),
        b"\x1b(0\x1b7\x1b8\x1b(B".to_vec(),
        b"\x1b]x\x1b7\x1b8\x07".to_vec(),
    ]);
    let mut cases = 0u64;
    let mut steps = 0;
    let mut h = 14695981039346656037;
    for profile in [ParserProfile::EmberV1, ParserProfile::FrostLegacyV1] {
        for bounded in [false, true] {
            for batch in [false, true] {
                for limit in [1, 8, 32] {
                    for input in &inputs {
                        for split in 0..=input.len() {
                            let limits = ParserLimits {
                                pending_bytes: limit,
                                kitty_recovery_bytes: 12,
                            };
                            let mut p = if bounded {
                                Parser::with_bounded_profile(limits, profile).unwrap()
                            } else {
                                Parser::with_profile(limits, profile)
                            };
                            p.set_ascii_batching(batch);
                            hash(
                                &mut h,
                                format!(
                                    "{profile:?}/{bounded}/{batch}/{limit}/{input:?}/{split}\n"
                                )
                                .as_bytes(),
                            );
                            feed(&mut p, &input[..split], &mut h, &mut steps);
                            feed(&mut p, b"", &mut h, &mut steps);
                            feed(&mut p, &input[split..], &mut h, &mut steps);
                            feed(&mut p, b"\x18\x1b\\Z", &mut h, &mut steps);
                            cases += 1;
                        }
                    }
                }
            }
        }
    }
    println!("cases={cases} steps={steps} digest={h:016x}");
}
