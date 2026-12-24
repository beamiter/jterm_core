//! Long playback is independent of terminal parsing and snapshot publication.
use crate::InlineRaster;
use jterm_engine::terminal::{RasterStream, STREAM_MAGIC};
use std::{
    any::Any,
    collections::VecDeque,
    io::{self, Read, Write},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

/// An immutable, tightly packed RGBA8 frame. A zero index is the placeholder.
/// The same sample may be shared by several render passes without a copy.
pub struct StreamSample {
    pub index: usize,
    pub rgba: Arc<Vec<u8>>,
    pub next_in: Option<Duration>,
}

#[derive(Clone, Copy, Debug)]
pub struct StreamInfo {
    pub av1: bool,
    pub has_audio: bool,
    pub fps: u8,
}

pub fn stream_info(raster: &InlineRaster) -> Option<StreamInfo> {
    Some(stream(raster)?.info)
}

struct Stream {
    info: StreamInfo,
    player: Arc<Player>,
    input: Mutex<Option<StreamInput>>,
    tx: Mutex<Option<(u32, mpsc::SyncSender<Vec<u8>>)>>,
}

/// Single-consumer encoded Matroska stream. Read only on a worker thread.
pub struct StreamInput {
    rx: mpsc::Receiver<Vec<u8>>,
    current: io::Cursor<Vec<u8>>,
}

impl Read for StreamInput {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.current.position() as usize == self.current.get_ref().len() {
            match self.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(data) => self.current = io::Cursor::new(data),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(0),
                Err(_) => return Err(io::ErrorKind::TimedOut.into()),
            }
        }
        self.current.read(out)
    }
}

impl RasterStream for Stream {
    fn push(&self, seq: u32, data: &[u8]) -> bool {
        let Ok(mut sender) = self.tx.lock() else {
            return false;
        };
        let Some((expected, tx)) = sender.take() else {
            return false;
        };
        if expected != seq || data.len() > 32768 {
            return false;
        }
        if data.is_empty() {
            return true;
        }
        if seq == u32::MAX || tx.try_send(data.to_vec()).is_err() {
            return false;
        }
        *sender = Some((seq + 1, tx));
        true
    }
}

fn stream(raster: &InlineRaster) -> Option<&Stream> {
    (raster.stream()? as &dyn Any).downcast_ref()
}

/// Claim compressed input instead of the built-in player. Call before sampling.
pub fn take_stream_input(raster: &InlineRaster) -> Option<StreamInput> {
    stream(raster)?.input.lock().ok()?.take()
}

pub(super) fn open(data: &[u8], budget: usize) -> Option<InlineRaster> {
    let h = data.strip_prefix(STREAM_MAGIC)?;
    if h.len() != 18 || h[8..12] != [0; 4] {
        return None;
    }
    let id = u64::from_be_bytes(h[..8].try_into().ok()?);
    let w = u16::from_be_bytes(h[12..14].try_into().ok()?) as u32;
    let hgt = u16::from_be_bytes(h[14..16].try_into().ok()?) as u32;
    if w.min(hgt) == 0
        || w.max(hgt) > 1920
        || w * hgt > 1280 * 720
        || !(1..=60).contains(&h[16])
        || h[17] > 3
    {
        return None;
    }
    let bytes = (w * hgt * 4) as usize;
    let reserve = 6 * bytes + 3 * 1024 * 1024;
    if reserve + bytes > budget {
        return None;
    }
    let (tx, rx) = mpsc::sync_channel(64);
    let stream = Stream {
        player: Arc::new(Player::new(bytes, h[16])),
        info: StreamInfo {
            fps: h[16],
            has_audio: h[17] & 1 != 0,
            av1: h[17] & 2 != 0,
        },
        tx: Mutex::new(Some((1, tx))),
        input: Mutex::new(Some(StreamInput {
            rx,
            current: io::Cursor::default(),
        })),
    };
    InlineRaster::new(w, hgt, vec![0; bytes])?.with_stream(id, reserve, Arc::new(stream))
}

