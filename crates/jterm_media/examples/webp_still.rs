//! Encode an opaque VP8L still once. Measure in a separate process so the
//! encoder and its input buffer do not contribute to peak RSS.
use image_webp::{ColorType, WebPEncoder};
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
};

const WIDTH: u32 = 4096;
const HEIGHT: u32 = 2048;
const BUDGET: usize = (WIDTH * HEIGHT * 4) as usize;

fn encode(path: &str) {
    let row: Vec<_> = (0..WIDTH * 3).map(|i| (i * 17 + 31) as u8).collect();
    WebPEncoder::new(fs::File::create(path).unwrap())
        .encode(&row.repeat(HEIGHT as usize), WIDTH, HEIGHT, ColorType::Rgb8)
        .unwrap();
}

fn measure(path: &str) {
    let bytes = fs::read(path).unwrap();
    assert_eq!(&bytes[12..16], b"VP8L");
    assert_eq!(bytes[24] & 0x10, 0);
    let raster = jterm_media::decode(&bytes, BUDGET).unwrap();
    assert_eq!((raster.width(), raster.height()), (WIDTH, HEIGHT));
    assert_eq!(raster.retained_bytes(), BUDGET);
    let mut hash = DefaultHasher::new();
    raster.rgba().hash(&mut hash);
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
        [cmd, path] if cmd == "encode" => encode(path),
        [cmd, path] if cmd == "measure" => measure(path),
        _ => {
            eprintln!("Usage: webp_still encode|measure FILE");
            std::process::exit(2);
        }
    }
}
