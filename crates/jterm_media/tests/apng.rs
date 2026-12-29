use image::{codecs::png::PngDecoder, AnimationDecoder};
use jterm_media::{decode, InlineRaster, MAX_MEDIA_FRAMES};
use png::{BitDepth, BlendOp, ColorType, DisposeOp, Encoder};
use std::{io::Cursor, num::NonZeroU32, time::Duration};

fn write_pixels(writer: &mut png::Writer<impl std::io::Write>, depth: BitDepth, pixels: Vec<u8>) {
    // Place 16-bit samples on the rounding boundary, e.g. 129 -> 1.
    let pixels = if depth == BitDepth::Sixteen {
        pixels
            .into_iter()
            .flat_map(|v| (u16::from(v) * 257).saturating_sub(128).to_be_bytes())
            .collect()
    } else {
        pixels
    };
    writer.write_image_data(&pixels).unwrap();
}

fn animation(color: ColorType, depth: BitDepth, poster: bool, plays: u32) -> Vec<u8> {
    use BlendOp::{Over, Source};
    use DisposeOp::{Background, None, Previous};

    let frames = [
        ((0, 0, 9, 5), None, Source),
        // image 0.25 saves the pre-clear pixels on Background. Keep the
        // following restores disjoint here and check overlap independently.
        ((1, 0, 4, 1), Background, Over),
        ((0, 1, 5, 3), Previous, Source),
        ((3, 3, 6, 2), Previous, Over),
        ((2, 2, 1, 1), None, Over),
        ((0, 0, 9, 5), Background, Source),
        ((0, 0, 9, 5), None, Over),
        ((0, 0, 9, 5), Previous, Over),
        ((5, 2, 3, 2), None, Over),
        // Both offset patches span all seven passes in the Adam7 fixtures.
        ((1, 0, 8, 5), None, Source),
        ((2, 0, 7, 5), None, Over),
    ];
    let mut bytes = Vec::new();
    let mut encoder = Encoder::new(&mut bytes, 9, 5);
    encoder.set_color(color);
    encoder.set_depth(depth);
    encoder.set_animated(frames.len() as u32, plays).unwrap();
    encoder.set_sep_def_img(poster).unwrap();
    let mut writer = encoder.write_header().unwrap();
    if poster {
        write_pixels(&mut writer, depth, vec![233; 45 * color.samples()]);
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
        let mut pixels: Vec<_> = (0..w as usize * h as usize * color.samples())
            .map(|n| (n * 83 + i * 11) as u8)
            .collect();
        if matches!(color, ColorType::GrayscaleAlpha | ColorType::Rgba)
            && blend == Over
            && (w, h) == (9, 5)
        {
            for (j, pixel) in pixels.chunks_exact_mut(color.samples()).enumerate() {
                *pixel.last_mut().unwrap() = [0, 1, 127, 254, 255][j % 5];
            }
        }
        write_pixels(&mut writer, depth, pixels);
    }
    drop(writer);
    bytes
}

#[test]
fn frames_match_image_including_alpha_rounding_restores_and_separate_posters() {
    for color in [
        ColorType::Grayscale,
        ColorType::GrayscaleAlpha,
        ColorType::Rgb,
        ColorType::Rgba,
    ] {
        for (poster, plays) in [(true, 2), (false, 0)] {
            let bytes = animation(color, BitDepth::Eight, poster, plays);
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
            assert_eq!(expected.frame_count(), 11);
            let budget = expected.retained_bytes();
            for bytes in [bytes, animation(color, BitDepth::Sixteen, poster, plays)] {
                assert_eq!(decode(&bytes, budget).unwrap(), expected);
                assert!(decode(&bytes, budget - 1).is_none());
                assert!(decode(&bytes[..bytes.len() / 2], budget).is_none());
            }
        }
    }
}

