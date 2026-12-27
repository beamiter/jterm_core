// Built in a scratch directory by run.py from the actual private modules.
#![allow(dead_code)]
mod input_queue;
mod process_input_budget;
mod remote;

use input_queue::{InputQueue, INPUT_LIMIT};
use rustix::time::{clock_gettime, ClockId};
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

static CALLS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);

#[cfg(feature = "count")]
mod accounting {
    use super::*;
    use std::alloc::{GlobalAlloc, Layout, System};

    #[global_allocator]
    static ALLOCATOR: Counter = Counter;

    struct Counter;

    fn count(size: usize) {
        CALLS.fetch_add(1, Relaxed);
        BYTES.fetch_add(size, Relaxed);
    }

    // SAFETY: the counters allocate nothing. The pointer, layout and size
    // are forwarded unchanged to the same System allocator for every call.
    unsafe impl GlobalAlloc for Counter {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            count(layout.size());
            unsafe { System.alloc(layout) }
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            count(layout.size());
            unsafe { System.alloc_zeroed(layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            count(size);
            unsafe { System.realloc(ptr, layout, size) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }
    }
}

fn cpu_ns() -> i64 {
    let time = clock_gettime(ClockId::ThreadCPUTime);
    time.tv_sec * 1_000_000_000 + time.tv_nsec
}

fn measure(name: &str, rounds: usize, mut run: impl FnMut()) {
    for _ in 0..16 {
        run();
    }
    let start = cpu_ns();
    let calls = CALLS.load(Relaxed);
    let bytes = BYTES.load(Relaxed);
    for _ in 0..rounds {
        run();
    }
    let calls = CALLS.load(Relaxed) - calls;
    let bytes = BYTES.load(Relaxed) - bytes;
    let elapsed = cpu_ns() - start;
    assert_eq!(calls % rounds, 0);
    assert_eq!(bytes % rounds, 0);
    println!(
        "{name},{},{},{}",
        elapsed as f64 / rounds as f64,
        calls / rounds,
        bytes / rounds
    );
}

fn queue(name: &str, size: usize, events: usize, rounds: usize, cold: bool) {
    let mut queue = InputQueue::default();
    let source = (0..size).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    measure(name, rounds, || {
        if cold {
            queue = InputQueue::default();
        }
        for _ in 0..events {
            let bytes = black_box(source.to_vec());
            if size > INPUT_LIMIT {
                queue.enqueue_paste(bytes, u16::MAX as usize, None).unwrap();
            } else {
                queue.enqueue(bytes).unwrap();
            }
        }
        let mut written = 0;
        while !queue.is_empty() {
            queue
                .flush(|chunk| {
                    let bytes = black_box(chunk);
                    written += bytes.len();
                    black_box((bytes.first(), bytes.last()));
                    Ok(bytes.len())
                })
                .unwrap();
        }
        assert_eq!(written, events * size);
    });
    assert_eq!(
        process_input_budget::shared_budget().usage().reserved_bytes,
        0
    );
}

fn snapshot(count: usize) -> String {
    let labels = (0..count)
        .map(|id| format!(r##"{{"source_id":{id},"label":"#{id} 演示 / monitor {id}"}}"##))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        concat!(
            r#"{{"protocol":1,"event":"snapshot","state":"viewing","wayland_input":"available","#,
            r#""wayland_source_control":true,"catalog":{{"session_id":"local test α","#,
            r#""source_epoch":"9007199254740993","source_id":0,"entries":[{}]}},"#,
            r#""metrics":{{"session_id":"local test α","window_ms":1000.0001,"presented_frames":60,"#,
            r#""last_decoded_frame":{{"source_epoch":9007199254740993,"codec":"test","#,
            r#""encoded_dimensions":[1920,1080]}},"decode_ms":{{"mean":11.2}},"#,
            r#""presentation_completion_ms":{{"mean":0.4}},"last_presentation_path":"example"}},"#,
            r#""clipboard":{{"file_limit_bytes":"10000"}}}}"#,
            "\n"
        ),
        labels
    )
}

fn main() {
    queue("one_key", 1, 1, 400_000, false);
    queue("keys_256", 1, 256, 2000, false);
    queue("two_8192", 8192, 2, 40_000, false);
    queue("one_8192", 8192, 1, 60_000, false);
    queue("paste_65535", 65_535, 1, 5000, false);
    queue("cold_65535", 65_535, 1, 5000, true);
    for (name, wire, rounds) in [
        (
            "command",
            r#"{"protocol":1,"event":"command_result","accepted":false,"error":"not_ready"}"#
                .into(),
            50_000,
        ),
        (
            "simple",
            r#"{"protocol":1,"event":"snapshot","state":"viewing"}"#.into(),
            50_000,
        ),
        ("source_1", snapshot(1), 8000),
        ("sources_16", snapshot(16), 4000),
        ("sources_128", snapshot(128), 900),
        ("sources_1024", snapshot(1024), 110),
    ] {
        assert!(wire.len() <= 65536);
        measure(name, rounds, || {
            remote::exercise(black_box(wire.as_bytes()))
        });
    }
}
