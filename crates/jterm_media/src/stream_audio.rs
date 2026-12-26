//! Keep the Matroska reader continuous, only attach an output device while
//! visible. A new device starts with PCM from the current media time, never a
//! mid-container seek or replay of the hidden part of a stream.
use super::{audio_timestamp, tool, AudioLease, Player, Process};
use std::{
    io::{self, Read, Write},
    process::{ChildStdin, Command, Stdio},
    sync::Arc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

// JTS carries continuous stereo Opus on the video's presentation timeline.
const RATE: usize = 48000;
const FRAME_BYTES: usize = 4;
const BLOCK: usize = RATE * FRAME_BYTES / 50; // 20 ms

// Cap the source lead at sixteen blocks. Even at maximum overlap this
// allows 240 ms of PCM for device buffering and scheduling delays.
const LEAD: Duration = Duration::from_millis(320);

pub(super) fn decoder() -> io::Result<Process> {
    let mut cmd = tool("ffmpeg")?;
    cmd.stdout(Stdio::piped()).args([
        "-nostdin",
        "-loglevel",
        "error",
        "-codec_whitelist",
        "libopus,opus",
        "-i",
        "pipe:0",
        "-map",
        "0:a:0",
        "-vn",
        "-sn",
        "-dn",
        "-filter_threads",
        "1",
        "-ar",
        "48000",
        "-ac",
        "2",
        "-f",
        "s16le",
        "pipe:1",
    ]);
    Ok(Process(cmd.spawn()?))
}

fn sound() -> io::Result<Process> {
    let path = crate::ffmpeg::program("ffplay").ok_or(io::ErrorKind::NotFound)?;
    let mut cmd = Command::new(path);
    // Allow PulseAudio to buffer through more than two 2048-frame SDL
    // callbacks. This hint affects only the child, never selects a driver
    // and leaves an existing latency request intact.
    #[cfg(target_os = "linux")]
    if std::env::var_os("PULSE_LATENCY_MSEC").is_none() {
        cmd.env("PULSE_LATENCY_MSEC", "140");
    }
    cmd.env_remove("FFREPORT")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .args([
            "-hide_banner",
            "-max_alloc",
            "67108864",
            "-threads",
            "1",
            "-protocol_whitelist",
            "pipe",
            "-probesize",
            "32",
            "-analyzeduration",
            "1",
            "-f",
            "s16le",
            "-ar",
            "48000",
            "-ch_layout",
            "stereo",
            "-loglevel",
            "info",
            "-stats",
            "-nodisp",
            "-autoexit",
            "-vn",
            "-sn",
            "-codec_whitelist",
            "pcm_s16le",
            "-i",
            "pipe:0",
        ]);
    Ok(Process(cmd.spawn()?))
}

// The supervisor owns the kill handle, so even a blocked write or a stalled
// decoder cannot prevent prompt device reclamation on hide, detach or timeout.
pub(super) struct Device {
    pub(super) generation: u64,
    pub(super) started: Instant,
    pub(super) process: Option<Process>,
}

struct Writer {
    generation: u64,
    sink: ChildStdin,
    clock: JoinHandle<()>,
}

impl Writer {
    fn close(self) {
        drop(self.sink);
        let _ = self.clock.join();
    }
}

impl Player {
    fn start_device(
        self: &Arc<Self>,
        generation: u64,
        offset: Duration,
    ) -> io::Result<Option<Writer>> {
        let mut process = sound()?;
        let sink = process.0.stdin.take().unwrap();
        let pipe = process.0.stderr.take().unwrap();
        let started = Instant::now();
        {
            let mut state = self.state.lock().unwrap();
            // Spawning can take longer than the user takes to change tabs.
            // Never write to an output belonging to an outdated request.
            if self.stopped()
                || state.generation != generation
                || !matches!(state.owner, AudioLease::Active(_))
                || state.lease_remaining(started).is_zero()
            {
                return Ok(None);
            }
            debug_assert!(state.device.is_none());
            state.recovery = Default::default();
            state.device = Some(Device {
                generation,
                started,
                process: Some(process),
            });
        }
        self.supervisor.notify_one();
        let owner = self.clone();
        let clock = thread::Builder::new()
            .name("jterm-device".into())
            .spawn(move || owner.audio_clock(pipe, generation, (started, offset)))?;
        Ok(Some(Writer {
            generation,
            sink,
            clock,
        }))
    }

    pub(super) fn play_pcm(self: &Arc<Self>, pipe: impl Read) {
        let mut output = None;
        let result = self.pump_pcm(pipe, &mut output);
        // Let a final live device drain normally. Its clock signals EOF. An
        // empty or failed decoder has no such signal to release startup.
        if result.is_err() || output.is_none() {
            self.stop_audio();
        }
        if let Some(out) = output {
            out.close();
        }
        // A suspension during the final block invalidates that clock's EOF.
        self.stop_audio();
    }

    fn pump_pcm(
        self: &Arc<Self>,
        mut pipe: impl Read,
        output: &mut Option<Writer>,
    ) -> io::Result<()> {
        let mut pcm = [0; BLOCK];
        let mut pts = Duration::ZERO;
        loop {
            let mut n = 0;
            while n < pcm.len() {
                match pipe.read(&mut pcm[n..]) {
                    Ok(0) => break,
                    Ok(size) => n += size,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                }
            }
            if n == 0 {
                return Ok(());
            }
            if n % FRAME_BYTES != 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let end = pts + Duration::from_secs_f64(n as f64 / (FRAME_BYTES * RATE) as f64);
            loop {
                let state = self.state.lock().unwrap();
                // The bounded decoder pipe can fill during pre-roll. Do
                // not start a clock, progress deadline or device before
                // the owner acknowledges the first real picture.
                let mut state = self
                    .space
                    .wait_while(state, |s| {
                        s.current.index == 0
                            && !self.stopped()
                            && !matches!(s.owner, AudioLease::Released)
                    })
                    .unwrap();
                let now = Instant::now();
                if self.stopped() || state.lease_remaining(now).is_zero() {
                    return Ok(());
                }
                let generation = state.generation;
                state.pcm_progress = Some(now);
                if output.as_ref().is_some_and(|w| w.generation != generation) {
                    drop(state);
                    output.take().unwrap().close();
                    continue;
                }
                let position = state.position(now);
                let hidden = matches!(state.owner, AudioLease::Suspended(_));
                let restarting = generation != 0 && output.is_none();
                // Do not drain prebuffered future sound while hidden, or
                // play stale sound after the owner returns. Rendering and
                // mirrors never need to wait for these deadlines.
                if (hidden || restarting) && end <= position {
                    break;
                }
                let due = if hidden {
                    end
                } else if restarting {
                    pts
                } else {
                    end.saturating_sub(LEAD)
                };
                if due > position {
                    drop(self.space.wait_timeout(state, due - position).unwrap());
                    continue;
                }
                let Some(writer) = output.as_mut() else {
                    if state.device.is_some() {
                        // The previous clock can finish before the supervisor
                        // has removed the stale device.
                        drop(self.space.wait(state).unwrap());
                        continue;
                    }
                    drop(state);
                    *output = self.start_device(generation, pts)?;
                    continue;
                };
                let audio = state.audio;
                let len = state.recovery.process(now, audio, &mut pcm[..n]);
                drop(state);
                if let Err(e) = writer.sink.write_all(&pcm[..len]) {
                    if self.state.lock().unwrap().generation == generation {
                        return Err(e);
                    }
                    // The old pipe was closed on purpose. It may already
                    // have consumed part of the block, never submit it twice.
                }
                break;
            }
            pts = end;
        }
    }

    pub(super) fn audio_clock(
        &self,
        pipe: impl Read,
        generation: u64,
        origin: (Instant, Duration),
    ) {
        // Bound each line and ignore non-finite ffplay playback timestamps.
        let mut line = Vec::with_capacity(256);
        for byte in io::BufReader::new(pipe).bytes().map_while(Result::ok) {
            match byte {
                b'\r' | b'\n' => {
                    if let Some(pts) = audio_timestamp(&line) {
                        let mut state = self.state.lock().unwrap();
                        let now = Instant::now();
                        if self.stopped()
                            || state.generation != generation
                            || state.lease_remaining(now).is_zero()
                        {
                            break;
                        }
                        let last = state.audio;
                        if let Some(pts) = state.recovery.observe(now, origin, last, pts) {
                            state.audio = Some((now, pts));
                            self.space.notify_all();
                        }
                    }
                    line.clear();
                }
                _ if line.len() < 256 => line.push(byte),
                _ => {}
            }
        }
        let mut state = self.state.lock().unwrap();
        if state.generation == generation {
            self.release_audio(&mut state, Instant::now());
        }
    }
}
