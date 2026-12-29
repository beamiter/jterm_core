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
    eprintln!("Usage: apng_patch encode source|over|dense|[patch-]strips|[patch-]varied|[patch-]backdrop|[patch-]opaque|blank|restore|tiny|slice|sprite|bands rgba8|ga16|rgba16 FILE\n       apng_patch measure FILE");
    std::process::exit(2);
}

fn encode(mode: &str, format: &str, path: &str) {
    use BlendOp::{Over, Source};
    use DisposeOp::{Background, None, Previous};

    let (width, height, count) = match mode {
        "source" | "over" => (SIDE, SIDE, 2),
        "dense" | "strips" | "varied" | "backdrop" | "opaque" => (512, 256, 64),
        "patch-strips" | "patch-varied" | "patch-backdrop" | "patch-opaque" => (1024, 512, 16),
        "blank" | "restore" | "tiny" | "slice" | "sprite" | "bands" => (1024, 512, 16),
        _ => usage(),
    };
    let (color, depth) = match format {
        "rgba8" => (ColorType::Rgba, BitDepth::Eight),
        "ga16" => (ColorType::GrayscaleAlpha, BitDepth::Sixteen),
        "rgba16" => (ColorType::Rgba, BitDepth::Sixteen),
        _ => usage(),
    };
    let mut encoder = Encoder::new(fs::File::create(path).unwrap(), width, height);
    encoder.set_color(color);
    encoder.set_depth(depth);
    encoder.set_animated(count, 0).unwrap();
    encoder.set_compression(Compression::Balanced);
    encoder.set_filter(Filter::NoFilter);
    let mut writer = encoder.write_header().unwrap();
    for n in 0..count {
        let ((x, y, w, h), blend, dispose) = match (mode, n) {
            ("blank" | "sprite" | "bands", 0) => ((0, 0, width, height), Source, Background),
            ("sprite", 1) => ((64, 82, 42, 24), Source, None),
            ("bands", _) => ((n * 59, 450 * (n % 2), 32, 24), Over, None),
            (_, 0) => ((0, 0, width, height), Source, None),
            _ if mode.starts_with("patch-") => ((32, 32, width - 64, height - 64), Over, Previous),
            ("source", _) => ((2, 2, SIDE - 4, SIDE - 4), Source, Background),
            ("over", _) => ((2, 2, SIDE - 4, SIDE - 4), Over, Background),
            ("backdrop", _) => ((0, 0, width, height), Over, Previous),
            ("dense" | "strips" | "varied" | "opaque", _) => ((0, 0, width, height), Over, None),
            ("restore", 1) => ((0, 4, width, height - 8), Source, Background),
            ("slice", _) => ((n * 89 % (width - 8), 0, 8, height), Over, Background),
            _ => {
                let patch = (n * 89 % (width - 32), n * 91 % (height - 24), 32, 24);
                (
                    patch,
                    Over,
                    if mode == "restore" {
                        Previous
                    } else {
                        Background
                    },
                )
            }
        };
        writer.reset_frame_position().unwrap();
        writer.set_frame_dimension(w, h).unwrap();
        writer.set_frame_position(x, y).unwrap();
        writer.set_blend_op(blend).unwrap();
        writer.set_dispose_op(dispose).unwrap();
        let stride = w as usize * color.samples() * (depth as usize / 8);
        let row: Vec<_> = (0..stride)
            .map(|i| (31 * i + 7 * n as usize) as u8)
            .collect();
        let mut data = row.repeat(h as usize);
        let pixel_bytes = stride / w as usize;
        for (y, row) in data.chunks_exact_mut(stride).enumerate() {
            match mode.strip_prefix("patch-").unwrap_or(mode) {
                "strips" => row.rotate_left(y / 8 * pixel_bytes),
                "varied" => row.rotate_left(y * pixel_bytes),
                "backdrop" if n == 0 => row.rotate_left(y * pixel_bytes),
                "opaque" => {
                    for pixel in row.chunks_exact_mut(pixel_bytes) {
                        pixel[pixel_bytes - depth as usize / 8..].fill(255);
                    }
                }
                _ => {}
            }
        }
        writer.write_image_data(&data).unwrap();
    }
    writer.finish().unwrap();
}

fn measure(path: &str) {
    let bytes = fs::read(path).unwrap();
    let raster = jterm_media::decode(&bytes, BUDGET).unwrap();
    assert!(matches!(
        (raster.width(), raster.height(), raster.frame_count()),
        (SIDE, SIDE, 2) | (1024, 512, 16) | (512, 256, 64)
    ));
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
