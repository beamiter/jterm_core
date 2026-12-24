//! Opt-in iTerm2 File packets. Never open a path, accept downloads or pass
//! user-supplied names and metadata to a decoder.
use super::{InlineRaster, Terminal};
use crate::kitty_graphics::decode_base64;
use std::sync::{Arc, Weak};

pub(crate) const PREFIX: &[u8] = b"1337;File=";
const HEADER_LIMIT: usize = 1024;
pub const MAX_MEDIA_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_MEDIA_FRAMES: usize = 256;
pub const MAX_MEDIA_DIMENSION: u32 = 4096;
pub const MAX_MEDIA_PIXELS_BYTES: usize = 32 * 1024 * 1024;
/// Largest complete OSC 1337 File payload including the header and encoded data.
pub const PACKET_LIMIT: usize = PREFIX.len() + HEADER_LIMIT + 1 + MAX_MEDIA_BYTES.div_ceil(3) * 4;

/// Receives untrusted file contents and the remaining RGBA budget. Decoders
/// run synchronously. Check dimensions, frames and budget before allocating.
pub type MediaDecoder = fn(&[u8], usize) -> Option<InlineRaster>;

pub(super) struct MediaState {
    cell: (u16, u16),
    decode: MediaDecoder,
    store: InlineMediaStore,
}

/// Shared per-terminal budget for inline File payloads. Keep the same store
/// across resets so revisions held by published frames stay accounted for.
#[derive(Default)]
pub struct InlineMediaStore {
    retained: Vec<(Weak<InlineRaster>, usize)>,
    continuation: bool,
}

/// A complete decoded and measured inline File packet.
pub struct InlineMediaPlacement {
    pub raster: Arc<InlineRaster>,
    pub cols: u16,
    pub rows: u16,
    pub axes: (bool, bool),
}

impl Terminal {
    /// Opt in to inline OSC 1337 File packets with a bounded in-memory decoder.
    /// Reconfiguring the cell size or decoder preserves all active charges.
    pub fn enable_inline_media(&mut self, cell_pixels: (u16, u16), decode: MediaDecoder) {
        let cell = (cell_pixels.0.max(1), cell_pixels.1.max(1));
        self.vt.parser.enable_inline_media_packets();
        let state = self.inline_media.get_or_insert_with(|| {
            Box::new(MediaState {
                cell,
                decode,
                store: InlineMediaStore::default(),
            })
        });
        state.cell = cell;
        state.decode = decode;
    }
}

impl InlineMediaStore {
    /// Live RGBA and PCM payloads, including images held by published frames.
    pub fn retained_bytes(&self) -> usize {
        self.retained
            .iter()
            .filter(|(owner, _)| owner.strong_count() != 0)
            .map(|(_, bytes)| *bytes)
            .sum()
    }

    /// Decode the bytes after the `1337;File=` prefix. Cell dimensions are
    /// in pixels. Viewport dimensions and cursor column are in cells.
    pub fn decode_file(
        &mut self,
        file: &[u8],
        cell: (u16, u16),
        viewport: (usize, usize),
        cursor_col: usize,
        decode: MediaDecoder,
    ) -> Option<InlineMediaPlacement> {
        self.continuation = false;
        if cell.0 == 0
            || cell.1 == 0
            || viewport.0.max(viewport.1) > u16::MAX as usize
            || cursor_col >= viewport.0
            || viewport.1 == 0
        {
            return None;
        }
        let colon = file
            .iter()
            .take(HEADER_LIMIT + 1)
            .position(|&b| b == b':')?;
        let metadata = Metadata::parse(std::str::from_utf8(&file[..colon]).ok()?)?;
        let body = &file[colon + 1..];
        if body.is_empty() || body.len() > MAX_MEDIA_BYTES.div_ceil(3) * 4 {
            return None;
        }
        let cols = Metadata::axis(metadata.width, cell.0, viewport.0)?;
        let rows = Metadata::axis(metadata.height, cell.1, viewport.1)?;
        self.retained.retain(|(weak, _)| weak.strong_count() != 0);
        let available = MAX_MEDIA_PIXELS_BYTES - self.retained_bytes();
        let bytes = decode_base64(body, MAX_MEDIA_BYTES).ok()?;
        if bytes.is_empty() || metadata.size.is_some_and(|n| n != bytes.len()) {
            return None;
        }
        // Continuations never allocate a second placement or move the cursor.
        // Keep routing them when the initial reservation exhausted the budget.
        let mut opening = None;
        if let Some(header) = bytes.strip_prefix(super::STREAM_MAGIC) {
            let id = u64::from_be_bytes(header.get(..8)?.try_into().ok()?);
            let seq = u32::from_be_bytes(header.get(8..12)?.try_into().ok()?);
            let existing = self
                .retained
                .iter()
                .filter_map(|(w, _)| w.upgrade())
                .find(|raster| raster.stream_id() == Some(id));
            if seq != 0 {
                self.continuation = existing?.stream()?.push(seq, &header[12..]);
                return None;
            }
            if existing.is_some() || id == 0 {
                return None;
            }
            opening = Some(id);
        }
        if self.retained.len() >= 32 || available < 4 {
            return None;
        }
        let raster = decode(&bytes, available)?;
        if raster.stream_id() != opening {
            return None;
        }
        let charge = raster.retained_bytes();
        if charge > available || raster.width().max(raster.height()) > MAX_MEDIA_DIMENSION {
            return None;
        }
        let space = (
            (viewport.0.checked_sub(cursor_col)?) as u64,
            viewport.1 as u64,
        );
        let (cols, rows, axes) = metadata.layout(&raster, cell, space, cols, rows)?;
        if u64::from(cols) > space.0 || u64::from(rows) > space.1 {
            return None;
        }
        let raster = Arc::new(raster);
        self.retained.push((Arc::downgrade(&raster), charge));
        Some(InlineMediaPlacement {
            raster,
            cols,
            rows,
            axes,
        })
    }
}

