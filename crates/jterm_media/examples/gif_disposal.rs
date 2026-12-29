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

fn encode(mode: &str, path: &str) {
    use DisposalMethod::{Background, Keep, Previous};
    let file = fs::File::create(path).unwrap();
    let (w, h, mode) = match mode.strip_prefix("wide-") {
        Some(mode) => (WIDTH * 4, HEIGHT / 4, mode),
        None => (WIDTH, HEIGHT, mode),
    };
    let mut encoder = Encoder::new(file, w, h, &[15, 40, 250, 15, 255, 100]).unwrap();
    for n in 0..FRAMES {
        let (left, top, width, height, dispose) = match (mode, n) {
            ("lines", _) => (n * 89 % w, n * 91 % h, 32, 1, Keep),
            ("sprite" | "sparse-half", 0) => (0, 0, 42, 24, Keep),
            (
                "restore" | "half" | "after" | "inset" | "clipped" | "half-width" | "quarter"
                | "strip",
                0,
            ) => (0, 0, w, h, Keep),
            ("inset", 1) => (16, 4, w - 32, h - 8, Background),
            ("clipped", 1) => (1, 0, w, h, Background),
            ("half-width", 1) => (w / 4, 4, w / 2, h - 8, Background),
            ("quarter", 1) => (0, 5, w, h / 4, Background),
            ("strip", 1) => (0, 5, w, 1, Background),
            ("restore" | "after", 1) => (0, 4, w, h - 8, Background),
            ("half" | "sparse-half", 1) => (0, h / 4, w, h / 2, Background),
            ("bands" | "after", _) => (n * 89 % w, if n % 2 == 1 { 16 } else { 448 }, 32, 24, Keep),
            _ => {
                let dispose = match mode {
                    "keep" => Keep,
                    "background" | "sprite" => Background,
                    _ => Previous,
                };
                (n * 89 % w, n * 91 % h, 32, 24, dispose)
            }
        };
        let indices: Vec<_> = (0..usize::from(width) * usize::from(height))
            .map(|i| ((i / 17 + i / 32 + usize::from(n)) & 1) as u8)
            .collect();
        encoder
            .write_frame(&Frame {
                left,
                top,
                width,
                height,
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
        [cmd, mode, path]
            if cmd == "encode"
                && matches!(
                    mode.as_str(),
                    "background"
                        | "keep"
                        | "bands"
                        | "restore"
                        | "half"
                        | "sprite"
                        | "after"
                        | "lines"
                        | "sparse-half"
                        | "inset"
                        | "half-width"
                        | "quarter"
                        | "strip"
                        | "wide-inset"
                        | "wide-clipped"
                        | "wide-half-width"
                ) =>
        {
            encode(mode, path)
        }
        [cmd, path] if cmd == "measure" => measure(path),
        _ => {
            eprintln!(
                "Usage: gif_disposal encode background|keep|bands|restore|half|sprite|after|lines|sparse-half|inset|half-width|quarter|strip|wide-inset|wide-clipped|wide-half-width FILE\n       gif_disposal measure FILE"
            );
            std::process::exit(2);
        }
    }
}
