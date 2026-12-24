//! Minimal software view. Route an actual File packet through the VT and
//! repaint the published raster without feeding more bytes or polling the PTY.
use base64::{engine::general_purpose::STANDARD, Engine};
use jterm_media::{enable_graphics, Terminal, MAX_MEDIA_BYTES};
use std::{
    fs::File,
    io::{self, Read, Write},
    time::{Duration, Instant},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    if let Some(path) = std::env::args_os().nth(1) {
        File::open(path)?
            .take(MAX_MEDIA_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_MEDIA_BYTES {
            return Err("file exceeds 4 MiB".into());
        }
    } else {
        bytes.extend_from_slice(include_bytes!("../tests/data/colors.webm"));
    }

    let mut term = Terminal::new(18, 64)?;
    term.enable_grapheme_clusters();
    enable_graphics(&mut term, (8, 16));
    let packet = format!(
        "\x1b]1337;File=inline=1;width=64;height=18:{}\x07",
        STANDARD.encode(bytes)
    );
    for chunk in packet.as_bytes().chunks(4096) {
        term.feed(chunk)?;
    }
    let frame = term.frame()?;
    let (_, image, _) = frame
        .inline_images(0)
        .next()
        .ok_or("unsupported file or media limit exceeded")?;
    let raster = image.raster().ok_or("no raster")?;
    let cols = usize::from(image.columns());
    let rows = usize::from(image.rows());
    let (width, height) = (raster.width() as usize, raster.height() as usize);
    let mut out = io::stdout().lock();
    writeln!(out, "{width}×{height}  •  {} frames", raster.frame_count())?;
    #[cfg(feature = "ffmpeg")]
    let audio = jterm_media::play_audio(&image.shared_raster().ok_or("no shared raster")?);
    let start = Instant::now();
    let limit = Duration::from_secs(5);
    loop {
        let elapsed = start.elapsed();
        let sample = raster.sample(elapsed);
        let rgb = |x, y| {
            let offset: usize = (y * height / (2 * rows) * width + x * width / cols) * 4;
            let p = &sample.rgba[offset..offset + 4];
            // Composite straight alpha against black for this example.
            let channel = |v: u8| u16::from(v) * u16::from(p[3]) / 255;
            (channel(p[0]), channel(p[1]), channel(p[2]))
        };
        for y in 0..rows {
            for x in 0..cols {
                let (r, g, b) = rgb(x, 2 * y);
                let (u, v, w) = rgb(x, 2 * y + 1);
                write!(out, "\x1b[38;2;{r};{g};{b};48;2;{u};{v};{w}m▀")?;
            }
            writeln!(out, "\x1b[0m\r")?;
        }
        out.flush()?;
        let Some(delay) = sample.next_in else { break };
        if delay > limit.saturating_sub(elapsed) {
            break;
        }
        std::thread::sleep((elapsed + delay).saturating_sub(start.elapsed()));
        write!(out, "\x1b[{rows}A")?;
    }
    #[cfg(feature = "ffmpeg")]
    if let Some(audio) = audio {
        while start.elapsed() < limit && !audio.is_finished() {
            std::thread::sleep(Duration::from_millis(10));
        }
        if audio.is_finished() && !audio.wait() {
            return Err("audio player failed".into());
        }
    }
    Ok(())
}
