//! Run `apng_patch encode over rgba8 patch.png`, then in a fresh process
//! `apng_patch measure patch.png` so encoding does not affect peak RSS.
use png::{BitDepth, BlendOp, ColorType, Compression, DisposeOp, Encoder, Filter};
use std::fs;

mod support;

const SIDE: u32 = 2048;
const BUDGET: usize = (SIDE * SIDE * 4 * 2) as usize;

fn usage() -> ! {
    eprintln!("Usage: apng_patch encode source|over|dense|dissolve|[patch-]mask|[patch-]fringe|[patch-]strips|[patch-]varied|[patch-]backdrop|[patch-]opaque|patch-cover|patch-scroll|clear-dissolve|clear-mask|clear-fringe|clear-strips|clear-varied|clear-opaque|clear-shift|clear-pan|blank|restore|tiny|slice|sprite|bands rgba8|ga16|rgba16 FILE\n       apng_patch measure FILE\n       apng_patch time FILE");
    std::process::exit(2);
}

fn encode(mode: &str, format: &str, path: &str) {
    use BlendOp::{Over, Source};
    use DisposeOp::{Background, None, Previous};

    let (width, height, count) = match mode {
        "source" | "over" => (SIDE, SIDE, 2),
        "dense" | "dissolve" | "mask" | "fringe" | "strips" | "varied" | "backdrop" | "opaque" => {
            (512, 256, 64)
        }
        "clear-dissolve" | "clear-mask" | "clear-fringe" | "clear-strips" | "clear-varied"
        | "clear-opaque" | "clear-shift" | "clear-pan" | "patch-mask" | "patch-fringe"
        | "patch-strips" | "patch-varied" | "patch-backdrop" | "patch-opaque" | "patch-cover"
        | "patch-scroll" => (1024, 512, 16),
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
            _ if mode.starts_with("clear-") => {
                let (x, y) = match mode {
                    "clear-shift" => (32 + n % 2, 32),
                    "clear-pan" => (n * 7 % 65, n * 11 % 65),
                    _ => (32, 32),
                };
                ((x, y, width - 64, height - 64), Over, Background)
            }
            _ if mode.starts_with("patch-") => ((32, 32, width - 64, height - 64), Over, Previous),
            ("source", _) => ((2, 2, SIDE - 4, SIDE - 4), Source, Background),
            ("over", _) => ((2, 2, SIDE - 4, SIDE - 4), Over, Background),
            ("backdrop", _) => ((0, 0, width, height), Over, Previous),
            ("dense" | "dissolve" | "mask" | "fringe" | "strips" | "varied" | "opaque", _) => {
                ((0, 0, width, height), Over, None)
            }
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
        let mut noise = 0x91ed_5b37_u32;
        for (y, row) in data.chunks_exact_mut(stride).enumerate() {
            match mode.split_once('-').map_or(mode, |(_, suffix)| suffix) {
                "dissolve" if n != 0 => {
                    // Fade in with the same random threshold at each position.
                    for pixel in row.chunks_exact_mut(pixel_bytes) {
                        noise ^= noise << 13;
                        noise ^= noise >> 17;
                        noise ^= noise << 5;
                        let alpha = if noise % count < n { 255 } else { 0 };
                        pixel[pixel_bytes - depth as usize / 8..].fill(alpha);
                    }
                }
                "mask" | "fringe" if n != 0 => {
                    let fringe = mode.ends_with("fringe");
                    for (x, pixel) in row.chunks_exact_mut(pixel_bytes).enumerate() {
                        let pos = (x + y * 3 + n as usize) % 32;
                        let alpha = match pos {
                            0 | 16 if fringe => 128,
                            0..16 => 0,
                            _ => 255,
                        };
                        pixel[pixel_bytes - depth as usize / 8..].fill(alpha);
                    }
                }
                "strips" => row.rotate_left(y / 8 * pixel_bytes),
                "varied" | "pan" => row.rotate_left(y * pixel_bytes),
                "backdrop" | "cover" | "scroll" if n == 0 => row.rotate_left(y * pixel_bytes),
                "opaque" | "cover" | "scroll" => {
                    if mode == "patch-scroll" {
                        row.rotate_left(y * pixel_bytes);
                    }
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

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, mode, format, path] if cmd == "encode" => encode(mode, format, path),
        [cmd, path] if cmd == "measure" || cmd == "time" => {
            support::measure(path, BUDGET, cmd == "time", |raster| {
                assert!(matches!(
                    (raster.width(), raster.height(), raster.frame_count()),
                    (SIDE, SIDE, 2) | (1024, 512, 16) | (512, 256, 64)
                ));
            });
        }
        _ => usage(),
    }
}
