#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
use image::{ImageFormat, Limits};
use image_webp::{LoopCount, WebPDecoder};
pub use jterm_engine::terminal::{
    InlineRaster, RasterSample, Terminal, MAX_MEDIA_BYTES, MAX_MEDIA_DIMENSION, MAX_MEDIA_FRAMES,
    MAX_MEDIA_PIXELS_BYTES,
};
use std::time::Duration;
use zune_jpeg::{
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
    JpegDecoder,
};

mod apng;
mod gif_animation;
mod video;
mod webm;
mod webp_input;

/// Enable direct Kitty graphics, SIXEL and inline OSC 1337 File on a new terminal.
/// The caller can instead enable any one of these protocols independently.
pub fn enable_graphics(terminal: &mut Terminal, cell: (u16, u16)) {
    terminal.enable_inline_graphics(cell, decode_kitty_png);
    terminal.enable_sixel(cell);
    #[cfg(feature = "ffmpeg")]
    terminal.enable_inline_media(cell, decode_extended);
    #[cfg(not(feature = "ffmpeg"))]
    terminal.enable_inline_media(cell, decode);
}

fn image_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_MEDIA_DIMENSION);
    limits.max_image_height = Some(MAX_MEDIA_DIMENSION);
    limits.max_alloc = Some(64 * 1024 * 1024);
    limits
}

/// Static PNG decoder for the engine's direct Kitty graphics callback.
pub fn decode_kitty_png(bytes: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    if bytes.len() > MAX_MEDIA_BYTES {
        return None;
    }
    apng::poster(bytes, (width, height), MAX_MEDIA_BYTES)
}

/// Decode PNG/APNG, JPEG, GIF, WebP and VP8 WebM/IVF clips. Reject the whole file
/// when it does not fit. `budget` covers retained pixels, not codec scratch.
pub fn decode(bytes: &[u8], budget: usize) -> Option<InlineRaster> {
    if bytes.len() > MAX_MEDIA_BYTES || budget < 4 {
        return None;
    }
    let budget = budget.min(MAX_MEDIA_PIXELS_BYTES);
    if bytes.starts_with(b"DKIF") || bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return video::decode(bytes, budget);
    }
    match image::guess_format(bytes).ok()? {
        ImageFormat::Gif => gif_animation::decode(bytes, budget),
        ImageFormat::Png => apng::decode(bytes, budget),
        ImageFormat::WebP => webp(bytes, budget),
        ImageFormat::Jpeg => jpeg(bytes, budget),
        _ => None,
    }
}

fn frame_limit((width, height): (u32, u32), budget: usize) -> Option<usize> {
    if width.max(height) > MAX_MEDIA_DIMENSION || width.min(height) == 0 {
        return None;
    }
    let limit = budget / (width as usize * height as usize * 4);
    (limit > 0).then_some(limit.min(MAX_MEDIA_FRAMES))
}

// GIF and APNG retain complete frames. When at least half the rows are
// known to be blank after disposal, leave those zero pages untouched.
// The caller still needs to clear partial rows in each copied run.
fn sparse_canvas(previous: &[u8], occupied: &[u8], stride: usize) -> Option<Vec<u8>> {
    let rows: usize = occupied.iter().map(|&used| usize::from(used)).sum();
    if rows * 2 > occupied.len() {
        return None;
    }
    let mut pixels = vec![0; previous.len()];
    let mut start = 0;
    for run in occupied.chunk_by(|a, b| a == b) {
        let end = start + run.len() * stride;
        if run[0] != 0 {
            pixels[start..end].copy_from_slice(&previous[start..end]);
        }
        start = end;
    }
    Some(pixels)
}

// Copy the intervals between ordered, nonoverlapping RGBA row ranges.
// Leave the skipped rectangle zeroed for a clear or a full replacement.
fn copy_around(previous: &[u8], skip: impl Iterator<Item = std::ops::Range<usize>>) -> Vec<u8> {
    let mut pixels = vec![0; previous.len()];
    let mut start = 0;
    for row in skip {
        pixels[start..row.start].copy_from_slice(&previous[start..row.start]);
        start = row.end;
    }
    pixels[start..].copy_from_slice(&previous[start..]);
    pixels
}

fn jpeg(bytes: &[u8], budget: usize) -> Option<InlineRaster> {
    // Borrow the compressed file. Older zune versions select the YCbCr
    // converter while parsing the headers, so request RGBA up front.
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGBA)
        .set_strict_mode(false)
        .set_max_width(MAX_MEDIA_DIMENSION as usize)
        .set_max_height(MAX_MEDIA_DIMENSION as usize);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().ok()?;
    let (width, height) = decoder.dimensions()?;
    let (w, h) = (width as u32, height as u32);
    frame_limit((w, h), budget)?;
    let channels = match decoder.input_colorspace()? {
        ColorSpace::YCbCr | ColorSpace::Luma | ColorSpace::RGBA => 4,
        input => {
            // Match image's packed output for native RGB, CMYK and YCCK.
            // zune 0.5.15 uses a three-byte stride for CMYK and YCCK.
            let color = if input == ColorSpace::LumaA {
                input
            } else {
                ColorSpace::RGB
            };
            decoder = JpegDecoder::new_with_options(
                ZCursor::new(bytes),
                options.jpeg_set_out_colorspace(color),
            );
            color.num_components()
        }
    };
    let pixels = width * height;
    let mut rgba = vec![0; pixels * 4];
    decoder.decode_into(&mut rgba[..pixels * channels]).ok()?;
    expand_to_rgba(&mut rgba, channels)?;
    InlineRaster::new(w, h, rgba)
}

