use super::{frame_limit, Duration, InlineRaster};
use std::num::NonZeroU32;
use vp8_decoder::{ivf::IvfReader, Decoder, Picture};

pub(super) struct Clip<'a> {
    pub size: (u32, u32),
    pub tick_ns: (u64, u64),
    pub packets: Vec<(u64, &'a [u8])>,
}

fn ivf(bytes: &[u8]) -> Option<Clip<'_>> {
    let reader = IvfReader::new(bytes).ok()?;
    let header = reader.header();
    let (num, den) = header.timebase;
    if header.fourcc != *b"VP80" || bytes[4..6] != [0, 0] || num == 0 || den == 0 {
        return None;
    }
    let mut packets = Vec::new();
    for packet in reader {
        if packets.len() >= super::MAX_MEDIA_FRAMES {
            return None;
        }
        let packet = packet.ok()?;
        packets.push((packet.timestamp, packet.data));
    }
    if !matches!(header.frame_count, 0 | u32::MAX) && header.frame_count as usize != packets.len() {
        return None;
    }
    Some(Clip {
        size: (u32::from(header.width), u32::from(header.height)),
        tick_ns: (u64::from(num) * 1_000_000_000, u64::from(den)),
        packets,
    })
}

pub(super) fn decode(bytes: &[u8], budget: usize) -> Option<InlineRaster> {
    let Clip {
        size,
        tick_ns: (num, den),
        packets,
    } = if bytes.starts_with(b"DKIF") {
        ivf(bytes)?
    } else {
        super::webm::parse(bytes)?
    };
    // Invisible reference updates consume decode work too.
    if packets.len() > frame_limit(size, budget)? {
        return None;
    }
    let mut decoder = Decoder::new();
    decoder.set_max_pixels(u64::from(size.0) * u64::from(size.1));
    let mut frames: Vec<(Vec<u8>, Duration)> = Vec::new();
    let mut previous = None;
    for (timestamp, data) in packets {
        if let Some(d) = vp8_decoder::frame_info(data).ok()?.dimensions {
            if (u32::from(d.width), u32::from(d.height)) != size {
                return None;
            }
        }
        let Some(picture) = decoder.decode(data).ok()? else {
            continue;
        };
        if let Some(start) = previous {
            let delta = timestamp.checked_sub(start)?;
            let nanos = u128::from(delta) * u128::from(num) / u128::from(den);
            let delay = Duration::from_nanos(nanos.try_into().ok()?);
            if delay.is_zero() {
                return None;
            }
            frames.last_mut()?.1 = delay;
        }
        previous = Some(timestamp);
        // The last frame stays on screen. Its positive dwell is immaterial.
        frames.push((rgba(picture), Duration::from_nanos(1)));
    }
    InlineRaster::from_frames(size.0, size.1, frames, NonZeroU32::new(1))
}

// VP8 I420, BT.601 studio range. Chroma planes can have padded strides.
fn rgba(picture: Picture<'_>) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(picture.width as usize * picture.height as usize * 4);
    let channel = |v: i32| ((v + 128) >> 8).clamp(0, 255) as u8;
    for row in 0..picture.height as usize {
        for col in 0..picture.width as usize {
            let chroma = row / 2 * picture.uv_stride + col / 2;
            let y = 298 * (i32::from(picture.y[row * picture.y_stride + col]) - 16);
            let u = i32::from(picture.u[chroma]) - 128;
            let v = i32::from(picture.v[chroma]) - 128;
            pixels.extend_from_slice(&[
                channel(y + 409 * v),
                channel(y - 100 * u - 208 * v),
                channel(y + 516 * u),
                255,
            ]);
        }
    }
    pixels
}
