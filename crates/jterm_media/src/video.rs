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

// BT.601 studio range. Each pair of adjacent I420 pixels shares its
// chroma terms. Fold the rounding bias into the common luma term.
fn chroma(u: u8, v: u8) -> impl Fn(u8) -> [u8; 4] {
    let u = i32::from(u) - 128;
    let v = i32::from(v) - 128;
    let (r, g, b) = (409 * v, -100 * u - 208 * v, 516 * u);
    move |luma| {
        let y = 298 * (i32::from(luma) - 16) + 128;
        let channel = |c: i32| ((y + c) >> 8).clamp(0, 255) as u8;
        [channel(r), channel(g), channel(b), 255]
    }
}

fn rgba(picture: Picture<'_>) -> Vec<u8> {
    let width = picture.width as usize;
    let cw = width.div_ceil(2);
    let mut pixels = vec![0; width * picture.height as usize * 4];
    for (row, dst) in pixels.chunks_exact_mut(width * 4).enumerate() {
        // Slice only the visible part of each independently padded plane.
        let y_start = row * picture.y_stride;
        let uv_start = row / 2 * picture.uv_stride;
        let y = &picture.y[y_start..y_start + width];
        let u = &picture.u[uv_start..uv_start + cw];
        let v = &picture.v[uv_start..uv_start + cw];
        let (pairs, tail) = y.as_chunks::<2>();
        let (colors, last) = dst.as_chunks_mut::<8>();
        for ((&[left, right], out), (&cb, &cr)) in pairs.iter().zip(colors).zip(u.iter().zip(v)) {
            let convert = chroma(cb, cr);
            out[..4].copy_from_slice(&convert(left));
            out[4..].copy_from_slice(&convert(right));
        }
        if let &[luma] = tail {
            let convert = chroma(u[cw - 1], v[cw - 1]);
            last.copy_from_slice(&convert(luma));
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    // Scalar oracle using the original per-pixel I420 offsets and rounding.
    fn reference(p: Picture<'_>) -> Vec<u8> {
        let channel = |value: i32| ((value + 128) >> 8).clamp(0, 255) as u8;
        let mut result = Vec::new();
        for row in 0..p.height as usize {
            for col in 0..p.width as usize {
                let offset = row / 2 * p.uv_stride + col / 2;
                let y = 298 * (i32::from(p.y[row * p.y_stride + col]) - 16);
                let u = i32::from(p.u[offset]) - 128;
                let v = i32::from(p.v[offset]) - 128;
                result.extend_from_slice(&[
                    channel(y + 409 * v),
                    channel(y - 100 * u - 208 * v),
                    channel(y + 516 * u),
                    255,
                ]);
            }
        }
        result
    }

    #[test]
    fn paired_rgba_matches_scalar_on_odd_edges_and_padded_planes() {
        for width in [1usize, 2, 3, 15, 16, 17, 63, 64, 65, 257] {
            for height in [1usize, 2, 3, 16, 17] {
                for padding in [0, 7] {
                    let cw = width.div_ceil(2);
                    let y_stride = width + padding;
                    let uv_stride = cw + 3 * padding;
                    // The last row need not have trailing padding.
                    let y_len = (height - 1) * y_stride + width;
                    let uv_len = (height.div_ceil(2) - 1) * uv_stride + cw;
                    let plane = |len, step, start| {
                        (0..len)
                            .map(|i: usize| (i * step + start) as u8)
                            .collect::<Vec<_>>()
                    };
                    let picture = Picture {
                        width: width as u32,
                        height: height as u32,
                        y_stride,
                        uv_stride,
                        y: &plane(y_len, 71, 16),
                        u: &plane(uv_len, 17, 0),
                        v: &plane(uv_len, 99, 255),
                    };
                    assert_eq!(
                        rgba(picture),
                        reference(picture),
                        "{width}x{height} + {padding}"
                    );
                }
            }
        }
    }
}
