//! PNG stills and animations share one bounded reader. Retained animation
//! frames supply the canvases for subsequent disposal operations.
use super::{expand_to_rgba, frame_limit, image_limits, InlineRaster};
use image::{Delay, Pixel, Rgba};
use png::{BitDepth, BlendOp, ColorType, DisposeOp, FrameControl, InterlaceInfo};
use std::{io::Cursor, num::NonZeroU32, ops::Range, time::Duration};

type Reader<'a> = png::Reader<Cursor<&'a [u8]>>;

fn open(bytes: &[u8], budget: usize) -> Option<(Reader<'_>, usize)> {
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(bytes),
        png::Limits {
            bytes: image_limits().max_alloc?.try_into().ok()?,
        },
    );
    decoder.set_ignore_text_chunk(false);
    let size = decoder.read_header_info().ok()?.size();
    let limit = frame_limit(size, budget)?;
    decoder.set_transformations(png::Transformations::EXPAND);
    Some((decoder.read_info().ok()?, limit))
}

pub(super) fn poster(bytes: &[u8], size: (u32, u32), budget: usize) -> Option<Vec<u8>> {
    let (reader, _) = open(bytes, budget)?;
    if reader.info().size() != size {
        return None;
    }
    read_still(reader)
}

fn read_still(mut reader: Reader<'_>) -> Option<Vec<u8>> {
    let size = reader.info().size();
    let mut pixels = Vec::new();
    read_pixels(&mut reader, size, &mut pixels)?;
    reader.finish().ok()?;
    Some(pixels)
}

// PNG stores big-endian samples. Round to the nearest 8-bit value just as
// image does, including the low byte near a rounding boundary.
fn narrow(source: &[u8], samples: &mut [u8]) -> Option<()> {
    if source.len() != samples.len() * 2 {
        return None;
    }
    for (sample, bytes) in samples.iter_mut().zip(source.as_chunks::<2>().0) {
        *sample = ((u32::from(u16::from_be_bytes(*bytes)) + 128) / 257) as u8;
    }
    Some(())
}

// For noninterlaced rows the decoder's scratch buffer already holds a
// complete scanline. The destination may be packed or a slice of a canvas.
fn read_row(reader: &mut Reader<'_>, depth: BitDepth, dst: &mut [u8]) -> Option<()> {
    let row = reader.next_row().ok()??;
    match depth {
        BitDepth::Eight if row.data().len() == dst.len() => dst.copy_from_slice(row.data()),
        BitDepth::Sixteen => narrow(row.data(), dst)?,
        _ => return None,
    }
    Some(())
}

// This buffer can later become a retained full frame. A larger row or
// patch overwrites every channel, so avoid copying or doubling its capacity.
fn prepare_pixels(pixels: &mut Vec<u8>, len: usize) {
    if pixels.capacity() < len {
        *pixels = vec![0; len];
    } else {
        pixels.resize(len, 0);
    }
}

// Keep subframes tightly packed, independently of the canvas stride used
// by png's Adam7 decoder. Narrow 16-bit samples one row at a time instead of
// holding both a full native-depth image and its RGBA8 copy.
fn read_pixels(reader: &mut Reader<'_>, size: (u32, u32), pixels: &mut Vec<u8>) -> Option<()> {
    if let Some(frame) = reader.info().frame_control() {
        if (frame.width, frame.height) != size {
            return None;
        }
    }
    let (w, h) = (size.0 as usize, size.1 as usize);
    let (color, depth) = reader.output_color_type();
    prepare_pixels(pixels, w * h * 4);
    let stride = w * color.samples();
    let raw = pixels.get_mut(..stride * h)?;
    if depth == BitDepth::Eight && reader.info().size() == size {
        reader.next_frame(raw).ok()?;
    } else if reader.info().interlaced {
        let mut narrowed = Vec::new();
        while let Some(row) = reader.next_interlaced_row().ok()? {
            let InterlaceInfo::Adam7(pass) = row.interlace() else {
                return None;
            };
            let source = match depth {
                BitDepth::Eight => row.data(),
                BitDepth::Sixteen => {
                    narrowed.resize(row.data().len() / 2, 0);
                    narrow(row.data(), &mut narrowed)?;
                    &narrowed
                }
                _ => return None,
            };
            png::expand_interlaced_row(raw, stride, source, pass, color.samples() as u8 * 8);
        }
    } else {
        for dst in raw.chunks_exact_mut(stride) {
            read_row(reader, depth, dst)?;
        }
        // Consume the frame terminator before looking for the next header.
        if reader.next_row().ok()?.is_some() {
            return None;
        }
    }
    if color == ColorType::Indexed {
        return None;
    }
    expand_to_rgba(pixels, color.samples())
}

fn rows(frame: FrameControl, width: u32) -> impl Iterator<Item = Range<usize>> {
    (frame.y_offset..frame.y_offset + frame.height).map(move |y| {
        let start = (y * width + frame.x_offset) as usize * 4;
        start..start + frame.width as usize * 4
    })
}

fn blend_row(target: &mut [u8], source: &[u8]) {
    for (dst, src) in target
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(source.as_chunks::<4>().0)
    {
        Rgba::from_slice_mut(dst).blend(Rgba::from_slice(src));
    }
}