#[test]
fn indexed_animation_distinguishes_opaque_and_transparent_overlays() {
    for alpha in [false, true] {
        let mut bytes = Vec::new();
        let mut encoder = Encoder::new(&mut bytes, 3, 1);
        encoder.set_color(ColorType::Indexed);
        encoder.set_depth(BitDepth::Two);
        encoder.set_palette(&[1, 2, 3, 4, 5, 6, 7, 8, 9]);
        if alpha {
            encoder.set_trns(&[255, 0]);
        }
        encoder.set_animated(3, 1).unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[0]).unwrap();
        writer.set_frame_dimension(2, 1).unwrap();
        writer.set_frame_position(1, 0).unwrap();
        writer.set_blend_op(BlendOp::Over).unwrap();
        writer.write_image_data(&[0b0110_0000]).unwrap();
        writer.set_blend_op(BlendOp::Source).unwrap();
        writer.write_image_data(&[0b0110_0000]).unwrap();
        writer.finish().unwrap();

        let a = [1, 2, 3, 255];
        let b = [4, 5, 6, if alpha { 0 } else { 255 }];
        let c = [7, 8, 9, 255];
        let expected = [[a, a, a], [a, if alpha { a } else { b }, c], [a, b, c]];
        let raster = decode(&bytes, 36).unwrap();
        assert_eq!(raster.frame_count(), 3);
        assert!(decode(&bytes, 35).is_none());
        for ((rgba, _), frame) in raster.frames().zip(expected) {
            assert_eq!(rgba, frame.as_flattened());
        }
    }
}

#[test]
fn adam7_alpha_patches_match_the_same_animation_in_scanline_order() {
    // Same samples and controls as animation(), packed in Adam7 order
    // with no row filters. GA16 rounds at the same boundaries as write_pixels.
    for (color, bytes) in [
        (
            ColorType::Rgba,
            include_bytes!("data/adam7-rgba8-patches.png").as_slice(),
        ),
        (
            ColorType::GrayscaleAlpha,
            include_bytes!("data/adam7-ga16-patches.png").as_slice(),
        ),
    ] {
        let plain = animation(color, BitDepth::Eight, false, 0);
        let expected = decode(&plain, usize::MAX).unwrap();
        let budget = expected.retained_bytes();
        assert_eq!(decode(bytes, budget).unwrap(), expected);
        assert!(decode(bytes, budget - 1).is_none());
        assert!(decode(&bytes[..bytes.len() - 24], budget).is_none());
    }
}

#[test]
fn previous_restores_the_canvas_after_background_disposal() {
    use BlendOp::{Over, Source};
    use DisposeOp::{Background, None, Previous};

    let a = [10, 20, 30, 255];
    let b = [40, 50, 60, 255];
    let c = [70, 80, 90, 255];
    let clear = [0; 4];
    let transparent = [77, 88, 99, 0];
    for (full, depth) in [
        (false, BitDepth::Eight),
        (true, BitDepth::Eight),
        (false, BitDepth::Sixteen),
        (true, BitDepth::Sixteen),
    ] {
        let mut bytes = Vec::new();
        let mut encoder = Encoder::new(&mut bytes, 5, 1);
        encoder.set_color(ColorType::Rgba);
        encoder.set_depth(depth);
        encoder.set_animated(6, 1).unwrap();
        let mut writer = encoder.write_header().unwrap();
        let (left, patch) = if full {
            (0, vec![b; 5])
        } else {
            (1, vec![b; 2])
        };
        for (x, pixels, dispose, blend) in [
            (0, vec![a; 5], None, Source),
            (left, patch, Background, Source),
            (0, vec![c; 3], Previous, Source),
            (2, vec![c; 2], Previous, Over),
            (
                0,
                vec![transparent, transparent, transparent, transparent, b],
                Previous,
                Over,
            ),
            (4, vec![c], None, Source),
        ] {
            writer.reset_frame_position().unwrap();
            writer.set_frame_dimension(pixels.len() as u32, 1).unwrap();
            writer.set_frame_position(x, 0).unwrap();
            writer.set_dispose_op(dispose).unwrap();
            writer.set_blend_op(blend).unwrap();
            write_pixels(&mut writer, depth, pixels.into_flattened());
        }
        drop(writer);
        // The second frame has already cleared its rectangle before any
        // temporary overlay. Restoring it must never bring back b.
        let edge = if full { clear } else { a };
        let expected = [
            [a; 5],
            if full { [b; 5] } else { [a, b, b, a, a] },
            [c, c, c, edge, edge],
            [edge, clear, c, c, edge],
            [edge, clear, clear, edge, b],
            [edge, clear, clear, edge, c],
        ];
        let budget = 5 * 4 * expected.len();
        let raster = decode(&bytes, budget).unwrap();
        assert_eq!(raster.frame_count(), expected.len());
        for (i, (pixels, _)) in raster.frames().enumerate() {
            assert_eq!(
                pixels,
                expected[i].as_flattened(),
                "{depth:?} full={full} frame={i}"
            );
        }
        assert!(decode(&bytes, budget - 1).is_none());
    }
}

