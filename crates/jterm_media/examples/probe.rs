//! Explicit hardware requests require device output for both codecs. The
//! 320×240 YUV420 fixtures avoid the minimum-size limits that can exclude
//! tiny clips even on devices with working H.264 and AV1 support.
use jterm_media::{decode_with_acceleration, Acceleration, MAX_MEDIA_PIXELS_BYTES};
use std::time::{Duration, Instant};

fn main() -> Result<(), &'static str> {
    let mode = match std::env::args().nth(1).as_deref() {
        Some("vaapi") => Acceleration::Vaapi,
        Some("cuda") => Acceleration::Cuda,
        Some("qsv") => Acceleration::Qsv,
        Some("off") => Acceleration::Software,
        None | Some("auto") => Acceleration::Auto,
        _ => return Err("expected auto, vaapi, cuda, qsv or off"),
    };
    let mut failed = false;
    for (codec, bytes) in [
        (
            "H264/AAC",
            include_bytes!("../tests/data/probe-h264.mp4").as_slice(),
        ),
        (
            "AV1/Opus",
            include_bytes!("../tests/data/probe-av1.webm").as_slice(),
        ),
    ] {
        let start = Instant::now();
        let decoded = decode_with_acceleration(bytes, MAX_MEDIA_PIXELS_BYTES, mode)
            .ok_or("decoder unavailable or file rejected")?;
        let image = decoded.raster;
        let actual = decoded.hardware.unwrap_or(Acceleration::Software);
        println!("{codec} requested={mode:?} attempted={:?} actual={actual:?} frames={} samples={} retained={}B decoded_in={:?}",
            decoded.attempted, image.frame_count(), image.audio().map_or(0, |s| s.len()/2), image.retained_bytes(), start.elapsed());
        if (image.width(), image.height(), image.frame_count()) != (320, 240, 10)
            || !image.frames().enumerate().all(|(index, (rgba, delay))| {
                let (high, low) = if index < 5 { (0, 2) } else { (2, 0) };
                delay == Duration::from_millis(100)
                    && rgba[high] > 220
                    && rgba[low] < 40
                    && rgba[1] < 40
            })
        {
            return Err("unexpected video geometry, timing or colors");
        }
        let stereo = image.audio().ok_or("missing audio")?.as_chunks::<2>().0;
        let cycles = stereo
            .windows(2)
            .filter(|pair| pair[0][0] <= 0 && pair[1][0] > 0)
            .count();
        if !(45_000..=50_000).contains(&stereo.len())
            || !(430..=465).contains(&cycles)
            || !stereo.iter().any(|pair| pair[0] > 1000 && pair[1] > 1000)
        {
            return Err("unexpected 440 Hz stereo track");
        }
        failed |= mode != Acceleration::Auto && mode != actual;
    }
    if failed {
        return Err("device decode failed, software fallback was used");
    }
    Ok(())
}
