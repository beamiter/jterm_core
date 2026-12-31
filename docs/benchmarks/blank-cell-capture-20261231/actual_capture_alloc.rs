//! Replay captured output through immutable frame application or a live receiver.
//! Both modes check each reconstructed frame and retain the initial snapshot.
use jterm_engine::{
    frame::{CellFrame, Limits, Receiver},
    terminal::Terminal,
};
use std::{
    fs,
    hint::black_box,
    io::{self, Write},
    path::Path,
    time::Instant,
};

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
struct CountingAllocator;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(layout.size(), Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

enum Target {
    Snapshot(CellFrame),
    Live(Receiver),
}

fn usage() -> ! {
    eprintln!("Usage: actual_frame_replay [--receiver] verify|time CHUNK ROWS COLS FILE...");
    std::process::exit(2);
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    let live = args.next_if(|arg| arg == "--receiver").is_some();
    let verify = match args.next().as_deref() {
        Some("verify") => true,
        Some("time") => false,
        _ => usage(),
    };
    let mut dimension = || {
        args.next()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or_else(|| usage())
    };
    let (chunk, rows, cols) = (dimension(), dimension(), dimension());
    if args.peek().is_none() {
        usage();
    }
    let limits = Limits {
        max_rows: rows,
        max_cols: cols,
        max_cells: rows.checked_mul(cols).unwrap_or_else(|| usage()),
    };
    let out = io::stdout();
    let mut out = out.lock();
    for name in args {
        let bytes = fs::read(&name).unwrap();
        let label = Path::new(&name).file_name().unwrap().to_str().unwrap();
        let mut t = Terminal::new(rows, cols).unwrap();
        t.enable_underline_colors();
        t.enable_grapheme_clusters();
        t.enable_device_answers();
        t.enable_window_updates();
        t.enable_primary_reflow();
        let mut previous = t.frame().unwrap();
        let mut target = if live {
            let mut receiver = Receiver::new(previous.stamp().epoch);
            receiver.full(previous.clone()).unwrap();
            Target::Live(receiver)
        } else {
            Target::Snapshot(previous.clone())
        };
        let held = previous.clone();
        let held_before = verify.then(|| format!("{held:?}"));
        for (i, input) in bytes.chunks(chunk).enumerate() {
            let start = Instant::now();
            let raw = black_box(t.feed(black_box(input)).unwrap());
            let fed = Instant::now();
            let allocs = ALLOCS.load(Relaxed);
            let bytes_before = BYTES.load(Relaxed);
            let frame = black_box(t.frame().unwrap());
            let capture_calls = ALLOCS.load(Relaxed) - allocs;
            let capture_bytes = BYTES.load(Relaxed) - bytes_before;
            let captured = Instant::now();
            let a = previous.stamp();
            let b = frame.stamp();
            let same = a.epoch == b.epoch && a.layout == b.layout && a.screen == b.screen;
            let delta = (same && a != b).then(|| black_box(previous.delta_to(&frame).unwrap()));
            let delta_done = Instant::now();
            let patches = delta.as_ref().map_or(0, |d| d.rows.len());
            match &mut target {
                Target::Snapshot(snapshot) => {
                    if let Some(d) = &delta {
                        *snapshot = black_box(snapshot.apply(d, limits).unwrap());
                    } else if !same {
                        *snapshot = frame.clone();
                    }
                }
                Target::Live(receiver) => {
                    if let Some(d) = &delta {
                        receiver.delta(black_box(d), limits).unwrap();
                    } else if !same {
                        if a.epoch != b.epoch {
                            *receiver = Receiver::new(b.epoch);
                        }
                        receiver.full(frame.clone()).unwrap();
                    }
                }
            }
            let applied = Instant::now();
            let reconstructed = match &target {
                Target::Snapshot(snapshot) => snapshot,
                Target::Live(receiver) => receiver.frame().unwrap(),
            };
            assert!(reconstructed == &frame, "reconstruction {label} {i}");
            if verify {
                let raw_text = raw.iter().map(|x| format!("{x:02x}")).collect::<String>();
                writeln!(
                    out,
                    "{label} {i} {patches} {} {} {} {raw_text} {frame:?}",
                    frame.retained_delivery_bytes(),
                    t.history_rows(),
                    t.unsupported_count()
                )
                .unwrap();
            } else {
                writeln!(
                    out,
                    "{label},{i},{},{},{},{},{patches},{},{capture_calls},{capture_bytes}",
                    (fed - start).as_nanos(),
                    (captured - fed).as_nanos(),
                    (delta_done - captured).as_nanos(),
                    (applied - delta_done).as_nanos(),
                    frame.retained_delivery_bytes()
                )
                .unwrap();
            }
            previous = frame;
        }
        if verify {
            assert_eq!(held_before.unwrap(), format!("{held:?}"));
            let mut text = Vec::new();
            t.write_retained_text(&mut text).unwrap();
            writeln!(out, "{label} retained {text:?}").unwrap();
        }
    }
}
