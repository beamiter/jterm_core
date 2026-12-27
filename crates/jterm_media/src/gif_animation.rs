use super::{frame_limit, image_limits, InlineRaster, MAX_MEDIA_DIMENSION, MAX_MEDIA_PIXELS_BYTES};
use gif::{DecodeOptions, Decoder, DisposalMethod, Frame, Repeat};
use image::ColorType;
use std::{num::NonZeroU32, ops::Range, time::Duration};

// The batch must hold at least one complete row after preflight.
const INDEX_BYTES: usize = 16 * 1024;
const _: () = assert!(INDEX_BYTES >= MAX_MEDIA_DIMENSION as usize);

#[derive(Clone, Copy)]
struct Rect {
    left: usize,
    top: usize,
    width: usize,
    height: usize,
}

impl Rect {
    fn covers_canvas(self, width: u32, height: u32) -> bool {
        self.left == 0
            && self.top == 0
            && self.width >= width as usize
            && self.height >= height as usize
    }

    // fill_buffer yields indices in file order. GIF interlace consists of
    // four passes whose row offsets are relative to the encoded patch.
    // Keep one output slot for every encoded row, including clipped rows.
    fn scanlines(
        self,
        width: usize,
        height: usize,
        interlaced: bool,
    ) -> impl Iterator<Item = Option<Range<usize>>> {
        let passes: &[(usize, usize)] = if interlaced {
            &[(0, 8), (4, 8), (2, 4), (1, 2)]
        } else {
            &[(0, 1)]
        };
        let left = self.left.min(width);
        let right = (self.left + self.width).min(width);
        passes
            .iter()
            .flat_map(move |&(start, step)| {
                (self.top + start..self.top + self.height).step_by(step)
            })
            .map(move |y| (y < height).then(|| (y * width + left) * 4..(y * width + right) * 4))
    }

    // The preflight admits nonempty patches at most 4096 pixels wide.
    // Feed complete encoded rows in batches, including all clipped pixels.
    fn read_blocks(
        self,
        decoder: &mut Decoder<&[u8]>,
        indices: &mut [u8],
        mut paint: impl FnMut(&[u8]),
    ) -> Option<()> {
        let batch = indices.len() / self.width;
        for start in (0..self.height).step_by(batch) {
            let count = (self.height - start).min(batch);
            let block = &mut indices[..count * self.width];
            if !decoder.fill_buffer(block).ok()? {
                return None; // Reject the whole animation on a short read.
            }
            paint(block);
        }
        Some(())
    }
}

// Kept patches often touch just a few bands of rows. Start from
// transparent black and copy those bands, or use one contiguous copy
// once the patches may have touched more than half the bands.
fn copy_canvas(
    previous: &[u8],
    occupied: &[bool],
    band_rows: usize,
    width: usize,
    clear: Option<Rect>,
) -> Vec<u8> {
    let stride = width * 4;
    let height = previous.len() / stride;
    // A full-width clear can cut through both edge bands. For large
    // clears, copy the two surviving slices directly.
    if let Some(rect) = clear {
        let rows = rect.height.min(height.saturating_sub(rect.top));
        if rect.left == 0 && rect.width >= width && rows * 2 >= height {
            let start = rect.top * stride;
            let end = start + rows * stride;
            let mut pixels = vec![0; previous.len()];
            pixels[..start].copy_from_slice(&previous[..start]);
            pixels[end..].copy_from_slice(&previous[end..]);
            return pixels;
        }
    }
    let sparse = occupied.iter().filter(|&&used| used).count() * 2 <= occupied.len();
    let mut pixels = if sparse {
        let mut pixels = vec![0; previous.len()];
        let band_bytes = band_rows * stride;
        let bands = pixels
            .chunks_mut(band_bytes)
            .zip(previous.chunks(band_bytes));
        for ((dst, src), &used) in bands.zip(occupied) {
            if used {
                dst.copy_from_slice(src);
            }
        }
        pixels
    } else {
        previous.to_vec()
    };
    if let Some(rect) = clear {
        // The flags describe the canvas *after* disposal. Untouched
        // bands are already zero on a sparse copy. A contiguous copy
        // includes the pending patch and needs the entire clipped clear.
        let lines = rect.scanlines(width, height, false);
        for (y, row) in (rect.top..height).zip(lines.flatten()) {
            if !sparse || occupied[y / band_rows] {
                pixels[row].fill(0);
            }
        }
    }
    pixels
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
fn preflight(bytes: &[u8], budget: usize) -> Option<(usize, usize)> {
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
    let mut largest = 0;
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
        let area = usize::from(frame.width) * usize::from(frame.height);
        remaining = remaining.checked_sub(area)?;
        largest = largest.max(area);
        count += 1;
    }
    (count != 0).then_some((count, largest.min(INDEX_BYTES)))
}