/// The first visible owner starts a single decoder. Never wait for a pipe,
/// device, frame or codec on the caller. An owner must renew the audio lease
/// while the stream is visible. An observer can sample the shared frames but
/// cannot claim the compressed input before the owner chooses a decoder.
pub fn sample_stream(raster: &InlineRaster, now: Instant, owner: bool) -> Option<StreamSample> {
    let stream = stream(raster)?;
    let player = &stream.player;
    let audio = owner && stream.info.has_audio;
    let sample = {
        let mut state = player.state.lock().ok()?;
        state.visible = Instant::now();
        if audio {
            state.owner = Some(state.visible);
        }
        let sample = state.present(now);
        player.space.notify_all();
        sample
    };
    if !owner {
        return Some(sample);
    }
    if let Some(input) = take_stream_input(raster) {
        let owner = Arc::clone(player);
        let size = (raster.width(), raster.height());
        let sound = audio && std::env::var_os("JTERM_MEDIA_AUDIO").as_deref() == Some("1".as_ref());
        if thread::Builder::new()
            .name("jterm-stream".into())
            .spawn(move || {
                let _ = run(&owner, input, size, sound);
                owner.cancel();
            })
            .is_err()
        {
            player.cancel();
        }
    }
    Some(sample)
}

/// Revoke the owner lease immediately. Audio is not restarted from a partial
/// Matroska stream when the owner returns.
pub fn stop_stream_audio(raster: &InlineRaster) {
    if let Some(stream) = stream(raster) {
        if let Ok(mut state) = stream.player.state.lock() {
            state.owner = None;
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.player.cancel();
    }
}

const PREFETCH: usize = 3;
const POLL: Duration = Duration::from_millis(6);
const LEASE: Duration = Duration::from_millis(1500);
const IDLE: Duration = Duration::from_secs(10);

struct Player {
    state: Mutex<State>,
    space: std::sync::Condvar,
    stop: AtomicBool,
}

struct Frame {
    index: usize,
    rgba: Arc<Vec<u8>>,
}

struct State {
    fps: u8,
    visible: Instant,
    progress: Instant,
    owner: Option<Instant>,
    current: Frame,
    queue: VecDeque<Frame>,
    ended: bool,
    // Each observation pairs an instant with the media time at that instant.
    origin: Option<(Instant, Duration)>,
    audio: Option<(Instant, Duration)>,
    awaiting_audio: bool,
}

impl State {
    fn pts(&self, index: usize) -> Duration {
        Duration::from_secs_f64(index.saturating_sub(1) as f64 / self.fps as f64)
    }

    fn position(&mut self, now: Instant) -> Duration {
        if let Some((at, pts)) = self.audio {
            // ffplay reports the SDL playback head (not the write head).
            // Re-anchor the fallback clock so loss of sound cannot rewind it.
            self.origin = Some((at, pts));
        }
        let (at, pts) = *self.origin.get_or_insert((now, Duration::ZERO));
        let delta = now.saturating_duration_since(at);
        if self.awaiting_audio && self.audio.is_none() && delta < Duration::from_millis(300) {
            return Duration::ZERO;
        }
        pts.saturating_add(delta)
    }

    fn present(&mut self, now: Instant) -> StreamSample {
        let mut next_in = Some(POLL);
        if !self.queue.is_empty() {
            let position = self.position(now);
            // If a compositor missed its deadline, present the newest frame
            // already due instead of displaying a backlog in slow motion.
            while let Some(frame) = self.queue.front() {
                let pts = self.pts(frame.index);
                if pts > position {
                    next_in = Some(pts - position);
                    if self.awaiting_audio && self.audio.is_none() {
                        next_in = Some(POLL);
                    }
                    break;
                }
                self.current = self.queue.pop_front().unwrap();
            }
        }
        if self.ended && self.queue.is_empty() {
            next_in = None;
        }
        StreamSample {
            index: self.current.index,
            rgba: self.current.rgba.clone(),
            next_in,
        }
    }
}

impl Player {
    fn new(bytes: usize, fps: u8) -> Self {
        let now = Instant::now();
        Self {
            state: Mutex::new(State {
                fps,
                visible: now,
                progress: now,
                owner: None,
                current: Frame {
                    index: 0,
                    rgba: Arc::new(vec![0; bytes]),
                },
                queue: VecDeque::with_capacity(PREFETCH),
                ended: false,
                origin: None,
                audio: None,
                awaiting_audio: false,
            }),
            space: std::sync::Condvar::new(),
            stop: AtomicBool::new(false),
        }
    }

    fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        self.state.lock().unwrap().ended = true;
        self.space.notify_all();
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn frames(&self, mut pipe: impl Read, bytes: usize) {
        for index in 1..usize::MAX {
            if self.stopped() {
                break;
            }
            let mut rgba = vec![0; bytes];
            if pipe.read_exact(&mut rgba).is_err() {
                break;
            }
            let state = self.state.lock().unwrap();
            let mut state = self
                .space
                .wait_while(state, |s| !self.stopped() && s.queue.len() == PREFETCH)
                .unwrap();
            if self.stopped() {
                break;
            }
            state.progress = Instant::now();
            state.queue.push_back(Frame {
                index,
                rgba: Arc::new(rgba),
            });
        }
    }

    fn audio_clock(&self, pipe: impl Read) {
        // Bound each diagnostic line; binary container tags must not allocate
        // arbitrary buffers or set a non-finite presentation time.
        let mut line = Vec::with_capacity(256);
        for byte in io::BufReader::new(pipe).bytes().map_while(Result::ok) {
            match byte {
                b'\r' | b'\n' => {
                    if let Some(pts) = audio_timestamp(&line) {
                        let mut state = self.state.lock().unwrap();
                        let now = Instant::now();
                        let elapsed = state.origin.map_or(Duration::ZERO, |(t, p)| {
                            p + now.saturating_duration_since(t)
                        });
                        if pts <= elapsed + Duration::from_secs(1)
                            && state.audio.is_none_or(|(_, prev)| pts >= prev)
                        {
                            state.audio = Some((now, pts));
                        }
                    }
                    line.clear();
                }
                _ if line.len() < 256 => line.push(byte),
                _ => {}
            }
        }
    }
}

fn audio_timestamp(line: &[u8]) -> Option<Duration> {
    let mut fields = std::str::from_utf8(line).ok()?.split_ascii_whitespace();
    let seconds = fields.next()?.parse::<f64>().ok()?;
    if fields.next()? != "M-A:" || !seconds.is_finite() || !(0.0..1e9).contains(&seconds) {
        return None;
    }
    Some(Duration::from_secs_f64(seconds))
}

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn tool(name: &str) -> io::Result<Command> {
    let path = crate::ffmpeg::program(name).ok_or(io::ErrorKind::NotFound)?;
    let mut command = Command::new(path);
    command
        .env_remove("FFREPORT")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .args([
            "-hide_banner",
            "-max_alloc",
            "67108864",
            "-threads",
            "1",
            "-protocol_whitelist",
            "pipe",
            "-probesize",
            "4096",
            "-analyzeduration",
            "1",
            "-f",
            "matroska",
        ]);
    Ok(command)
}

fn video(size: (u32, u32)) -> io::Result<Process> {
    let (w, h) = size;
    let mut cmd = tool("ffmpeg")?;
    cmd.stdout(Stdio::piped()).args([
        "-nostdin",
        "-loglevel",
        "error",
        "-xerror",
        "-max_pixels",
        "8388608",
        "-codec_whitelist",
        "h264,av1,libdav1d,libaom-av1,opus,libopus",
        "-noautorotate",
        "-i",
        "pipe:0",
        "-map",
        "0:v:0",
        "-an",
        "-sn",
        "-dn",
        "-filter_threads",
        "1",
        "-vf",
        &format!("scale={w}:{h},format=rgb24,format=rgba"),
        "-fps_mode",
        "passthrough",
        "-threads",
        "1",
        "-f",
        "rawvideo",
        "pipe:1",
    ]);
    Ok(Process(cmd.spawn()?))
}

fn sound() -> io::Result<Process> {
    let mut cmd = tool("ffplay")?;
    cmd.stderr(Stdio::piped()).args([
        "-loglevel",
        "info",
        "-stats",
        "-nodisp",
        "-autoexit",
        "-vn",
        "-sn",
        "-codec_whitelist",
        "libopus,opus",
        "-i",
        "pipe:0",
    ]);
    Ok(Process(cmd.spawn()?))
}

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

fn run(
    player: &Arc<Player>,
    mut input: StreamInput,
    size: (u32, u32),
    audio: bool,
) -> io::Result<()> {
    let previous = ACTIVE.fetch_add(1, Ordering::Relaxed);
    let _slot = Slot;
    if previous >= 4 || player.stopped() {
        return Ok(());
    }
    player.state.lock().unwrap().progress = Instant::now();
    let mut video = video(size)?;
    let mut audio = if audio { sound().ok() } else { None };
    let mut video_in = video.0.stdin.take().unwrap();
    let audio_in = audio.as_mut().and_then(|child| child.0.stdin.take());
    let stdout = video.0.stdout.take().unwrap();
    let bytes = (size.0 * size.1 * 4) as usize;
    let owner = player.clone();
    let frames = thread::Builder::new().spawn(move || owner.frames(stdout, bytes))?;
    if let Some(pipe) = audio.as_mut().and_then(|child| child.0.stderr.take()) {
        let owner = player.clone();
        player.state.lock().unwrap().awaiting_audio = true;
        thread::Builder::new().spawn(move || owner.audio_clock(pipe))?;
    }
    let owner = player.clone();
    let writer = thread::Builder::new().spawn(move || {
        // Feed video immediately. Buffer only the compressed prefix destined
        // for the audio device until the first frame is actually presented.
        // Without this gate a slow decoder startup can lose a whole clip.
        const PREROLL: usize = 512 * 1024;
        let mut audio_in = audio_in;
        let mut pending = Vec::with_capacity(if audio_in.is_some() { PREROLL } else { 0 });
        let mut started = false;
        let mut buffer = [0; 32768];
        while !owner.stopped() {
            let n = match input.read(&mut buffer) {
                Err(e) if e.kind() == io::ErrorKind::TimedOut => 0,
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            if video_in.write_all(&buffer[..n]).is_err() {
                break;
            }
            if let Some(sink) = &mut audio_in {
                if !started {
                    started = owner.state.lock().unwrap().current.index != 0;
                }
                if !started && pending.len() + n <= PREROLL {
                    pending.extend_from_slice(&buffer[..n]);
                    continue;
                }
                // Above the preroll limit prefer a live, bounded pipeline.
                started = true;
                if sink
                    .write_all(&pending)
                    .and_then(|()| sink.write_all(&buffer[..n]))
                    .is_err()
                {
                    audio_in = None;
                }
                pending.clear();
            }
        }
        // A short stream can arrive entirely before the first decoded frame.
        drop(video_in);
        if let Some(mut sink) = audio_in.filter(|_| !pending.is_empty()) {
            let state = owner.state.lock().unwrap();
            let guard = owner
                .space
                .wait_while(state, |s| !owner.stopped() && s.current.index == 0)
                .unwrap();
            drop(guard);
            if !owner.stopped() {
                let _ = sink.write_all(&pending);
            }
        }
    })?;
    loop {
        let lease = {
            let state = player.state.lock().unwrap();
            if player.stopped() || state.visible.elapsed() > IDLE || state.progress.elapsed() > IDLE
            {
                break;
            }
            state.owner.is_some_and(|ts| ts.elapsed() < LEASE)
        };
        if let Some(child) = &mut audio {
            if !lease || child.0.try_wait()?.is_some() {
                audio = None;
                player.state.lock().unwrap().awaiting_audio = false;
            }
        }
        if frames.is_finished()
            && (audio.is_none() || {
                let state = player.state.lock().unwrap();
                state.current.index == 0 && state.queue.is_empty()
            })
        {
            break;
        }
        thread::sleep(Duration::from_millis(12));
    }
    player.cancel();
    drop((video, audio));
    let _ = writer.join();
    let _ = frames.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_compositor_skips_expired_frames_without_copying() {
        let player = Player::new(4, 20);
        let mut state = player.state.lock().unwrap();
        let now = Instant::now();
        for index in 1..=3 {
            state.queue.push_back(Frame {
                index,
                rgba: Arc::new(vec![index as u8; 4]),
            });
        }
        let sample = state.present(now);
        assert_eq!(sample.index, 1);
        assert_eq!(sample.next_in, Some(Duration::from_millis(50)));
        let again = state.present(now + Duration::from_millis(30));
        assert!(Arc::ptr_eq(&sample.rgba, &again.rgba));
        state.ended = true;
        let last = state.present(now + Duration::from_millis(130));
        assert_eq!(last.index, 3);
        assert_eq!(last.next_in, None);
        assert_eq!(sample.rgba[0], 1);
    }

    #[test]
    fn audio_head_reanchors_fallback_and_rejects_invalid_samples() {
        let player = Player::new(4, 24);
        let mut state = player.state.lock().unwrap();
        let now = Instant::now();
        state.awaiting_audio = true;
        assert!(state.position(now).is_zero());
        assert!(state.position(now + Duration::from_millis(120)).is_zero());
        state.audio = Some((now + Duration::from_millis(125), Duration::from_millis(20)));
        assert_eq!(
            state.position(now + Duration::from_millis(130)),
            Duration::from_millis(25)
        );
        state.awaiting_audio = false;
        assert_eq!(
            state.position(now + Duration::from_millis(230)),
            Duration::from_millis(125)
        );
        assert_eq!(
            audio_timestamp(b"   0.41 M-A:  0.000 fd= 0"),
            Some(Duration::from_millis(410))
        );
        for line in [
            "nan M-A:",
            "-1 M-A:",
            "inf M-A:",
            "1.4 fd=",
            "0.00 nope",
            "1e30 M-A:",
        ] {
            assert_eq!(audio_timestamp(line.as_bytes()), None);
        }
    }
}
