//! PNG stills and animations share one bounded reader. Retained animation
//! frames supply the canvases for subsequent disposal operations.
use super::{expand_to_rgba, frame_limit, image_limits, InlineRaster};
use image::Delay;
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
    let header = decoder.read_header_info().ok()?;
    let limit = frame_limit(header.size(), budget)?;
    // The palette lookup can write RGBA directly, even without a tRNS
    // chunk. This avoids expanding an entire packed RGB image in place.
    let transform = if header.color_type == ColorType::Indexed {
        png::Transformations::ALPHA
    } else {
        png::Transformations::EXPAND
    };
    decoder.set_transformations(transform);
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
    let pixels = read_pixels(&mut reader)?;
    reader.finish().ok()?;
    Some(pixels)
}

// PNG stores big-endian samples. Round to the nearest 8-bit value just as
// image does, including the low byte near a rounding boundary.
fn narrow(source: &[u8], samples: &mut [u8]) -> Option<()> {
    if source.len() != samples.len() * 2 {
        return None;
    }
    // Keep the rounding bias in 16-bit lanes. Saturation is exact because
    // every sum from 65535 through 65535 + 128 divides by 257 to give 255.
    for (sample, bytes) in samples.iter_mut().zip(source.as_chunks::<2>().0) {
        *sample = (u16::from_be_bytes(*bytes).saturating_add(128) / 257) as u8;
    }
    Some(())
}

fn unpack_rgba(source: &[u8], color: ColorType, depth: BitDepth, dst: &mut [u8]) -> Option<()> {
    let len = dst.len() / 4 * color.samples();
    match depth {
        BitDepth::Eight if source.len() == len => dst[..len].copy_from_slice(source),
        BitDepth::Sixteen => narrow(source, &mut dst[..len])?,
        _ => return None,
    }
    expand_to_rgba(dst, color.samples())
}

// A still or a complete frame decodes into its final allocation. Narrow
// 16-bit channels one row at a time before expanding to RGBA.
fn read_pixels(reader: &mut Reader<'_>) -> Option<Vec<u8>> {
    let size = reader.info().size();
    if let Some(frame) = reader.info().frame_control() {
        if (frame.width, frame.height) != size {
            return None;
        }
    }
    let (w, h) = (size.0 as usize, size.1 as usize);
    let (color, depth) = reader.output_color_type();
    if color == ColorType::Indexed || !matches!(depth, BitDepth::Eight | BitDepth::Sixteen) {
        return None;
    }
    let mut pixels = vec![0; w * h * 4];
    let stride = w * color.samples();
    let raw = pixels.get_mut(..stride * h)?;
    if depth == BitDepth::Eight {
        reader.next_frame(raw).ok()?;
    } else if reader.info().interlaced {
        let mut narrowed = vec![0; stride];
        while let Some(row) = reader.next_interlaced_row().ok()? {
            let InterlaceInfo::Adam7(pass) = row.interlace() else {
                return None;
            };
            let source = narrowed.get_mut(..row.data().len() / 2)?;
            narrow(row.data(), source)?;
            png::expand_interlaced_row(raw, stride, source, pass, color.samples() as u8 * 8);
        }
    } else {
        for dst in raw.chunks_exact_mut(stride) {
            narrow(reader.next_row().ok()??.data(), dst)?;
        }
        // Consume the frame terminator before looking for the next header.
        if reader.next_row().ok()?.is_some() {
            return None;
        }
    }
    expand_to_rgba(&mut pixels, color.samples())?;
    Some(pixels)
}

fn row_indices(frame: FrameControl) -> Range<usize> {
    frame.y_offset as usize..(frame.y_offset + frame.height) as usize
}

fn rows(frame: FrameControl, width: u32) -> impl Iterator<Item = Range<usize>> {
    row_indices(frame).map(move |y| {
        let start = (y * width as usize + frame.x_offset as usize) * 4;
        start..start + frame.width as usize * 4
    })
}

