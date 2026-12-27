//! Compare decoding at the exact retained size with rejecting a GIF when
//! the final frame would exceed the budget by one byte.
use gif::{Encoder, Frame};
use std::{hint::black_box, time::Instant};

fn main() {
    const FRAMES: usize = 32;
    const WIDTH: usize = 512;
    const HEIGHT: usize = 256;
    const REQUIRED: usize = FRAMES * WIDTH * HEIGHT * 4;
    let mut bytes = Vec::new();
    let mut encoder = Encoder::new(
        &mut bytes,
        WIDTH as u16,
        HEIGHT as u16,
        &[15, 40, 250, 15, 255, 100],
    )
    .unwrap();
    for n in 0..FRAMES {
        let indices: Vec<_> = (0..WIDTH * HEIGHT)
            .map(|i| ((i / 17 + i / WIDTH + n) & 1) as u8)
            .collect();
        encoder
            .write_frame(&Frame {
                width: WIDTH as u16,
                height: HEIGHT as u16,
                buffer: indices.into(),
                ..Frame::default()
            })
            .unwrap();
    }
    drop(encoder);

    println!("compressed_bytes,budget_bytes,iterations,wall_ns");
    for budget in [REQUIRED - 1, REQUIRED] {
        let run = || {
            let raster = jterm_media::decode(black_box(&bytes), black_box(budget));
            assert_eq!(
                raster.as_ref().map(|r| r.retained_bytes()),
                (budget == REQUIRED).then_some(REQUIRED)
            );
        };
        run();
        let start = Instant::now();
        for _ in 0..10 {
            run();
        }
        println!("{},{budget},10,{}", bytes.len(), start.elapsed().as_nanos());
    }
}
