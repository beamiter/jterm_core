//! Map the device clock back to media time. A slow device can accumulate
//! seconds of delay even though the decoder and renderer keep up.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

type Head = (Instant, Duration);

pub(super) fn observed(
    now: Instant,
    origin: Head,
    last: Option<Head>,
    offset: Duration,
    pts: Duration,
) -> Option<Duration> {
    let pts = offset.checked_add(pts)?;
    let maximum = origin
        .1
        .saturating_add(now.saturating_duration_since(origin.0))
        .saturating_add(Duration::from_secs(1));
    (pts <= maximum && last.is_none_or(|(_, previous)| pts > previous)).then_some(pts)
}

const RATE: u64 = 48_000;
const STRIDE: usize = 4; // signed 16-bit stereo, little endian
const BLOCK: usize = RATE as usize / 50;

// The mapping follows the *played* samples, never the end of the write queue.
#[derive(Default)]
pub(super) struct Recovery {
    first: Option<Head>,
    correcting: bool,
    sent: u64,
    saved: u64,
    changes: VecDeque<(u64, u64)>,
}

impl Recovery {
    pub(super) fn counts(&self) -> (u64, u64) {
        (self.sent + self.saved, self.sent)
    }

    pub(super) fn source_time(&self, pts: Duration) -> Duration {
        let frame = pts.as_nanos() * u128::from(RATE) / 1_000_000_000;
        let Some((_, saved)) = self
            .changes
            .iter()
            .rev()
            .find(|(at, _)| u128::from(*at) <= frame)
        else {
            return pts;
        };
        pts.saturating_add(Duration::from_secs(*saved / RATE))
            .saturating_add(Duration::from_nanos(*saved % RATE * 1_000_000_000 / RATE))
    }

    fn slow(&mut self, now: Instant, audio: Option<Head>) -> bool {
        let Some((at, pts)) = audio else { return false };
        if now.saturating_duration_since(at) > Duration::from_millis(500) {
            return false;
        }
        let (start, base) = *self.first.get_or_insert((at, pts));
        let lag = at
            .saturating_duration_since(start)
            .saturating_sub(pts.saturating_sub(base));
        // Hysteresis accommodates SDL buffering and coarse ffplay timestamps.
        self.correcting = lag > Duration::from_millis(if self.correcting { 80 } else { 160 });
        self.correcting
    }

    pub(super) fn process(&mut self, now: Instant, audio: Option<Head>, pcm: &mut [u8]) -> usize {
        let frames = pcm.len() / STRIDE;
        let removed = if frames == BLOCK && self.slow(now, audio) {
            overlap(pcm)
        } else {
            0
        };
        let output = frames - removed;
        if removed != 0 {
            self.saved += removed as u64;
            // More than one second of history for a sub-second output queue.
            if self.changes.len() == 64 {
                self.changes.pop_front();
            }
            self.changes
                .push_back((self.sent + (output / 2) as u64, self.saved));
        }
        self.sent += output as u64;
        output * STRIDE
    }
}

fn sample(pcm: &[u8], byte: usize) -> i64 {
    i16::from_le_bytes([pcm[byte], pcm[byte + 1]]).into()
}

