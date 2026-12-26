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
    experimental: bool,
    severe: bool,
    credit: usize,
    cuts: VecDeque<usize>,
    sent: u64,
    saved: u64,
    played_savings: Duration,
    changes: VecDeque<(u64, u64)>,
}

impl Recovery {
    pub(super) fn for_device(setting: Option<&std::ffi::OsStr>) -> Self {
        Self {
            experimental: setting == Some("1".as_ref()),
            ..Self::default()
        }
    }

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
        self.severe = false;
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
        self.severe = self.experimental && self.correcting && lag > Duration::from_millis(350);
        self.correcting
    }

    // A 20 ms block earns up to 240 frames (5 ms) of shortening. An
    // unusually short match can leave credit for a longer match in a
    // later block. Never spend future credit or carry it across a stall.
    // The last 7 and 49 complete blocks constrain the *next* block. Even
    // after severe mode ends, don't overdraw either trailing window.
    fn allowance(&self) -> usize {
        let room = |n: usize| n * 240 - self.cuts.iter().rev().take(n - 1).sum::<usize>();
        (240 + self.credit).min(327).min(room(8)).min(room(50))
    }

    fn charge(&mut self, cut: usize) {
        self.credit = if self.severe {
            (self.credit + 240 - cut).min(112)
        } else {
            0
        };
        if self.cuts.len() == 49 {
            self.cuts.pop_front();
        }
        self.cuts.push_back(cut);
    }

    pub(super) fn process(&mut self, now: Instant, audio: Option<Head>, pcm: &mut [u8]) -> usize {
        let frames = pcm.len() / STRIDE;
        let removed = if frames == BLOCK && self.slow(now, audio) {
            if self.experimental {
                let limit = self.allowance();
                if self.severe {
                    aligned_overlap(pcm, limit)
                } else {
                    let lag = normal_lag(pcm);
                    if lag <= limit {
                        blend(pcm, lag)
                    } else {
                        0
                    }
                }
            } else {
                overlap(pcm)
            }
        } else {
            0
        };
        if self.experimental && frames == BLOCK {
            self.charge(removed);
        }
        let output = frames - removed;
        if removed != 0 {
            self.saved += removed as u64;
            // A 50-block window retains at least 750 ms of output.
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
    let lag = normal_lag(pcm);
    blend(pcm, lag)
}

const START: usize = 264;
const FADE: usize = 240;

fn normal_lag(pcm: &[u8]) -> usize {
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
    best.2
}

// When the lag exceeds 240, centre the join and lengthen the overlap
// to cover both matching intervals without an unchecked gap.
fn region(lag: usize) -> (usize, usize) {
    if lag <= FADE {
        (START, FADE)
    } else {
        (BLOCK / 2 - lag, lag)
    }
}

// All samples on both channels must agree, including between
// the sparse matcher's sample points. Limit normalized RMS and peak
// differences separately. A silent channel must match exactly.
fn phase_match(pcm: &[u8], lag: usize) -> bool {
    let (start, fade) = region(lag);
    for ch in [0, 2] {
        let (mut energy, mut error, mut peak, mut worst) = (0i64, 0i64, 0i64, 0i64);
        for i in start..start + fade {
            let at = i * STRIDE + ch;
            let a = sample(pcm, at);
            let diff = (a - sample(pcm, at + lag * STRIDE)).abs();
            if diff * 24 > 32768 {
                return false;
            }
            peak = peak.max(a.abs());
            worst = worst.max(diff);
            energy += a * a;
            error += diff * diff;
        }
        if 900 * error > energy || 24 * worst > peak {
            return false;
        }
    }
    true
}

fn aligned_overlap(pcm: &mut [u8], limit: usize) -> usize {
    for lag in (120..=limit).rev() {
        if phase_match(pcm, lag) {
            return blend(pcm, lag);
        }
    }
    // Prefer a late intact block to an unverified splice during severe lag.
    0
}

fn blend(pcm: &mut [u8], lag: usize) -> usize {
    let (start, fade) = region(lag);
    for i in 0..fade {
        for channel in [0, 2] {
            let byte = (start + i) * STRIDE + channel;
            let a = sample(pcm, byte);
            let b = sample(pcm, byte + lag * STRIDE);
            let value = a + (b - a) * i as i64 / (fade - 1) as i64;
            pcm[byte..byte + 2].copy_from_slice(&(value as i16).to_le_bytes());
        }
    }
    pcm.copy_within((start + fade + lag) * STRIDE.., (start + fade) * STRIDE);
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

#[cfg(test)]
mod severe_tests {
    use super::*;

    #[test]
    fn only_explicit_opt_in_changes_the_default_matcher() {
        for setting in [None, Some("0"), Some("true"), Some("01")] {
            let mut rec = Recovery::for_device(setting.map(AsRef::as_ref));
            let t = Instant::now();
            let mut pcm = [0; BLOCK * STRIDE];
            for (wall, pts, cut) in [(0, 0, 0), (400, 20, 0), (420, 40, 192)] {
                let now = t + Duration::from_millis(wall);
                let head = (now, Duration::from_millis(pts));
                assert_eq!(
                    rec.process(now, Some(head), &mut pcm),
                    (BLOCK - cut) * STRIDE
                );
            }
            assert!(!rec.severe);
            assert_eq!(rec.cuts.capacity(), 0);
        }
    }

    #[test]
    fn periodic_audio_tracks_a_slow_device_with_bounded_splices() {
        // A period of 128 makes the ordinary matcher remove exactly 128
        // frames, short of the 192 needed per block at 80% device speed.
        let t = Instant::now();
        let mut rec = Recovery::for_device(Some("1".as_ref()));
        let mut cuts = Vec::new();
        let mut played = 0;
        let mut last = None;
        for i in 0..1200 {
            let head = duration(played);
            let wall = Duration::from_secs_f64(played as f64 / 38_400.0);
            let now = t + wall;
            let pts = rec.observe(now, (t, Duration::ZERO), last, head).unwrap();
            last = Some((now, pts));
            assert!(pts.abs_diff(Duration::from_millis(i * 20)) <= Duration::from_nanos(2));
            assert!(wall.abs_diff(pts) < Duration::from_millis(500));
            let mut pcm = [0; BLOCK * STRIDE];
            for (j, frame) in pcm.as_chunks_mut::<STRIDE>().0.iter_mut().enumerate() {
                let v = ((i as usize * BLOCK + j) % 128) as i16 * 128 - 8192;
                frame[..2].copy_from_slice(&v.to_le_bytes());
                frame[2..].copy_from_slice(&(-v).to_le_bytes());
            }
            let original = pcm;
            let n = rec.process(now, last, &mut pcm);
            assert_eq!(pcm[..n], original[..n]);
            played += (n / STRIDE) as u64;
            cuts.push(BLOCK - n / STRIDE);
        }
        assert!(cuts.contains(&256));
        for size in [8, 50] {
            assert!(cuts
                .windows(size)
                .all(|w| w.iter().sum::<usize>() <= 240 * size));
        }
        assert_eq!(rec.counts(), (1200 * BLOCK as u64, played));
    }

    #[test]
    fn no_borrowing_and_no_surviving_credit() {
        let mut rec = Recovery {
            severe: true,
            ..Recovery::for_device(Some("1".as_ref()))
        };
        assert_eq!(rec.allowance(), 240);
        rec.charge(128);
        assert_eq!(rec.allowance(), 327);
        rec.charge(327);
        assert_eq!(rec.allowance(), 265);
        rec.severe = false;
        rec.charge(0);
        assert_eq!(rec.credit, 0);
    }

    #[test]
    fn every_candidate_covers_the_complete_join() {
        for lag in 120..=327 {
            let (start, fade) = region(lag);
            assert!(fade >= lag);
            assert!(start + fade + lag <= BLOCK);
        }
    }

    #[test]
    fn reject_unobserved_impulse_on_one_channel() {
        let mut pcm = [0u8; BLOCK * STRIDE];
        assert!(phase_match(&pcm, 327));
        pcm[(START + 327 + 1) * STRIDE + 3] = 10;
        assert!(!phase_match(&pcm, 327));
    }

    #[test]
    fn reject_impulse_inside_wide_lag_and_broadband_extensions() {
        let mut pcm = [0u8; BLOCK * STRIDE];
        // 514 lies between the two old 240-frame match regions at lag 327.
        pcm[(START + 250) * STRIDE + 1] = 31;
        assert!(!phase_match(&pcm, 327));
        let original = pcm;
        assert_eq!(aligned_overlap(&mut pcm, 327), 0);
        assert_eq!(pcm, original);
        let mut seed = 0xdcab15e9_u32;
        for _ in 0..16 {
            for x in &mut pcm {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                *x = seed as u8;
            }
            assert!((241..=327).all(|lag| !phase_match(&pcm, lag)));
            let original = pcm;
            assert_eq!(aligned_overlap(&mut pcm, 327), 0);
            assert_eq!(pcm, original);
        }
    }

    #[test]
    fn trigger_only_above_limit_then_clear_on_stale_head() {
        let t = Instant::now();
        let mut rec = Recovery::for_device(Some("1".as_ref()));
        let mut original = [0u8; BLOCK * STRIDE];
        for (i, frame) in original.as_chunks_mut::<STRIDE>().0.iter_mut().enumerate() {
            let value = (i % 128) as i16 * 128 - 8192;
            frame[0..2].copy_from_slice(&value.to_le_bytes());
            frame[2..].copy_from_slice(&(-value).to_le_bytes());
        }
        let ms = Duration::from_millis;
        for (wall, pts, severe, cut) in [
            (0, 0, false, 0),
            (400, 50, false, 0),
            (410, 60, false, 128),
            (430, 70, true, 128),
            (450, 80, true, 256),
        ] {
            let now = t + ms(wall);
            let mut block = original;
            let n = rec.process(now, Some((now, ms(pts))), &mut block);
            assert_eq!(rec.severe, severe);
            assert_eq!(n, (BLOCK - cut) * STRIDE);
            assert_eq!(original[..n], block[..n]);
        }
        let mut block = original;
        let n = rec.process(t + ms(1000), Some((t + ms(450), ms(80))), &mut block);
        assert_eq!(n, original.len());
        assert_eq!(block, original);
        assert!(!rec.severe);
        assert_eq!(rec.credit, 0);
    }
}
