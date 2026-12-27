//! Short, local files only. Pass bytes on an anonymous seekable descriptor
//! (including MP4 with the sample table at EOF). No shell or media paths.
#[cfg(target_os = "linux")]
#[path = "ffmpeg_process.rs"]
mod process;

#[cfg(target_os = "linux")]
use crate::{
    audio::{read_pcm_block, FRAME_BYTES, RATE},
    frame_limit, MAX_MEDIA_DIMENSION, MAX_MEDIA_FRAMES,
};
use crate::{InlineRaster, MAX_MEDIA_BYTES, MAX_MEDIA_PIXELS_BYTES};
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::{
    fs::File,
    io::{Read, Seek, Write},
    num::NonZeroU32,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

// Only the launch environment may select a tool directory. Never search
// PATH (which may include a project directory) or parse a command string.
pub(super) fn program(name: &str) -> Option<PathBuf> {
    let dir = std::env::var_os("JTERM_MEDIA_FFMPEG_DIR")
        .map_or_else(|| PathBuf::from("/usr/bin"), PathBuf::from);
    if !dir.is_absolute() {
        return None;
    }
    let path = dir.join(name);
    #[cfg(windows)]
    let path = path.with_extension("exe");
    path.is_file().then_some(path)
}

/// Select a device API. An unavailable or incompatible device always
/// falls back to the software decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acceleration {
    Auto,
    Software,
    Vaapi,
    Cuda,
    Qsv,
}

/// Hardware is reported only after downloading hardware frames successfully.
#[derive(Debug)]
pub struct Decoded {
    pub raster: InlineRaster,
    pub attempted: Option<Acceleration>,
    pub hardware: Option<Acceleration>,
}

/// Like [crate::decode] with a Linux FFmpeg backend for additional formats.
/// JTERM_MEDIA_HWACCEL accepts auto (default), vaapi, cuda, qsv or off.
pub fn decode_extended(bytes: &[u8], budget: usize) -> Option<InlineRaster> {
    if bytes.starts_with(jterm_engine::terminal::STREAM_MAGIC) {
        return crate::stream::open(bytes, budget);
    }
    use Acceleration::*;
    let mode = match std::env::var("JTERM_MEDIA_HWACCEL").as_deref() {
        Ok("off") => Software,
        Ok("vaapi") => Vaapi,
        Ok("cuda") => Cuda,
        Ok("qsv") => Qsv,
        _ => Auto,
    };
    Some(decode_with_acceleration(bytes, budget, mode)?.raster)
}

