use std::{any::Any, num::NonZeroU32, sync::Arc, time::Duration};

/// Header of a JTS packet inside the binary body of an inline File.
pub const STREAM_MAGIC: &[u8; 8] = b"\x89JTS\r\n\x1a\n";

/// Nonblocking sink for continuation packets. The decoder owns the bounded
/// queue, cancellation and presentation. An empty payload signals EOF.
pub trait RasterStream: Any + Send + Sync {
    fn push(&self, sequence: u32, payload: &[u8]) -> bool;
}

struct Stream {
    id: u64,
    reserve: usize,
    sink: Arc<dyn RasterStream>,
}

impl PartialEq for Stream {
    fn eq(&self, rhs: &Self) -> bool {
        Arc::ptr_eq(&self.sink, &rhs.sink)
    }
}

impl Eq for Stream {}

/// Tightly packed, unassociated RGBA8 pixels. The first frame is always a
/// usable poster. An animation never mutates a published terminal snapshot.
#[derive(PartialEq, Eq)]
pub struct InlineRaster {
    width: u32,
    height: u32,
    rgba: Box<[u8]>,
    animation: Option<Box<Timeline>>,
    audio: Option<Box<[i16]>>,
    stream: Option<Box<Stream>>,
}

#[derive(PartialEq, Eq)]
struct Timeline {
    // Exclusive end time of each frame, including the poster.
    ends: Box<[u64]>,
    rest: Box<[Box<[u8]>]>,
    plays: Option<NonZeroU32>,
}

/// A borrowed presentation and the time until a repaint is needed.
pub struct RasterSample<'a> {
    pub index: usize,
    pub rgba: &'a [u8],
    /// None for stills and when the last visible frame will not change again.
    pub next_in: Option<Duration>,
}

impl std::fmt::Debug for InlineRaster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineRaster")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("frames", &self.frame_count())
            .field("byte_len", &self.retained_bytes())
            .finish()
    }
}

