//! Run `apng_patch encode over rgba8 patch.png`, then in a fresh process
//! `apng_patch measure patch.png` so encoding does not affect peak RSS.
use png::{BitDepth, BlendOp, ColorType, Compression, DisposeOp, Encoder, Filter};
use std::{
    fs,
    hash::{DefaultHasher, Hash, Hasher},
};

const SIDE: u32 = 2048;
const BUDGET: usize = (SIDE * SIDE * 4 * 2) as usize;

fn usage() -> ! {
    eprintln!("Usage: apng_patch encode source|over rgba8|ga16|rgba16 FILE\n       apng_patch measure FILE");
    std::process::exit(2);
}

fn encode(mode: &str, format: &str, path: &str) {
    let blend = match mode {
        "source" => BlendOp::Source,
        "over" => BlendOp::Over,
        _ => usage(),
    };
    let (color, depth) = match format {
        "rgba8" => (ColorType::Rgba, BitDepth::Eight),
        "ga16" => (ColorType::GrayscaleAlpha, BitDepth::Sixteen),
        "rgba16" => (ColorType::Rgba, BitDepth::Sixteen),
        _ => usage(),
    };
    let mut encoder = Encoder::new(fs::File::create(path).unwrap(), SIDE, SIDE);
    encoder.set_color(color);
    encoder.set_depth(depth);
    encoder.set_animated(2, 0).unwrap();
    encoder.set_compression(Compression::Balanced);
    encoder.set_filter(Filter::NoFilter);
    let mut writer = encoder.write_header().unwrap();
    for n in 0..2 {
        let size = SIDE - 4 * n;
        let stride = size as usize * color.samples() * (depth as usize / 8);
        let row: Vec<_> = (0..stride)
            .map(|i| (31 * i + 7 * n as usize) as u8)
            .collect();
        if n == 1 {
            writer.set_frame_dimension(size, size).unwrap();
            writer.set_frame_position(2, 2).unwrap();
            writer.set_blend_op(blend).unwrap();
            writer.set_dispose_op(DisposeOp::Background).unwrap();
        }
        writer.write_image_data(&row.repeat(size as usize)).unwrap();
    }
    writer.finish().unwrap();
}

fn measure(path: &str) {
    let bytes = fs::read(path).unwrap();
    let raster = jterm_media::decode(&bytes, BUDGET).unwrap();
    assert_eq!(raster.frame_count(), 2);
    assert_eq!(raster.retained_bytes(), BUDGET);
    // Compare hashes using the same Rust toolchain.
    let mut hash = DefaultHasher::new();
    for (rgba, _) in raster.frames() {
        rgba.hash(&mut hash);
    }
    // Leave the field empty when Linux process accounting is unavailable.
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
        [cmd, mode, format, path] if cmd == "encode" => encode(mode, format, path),
        [cmd, path] if cmd == "measure" => measure(path),
        _ => usage(),
    }
}
