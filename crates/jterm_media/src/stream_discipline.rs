//! Map the device clock back to media time. A slow device can accumulate
//! seconds of delay even though the decoder and renderer keep up.
use std::collections::VecDeque;
use std::time::{Duration, Instant};

type Head = (Instant, Duration);

const RATE: u64 = 48_000;
const STRIDE: usize = 4; // signed 16-bit stereo, little endian
const BLOCK: usize = RATE as usize / 50;

fn duration(frames: u64) -> Duration {
    Duration::from_secs(frames / RATE) + Duration::from_nanos(frames % RATE * 1_000_000_000 / RATE)
}

// The mapping follows the *played* samples, never the end of the write queue.
#[derive(Default)]
pub(super) struct Recovery {
    first: Option<Head>,
    late_since: Option<Instant>,
    correcting: bool,
    sent: u64,
    saved: u64,
    played_savings: Duration,
    changes: VecDeque<(u64, u64)>,
}

impl Recovery {
    pub(super) fn counts(&self) -> (u64, u64) {
        (self.sent + self.saved, self.sent)
    }

    pub(super) fn observe(
        &mut self,
        now: Instant,
        origin: Head,
        last: Option<Head>,
        pts: Duration,
    ) -> Option<Duration> {
        let source = self.source_time(pts);
        let position = origin.1.checked_add(source)?;
        let maximum = origin
            .1
            .saturating_add(now.saturating_duration_since(origin.0))
            .saturating_add(Duration::from_secs(1));
        if position > maximum || last.is_some_and(|(_, previous)| position <= previous) {
            return None;
        }
        self.played_savings = source - pts;
        Some(position)
    }

    fn source_time(&self, pts: Duration) -> Duration {
        let frame = pts.as_nanos() * u128::from(RATE) / 1_000_000_000;
        let Some((_, saved)) = self
            .changes
            .iter()
            .rev()
            .find(|(at, _)| u128::from(*at) <= frame)
        else {
            return pts;
        };
        pts.saturating_add(duration(*saved))
    }

    fn slow(&mut self, now: Instant, audio: Option<Head>) -> bool {
        let Some((at, pts)) = audio
            .filter(|(at, _)| now.saturating_duration_since(*at) <= Duration::from_millis(500))
        else {
            self.late_since = None;
            self.correcting = false;
            return false;
        };
        let (start, base) = *self.first.get_or_insert((at, pts));
        // The playback head has not reached splices queued ahead of it.
        // Count those once when deciding whether more correction is needed.
        let pending = duration(self.saved).saturating_sub(self.played_savings);
        let lag = at
            .saturating_duration_since(start)
            .saturating_sub(pts.saturating_sub(base))
            .saturating_sub(pending);
        // Several writes may share one delayed stats line. Require a
        // second late reading before changing the waveform.
        if lag <= Duration::from_millis(if self.correcting { 80 } else { 160 }) {
            self.late_since = None;
            self.correcting = false;
        } else if !self.correcting {
            self.correcting = at > *self.late_since.get_or_insert(at);
        }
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
        let observe = |pts| Recovery::default().observe(later, origin, last, pts);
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
    fn ignores_single_late_reports_and_credits_queued_corrections() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        let origin = (t, ms(0));
        let mut rec = Recovery::default();
        let mut pcm = [0; BLOCK * STRIDE];
        let mut deliver = |wall, raw, blocks| {
            let at = t + ms(wall);
            let pts = rec.observe(at, origin, None, ms(raw)).unwrap();
            let before = rec.saved;
            for _ in 0..blocks {
                rec.process(at, Some((at, pts)), &mut pcm);
            }
            duration(rec.saved - before)
        };
        assert_eq!(deliver(0, 0, 16), ms(0));
        // One late report, used for several writes, followed by a catch-up.
        assert_eq!(deliver(200, 20, 2), ms(0));
        assert_eq!(deliver(240, 230, 4), ms(0));
        // A sustained stall starts correction. Two blocks of silence
        // shed 8 ms after 460 ms. At 430 ms those queued savings bring
        // the projected 87 ms delay below the 80 ms stop threshold.
        assert_eq!(deliver(460, 270, 1), ms(0));
        assert_eq!(deliver(480, 290, 2), ms(8));
        assert_eq!(deliver(517, 430, 1), ms(0));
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
            let at = t + wall;
            let pts = rec.observe(at, (t, Duration::ZERO), None, device).unwrap();
            peak = peak.max(wall.saturating_sub(pts));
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
