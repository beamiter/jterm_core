//! Linux-only probe built as a temporary example by run.py.
use jterm_engine::terminal::RasterStream;
use jterm_media::StreamIngressStats;
use std::{env, fs, hint::black_box, io::Read, sync::Arc};

#[path = "../../jterm_engine/examples/support/operation_clock.rs"]
mod clock;

// Exercise the real two-cursor ring without starting a decoder or adding a
// public benchmark hook. The input module implements RasterStream on this type.
#[allow(dead_code)]
#[path = "../src/stream_input.rs"]
mod ingress;
struct Stream {
    ingress: Arc<ingress::Ingress>,
}

fn kib(field: &str) -> i64 {
    fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

fn ring(lag: usize) {
    let input = [27; 8192];
    let mut scratch = [0; 8192];
    let before = kib("VmRSS:");
    let (ingress, mut video) = ingress::Ingress::open(6 << 20);
    let mut audio = video.audio_reader();
    let stream = Stream { ingress };
    for i in 0..4096 {
        assert!(stream.push(i as u32 + 1, &input));
        audio.read_exact(&mut scratch).unwrap();
        if i >= lag {
            video.read_exact(&mut scratch).unwrap();
        }
    }
    assert_eq!(scratch, input);
    let peak = stream.ingress.stats().high_water_bytes;
    assert_eq!(peak, (lag + 1) * input.len());
    println!("{peak},0,0,{}", kib("VmRSS:") - before);
}

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let budget = args[1].parse().unwrap();
    if args[0] == "--lag" {
        return ring(budget);
    }
    let bytes = fs::read(&args[0]).unwrap();
    let mut times = Vec::new();
    for i in 0..=5 {
        let start = clock::OperationClock::start();
        let image = black_box(jterm_media::decode_extended(black_box(&bytes), budget));
        let ns = start.finish().1;
        if i == 0 {
            let (mut hash, mut cost) = (0u64, 0);
            if let Some(image) = image {
                cost = image.retained_bytes();
                for &byte in image.frames().flat_map(|(pixels, _)| pixels) {
                    hash = hash.wrapping_mul(0x100000001b3) ^ u64::from(byte);
                }
            }
            print!("{cost},{hash},");
            if args[0].ends_with(".flac") {
                break;
            }
        } else {
            times.push(ns);
        }
    }
    times.sort_unstable();
    println!("{},{}", times.get(2).unwrap_or(&0), kib("VmHWM:"));
}
