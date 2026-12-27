use image::{
    codecs::webp::{WebPDecoder, WebPEncoder},
    AnimationDecoder, ExtendedColorType, ImageEncoder,
};
use jterm_media::{decode, InlineRaster, MAX_MEDIA_DIMENSION, MAX_MEDIA_FRAMES};
use std::{io::Cursor, num::NonZeroU32, time::Duration};

fn chunk(dst: &mut Vec<u8>, id: &[u8; 4], bytes: &[u8]) {
    dst.extend(id);
    dst.extend((bytes.len() as u32).to_le_bytes());
    dst.extend(bytes);
    if !bytes.len().is_multiple_of(2) {
        dst.push(0);
    }
}

fn still(w: u32, h: u32, alpha: bool, seed: u8) -> Vec<u8> {
    let (channels, color) = if alpha {
        (4, ExtendedColorType::Rgba8)
    } else {
        (3, ExtendedColorType::Rgb8)
    };
    let pixels = (0..w * h * channels)
        .map(|x| (x * 53 + u32::from(seed)) as u8)
        .collect::<Vec<_>>();
    let mut bytes = Vec::new();
    WebPEncoder::new_lossless(&mut bytes)
        .write_image(&pixels, w, h, color)
        .unwrap();
    bytes
}

const FRAME_BYTES: usize = 9 * 7 * 4;

fn animation(alpha: bool, plays: u16, count: usize) -> Vec<u8> {
    let mut data = b"WEBP".to_vec();
    let flags = if alpha { 0x12 } else { 0x02 };
    chunk(&mut data, b"VP8X", &[flags, 0, 0, 0, 8, 0, 0, 6, 0, 0]);
    let mut anim = [0; 6];
    anim[4..].copy_from_slice(&plays.to_le_bytes());
    chunk(&mut data, b"ANIM", &anim);
    for n in 0..count {
        let (x, y, w, h) = [(0u32, 0u32, 9u32, 7u32), (3, 0, 3, 3), (0, 1, 5, 5)][n % 3];
        let delay = [0, 1, 9, 10, 87, 0x00ff_ffff][n % 6];
        let mut frame = Vec::new();
        // Offsets are measured in units of two pixels.
        for value in [x, y, w - 1, h - 1, delay] {
            frame.extend(&value.to_le_bytes()[..3]);
        }
        // Exercise all combinations of blending and disposal on partial patches.
        frame.push((n % 4) as u8);
        frame.extend(&still(w, h, alpha, (n * 7) as u8)[12..]);
        chunk(&mut data, b"ANMF", &frame);
    }
    let mut output = Vec::new();
    chunk(&mut output, b"RIFF", &data);
    output
}

#[test]
fn webp_still_matches_image_on_odd_sized_canvases() {
    for alpha in [false, true] {
        for width in [1, 31, 32, 33, 65] {
            let bytes = still(width, 3, alpha, 23);
            let expected = image::load_from_memory(&bytes).unwrap().to_rgba8();
            let budget = expected.as_raw().len();
            assert_eq!(decode(&bytes, budget).unwrap().rgba(), expected.as_raw());
            assert!(decode(&bytes, budget - 1).is_none());
        }
    }
}

#[test]
fn simple_lossless_preserves_alpha_even_when_the_hint_is_clear() {
    // A tall image puts nonzero height bits in the same byte as the hint
    // and the mandatory version. The seed makes the first alpha zero.
    let mut bytes = still(3, 2049, true, 97);
    assert_eq!(&bytes[12..16], b"VP8L");
    assert_eq!(bytes[24], 0x12);
    let expected = image::load_from_memory(&bytes).unwrap().to_rgba8();
    assert_eq!(expected.as_raw()[3], 0);
    let budget = expected.as_raw().len();
    bytes[24] &= !0x10;
    assert_eq!(decode(&bytes, budget).unwrap().rgba(), expected.as_raw());
    assert!(decode(&bytes, budget - 1).is_none());
    for end in 0..bytes.len() {
        assert!(decode(&bytes[..end], budget).is_none(), "cut at {end}");
    }

    bytes[24] |= 0x20; // An unsupported VP8L version remains invalid.
    assert!(decode(&bytes, budget).is_none());
}

#[test]
fn extended_lossless_keeps_its_original_canvas_header() {
    // At byte 24 a VP8X header stores canvas width, not an alpha hint.
    let mut data = b"WEBP".to_vec();
    chunk(&mut data, b"VP8X", &[0, 0, 0, 0, 4, 0, 0, 2, 0, 0]);
    let simple = still(5, 3, false, 13);
    data.extend_from_slice(&simple[12..]);
    let mut extended = Vec::new();
    chunk(&mut extended, b"RIFF", &data);
    let expected = image::load_from_memory(&simple).unwrap().to_rgba8();
    assert_eq!(decode(&extended, 60).unwrap().rgba(), expected.as_raw());
}

#[test]
fn webp_preserves_compositing_loop_count_and_minimum_delay() {
    for alpha in [false, true] {
        for plays in [0, 1, 2, u16::MAX] {
            let bytes = animation(alpha, plays, 12);
            let reference = WebPDecoder::new(Cursor::new(&bytes))
                .unwrap()
                .into_frames()
                .map(|frame| {
                    let frame = frame.unwrap();
                    let delay = Duration::from(frame.delay()).max(Duration::from_millis(10));
                    (frame.into_buffer().into_raw(), delay)
                })
                .collect();
            let expected =
                InlineRaster::from_frames(9, 7, reference, NonZeroU32::new(plays.into())).unwrap();
            let budget = 12 * FRAME_BYTES;
            assert_eq!(decode(&bytes, budget).unwrap(), expected);
            assert!(decode(&bytes, budget - 1).is_none());
        }
    }
}

#[test]
fn webp_honors_frame_and_canvas_limits() {
    let bytes = animation(false, 0, MAX_MEDIA_FRAMES);
    assert_eq!(
        decode(&bytes, usize::MAX).unwrap().frame_count(),
        MAX_MEDIA_FRAMES
    );
    let too_many = animation(false, 0, MAX_MEDIA_FRAMES + 1);
    assert!(decode(&too_many, usize::MAX).is_none());
    let too_wide = still(MAX_MEDIA_DIMENSION + 1, 1, false, 0);
    assert!(decode(&too_wide, usize::MAX).is_none());
}

#[test]
fn truncated_webp_never_returns_a_partial_animation() {
    let bytes = animation(true, 1, 4);
    for cut in 0..bytes.len() {
        assert!(decode(&bytes[..cut], usize::MAX).is_none(), "cut at {cut}");
    }
}
