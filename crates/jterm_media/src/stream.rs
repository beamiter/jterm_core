//! Long playback is independent of terminal parsing and snapshot publication.
use crate::InlineRaster;
use jterm_engine::terminal::STREAM_MAGIC;
#[path = "stream_audio.rs"]
mod audio;
#[path = "stream_discipline.rs"]
mod discipline;
#[path = "stream_input.rs"]
mod stream_input;
#[path = "stream_visibility.rs"]
mod visibility;
use std::{
    any::Any,
    collections::VecDeque,
    io::{self, Read, Write},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use stream_input::Ingress;
pub use stream_input::StreamInput;
pub use visibility::VisibleStreamAudio;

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

/// Snapshot of the bounded encoded queue, independent of decoded frame counts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StreamIngressStats {
    /// Most encoded bytes retained at once, shared by all readers.
    pub high_water_bytes: usize,
    /// Hard byte limit charged against the placement budget.
    pub capacity_bytes: usize,
    /// Bytes pending for the main and audio readers at overflow, before the
    /// rejected packet. Inactive readers have zero pending bytes.
    pub overflow_unread: Option<[usize; 2]>,
    /// A packet failed sequence, size or capacity checks. Clean EOF is false.
    pub rejected: bool,
}

/// Inspect queue pressure without advancing a reader or renewing playback.
pub fn stream_ingress_stats(raster: &InlineRaster) -> Option<StreamIngressStats> {
    Some(stream(raster)?.ingress.stats())
}

/// Source and output stereo PCM frame counts for the current or last built-in
/// audio device. Each new device starts at zero. These count PCM processed
/// for delivery, not bytes heard at a physical speaker.
pub fn stream_audio_frames(raster: &InlineRaster) -> Option<(u64, u64)> {
    let stream = stream(raster)?;
    let state = stream.player.state.lock().ok()?;
    stream.info.has_audio.then(|| state.recovery.counts())
}

struct Stream {
    info: StreamInfo,
    player: Arc<Player>,
    input: Mutex<Option<StreamInput>>,
    ingress: Arc<Ingress>,
}

fn stream(raster: &InlineRaster) -> Option<&Stream> {
    (raster.stream()? as &dyn Any).downcast_ref()
}

/// Claim compressed input instead of the built-in player. Call before sampling.
pub fn take_stream_input(raster: &InlineRaster) -> Option<StreamInput> {
    stream(raster)?.input.lock().ok()?.take()
}

const MIB: usize = 1024 * 1024;
const MIN_INGRESS: usize = 2 * MIB;

fn sound_enabled() -> bool {
    std::env::var_os("JTERM_MEDIA_AUDIO").as_deref() == Some("1".as_ref())
}

// The slowest reader pins the common prefix. For two active clocks,
// estimate ten seconds at 0.8 compressed bits per source pixel per frame.
// This is burst headroom, not a guarantee for arbitrary encoders or drift.
// Dimensions and fps are checked before this calculation.
fn ingress_capacity(pixels: usize, fps: u8, sound: bool, available: usize) -> Option<usize> {
    if available < MIN_INGRESS {
        return None;
    }
    if !sound {
        return Some(MIN_INGRESS);
    }
    let target = (pixels * usize::from(fps)).clamp(MIN_INGRESS, 6 * MIB);
    Some(target.min(available))
}

pub(super) fn open(data: &[u8], budget: usize) -> Option<InlineRaster> {
    let h = data.strip_prefix(STREAM_MAGIC)?;
    if h.len() != 18 || h[8..12] != [0; 4] {
        return None;
    }
    let id = u64::from_be_bytes(h[..8].try_into().ok()?);
    let w = u16::from_be_bytes(h[12..14].try_into().ok()?) as u32;
    let hgt = u16::from_be_bytes(h[14..16].try_into().ok()?) as u32;
    if id == 0
        || w.min(hgt) == 0
        || w.max(hgt) > 1920
        || w * hgt > 1280 * 720
        || !(1..=60).contains(&h[16])
        || h[17] > 3
    {
        return None;
    }
    let bytes = (w * hgt * 4) as usize;
    let info = StreamInfo {
        fps: h[16],
        has_audio: h[17] & 1 != 0,
        av1: h[17] & 2 != 0,
    };
    // Charge all seven surfaces, worker scratch and the actual queue.
    // A tight caller budget still admits the original 2 MiB configuration.
    let capacity = ingress_capacity(
        bytes / 4,
        info.fps,
        info.has_audio && sound_enabled(),
        budget.checked_sub(7 * bytes + MIB)?,
    )?;
    let reserve = 6 * bytes + MIB + capacity;
    let (ingress, input) = Ingress::open(capacity);
    let stream = Stream {
        player: Arc::new(Player::new(bytes, info.fps)),
        info,
        ingress,
        input: Mutex::new(Some(input)),
    };
    InlineRaster::new(w, hgt, vec![0; bytes])?.with_stream(id, reserve, Arc::new(stream))
}

