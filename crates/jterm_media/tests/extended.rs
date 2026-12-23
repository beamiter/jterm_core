#![cfg(all(feature = "ffmpeg", target_os = "linux"))]

use base64::{engine::general_purpose::STANDARD, Engine};
use jterm_media::{
    decode_extended, decode_with_acceleration, enable_graphics, play_audio, Acceleration, Terminal,
    MAX_MEDIA_BYTES, MAX_MEDIA_PIXELS_BYTES,
};
use std::{process::Command, time::Duration};

const H264: &[u8] = include_bytes!("data/colors.mp4");
const AV1: &[u8] = include_bytes!("data/colors-av1.webm");

fn check_tone(samples: &[i16]) {
    assert!(
        (90_000..=100_000).contains(&samples.len()),
        "samples {}",
        samples.len()
    );
    let left = samples.iter().step_by(2).copied().collect::<Vec<_>>();
    let cycles = left.windows(2).filter(|p| p[0] <= 0 && p[1] > 0).count();
    assert!((430..=465).contains(&cycles), "{cycles} zero crossings");
    assert!(samples.iter().any(|&s| s > 1000));
    assert!(samples.as_chunks::<2>().0.iter().all(|p| p[0] == p[1]));
}

#[test]
fn split_osc_to_timed_frames_and_pcm() {
    for bytes in [H264, AV1] {
        let mut term = Terminal::new(8, 20).unwrap();
        enable_graphics(&mut term, (8, 16));
        let packet = format!("\x1b]1337;File=inline=1:{}\x07", STANDARD.encode(bytes));
        for chunk in packet.as_bytes().chunks(127) {
            term.feed(chunk).unwrap();
        }
        let frame = term.frame().unwrap();
        let raster = frame
            .inline_images(0)
            .next()
            .unwrap()
            .1
            .shared_raster()
            .unwrap();
        assert_eq!(
            (raster.width(), raster.height(), raster.frame_count()),
            (32, 24, 10)
        );
        for (i, (rgba, delay)) in raster.frames().enumerate() {
            assert_eq!(delay, Duration::from_millis(100));
            assert!(rgba[if i < 5 { 0 } else { 2 }] > 230);
        }
        assert!(raster.sample(Duration::from_millis(499)).rgba[0] > 230);
        assert!(raster.sample(Duration::from_millis(500)).rgba[2] > 230);
        assert!(raster.sample(Duration::MAX).next_in.is_none());
        assert_eq!(raster.plays().unwrap().get(), 1);
        check_tone(raster.audio().unwrap());
        assert_eq!(
            raster.retained_bytes(),
            32 * 24 * 4 * 10 + raster.audio().unwrap().len() * 2
        );
    }
}

#[test]
fn explicit_device_falls_back_and_reports_the_actual_path() {
    for device in [Acceleration::Vaapi, Acceleration::Qsv, Acceleration::Cuda] {
        let result = decode_with_acceleration(H264, MAX_MEDIA_PIXELS_BYTES, device).unwrap();
        assert_eq!(result.attempted, Some(device));
        assert!(result.hardware.is_none() || result.hardware == Some(device));
        assert_eq!(result.raster.frame_count(), 10);
        assert!(result.raster.sample(Duration::MAX).rgba[2] > 230);
        eprintln!(
            "{device:?} decoded via {:?}",
            result.hardware.unwrap_or(Acceleration::Software)
        );
    }
}

#[test]
fn corrupt_file_and_combined_charge_overflow_are_rejected() {
    assert!(decode_extended(&H264[..64], usize::MAX).is_none());
    assert!(decode_extended(&AV1[..64], usize::MAX).is_none());
    assert!(decode_extended(b"#EXTM3U\nfile:///video.mp4", usize::MAX).is_none());
    assert!(decode_extended(&vec![0; MAX_MEDIA_BYTES + 1], usize::MAX).is_none());
    assert!(decode_extended(H264, 32 * 24 * 4 * 10 - 1).is_none());
    let charge = decode_extended(AV1, usize::MAX).unwrap().retained_bytes();
    assert!(decode_extended(AV1, charge - 1).is_none());
    assert!(decode_extended(AV1, charge).is_some());
}

