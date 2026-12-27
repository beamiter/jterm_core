//! Run with `cargo run --release --example apng_disposal -- background`.
//! Timings cover ten decodes and drops. The CPU column is empty when
//! Linux per-thread scheduling statistics are unavailable.
use png::{BitDepth, BlendOp, ColorType, DisposeOp, Encoder};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    hint::black_box,
    time::Instant,
};

const WIDTH: u32 = 512;
const HEIGHT: u32 = 256;
const FRAMES: u32 = 32;
const BUDGET: usize = (WIDTH * HEIGHT * FRAMES * 4) as usize;
const ITERATIONS: usize = 10;

fn fixture(disposal: DisposeOp) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = Encoder::new(&mut bytes, WIDTH, HEIGHT);
    encoder.set_color(ColorType::Rgba);
    encoder.set_depth(BitDepth::Eight);
    encoder.set_animated(FRAMES, 0).unwrap();
    let mut writer = encoder.write_header().unwrap();
    for n in 0..FRAMES {
        let mut frame = [15 + n as u8, 130, 80, 255].repeat((WIDTH * HEIGHT) as usize);
        frame[n as usize * 4 + 3] = if n % 2 == 0 { 123 } else { 0 };
        let (blend, dispose) = if n == 0 {
            (BlendOp::Source, DisposeOp::None)
        } else {
            (BlendOp::Over, disposal)
        };
        writer.set_blend_op(blend).unwrap();
        writer.set_dispose_op(dispose).unwrap();
        writer.write_image_data(&frame).unwrap();
    }
    drop(writer);
    bytes
}

fn thread_cpu_ns() -> Option<u64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_default();
    let disposal = match (mode.as_str(), args.next()) {
        ("background", None) => DisposeOp::Background,
        ("previous", None) => DisposeOp::Previous,
        ("none", None) => DisposeOp::None,
        _ => {
            eprintln!("Usage: apng_disposal background|previous|none");
            std::process::exit(2);
        }
    };
    let bytes = fixture(disposal);
    let run = || black_box(jterm_media::decode(black_box(&bytes), black_box(BUDGET))).unwrap();
    // Hash the warm-up only. Compare hashes using the same Rust toolchain.
    let warmup = run();
    assert_eq!(warmup.frame_count(), FRAMES as usize);
    assert_eq!(warmup.retained_bytes(), BUDGET);
    let mut hash = DefaultHasher::new();
    for (rgba, _) in warmup.frames() {
        rgba.hash(&mut hash);
    }
    drop(warmup);

    let cpu_start = thread_cpu_ns();
    let start = Instant::now();
    for _ in 0..ITERATIONS {
        drop(run());
    }
    let wall = start.elapsed().as_nanos();
    let cpu = thread_cpu_ns()
        .and_then(|end| end.checked_sub(cpu_start?))
        .map(|ns| ns.to_string())
        .unwrap_or_default();
    println!("disposal,compressed_bytes,budget_bytes,iterations,thread_cpu_ns,wall_ns,rgba_hash");
    println!(
        "{mode},{},{BUDGET},{ITERATIONS},{cpu},{wall},{:016x}",
        bytes.len(),
        hash.finish()
    );
}