/// Decode with an explicit preference and return the actual execution path.
pub fn decode_with_acceleration(
    bytes: &[u8],
    budget: usize,
    mode: Acceleration,
) -> Option<Decoded> {
    if bytes.len() > MAX_MEDIA_BYTES || budget < 4 {
        return None;
    }
    let budget = budget.min(MAX_MEDIA_PIXELS_BYTES);
    #[cfg(target_os = "linux")]
    if let Some(format) = format_for(bytes) {
        if let (Some(probe), Some(decoder)) = (program("ffprobe"), program("ffmpeg")) {
            let decoded = FileDecoder::new(bytes, format, probe, decoder)
                .and_then(|decoder| decoder.decode(budget, mode));
            // An installed tool can be unusable (e.g. no fd protocol).
            // Keep the in-process VP8 path without silently dropping an
            // audio track when an A/V file exceeded the combined budget.
            if decoded.is_some() || format != "matroska" || !crate::webm::single_track(bytes) {
                return decoded;
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = mode;
    Some(Decoded {
        raster: crate::decode(bytes, budget)?,
        attempted: None,
        hardware: None,
    })
}

#[cfg(target_os = "linux")]
fn format_for(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => Some("mov"),
        [0x1a, 0x45, 0xdf, 0xa3, ..] => Some("matroska"),
        [b'D', b'K', b'I', b'F', ..] if matches!(bytes.get(8..12)?, b"AV01" | b"VP90") => {
            Some("ivf")
        }
        [0, 0, 0, 1, n, ..] | [0, 0, 1, n, ..] if matches!(n & 31, 6..=9) => Some("h264"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => Some("wav"),
        [b'f', b'L', b'a', b'C', ..] => Some("flac"),
        [b'O', b'g', b'g', b'S', ..] => Some("ogg"),
        [0xff, n, ..] if n & 0xf6 == 0xf0 => Some("aac"),
        [b'I', b'D', b'3', ..] | [0xff, 0xe0..=0xff, ..] => Some("mp3"),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
struct FileDecoder {
    file: File,
    probe: PathBuf,
    decoder: PathBuf,
    format: &'static str,
}

#[cfg(target_os = "linux")]
const MAX_SECONDS: usize = 30;

#[cfg(target_os = "linux")]
const MAX_PCM_BYTES: usize = MAX_SECONDS * RATE * FRAME_BYTES;

#[cfg(target_os = "linux")]
impl FileDecoder {
    fn new(bytes: &[u8], format: &'static str, probe: PathBuf, decoder: PathBuf) -> Option<Self> {
        use rustix::fs::{memfd_create, MemfdFlags};
        let mut file = File::from(memfd_create("jterm-media", MemfdFlags::CLOEXEC).ok()?);
        file.write_all(bytes).ok()?;
        Some(Self {
            file,
            probe,
            decoder,
            format,
        })
    }

    fn input(&mut self, probe: bool) -> Option<Command> {
        self.file.rewind().ok()?;
        let mut cmd = Command::new(if probe { &self.probe } else { &self.decoder });
        cmd.stdin(Stdio::from(self.file.try_clone().ok()?))
            .stdout(Stdio::piped()).stderr(Stdio::null())
            .env_remove("FFREPORT")
            .args(["-loglevel", "error", "-max_alloc", "67108864", "-threads", "1",
                "-max_pixels", "8388608", "-protocol_whitelist", "fd",
                "-codec_whitelist", "h264,h264_qsv,av1,av1_qsv,libdav1d,libaom-av1,vp8,vp8_qsv,vp9,vp9_qsv,aac,mp3,mp3float,opus,libopus,vorbis,flac,pcm_s16le,pcm_s24le,pcm_s32le,pcm_f32le,pcm_u8",
                "-f", self.format]);
        if !probe {
            cmd.args([
                "-nostdin",
                "-xerror",
                "-noautorotate",
                "-filter_threads",
                "1",
            ]);
        }
        Some(cmd)
    }

    fn decode(mut self, budget: usize, mode: Acceleration) -> Option<Decoded> {
        let mut cmd = self.input(true)?;
        cmd.args(["-show_entries",
            "stream=index,codec_type,codec_name,width,height,avg_frame_rate:packet=stream_index,pts_time,duration_time",
            "-of", "compact=p=1:nk=0", "-i", "fd:"]);
        let probe = process::run(&mut cmd, |output| {
            const CAP: usize = 512 * 1024;
            let mut data = String::new();
            output.take(CAP as u64 + 1).read_to_string(&mut data).ok()?;
            (data.len() <= CAP).then_some(data)
        })?;
        let mut video = None;
        let mut audio = false;
        for stream in probe.lines().filter(|s| s.starts_with("stream|")) {
            match field(stream, "codec_type")? {
                "video" if video.is_none() => video = Some(stream),
                "audio" if !audio => audio = true,
                _ => return None,
            }
        }
        let mut attempted = None;
        let mut hardware = None;
        let mut image = None;
        let mut video_origin = None;
        if let Some(stream) = video {
            let size = (
                field(stream, "width")?.parse().ok()?,
                field(stream, "height")?.parse().ok()?,
            );
            let (origin, timing) = durations(&probe, stream, MAX_MEDIA_FRAMES)?;
            video_origin = origin;
            let output = display_size(size, timing.len(), audio)?;
            if timing.len() > frame_limit(output, budget)? {
                return None;
            }
            let codec = field(stream, "codec_name")?;
            if !matches!(codec, "av1" | "h264" | "vp8" | "vp9") {
                return None;
            }
            attempted = match mode {
                Acceleration::Auto if Path::new("/dev/dri/renderD128").exists() => {
                    Some(Acceleration::Vaapi)
                }
                Acceleration::Auto if Path::new("/dev/nvidia0").exists() => {
                    Some(Acceleration::Cuda)
                }
                Acceleration::Auto | Acceleration::Software => None,
                other => Some(other),
            };
            let count = timing.len();
            let pixels = attempted
                .and_then(|device| {
                    let data = self.video(codec, output, count, Some(device))?;
                    hardware = Some(device);
                    Some(data)
                })
                .or_else(|| self.video(codec, output, count, None))?;
            let frames = pixels.into_iter().zip(timing).collect();
            image = Some(InlineRaster::from_frames(
                output.0,
                output.1,
                frames,
                NonZeroU32::new(1),
            )?);
        }
        let raster = if audio {
            let mut cmd = self.input(false)?;
            // Preserve the container clock and shift both tracks to the
            // first displayed video PTS. first_pts trims early sound and
            // pads late sound with silence on the PCM sample grid.
            let mut filter = String::new();
            if let Some(origin) = video_origin {
                cmd.arg("-copyts");
                filter = format!("asetpts=PTS-{}/1000000/TB,", origin.as_micros());
            }
            filter.push_str("aresample=48000:async=1:first_pts=0");
            cmd.args([
                "-i", "fd:", "-map", "0:a:0", "-vn", "-sn", "-dn", "-ac", "2", "-af", &filter,
                "-ar", "48000", "-f", "s16le", "pipe:1",
            ]);
            let cost = image
                .as_ref()
                .map_or(320 * 64 * 4, InlineRaster::retained_bytes);
            let cap = budget.checked_sub(cost)?.min(MAX_PCM_BYTES);
            if cap < FRAME_BYTES {
                return None;
            }
            let pcm = process::run(&mut cmd, |pipe| read_pcm(pipe, cap))?;
            image.or_else(|| waveform(&pcm))?.with_audio(pcm)?
        } else {
            image?
        };
        Some(Decoded {
            raster,
            attempted,
            hardware,
        })
    }

    fn video(
        &mut self,
        codec: &str,
        output: (u32, u32),
        count: usize,
        device: Option<Acceleration>,
    ) -> Option<Vec<Vec<u8>>> {
        let mut cmd = self.input(false)?;
        if let Some(device) = device {
            let api = match device {
                Acceleration::Vaapi => "vaapi",
                Acceleration::Cuda => "cuda",
                Acceleration::Qsv => "qsv",
                _ => return None,
            };
            cmd.args(["-hwaccel", api, "-hwaccel_output_format", api]);
            if device == Acceleration::Qsv {
                cmd.arg("-c:v").arg(format!("{codec}_qsv"));
            } else if codec == "av1" {
                cmd.args(["-c:v", "av1"]);
            }
        }
        cmd.args(["-i", "fd:", "-map", "0:v:0", "-an", "-sn", "-dn"]);
        // hwdownload refuses software frames. Only count genuine hardware
        // decodes. A fixed output geometry also prevents mid-stream changes
        // from altering our row stride.
        let prefix = if device.is_some() {
            "hwdownload,format=nv12,"
        } else {
            ""
        };
        let (w, h) = output;
        let stride = w as usize * h as usize * 4;
        cmd.arg("-vf").arg(format!(
            "{prefix}scale={w}:{h}:flags=fast_bilinear,format=rgba"
        ));
        cmd.arg("-frames:v").arg((count + 1).to_string()).args([
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "rgba",
            "-threads",
            "1",
            "-f",
            "rawvideo",
            "pipe:1",
        ]);
        process::run(&mut cmd, |pipe| read_frames(pipe, stride, count))
    }
}

// Decode directly into the retained sample allocation. The one extra byte
// makes overflow a partial stereo frame, even when the caller's budget
// itself ends between samples.
#[cfg(target_os = "linux")]
fn read_pcm(pipe: impl Read, cap: usize) -> Option<Vec<i16>> {
    let cap = cap / FRAME_BYTES * FRAME_BYTES;
    let mut pipe = pipe.take(cap as u64 + 1);
    let mut samples = Vec::with_capacity(cap / 2);
    let mut block = [0; 8192];
    loop {
        let n = read_pcm_block(&mut pipe, &mut block).ok()?;
        samples.extend(
            block[..n]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|p| i16::from_le_bytes(*p)),
        );
        if n < block.len() {
            return (!samples.is_empty()).then_some(samples);
        }
    }
}

// The probe and the remaining pixel budget bound these sizes before spawn.
// Read straight into the buffers retained by InlineRaster, and check for
// one extra byte so even a partial unexpected frame rejects the clip.
#[cfg(target_os = "linux")]
fn read_frames(mut pipe: impl Read, stride: usize, count: usize) -> Option<Vec<Vec<u8>>> {
    let mut frames = Vec::with_capacity(count);
    for _ in 0..count {
        let mut frame = vec![0; stride];
        pipe.read_exact(&mut frame).ok()?;
        frames.push(frame);
    }
    pipe.read_exact(&mut [0])
        .is_err_and(|e| e.kind() == std::io::ErrorKind::UnexpectedEof)
        .then_some(frames)
}

// Preserve all frame times when the original size would exceed the store.
// Reserve space for a full-length track and use an integer divisor to keep
// the aspect ratio. Remaining history budget cannot change the same clip's
// geometry or force it into a tiny thumbnail.
#[cfg(target_os = "linux")]
fn display_size((w, h): (u32, u32), count: usize, audio: bool) -> Option<(u32, u32)> {
    if w.min(h) == 0 || w.max(h) > MAX_MEDIA_DIMENSION || w * h > 8_388_608 {
        return None;
    }
    let pcm = if audio { MAX_PCM_BYTES } else { 0 };
    let pixels = (MAX_MEDIA_PIXELS_BYTES - pcm) / count / 4;
    for divisor in 1..=MAX_MEDIA_DIMENSION {
        let size = (w.div_ceil(divisor), h.div_ceil(divisor));
        if (size.0 * size.1) as usize <= pixels {
            return Some(size);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split('|')
        .find_map(|s| s.strip_prefix(key)?.strip_prefix('='))
}

#[cfg(target_os = "linux")]
fn seconds(text: &str) -> Option<Duration> {
    Duration::try_from_secs_f64(text.parse().ok()?).ok()
}

// Packets may arrive in decode order (B frames). Use presentation order
// and adjacent timestamps, retaining the declared dwell for the last frame.
#[cfg(target_os = "linux")]
fn durations(probe: &str, stream: &str, cap: usize) -> Option<(Option<Duration>, Vec<Duration>)> {
    let index = field(stream, "index")?;
    let mut packets = Vec::new();
    for packet in probe
        .lines()
        .filter(|s| s.starts_with("packet|") && field(s, "stream_index") == Some(index))
    {
        if packets.len() == cap {
            return None;
        }
        let pts = field(packet, "pts_time")?;
        let start = if pts == "N/A" {
            None
        } else {
            Some(seconds(pts)?)
        };
        let delay = field(packet, "duration_time")
            .and_then(seconds)
            .filter(|d| !d.is_zero());
        packets.push((start, delay));
    }
    packets.sort_unstable_by_key(|p| p.0);
    if packets.is_empty() {
        return None;
    }
    let average = field(stream, "avg_frame_rate").and_then(|rate| {
        let (n, d) = rate.split_once('/')?;
        Duration::try_from_secs_f64(d.parse::<f64>().ok()? / n.parse::<f64>().ok()?).ok()
    });
    let mut result = Vec::new();
    let mut elapsed = Duration::ZERO;
    for (i, &(start, delay)) in packets.iter().enumerate() {
        let delay = match (start, packets.get(i + 1)) {
            (Some(t), Some((Some(next), _))) => next.checked_sub(t)?,
            _ => delay.or(average).or_else(|| result.last().copied())?,
        };
        elapsed = elapsed.checked_add(delay)?;
        if delay.is_zero() || elapsed > Duration::from_secs(MAX_SECONDS as u64) {
            return None;
        }
        result.push(delay);
    }
    Some((packets[0].0, result))
}

#[cfg(target_os = "linux")]
fn waveform(pcm: &[i16]) -> Option<InlineRaster> {
    let mut rgba = [17, 24, 39, 255].repeat(320 * 64);
    let peak = pcm.iter().map(|s| s.unsigned_abs()).max()?.max(1) as usize;
    for (x, samples) in pcm.chunks(pcm.len().div_ceil(320)).enumerate() {
        let amplitude = samples.iter().map(|s| s.unsigned_abs()).max()? as usize * 29 / peak;
        for y in (31 - amplitude)..=(32 + amplitude) {
            let i = (y * 320 + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[62, 211, 190, 255]);
        }
    }
    InlineRaster::new(320, 64, rgba)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn stereo_pcm_survives_fragmented_reads_and_never_retains_a_prefix() {
        let expected = [i16::MIN, 1, -2, i16::MAX, 0x1234, -0x5678];
        let bytes: Vec<_> = expected.into_iter().flat_map(i16::to_le_bytes).collect();
        for split in 0..=bytes.len() {
            for spare in 0..FRAME_BYTES {
                let pipe = bytes[..split].chain(&bytes[split..]);
                assert_eq!(read_pcm(pipe, bytes.len() + spare).unwrap(), expected);
            }
        }
        for cap in 0..bytes.len() {
            assert!(read_pcm(bytes.as_slice(), cap).is_none());
        }
        for cut in [0, 1, 2, 3, 5, 6, 7, 9, 10, 11] {
            assert!(read_pcm(&bytes[..cut], bytes.len()).is_none());
        }
        for spare in 0..FRAME_BYTES {
            let mut pipe = bytes.as_slice().chain(bytes.as_slice());
            assert!(read_pcm(&mut pipe, bytes.len() + spare).is_none());
            assert_eq!(pipe.get_ref().1.len(), bytes.len() - 1);
        }
    }

    #[test]
    fn stereo_pcm_checks_one_extra_byte_at_a_block_boundary() {
        let bytes = [0x93; 8192];
        let expected = vec![i16::from_le_bytes([0x93; 2]); 4096];
        assert_eq!(read_pcm(bytes.as_slice(), bytes.len()).unwrap(), expected);
        let mut extra = bytes.as_slice().chain(bytes.as_slice());
        assert!(read_pcm(&mut extra, bytes.len()).is_none());
        assert_eq!(extra.get_ref().1.len(), bytes.len() - 1);
        let mut expected = expected;
        expected.extend([1, 2]);
        let pipe = bytes.as_slice().chain([1, 0, 2, 0].as_slice());
        assert_eq!(read_pcm(pipe, bytes.len() + 4).unwrap(), expected);
    }

    #[test]
    fn raw_frames_require_exact_output_across_pipe_boundaries() {
        let bytes = b"abcdefgh";
        for split in 0..=bytes.len() {
            let pipe = bytes[..split].chain(&bytes[split..]);
            assert_eq!(
                read_frames(pipe, 4, 2).unwrap(),
                [b"abcd".to_vec(), b"efgh".to_vec()]
            );
        }
        for len in 0..bytes.len() {
            assert!(read_frames(&bytes[..len], 4, 2).is_none());
        }
        for extra in [1, 4, 8] {
            let mut pipe = bytes.as_slice().chain(&bytes[..extra]);
            assert!(read_frames(&mut pipe, 4, 2).is_none());
            assert_eq!(pipe.get_ref().1.len(), extra - 1);
        }
    }
}