pub(super) fn decode(bytes: &[u8], budget: usize) -> Option<InlineRaster> {
    let (count, batch_bytes) = preflight(bytes, budget)?;
    let mut decoder = Decoder::new(bytes).ok()?;
    let (w, h) = (u32::from(decoder.width()), u32::from(decoder.height()));
    // No loop extension means one play. A finite count excludes the first play.
    let plays = match decoder.repeat() {
        Repeat::Infinite => None,
        Repeat::Finite(n) => NonZeroU32::new(u32::from(n) + 1),
    };

    let mut frames: Vec<(Vec<u8>, Duration)> = Vec::with_capacity(count);
    let mut indices = vec![0; batch_bytes];
    // The next canvas is a retained frame with at most one pending clear.
    // Previous leaves both unchanged, even across consecutive restores.
    let mut base: Option<(usize, Option<Rect>)> = None;
    // Bound the bookkeeping independently of the canvas height.
    // A set flag means a kept patch may have left pixels in these rows.
    let mut occupied = [false; 64];
    let band_rows = (h as usize).div_ceil(occupied.len());
    let occupied = &mut occupied[..(h as usize).div_ceil(band_rows)];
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
        let interlaced = frame.interlaced;
        let rgb = decoder.palette().ok()?;
        let colors = palette(rgb, transparent);
        let rgba = if full && !interlaced && !matches!(base, Some((_, Some(_)))) {
            // Append directly to the final allocation. Only transparent or
            // missing palette entries need pixels from the retained frame.
            let previous = base
                .filter(|_| transparent.is_some() || rgb.len() < 256 * 3)
                .map(|(i, _)| frames[i].0.as_chunks::<4>().0);
            let mut pixels = Vec::with_capacity(rect.width * rect.height);
            rect.read_blocks(&mut decoder, &mut indices, |block| {
                let colors = block.iter().map(|&i| colors[usize::from(i)]);
                if let Some(previous) = previous {
                    let old = &previous[pixels.len()..];
                    pixels.extend(
                        colors
                            .zip(old)
                            .map(|(color, &old)| if color[3] == 0 { old } else { color }),
                    );
                } else {
                    pixels.extend(colors);
                }
            })?;
            pixels.into_flattened()
        } else {
            let mut rgba = match base {
                Some((index, clear)) => {
                    copy_canvas(&frames[index].0, occupied, band_rows, w as usize, clear)
                }
                None => vec![0; w as usize * h as usize * 4],
            };
            let mut lines = rect.scanlines(w as usize, h as usize, interlaced);
            rect.read_blocks(&mut decoder, &mut indices, |block| {
                for (src, row) in block.chunks_exact(rect.width).zip(&mut lines) {
                    let Some(row) = row else { continue };
                    let dst = rgba[row].as_chunks_mut::<4>().0;
                    for (pixel, &index) in dst.iter_mut().zip(src) {
                        let color = colors[usize::from(index)];
                        if color[3] != 0 {
                            *pixel = color;
                        }
                    }
                }
            })?;
            rgba
        };

        base = match dispose {
            DisposalMethod::Any | DisposalMethod::Keep => {
                if rect.top < h as usize && rect.left < w as usize {
                    let bottom = (rect.top + rect.height).min(h as usize);
                    occupied[rect.top / band_rows..bottom.div_ceil(band_rows)].fill(true);
                }
                Some((frames.len(), None))
            }
            // Clearing a patch on a blank canvas returns it to blank, as
            // does clearing a patch that covers the screen after clipping.
            DisposalMethod::Background if base.is_none() || rect.covers_canvas(w, h) => {
                occupied.fill(false);
                None
            }
            DisposalMethod::Background => {
                // Only a full-width clear can empty a band. Keep both
                // partial edges marked, including a short final band
                // unless the clear reaches the bottom of the canvas.
                if rect.left == 0 && rect.width >= w as usize && rect.top < h as usize {
                    let first = rect.top.div_ceil(band_rows);
                    let bottom = rect.top + rect.height;
                    let end = if bottom >= h as usize {
                        occupied.len()
                    } else {
                        bottom / band_rows
                    };
                    if first < end {
                        occupied[first..end].fill(false);
                    }
                }
                Some((frames.len(), Some(rect)))
            }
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
