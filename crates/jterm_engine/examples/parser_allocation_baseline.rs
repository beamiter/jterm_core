//! Instrumented parser allocation/carry experiment, separate from timing baseline.
//!
//! The allocator observes only this single-threaded synthetic replay. Instrumented
//! durations include counter and carry sampling overhead and have a separate scope.
//! Pass --large-strings to measure exact-limit and oversized DCS packets with
//! reads ending immediately before ST, inside ST or after the complete packet.
use jterm_engine::parser::{Parser, ParserLimits, ParserProfile, PendingKind};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    hint::black_box,
    time::Instant,
};

#[derive(Clone, Copy, Default)]
struct Counts {
    allocations: u64,
    allocated_bytes: u64,
    live_bytes: usize,
    peak_live_bytes: usize,
}

thread_local! {
    static COUNTS: Cell<Option<Counts>> = const { Cell::new(None) };
}

struct CountingAllocator;

fn account(allocated: usize, released: usize, allocation: bool) {
    let _ = COUNTS.try_with(|slot| {
        if let Some(mut counts) = slot.get() {
            counts.allocations = counts.allocations.saturating_add(u64::from(allocation));
            counts.allocated_bytes = counts.allocated_bytes.saturating_add(allocated as u64);
            counts.live_bytes = counts
                .live_bytes
                .saturating_sub(released)
                .saturating_add(allocated);
            counts.peak_live_bytes = counts.peak_live_bytes.max(counts.live_bytes);
            slot.set(Some(counts));
        }
    });
}

// SAFETY: every operation forwards the unchanged pointer/layout contract to the
// system allocator. Accounting uses a Copy thread-local Cell and never allocates.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            account(layout.size(), 0, true);
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            account(layout.size(), 0, true);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        account(0, layout.size(), false);
        unsafe { System.dealloc(pointer, layout) };
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let next = unsafe { System.realloc(pointer, layout, size) };
        if !next.is_null() {
            account(size, layout.size(), true);
        }
        next
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const PAYLOAD_LIMIT: usize = 1024 * 1024;

fn replay(data: &[u8], chunk: usize, profile: ParserProfile) -> (u64, usize, u64) {
    let mut parser = Parser::with_bounded_profile(
        ParserLimits {
            pending_bytes: PAYLOAD_LIMIT,
            kitty_recovery_bytes: 4096,
        },
        profile,
    )
    .unwrap();
    let mut events = 0;
    let mut carry_peak = 0;
    for feed in data.chunks(chunk) {
        parser.begin_feed();
        let mut at = 0;
        let mut stalls = 0;
        loop {
            let step = parser.next(&feed[at..]);
            assert!(step.consumed <= feed.len() - at);
            if step.consumed == 0 {
                stalls += 1;
                assert!(stalls <= 8, "parser stalled");
            } else {
                stalls = 0;
            }
            at += step.consumed;
            carry_peak = carry_peak.max(parser.retained_bytes());
            let done = step.event.is_none();
            events += u64::from(!done);
            black_box(step);
            if done {
                assert_eq!(at, feed.len());
                break;
            }
        }
    }
    assert_eq!(parser.pending_kind(), PendingKind::None);
    (events, carry_peak, parser.rejected_count())
}

fn main() {
    let smoke = std::env::args().any(|arg| arg == "--smoke");
    let target: usize = if smoke { 64 * 1024 } else { 2 * 1024 * 1024 };
    let samples = if smoke { 1 } else { 7 };
    let units: [(&str, &[u8]); 4] = [
        (
            "ascii",
            b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\r\n",
        ),
        (
            "csi_utf8",
            "\x1b[12;34H\x1b[1;31mHello界e\u{301}\x1b[0m\r\n".as_bytes(),
        ),
        ("short_osc", b"\x1b]0;benchmark-title\x07x"),
        ("dcs_query", b"\x1bP$qm\x1b\\\x1b[6nZ"),
    ];
    println!("corpus,profile,mode,chunk,bytes,sample,nanoseconds,events,rejections,allocations,allocated_bytes,peak_live_bytes,carry_peak_bytes,live_bytes_after_replay");
    let measure = |name: &str, data: &[u8], chunks: &[usize], expected_rejections: u64| {
        for (profile_name, profile) in [
            ("ember", ParserProfile::EmberV1),
            ("frost", ParserProfile::FrostLegacyV1),
        ] {
            for &chunk in chunks {
                black_box(replay(data, chunk, profile));
                for sample in 0..samples {
                    COUNTS.with(|slot| slot.set(Some(Counts::default())));
                    let start = Instant::now();
                    let (events, carry_peak, rejections) = replay(black_box(data), chunk, profile);
                    let elapsed = start.elapsed().as_nanos();
                    let counts = COUNTS.with(|slot| slot.replace(None).unwrap());
                    assert_eq!(rejections, expected_rejections);
                    assert_eq!(counts.live_bytes, 0, "replay retained parser allocations");
                    println!("{name},{profile_name},bounded-instrumented,{chunk},{},{sample},{elapsed},{events},{rejections},{},{},{},{carry_peak},{}",
                        data.len(), counts.allocations, counts.allocated_bytes, counts.peak_live_bytes, counts.live_bytes);
                }
            }
        }
    };
    if std::env::args().any(|arg| arg == "--large-strings") {
        for (name, excess) in [("dcs_limit", 0), ("dcs_oversized", 1)] {
            let mut data = b"\x1bP".to_vec();
            data.resize(2 + PAYLOAD_LIMIT + excess, b'x');
            data.extend_from_slice(b"\x1b\\");
            let chunks = [4096, data.len() - 2, data.len() - 1, data.len()];
            measure(name, &data, &chunks, excess as u64);
        }
    } else {
        for (name, unit) in units {
            let data = unit.repeat(target.div_ceil(unit.len()));
            measure(name, &data, &[1, 4096], 0);
        }
    }
}
