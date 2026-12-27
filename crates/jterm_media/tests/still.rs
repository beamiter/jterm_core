use image::{
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
    ColorType, ImageEncoder, ImageFormat,
};
use jterm_media::{decode, decode_kitty_png};

fn encoded(format: ImageFormat, color: ColorType, width: u32, height: u32) -> Vec<u8> {
    let size = width * height * u32::from(color.bytes_per_pixel());
    let pixels: Vec<u8> = (0..size).map(|i| (i * 79 + i / 17) as u8).collect();
    let mut bytes = Vec::new();
    match format {
        ImageFormat::Png => PngEncoder::new(&mut bytes)
            .write_image(&pixels, width, height, color.into())
            .unwrap(),
        ImageFormat::Jpeg => JpegEncoder::new(&mut bytes)
            .write_image(&pixels, width, height, color.into())
            .unwrap(),
        _ => unreachable!(),
    }
    bytes
}

#[test]
fn png_and_jpeg_match_image_across_in_place_block_boundaries() {
    use ColorType::{La8, Rgb8, L8};
    use ImageFormat::{Jpeg, Png};

    for (format, color) in [(Png, L8), (Png, La8), (Png, Rgb8), (Jpeg, L8), (Jpeg, Rgb8)] {
        for width in 1..=65 {
            // Odd scanlines also exercise blocks straddling row boundaries.
            let height = 3;
            let bytes = encoded(format, color, width, height);
            let reference = image::load_from_memory_with_format(&bytes, format)
                .unwrap()
                .into_rgba8()
                .into_raw();
            let raster = decode(&bytes, reference.len()).unwrap();
            assert_eq!(raster.rgba(), reference, "{format:?} {color:?} {width}");
            assert_eq!(raster.retained_bytes(), reference.len());
            assert!(decode(&bytes, reference.len() - 1).is_none());
            if format == Png {
                assert_eq!(decode_kitty_png(&bytes, width, height).unwrap(), reference);
            }
        }
    }
}

#[test]
fn png_preserves_native_rgba_and_high_bit_depth_conversion() {
    use ColorType::{La16, Rgb16, Rgba16, Rgba8, L16};

    for color in [Rgba8, L16, La16, Rgb16, Rgba16] {
        let bytes = encoded(ImageFormat::Png, color, 33, 7);
        let reference = image::load_from_memory(&bytes)
            .unwrap()
            .into_rgba8()
            .into_raw();
        assert_eq!(decode(&bytes, reference.len()).unwrap().rgba(), reference);
        assert_eq!(decode_kitty_png(&bytes, 33, 7).unwrap(), reference);
    }
}

#[test]
fn adam7_16_bit_png_rounds_both_sides_of_each_channel_boundary() {
    // Unfiltered 13x9 RGBA16 rows in Adam7 pass order. Each pixel rotates
    // through the samples below, including values where truncation differs.
    let bytes = include_bytes!("data/adam7-rgba16.png");
    let samples = [
        0u32, 127, 128, 129, 255, 256, 257, 32767, 32768, 32769, 65406, 65407, 65535,
    ];
    let mut expected = Vec::new();
    for y in 0..9 {
        for x in 0..13 {
            for channel in 0..4 {
                let sample = samples[(x + y * 5 + channel) % 13];
                expected.push(((sample + 128) / 257) as u8);
            }
        }
    }
    assert_eq!(decode(bytes, expected.len()).unwrap().rgba(), expected);
    assert_eq!(decode_kitty_png(bytes, 13, 9).unwrap(), expected);
    assert_eq!(
        image::load_from_memory(bytes).unwrap().to_rgba8().as_raw(),
        &expected
    );
    assert!(decode(bytes, expected.len() - 1).is_none());
}