// A pending Background must leave transparent black. Without a pending
// clear, Source replaces every channel in its rectangle, even at zero alpha.
fn restore_canvas(
    previous: &[u8],
    occupied: &[u8],
    width: u32,
    clear: Option<FrameControl>,
    frame: FrameControl,
) -> Vec<u8> {
    if let Some(mut pixels) = super::sparse_canvas(previous, occupied, width as usize * 4) {
        // Full-width clears have already removed their rows from the set.
        if let Some(rect) = clear.filter(|rect| rect.width < width) {
            for (&used, row) in occupied[row_indices(rect)].iter().zip(rows(rect, width)) {
                if used != 0 {
                    pixels[row].fill(0);
                }
            }
        }
        return pixels;
    }
    let skip = clear.or((frame.blend_op == BlendOp::Source).then_some(frame));
    // Split the copy only when it skips at least as many pixels as it
    // preserves on each affected row. Narrow cuts favor a contiguous copy.
    if let Some(skip) = skip.filter(|rect| rect.width * 2 >= width) {
        return super::copy_around(previous, rows(skip, width));
    }
    let mut pixels = previous.to_vec();
    if let Some(clear) = clear {
        for row in rows(clear, width) {
            pixels[row].fill(0);
        }
    }
    pixels
}

#[inline]
fn over(bg: [u8; 4], fg: [u8; 4]) -> [u8; 4] {
    match fg[3] {
        0 => bg,
        255 => fg,
        _ => translucent_over(bg, fg),
    }
}

// Single pixels use the same normalized values as the correction table.
const UNIT: [f32; 256] = {
    let mut values = [0.0; 256];
    let mut i = 0;
    while i < values.len() {
        values[i] = i as f32 / 255.0;
        i += 1;
    }
    values
};

// Keep channel unpacking out of the transparent and opaque paths.
#[inline(never)]
fn translucent_over(bg: [u8; 4], fg: [u8; 4]) -> [u8; 4] {
    blend(bg, fg, |x| UNIT[x as usize])
}

// Preserve image::Pixel::blend's f32 operation order. Using a reciprocal
// can change the low bit.
#[inline]
fn blend(bg: [u8; 4], fg: [u8; 4], unit: impl Fn(u8) -> f32) -> [u8; 4] {
    let front = unit(fg[3]);
    let back = unit(bg[3]);
    // The foreground is translucent, so alpha is positive.
    let alpha = back + front - back * front;
    let channel = |i: usize| {
        let color = unit(fg[i]) * front + unit(bg[i]) * back * (1.0 - front);
        (255.0 * (color / alpha)) as u8
    };
    [channel(0), channel(1), channel(2), (255.0 * alpha) as u8]
}

// Adam7 revisits rows but visits each pixel exactly once. Apply each
// sample directly to the retained canvas, even when blending Over.
fn read_patch(
    reader: &mut Reader<'_>,
    canvas: &mut [u8],
    frame: FrameControl,
    scratch: &mut Vec<u8>,
) -> Option<()> {
    // (first column, first row, column step, row step), relative to the patch.
    let interlaced = reader.info().interlaced;
    let passes: &[(usize, usize, usize, usize)] = if interlaced {
        &[
            (0, 0, 8, 8),
            (4, 0, 8, 8),
            (0, 4, 4, 8),
            (2, 0, 4, 4),
            (0, 2, 2, 4),
            (1, 0, 2, 2),
            (0, 1, 1, 2),
        ]
    } else {
        &[(0, 0, 1, 1)]
    };
    let width = reader.info().width;
    let (color, depth) = reader.output_color_type();
    let native = (color, depth) == (ColorType::Rgba, BitDepth::Eight);
    // Borrow native RGBA8 directly. Other formats need at most one
    // conversion row, shared across all passes and subsequent patches.
    if !native && (interlaced || frame.blend_op == BlendOp::Over) && scratch.is_empty() {
        scratch.resize(width as usize * 4, 0);
    }
    for (pass, &(x, y, dx, dy)) in passes.iter().enumerate() {
        let count = (frame.width as usize).saturating_sub(x).div_ceil(dx);
        if count == 0 {
            continue;
        }
        for (line, range) in rows(frame, width).skip(y).step_by(dy).enumerate() {
            let row = reader.next_interlaced_row().ok()??;
            if interlaced {
                let expected = png::Adam7Info::new(pass as u8 + 1, line as u32, frame.width);
                if !matches!(row.interlace(), InterlaceInfo::Adam7(info) if *info == expected) {
                    return None;
                }
            }
            let dst = &mut canvas[range][x * 4..];
            if dx == 1 && frame.blend_op == BlendOp::Source {
                // Contiguous replacements can unpack directly in the canvas.
                unpack_rgba(row.data(), color, depth, dst)?;
                continue;
            }
            let source = if native {
                if row.data().len() != count * 4 {
                    return None;
                }
                row.data()
            } else {
                let rgba = &mut scratch[..count * 4];
                unpack_rgba(row.data(), color, depth, rgba)?;
                rgba
            };
            let pixels = dst.as_chunks_mut::<4>().0.iter_mut().step_by(dx);
            for (dst, src) in pixels.zip(source.as_chunks::<4>().0) {
                match frame.blend_op {
                    BlendOp::Source => *dst = *src,
                    BlendOp::Over => *dst = over(*dst, *src),
                }
            }
        }
    }
    reader.next_interlaced_row().ok()?.is_none().then_some(())
}

