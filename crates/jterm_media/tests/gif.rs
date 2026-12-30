use gif::{DisposalMethod, Encoder, Frame, Repeat};
use image::{codecs::gif::GifDecoder, AnimationDecoder};
use jterm_media::{decode, InlineRaster, MAX_MEDIA_FRAMES, MAX_MEDIA_PIXELS_BYTES};
use std::{io::Cursor, num::NonZeroU32, time::Duration};

fn encode(width: u16, height: u16, frames: &[Frame<'_>]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder =
        Encoder::new(&mut bytes, width, height, &[10, 20, 30, 210, 215, 220]).unwrap();
    encoder.set_repeat(Repeat::Finite(2)).unwrap();
    for frame in frames {
        encoder.write_frame(frame).unwrap();
    }
    drop(encoder);
    bytes
}

#[test]
fn patches_match_composited_frames_across_disposal_and_clipping() {
    use DisposalMethod::{Any, Background, Keep, Previous};

    // Include consecutive Previous frames after Background, so the pending
    // clear must survive both restores. Some patches cross the right/bottom
    // edge and one lies entirely outside the logical screen.
    let patches = [
        (0, 0, 7, 5, Keep),
        (1, 1, 3, 2, Background),
        (0, 2, 4, 3, Previous),
        (5, 1, 4, 3, Previous),
        (3, 4, 2, 3, Any),
        (8, 2, 2, 2, Background),
        (0, 0, 7, 5, Background),
        (1, 0, 2, 4, Keep),
    ];
    let mut frames = Vec::new();
    for (i, (left, top, width, height, dispose)) in patches.into_iter().enumerate() {
        let pixels: Vec<u8> = (0..width * height).map(|n| (n % 3 != 1) as u8).collect();
        frames.push(Frame {
            left,
            top,
            width,
            height,
            dispose,
            transparent: (i != 0).then_some(1),
            palette: (i % 2 == 1).then(|| vec![123, 45, 67, 200, 19, 35]),
            interlaced: i == 2,
            delay: i as u16,
            buffer: pixels.into(),
            ..Frame::default()
        });
    }

    let bytes = encode(7, 5, &frames);
    let reference = GifDecoder::new(Cursor::new(&bytes))
        .unwrap()
        .into_frames()
        .map(|frame| {
            let frame = frame.unwrap();
            let delay = Duration::from(frame.delay()).max(Duration::from_millis(10));
            (frame.into_buffer().into_raw(), delay)
        })
        .collect();
    let expected = InlineRaster::from_frames(7, 5, reference, NonZeroU32::new(3)).unwrap();
    let budget = expected.retained_bytes();
    assert_eq!(decode(&bytes, budget).unwrap(), expected);
    assert!(decode(&bytes, budget - 1).is_none());
}

#[test]
fn background_returns_to_blank_only_when_no_pixels_survive_the_clear() {
    use DisposalMethod::{Background, Keep, Previous};

    // A clipped Background patch leaves any pixels outside it intact.
    // Only the last oversized patch reaches the origin and clears them.
    let patches = [
        (1, 1, 2, 2, Background),
        (3, 2, 2, 2, Background),
        (0, 0, 2, 2, Previous),
        (0, 0, 1, 1, Keep),
        (1, 0, 5, 4, Background),
        (0, 1, 5, 4, Background),
        (0, 0, 5, 4, Background),
        (2, 1, 1, 1, Keep),
    ];
    let frames: Vec<_> = patches
        .into_iter()
        .enumerate()
        .map(|(n, (left, top, width, height, dispose))| Frame {
            left,
            top,
            width,
            height,
            dispose,
            interlaced: n % 2 == 1,
            transparent: (n == 6).then_some(1),
            buffer: vec![1; usize::from(width * height)].into(),
            ..Frame::default()
        })
        .collect();
    assert_pixels_match_image(4, 3, &frames);
}

#[test]
fn full_width_clears_survive_consecutive_previous_overlays_after_clipping() {
    use DisposalMethod::{Background, Keep, Previous};

    // Exact half-height, clipped right/bottom, below the screen, and
    // controls that leave either a column or more than half the rows.
    for clear in [
        (0, 2, 7, 4),
        (0, 3, 9, 8),
        (0, 0, 8, 7),
        (0, 9, 7, 8),
        (1, 1, 7, 7),
        (0, 5, 7, 8),
        // The dense copy strategy uses the visible rectangle. A
        // 7 × 8 canvas requires at least 2 columns and 2 rows.
        (1, 1, 1, 2),
        (1, 1, 2, 2),
        (1, 1, 4, 2),
        (2, 1, 3, 2),
        (0, 1, 7, 2),
        (1, 1, 5, 6),
        (3, 6, 8, 9),
        (4, 6, 8, 9),
        (3, 7, 8, 9),
        (8, 1, 8, 7),
    ] {
        let frames = [
            ((0, 0, 7, 8), Keep),
            (clear, Background),
            ((1, 2, 4, 3), Previous),
            ((3, 0, 2, 8), Previous),
            ((0, 7, 1, 1), Keep),
        ]
        .map(|((left, top, width, height), dispose)| Frame {
            left,
            top,
            width,
            height,
            dispose,
            interlaced: true,
            transparent: (dispose != Keep).then_some(1),
            buffer: (0..width * height)
                .map(|i| (i % 2) as u8)
                .collect::<Vec<_>>()
                .into(),
            ..Frame::default()
        });
        assert_pixels_match_image(7, 8, &frames);
    }
}

#[test]
fn dense_partial_clears_preserve_both_sides_at_the_visible_quarter_threshold() {
    use DisposalMethod::{Background, Keep, Previous};

    for w in [511u16, 512, 513, 1024, 2049, 4095, 4096] {
        let quarter = w.div_ceil(4);
        for (left, top, width) in [
            (quarter, 6, quarter - 1),
            (quarter, 6, quarter),
            (quarter, 6, quarter + 1),
            (w - quarter, 6, quarter + 1),
            (w - quarter + 1, 6, quarter + 1),
            (quarter, 7, quarter),
        ] {
            // Clip at the bottom and sometimes at the right edge.
            // The two temporary overlays must see the same cleared base.
            let patches = [
                (0, 0, w, 8, Keep),
                (left, top, width, 4, Background),
                (left, 6, 1, 2, Previous),
                (0, 0, 2, 1, Previous),
                (w - 1, 7, 1, 1, Keep),
            ];
            assert_solid_patches(w, 8, patches);
        }
    }
}

#[test]
fn narrow_columns_survive_partial_clears_and_repeated_restores() {
    use DisposalMethod::{Any, Background, Keep, Previous};

    for w in [511, 512, 513, 1024, 2047, 2048, 4096] {
        // Grow the kept span in both directions. Clear across a boundary,
        // then outside the span, then across whole rows. Finally expand
        // from exactly a quarter of the canvas to one column beyond it.
        let x = w / 2;
        let patches = [
            (w + 1, 0, 8, 3, Keep),
            (x, 0, 10, 9, Keep),
            (x - 4, 2, 9, 3, Any),
            (x + 8, 3, 10, 8, Keep),
            (x - 8, 1, 12, 3, Background),
            (x + 8, 0, 2, 9, Previous),
            (x - 8, 1, 2, 9, Previous),
            (1, 1, 8, 2, Background),
            (0, 3, w, 5, Background),
            (x + w / 4 - 5, 2, 1, 3, Any),
            (x - 5, 4, 3, 7, Keep),
            (w - 3, 0, 8, 3, Previous),
            (0, 0, w, 9, Background),
            (w - 3, 1, 8, 2, Keep),
            (0, 2, 4, 2, Previous),
        ];
        let frames = patches.map(|(left, top, width, height, dispose)| Frame {
            left,
            top,
            width,
            height,
            dispose,
            interlaced: true,
            transparent: (dispose != Keep).then_some(1),
            buffer: (0..width * height)
                .map(|i| (i % 2) as u8)
                .collect::<Vec<_>>()
                .into(),
            ..Frame::default()
        });
        assert_pixels_match_image(w, 9, &frames);
        let bytes = encode(w, 9, &frames);
        let budget = usize::from(w) * 9 * 4 * frames.len();
        assert_eq!(decode(&bytes, budget).unwrap().retained_bytes(), budget);
        assert!(decode(&bytes, budget - 1).is_none());
    }
}

#[test]
fn distant_kept_bands_survive_partial_clears_and_dense_transitions() {
    use DisposalMethod::{Any, Background, Keep, Previous};

    for w in [511u16, 512, 513, 1024, 2047, 2048, 2049, 4095, 4096] {
        // Start with distant bands on every row, grow to exactly four
        // bands per row, then exceed that threshold by one band on one
        // row. A full-width clear makes the next copy sparse again.
        let band = w.div_ceil(8);
        let patches = [
            (3, 0, 9, 7, Keep),
            (w - 6, 0, 12, 7, Any),
            (2 * band - 1, 0, 2, 7, Keep),
            (5 * band, 0, 1, 1, Keep),
            (6, 1, w - 9, 4, Background),
            (band, 3, 4, 3, Previous),
            (w - 4, 2, 1, 2, Previous),
            (0, 1, w, 4, Background),
            (w - 3, 1, 4, 7, Keep),
            (0, 3, w, 4, Keep),
            (w, 0, 1, 7, Previous),
        ];
        assert_solid_patches(w, 7, patches);
    }
}

#[test]
fn kept_pixels_repopulate_cleared_bands_after_temporary_overlays() {
    use DisposalMethod::{Any, Background, Keep, Previous};

    for w in [511u16, 512, 513, 1024, 2047, 2048, 4095, 4096] {
        let band = w.div_ceil(8);
        // Clear six bands and parts of the two outer bands. Only the
        // retained update after both overlays can fill the hole again.
        let patches = [
            (0, 0, w, 7, Keep),
            (band - 1, 1, 6 * band + 2, 5, Background),
            (band, 2, 2, 2, Previous),
            (w - band, 2, 2, 2, Previous),
            (2 * band, 1, 1, 1, Any),
            (w, 0, 1, 1, Previous),
            // Leave one pixel of the last band, then clip past it.
            (0, 0, w - 1, 7, Background),
            (band - 1, 0, 2, 7, Keep),
            (0, 0, 1, 1, Previous),
            (band + 1, 0, w, 8, Background),
            (0, 0, band - 1, 6, Background),
            (w - 1, 5, 2, 3, Keep),
            (0, 7, 1, 1, Previous),
        ];
        assert_solid_patches(w, 7, patches);
    }
}

#[test]
fn temporary_overlays_preserve_both_sides_of_a_sparse_clear() {
    use DisposalMethod::{Background, Keep, Previous};

    for w in [511u16, 512, 513, 1024, 2048, 4095, 4096] {
        let band = w.div_ceil(8);
        let left = 2 * band;
        let span = 4 * band;
        let patches = [
            // Keep exactly half the bands. Leave one column on the left
            // through two restores, then erase the whole strip.
            (left, 0, span, 7, Keep),
            (left + 1, 0, span, 7, Background),
            (left, 2, 3, 2, Previous),
            (0, 0, 1, 7, Previous),
            (left, 0, span, 7, Keep),
            (left, 0, span, 7, Background),
            (w, 0, 2, 2, Previous),
            // Split a single band, then span multiple bands and clip
            // vertically. A disjoint clear must leave all pixels intact.
            (left, 0, span, 7, Keep),
            (left + 1, 1, band - 2, 5, Background),
            (0, 0, 1, 1, Previous),
            (left, 0, span, 7, Keep),
            (left + 1, 2, span - 2, 7, Background),
            (w - 2, 2, 3, 2, Previous),
            (left, 0, span, 7, Keep),
            (left + span, 0, w, 7, Background),
            (0, 7, 1, 1, Previous),
        ];
        assert_solid_patches(w, 7, patches);
    }
}

fn assert_solid_patches<const N: usize>(
    w: u16,
    height: u16,
    patches: [(u16, u16, u16, u16, DisposalMethod); N],
) {
    use DisposalMethod::{Background, Previous};

    let mut frames = patches.map(|(left, top, width, height, dispose)| Frame {
        left,
        top,
        width,
        height,
        dispose,
        transparent: (dispose == Background).then_some(1),
        buffer: vec![1; usize::from(width * height)].into(),
        ..Frame::default()
    });
    assert_pixels_match_image(w, height, &frames);
    let budget = usize::from(w) * usize::from(height) * 4 * frames.len();
    // The patches are solid colors. Compare the interlaced encoding
    // against a full canvas without any occupancy tracking.
    for frame in &mut frames {
        frame.interlaced = true;
    }
    let bytes = encode(w, height, &frames);
    let actual = decode(&bytes, budget).unwrap();
    assert_eq!(actual.frame_count(), frames.len());
    assert!(decode(&bytes, budget - 1).is_none());
    let mut base = vec![[0u8; 4]; usize::from(w) * usize::from(height)];
    for ((rgba, _), (left, top, width, rows, dispose)) in actual.frames().zip(patches) {
        let mut canvas = base.clone();
        for y in top..(top + rows).min(height) {
            for x in left..(left + width).min(w) {
                canvas[usize::from(y * w + x)] = if dispose == Background {
                    [0; 4]
                } else {
                    [210, 215, 220, 255]
                };
            }
        }
        // The transparent Background frame shows the old canvas and
        // clears the rectangle only after display.
        let visible = if dispose == Background {
            &base
        } else {
            &canvas
        };
        assert!(rgba == visible.as_flattened());
        if dispose != Previous {
            base = canvas;
        }
    }
}

#[test]
fn kept_rows_survive_clipping_clears_and_temporary_overlays() {
    use DisposalMethod::{Any, Background, Keep, Previous};

    // Keep patches near both edges and clip the bottom two rows.
    let patches = [
        (0, 2, 3, 2, Keep),
        (4, 129, 5, 4, Any),
        (1, 61, 4, 3, Previous),
        (0, 3, 2, 2, Background),
        (0, 0, 5, 10, Previous),
        (1, 70, 3, 2, Keep),
        (9, 1, 3, 4, Keep),
        (2, 132, 3, 4, Keep),
        (0, 0, 7, 131, Background),
        (4, 128, 2, 1, Keep),
        (0, 1, 5, 4, Keep),
    ];
    let frames: Vec<_> = patches
        .into_iter()
        .enumerate()
        .map(|(n, (left, top, width, height, dispose))| Frame {
            left,
            top,
            width,
            height,
            dispose,
            interlaced: n % 2 == 1,
            transparent: (n == 4 || n == 8).then_some(1),
            buffer: (0..width * height)
                .map(|i| (i % 2) as u8)
                .collect::<Vec<_>>()
                .into(),
            ..Frame::default()
        })
        .collect();
    assert_pixels_match_image(7, 131, &frames);
}

#[test]
fn partial_clears_preserve_sparse_edges_and_discard_only_whole_rows() {
    use DisposalMethod::{Background, Keep, Previous};

    // Rows 3 and 128 border the first clear. Both must survive the
    // subsequent partial clears and restores.
    let patches = [
        (0, 0, 7, 131, Keep),
        (0, 4, 9, 124, Background),
        (2, 2, 3, 65, Background),
        (0, 3, 7, 1, Previous),
        (0, 127, 7, 6, Previous),
        (1, 40, 2, 2, Keep),
        (0, 39, 7, 3, Background),
        (0, 130, 7, 5, Background),
        (0, 133, 7, 2, Background),
        (0, 129, 7, 4, Background),
        (2, 3, 3, 1, Keep),
    ];
    let frames: Vec<_> = patches
        .into_iter()
        .enumerate()
        .map(|(n, (left, top, width, height, dispose))| Frame {
            left,
            top,
            width,
            height,
            dispose,
            interlaced: n % 2 == 0,
            transparent: (n > 0).then_some(1),
            buffer: (0..width * height)
                .map(|i| (i % 2) as u8)
                .collect::<Vec<_>>()
                .into(),
            ..Frame::default()
        })
        .collect();
    assert_pixels_match_image(7, 131, &frames);
}

#[test]
fn single_row_clears_survive_changes_between_sparse_and_dense_copies() {
    use DisposalMethod::{Background, Keep, Previous};

    // Fill alternate rows, reaching the sparse threshold exactly. Join
    // two runs, then clear a single row to split them again. A partial
    // clear must leave the surrounding pixels in the same row intact.
    let patches = [
        (0, 0, 7, Keep),
        (0, 2, 7, Keep),
        (0, 4, 7, Keep),
        (0, 6, 7, Keep),
        (0, 8, 7, Keep),
        (0, 3, 7, Keep),
        (0, 3, 9, Background),
        (1, 9, 4, Previous),
        (2, 4, 3, Background),
        (0, 0, 1, Previous),
        (0, 3, 7, Keep),
        (0, 9, 7, Keep),
        (0, 3, 7, Background),
        (0, 10, 7, Background),
        (3, 5, 3, Previous),
    ];
    let frames = patches.map(|(left, top, width, dispose)| Frame {
        left,
        top,
        width,
        height: 1,
        dispose,
        interlaced: true,
        buffer: vec![1; width as usize].into(),
        ..Frame::default()
    });
    assert_pixels_match_image(7, 10, &frames);
}

#[test]
fn excess_frames_and_oversized_patches_reject_the_whole_gif() {
    let pixel = Frame {
        width: 1,
        height: 1,
        buffer: (&[1][..]).into(),
        ..Frame::default()
    };
    let mut frames = vec![pixel.clone(); MAX_MEDIA_FRAMES];
    let bytes = encode(1, 1, &frames);
    assert_eq!(
        decode(&bytes, usize::MAX).unwrap().frame_count(),
        MAX_MEDIA_FRAMES
    );
    frames.push(pixel.clone());
    assert!(decode(&encode(1, 1, &frames), usize::MAX).is_none());

    // The prior decoder charged two 32 MiB canvases plus the patch.
    // Keep that allocation cutoff even when the patch itself is one pixel.
    let tiny_patch = encode(4096, 2048, std::slice::from_ref(&pixel));
    assert!(decode(&tiny_patch, usize::MAX).is_none());

    let oversized = Frame {
        width: 4097,
        buffer: vec![0; 4097].into(),
        ..pixel.clone()
    };
    assert!(decode(&encode(1, 1, &[pixel, oversized]), usize::MAX).is_none());
}

#[test]
fn clipped_patches_count_towards_the_total_pixel_work_limit() {
    // Each complete patch needs to be decoded, even on a one-pixel canvas.
    let mut patch = Frame {
        width: 256,
        height: 256,
        buffer: vec![1; 256 * 256].into(),
        ..Frame::default()
    };
    patch.make_lzw_pre_encoded();
    let count = MAX_MEDIA_PIXELS_BYTES / (4 * 256 * 256);
    let mut bytes = Vec::new();
    let mut encoder = Encoder::new(&mut bytes, 1, 1, &[0, 0, 0, 255, 255, 255]).unwrap();
    for _ in 0..count {
        encoder.write_lzw_pre_encoded_frame(&patch).unwrap();
    }
    let boundary = encoder.get_ref().len();
    encoder
        .write_frame(&Frame {
            width: 1,
            height: 1,
            buffer: (&[0][..]).into(),
            ..Frame::default()
        })
        .unwrap();
    drop(encoder);
    assert!(decode(&bytes, usize::MAX).is_none());
    bytes.truncate(boundary);
    bytes.push(0x3b); // GIF trailer
    assert_eq!(decode(&bytes, count * 4).unwrap().frame_count(), count);
}

#[test]
fn missing_palette_entries_keep_the_prior_pixel_and_truncation_rejects_the_clip() {
    let poster = Frame {
        width: 2,
        height: 1,
        buffer: (&[1, 1][..]).into(),
        ..Frame::default()
    };
    // The global palette has just two colors. The original RGBA decoder
    // leaves an out-of-table pixel transparent, even without a declared key.
    let patch = Frame {
        buffer: (&[255, 0][..]).into(),
        ..poster.clone()
    };
    let bytes = encode(2, 1, &[poster, patch]);
    let raster = decode(&bytes, 16).unwrap();
    let second = raster.sample(Duration::from_millis(10));
    assert_eq!(second.rgba, [210, 215, 220, 255, 10, 20, 30, 255]);
    for end in 0..bytes.len() {
        assert!(decode(&bytes[..end], 16).is_none(), "cut at {end}");
    }
}

#[test]
fn full_frames_match_image_with_transparency_and_pending_clears() {
    use DisposalMethod::{Background, Keep, Previous};

    let mut frames = Vec::new();
    for (n, (dispose, transparent)) in [
        (Keep, Some(0)),
        (Background, None),
        (Previous, Some(1)),
        (Previous, None),
        (Keep, Some(0)),
        (Keep, None),
        (Keep, Some(128)),
        (Background, Some(1)),
        (Keep, Some(1)),
    ]
    .into_iter()
    .enumerate()
    {
        let (width, height) = if n == 1 { (7, 5) } else { (33, 11) };
        let local = (5..=6).contains(&n);
        let pixels: Vec<u8> = (0..width * height)
            .map(|x| (x as u8).wrapping_add(n as u8) & if local { 255 } else { 1 })
            .collect();
        frames.push(Frame {
            width,
            height,
            dispose,
            transparent,
            palette: local.then(|| (0..768).map(|i| (i * 13 + 19) as u8).collect()),
            buffer: pixels.into(),
            ..Frame::default()
        });
    }
    assert_pixels_match_image(33, 11, &frames);
}

#[test]
fn narrow_interlaced_solid_frame_decodes_to_the_last_row() {
    // Reading the LZW stream three pixels at a time used to report this
    // complete, single-color GIF as truncated.
    let frame = Frame {
        width: 3,
        height: 4,
        interlaced: true,
        buffer: vec![0; 12].into(),
        ..Frame::default()
    };
    let bytes = encode(3, 4, &[frame]);
    let raster = decode(&bytes, 48).unwrap();
    assert_eq!(
        raster.sample(Duration::ZERO).rgba,
        [10, 20, 30, 255].repeat(12)
    );
}

#[test]
fn odd_width_frames_and_clipped_interlace_passes_cross_index_batches() {
    use DisposalMethod::{Background, Keep, Previous};

    let patches = [
        (0, 0, 257, 139, false, Keep),
        (0, 0, 257, 139, false, Keep),
        (3, 2, 259, 141, true, Background),
        (0, 0, 257, 139, true, Previous),
        (7, 3, 255, 135, false, Previous),
        (0, 0, 257, 139, false, Keep),
    ];
    let mut frames = Vec::new();
    for (n, (left, top, width, height, interlaced, dispose)) in patches.into_iter().enumerate() {
        let pixels: Vec<u8> = (0..usize::from(width) * usize::from(height))
            .map(|i| ((i / 13 + i / 29 + n) & 1) as u8)
            .collect();
        frames.push(Frame {
            left,
            top,
            width,
            height,
            interlaced,
            dispose,
            transparent: (n != 0).then_some(1),
            palette: (n % 2 == 1).then(|| vec![123, 45, 67, 200, 19, 35]),
            buffer: pixels.into(),
            ..Frame::default()
        });
    }
    assert_pixels_match_image(257, 139, &frames);
}

#[test]
fn missing_rows_in_a_clipped_final_batch_reject_the_entire_gif() {
    let mut patch = Frame {
        width: 257,
        height: 65,
        buffer: vec![1; 257 * 65].into(),
        ..Frame::default()
    };
    patch.make_lzw_pre_encoded();
    patch.height += 1; // The compressed data is one row short.
    let mut bytes = Vec::new();
    let mut encoder = Encoder::new(&mut bytes, 1, 1, &[0, 0, 0, 255, 255, 255]).unwrap();
    encoder.write_lzw_pre_encoded_frame(&patch).unwrap();
    drop(encoder);
    assert!(decode(&bytes, 4).is_none());
}

fn assert_pixels_match_image(width: u16, height: u16, frames: &[Frame<'_>]) {
    let bytes = encode(width, height, frames);
    let reference = GifDecoder::new(Cursor::new(&bytes))
        .unwrap()
        .into_frames()
        .map(|frame| frame.unwrap().into_buffer().into_raw());
    let actual = decode(&bytes, usize::MAX).unwrap();
    assert_eq!(actual.frame_count(), frames.len());
    for (n, ((pixels, _), expected)) in actual.frames().zip(reference).enumerate() {
        assert!(pixels == expected, "frame {n}");
    }
}
