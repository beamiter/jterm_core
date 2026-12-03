//! Isolate the receiver cost of applying an already constructed frame delta.
//! Measure latency with a normal allocator, then rebuild with
//! `JTERM_COUNT_ALLOCS=1` to count allocation calls and requested bytes.

use jterm_engine::{frame::Limits, terminal::Terminal};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Instant,
};

struct CountingAllocator;
const COUNT_ALLOCATIONS: bool = option_env!("JTERM_COUNT_ALLOCS").is_some();
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNT_ALLOCATIONS {
            ALLOCS.fetch_add(1, Relaxed);
            BYTES.fetch_add(layout.size(), Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn measure(rows: usize, cols: usize, scenario: &str, reps: usize) {
    let mut terminal = Terminal::new(rows, cols).unwrap();
    let decorated = scenario != "plain_row";
    if decorated {
        terminal.enable_underline_colors();
        terminal.enable_grapheme_clusters();
        terminal
            .feed("\x1b[4;58;5;33me\u{301}\x1b[0m".as_bytes())
            .unwrap();
    }
    let before = terminal.frame().unwrap();
    match scenario {
        "plain_row" | "untouched_decorations" => {
            terminal
                .feed(format!("\x1b[{rows};1Hx").as_bytes())
                .unwrap();
        }
        "replaced_decorations" => {
            terminal
                .feed("\x1b[1;1H\x1b[4;58;5;44me\u{308}\x1b[0m".as_bytes())
                .unwrap();
        }
        "dense_redraw" => {
            for row in 1..=rows {
                terminal
                    .feed(format!("\x1b[{row};1H\x1b[4;58;5;44me\u{308}\x1b[0m").as_bytes())
                    .unwrap();
            }
        }
        "cursor" => {
            terminal.feed(b"\x1b[2;1H").unwrap();
        }
        _ => unreachable!(),
    }
    let after = terminal.frame().unwrap();
    let delta = before.delta_to(&after).unwrap();
    let limits = Limits {
        max_rows: rows,
        max_cols: cols,
        max_cells: rows * cols,
    };
    let apply = || {
        drop(black_box(
            black_box(&before).apply(black_box(&delta), limits).unwrap(),
        ));
    };
    assert_eq!(before.apply(&delta, limits).unwrap(), after);
    for _ in 0..128 {
        apply();
    }
    ALLOCS.store(0, Relaxed);
    BYTES.store(0, Relaxed);
    let start = Instant::now();
    for _ in 0..reps {
        apply();
    }
    let elapsed = start.elapsed().as_nanos();
    let allocations = ALLOCS.load(Relaxed);
    let bytes = BYTES.load(Relaxed);
    let allocation_calls = if COUNT_ALLOCATIONS {
        allocations.to_string()
    } else {
        String::new()
    };
    let requested_bytes = if COUNT_ALLOCATIONS {
        bytes.to_string()
    } else {
        String::new()
    };
    println!(
        "{rows},{cols},{scenario},{},{reps},{elapsed},{allocation_calls},{requested_bytes}",
        delta.rows.len()
    );
}

fn main() {
    let reps = if std::env::args().any(|arg| arg == "--smoke") {
        64
    } else {
        20_000
    };
    println!(
        "rows,cols,scenario,changed_rows,repetitions,elapsed_ns,allocation_calls,requested_bytes"
    );
    for (rows, cols) in [(40, 120), (128, 256)] {
        for scenario in [
            "cursor",
            "plain_row",
            "untouched_decorations",
            "replaced_decorations",
            "dense_redraw",
        ] {
            measure(rows, cols, scenario, reps);
        }
    }
}