// Background removed exactly the intersection of the two rectangles.
// A shifted overlay may still need the retained pixels along four edges.
// Group equal rows independently in each region so a change along one
// edge does not force a new blend across the rest of the row.
fn over_after_clear(
    pixels: &mut [u8],
    previous: &[u8],
    width: u32,
    frame: FrameControl,
    clear: FrameControl,
) {
    let x = frame.x_offset..frame.x_offset + frame.width;
    let y = frame.y_offset..frame.y_offset + frame.height;
    let left = x.start.max(clear.x_offset);
    let top = y.start.max(clear.y_offset);
    let right = x.end.min(clear.x_offset + clear.width);
    let bottom = y.end.min(clear.y_offset + clear.height);
    if left >= right || top >= bottom {
        return over_canvas(pixels, Some(previous), width, frame);
    }
    let mut blend = |cols: Range<u32>, rows: Range<u32>, background| {
        if !cols.is_empty() && !rows.is_empty() {
            let part = FrameControl {
                x_offset: cols.start,
                y_offset: rows.start,
                width: cols.end - cols.start,
                height: rows.end - rows.start,
                ..frame
            };
            over_canvas(pixels, background, width, part);
        }
    };
    blend(x.clone(), y.start..top, Some(previous));
    blend(x.clone(), bottom..y.end, Some(previous));
    blend(x.start..left, top..bottom, Some(previous));
    blend(right..x.end, top..bottom, Some(previous));
    blend(left..right, top..bottom, None);
}

// Compare both inputs before replacing the foreground in place. A repeated
// scanline can still produce different pixels over a changing background.
fn over_canvas(pixels: &mut [u8], previous: Option<&[u8]>, width: u32, frame: FrameControl) {
    // On narrow images per-row comparisons can cost more than a single
    // pass over the frame. Keep rows shorter than 64 bytes together.
    if width < 16 {
        // Only complete frames take this path on a narrow canvas.
        debug_assert_eq!(frame.width, width);
        debug_assert_eq!(pixels.len(), width as usize * frame.height as usize * 4);
        return over_pixels(pixels, previous);
    }
    let stride = width as usize * 4;
    let mut lines = rows(frame, width).peekable();
    while let Some(row) = lines.next() {
        // Opaque foreground is already the final output. Its repetitions
        // can span changing background rows without reading or copying them.
        let opaque = pixels[row.clone()]
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| px[3] == 255);
        let mut end = row.end;
        while let Some(next) = lines.next_if(|next| {
            pixels[row.clone()] == pixels[next.clone()]
                && (opaque || previous.is_none_or(|bg| bg[row.clone()] == bg[next.clone()]))
        }) {
            end = next.end;
        }
        if opaque {
            continue;
        }
        over_pixels(
            &mut pixels[row.clone()],
            previous.map(|bg| &bg[row.clone()]),
        );
        for offset in (row.start + stride..end).step_by(stride) {
            pixels.copy_within(row.clone(), offset);
        }
    }
}

