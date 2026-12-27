use crate::InlineRaster;
use std::{
    io::{self, Read, Write},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

pub(super) const RATE: usize = 48_000;
pub(super) const FRAME_BYTES: usize = 4;

// Both FFmpeg paths produce stereo s16le. Pipe reads can split either
// sample, but a short final block must still contain whole stereo frames.
pub(super) fn read_pcm_block(pipe: &mut impl Read, pcm: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < pcm.len() {
        match pipe.read(&mut pcm[n..]) {
            Ok(0) => break,
            Ok(size) => n += size,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    if !n.is_multiple_of(FRAME_BYTES) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(n)
}

static PLAYERS: AtomicUsize = AtomicUsize::new(0);

struct Slot;

impl Drop for Slot {
    fn drop(&mut self) {
        PLAYERS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A single playback. Dropping the last owner cancels output and the
/// background worker reaps the player. Never wait on the drawing thread.
#[derive(Debug)]
pub struct AudioPlayback {
    _stop: mpsc::Sender<()>,
    worker: thread::JoinHandle<bool>,
}

impl AudioPlayback {
    pub fn is_finished(&self) -> bool {
        self.worker.is_finished()
    }

    /// Wait for playback and report the player's exit status.
    pub fn wait(self) -> bool {
        self.worker.join().unwrap_or(false)
    }
}

/// Send stereo PCM to the system audio device once, only when the host
/// explicitly sets JTERM_MEDIA_AUDIO=1. At most four players may run.
pub fn play_audio(raster: &Arc<InlineRaster>) -> Option<AudioPlayback> {
    if std::env::var_os("JTERM_MEDIA_AUDIO").as_deref()? != "1" {
        return None;
    }
    let samples = raster.audio()?.len();
    let ffplay = crate::ffmpeg::program("ffplay")?;
    let previous = PLAYERS.fetch_add(1, Ordering::Relaxed);
    let slot = Slot;
    if previous >= 4 {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let raster = Arc::clone(raster);
    let worker = thread::Builder::new()
        .name("jterm-audio".into())
        .spawn(move || {
            let _slot = slot;
            let Ok(mut player) = Command::new(ffplay)
                .args([
                    "-nodisp",
                    "-autoexit",
                    "-loglevel",
                    "error",
                    "-f",
                    "s16le",
                    "-ar",
                    "48000",
                    "-ch_layout",
                    "stereo",
                    "-i",
                    "pipe:0",
                ])
                .env_remove("FFREPORT")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            else {
                return false;
            };
            let mut input = player.stdin.take().unwrap();
            let writer = thread::Builder::new().spawn(move || {
                for chunk in raster.audio().unwrap().chunks(4096) {
                    let mut bytes = [0; 8192];
                    for (pair, sample) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(chunk) {
                        pair.copy_from_slice(&sample.to_le_bytes());
                    }
                    input.write_all(&bytes[..chunk.len() * 2])?;
                }
                std::io::Result::Ok(())
            });
            let deadline = Instant::now() + Duration::from_secs(5 + samples as u64 / 96_000);
            let success = loop {
                match player.try_wait() {
                    Ok(Some(status)) => break status.success(),
                    Ok(None) if writer.is_ok() && Instant::now() < deadline => {
                        if matches!(
                            rx.recv_timeout(Duration::from_millis(20)),
                            Err(mpsc::RecvTimeoutError::Timeout)
                        ) {
                            continue;
                        }
                    }
                    _ => {}
                }
                let _ = player.kill();
                let _ = player.wait();
                break false;
            };
            writer.is_ok_and(|w| matches!(w.join(), Ok(Ok(())))) && success
        })
        .ok()?;
    Some(AudioPlayback { _stop: tx, worker })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_blocks_retry_interruptions_and_propagate_real_pipe_errors() {
        struct Fragments<'a> {
            bytes: &'a [u8],
            interrupted: bool,
        }

        impl Read for Fragments<'_> {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                self.interrupted = !self.interrupted;
                if self.interrupted {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                if self.bytes.is_empty() {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                self.bytes.read(&mut out[..1])
            }
        }

        let mut pipe = Fragments {
            bytes: b"abcdEF",
            interrupted: false,
        };
        let mut block = [0; FRAME_BYTES];
        assert_eq!(read_pcm_block(&mut pipe, &mut block).unwrap(), FRAME_BYTES);
        assert_eq!(&block, b"abcd");
        assert_eq!(
            read_pcm_block(&mut pipe, &mut block).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
    }
}
