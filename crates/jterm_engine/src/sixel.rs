//! DEC SIXEL raster data in a complete DCS payload (without DCS and ST).
//!
//! The first pass validates the stream and measures its actual footprint,
//! including declared blank space. A host can reject a placement before
//! allocating pixels. The second pass paints directly into one RGBA buffer.
//! Pixels are square, with a private 256-register palette per image. The
//! aspect-ratio and horizontal-grid hints do not resample the raster.

use crate::colors::Rgb;

pub(crate) const MAX_HEADER_BYTES: usize = 33;
/// Encoded DCS payload limit, including the parameters and final `q`.
pub const MAX_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;
/// Largest dimension in pixels.
pub const MAX_DIMENSION: u32 = 4096;
/// Per-image allocation limit for straight-alpha RGBA8.
pub const MAX_RGBA_BYTES: usize = 4 * 1024 * 1024;

// Count writes, including overdraw after '$'. A short series of repeat
// commands can otherwise cause billions of writes to a single scanline.
const MAX_PAINTED_PIXELS: usize = 4 * (MAX_RGBA_BYTES / 4);

/// A validated, borrowed SIXEL image. No input bytes are copied.
pub struct Sixel<'a> {
    body: &'a [u8],
    transparent: bool,
    width: u32,
    height: u32,
}

