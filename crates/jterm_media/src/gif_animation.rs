use super::{frame_limit, image_limits, InlineRaster, MAX_MEDIA_PIXELS_BYTES};
use gif::{DecodeOptions, Decoder, DisposalMethod, Frame, Repeat};
use image::ColorType;
use std::{num::NonZeroU32, time::Duration};

#[derive(Clone, Copy)]
struct Rect {
    left: usize,
    top: usize,
    width: usize,
    height: usize,
}

impl Rect {
    // A GIF can extend beyond the logical screen. Clip only when painting,
    // keeping the encoded row stride for the index stream.
    fn rows(self, rgba: &mut [u8], width: usize) -> impl Iterator<Item = &mut [u8]> {
        let start = self.left.min(width) * 4;
        let end = (self.left + self.width).min(width) * 4;
        rgba.chunks_exact_mut(width * 4)
            .skip(self.top)
            .take(self.height)
            .map(move |row| &mut row[start..end])
    }
}

// Missing palette entries leave the initialized RGBA decoder buffer at
// transparent black. Like the declared transparent index, they preserve
// the underlying canvas when composited.
fn palette(rgb: &[u8], transparent: Option<u8>) -> [[u8; 4]; 256] {
    let mut colors = [[0; 4]; 256];
    for (rgba, &[r, g, b]) in colors.iter_mut().zip(rgb.as_chunks::<3>().0) {
        *rgba = [r, g, b, 255];
    }
    if let Some(index) = transparent {
        colors[usize::from(index)] = [0; 4];
    }
    colors
}

fn full_frame(frame: &Frame<'_>, width: u32, height: u32) -> bool {
    frame.left == 0
        && frame.top == 0
        && u32::from(frame.width) == width
        && u32::from(frame.height) == height
}

// GIF has no total frame count. Walk the compressed blocks once so a
// single over-budget final frame cannot force decoding the whole prefix.
fn preflight(bytes: &[u8], budget: usize) -> Option<usize> {
    let mut options = DecodeOptions::new();
    options.skip_frame_decoding(true);
    let mut decoder = options.read_info(bytes).ok()?;
    let (w, h) = (u32::from(decoder.width()), u32::from(decoder.height()));
    let limit = frame_limit((w, h), budget)?;
    let mut limits = image_limits();
    limits.reserve_buffer(w, h, ColorType::Rgba8).ok()?;
    // Clipping can reduce retained pixels, but not the number of indices
    // we must decompress. Charge patches separately at the global cap.
    let mut remaining = MAX_MEDIA_PIXELS_BYTES / 4;
    let mut count = 0;
    while let Some(frame) = decoder.next_frame_info().ok()? {
        if count == limit || frame.width == 0 || frame.height == 0 {
            return None;
        }
        let mut local = limits.clone();
        local
            .reserve_buffer(frame.width.into(), frame.height.into(), ColorType::Rgba8)
            .ok()?;
        if !full_frame(frame, w, h) {
            local.reserve_buffer(w, h, ColorType::Rgba8).ok()?;
        }
        remaining = remaining.checked_sub(usize::from(frame.width) * usize::from(frame.height))?;
        count += 1;
    }
    (count != 0).then_some(count)
}

pub(super) fn decode(bytes: &[u8], budget: usize) -> Option<InlineRaster> {
    let count = preflight(bytes, budget)?;
    let mut decoder = Decoder::new(bytes).ok()?;
    let (w, h) = (u32::from(decoder.width()), u32::from(decoder.height()));
    // No loop extension means one play. A finite count excludes the first play.
    let plays = match decoder.repeat() {
        Repeat::Infinite => None,
        Repeat::Finite(n) => NonZeroU32::new(u32::from(n) + 1),
    };

    let mut frames: Vec<(Vec<u8>, Duration)> = Vec::with_capacity(count);
    let mut indices = Vec::new();
    // The next canvas is a retained frame with at most one pending clear.
    // Previous leaves both unchanged, even across consecutive restores.
    let mut base: Option<(usize, Option<Rect>)> = None;
    for _ in 0..count {
        let frame = decoder.next_frame_info().ok()??;
        let rect = Rect {
            left: usize::from(frame.left),
            top: usize::from(frame.top),
            width: usize::from(frame.width),
            height: usize::from(frame.height),
        };
        let full = full_frame(frame, w, h);
        let dispose = frame.dispose;
        let delay = Duration::from_millis(u64::from(frame.delay.max(1)) * 10);
        let transparent = frame.transparent;

        indices.resize(rect.width * rect.height, 0);
        decoder.read_into_buffer(&mut indices).ok()?;
        let rgb = decoder.palette().ok()?;
        let colors = palette(rgb, transparent);
        // A full frame can be written straight into its final allocation.
        // Consult the previous canvas for transparency and missing palette
        // entries. A pending Background clear needs the clipped path below.
        let rgba = if full && !matches!(base, Some((_, Some(_)))) {
            let pixels = indices.iter().map(|&n| colors[usize::from(n)]);
            let frame: Vec<_> = match base {
                Some((index, _)) if transparent.is_some() || rgb.len() < 256 * 3 => {
                    let previous = frames[index].0.as_chunks::<4>().0;
                    pixels
                        .zip(previous)
                        .map(|(color, &old)| if color[3] == 0 { old } else { color })
                        .collect()
                }
                _ => pixels.collect(),
            };
            frame.into_flattened()
        } else {
            let mut rgba = if let Some((index, clear)) = base {
                let mut pixels = frames[index].0.clone();
                if let Some(clear) = clear {
                    for row in clear.rows(&mut pixels, w as usize) {
                        row.fill(0);
                    }
                }
                pixels
            } else {
                vec![0; w as usize * h as usize * 4]
            };
            for (dst, src) in rect
                .rows(&mut rgba, w as usize)
                .zip(indices.chunks_exact(rect.width))
            {
                for (pixel, &index) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src) {
                    let color = colors[usize::from(index)];
                    if color[3] != 0 {
                        *pixel = color;
                    }
                }
            }
            rgba
        };

        base = match dispose {
            DisposalMethod::Any | DisposalMethod::Keep => Some((frames.len(), None)),
            DisposalMethod::Background if full => None,
            DisposalMethod::Background => Some((frames.len(), Some(rect))),
            DisposalMethod::Previous => base,
        };
        frames.push((rgba, delay));
    }
    // Finish decoding the last block as well as reading its visible pixels.
    if decoder.next_frame_info().ok()?.is_some() {
        return None;
    }
    InlineRaster::from_frames(w, h, frames, plays)
}