// Apply a frame to the canvas after disposal. Only Adam7 needs all the
// patch's pixels at once because its passes revisit the same output rows.
fn read_patch(
    reader: &mut Reader<'_>,
    canvas: &mut [u8],
    frame: FrameControl,
    scratch: &mut Vec<u8>,
) -> Option<()> {
    let width = reader.info().width;
    let row_bytes = frame.width as usize * 4;
    if reader.info().interlaced {
        read_pixels(reader, (frame.width, frame.height), scratch)?;
        for (row, source) in rows(frame, width).zip(scratch.chunks_exact(row_bytes)) {
            match frame.blend_op {
                BlendOp::Source => canvas[row].copy_from_slice(source),
                BlendOp::Over => blend_row(&mut canvas[row], source),
            }
        }
        return Some(());
    }

    let (color, depth) = reader.output_color_type();
    let stride = frame.width as usize * color.samples();
    let native = (color, depth) == (ColorType::Rgba, BitDepth::Eight);
    if frame.blend_op == BlendOp::Over && !native {
        prepare_pixels(scratch, row_bytes);
    }
    for row in rows(frame, width) {
        let dst = &mut canvas[row];
        match frame.blend_op {
            // Source replaces even transparent colors, so unpack directly.
            BlendOp::Source => {
                read_row(reader, depth, &mut dst[..stride])?;
                expand_to_rgba(dst, color.samples())?;
            }
            // Blend RGBA8 straight from the decoder's borrowed scanline.
            BlendOp::Over if native => {
                let row = reader.next_row().ok()??;
                if row.data().len() != row_bytes {
                    return None;
                }
                blend_row(dst, row.data());
            }
            BlendOp::Over => {
                read_row(reader, depth, &mut scratch[..stride])?;
                expand_to_rgba(scratch, color.samples())?;
                blend_row(dst, scratch);
            }
        }
    }
    reader.next_row().ok()?.is_none().then_some(())
}

// Composite a full Over frame in place. Read the retained canvas (or
// transparent black) only where a pixel isn't opaque.
fn over_canvas(pixels: &mut [u8], previous: Option<&[u8]>) {
    let previous = previous.map(|rgba| rgba.as_chunks::<4>().0);
    for (index, front) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        if front[3] != 255 {
            let mut background = Rgba(previous.map_or([0; 4], |rgba| rgba[index]));
            background.blend(Rgba::from_slice(front));
            *front = background.0;
        }
    }
}

pub(super) fn decode(bytes: &[u8], budget: usize) -> Option<InlineRaster> {
    let (mut reader, limit) = open(bytes, budget)?;
    let (w, h) = reader.info().size();
    let Some(&animation) = reader.info().animation_control() else {
        return InlineRaster::new(w, h, read_still(reader)?);
    };
    let (color, depth) = reader.output_color_type();
    let count = usize::try_from(animation.num_frames).ok()?;
    if color == ColorType::Indexed
        || !matches!(depth, BitDepth::Eight | BitDepth::Sixteen)
        || count == 0
        || count > limit
    {
        return None;
    }
    let mut limits = image_limits();
    // Preserve image's scratch admission, even though
    // we no longer allocate two persistent disposal canvases.
    for _ in 0..2 {
        limits.reserve_buffer(w, h, image::ColorType::Rgba8).ok()?;
    }
    // read_pixels narrows 16-bit channels before compositing. The packed
    // scratch image therefore costs one byte per expanded channel.
    limits
        .reserve_usize(w as usize * h as usize * color.samples())
        .ok()?;
    let mut first = reader.info().frame_control().copied();
    if first.is_none() {
        // Validate a separate poster, including Adam7 passes, without
        // allocating an entire native-depth canvas that no frame uses.
        while reader.next_interlaced_row().ok()?.is_some() {}
    }

    let canvas = w as usize * h as usize * 4;
    let mut frames: Vec<(Vec<u8>, Duration)> = Vec::with_capacity(count);
    // The canvas before the next frame is blank or a retained frame with
    // one pending Background clear. Previous restores that entire state.
    let mut base: Option<(usize, Option<FrameControl>)> = None;
    let mut scratch = Vec::new();
    for index in 0..count {
        let mut frame = match first.take() {
            Some(frame) => frame,
            None => *reader.next_frame_info().ok()?,
        };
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
            .reserve_buffer(fw, fh, image::ColorType::Rgba8)
            .ok()?;
        if matches!(color, ColorType::Rgb | ColorType::Grayscale) {
            frame.blend_op = BlendOp::Source;
        }
        // Full replacements need neither a copy nor the preceding disposal.
        let full = (fw, fh) == (w, h);
        let needs_clear = matches!(base, Some((_, Some(_))));
        let pixels = if full && (frame.blend_op == BlendOp::Source || !needs_clear) {
            read_pixels(&mut reader, (fw, fh), &mut scratch)?;
            if frame.blend_op == BlendOp::Over {
                over_canvas(&mut scratch, base.map(|(i, _)| frames[i].0.as_slice()));
            }
            std::mem::take(&mut scratch)
        } else {
            let mut pixels = if let Some((i, clear)) = base {
                let mut pixels = frames[i].0.clone();
                if let Some(clear) = clear {
                    for row in rows(clear, w) {
                        pixels[row].fill(0);
                    }
                }
                pixels
            } else {
                vec![0; canvas]
            };
            read_patch(&mut reader, &mut pixels, frame, &mut scratch)?;
            pixels
        };
        base = match frame.dispose_op {
            DisposeOp::None => Some((index, None)),
            DisposeOp::Background if full => None,
            DisposeOp::Background => Some((index, Some(frame))),
            DisposeOp::Previous => base,
        };
        let denom = if frame.delay_den == 0 {
            100
        } else {
            u32::from(frame.delay_den)
        };
        let delay = Delay::from_numer_denom_ms(u32::from(frame.delay_num) * 1000, denom);
        frames.push((pixels, Duration::from(delay).max(Duration::from_millis(10))));
    }
    reader.finish().ok()?;
    InlineRaster::from_frames(w, h, frames, NonZeroU32::new(animation.num_plays))
}
