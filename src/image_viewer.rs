//! Desktop handoff for a decoded RGBA8 terminal graphic.
use std::io;

/// Keep the published pixel allocation alive without copying it in the UI.
pub fn open_rgba<T: Send + 'static>(
    width: u32,
    height: u32,
    owner: T,
    pixels: fn(&T) -> &[u8],
) -> io::Result<()> {
    let len = pixels(&owner).len();
    if len == 0
        || len > 64 * 1024 * 1024
        || u64::from(width) * u64::from(height) != (len / 4) as u64
        || !len.is_multiple_of(4)
    {
        return Err(io::Error::other("invalid terminal image dimensions"));
    }
    jterm_runtime::image_viewer::open_png(move |file| {
        let mut encoder = png::Encoder::new(io::BufWriter::new(file), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(pixels(&owner))?;
        writer.finish()?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_buffers_before_launching() {
        for (width, height, len) in [(0, 0, 0), (1, 1, 5), (2, 2, 4), (u32::MAX, u32::MAX, 4)] {
            assert!(open_rgba(width, height, vec![0; len], Vec::as_slice).is_err());
        }
    }
}
