//! Shared decoding measurements for the GIF and APNG examples.
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    hint::black_box,
    time::Instant,
};

fn thread_cpu_ns() -> Option<u64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    fs::read_to_string("/proc/thread-self/schedstat")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

pub fn measure(
    path: &str,
    budget: usize,
    timed: bool,
    validate: impl FnOnce(&jterm_media::InlineRaster),
) {
    let bytes = fs::read(path).unwrap();
    if timed {
        assert!(jterm_media::decode(&bytes, budget - 1).is_none());
    }
    let raster = jterm_media::decode(&bytes, budget).unwrap();
    validate(&raster);
    assert_eq!(raster.retained_bytes(), budget);
    let mut hash = DefaultHasher::new();
    for (rgba, delay) in raster.frames() {
        rgba.hash(&mut hash);
        if timed {
            delay.hash(&mut hash);
        }
    }
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let peak = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|value| value.split_whitespace().next())
        .unwrap_or_default();
    if !timed {
        println!("compressed_bytes,retained_bytes,peak_rss_kib,rgba_hash");
        println!("{},{budget},{peak},{:016x}", bytes.len(), hash.finish());
        return;
    }

    // Exclude the budget check, warm-up, hashing and RSS sample.
    drop(raster);
    const ITERATIONS: u32 = 2;
    let cpu_start = thread_cpu_ns();
    let start = Instant::now();
    for _ in 0..ITERATIONS {
        drop(black_box(jterm_media::decode(&bytes, budget).unwrap()));
    }
    let wall = start.elapsed().as_secs_f64() * 1000.0 / f64::from(ITERATIONS);
    let cpu = thread_cpu_ns()
        .and_then(|end| end.checked_sub(cpu_start?))
        .filter(|&ns| ns != 0)
        .map(|ns| format!("{:.6}", ns as f64 / 1e6 / f64::from(ITERATIONS)))
        .unwrap_or_default();
    println!("compressed_bytes,retained_bytes,peak_rss_kib,iterations,mean_thread_cpu_ms,mean_wall_ms,rgba_delay_hash");
    println!(
        "{},{budget},{peak},{ITERATIONS},{cpu},{wall:.6},{:016x}",
        bytes.len(),
        hash.finish()
    );
}