fn over_pixels(pixels: &mut [u8], previous: Option<&[u8]>) {
    const BLOCK: usize = 8;
    let pixels = pixels.as_chunks_mut::<4>().0;
    if let Some(previous) = previous {
        // Eight translucent pixels can run the same operations without
        // per-pixel branches. Direct conversion lets the compiler
        // vectorize normalization without gathering from the lookup table.
        let (fronts, tail) = pixels.as_chunks_mut::<BLOCK>();
        let (backs, prev_tail) = previous.as_chunks::<4>().0.as_chunks::<BLOCK>();
        for (front, back) in fronts.iter_mut().zip(backs) {
            if front.iter().all(|px| !matches!(px[3], 0 | 255)) {
                for (fg, bg) in front.iter_mut().zip(back) {
                    *fg = blend(*bg, *fg, |x| f32::from(x) / 255.0);
                }
            } else if front.iter().all(|px| px[3] == 0) {
                *front = *back;
            } else if front.iter().all(|px| matches!(px[3], 0 | 255)) {
                // Binary alpha selects all four bytes, including hidden RGB.
                // Repeating the alpha byte makes the mask endian-independent.
                for (fg, bg) in front.iter_mut().zip(back) {
                    let mask = u32::from_ne_bytes([fg[3]; 4]);
                    *fg = ((u32::from_ne_bytes(*fg) & mask) | (u32::from_ne_bytes(*bg) & !mask))
                        .to_ne_bytes();
                }
            } else {
                for (fg, bg) in front.iter_mut().zip(back) {
                    *fg = over(*bg, *fg);
                }
            }
        }
        for (fg, bg) in tail.iter_mut().zip(prev_tail) {
            *fg = over(*bg, *fg);
        }
    } else {
        // Over transparent black, the f32 multiply/divide round trip can
        // lose one unit to truncation. One bit per (alpha, channel) stores
        // the exact correction in 8 KiB without a division per channel.
        static TRUNCATED: [[u64; 4]; 256] = {
            let mut table = [[0; 4]; 256];
            let mut alpha = 1;
            while alpha < 255 {
                let a = UNIT[alpha];
                let mut channel = 0;
                while channel < 256 {
                    let result = (255.0 * ((UNIT[channel] * a) / a)) as u8;
                    let loss = channel - result as usize;
                    assert!(loss <= 1);
                    table[alpha][channel / 64] |= (loss as u64) << (channel % 64);
                    channel += 1;
                }
                alpha += 1;
            }
            table
        };

        let blend_pixel = |pixel: &mut [u8; 4]| {
            if pixel[3] == 0 {
                *pixel = [0; 4];
            } else if pixel[3] != 255 {
                let row = &TRUNCATED[pixel[3] as usize];
                for c in &mut pixel[..3] {
                    *c -= ((row[*c as usize / 64] >> (*c % 64)) & 1) as u8;
                }
            }
        };
        // Over transparent black a binary alpha mask either keeps the
        // entire pixel or clears it, including any hidden RGB. Partial
        // alpha still needs the exact truncation correction above.
        let (blocks, tail) = pixels.as_chunks_mut::<BLOCK>();
        for block in blocks {
            if block.iter().all(|px| matches!(px[3], 0 | 255)) {
                for pixel in block {
                    let mask = u32::from_ne_bytes([pixel[3]; 4]);
                    *pixel = (u32::from_ne_bytes(*pixel) & mask).to_ne_bytes();
                }
            } else {
                for pixel in block {
                    blend_pixel(pixel);
                }
            }
        }
        for pixel in tail {
            blend_pixel(pixel);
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
    // An opaque palette still has three meaningful channels for the
    // original scratch charge and can replace pixels without blending.
    let packed = if reader.info().color_type == ColorType::Indexed && reader.info().trns.is_none() {
        ColorType::Rgb
    } else {
        color
    };
    let mut limits = image_limits();
    // Preserve image's scratch admission, even though
    // we no longer allocate two persistent disposal canvases.
    for _ in 0..2 {
        limits.reserve_buffer(w, h, image::ColorType::Rgba8).ok()?;
    }
    // Keep the original admission charge for packed frame data even
    // when the patch is converted directly into its destination.
    limits
        .reserve_usize(w as usize * h as usize * packed.samples())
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
    // Track possible nonzero bytes, including hidden RGB under zero alpha.
    // Previous keeps both this map and the pending disposal unchanged.
    let mut occupied = vec![0; h as usize];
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
        if matches!(packed, ColorType::Rgb | ColorType::Grayscale) {
            frame.blend_op = BlendOp::Source;
        }
        let full = (fw, fh) == (w, h);
        // Blend large overlays in matching rows after decoding. Narrow
        // frames with pending clears keep the single-pass compositor.
        let defer_over = frame.blend_op == BlendOp::Over
            && ((fw >= 64 && fh > 1) || (full && !matches!(base, Some((_, Some(_))))));
        if defer_over {
            frame.blend_op = BlendOp::Source;
        }
        let mut pixels = if full && frame.blend_op == BlendOp::Source {
            read_pixels(&mut reader)?
        } else {
            let mut pixels = if let Some((i, clear)) = base {
                restore_canvas(&frames[i].0, &occupied, w, clear, frame)
            } else {
                vec![0; canvas]
            };
            read_patch(&mut reader, &mut pixels, frame, &mut scratch)?;
            pixels
        };
        if defer_over {
            match base {
                Some((i, Some(clear))) => {
                    over_after_clear(&mut pixels, &frames[i].0, w, frame, clear)
                }
                Some((i, None)) => over_canvas(&mut pixels, Some(&frames[i].0), w, frame),
                None => over_canvas(&mut pixels, None, w, frame),
            }
        }
        base = match frame.dispose_op {
            DisposeOp::None => {
                occupied[row_indices(frame)].fill(1);
                Some((index, None))
            }
            // Clearing a patch on a blank canvas leaves it blank.
            DisposeOp::Background if full || base.is_none() => {
                occupied.fill(0);
                None
            }
            DisposeOp::Background => {
                if fw == w {
                    occupied[row_indices(frame)].fill(0);
                }
                Some((index, Some(frame)))
            }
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

#[cfg(test)]
mod tests {
    use super::{narrow, over, over_canvas, over_pixels};
    use image::{Pixel, Rgba};
    use png::FrameControl;

    #[test]
    fn narrow_rounds_every_16_bit_sample_to_the_nearest_byte() {
        let source: Vec<_> = (0..=u16::MAX).flat_map(u16::to_be_bytes).collect();
        let mut samples = vec![0; source.len() / 2];
        narrow(&source, &mut samples).unwrap();
        for (value, sample) in samples.into_iter().enumerate() {
            assert_eq!(sample, ((value + 128) / 257) as u8, "sample {value}");
        }
    }

    #[test]
    fn repeated_rows_require_matching_foreground_and_background() {
        // Run boundaries differ in the two inputs. Change only the last
        // pixel, including hidden RGB revealed by a transparent foreground.
        for width in [1, 7, 8, 15, 16, 17, 63, 257] {
            let mut front = Vec::new();
            let mut back = Vec::new();
            let mut expected = Vec::new();
            for (fg, bg) in [(0, 0), (0, 0), (0, 1), (1, 1), (1, 1), (0, 1), (0, 0)] {
                for x in 0..width {
                    let (ink, paper) = if x + 1 == width {
                        ([21, 50, 80, fg * 255], [33, bg, 247, 0])
                    } else {
                        ([x as u8, 32, 6, 123], [77, 93, 147, 8])
                    };
                    front.extend(ink);
                    back.extend(paper);
                    let mut pixel = Rgba(paper);
                    pixel.blend(&Rgba(ink));
                    expected.extend(pixel.0);
                }
            }
            let mut pixels = front.clone();
            let frame = FrameControl {
                width,
                height: 7,
                ..Default::default()
            };
            over_canvas(&mut pixels, Some(&back), width, frame);
            assert_eq!(pixels, expected, "width {width}");
            let blank: Vec<_> = front
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|&px| over([0; 4], px))
                .collect();
            over_canvas(&mut front, None, width, frame);
            assert_eq!(front, blank, "blank at width {width}");
        }
    }

    #[test]
    fn opaque_rows_stop_before_a_single_changed_alpha_in_an_offset_patch() {
        let width = 71;
        let frame = FrameControl {
            width: 67,
            height: 7,
            x_offset: 1,
            y_offset: 1,
            ..Default::default()
        };
        let mut front = vec![14; width as usize * 9 * 4];
        let back: Vec<_> = (0..front.len()).map(|i| (i * 37) as u8).collect();
        for (row, alpha) in super::rows(frame, width).zip([255, 255, 255, 254, 0, 255, 255]) {
            for pixel in front[row.clone()].as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
            front[row.end - 1] = alpha;
        }
        for previous in [None, Some(back.as_slice())] {
            let mut expected = front.clone();
            for row in super::rows(frame, width) {
                for offset in row.step_by(4) {
                    let pixel = &mut expected[offset..offset + 4];
                    let mut base = Rgba(
                        previous.map_or([0; 4], |bg| bg[offset..offset + 4].try_into().unwrap()),
                    );
                    base.blend(Rgba::from_slice(pixel));
                    pixel.copy_from_slice(&base.0);
                }
            }
            let mut actual = front.clone();
            over_canvas(&mut actual, previous, width, frame);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn cleared_background_preserves_blend_rounding_for_every_channel_and_alpha() {
        for a in 0..=u8::MAX {
            let mut pixels: Vec<_> = (0..=u8::MAX)
                .map(|c| [c, 255 - c, c.wrapping_mul(31), a])
                .collect();
            let expected: Vec<_> = pixels
                .iter()
                .map(|&fg| {
                    let mut result = Rgba([0; 4]);
                    result.blend(&Rgba(fg));
                    result.0
                })
                .collect();
            over_pixels(pixels.as_flattened_mut(), None);
            assert_eq!(pixels, expected, "foreground alpha {a}");
        }
    }

    #[test]
    fn cleared_blocks_and_short_tails_match_image_for_every_alpha_pattern() {
        // Every arrangement of transparent, translucent and opaque pixels
        // occurs in a full block. Exercise a different tail length on each pass.
        for pattern in 0..3_usize.pow(8) {
            let input: [[u8; 4]; 15] = std::array::from_fn(|i| {
                let alpha = [0, 127, 255][pattern / 3_usize.pow((i % 8) as u32) % 3];
                [i as u8, pattern as u8, 255 - i as u8, alpha]
            });
            let expected = input.map(|fg| {
                let mut bg = Rgba([0; 4]);
                bg.blend(&Rgba(fg));
                bg.0
            });
            for len in 8..=15 {
                let mut pixels = input;
                over_pixels(pixels[..len].as_flattened_mut(), None);
                assert_eq!(
                    pixels[..len],
                    expected[..len],
                    "pattern {pattern}, len {len}"
                );
                assert_eq!(pixels[len..], input[len..]);
            }
        }
    }

    #[test]
    fn every_alpha_mask_and_single_translucent_exception_matches_image() {
        // Each bit selects one opaque pixel in a binary mask. A ninth
        // position for the exception leaves the whole block binary.
        for mask in 0..=u8::MAX {
            for exception in 0..=8 {
                let mut front = [[0; 4]; 8];
                let mut back = [[0; 4]; 8];
                let mut expected = [[0; 4]; 8];
                for i in 0..8 {
                    let alpha = if i == exception {
                        127
                    } else if mask & (1 << i) != 0 {
                        255
                    } else {
                        0
                    };
                    front[i] = [i as u8, mask, 219, alpha];
                    back[i] = [151, 255 - mask, i as u8, [0, 1, 254, 255][i % 4]];
                    let mut pixel = Rgba(back[i]);
                    pixel.blend(&Rgba(front[i]));
                    expected[i] = pixel.0;
                }
                over_pixels(front.as_flattened_mut(), Some(back.as_flattened()));
                assert_eq!(front, expected, "mask {mask}, exception {exception}");
            }
        }
    }

    #[test]
    fn translucent_blocks_match_image_across_alpha_pairs_and_mixed_edges() {
        for back in 0..=u8::MAX {
            let mut pixels = Vec::new();
            let mut previous = Vec::new();
            let mut expected = Vec::new();
            let mut push = |fg: [u8; 4], bg: [u8; 4]| {
                let mut pixel = Rgba(bg);
                pixel.blend(&Rgba(fg));
                pixels.push(fg);
                previous.push(bg);
                expected.push(pixel.0);
            };
            // Each pair of alpha bytes occurs in a full block.
            for front in 0..=u8::MAX {
                for i in 0u8..8 {
                    push(
                        [front.wrapping_mul(7), 255, i * 36, front],
                        [back.wrapping_add(i), 0, 255 - i, back],
                    );
                }
            }
            // Move both alpha endpoints through every lane, then leave
            // a short final block. Transparent pixels keep hidden RGB.
            for i in 0..31 {
                let alpha = if i % 8 == back % 8 {
                    (i / 8 % 2) * 255
                } else {
                    145
                };
                push([2, 77, 203, alpha], [i, 47, 53, back]);
            }
            over_pixels(pixels.as_flattened_mut(), Some(previous.as_flattened()));
            assert_eq!(pixels, expected, "background alpha {back}");
        }
    }

    #[test]
    fn over_matches_image_for_every_pair_of_alpha_bytes() {
        for back in 0..=u8::MAX {
            for front in 0..=u8::MAX {
                // Exercise both channel extremes, varying colors, and
                // hidden RGB when both foreground and background are clear.
                let bg = [255, 0, back.wrapping_mul(53), back];
                let fg = [0, 255, front.wrapping_mul(37), front];
                let mut expected = Rgba(bg);
                expected.blend(&Rgba(fg));
                assert_eq!(over(bg, fg), expected.0, "{fg:?} over {bg:?}");
            }
        }
    }
}