impl MediaState {
    pub(super) fn display(&mut self, terminal: &mut Terminal, file: &[u8]) -> Option<()> {
        let screen = &terminal.vt.screen;

        let cursor = (screen.cursor_col, screen.cursor_row);
        let cell = terminal.measured_cell_pixels().unwrap_or(self.cell);
        let viewport = (screen.grid.cols(), screen.grid.rows());
        let Some(InlineMediaPlacement {
            raster,
            cols,
            rows,
            axes,
        }) = self
            .store
            .decode_file(file, cell, viewport, cursor.0, self.decode)
        else {
            return self.store.continuation.then_some(());
        };
        if screen.pending_wrap {
            return None;
        }
        let mut ticket = terminal.prepare_graphics_placement(cursor, cols, rows, true)?;
        if let Some(graphics) = &terminal.inline_graphics {
            let protected = graphics.named_ids();
            if !protected.is_empty() {
                ticket = terminal.protect_graphics_placement(ticket, false, &[], &protected)?;
            }
        }
        let source = (0, 0, raster.width(), raster.height());
        terminal.place_inline_raster(ticket, raster, Some(source), (0, 0), axes)?;
        Some(())
    }
}

struct Metadata<'a> {
    width: &'a str,
    height: &'a str,
    preserve: bool,
    size: Option<usize>,
}

fn number(s: &str) -> Option<usize> {
    s.bytes()
        .all(|c| c.is_ascii_digit())
        .then(|| s.parse().ok())?
}

impl<'a> Metadata<'a> {
    fn parse(header: &'a str) -> Option<Self> {
        let mut result = Self {
            width: "auto",
            height: "auto",
            preserve: true,
            size: None,
        };
        let mut seen = 0;
        for field in header.split(';') {
            let (key, value) = field.split_once('=')?;
            let flag = match key {
                "inline" if value == "1" => 1,
                "width" => {
                    result.width = value;
                    2
                }
                "height" => {
                    result.height = value;
                    4
                }
                "preserveAspectRatio" if matches!(value, "0" | "1") => {
                    result.preserve = value == "1";
                    8
                }
                "size" => {
                    result.size = Some(number(value)?);
                    16
                }
                "name" => 32,
                _ => return None,
            };
            if seen & flag != 0 {
                return None;
            }
            seen |= flag;
        }
        (seen & 1 != 0).then_some(result)
    }

    fn axis(value: &str, cell: u16, viewport: usize) -> Option<Option<u64>> {
        let cells = if value == "auto" {
            return Some(None);
        } else if let Some(n) = value.strip_suffix("px") {
            number(n)?.div_ceil(usize::from(cell))
        } else if let Some(n) = value.strip_suffix('%') {
            viewport.checked_mul(number(n)?)?.div_ceil(100)
        } else {
            number(value)?
        };
        (cells > 0 && cells <= viewport).then_some(Some(cells as u64))
    }

    fn layout(
        &self,
        raster: &InlineRaster,
        cell: (u16, u16),
        space: (u64, u64),
        cols: Option<u64>,
        rows: Option<u64>,
    ) -> Option<(u16, u16, (bool, bool))> {
        let (w, h) = (u64::from(raster.width()), u64::from(raster.height()));
        let (cw, ch) = (u64::from(cell.0), u64::from(cell.1));
        let by_width = |c: u64| (c, (c * cw * h).div_ceil(w * ch), (true, false));
        let by_height = |r: u64| ((r * ch * w).div_ceil(h * cw), r, (false, true));
        let (cols, rows, axes) = match (cols, rows) {
            (Some(c), Some(r)) if !self.preserve => (c, r, (true, true)),
            (Some(c), Some(r)) if c * cw * h > r * ch * w => by_height(r),
            (Some(c), _) => by_width(c),
            (_, Some(r)) => by_height(r),
            // Auto-size never enlarges. Scale oversized files to fit the
            // remaining columns and at most one screen of rows.
            _ if w <= space.0 * cw && h <= space.1 * ch => {
                (w.div_ceil(cw), h.div_ceil(ch), (false, false))
            }
            _ if space.0 * cw * h <= space.1 * ch * w => by_width(space.0),
            _ => by_height(space.1),
        };
        Some((cols.try_into().ok()?, rows.try_into().ok()?, axes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_store_charges_audio_and_releases_last_published_owner() {
        fn decode(_: &[u8], _: usize) -> Option<InlineRaster> {
            InlineRaster::new(1, 1, vec![0; 4])?.with_audio(vec![0; 32])
        }
        let mut store = InlineMediaStore::default();
        let display = |store: &mut InlineMediaStore| {
            store.decode_file(b"inline=1:AA==", (8, 16), (80, 24), 0, decode)
        };
        let first = display(&mut store).unwrap();
        assert_eq!(store.retained_bytes(), 4 + 32 * 2);
        let published = first.raster.clone();
        drop(first);
        let second = display(&mut store).unwrap();
        assert_eq!(store.retained.len(), 2);
        drop((published, second));
        assert_eq!(store.retained_bytes(), 0);
        assert!(display(&mut store).is_some());
        assert_eq!(store.retained.len(), 1);
    }
}
