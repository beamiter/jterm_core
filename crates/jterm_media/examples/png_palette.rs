//! Compare PNG palette expansion across index depths and transparency modes.
use png::{BitDepth, ColorType, Encoder, Filter};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    hint::black_box,
    time::Instant,
};

fn fixture(width: u32, height: u32, depth: BitDepth, alpha: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = Encoder::new(&mut bytes, width, height);
    encoder.set_color(ColorType::Indexed);
    encoder.set_depth(depth);
    encoder.set_filter(Filter::NoFilter);
    let bits = depth as usize;
    let palette: Vec<_> = (0..3 << bits).map(|i| (i * 23 + 9) as u8).collect();
    encoder.set_palette(palette);
    if alpha {
        encoder.set_trns(&[0, 128]);
    }
    let row: Vec<_> = (0..(width as usize * bits).div_ceil(8))
        .map(|i| (i * 17 + 43) as u8)
        .collect();
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&row.repeat(height as usize))
        .unwrap();
    writer.finish().unwrap();
    bytes
}

fn main() {
    use BitDepth::{Eight, Four, One, Two};
    println!("width,height,bits,alpha,retained_bytes,rgba_hash,median_wall_ns");
    for (w, h) in [(1024, 512), (4096, 2048)] {
        let budget = (w * h * 4) as usize;
        for (depth, alpha) in [
            (One, false),
            (Two, false),
            (Four, false),
            (Eight, false),
            (Eight, true),
        ] {
            let data = fixture(w, h, depth, alpha);
            assert!(jterm_media::decode(&data, budget - 1).is_none());
            let run = || jterm_media::decode(black_box(&data), budget).unwrap();
            let first = run();
            assert_eq!(first.retained_bytes(), budget);
            let mut hash = DefaultHasher::new();
            first.rgba().hash(&mut hash);
            drop(first);
            let mut samples = [0; 11];
            for sample in &mut samples {
                let start = Instant::now();
                drop(black_box(run()));
                *sample = start.elapsed().as_nanos();
            }
            samples.sort_unstable();
            println!(
                "{w},{h},{},{alpha},{budget},{:016x},{}",
                depth as usize,
                hash.finish(),
                samples[5]
            );
        }
    }
}
