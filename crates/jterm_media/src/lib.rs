#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
use image::{
    codecs::{gif::GifDecoder, jpeg::JpegDecoder, png::PngDecoder, webp::WebPDecoder},
    metadata::LoopCount,
    AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, Limits,
};
pub use jterm_engine::terminal::{
    InlineRaster, RasterSample, Terminal, MAX_MEDIA_BYTES, MAX_MEDIA_DIMENSION, MAX_MEDIA_FRAMES,
    MAX_MEDIA_PIXELS_BYTES,
};
use std::{io::Cursor, num::NonZeroU32, time::Duration};

mod video;
mod webm;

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
    let decoder = PngDecoder::with_limits(Cursor::new(bytes), image_limits()).ok()?;
    if decoder.dimensions() != (width, height) {
        return None;
    }
    frame_limit((width, height), MAX_MEDIA_BYTES)?;
    Some(
        DynamicImage::from_decoder(decoder)
            .ok()?
            .into_rgba8()
            .into_raw(),
    )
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
    let limits = image_limits();
    let reader = Cursor::new(bytes);
    match image::guess_format(bytes).ok()? {
        ImageFormat::Gif => {
            // GIF stores repeat count after the initial play. image maps an
            // absent loop extension to infinity, so read the header directly.
            let loops = match gif::Decoder::new(bytes).ok()?.repeat() {
                gif::Repeat::Infinite => LoopCount::Infinite,
                gif::Repeat::Finite(n) => LoopCount::Finite(NonZeroU32::new(u32::from(n) + 1)?),
            };
            let mut decoder = GifDecoder::new(reader).ok()?;
            decoder.set_limits(limits).ok()?;
            let size = decoder.dimensions();
            animation(decoder, size, budget, Some(loops))
        }
        ImageFormat::Png => {
            let decoder = PngDecoder::with_limits(reader, limits).ok()?;
            if decoder.is_apng().ok()? {
                let size = decoder.dimensions();
                animation(decoder.apng().ok()?, size, budget, None)
            } else {
                still(decoder, budget)
            }
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(reader).ok()?;
            decoder.set_limits(limits).ok()?;
            if decoder.has_animation() {
                let size = decoder.dimensions();
                animation(decoder, size, budget, None)
            } else {
                still(decoder, budget)
            }
        }
        ImageFormat::Jpeg => {
            let mut decoder = JpegDecoder::new(reader).ok()?;
            decoder.set_limits(limits).ok()?;
            still(decoder, budget)
        }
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

fn still(decoder: impl ImageDecoder, budget: usize) -> Option<InlineRaster> {
    let (w, h) = decoder.dimensions();
    frame_limit((w, h), budget)?;
    let rgba = DynamicImage::from_decoder(decoder).ok()?.into_rgba8();
    InlineRaster::new(w, h, rgba.into_raw())
}

fn animation<'a>(
    decoder: impl AnimationDecoder<'a>,
    size: (u32, u32),
    budget: usize,
    loops: Option<LoopCount>,
) -> Option<InlineRaster> {
    let limit = frame_limit(size, budget)?;
    let plays = match loops.unwrap_or_else(|| decoder.loop_count()) {
        LoopCount::Infinite => None,
        LoopCount::Finite(n) => Some(n),
    };
    let mut frames = Vec::new();
    for frame in decoder.into_frames() {
        if frames.len() == limit {
            return None;
        }
        let frame = frame.ok()?;
        let delay = Duration::from(frame.delay()).max(Duration::from_millis(10));
        let pixels = frame.into_buffer();
        if pixels.dimensions() != size {
            return None;
        }
        frames.push((pixels.into_raw(), delay));
    }
    InlineRaster::from_frames(size.0, size.1, frames, plays)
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
