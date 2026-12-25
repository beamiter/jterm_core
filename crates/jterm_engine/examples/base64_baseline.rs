//! Linux component benchmark for inline media, clipboard and Kitty payloads.
//! Input generation and result checks run outside the measured loops.
#[path = "support/operation_clock.rs"]
mod operation_clock;

use jterm_engine::kitty_graphics::{decode_base64, Assembler, Caps, Step};
use operation_clock::OperationClock;
use std::hint::black_box;

fn main() {
    let smoke = std::env::args().any(|arg| arg == "--smoke");
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut state = 303u32;
    println!("operation,encoded_bytes,iterations,sample,nanoseconds,thread_cpu_ns");
    for (width, height) in [(20, 1), (128, 64), (1024, 1024)] {
        // Each RGB pixel maps to one full quartet. Vary the alphabet to
        // exercise ordinary compressed-data entropy as well as short reads.
        let len = width * height * 4;
        let data: Vec<u8> = (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                alphabet[(state & 63) as usize]
            })
            .collect();
        let wrapped: Vec<u8> = data
            .chunks(76)
            .flat_map(|line| line.iter().copied().chain(std::iter::once(b'\n')))
            .collect();
        let mut packet = format!("Gf=24,s={width},v={height};").into_bytes();
        packet.extend_from_slice(&data);
        let mut assembler = Assembler::new(Caps::SCREEN);
        let limit = width * height * 3;
        let expected = decode_base64(&data, limit).unwrap();
        assert_eq!(expected.len(), limit);
        assert_eq!(decode_base64(&wrapped, limit).unwrap(), expected);
        let Step::Ready(image) = assembler.feed(&packet).unwrap() else {
            panic!("expected complete image")
        };
        assert_eq!(image.bytes, expected);

        let iterations = if smoke { 1 } else { 12 * 1024 * 1024 / len };
        let samples = if smoke { 1 } else { 5 };
        for sample in 0..samples {
            for (operation, input) in [("decode", &data), ("wrapped", &wrapped), ("kitty", &packet)]
            {
                let clock = OperationClock::start();
                if operation == "kitty" {
                    for _ in 0..iterations {
                        black_box(assembler.feed(black_box(input)).unwrap());
                    }
                } else {
                    for _ in 0..iterations {
                        black_box(decode_base64(black_box(input), limit).unwrap());
                    }
                }
                let (wall, cpu) = clock.finish();
                println!("{operation},{len},{iterations},{sample},{wall},{cpu}");
            }
        }
    }
}
