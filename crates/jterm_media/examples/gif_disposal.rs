//! Encode moving interlaced patches once, then measure a single decode
//! in a fresh process so the encoder does not affect peak RSS.
use gif::{DisposalMethod, Encoder, Frame};
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
};

const WIDTH: u16 = 1024;
const HEIGHT: u16 = 512;
const FRAMES: u16 = 16;
const BUDGET: usize = WIDTH as usize * HEIGHT as usize * FRAMES as usize * 4;

fn encode(dispose: DisposalMethod, path: &str) {
    let file = fs::File::create(path).unwrap();
    let mut encoder = Encoder::new(file, WIDTH, HEIGHT, &[15, 40, 250, 15, 255, 100]).unwrap();
    for n in 0..FRAMES {
        let indices: Vec<_> = (0..32 * 24)
            .map(|i| ((i / 17 + i / 32 + n) & 1) as u8)
            .collect();
        encoder
            .write_frame(&Frame {
                left: n * 89 % WIDTH,
                top: n * 91 % HEIGHT,
                width: 32,
                height: 24,
                interlaced: true,
                transparent: (n % 2 == 1).then_some(1),
                dispose,
                buffer: indices.into(),
                ..Frame::default()
            })
            .unwrap();
    }
}

fn measure(path: &str) {
    let bytes = fs::read(path).unwrap();
    let raster = jterm_media::decode(&bytes, BUDGET).unwrap();
    assert_eq!(raster.frame_count(), FRAMES as usize);
    assert_eq!(raster.retained_bytes(), BUDGET);
    let mut hash = DefaultHasher::new();
    for (rgba, _) in raster.frames() {
        rgba.hash(&mut hash);
    }
    let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let peak = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|value| value.split_whitespace().next())
        .unwrap_or_default();
    println!("compressed_bytes,retained_bytes,peak_rss_kib,rgba_hash");
    println!("{},{BUDGET},{peak},{:016x}", bytes.len(), hash.finish());
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, mode, path] if cmd == "encode" && mode == "background" => {
            encode(DisposalMethod::Background, path)
        }
        [cmd, mode, path] if cmd == "encode" && mode == "keep" => {
            encode(DisposalMethod::Keep, path)
        }
        [cmd, path] if cmd == "measure" => measure(path),
        _ => {
            eprintln!(
                "Usage: gif_disposal encode background|keep FILE\n       gif_disposal measure FILE"
            );
            std::process::exit(2);
        }
    }
}
