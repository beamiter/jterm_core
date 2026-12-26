//! Decode RGB(A)8 APNG frames into their final allocations. The immutable
//! timeline already retains the canvases needed by the disposal operations.
use super::{expand_pixels, frame_limit, image_limits, InlineRaster};
use image::{ColorType, Delay, Pixel, Rgba};
use png::{BlendOp, DisposeOp, FrameControl};
use std::{io::Cursor, num::NonZeroU32, ops::Range, time::Duration};

fn rows(frame: FrameControl, width: u32) -> impl Iterator<Item = Range<usize>> {
    (frame.y_offset..frame.y_offset + frame.height).map(move |y| {
        let start = (y * width + frame.x_offset) as usize * 4;
        start..start + frame.width as usize * 4
    })
}

fn dispose(base: &mut [u8], width: u32, previous: FrameControl, saved: Option<&[u8]>) {
    let restore = match previous.dispose_op {
        DisposeOp::None => return,
        DisposeOp::Background => None,
        DisposeOp::Previous => saved,
    };
    for row in rows(previous, width) {
        if let Some(source) = restore {
            base[row.clone()].copy_from_slice(&source[row]);
        } else {
            base[row].fill(0);
        }
    }
}

fn paint(base: &mut [u8], width: u32, frame: FrameControl, pixels: &[u8]) {
    for (row, source) in rows(frame, width).zip(pixels.chunks_exact(frame.width as usize * 4)) {
        let target = &mut base[row];
        match frame.blend_op {
            BlendOp::Source => target.copy_from_slice(source),
            BlendOp::Over => {
                for (dst, src) in target
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(source.as_chunks::<4>().0)
                {
                    Rgba::from_slice_mut(dst).blend(Rgba::from_slice(src));
                }
            }
        }
    }
}

pub(super) fn decode(bytes: &[u8], size: (u32, u32), budget: usize) -> Option<InlineRaster> {
    let limit = frame_limit(size, budget)?;
    let (w, h) = size;
    let mut limits = image_limits();
    // Preserve image's decoder settings and scratch admission, even though
    // we no longer allocate two persistent disposal canvases.
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: limits.max_alloc?.try_into().ok()?,
        },
    );
    decoder.set_ignore_text_chunk(false);
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info().ok()?;
    let animation = *reader.info().animation_control()?;
    let count = usize::try_from(animation.num_frames).ok()?;
    if count == 0 || count > limit {
        return None;
    }
    for _ in 0..2 {
        limits.reserve_buffer(w, h, ColorType::Rgba8).ok()?;
    }
    let raw_bytes = reader.output_buffer_size()?;
    limits.reserve_usize(raw_bytes).ok()?;
    if reader.info().frame_control().is_none() {
        // Validate the default image but do not count it as animation data.
        reader.next_frame(&mut vec![0; raw_bytes]).ok()?;
    }

    let canvas = w as usize * h as usize * 4;
    let mut frames: Vec<(Vec<u8>, Duration)> = Vec::with_capacity(count);
    let mut last: Option<FrameControl> = None;
    let mut saved: Option<usize> = None;
    let mut scratch = None;
    for index in 0..count {
        let mut pixels = scratch.take().unwrap_or_else(|| vec![0; canvas]);
        // Keep the original RGB decoder bound even though the allocation
        // also has room for the alpha channel added after decoding.
        let output = reader.next_frame(pixels.get_mut(..raw_bytes)?).ok()?;
        let frame = *reader.info().frame_control()?;
        let (fw, fh) = (frame.width, frame.height);
        if fw == 0
            || fh == 0
            || frame.x_offset.checked_add(fw)? > w
            || frame.y_offset.checked_add(fh)? > h
        {
            return None;
        }
        limits
            .clone()
            .reserve_buffer(fw, fh, ColorType::Rgba8)
            .ok()?;
        if output.color_type == png::ColorType::Rgb {
            expand_pixels(&mut pixels[..fw as usize * fh as usize * 4], |[r, g, b]| {
                [r, g, b, 255]
            })?;
        }
        // Full replacements need neither a copy nor the preceding disposal.
        if (fw, fh) != size || frame.blend_op == BlendOp::Over {
            let mut base = frames
                .last()
                .map_or_else(|| vec![0; canvas], |(rgba, _)| rgba.clone());
            if let Some(previous) = last {
                dispose(
                    &mut base,
                    w,
                    previous,
                    saved.map(|i| frames[i].0.as_slice()),
                );
            }
            paint(&mut base, w, frame, &pixels);
            // Only reuse packed rows. Adam7 subframes may leave gaps in the
            // buffer and must start from the same zero fill as the decoder.
            if !reader.info().interlaced {
                scratch = Some(pixels);
            }
            pixels = base;
        }
        // Match image's saved canvas: None and Background save the displayed
        // frame before disposal. Consecutive Previous frames reuse that save.
        if frame.dispose_op != DisposeOp::Previous {
            saved = Some(index);
        }
        last = Some(frame);
        let denom = if frame.delay_den == 0 {
            100
        } else {
            u32::from(frame.delay_den)
        };
        let delay = Delay::from_numer_denom_ms(u32::from(frame.delay_num) * 1000, denom);
        frames.push((pixels, Duration::from(delay).max(Duration::from_millis(10))));
    }
    InlineRaster::from_frames(w, h, frames, NonZeroU32::new(animation.num_plays))
}
