//! A presentation clock shared by clones of an image in native renderers.
use crate::{play_audio, AudioPlayback, InlineRaster, RasterSample};
use std::{
    sync::{Arc, OnceLock},
    time::Instant,
};

/// Starts on first display. Share this owner between published frames so
/// repainting, resizing and resampling never restart the audio device.
pub struct Playback {
    raster: Arc<InlineRaster>,
    started: OnceLock<(Instant, Option<AudioPlayback>)>,
}

impl std::fmt::Debug for Playback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Playback")
            .field("raster", &self.raster)
            .field("started", &self.started.get().is_some())
            .finish()
    }
}

impl Playback {
    pub fn new(raster: Arc<InlineRaster>) -> Self {
        Self {
            raster,
            started: OnceLock::new(),
        }
    }

    pub fn raster(&self) -> &InlineRaster {
        &self.raster
    }

    /// Present the current frame and return the delay to the next visible
    /// change. Audio playback is subject to the host's opt-in policy.
    pub fn sample(&self, now: Instant) -> RasterSample<'_> {
        let (start, _) = self.started.get_or_init(|| (now, play_audio(&self.raster)));
        self.raster.sample(now.saturating_duration_since(*start))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{num::NonZeroU32, time::Duration};

    #[test]
    fn presentation_begins_on_first_sample_and_stops_at_last_frame() {
        let delay = Duration::from_millis(50);
        let raster = InlineRaster::from_frames(
            1,
            1,
            vec![(vec![255, 0, 0, 255], delay), (vec![0, 255, 0, 255], delay)],
            NonZeroU32::new(1),
        )
        .unwrap();
        let playback = Arc::new(Playback::new(Arc::new(raster)));
        let now = Instant::now() + Duration::from_secs(3);
        let first = playback.sample(now);
        assert_eq!(first.index, 0);
        assert_eq!(first.next_in, Some(delay));
        let published = playback.clone();
        let last = published.sample(now + delay);
        assert_eq!(last.index, 1);
        assert_eq!(last.next_in, None);
        assert_eq!(last.rgba, &[0, 255, 0, 255]);
    }
}