fn webp(bytes: &[u8], budget: usize) -> Option<InlineRaster> {
    // At a chunk boundary the decoder can mistake a truncated animation
    // for a shorter, complete one. Require all bytes promised by RIFF.
    let size = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    let bytes = bytes.get(..size.checked_add(8)?)?;
    let mut decoder = WebPDecoder::new(webp_input::rgba_reader(bytes)).ok()?;
    decoder.set_memory_limit(image_limits().max_alloc?.try_into().ok()?);
    let (w, h) = decoder.dimensions();
    let limit = frame_limit((w, h), budget)?;
    let animated = decoder.is_animated();
    // The RIFF scan already counted all frames. Reject before allocating
    // any canvases, including when the last frame alone exceeds the budget.
    let count = if animated {
        decoder.num_frames() as usize
    } else {
        1
    };
    if count == 0 || count > limit {
        return None;
    }
    let plays = match decoder.loop_count() {
        LoopCount::Forever => None,
        LoopCount::Times(n) => Some(n.into()),
    };
    let len = decoder.output_buffer_size()?;
    let rgba_len = w as usize * h as usize * 4;
    let mut frames = Vec::with_capacity(count);
    for _ in 0..count {
        let mut rgba = vec![0; if animated { rgba_len } else { len }];
        let delay = if animated {
            decoder.read_frame(rgba.get_mut(..len)?).ok()?
        } else {
            // An extended lossless RGB still may use an RGBA canvas. Wait
            // until the decoder releases it before expanding the result.
            decoder.read_image(&mut rgba).ok()?;
            rgba.reserve_exact(rgba_len.checked_sub(len)?);
            rgba.resize(rgba_len, 0);
            0
        };
        if !decoder.has_alpha() {
            expand_to_rgba(&mut rgba, 3)?;
        }
        frames.push((rgba, Duration::from_millis(u64::from(delay.max(10)))));
    }
    InlineRaster::from_frames(w, h, frames, plays)
}

// Expand packed 8-bit L, LA, RGB or RGBA from the start of the final allocation.
fn expand_to_rgba(rgba: &mut [u8], channels: usize) -> Option<()> {
    match channels {
        1 => expand_pixels(rgba, |[l]| [l, l, l, 255]),
        2 => expand_pixels(rgba, |[l, a]| [l, l, l, a]),
        3 => expand_pixels(rgba, |[r, g, b]| [r, g, b, 255]),
        4 => Some(()),
        _ => None,
    }
}

// Read complete blocks back to front before expanding them so no write
// overwrites an unread channel.
fn expand_pixels<const C: usize>(
    rgba: &mut [u8],
    pixel: impl Fn([u8; C]) -> [u8; 4],
) -> Option<()> {
    let mut end = rgba.len() / 4;
    // Fixed-size blocks keep the pixel conversions independent for vectorization.
    const BLOCK: usize = 32;
    while end >= BLOCK {
        let input = *rgba[..end * C].as_chunks::<C>().0.last_chunk::<BLOCK>()?;
        let output = &mut rgba[(end - BLOCK) * 4..end * 4];
        for (dst, src) in output.as_chunks_mut::<4>().0.iter_mut().zip(input) {
            *dst = pixel(src);
        }
        end -= BLOCK;
    }
    for i in (0..end).rev() {
        let src = *rgba[i * C..].first_chunk::<C>()?;
        rgba[i * 4..][..4].copy_from_slice(&pixel(src));
    }
    Some(())
}

#[cfg(feature = "ffmpeg")]
mod ffmpeg;
#[cfg(feature = "ffmpeg")]
pub use ffmpeg::{decode_extended, decode_with_acceleration, Acceleration, Decoded};
#[cfg(feature = "ffmpeg")]
mod audio;
#[cfg(feature = "ffmpeg")]
pub use audio::{play_audio, AudioPlayback};
#[cfg(feature = "ffmpeg")]
mod playback;
#[cfg(feature = "ffmpeg")]
pub use playback::Playback;

#[cfg(feature = "ffmpeg")]
mod stream;
#[cfg(feature = "ffmpeg")]
pub use stream::{
    preroll_stream, sample_stream, stop_stream_audio, stream_audio_frames, stream_info,
    stream_ingress_stats, suspend_stream_audio, take_stream_input, StreamInfo, StreamIngressStats,
    StreamInput, StreamSample, VisibleStreamAudio,
};