#[test]
fn wide_replacements_and_clears_preserve_the_surrounding_pixels() {
    use BlendOp::{Over, Source};
    use DisposeOp::{Background, None, Previous};

    let base = [12, 42, 33, 255];
    let hidden = [77, 88, 99, 0];
    // Straddle the half-width cutoff and include a clear spanning whole rows.
    for width in [3, 4, 5, 8] {
        for first in [None, Background] {
            let left = (8 - width) / 2;
            let frames = [
                ((0, 0, 8, 5), base, Source, first),
                ((left, 1, width, 3), hidden, Source, Background),
                ((3, 1, 2, 2), [10, 25, 66, 255], Over, Previous),
                ((1, 0, 6, 4), hidden, Source, Previous),
                ((0, 0, 8, 5), hidden, Over, None),
            ];
            let mut bytes = Vec::new();
            let mut encoder = Encoder::new(&mut bytes, 8, 5);
            encoder.set_color(ColorType::Rgba);
            encoder.set_animated(frames.len() as u32, 1).unwrap();
            let mut writer = encoder.write_header().unwrap();
            for ((x, y, w, h), color, blend, dispose) in frames {
                writer.reset_frame_position().unwrap();
                writer.set_frame_dimension(w, h).unwrap();
                writer.set_frame_position(x, y).unwrap();
                writer.set_blend_op(blend).unwrap();
                writer.set_dispose_op(dispose).unwrap();
                writer
                    .write_image_data(&color.repeat((w * h) as usize))
                    .unwrap();
            }
            writer.finish().unwrap();

            let budget = 8 * 5 * 4 * frames.len();
            let raster = decode(&bytes, budget).unwrap();
            assert!(decode(&bytes, budget - 1).is_none());
            assert_eq!(raster.frame_count(), frames.len());
            for (i, (pixels, _)) in raster.frames().enumerate() {
                let ((x, y, w, h), color, blend, _) = frames[i];
                for (j, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
                    let (col, row) = (j as u32 % 8, j as u32 / 8);
                    let cleared = (left..left + width).contains(&col) && (1..4).contains(&row);
                    let expected = if (x..x + w).contains(&col)
                        && (y..y + h).contains(&row)
                        && (blend == Source || color[3] == 255)
                    {
                        color
                    } else if first == Background || (i >= 2 && cleared) {
                        [0; 4]
                    } else {
                        base
                    };
                    assert_eq!(
                        *pixel, expected,
                        "{first:?} w={width} frame={i} ({col},{row})"
                    );
                }
            }
        }
    }
}

#[test]
fn sparse_rows_survive_partial_clears_and_repeated_temporary_overlays() {
    use BlendOp::{Over, Source};
    use DisposeOp::{Background, None, Previous};

    let opaque = [20, 30, 40, 255];
    let hidden = [10, 20, 30, 0];
    let frames = [
        ((0, 0, 6, 8), opaque, Source, Background),
        ((0, 0, 6, 2), hidden, Source, None),
        ((0, 6, 6, 2), opaque, Source, None),
        ((1, 1, 4, 6), opaque, Over, Background),
        ((0, 0, 6, 8), hidden, Over, Previous),
        ((0, 0, 3, 4), opaque, Source, Previous),
        ((5, 4, 1, 1), opaque, Over, None), // Five occupied rows.
        ((0, 4, 6, 3), hidden, Source, Background),
        ((2, 0, 2, 8), hidden, Over, Previous),
        ((5, 1, 1, 1), opaque, Source, None),
    ];
    let mut bytes = Vec::new();
    let mut encoder = Encoder::new(&mut bytes, 6, 8);
    encoder.set_color(ColorType::Rgba);
    encoder.set_animated(frames.len() as u32, 1).unwrap();
    let mut writer = encoder.write_header().unwrap();
    let mut canvas = [[0; 4]; 6 * 8];
    let mut expected = Vec::new();
    for ((x, y, w, h), color, blend, dispose) in frames {
        writer.reset_frame_position().unwrap();
        writer.set_frame_dimension(w, h).unwrap();
        writer.set_frame_position(x, y).unwrap();
        writer.set_blend_op(blend).unwrap();
        writer.set_dispose_op(dispose).unwrap();
        writer
            .write_image_data(&color.repeat((w * h) as usize))
            .unwrap();

        // Reference composition keeps an independent copy before each patch.
        let before = canvas;
        let indices =
            (y..y + h).flat_map(|row| (x..x + w).map(move |col| (row * 6 + col) as usize));
        if blend == Source || color[3] == 255 {
            for i in indices.clone() {
                canvas[i] = color;
            }
        }
        expected.push(canvas);
        match dispose {
            None => {}
            Background => indices.for_each(|i| canvas[i] = [0; 4]),
            Previous => canvas = before,
        }
    }
    writer.finish().unwrap();
    let budget = 6 * 8 * 4 * frames.len();
    assert!(decode(&bytes, budget - 1).is_none());
    let raster = decode(&bytes, budget).unwrap();
    assert_eq!(raster.retained_bytes(), budget);
    for (i, (pixels, _)) in raster.frames().enumerate() {
        assert_eq!(pixels, expected[i].as_flattened(), "frame {i}");
    }
}

