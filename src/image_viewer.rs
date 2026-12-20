//! Desktop handoff for a decoded RGBA8 terminal graphic.
use std::{
    io::{self, Write},
    process::{Command, Stdio},
    sync::{mpsc, OnceLock},
};

fn encode_rgba<T: Send + 'static>(
    width: u32,
    height: u32,
    owner: T,
    pixels: fn(&T) -> &[u8],
) -> io::Result<impl FnOnce(&mut dyn Write) -> io::Result<()> + Send> {
    let len = pixels(&owner).len();
    if len == 0
        || len > 64 * 1024 * 1024
        || u64::from(width) * u64::from(height) != (len / 4) as u64
        || !len.is_multiple_of(4)
    {
        return Err(io::Error::other("invalid terminal image dimensions"));
    }
    Ok(move |file: &mut dyn Write| {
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

/// Keep the published pixel allocation alive without copying it in the UI.
pub fn open_rgba<T: Send + 'static>(
    width: u32,
    height: u32,
    owner: T,
    pixels: fn(&T) -> &[u8],
) -> io::Result<()> {
    let encode = encode_rgba(width, height, owner, pixels)?;
    jterm_runtime::image_viewer::open_png(move |file| encode(file))
}

type CopyJob = Box<dyn FnOnce() -> io::Result<()> + Send>;

/// Serial execution keeps a large, slow encode from overwriting a later
/// copy. Keep the queue bounded, and never block the rendering thread.
pub fn copy_rgba<T: Send + 'static>(
    width: u32,
    height: u32,
    owner: T,
    pixels: fn(&T) -> &[u8],
) -> io::Result<()> {
    let encode = encode_rgba(width, height, owner, pixels)?;
    static COPIES: OnceLock<mpsc::SyncSender<CopyJob>> = OnceLock::new();
    let queue = COPIES.get_or_init(|| {
        let (sender, jobs) = mpsc::sync_channel::<CopyJob>(2);
        if let Err(error) = std::thread::Builder::new()
            .name("terminal-image-copy".into())
            .spawn(move || {
                for job in jobs {
                    if let Err(error) = job() {
                        log::warn!("Could not copy terminal image: {error}");
                    }
                }
            })
        {
            log::warn!("Could not start image copy worker: {error}");
        }
        sender
    });
    queue
        .try_send(Box::new(move || {
            let mut png = Vec::new();
            encode(&mut png)?;
            write_clipboard(&png)
        }))
        .map_err(|_| io::Error::other("image clipboard worker unavailable or busy"))
}

fn write_clipboard(png: &[u8]) -> io::Result<()> {
    let mut command = if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|s| !s.is_empty()) {
        let mut cmd = Command::new("wl-copy");
        cmd.args(["--type", "image/png"]);
        cmd
    } else {
        let mut cmd = Command::new("xclip");
        cmd.args(["-selection", "clipboard", "-t", "image/png", "-i"]);
        cmd
    };
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    // Close stdin before wait, even if the viewer/desktop went away.
    let written = child.stdin.take().unwrap().write_all(png);
    let status = child.wait()?;
    written?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "image clipboard exited with {status}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_buffers_before_launching() {
        for (width, height, len) in [(0, 0, 0), (1, 1, 5), (2, 2, 4), (u32::MAX, u32::MAX, 4)] {
            assert!(open_rgba(width, height, vec![0; len], Vec::as_slice).is_err());
            assert!(copy_rgba(width, height, vec![0; len], Vec::as_slice).is_err());
        }
    }

    #[test]
    fn shared_encoder_preserves_transparency_and_pixel_order() {
        let rgba = vec![3, 5, 9, 0, 17, 26, 34, 128];
        let mut bytes = vec![];
        encode_rgba(2, 1, rgba.clone(), Vec::as_slice).unwrap()(&mut bytes).unwrap();
        let mut decoder = png::Decoder::new(io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let mut decoded = [0; 8];
        let info = decoder.next_frame(&mut decoded).unwrap();
        assert_eq!((info.width, info.height), (2, 1));
        assert_eq!(rgba, decoded);
    }
}
