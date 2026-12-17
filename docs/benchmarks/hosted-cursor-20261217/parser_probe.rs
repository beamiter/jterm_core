//! Timed replay includes framing and event counting. Verify totals after each pass.
use jterm_engine::parser::{Event, Parser, ParserLimits, ParserProfile, PendingKind};
use std::{hint::black_box, time::Instant};

fn replay(profile: ParserProfile, data: &[u8]) -> (usize, u64) {
    let mut parser = Parser::with_bounded_profile(
        ParserLimits {
            pending_bytes: 4096,
            kitty_recovery_bytes: 32,
        },
        profile,
    )
    .unwrap();
    let mut count = 0;
    for mut input in data.chunks(4096) {
        parser.begin_feed();
        loop {
            let step = parser.next(input);
            input = &input[step.consumed..];
            if step.event.is_none() {
                assert!(input.is_empty());
                break;
            }
            count += usize::from(matches!(step.event, Some(Event::Csi { .. })));
            black_box(step);
        }
    }
    assert_eq!(parser.pending_kind(), PendingKind::None);
    (count, parser.rejected_count())
}

fn main() {
    let trial = std::env::args().nth(1).unwrap();
    let discarded = [
        b"\x1bP".as_slice(),
        &vec![b'x'; 65536],
        b"\x1b[2J\x1b\\\x1b[6n",
    ]
    .concat();
    for (name, unit, csi, rejects) in [
        (
            "controls",
            b"\x1b[?2026$p\x1b[2 q\x1b[1;2;3;4;7$r\x1b[6n".as_slice(),
            4,
            0,
        ),
        ("discard", discarded.as_slice(), 1, 1),
    ] {
        let repeats = (4usize * 1024 * 1024).div_ceil(unit.len());
        let data = unit.repeat(repeats);
        for profile in [ParserProfile::EmberV1, ParserProfile::FrostLegacyV1] {
            let expected = (csi * repeats, rejects * repeats as u64);
            assert_eq!(replay(profile, &data), expected);
            let start = Instant::now();
            let actual = replay(profile, &data);
            let ns = start.elapsed().as_nanos();
            assert_eq!(actual, expected);
            println!(
                "{trial},{name},{profile:?},{},{ns},{},{}",
                data.len(),
                actual.0,
                actual.1
            );
        }
    }
}