/// The first visible owner starts a single decoder. Never wait for a pipe,
/// device, frame or codec on the caller. An owner must renew the audio lease
/// while the stream is visible. An observer can sample the shared frames but
/// cannot claim the compressed input before the owner chooses a decoder.
pub fn sample_stream(raster: &InlineRaster, now: Instant, owner: bool) -> Option<StreamSample> {
    poll_stream(raster, now, owner, false)
}

/// Prefetch as the visible owner without starting the playback clock or sound.
///
/// Until the first decoded picture is ready, the returned index is zero.
/// Present the first nonzero picture, then call [`sample_stream`] with
/// `owner = true` to start playback. Repeated pre-roll calls share the same
/// frame. Once playback has started this samples normally and cannot pause it.
/// The input buffer and first-paint watchdog still bound the wait.
pub fn preroll_stream(raster: &InlineRaster, now: Instant) -> Option<StreamSample> {
    poll_stream(raster, now, true, true)
}

fn poll_stream(
    raster: &InlineRaster,
    now: Instant,
    owner: bool,
    preroll: bool,
) -> Option<StreamSample> {
    let stream = stream(raster)?;
    let player = &stream.player;
    let audio = owner && stream.info.has_audio;
    let sample = {
        let mut state = player.state.lock().ok()?;
        state.visible = Instant::now();
        if audio && !(preroll && matches!(state.owner, AudioLease::Suspended(_))) {
            player.renew_audio(&mut state);
        }
        let first = state.current.index == 0;
        // A mirror must not acknowledge a draw on behalf of the owner.
        let queued = state.queue.len();
        let sample = if (preroll || !owner) && state.origin.is_none() {
            state.preview()
        } else {
            state.present(now)
        };
        // Both waiters need a wakeup on the first acknowledged frame. An
        // unchanged repaint or a mirror preview cannot unblock either one.
        if state.queue.len() < queued {
            if first {
                // First paint shortens both watchdogs.
                player.supervisor.notify_one();
            }
            player.space.notify_all();
        }
        sample
    };
    if !owner {
        return Some(sample);
    }
    if let Some(input) = take_stream_input(raster) {
        let owner = Arc::clone(player);
        let size = (raster.width(), raster.height());
        let sound = audio && sound_enabled();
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

/// Silence a temporarily hidden built-in stream. A subsequent visible owner
/// sample can resume at the current media position. Mirrors, pre-roll and
/// retained frames cannot restart output. The normal progress watchdog and
/// a bounded hidden lifetime still apply.
pub fn suspend_stream_audio(raster: &InlineRaster) {
    if let Some(stream) = stream(raster) {
        stream.player.suspend_audio();
    }
}

/// Permanently revoke a claimed audio lease, including while suspended.
/// Further samples can still present video but cannot reopen the device.
pub fn stop_stream_audio(raster: &InlineRaster) {
    if let Some(stream) = stream(raster) {
        stream.player.stop_audio();
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.ingress.close();
        self.player.cancel();
    }
}

const PREFETCH: usize = 3;
const POLL: Duration = Duration::from_millis(6);
// A transient compositor stall must not destroy the audio decoder. An
// explicit detach still revokes ownership immediately, including at startup.
const LEASE: Duration = Duration::from_secs(5);
const AUDIO_START: Duration = Duration::from_secs(2);
const IDLE: Duration = Duration::from_secs(10);
// An explicitly hidden owner may return after the ordinary visibility
// deadline. Never retain a slot forever, even for a live source.
const HIDDEN: Duration = Duration::from_secs(60);
// A full pre-roll queue makes no further progress until the window's first
// paint (e.g. shader compilation). Keep this wait bounded separately.
const FIRST_PAINT: Duration = Duration::from_secs(60);

struct Player {
    state: Mutex<State>,
    space: std::sync::Condvar,
    // Keep normal frame and clock updates off the supervisor's wake path.
    supervisor: std::sync::Condvar,
    stop: AtomicBool,
}

struct Frame {
    index: usize,
    rgba: Arc<Vec<u8>>,
}

#[derive(Clone, Copy)]
enum AudioLease {
    Unclaimed,
    Active(Instant),
    Suspended(Instant),
    Released,
}

struct State {
    fps: u8,
    visible: Instant,
    progress: Instant,
    owner: AudioLease,
    // A rapid hide/show must still tear down the previous device. Only the
    // matching generation can update the clock or release its audio lease.
    generation: u64,
    device: Option<audio::Device>,
    pcm_progress: Option<Instant>,
    recovery: discipline::Recovery,
    frames_done: bool,
    current: Frame,
    queue: VecDeque<Frame>,
    // One retired surface fits the existing six-frame decoder reservation
    // (current, three queued, one being read and one waiting for reuse).
    spare: Option<Arc<Vec<u8>>>,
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

    fn idle_timeout(&self) -> Duration {
        if self.current.index == 0 && !self.queue.is_empty() {
            FIRST_PAINT
        } else {
            IDLE
        }
    }

    fn idle_remaining(&self, now: Instant) -> Duration {
        if let AudioLease::Suspended(since) = self.owner {
            return HIDDEN
                .saturating_sub(now.saturating_duration_since(since))
                .min(IDLE.saturating_sub(now.saturating_duration_since(self.progress)));
        }
        let last = self.visible.min(self.progress);
        self.idle_timeout()
            .saturating_sub(now.saturating_duration_since(last))
    }

    fn lease_remaining(&self, now: Instant) -> Duration {
        let timeout = if self.current.index == 0 {
            self.idle_timeout()
        } else {
            LEASE
        };
        match self.owner {
            AudioLease::Active(ts) => timeout.saturating_sub(now.saturating_duration_since(ts)),
            AudioLease::Suspended(ts) => HIDDEN.saturating_sub(now.saturating_duration_since(ts)),
            _ => Duration::ZERO,
        }
    }

    fn position(&mut self, now: Instant) -> Duration {
        if let Some((at, pts)) = self.audio {
            // ffplay reports the SDL playback head (not the write head).
            // Re-anchor the fallback clock so loss of sound cannot rewind it.
            self.origin = Some((at, pts));
        }
        let (at, pts) = *self.origin.get_or_insert((now, Duration::ZERO));
        let delta = now.saturating_duration_since(at);
        if self.awaiting_audio && self.audio.is_none() {
            // The sink may still be initializing. Once the grace period is
            // exhausted, advance from zero rather than jumping over it.
            return delta.saturating_sub(AUDIO_START);
        }
        pts.saturating_add(delta)
    }

    fn preview(&self) -> StreamSample {
        // Leave current.index at zero. The audio writer waits on that
        // predicate and the bounded decoder queue retains the same Arc.
        let frame = self.queue.front().unwrap_or(&self.current);
        StreamSample {
            index: frame.index,
            rgba: Arc::clone(&frame.rgba),
            next_in: (!self.ended || !self.queue.is_empty()).then_some(POLL),
        }
    }

    fn present(&mut self, now: Instant) -> StreamSample {
        let mut next_in = Some(POLL);
        if !self.queue.is_empty() {
            if self.current.index == 0 {
                // Acknowledge the pre-roll before switching to the shorter
                // running watchdog, even if the producer hasn't resumed yet.
                self.progress = Instant::now();
                self.pcm_progress = Some(self.progress);
            }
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
                let next = self.queue.pop_front().unwrap();
                let retired = std::mem::replace(&mut self.current, next);
                if !self.frames_done {
                    self.spare = Some(retired.rgba);
                }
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
                owner: AudioLease::Unclaimed,
                generation: 0,
                device: None,
                pcm_progress: None,
                recovery: Default::default(),
                frames_done: false,
                current: Frame {
                    index: 0,
                    rgba: Arc::new(vec![0; bytes]),
                },
                queue: VecDeque::with_capacity(PREFETCH),
                spare: None,
                ended: false,
                origin: None,
                audio: None,
                awaiting_audio: false,
            }),
            space: std::sync::Condvar::new(),
            supervisor: std::sync::Condvar::new(),
            stop: AtomicBool::new(false),
        }
    }

    fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        self.state.lock().unwrap().ended = true;
        self.supervisor.notify_one();
        self.space.notify_all();
    }

    fn stop_audio(&self) {
        if let Ok(mut state) = self.state.lock() {
            self.release_audio(&mut state, Instant::now());
        }
    }

    fn suspend_audio(&self) {
        if let Ok(mut state) = self.state.lock() {
            if matches!(state.owner, AudioLease::Active(_)) {
                let now = Instant::now();
                if state.lease_remaining(now).is_zero() {
                    self.release_audio(&mut state, now);
                } else {
                    state.owner = AudioLease::Suspended(now);
                    self.retire_device(&mut state, now);
                }
            }
        }
    }

    fn renew_audio(&self, state: &mut State) {
        let now = state.visible;
        match state.owner {
            AudioLease::Released => {}
            AudioLease::Active(_) | AudioLease::Suspended(_)
                if state.lease_remaining(now).is_zero() =>
            {
                self.release_audio(state, now);
            }
            AudioLease::Suspended(_) => {
                state.owner = AudioLease::Active(now);
                self.supervisor.notify_one();
                self.space.notify_all();
            }
            _ => state.owner = AudioLease::Active(now),
        }
    }

    fn release_audio(&self, state: &mut State, now: Instant) {
        if !matches!(
            state.owner,
            AudioLease::Active(_) | AudioLease::Suspended(_)
        ) {
            return;
        }
        // Detach is final even if another poll races ahead of child cleanup.
        // Preserve the device time (or the elapsed part of startup grace)
        // without starting an unacknowledged pre-roll.
        state.owner = AudioLease::Released;
        self.retire_device(state, now);
    }

    fn retire_device(&self, state: &mut State, now: Instant) {
        state.generation += 1;
        if (state.awaiting_audio || state.audio.is_some()) && state.origin.is_some() {
            let at = state.position(now);
            state.origin = Some((now, at));
        }
        state.audio = None;
        state.awaiting_audio = false;
        self.supervisor.notify_one();
        self.space.notify_all();
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn frames(&self, mut pipe: impl Read, bytes: usize) {
        let mut retired: Option<Arc<Vec<u8>>> = None;
        for index in 1..usize::MAX {
            if self.stopped() {
                break;
            }
            // A compositor or a mirror may still hold a sample. Never mutate
            // it or copy its old pixels just to overwrite the whole surface.
            let mut rgba = retired
                .take()
                .and_then(Arc::into_inner)
                .unwrap_or_else(|| vec![0; bytes]);
            if pipe.read_exact(&mut rgba).is_err() {
                break;
            }
            let mut state = self.state.lock().unwrap();
            while !self.stopped() && state.queue.len() == PREFETCH {
                // Keep the most recent due picture and all future pictures.
                // Reclaim superseded frames even when a render thread stalls.
                // Never start the clock until the first owner sampled a frame.
                if state.origin.is_some() {
                    let next = state.pts(state.queue[1].index);
                    let now = Instant::now();
                    let position = state.position(now);
                    if next <= position {
                        state.spare = state.queue.pop_front().map(|frame| frame.rgba);
                        break;
                    }
                    let wait = (next - position).min(Duration::from_millis(100));
                    state = self.space.wait_timeout(state, wait).unwrap().0;
                } else {
                    state = self.space.wait(state).unwrap();
                }
            }
            if self.stopped() {
                break;
            }
            state.progress = Instant::now();
            state.queue.push_back(Frame {
                index,
                rgba: Arc::new(rgba),
            });
            retired = state.spare.take();
        }
        let mut state = self.state.lock().unwrap();
        state.frames_done = true;
        // History needs the last picture, but no more writes can reuse a spare.
        state.spare = None;
        drop(state);
        self.supervisor.notify_one();
    }

    fn supervise(&self, mut audio: Option<Process>) {
        let mut state = self.state.lock().unwrap();
        loop {
            let now = Instant::now();
            let mut wait = state.idle_remaining(now);
            if self.stopped() || wait.is_zero() {
                break;
            }
            let generation = state.generation;
            if let Some(device) = state.device.as_mut().filter(|d| d.generation != generation) {
                // Keep the slot occupied until the old device is fully
                // reaped. Rapid tab switches must never open two sinks.
                let process = device.process.take();
                drop(state);
                drop(process);
                state = self.state.lock().unwrap();
                state.device = None;
                self.space.notify_all();
                continue;
            }
            if audio.is_some() {
                let mut lease = state.lease_remaining(now);
                // After first paint both the decoder and the output process
                // need a progress deadline independent of video or redraws.
                let last = match state.device.as_ref() {
                    Some(device) => Some(state.audio.map_or(device.started, |(at, _)| at)),
                    None => state.pcm_progress,
                };
                if let Some(last) = last {
                    lease = lease.min(IDLE.saturating_sub(now.saturating_duration_since(last)));
                }
                if lease.is_zero() {
                    self.release_audio(&mut state, now);
                    // Never kill or wait for a child under the render lock.
                    drop(state);
                    drop(audio.take());
                    state = self.state.lock().unwrap();
                    continue;
                }
                wait = wait.min(lease);
            }
            if state.frames_done
                && (audio.is_none() || (state.current.index == 0 && state.queue.is_empty()))
            {
                break;
            }
            state = self.supervisor.wait_timeout(state, wait).unwrap().0;
        }
        // Prevent the PCM worker from publishing a new device between the
        // watchdog decision and the decoder shutdown.
        self.stop.store(true, Ordering::Release);
        let device = state.device.take();
        drop(state);
        drop(device);
        self.space.notify_all();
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

static ACTIVE: AtomicUsize = AtomicUsize::new(0);
struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

fn feed_pipe(owner: &Player, mut input: StreamInput, mut sink: impl Write) {
    let mut buffer = [0; 32768];
    while !owner.stopped() {
        match input.read(&mut buffer) {
            Err(e) if e.kind() == io::ErrorKind::TimedOut => continue,
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if sink.write_all(&buffer[..n]).is_err() {
                    break;
                }
            }
        }
    }
}

fn run(player: &Arc<Player>, input: StreamInput, size: (u32, u32), audio: bool) -> io::Result<()> {
    let previous = ACTIVE.fetch_add(1, Ordering::Relaxed);
    let _slot = Slot;
    if previous >= 4 || player.stopped() {
        return Ok(());
    }
    player.state.lock().unwrap().progress = Instant::now();
    let mut video = video(size)?;
    let mut audio = if audio { audio::decoder().ok() } else { None };
    let video_in = video.0.stdin.take().unwrap();
    let audio_in = audio.as_mut().and_then(|child| child.0.stdin.take());
    let stdout = video.0.stdout.take().unwrap();
    let bytes = (size.0 * size.1 * 4) as usize;
    // Give sound its own cursor over the bounded encoded data. Neither
    // FFmpeg reader can throttle the other on a full OS pipe.
    let mut sound_writer = None;
    let mut pcm = None;
    if let (Some(sink), Some(pipe)) = (
        audio_in,
        audio.as_mut().and_then(|child| child.0.stdout.take()),
    ) {
        {
            let mut state = player.state.lock().unwrap();
            state.awaiting_audio = matches!(state.owner, AudioLease::Active(_))
                && !state.lease_remaining(Instant::now()).is_zero();
        }
        let owner = player.clone();
        pcm = Some(thread::Builder::new().spawn(move || owner.play_pcm(pipe))?);
        let owner = player.clone();
        let track = input.audio_reader();
        sound_writer = Some(thread::Builder::new().spawn(move || {
            let state = owner.state.lock().unwrap();
            let state = owner
                .space
                .wait_while(state, |s| {
                    !owner.stopped()
                        && !matches!(s.owner, AudioLease::Released)
                        && s.current.index == 0
                })
                .unwrap();
            if state.lease_remaining(Instant::now()).is_zero() || owner.stopped() {
                return;
            }
            drop(state);
            feed_pipe(&owner, track, sink);
        })?);
    }
    let owner = player.clone();
    let frames = thread::Builder::new().spawn(move || owner.frames(stdout, bytes))?;
    let owner = player.clone();
    let writer = thread::Builder::new().spawn(move || feed_pipe(&owner, input, video_in))?;
    player.supervise(audio);
    player.cancel();
    drop(video);
    let _ = writer.join();
    let _ = frames.join();
    for worker in [sound_writer, pcm].into_iter().flatten() {
        let _ = worker.join();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_reuses_only_exclusive_surfaces_and_discards_short_reads() {
        for shared in [false, true] {
            let player = Player::new(4, 24);
            let surface = Arc::new(vec![7; 4]);
            let pixels = surface.as_ptr();
            let snapshot = shared.then(|| surface.clone());
            player.state.lock().unwrap().spare = Some(surface);
            player.frames(&[1, 1, 1, 1, 2, 2, 2, 2, 3][..], 4);
            let state = player.state.lock().unwrap();
            assert_eq!(state.queue.len(), 2);
            let second = &state.queue[1].rgba;
            assert_eq!(second.as_slice(), &[2; 4]);
            assert_eq!(second.as_ptr() == pixels, !shared);
            if let Some(snapshot) = snapshot {
                assert_eq!(snapshot.as_slice(), &[7; 4]);
            }
        }
    }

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
    fn preview_keeps_audio_gated_until_the_first_picture_is_acknowledged() {
        let player = Player::new(4, 24);
        let mut state = player.state.lock().unwrap();
        assert_eq!(state.preview().index, 0);
        state.awaiting_audio = true;
        state.queue.push_back(Frame {
            index: 1,
            rgba: Arc::new(vec![7; 4]),
        });
        let first = state.preview();
        assert_eq!(first.index, 1);
        assert!(Arc::ptr_eq(&first.rgba, &state.preview().rgba));
        assert_eq!(state.current.index, 0);
        assert!(state.origin.is_none());
        assert_eq!(state.queue.len(), 1);
        let now = Instant::now();
        assert!(Arc::ptr_eq(&first.rgba, &state.present(now).rgba));
        assert_eq!(state.current.index, 1);
        assert_eq!(state.origin, Some((now, Duration::ZERO)));
        assert!(state.queue.is_empty());
    }

    #[test]
    fn cold_window_can_acknowledge_preroll_after_decoder_idle_deadline() {
        let player = Player::new(4, 24);
        let mut s = player.state.lock().unwrap();
        let now = Instant::now();
        let start = now - Duration::from_secs(30);
        s.visible = start;
        s.progress = start;
        s.owner = AudioLease::Active(start);
        assert!(s.idle_remaining(now).is_zero()); // A decoder that never produced a frame.
        s.queue.push_back(Frame {
            index: 1,
            rgba: Arc::new(vec![1; 4]),
        });
        assert!(!s.idle_remaining(now).is_zero());
        assert!(!s.lease_remaining(now).is_zero());
        assert!(s.idle_remaining(start + FIRST_PAINT).is_zero());
        s.visible = now;
        s.owner = AudioLease::Active(now);
        assert_eq!(s.present(now).index, 1);
        assert!(!s.idle_remaining(now).is_zero());
        assert!(s.idle_remaining(now + IDLE).is_zero());
        assert!(s.lease_remaining(now + LEASE).is_zero());
    }

    #[test]
    fn cold_start_and_stalls_do_not_revoke_an_active_lease() {
        let player = Player::new(4, 24);
        let mut s = player.state.lock().unwrap();
        let start = Instant::now();
        s.owner = AudioLease::Active(start);
        assert!(!s.lease_remaining(start + Duration::from_secs(7)).is_zero());
        s.current.index = 1;
        assert!(!s.lease_remaining(start + Duration::from_secs(3)).is_zero());
        assert!(s.lease_remaining(start + LEASE).is_zero());
        s.owner = AudioLease::Released;
        assert!(s.lease_remaining(start).is_zero());
        s.awaiting_audio = true;
        assert_eq!(s.position(start), Duration::ZERO);
        assert_eq!(
            s.position(start + Duration::from_millis(900)),
            Duration::ZERO
        );
        assert_eq!(s.position(start + AUDIO_START + POLL), POLL);
    }

    #[test]
    fn decoder_can_catch_up_before_the_compositor_resumes() {
        let player = Player::new(4, 24);
        player.state.lock().unwrap().origin = Some((Instant::now(), Duration::from_secs(4)));
        player.frames(&[0; 4 * 72][..], 4);
        let mut state = player.state.lock().unwrap();
        assert_eq!(state.queue.len(), PREFETCH);
        assert_eq!(state.present(Instant::now()).index, 72);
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

#[cfg(test)]
#[path = "stream_clock_tests.rs"]
mod clock_tests;

#[cfg(test)]
#[path = "stream_lifecycle_tests.rs"]
mod lifecycle_tests;