#[test]
fn audio_only_waveform_and_device_opt_in() {
    let samples = 4800u32;
    let mut wav = b"RIFF".to_vec();
    wav.extend_from_slice(&(36 + samples * 2).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    wav.extend_from_slice(&48000u32.to_le_bytes());
    wav.extend_from_slice(&96000u32.to_le_bytes());
    wav.extend_from_slice(b"\x02\0\x10\0data");
    wav.extend_from_slice(&(samples * 2).to_le_bytes());
    for i in 0..samples {
        wav.extend_from_slice(&((i as i16 % 500) * 50).to_le_bytes());
    }
    let image = std::sync::Arc::new(decode_extended(&wav, usize::MAX).unwrap());
    assert_eq!(image.audio().unwrap().len(), 9600);
    assert_eq!((image.width(), image.height()), (320, 64));
    assert_ne!(image.rgba()[0], image.rgba()[32 * 320 * 4]);
    if std::env::var_os("JTERM_MEDIA_AUDIO").as_deref() != Some("1".as_ref()) {
        assert!(play_audio(&image).is_none());
    }
}

// This exercises the real player, and SDL mixer without touching
// the developer's speakers or changing environment variables in this process.
#[test]
fn sends_stereo_pcm_to_the_sdl_disk_device() {
    if std::env::var_os("JTERM_TEST_AUDIO_CHILD").is_some() {
        let image = std::sync::Arc::new(decode_extended(H264, usize::MAX).unwrap());
        assert!(play_audio(&image).unwrap().wait());
        return;
    }
    let dir = std::env::temp_dir().join(format!("jterm-audio-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("mixed.pcm");
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "sends_stereo_pcm_to_the_sdl_disk_device"])
        .env("JTERM_TEST_AUDIO_CHILD", "1")
        .env("JTERM_MEDIA_AUDIO", "1")
        .env("SDL_AUDIODRIVER", "disk")
        .env("SDL_DISKAUDIOFILE", &path)
        .status()
        .unwrap();
    let bytes = std::fs::read(&path);
    std::fs::remove_dir_all(dir).unwrap();
    assert!(status.success());
    let bytes = bytes.unwrap();
    let pcm: Vec<_> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| i16::from_ne_bytes(*p))
        .collect();
    // SDL fills complete hardware buffers and may prepend or append silence.
    let first = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .position(|lr| lr[0].unsigned_abs() > 50)
        .unwrap();
    let last = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .rposition(|lr| lr[0].unsigned_abs() > 50)
        .unwrap();
    check_tone(&pcm[first * 2..(last + 1) * 2]);
}

#[test]
fn seekable_hd_mp4_downscales_before_retention() {
    // 10 RGBA frames at 1280x720 would require 36,864,000 bytes. This
    // fixture has its moov box at EOF, like a default phone export.
    let image = decode_extended(include_bytes!("data/hd.mp4"), usize::MAX).unwrap();
    assert_eq!((image.width(), image.height()), (640, 360));
    assert_eq!(image.frame_count(), 10);
    assert_eq!(image.retained_bytes(), 640 * 360 * 4 * 10);
    assert!(image.rgba()[0] > 230);
    assert!(image.sample(Duration::from_millis(500)).rgba[2] > 230);
    assert!(image.audio().is_none());
}

#[test]
fn elementary_h264_and_av1_ivf_keep_packet_timing() {
    for clip in [
        include_bytes!("data/colors.h264").as_slice(),
        include_bytes!("data/colors-av1.ivf").as_slice(),
    ] {
        let decoded = decode_with_acceleration(clip, usize::MAX, Acceleration::Software).unwrap();
        assert_eq!(decoded.attempted, None);
        assert_eq!(decoded.hardware, None);
        let image = decoded.raster;
        assert_eq!(image.frame_count(), 10);
        assert!(image.sample(Duration::from_millis(499)).rgba[0] > 230);
        assert!(image.sample(Duration::from_millis(500)).rgba[2] > 230);
        assert!(image.audio().is_none());
    }
}

#[test]
fn external_codecs_can_be_disabled_by_the_host() {
    if std::env::var_os("JTERM_TEST_IN_PROCESS").is_some() {
        assert!(decode_extended(H264, usize::MAX).is_none());
        let pure = decode_extended(include_bytes!("data/colors.webm"), usize::MAX).unwrap();
        assert_eq!(pure.frame_count(), 2);
        return;
    }
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "external_codecs_can_be_disabled_by_the_host"])
        .env("JTERM_TEST_IN_PROCESS", "1")
        .env("JTERM_MEDIA_FFMPEG_DIR", "")
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn audio_is_aligned_to_the_first_displayed_video_frame() {
    // Both clips remux the same one-second AAC track, shifting just one
    // stream by 500 ms. Allow for a partially padded AAC packet.
    let early = decode_extended(include_bytes!("data/late-video.mp4"), usize::MAX).unwrap();
    let early = early.audio().unwrap();
    assert!((47_000..=50_000).contains(&early.len()));
    assert!(early[..512].iter().any(|&v| v > 1000));
    let late = decode_extended(include_bytes!("data/late-audio.mp4"), usize::MAX).unwrap();
    let late = late.audio().unwrap();
    assert!((143_000..=146_000).contains(&late.len()));
    assert!(late[..45_000].iter().all(|&v| v == 0));
    assert!(late[48_000..50_000].iter().any(|&v| v > 1000));
}

#[test]
fn unusable_external_tools_do_not_break_silent_vp8_webm() {
    if std::env::var_os("JTERM_TEST_UNUSABLE").is_some() {
        let pure = decode_extended(include_bytes!("data/colors.webm"), usize::MAX).unwrap();
        assert_eq!(pure.frame_count(), 2);
        assert!(decode_extended(AV1, usize::MAX).is_none());
        return;
    }
    let dir = std::env::temp_dir().join(format!("jterm-no-codecs-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for name in ["ffmpeg", "ffprobe"] {
        std::fs::write(dir.join(name), []).unwrap();
    }
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "unusable_external_tools_do_not_break_silent_vp8_webm",
        ])
        .env("JTERM_TEST_UNUSABLE", "1")
        .env("JTERM_MEDIA_FFMPEG_DIR", &dir)
        .status()
        .unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert!(status.success());
}
