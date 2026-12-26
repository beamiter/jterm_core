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
fn truncated_png_and_mismatched_kitty_dimensions_are_rejected() {
    let bytes = encoded(ImageFormat::Png, ColorType::Rgb8, 57, 3);
    assert!(decode_kitty_png(&bytes, 3, 57).is_none());
    let truncated = &bytes[..bytes.len() / 2];
    assert!(decode_kitty_png(truncated, 57, 3).is_none());
    assert!(decode(truncated, usize::MAX).is_none());
}