#[test]
fn adam7_patches_use_their_own_row_stride_and_canvas_offsets() {
    // Three RGB frames encoded in Adam7 pass order, with no row filters.
    // The patches span multiple passes and are narrower than the 7x6 canvas.
    let bytes = include_bytes!("data/adam7-patches.png");
    let raster = decode(bytes, 7 * 6 * 4 * 3).unwrap();
    assert_eq!(raster.frame_count(), 3);
    for (index, (rgba, delay)) in raster.frames().enumerate() {
        assert_eq!(delay, Duration::from_millis(100));
        for (i, pixel) in rgba.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (i % 7, i / 7);
            let expected = if index == 2 && x == 4 && y < 5 {
                [220, 31, 42, 255]
            } else if index >= 1 && (2..5).contains(&x) && (1..5).contains(&y) {
                [75, 133, 209, 255]
            } else {
                [12, 25, 48, 255]
            };
            assert_eq!(pixel, &expected, "frame {index}, ({x},{y})");
        }
    }
    for cut in 0..bytes.len() {
        assert!(decode(&bytes[..cut], usize::MAX).is_none(), "cut at {cut}");
    }
}

#[test]
fn apng_frame_cap_applies_to_both_depths() {
    for (count, depth, accepted) in [
        (MAX_MEDIA_FRAMES, BitDepth::Eight, true),
        (MAX_MEDIA_FRAMES + 1, BitDepth::Eight, false),
        (MAX_MEDIA_FRAMES, BitDepth::Sixteen, true),
        (MAX_MEDIA_FRAMES + 1, BitDepth::Sixteen, false),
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

#[test]
fn repeated_over_patch_rows_preserve_offsets_and_disposal() {
    use image::{Pixel, Rgba};
    use DisposeOp::{Background, None, Previous};

    for width in [63, 64, 65] {
        let mut base = [[0; 4]; 70 * 8];
        for (y, row) in base.as_chunks_mut::<70>().0.iter_mut().enumerate() {
            row.fill([10, 20, 30, 123]);
            // Both margins vary independently of the repeated patch.
            row[2] = [y as u8, 0, 0, 255];
            row[3 + width] = [0, y as u8, 0, 255];
            row[2 + width] = [0, 0, (y / 3) as u8, 0];
        }
        let mut overlay = vec![[80, 70, 60, 127]; width];
        overlay[width - 1] = [21, 31, 41, 0];
        let mut blended = base;
        let mut cleared = base;
        for y in 1..7 {
            let patch = y * 70 + 3..y * 70 + 3 + width;
            for (pixel, &fg) in blended[patch.clone()].iter_mut().zip(&overlay) {
                Rgba::from_slice_mut(pixel).blend(&Rgba(fg));
            }
            cleared[patch].fill([0; 4]);
        }

        // After Background, try an exact fit and an inset, then cross
        // each edge by one pixel. Previous must preserve the pending clear.
        let patches = [
            (3, 1, width, 6),
            (4, 2, width - 1, 5),
            (2, 1, width, 6),
            (4, 1, width, 6),
            (3, 0, width, 6),
            (3, 2, width, 6),
            // Cover all four margins together, then touch the top
            // edge without overlapping the cleared pixels.
            (2, 0, width + 2, 8),
            (0, 0, width, 1),
            (0, 0, 70, 8),
        ];
        let count = 4 + patches.len();
        let mut bytes = Vec::new();
        let mut encoder = Encoder::new(&mut bytes, 70, 8);
        encoder.set_color(ColorType::Rgba);
        encoder.set_animated(count as u32, 1).unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer.set_dispose_op(None).unwrap();
        writer.write_image_data(base.as_flattened()).unwrap();
        writer.set_frame_dimension(width as u32, 6).unwrap();
        writer.set_frame_position(3, 1).unwrap();
        writer.set_blend_op(BlendOp::Over).unwrap();
        writer.set_dispose_op(Previous).unwrap();
        writer
            .write_image_data(&overlay.as_flattened().repeat(6))
            .unwrap();
        for disposal in [Background, Previous] {
            writer.set_dispose_op(disposal).unwrap();
            writer
                .write_image_data(&[1, 2, 3, 0].repeat(width * 6))
                .unwrap();
        }
        let mut expected = vec![base, blended, base, cleared];
        overlay.resize(70, [28, 62, 142, 99]);
        for (x, y, w, h) in patches {
            writer.reset_frame_position().unwrap();
            writer.set_frame_dimension(w as u32, h as u32).unwrap();
            writer.set_frame_position(x as u32, y as u32).unwrap();
            writer
                .write_image_data(&overlay[..w].as_flattened().repeat(h))
                .unwrap();
            let mut frame = cleared;
            for row in y..y + h {
                let start = row * 70 + x;
                for (pixel, &fg) in frame[start..start + w].iter_mut().zip(&overlay) {
                    Rgba::from_slice_mut(pixel).blend(&Rgba(fg));
                }
            }
            expected.push(frame);
        }
        writer.finish().unwrap();
        let budget = count * base.as_flattened().len();
        assert!(decode(&bytes, budget - 1).is_none());
        let raster = decode(&bytes, budget).unwrap();
        assert_eq!(raster.frame_count(), count);
        for ((pixels, _), expected) in raster.frames().zip(&expected) {
            assert_eq!(pixels, expected.as_flattened(), "patch width {width}");
        }
    }
}

#[test]
fn offset_patches_preserve_canvas_edges_and_transparent_colors() {
    use image::{Pixel, Rgba};

    let widths = [69, 31, 32, 33, 65, 31, 32, 33, 65];
    // Vary the packed row size around expand_to_rgba's 32-pixel blocks.
    // Source replaces every channel, even at zero alpha. Then overlap the
    // same areas using Over, varying both the front and back alpha.
    for color in [
        ColorType::Grayscale,
        ColorType::GrayscaleAlpha,
        ColorType::Rgb,
        ColorType::Rgba,
    ] {
        for depth in [BitDepth::Eight, BitDepth::Sixteen] {
            let mut bytes = Vec::new();
            let mut encoder = Encoder::new(&mut bytes, 69, 5);
            encoder.set_color(color);
            encoder.set_depth(depth);
            encoder.set_animated(widths.len() as u32, 1).unwrap();
            let mut writer = encoder.write_header().unwrap();
            let mut expected = Vec::new();
            let mut canvas = vec![0; 69 * 5 * 4];
            for (n, width) in widths.into_iter().enumerate() {
                let blend = if n < 5 {
                    BlendOp::Source
                } else {
                    BlendOp::Over
                };
                let (x, y, height) = if n == 0 { (0, 0, 5) } else { (3, 1, 3) };
                writer.reset_frame_position().unwrap();
                writer.set_frame_dimension(width, height).unwrap();
                writer.set_frame_position(x, y).unwrap();
                writer.set_blend_op(blend).unwrap();
                let mut pixels = Vec::new();
                for j in y..y + height {
                    for i in x..x + width {
                        let l = (i * 11 + j * 17 + n as u32) as u8;
                        let a = [0, 1, 127, 254, 255][(i as usize + n) % 5];
                        let rgba = match color {
                            ColorType::Grayscale => [l, l, l, 255],
                            ColorType::GrayscaleAlpha => [l, l, l, a],
                            ColorType::Rgb => [l, 22, 44, 255],
                            ColorType::Rgba => [l, 22, 44, a],
                            _ => unreachable!(),
                        };
                        if color == ColorType::GrayscaleAlpha {
                            pixels.extend([l, a]);
                        } else {
                            pixels.extend_from_slice(&rgba[..color.samples()]);
                        }
                        let offset = (j * 69 + i) as usize * 4;
                        let dst = &mut canvas[offset..offset + 4];
                        match blend {
                            BlendOp::Source => dst.copy_from_slice(&rgba),
                            BlendOp::Over => Rgba::from_slice_mut(dst).blend(&Rgba(rgba)),
                        }
                    }
                }
                write_pixels(&mut writer, depth, pixels);
                expected.push(canvas.clone());
            }
            drop(writer);
            let budget = canvas.len() * expected.len();
            let raster = decode(&bytes, budget).unwrap();
            assert_eq!(raster.frame_count(), expected.len());
            for ((got, _), wanted) in raster.frames().zip(expected) {
                assert_eq!(got, wanted, "{color:?} {depth:?}");
            }
            assert!(decode(&bytes[..bytes.len() - 16], budget).is_none());
        }
    }
}
