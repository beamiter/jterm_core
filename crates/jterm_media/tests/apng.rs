use image::{codecs::png::PngDecoder, AnimationDecoder};
use jterm_media::{decode, InlineRaster, MAX_MEDIA_FRAMES};
use png::{BitDepth, BlendOp, ColorType, DisposeOp, Encoder};
use std::{io::Cursor, num::NonZeroU32, time::Duration};

fn animation(color: ColorType, poster: bool, plays: u32) -> Vec<u8> {
    use BlendOp::{Over, Source};
    use DisposeOp::{Background, None, Previous};

    let frames = [
        ((0, 0, 9, 5), None, Source),
        ((1, 0, 4, 4), Background, Over),
        ((0, 1, 5, 3), Previous, Source),
        ((3, 3, 6, 2), Previous, Over),
        ((2, 2, 1, 1), None, Over),
        ((0, 0, 9, 5), Background, Source),
        ((0, 0, 9, 5), None, Over),
    ];
    let mut bytes = Vec::new();
    let mut encoder = Encoder::new(&mut bytes, 9, 5);
    encoder.set_color(color);
    encoder.set_depth(BitDepth::Eight);
    encoder.set_animated(frames.len() as u32, plays).unwrap();
    encoder.set_sep_def_img(poster).unwrap();
    let mut writer = encoder.write_header().unwrap();
    if poster {
        writer
            .write_image_data(&vec![233; 45 * color.samples()])
            .unwrap();
    }
    for (i, ((x, y, w, h), dispose, blend)) in frames.into_iter().enumerate() {
        writer.reset_frame_position().unwrap();
        writer.set_frame_dimension(w, h).unwrap();
        writer.set_frame_position(x, y).unwrap();
        writer.set_dispose_op(dispose).unwrap();
        writer.set_blend_op(blend).unwrap();
        writer
            .set_frame_delay(i as u16, if i == 3 { 0 } else { 37 })
            .unwrap();
        let pixels: Vec<_> = (0..w as usize * h as usize * color.samples())
            .map(|n| (n * 83 + i * 11) as u8)
            .collect();
        writer.write_image_data(&pixels).unwrap();
    }
    drop(writer);
    bytes
}

#[test]
fn frames_match_image_including_alpha_rounding_restores_and_separate_posters() {
    for color in [ColorType::Rgb, ColorType::Rgba] {
        for (poster, plays) in [(true, 2), (false, 0)] {
            let bytes = animation(color, poster, plays);
            let reference = PngDecoder::new(Cursor::new(&bytes))
                .unwrap()
                .apng()
                .unwrap()
                .into_frames()
                .map(|frame| {
                    let frame = frame.unwrap();
                    let delay = Duration::from(frame.delay()).max(Duration::from_millis(10));
                    (frame.into_buffer().into_raw(), delay)
                })
                .collect();
            let expected =
                InlineRaster::from_frames(9, 5, reference, NonZeroU32::new(plays)).unwrap();
            assert_eq!(expected.frame_count(), 7);
            let budget = expected.retained_bytes();
            assert_eq!(decode(&bytes, budget).unwrap(), expected);
            assert!(decode(&bytes, budget - 1).is_none());
            assert!(decode(&bytes[..bytes.len() / 2], budget).is_none());
        }
    }
}

#[test]
fn apng_frame_cap_and_unsupported_depth_preserve_admission() {
    for (count, depth, accepted) in [
        (MAX_MEDIA_FRAMES, BitDepth::Eight, true),
        (MAX_MEDIA_FRAMES + 1, BitDepth::Eight, false),
        (2, BitDepth::Sixteen, false),
    ] {
        let mut bytes = Vec::new();
        let mut encoder = Encoder::new(&mut bytes, 1, 1);
        encoder.set_color(ColorType::Rgba);
        encoder.set_depth(depth);
        encoder.set_animated(count as u32, 1).unwrap();
        let mut writer = encoder.write_header().unwrap();
        for _ in 0..count {
            writer
                .write_image_data(&[0; 8][..(depth as usize / 2)])
                .unwrap();
        }
        drop(writer);
        assert_eq!(
            decode(&bytes, usize::MAX).map(|r| r.frame_count()),
            accepted.then_some(count)
        );
    }
}
