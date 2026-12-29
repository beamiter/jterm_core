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

    fn rows(self, height: usize) -> Range<usize> {
        self.top.min(height)..(self.top + self.height).min(height)
    }

    // Round inward, keeping any band that can have a surviving edge.
    // The last band can be shorter when the width isn't divisible by 8.
    fn clear_whole_bands(self, width: usize, occupied: &mut [u8]) {
        let step = width.div_ceil(8);
        let start = self.left.div_ceil(step);
        let right = self.left + self.width;
        let end = if right >= width { 8 } else { right / step };
        if start < end {
            let keep = !band_mask(start, end);
            let rows = self.rows(occupied.len());
            for row in &mut occupied[rows] {
                *row &= keep;
            }
        }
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

// Split a row into eight bands once each nominal band spans at least
// 64 pixels (256 RGBA bytes). Smaller rows use contiguous row copies.
const MIN_BANDED_WIDTH: usize = 512;

// A nonempty range of bands keeps both shifts below eight.
fn band_mask(start: usize, end: usize) -> u8 {
    (u8::MAX << start) & (u8::MAX >> (8 - end))
}

// Kept patches can span most of the canvas but leave large gaps
// within each row. Copy only the bands that may contain pixels.
fn copy_bands(
    previous: &[u8],
    occupied: &[u8],
    width: usize,
    columns: &Range<usize>,
    clear: Option<Rect>,
) -> Option<Vec<u8>> {
    // Above half occupancy the contiguous copy is usually cheaper.
    let bands: u32 = occupied.iter().map(|mask| mask.count_ones()).sum();
    if bands > 4 * occupied.len() as u32 {
        return None;
    }
    let mut pixels = vec![0; previous.len()];
    let step = width.div_ceil(8);
    let clear_rows = clear.map_or(0..0, |rect| rect.rows(occupied.len()));
    for (y, &used) in occupied.iter().enumerate() {
        let clear = clear.filter(|_| clear_rows.contains(&y));
        let mut copy = |left: usize, right: usize| {
            if left < right {
                let row = (y * width + left) * 4..(y * width + right) * 4;
                pixels[row.clone()].copy_from_slice(&previous[row]);
            }
        };
        let mut bits = used;
        while bits != 0 {
            let band = bits.trailing_zeros() as usize * step;
            bits &= bits - 1;
            // A narrow sprite can occupy only a few columns of a band.
            let left = band.max(columns.start);
            let right = (band + step).min(columns.end);
            // Leave the cleared interval on zero pages. A temporary
            // overlay can reuse this same pending clear many times.
            if let Some(rect) = clear {
                copy(left, right.min(rect.left));
                copy(left.max(rect.left + rect.width), right);
            } else {
                copy(left, right);
            }
        }
    }
    Some(pixels)
}

// Narrow canvases use whole row flags. Wide canvases use band masks.
fn copy_canvas(
    previous: &[u8],
    occupied: &[u8],
    width: usize,
    columns: &Range<usize>,
    clear: Option<Rect>,
) -> Vec<u8> {
    let stride = width * 4;
    let height = occupied.len();
    let copied = if width >= MIN_BANDED_WIDTH {
        if let Some(pixels) = copy_bands(previous, occupied, width, columns, clear) {
            return pixels;
        }
        None
    } else {
        super::sparse_canvas(previous, occupied, stride)
    };
    let sparse = copied.is_some();
    // On a dense canvas, skip large clears instead of copying pixels
    // only to erase them. Test the visible extent after clipping.
    if let Some(rect) = clear.filter(|rect| {
        !sparse
            && rect.width.min(width.saturating_sub(rect.left)) * 2 >= width
            && rect.rows(height).len() * 4 >= height
    }) {
        // Disposal is in canvas order. Stop at the first clipped row.
        let rows = rect
            .scanlines(width, height, false)
            .map_while(std::convert::identity);
        return super::copy_around(previous, rows);
    }
    let mut pixels = copied.unwrap_or_else(|| previous.to_vec());
    if let Some(rect) = clear {
        if rect.left == 0 && rect.width >= width {
            // A full-width clear is already reflected by the row flags.
            if !sparse {
                let rows = rect.rows(height);
                pixels[rows.start * stride..rows.end * stride].fill(0);
            }
        } else {
            // A partial clear must preserve both ends of each copied row.
            let lines = rect.scanlines(width, height, false);
            for (&used, row) in occupied[rect.rows(height)].iter().zip(lines.flatten()) {
                if !sparse || used != 0 {
                    pixels[row].fill(0);
                }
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
    // One byte per row flags potentially occupied pixels after disposal.
    let mut scratch = vec![0; batch_bytes + h as usize];
    let (indices, occupied) = scratch.split_at_mut(batch_bytes);
    // Bound all potentially occupied columns across the kept rows.
    // A partial clear can only shrink that set, so the bound remains valid.
    let mut columns = 0..0;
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
            rect.read_blocks(&mut decoder, indices, |block| {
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
                    copy_canvas(&frames[index].0, occupied, w as usize, &columns, clear)
                }
                None => vec![0; w as usize * h as usize * 4],
            };
            let mut lines = rect.scanlines(w as usize, h as usize, interlaced);
            rect.read_blocks(&mut decoder, indices, |block| {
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

        // While a clear is pending, a dense copy can skip its exact
        // rectangle. Once this frame replaces the base, retain the holes
        // in the row masks before marking any newly painted bands.
        if dispose != DisposalMethod::Previous && w as usize >= MIN_BANDED_WIDTH {
            if let Some((_, Some(clear))) = base {
                clear.clear_whole_bands(w as usize, occupied);
            }
        }
        base = match dispose {
            DisposalMethod::Any | DisposalMethod::Keep => {
                if rect.left < w as usize && rect.top < h as usize {
                    columns.start = if columns.is_empty() {
                        rect.left
                    } else {
                        columns.start.min(rect.left)
                    };
                    columns.end = columns.end.max((rect.left + rect.width).min(w as usize));
                    let rows = &mut occupied[rect.rows(h as usize)];
                    if w as usize >= MIN_BANDED_WIDTH {
                        let step = (w as usize).div_ceil(8);
                        let start = rect.left / step;
                        let end = (rect.left + rect.width).min(w as usize).div_ceil(step);
                        // Round outward to include partial edge bands.
                        let mask = band_mask(start, end);
                        for row in rows {
                            *row |= mask;
                        }
                    } else {
                        rows.fill(1);
                    }
                }
                Some((frames.len(), None))
            }
            // Clearing a patch on a blank canvas returns it to blank, as
            // does clearing a patch that covers the screen after clipping.
            DisposalMethod::Background if base.is_none() || rect.covers_canvas(w, h) => {
                columns = 0..0;
                occupied.fill(0);
                None
            }
            DisposalMethod::Background => {
                if rect.left == 0 && rect.width >= w as usize {
                    occupied[rect.rows(h as usize)].fill(0);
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