#[test]
fn png_expands_indexed_transparency_and_subbyte_grayscale() {
    for color in [png::ColorType::Indexed, png::ColorType::Grayscale] {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 9, 3);
        encoder.set_color(color);
        encoder.set_depth(png::BitDepth::One);
        if color == png::ColorType::Indexed {
            encoder.set_palette(&[5, 120, 45, 50, 210, 41]);
            encoder.set_trns(&[12, 233]);
        }
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[0xAA, 0x80, 0x55, 0, 0x81, 0x80])
            .unwrap();
        let reference = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(decode(&bytes, 108).unwrap().rgba(), reference.as_raw());
        assert_eq!(decode_kitty_png(&bytes, 9, 3).unwrap(), *reference.as_raw());
    }
}

#[test]
fn indexed_png_expands_opaque_and_partial_alpha_palettes_with_row_padding() {
    use png::BitDepth::{Eight, Four, One, Two};
    for depth in [One, Two, Four, Eight] {
        let bits = depth as usize;
        let stride = (13 * bits).div_ceil(8);
        let colors: Vec<_> = (0..1 << bits)
            .map(|i| [i as u8, (i * 29) as u8, 255 - i as u8])
            .collect();
        for alpha in [false, true] {
            let mut packed = vec![0u8; stride * 3];
            let mut expected = Vec::new();
            for y in 0..3 {
                for x in 0..13 {
                    let i = (x * 17 + y) % colors.len();
                    let shift = 8 - bits - x * bits % 8;
                    packed[y * stride + x * bits / 8] |= (i as u8) << shift;
                    expected.extend(colors[i]);
                    expected.push(if alpha && i == 0 { 37 } else { 255 });
                }
            }
            let mut bytes = Vec::new();
            let mut encoder = png::Encoder::new(&mut bytes, 13, 3);
            encoder.set_color(png::ColorType::Indexed);
            encoder.set_depth(depth);
            encoder.set_palette(colors.as_flattened());
            if alpha {
                encoder.set_trns(&[37]);
            }
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&packed)
                .unwrap();
            let budget = expected.len();
            assert_eq!(decode(&bytes, budget).unwrap().rgba(), expected);
            assert_eq!(decode_kitty_png(&bytes, 13, 3).unwrap(), expected);
            assert!(decode(&bytes, budget - 1).is_none());
            assert!(decode(&bytes[..bytes.len() - 1], budget).is_none());
        }
    }
}

#[test]
fn truncated_png_and_mismatched_kitty_dimensions_are_rejected() {
    let bytes = encoded(ImageFormat::Png, ColorType::Rgb8, 57, 3);
    assert!(decode_kitty_png(&bytes, 3, 57).is_none());
    for cut in [bytes.len() / 2, bytes.len() - 4, bytes.len() - 1] {
        assert!(decode_kitty_png(&bytes[..cut], 57, 3).is_none());
        assert!(decode(&bytes[..cut], usize::MAX).is_none());
    }
}

#[test]
fn jpeg_matches_image_for_rgb_cmyk_and_progressive_sources() {
    // Synthetic 17x9 gradients from libjpeg-turbo at quality 88. Native RGB
    // and CMYK carry Adobe markers. YCCK and YCbCr use progressive scans.
    for bytes in [
        include_bytes!("data/rgb-app14.jpg").as_slice(),
        include_bytes!("data/cmyk.jpg").as_slice(),
        include_bytes!("data/ycck-progressive.jpg").as_slice(),
        include_bytes!("data/ycbcr-progressive.jpg").as_slice(),
    ] {
        let expected = image::load_from_memory(bytes).unwrap().to_rgba8();
        let image = decode(bytes, expected.len()).unwrap();
        assert_eq!(image.rgba(), expected.as_raw());
        assert!(image.rgba().as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        assert!(decode(bytes, expected.len() - 1).is_none());
    }
}

#[test]
fn jpeg_limits_apply_at_header_time() {
    let edge = jterm_media::MAX_MEDIA_DIMENSION;
    for width in [edge, edge + 1] {
        let bytes = encoded(ImageFormat::Jpeg, ColorType::Rgb8, width, 1);
        assert_eq!(decode(&bytes, usize::MAX).is_some(), width == edge);
        assert!(decode(&bytes[..16], usize::MAX).is_none());
    }
}