// Short waveform-similarity overlap-add. Choose a common stereo lag of
// 2.5–5 ms, then crossfade for 5 ms. No resampling or hard cut at the seam.
fn overlap(pcm: &mut [u8]) -> usize {
    const START: usize = 264;
    const FADE: usize = 240;
    let mut best = (i64::MAX, usize::MAX, 0);
    for lag in 120_usize..=240 {
        let mut error = 0;
        for frame in (START..START + FADE).step_by(8) {
            for byte in [frame * STRIDE, frame * STRIDE + 2] {
                let delta = sample(pcm, byte) - sample(pcm, byte + lag * STRIDE);
                error += delta * delta;
            }
            if error > best.0 {
                break;
            }
        }
        best = best.min((error, lag.abs_diff(192), lag));
    }
    let lag = best.2;
    for i in 0..FADE {
        for channel in [0, 2] {
            let byte = (START + i) * STRIDE + channel;
            let a = sample(pcm, byte);
            let b = sample(pcm, byte + lag * STRIDE);
            let value = a + (b - a) * i as i64 / (FADE - 1) as i64;
            pcm[byte..byte + 2].copy_from_slice(&(value as i16).to_le_bytes());
        }
    }
    pcm.copy_within((START + FADE + lag) * STRIDE.., (START + FADE) * STRIDE);
    lag
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observations_are_monotone_bounded_and_offset_once() {
        let t = Instant::now();
        let offset = Duration::from_secs(90);
        let origin = (t, offset);
        let later = t + Duration::from_secs(1);
        let last = Some((t, offset + Duration::from_millis(10)));
        let observe = |pts| observed(later, origin, last, offset, pts);
        assert_eq!(
            observe(Duration::from_secs(1)),
            Some(Duration::from_secs(91))
        );
        assert_eq!(observe(Duration::ZERO), None);
        assert_eq!(observe(Duration::from_millis(10)), None);
        assert_eq!(observe(Duration::from_secs(3)), None);
        assert_eq!(observe(Duration::MAX), None);
    }

    #[test]
    fn preserves_normal_jitter_startup_stale_heads_and_tail() {
        let start = Instant::now();
        let mut rec = Recovery::default();
        let original = [123; BLOCK * STRIDE];
        let mut data = original;
        let t = start + Duration::from_secs(2);
        let pts = Duration::from_secs(30);
        let now = t + Duration::from_secs(1);
        for (at, audio) in [
            (start, None),
            (t, Some((t, pts))),
            (now, Some((now, pts + Duration::from_millis(860)))),
            (now + Duration::from_secs(2), Some((now, pts))),
        ] {
            assert_eq!(rec.process(at, audio, &mut data), data.len());
            assert_eq!(data, original);
        }
        let tail = &mut data[..100];
        assert_eq!(rec.process(now, Some((now, pts)), tail), 100);
        assert_eq!(rec.counts(), (3865, 3865));
        assert_eq!(rec.source_time(pts), pts);
    }

    #[test]
    fn slow_device_catches_up_and_changes_only_reach_the_played_head() {
        let mut rec = Recovery::default();
        let t = Instant::now();
        let mut pcm = [0; BLOCK * STRIDE];
        let mut wall = Duration::ZERO;
        let mut peak = Duration::ZERO;
        // Exercise hundreds of splices and several complete history wraps.
        for i in 0..2400 {
            let device = Duration::from_secs_f64(rec.sent as f64 / RATE as f64);
            let pts = rec.source_time(device);
            peak = peak.max(wall.saturating_sub(pts));
            let at = t + wall;
            let n = rec.process(at, Some((at, pts)), &mut pcm);
            assert_eq!(rec.source_time(device), pts);
            let speed = if i < 2200 { 1.1 } else { 1.0 };
            wall += Duration::from_secs_f64(speed * (n / STRIDE) as f64 / RATE as f64);
        }
        let (source, sent) = rec.counts();
        assert_eq!(source, RATE * 48);
        assert!(sent < RATE * 45);
        assert!(peak < Duration::from_millis(170));
        assert!(!rec.correcting);
        assert!(rec.changes.len() <= 64);
    }

    #[test]
    fn stereo_overlap_preserves_periodicity_and_channel_alignment() {
        let mut pcm = [0; BLOCK * STRIDE];
        // Full-scale signed PCM with distinct left and right phases.
        for (i, frame) in pcm.as_chunks_mut::<STRIDE>().0.iter_mut().enumerate() {
            let value = |at: usize| if (at % 101) < 50 { i16::MIN } else { i16::MAX };
            frame[..2].copy_from_slice(&value(i).to_le_bytes());
            frame[2..].copy_from_slice(&value(i + 30).to_le_bytes());
        }
        let original = pcm;
        let removed = overlap(&mut pcm);
        assert_eq!(removed, 202);
        let end = (BLOCK - removed) * STRIDE;
        assert_eq!(pcm[..end], original[..end]);
    }
}