impl InlineRaster {
    /// Construct a still image, rejecting empty, oversized or incomplete pixels.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let expected = usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?
            .checked_mul(4)?;
        (expected != 0 && rgba.len() == expected).then(|| Self {
            width,
            height,
            rgba: rgba.into_boxed_slice(),
            animation: None,
            audio: None,
            stream: None,
        })
    }

    /// Reserve the maximum additional queued bytes up front. The poster and
    /// every published snapshot remain immutable, even while the sink plays.
    pub fn with_stream(
        mut self,
        id: u64,
        reserve: usize,
        sink: Arc<dyn RasterStream>,
    ) -> Option<Self> {
        if id == 0
            || self.animation.is_some()
            || self.audio.is_some()
            || self.is_stream()
            || self.retained_bytes().checked_add(reserve)? > super::MAX_MEDIA_PIXELS_BYTES
        {
            return None;
        }
        self.stream = Some(Box::new(Stream { id, reserve, sink }));
        Some(self)
    }

    pub fn is_stream(&self) -> bool {
        self.stream.is_some()
    }

    pub fn stream(&self) -> Option<&dyn RasterStream> {
        Some(self.stream.as_ref()?.sink.as_ref())
    }

    pub(super) fn stream_id(&self) -> Option<u64> {
        Some(self.stream.as_ref()?.id)
    }

    /// Build from full, composited frames with positive durations. `plays`
    /// counts complete passes including the first. None loops indefinitely.
    pub fn from_frames(
        width: u32,
        height: u32,
        frames: Vec<(Vec<u8>, Duration)>,
        plays: Option<NonZeroU32>,
    ) -> Option<Self> {
        if frames.len() > super::MAX_MEDIA_FRAMES {
            return None;
        }
        let mut frames = frames.into_iter();
        let (poster, duration) = frames.next()?;
        let mut raster = Self::new(width, height, poster)?;
        let mut end = u64::try_from(duration.as_nanos()).ok()?;
        if end == 0 {
            return None;
        }
        if frames.len() == 0 {
            return Some(raster);
        }
        let mut ends = Vec::with_capacity(frames.len() + 1);
        ends.push(end);
        let mut rest = Vec::with_capacity(frames.len());
        for (bytes, duration) in frames {
            if bytes.len() != raster.rgba.len() || duration.is_zero() {
                return None;
            }
            end = end.checked_add(duration.as_nanos().try_into().ok()?)?;
            ends.push(end);
            rest.push(bytes.into_boxed_slice());
        }
        raster.animation = Some(Box::new(Timeline {
            ends: ends.into_boxed_slice(),
            rest: rest.into_boxed_slice(),
            plays,
        }));
        Some(raster)
    }

    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }
    pub fn frame_count(&self) -> usize {
        self.animation.as_ref().map_or(1, |t| t.ends.len())
    }

    /// Borrow complete composited frames for a view or a transport adapter.
    /// A still has zero delay. Use sample() for playback at an arbitrary time.
    pub fn frames(&self) -> impl ExactSizeIterator<Item = (&[u8], Duration)> {
        (0..self.frame_count()).map(|index| {
            let Some(t) = &self.animation else {
                return (self.rgba(), Duration::ZERO);
            };
            let (rgba, start) = if index == 0 {
                (self.rgba(), 0)
            } else {
                (t.rest[index - 1].as_ref(), t.ends[index - 1])
            };
            (rgba, Duration::from_nanos(t.ends[index] - start))
        })
    }

    /// Number of complete passes. None means repeat forever.
    pub fn plays(&self) -> Option<NonZeroU32> {
        self.animation
            .as_ref()
            .map_or(NonZeroU32::new(1), |t| t.plays)
    }

    /// Stereo signed PCM at 48 kHz, left sample first. Offset zero is the
    /// start of the first visible frame. Playing it requires host consent.
    pub fn audio(&self) -> Option<&[i16]> {
        self.audio.as_deref()
    }

    /// Attach one bounded stereo track. Keep charge and lifetime coupled to
    /// the immutable raster so copies into history cannot escape accounting.
    pub fn with_audio(mut self, samples: Vec<i16>) -> Option<Self> {
        if self.is_stream()
            || samples.is_empty()
            || samples.len() % 2 != 0
            || self
                .pixel_bytes()
                .checked_add(std::mem::size_of_val(samples.as_slice()))?
                > super::MAX_MEDIA_PIXELS_BYTES
        {
            return None;
        }
        self.audio = Some(samples.into_boxed_slice());
        Some(self)
    }

    /// Total decoded payload owned by this image in bytes.
    pub fn retained_bytes(&self) -> usize {
        self.pixel_bytes()
            + self.audio().map_or(0, std::mem::size_of_val)
            + self.stream.as_ref().map_or(0, |stream| stream.reserve)
    }

    pub(super) fn pixel_bytes(&self) -> usize {
        self.rgba.len() * self.frame_count()
    }

    /// Sample relative to a host-owned monotonic playback origin. Late draws
    /// jump straight to the current frame, with no catch-up or wall clock.
    pub fn sample(&self, elapsed: Duration) -> RasterSample<'_> {
        let Some(t) = self.animation.as_ref() else {
            return RasterSample {
                index: 0,
                rgba: self.rgba(),
                next_in: None,
            };
        };
        let period = u128::from(*t.ends.last().unwrap());
        let pass = elapsed.as_nanos() / period;
        let position = (elapsed.as_nanos() % period) as u64;
        let plays = t.plays.map(|n| u128::from(n.get())).unwrap_or(u128::MAX);
        let last = t.ends.len() - 1;
        let index = if pass >= plays {
            last
        } else {
            t.ends.partition_point(|&end| end <= position)
        };
        let next_in = (index != last || pass + 1 < plays)
            .then(|| Duration::from_nanos(t.ends[index] - position));
        let rgba = if index == 0 {
            self.rgba()
        } else {
            &t.rest[index - 1]
        };
        RasterSample {
            index,
            rgba,
            next_in,
        }
    }
}