impl<'a> Sixel<'a> {
    /// Reject malformed, empty or over-budget rasters before allocating pixels.
    pub fn parse(payload: &'a [u8]) -> Option<Self> {
        if payload.len() > MAX_PAYLOAD_BYTES {
            return None;
        }
        let (transparent, body) = header(payload)?;
        let (width, height) = walk(body, |_, _, _, _, _| {})?;
        if width == 0 || height == 0 || width as usize * height as usize > MAX_RGBA_BYTES / 4 {
            return None;
        }
        Some(Self {
            body,
            transparent,
            width,
            height,
        })
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Paint unset pixels with the supplied background unless P2 selects
    /// transparency. Set pixels always have full opacity. Returns `None` on
    /// allocation failure.
    pub fn into_rgba8(self, background: Rgb) -> Option<Vec<u8>> {
        let width = self.width as usize;
        let bytes = width * self.height as usize * 4;
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(bytes).ok()?;
        pixels.resize(bytes, 0);
        if !self.transparent {
            let (r, g, b) = background;
            for pixel in pixels.chunks_exact_mut(4) {
                pixel.copy_from_slice(&[r, g, b, 255]);
            }
        }
        walk(self.body, |x, y, repeat, mut bits, (r, g, b)| {
            while bits != 0 {
                let row = y + bits.trailing_zeros();
                let start = (row as usize * width + x as usize) * 4;
                let end = start + repeat as usize * 4;
                for pixel in pixels[start..end].chunks_exact_mut(4) {
                    pixel.copy_from_slice(&[r, g, b, 255]);
                }
                bits &= bits - 1;
            }
        })?;
        Some(pixels)
    }
}

// Only a valid, bounded DCS P1;P2;P3 q header may increase the normal DCS
// limit. In particular, DECRQSS ($q), XTGETTCAP (+q) and partial headers
// are never treated as SIXEL.
/// Whether the payload starts with a complete SIXEL DCS header.
/// This only identifies the protocol. Validate the body with [`Sixel::parse`].
pub fn is_sixel(payload: &[u8]) -> bool {
    header(payload).is_some()
}

fn header(payload: &[u8]) -> Option<(bool, &[u8])> {
    let mut fields = [0; 3];
    let mut input = &payload[..payload.len().min(MAX_HEADER_BYTES)];
    for field in &mut fields {
        if input.first()?.is_ascii_digit() {
            *field = number(&mut input)?;
        }
        match take(&mut input)? {
            b'q' => {
                let header_len = payload.len().min(MAX_HEADER_BYTES) - input.len();
                return (fields[1] <= 2).then_some((fields[1] == 1, &payload[header_len..]));
            }
            b';' => (),
            _ => return None,
        }
    }
    None
}

fn take(input: &mut &[u8]) -> Option<u8> {
    let (&byte, rest) = input.split_first()?;
    *input = rest;
    Some(byte)
}

fn number(input: &mut &[u8]) -> Option<u32> {
    let mut value = 0u32;
    let mut digits = 0;
    while let Some(&byte @ b'0'..=b'9') = input.first() {
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
        *input = &input[1..];
        digits += 1;
    }
    (digits != 0).then_some(value)
}

fn parameter(input: &mut &[u8]) -> Option<u32> {
    *input = input.strip_prefix(b";")?;
    number(input)
}

fn walk(mut input: &[u8], mut paint: impl FnMut(u32, u32, u32, u8, Rgb)) -> Option<(u32, u32)> {
    let mut palette = [(0, 0, 0); 256];
    palette[..16].copy_from_slice(&VT340);
    let mut pen = 15;
    let (mut width, mut height) = (0, 0);
    let (mut x, mut y) = (0u32, 0u32);
    let mut remaining = MAX_PAINTED_PIXELS;
    let mut allow_raster = true;
    while let Some(command) = take(&mut input) {
        match command {
            b'\r' | b'\n' | b'\t' | b' ' => continue,
            b'"' if allow_raster => {
                // DECGRA Pan;Pad[;Ph;Pv] sets minimum raster dimensions.
                number(&mut input)?;
                parameter(&mut input)?;
                if input.starts_with(b";") {
                    width = parameter(&mut input)?;
                    height = parameter(&mut input)?;
                    if width > MAX_DIMENSION || height > MAX_DIMENSION {
                        return None;
                    }
                }
            }
            b'#' => {
                pen = usize::try_from(number(&mut input)?).ok()?;
                let register = palette.get_mut(pen)?;
                if input.starts_with(b";") {
                    let space = parameter(&mut input)?;
                    let a = parameter(&mut input)?;
                    let b = parameter(&mut input)?;
                    let c = parameter(&mut input)?;
                    *register = color(space, a, b, c)?;
                }
            }
            b'$' => x = 0,
            b'-' => {
                x = 0;
                y += 6;
                // Allow one trailing newline after the final band.
                if y >= MAX_DIMENSION + 6 {
                    return None;
                }
            }
            b'!' | b'?'..=b'~' => {
                let (count, symbol) = if command == b'!' {
                    (number(&mut input)?.max(1), take(&mut input)?)
                } else {
                    (1, command)
                };
                if !(b'?'..=b'~').contains(&symbol) || count > MAX_DIMENSION - x {
                    return None;
                }
                let bits = symbol - b'?';
                // The last band can be shorter than six rows. Blank symbols
                // still consume horizontal space and locate a blank band.
                let bottom = y + (8 - bits.leading_zeros()).max(1);
                if bottom > MAX_DIMENSION {
                    return None;
                }
                remaining = remaining.checked_sub((bits.count_ones() * count) as usize)?;
                paint(x, y, count, bits, palette[pen]);
                x += count;
                width = width.max(x);
                height = height.max(bottom);
            }
            _ => return None,
        }
        allow_raster = false;
    }
    Some((width, height))
}

// DEC VT340 color registers in the standard blue/red/green order.
const VT340: [Rgb; 16] = [
    (0, 0, 0),
    (51, 51, 204),
    (204, 33, 33),
    (51, 204, 51),
    (204, 51, 204),
    (51, 204, 204),
    (204, 204, 51),
    (135, 135, 135),
    (66, 66, 66),
    (84, 84, 153),
    (153, 66, 66),
    (84, 153, 84),
    (153, 84, 153),
    (84, 153, 153),
    (153, 153, 84),
    (204, 204, 204),
];

fn color(space: u32, a: u32, b: u32, c: u32) -> Option<Rgb> {
    if b > 100 || c > 100 {
        return None;
    }
    match space {
        2 if a <= 100 => {
            let channel = |value: u32| ((value * 255 + 50) / 100) as u8;
            Some((channel(a), channel(b), channel(c)))
        }
        1 if a <= 360 => {
            // DEC HLS starts at blue, 120 degrees before the RGB hue wheel.
            let hue = (a + 240) % 360;
            let chroma = (100 - (2 * b).abs_diff(100)) * c;
            let channel = |phase: u32| {
                let k = ((hue + phase) % 360)
                    .abs_diff(180)
                    .saturating_sub(60)
                    .min(60);
                let value = (200 * b - chroma) * 60 + 2 * chroma * k;
                ((value * 255 + 600_000) / 1_200_000) as u8
            };
            Some((channel(0), channel(240), channel(120)))
        }
        _ => None,
    }
}
