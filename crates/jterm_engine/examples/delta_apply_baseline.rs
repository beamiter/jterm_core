//! Isolate the receiver cost of applying an already constructed frame delta.
//! Use `--round-trip` to include delta construction and disposal.
//! Use `--receiver` for sequential updates with and without a retained snapshot.
//! Use `--alternating` to measure pairs of full and single-row decoration edits.
//! Measure latency with a normal allocator, then rebuild with
//! `JTERM_COUNT_ALLOCS=1` to count allocation calls and requested bytes.

use jterm_engine::{
    frame::{Limits, Receiver},
    terminal::Terminal,
};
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

fn measure(rows: usize, cols: usize, scenario: &str, reps: usize, round_trip: bool) {
    let mut terminal = Terminal::new(rows, cols).unwrap();
    let decorated = !matches!(scenario, "plain_row" | "scroll");
    if decorated {
        terminal.enable_underline_colors();
        terminal.enable_grapheme_clusters();
        terminal
            .feed("\x1b[4;58;5;33me\u{301}\x1b[0m".as_bytes())
            .unwrap();
    }
    if scenario == "scroll" {
        for row in 1..=rows {
            terminal
                .feed(format!("\x1b[{row};1Hline {row}").as_bytes())
                .unwrap();
        }
    }
    if scenario == "dense_decorations" {
        for row in 2..=rows {
            terminal
                .feed(format!("\x1b[{row};1H\x1b[4;58;5;33me\u{301}\x1b[0m").as_bytes())
                .unwrap();
        }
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
        "scroll" => {
            terminal.feed(b"\r\nnext").unwrap();
        }
        "dense_redraw" | "dense_decorations" => {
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
        let built;
        let update = if round_trip {
            built = black_box(&before).delta_to(black_box(&after)).unwrap();
            &built
        } else {
            &delta
        };
        drop(black_box(
            black_box(&before).apply(black_box(update), limits).unwrap(),
        ));
    };
    assert_eq!(before.apply(&delta, limits).unwrap(), after);
    for _ in 0..128 {
        apply();
    }
    time_updates(rows, cols, scenario, delta.rows.len(), reps, |_| apply());
}

fn time_updates(
    rows: usize,
    cols: usize,
    scenario: &str,
    changed_rows: usize,
    reps: usize,
    mut apply: impl FnMut(usize),
) {
    ALLOCS.store(0, Relaxed);
    BYTES.store(0, Relaxed);
    let start = Instant::now();
    for step in 0..reps {
        apply(step);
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
        "{rows},{cols},{scenario},{changed_rows},{reps},{elapsed},{allocation_calls},{requested_bytes}"
    );
}

// Build consecutive revisions outside the measured loop. Keeping only the
// deltas leaves the receiver free to reuse uniquely held tables.
fn measure_receiver(rows: usize, cols: usize, scenario: &str, retained: bool, reps: usize) {
    let mut terminal = Terminal::new(rows, cols).unwrap();
    terminal.enable_underline_colors();
    terminal.enable_grapheme_clusters();
    let alternating = scenario == "alternating_pair";
    let changed = |step: usize| match scenario {
        "dense" => rows,
        "alternating_pair" if step % 2 == 0 => rows,
        _ => 1,
    };
    let paint = |terminal: &mut Terminal, step: usize| {
        let (color, mark) = if alternating {
            // Consecutive full paints are two steps apart.
            [(33, '\u{301}'), (44, '\u{308}'), (55, '\u{302}')][step % 3]
        } else if step % 2 == 0 {
            (33, '\u{301}')
        } else {
            (44, '\u{308}')
        };
        let text = match scenario {
            "plain" => color.to_string(),
            "underline" => format!("\x1b[4;58;5;{color}me\x1b[0m"),
            "cluster" => format!("e{mark}"),
            _ => format!("\x1b[4;58;5;{color}me{mark}\x1b[0m"),
        };
        for row in 1..=changed(step) {
            terminal
                .feed(format!("\x1b[{row};1H{text}").as_bytes())
                .unwrap();
        }
    };
    paint(&mut terminal, 0);
    let initial = terminal.frame().unwrap();
    let mut previous = initial.clone();
    let updates = if alternating { 2 * reps } else { reps };
    let mut deltas = Vec::with_capacity(updates + 1);
    for step in 1..=updates + 1 {
        paint(&mut terminal, step);
        let next = terminal.frame().unwrap();
        let delta = previous.delta_to(&next).unwrap();
        assert_eq!(delta.rows.len(), changed(step));
        deltas.push(delta);
        previous = next;
    }
    drop(terminal);
    let limits = Limits {
        max_rows: rows,
        max_cols: cols,
        max_cells: rows * cols,
    };
    let mut receiver = Receiver::new(initial.stamp().epoch);
    receiver.full(initial).unwrap();
    // Start with an applied delta, as the producer can still share the
    // initial frame's cell rows when only decorations have changed.
    let (warmup, deltas) = deltas.split_first().unwrap();
    receiver.delta(warmup, limits).unwrap();
    let mode = if retained { "retained" } else { "owned" };
    let label = format!("{mode}_{scenario}");
    let mut apply = |step: usize| {
        let snapshot = retained.then(|| receiver.frame().unwrap().clone());
        receiver.delta(black_box(&deltas[step]), limits).unwrap();
        drop(black_box(snapshot));
    };
    if alternating {
        time_updates(rows, cols, &label, rows + 1, reps, |pair| {
            apply(pair * 2);
            apply(pair * 2 + 1);
        });
    } else {
        time_updates(rows, cols, &label, changed(0), reps, apply);
    }
    assert_eq!(receiver.frame().unwrap(), &previous);
}

fn main() {
    let round_trip = std::env::args().any(|arg| arg == "--round-trip");
    let reps = if std::env::args().any(|arg| arg == "--smoke") {
        64
    } else {
        20_000
    };
    println!(
        "rows,cols,scenario,changed_rows,repetitions,elapsed_ns,allocation_calls,requested_bytes"
    );
    for (rows, cols) in [(40, 120), (128, 256)] {
        if std::env::args().any(|arg| arg == "--alternating") {
            for retained in [false, true] {
                measure_receiver(rows, cols, "alternating_pair", retained, reps.min(128));
            }
            continue;
        }
        if std::env::args().any(|arg| arg == "--receiver") {
            for scenario in ["plain", "underline", "cluster", "combined", "dense"] {
                for retained in [false, true] {
                    measure_receiver(rows, cols, scenario, retained, reps.min(256));
                }
            }
            continue;
        }
        for scenario in [
            "cursor",
            "plain_row",
            "untouched_decorations",
            "replaced_decorations",
            "dense_redraw",
            "dense_decorations",
            "scroll",
        ] {
            measure(rows, cols, scenario, reps, round_trip);
        }
    }
}
