//! Reuse of bounded default ASCII rows during full-screen scrolls.
use super::{
    compact_ascii_spans, inline_plain, ArchiveCertificate, ArchiveGeometry, ArchivePrefix,
    CompressedLineData, GridCells, MarginOrigin, RawRowId, RegionDirection, RegionWrapPolicy,
    ScrollbackLine, TerminalCell, TerminalGrid, ARCHIVE_PLAIN_ASCII, ARCHIVE_PLAIN_DRAWN_SPACES,
    ARCHIVE_PRINTED_SPACES, INLINE_ARCHIVE_GEOMETRY_WORDS, INLINE_PLAIN_BYTES,
};
use smallvec::SmallVec;
use std::{collections::VecDeque, ops::Range};

#[inline]
fn space_flags(bytes: &[u8], tracked: bool) -> u8 {
    archive_spaces(bytes.contains(&b' '), tracked)
}

#[inline]
fn archive_spaces(contains: bool, tracked: bool) -> u8 {
    if !contains {
        0
    } else if tracked {
        ARCHIVE_PRINTED_SPACES
    } else {
        ARCHIVE_PLAIN_DRAWN_SPACES
    }
}

/// Borrowed printable prefix of a default-rendition line. A wrapped prefix
/// owns the last column, including when it holds a drawn space.
#[derive(Clone, Copy)]
pub(crate) struct PlainArchive<'a> {
    text: &'a str,
    cols: u16,
    space_flags: u8,
    id: RawRowId,
    wrapped: bool,
}

impl<'a> PlainArchive<'a> {
    #[cfg(test)]
    pub(crate) fn direct(bytes: &'a [u8], cols: usize, tracked: bool, wrapped: bool) -> Self {
        Self::from_text(std::str::from_utf8(bytes).unwrap(), cols, tracked, wrapped)
    }

    #[inline]
    pub(crate) fn from_text(text: &'a str, cols: usize, tracked: bool, wrapped: bool) -> Self {
        debug_assert!(text.len() <= cols && cols <= usize::from(u16::MAX));
        debug_assert!(!wrapped || text.len() == cols);
        debug_assert!(text.bytes().all(|byte| matches!(byte, b' '..=b'~')));
        Self {
            text,
            cols: cols as u16,
            space_flags: space_flags(text.as_bytes(), tracked),
            id: RawRowId::UNTRACKED,
            wrapped,
        }
    }

    // Every stored byte occupies a printed column. Keep explicitly drawn
    // trailing spaces when exporting a complete live row.
    pub(crate) fn written_text(self) -> &'a str {
        self.text
    }

    pub(crate) fn with_id(mut self, id: RawRowId) -> Self {
        self.id = id;
        self
    }

    // With space tracking disabled the ordinary encoder trims trailing
    // spaces from its text but retains their exact occupancy for copy/reflow.
    #[inline]
    fn payload(self) -> &'a str {
        if self.space_flags == ARCHIVE_PLAIN_DRAWN_SPACES {
            self.text.trim_ascii_end()
        } else {
            self.text
        }
    }

    #[inline]
    fn spaces(self, len: usize) -> (u8, ArchiveGeometry) {
        if self.text.len() == len {
            (self.space_flags, SmallVec::new())
        } else if self.text.len() <= u128::BITS as usize {
            let bits = compact_ascii_spans::ascii_space_mask(self.text.as_bytes());
            (0, ScrollbackLine::space_words(bits))
        } else {
            // Transient lines can be wider than the repaint cache. A trailing
            // space proves that the final bitmap word is occupied.
            let mut words = ArchiveGeometry::with_capacity(self.text.len().div_ceil(16));
            words.extend(
                self.text
                    .as_bytes()
                    .chunks(16)
                    .map(|bytes| compact_ascii_spans::ascii_space_mask(bytes) as u16),
            );
            (0, words)
        }
    }

    /// Replace a retained row only when its entire allocation charge is unchanged.
    #[cfg(test)]
    pub(crate) fn recycle(self, row: &mut ScrollbackLine) -> bool {
        self.replace(row, |_, _| false)
    }

    /// Reuse the slot and inline geometry even if only the text allocation
    /// changed. The owner must accept the capacity transfer before mutation.
    #[inline]
    pub(crate) fn replace(
        self,
        row: &mut ScrollbackLine,
        transfer: impl FnOnce(usize, usize) -> bool,
    ) -> bool {
        let text = self.payload();
        let len = text.len();
        if row.reflow_wide_continuations.spilled()
            || (self.text.len() != len && self.text.len() > 16 * INLINE_ARCHIVE_GEOMETRY_WORDS)
        {
            return false;
        }
        let trailing = self.cols - len as u16;
        match &mut row.data {
            CompressedLineData::Plain(stored, padding)
                if len > INLINE_PLAIN_BYTES && len == stored.capacity() =>
            {
                stored.clear();
                stored.push_str(text);
                *padding = trailing;
            }
            CompressedLineData::InlinePlain(stored, padding) if len <= INLINE_PLAIN_BYTES => {
                *stored = inline_plain::Text::from_text(text).unwrap();
                *padding = trailing;
            }
            CompressedLineData::Plain(stored, padding) if len > INLINE_PLAIN_BYTES => {
                let next = text.to_owned();
                if !transfer(stored.capacity(), next.capacity()) {
                    return false;
                }
                *stored = next;
                *padding = trailing;
            }
            _ => return false,
        }
        let flags = if self.text.len() == len {
            row.reflow_wide_continuations.clear();
            self.space_flags
        } else {
            row.reflow_wide_continuations = self.spaces(len).1;
            0
        };
        row.cols = self.cols;
        row.is_wrapped = self.wrapped;
        row.archive_flags = ARCHIVE_PLAIN_ASCII | flags;
        row.reflow_content_len = len as u16;
        row.reflow_wide_count = 0;
        row.raw_row_id = self.id;
        true
    }

    pub(crate) fn into_line(self) -> ScrollbackLine {
        let text = self.payload();
        let (flags, spaces) = self.spaces(text.len());
        let len = text.len() as u16;
        let trailing = self.cols - len;
        let data = if let Some(text) = inline_plain::Text::from_text(text) {
            CompressedLineData::InlinePlain(text, trailing)
        } else {
            CompressedLineData::Plain(text.to_owned(), trailing)
        };
        ScrollbackLine {
            data,
            is_wrapped: self.wrapped,
            archive_flags: ARCHIVE_PLAIN_ASCII | flags,
            cols: self.cols,
            reflow_content_len: len,
            reflow_wide_count: 0,
            reflow_wide_continuations: spaces,
            raw_row_id: self.id,
        }
    }
}

pub(super) const MAX_ASCII_REPAINT_ROWS: usize = 128;
const ASCII_BYTE_BUDGET: usize = 16 * 1024;
const _: () = assert!(ASCII_BYTE_BUDGET <= u16::MAX as usize);

/// Bytes are owned by cell storage so a typed row can be read even after its
/// archive certificate is invalidated. Only this module may replace a slot,
/// after materializing the old row or supplying a complete new value.
#[derive(Clone, Default)]
pub(super) struct AsciiPayload(Box<[u8]>);

impl AsciiPayload {
    pub(super) fn read(&self, offset: u16, len: u16) -> &[u8] {
        let offset = usize::from(offset);
        &self.0[offset..offset + usize::from(len)]
    }
}

/// The byte allowance is shared by the grid. A 40-row terminal can cache
/// a full 400-column line without raising the old 128 x 128 payload bound.
/// Move the small slot records on a scroll, never the byte slices.
#[derive(Clone, Default)]
pub(super) struct AsciiRepaints {
    pub(super) slots: VecDeque<AsciiRepaint>,
    stride: usize,
}

#[derive(Clone, Default)]
pub(super) struct AsciiRepaint {
    offset: u16,
    pub(super) len: u16,
    track_spaces: bool,
    // Zero for an ordinary prefix with unknown suffix. A nonzero value
    // belongs to a complete row and records the space policy at paint time.
    archive_flags: u8,
}

impl AsciiRepaints {
    #[inline]
    pub(super) fn fits(rows: usize, length: usize) -> bool {
        rows <= MAX_ASCII_REPAINT_ROWS && length.saturating_mul(rows) <= ASCII_BYTE_BUDGET
    }

    pub(super) fn new(text: &mut AsciiPayload, rows: usize, columns: usize) -> Self {
        debug_assert!((1..=MAX_ASCII_REPAINT_ROWS).contains(&rows));
        let stride = columns.min(ASCII_BYTE_BUDGET / rows);
        text.0 = vec![0; rows * stride].into_boxed_slice();
        Self {
            stride,
            slots: (0..rows)
                .map(|row| AsciiRepaint {
                    offset: (row * stride) as u16,
                    ..AsciiRepaint::default()
                })
                .collect(),
        }
    }

    #[inline]
    fn row_mut<'a>(
        &mut self,
        text: &'a mut AsciiPayload,
        row: usize,
    ) -> (&mut AsciiRepaint, &'a mut [u8]) {
        let slot = &mut self.slots[row];
        let offset = usize::from(slot.offset);
        (slot, &mut text.0[offset..offset + self.stride])
    }

    #[inline]
    fn text<'a>(text: &'a AsciiPayload, slot: &AsciiRepaint) -> &'a str {
        let bytes = text.read(slot.offset, slot.len);
        // SAFETY: The private buffer starts zero-filled. All writes through
        // row_mut go through save_bytes, which only stores ASCII.
        unsafe { std::str::from_utf8_unchecked(bytes) }
    }

    #[inline]
    pub(super) fn matches(
        &self,
        text: &AsciiPayload,
        row: usize,
        bytes: &[u8],
        tracked: bool,
    ) -> bool {
        self.slots.get(row).is_some_and(|slot| {
            usize::from(slot.len) == bytes.len()
                && slot.track_spaces == tracked
                && text.read(slot.offset, slot.len) == bytes
        })
    }

    #[inline]
    pub(super) fn restore_prefix(&mut self, row: usize, len: usize) {
        let saved = &mut self.slots[row];
        saved.len = len as u16;
        saved.archive_flags = 0;
    }

    #[inline]
    pub(super) fn remember_prefix(
        &mut self,
        text: &mut AsciiPayload,
        row: usize,
        bytes: &[u8],
        tracked: bool,
        hit: bool,
    ) {
        let (slot, stored) = self.row_mut(text, row);
        if !hit {
            AsciiRepaint::save_bytes(stored, 0..bytes.len(), bytes);
            slot.track_spaces = tracked;
        }
        self.restore_prefix(row, bytes.len());
    }
}

impl AsciiRepaint {
    #[inline]
    fn save_bytes(stored: &mut [u8], span: Range<usize>, input: &[u8]) {
        debug_assert!(input.is_ascii());
        let out = &mut stored[span];
        if input.len() < 16 {
            assert!(input.is_ascii());
            out.copy_from_slice(input);
            return;
        }
        for (out, &byte) in out.iter_mut().zip(input) {
            *out = byte & 0x7f;
        }
    }

    #[inline]
    fn update_space_flags(&mut self, old: &[u8], new: &[u8]) {
        if new.contains(&b' ') {
            self.archive_flags = ARCHIVE_PLAIN_ASCII | archive_spaces(true, self.track_spaces);
        } else if old.contains(&b' ') {
            // The affected edge might have held the last space.
            self.archive_flags = 0;
        }
    }

    // A history-free batch need not allocate a repaint table for unrelated
    // rows. Probe two lines for a common body. Every actual reuse still
    // compares against the exact bytes of the recycled physical row.
    #[inline]
    fn recurring_body<'a>(rows: usize, mut lines: impl ExactSizeIterator<Item = &'a [u8]>) -> bool {
        if lines.len() < 3 {
            return false;
        }
        let (Some(a), Some(b)) = (lines.next(), lines.next()) else {
            return false;
        };
        a.len() >= 32
            && AsciiRepaints::fits(rows, a.len())
            && a.len() == b.len()
            && (a[8..] == b[8..] || a[..a.len() - 8] == b[..b.len() - 8])
    }

    /// Shorten a paint only when the entire skipped span matches. A changed
    /// field at either end of a record is common in line-oriented output.
    #[inline]
    fn replace<const TRANSIENT: bool>(
        &mut self,
        stored: &mut [u8],
        bytes: &[u8],
        track_spaces: bool,
    ) -> Range<usize> {
        let len = bytes.len();
        let mut paint = 0..len;
        if len >= 32 && usize::from(self.len) == len && self.track_spaces == track_spaces {
            let old = &stored[..len];
            let head = old[..8] == bytes[..8];
            let tail = old[len - 8..] == bytes[len - 8..];
            if (head || tail) && old[8..len - 8] == bytes[8..len - 8] {
                if head {
                    paint.start = if tail { len } else { len - 8 };
                } else {
                    paint.end = 8;
                }
                if !TRANSIENT && !paint.is_empty() {
                    self.update_space_flags(&old[paint.clone()], &bytes[paint.clone()]);
                }
            }
        }
        if len <= stored.len() {
            Self::save_bytes(stored, paint.clone(), &bytes[paint.clone()]);
            self.len = len as u16;
            self.track_spaces = track_spaces;
        } else {
            self.len = 0;
        }
        paint
    }
}

impl TerminalGrid {
    /// A 4 KiB PTY packet can split a line. Keep only a previously proved
    /// prefix followed by a write to its untouched default suffix.
    pub(crate) fn append_scrolling_ascii(&mut self, row: usize, col: usize, bytes: &[u8]) -> bool {
        let end = col + bytes.len();
        if end > self.ascii_repaints.stride
            || self.archive_content_ends.get(row) != Some(&col)
            || !self.has_utf8_replay_geometry(row)
        {
            return false;
        }
        let tracked = self.track_printed_spaces;
        let mut flags = ARCHIVE_PLAIN_ASCII;
        if col != 0 {
            let slot = &self.ascii_repaints.slots[row];
            if usize::from(slot.len) != col
                || slot.track_spaces != tracked
                || slot.archive_flags == 0
            {
                return false;
            }
            flags = slot.archive_flags;
        }
        // This span has no wide neighbors, resized gaps, or other sidecars.
        // row_cells_mut retires the old length but leaves its bytes in place.
        let target = self.row_cells_mut(row, col..end);
        let spaces = Self::write_default_ascii::<true>(target, bytes, tracked);
        let (slot, stored) = self
            .ascii_repaints
            .row_mut(&mut self.cells.storage.text, row);
        AsciiRepaint::save_bytes(stored, col..end, bytes);
        slot.len = end as u16;
        slot.track_spaces = tracked;
        slot.archive_flags = flags | archive_spaces(spaces, tracked);
        true
    }

    /// A complete ASCII line interleaved with other replayed input. The
    /// caller clears the recycled suffix when necessary.
    pub(super) fn paint_plain_line(&mut self, row: usize, bytes: &[u8]) {
        let tracked = self.track_printed_spaces;
        let target = self.row_cells_mut(row, 0..bytes.len());
        let spaces = Self::write_default_ascii::<true>(target, bytes, tracked);
        if AsciiRepaints::fits(self.rows, bytes.len()) {
            if self.ascii_repaints.slots.is_empty() {
                self.ascii_repaints =
                    AsciiRepaints::new(&mut self.cells.storage.text, self.rows, self.cols);
            }
            self.ascii_repaints.remember_prefix(
                &mut self.cells.storage.text,
                row,
                bytes,
                tracked,
                false,
            );
            self.ascii_repaints.slots[row].archive_flags =
                ARCHIVE_PLAIN_ASCII | archive_spaces(spaces, tracked);
        }
    }

    #[cfg(test)]
    pub(crate) fn scroll_ascii_lines(
        &mut self,
        lines: &[&[u8]],
        scrolled_rows: usize,
        blank: TerminalCell,
        rendition: TerminalCell,
        capture_ascii: bool,
        allocate_id: impl FnMut() -> RawRowId,
    ) {
        self.scroll_ascii_run(
            lines.iter().copied(),
            scrolled_rows,
            blank,
            rendition,
            capture_ascii,
            allocate_id,
        );
    }

    /// Recycle the newly exposed rows and paint the surviving line prefixes.
    /// A surviving clean bottom row can be supplied as the first prefix.
    /// Otherwise the caller has applied the regular overwrite to that row.
    pub(crate) fn scroll_ascii_run<'a>(
        &mut self,
        lines: impl ExactSizeIterator<Item = &'a [u8]> + Clone,
        scrolled_rows: usize,
        blank: TerminalCell,
        rendition: TerminalCell,
        capture_ascii: bool,
        mut allocate_id: impl FnMut() -> RawRowId,
    ) {
        let count = scrolled_rows.min(self.rows);
        let first = self.rows - lines.len() - 1;
        let includes_bottom = usize::from(lines.len() == count);
        debug_assert_eq!(lines.len() + 1, count + includes_bottom);
        if includes_bottom != 0 {
            debug_assert!(self.can_replay_utf8(self.rows - 1, 0));
            self.mark_row_changed(self.rows - 1);
        }
        // Allocate identities in original scroll order, including rows
        // which already left the screen within this batch.
        for _ in count..scrolled_rows {
            allocate_id();
        }
        // The new logical rows recycle the old top physical rows, in order.
        // A full-grid repaint leaves the physical origin unchanged.
        let mut old_ends = [self.cols; 65];
        if includes_bottom != 0 {
            old_ends[0] = 0;
        }
        let old_ends_end = count + includes_bottom;
        if old_ends_end <= old_ends.len() && blank == TerminalCell::DEFAULT {
            self.track_archive_content_ends(true, false);
            old_ends[includes_bottom..old_ends_end]
                .copy_from_slice(&self.archive_content_ends[..count]);
            debug_assert!(old_ends[includes_bottom..old_ends_end]
                .iter()
                .enumerate()
                .all(|(row, &end)| {
                    end <= self.cols
                        && self[row][end..]
                            .iter()
                            .all(|cell| *cell == TerminalCell::DEFAULT)
                }));
        }
        let default = blank == TerminalCell::DEFAULT && rendition == TerminalCell::DEFAULT;
        let certify = capture_ascii && self.cols <= usize::from(u16::MAX) && default;
        let repeat = default
            && !capture_ascii
            && self.rows <= MAX_ASCII_REPAINT_ROWS
            && AsciiRepaint::recurring_body(self.rows, lines.clone());
        // A repaint shift preserves the outgoing physical cells. Carry the
        // matching cache entries through the shift, including recycled rows.
        let mut repaints = if (certify || repeat) && self.rows <= MAX_ASCII_REPAINT_ROWS {
            let mut old = std::mem::take(&mut self.ascii_repaints);
            if old.slots.is_empty() {
                old = AsciiRepaints::new(&mut self.cells.storage.text, self.rows, self.cols);
            } else {
                old.slots.rotate_left(count);
            }
            Some(old)
        } else {
            None
        };
        self.shift_rows_impl::<true>(
            RegionDirection::Up,
            0..=self.rows - 1,
            count,
            blank,
            RegionWrapPolicy::MoveWithRows,
            allocate_id,
        );
        self.record_batched_line_shifts(scrolled_rows);
        // Defer only when replacing at least a quarter-screen in one batch.
        // Intermittent short runs between rich edits are cheaper to paint now.
        if certify
            && count >= self.rows.div_ceil(4).max(4)
            && AsciiRepaints::fits(self.rows, self.cols)
        {
            self.defer_plain_rows(
                lines,
                first,
                repaints.as_mut().expect("bounded plain batch"),
            );
        } else if !certify && default {
            self.paint_scrolled::<true>(
                lines,
                first,
                &old_ends,
                TerminalCell::DEFAULT,
                TerminalCell::DEFAULT,
                repaints.as_mut(),
            );
        } else {
            self.paint_scrolled::<false>(
                lines,
                first,
                &old_ends,
                blank,
                rendition,
                repaints.as_mut(),
            );
        }
        if let Some(repaints) = repaints {
            self.ascii_repaints = repaints;
        }
    }

    // Transient default rows need neither archive proof nor pen selection.
    // Both paths use the same recycled suffix bounds and physical row order.
    fn defer_plain_rows<'a>(
        &mut self,
        lines: impl Iterator<Item = &'a [u8]>,
        first: usize,
        cache: &mut AsciiRepaints,
    ) {
        let tracked = self.track_printed_spaces;
        self.cells.storage.prepare(self.cols);
        self.archive_certificates.resize(self.rows, None);
        for (row, bytes) in (first..self.rows).zip(lines.chain(std::iter::once(&[][..]))) {
            if bytes.len() == self.cols {
                self.margin_origin[row] = MarginOrigin::Unknown;
            }
            let offset = self.cells.physical_offset(row * self.cols);
            cache.remember_prefix(&mut self.cells.storage.text, row, bytes, tracked, false);
            let slot = &mut cache.slots[row];
            let spaces = space_flags(bytes, tracked);
            slot.archive_flags = ARCHIVE_PLAIN_ASCII | spaces;
            self.cells
                .storage
                .stage(offset, slot.offset, slot.len, tracked);
            if !self.archive_content_ends.is_empty() {
                self.archive_content_ends[row] = bytes.len();
            }
            if !bytes.is_empty() && bytes.last() != Some(&b' ') {
                self.certify_plain_prefix(row, slot.len, spaces);
            }
        }
    }

    #[inline]
    fn certify_plain_prefix(&mut self, row: usize, text_len: u16, space_flags: u8) {
        self.archive_certificates[row] = Some(ArchiveCertificate::Prefix(ArchivePrefix {
            narrow_utf8: false,
            text_len,
            space_flags,
            span_count: 0,
            records: [[0; 2]; 8],
        }));
    }

    fn paint_scrolled<'a, const TRANSIENT: bool>(
        &mut self,
        lines: impl ExactSizeIterator<Item = &'a [u8]>,
        first: usize,
        old_ends: &[usize],
        blank: TerminalCell,
        rendition: TerminalCell,
        mut repaints: Option<&mut AsciiRepaints>,
    ) {
        let certify =
            !TRANSIENT && blank == TerminalCell::DEFAULT && rendition == TerminalCell::DEFAULT;
        if certify {
            self.archive_certificates.resize(self.rows, None);
        }
        let all_rows = lines.chain(std::iter::once(&[][..]));
        for (row, bytes) in (first..self.rows).zip(all_rows) {
            if bytes.len() == self.cols {
                self.margin_origin[row] = MarginOrigin::Unknown;
            }
            let offset = self.cells.physical_offset(row * self.cols);
            let (cells, text) = self.cells.storage.paint_parts(offset..offset + self.cols);
            let (target, padding) = cells.split_at_mut(bytes.len());
            let paint = repaints.as_mut().map_or(0..bytes.len(), |cache| {
                let (entry, stored) = cache.row_mut(text, row);
                entry.replace::<TRANSIENT>(stored, bytes, self.track_printed_spaces)
            });
            let mut flags = None;
            if certify && paint.len() == bytes.len() {
                let spaces =
                    Self::write_default_ascii::<true>(target, bytes, self.track_printed_spaces);
                flags = Some(archive_spaces(spaces, self.track_printed_spaces));
            } else if TRANSIENT || certify {
                if !paint.is_empty() {
                    Self::write_default_ascii::<false>(
                        &mut target[paint.clone()],
                        &bytes[paint],
                        self.track_printed_spaces,
                    );
                }
                if let Some(cache) = repaints.as_mut() {
                    if TRANSIENT {
                        cache.slots[row].archive_flags = 0;
                    } else {
                        let saved = cache.slots[row].archive_flags;
                        flags = (saved != 0).then_some(saved & !ARCHIVE_PLAIN_ASCII);
                    }
                }
            } else if !paint.is_empty() {
                Self::write_ascii_cells::<false>(
                    &mut target[paint.clone()],
                    &bytes[paint],
                    rendition,
                    self.track_printed_spaces,
                    char::from,
                );
            }
            let old_end = old_ends.get(row - first).copied().unwrap_or(self.cols);
            if old_end > bytes.len() {
                GridCells::clear_cells(&mut padding[..old_end - bytes.len()], blank);
            }
            if !self.archive_content_ends.is_empty() {
                self.archive_content_ends[row] = if TRANSIENT || blank == TerminalCell::DEFAULT {
                    bytes.len()
                } else {
                    self.cols
                };
            }
            // A plain prefix certificate is valid even when the text is too
            // wide to cache. Trailing spaces still need the occupancy bitmap
            // from the full source and cannot use the prefix-only encoder.
            if certify && !bytes.is_empty() {
                let space_flags =
                    flags.unwrap_or_else(|| space_flags(bytes, self.track_printed_spaces));
                if let Some(saved) = repaints.as_mut().map(|v| &mut v.slots[row]) {
                    if saved.len != 0 {
                        saved.archive_flags = ARCHIVE_PLAIN_ASCII | space_flags;
                    }
                }
                if bytes.last() == Some(&b' ') {
                    continue;
                }
                self.certify_plain_prefix(row, bytes.len() as u16, space_flags);
            }
        }
    }

    /// The repaint cache certifies the prefix even when it cannot
    /// certify the remainder of the row for history or selection.
    pub(crate) fn visible_ascii_prefix(&self, row: usize) -> &str {
        match self.ascii_repaints.slots.get(row) {
            Some(slot) if slot.len > 0 => AsciiRepaints::text(&self.cells.storage.text, slot),
            _ => "",
        }
    }

    #[inline]
    pub(crate) fn plain_archive(&self, row: usize) -> Option<PlainArchive<'_>> {
        let saved = self.ascii_repaints.slots.get(row)?;
        let len = usize::from(saved.len);
        if len == 0
            || saved.archive_flags == 0
            || (self.row_wrapped[row]
                && (len != self.cols
                    || self
                        .resized_wrap_boundaries
                        .get(row)
                        .is_some_and(Option::is_some)
                    || self.copy_padding.get(row).is_some_and(Option::is_some)
                    || self.fresh_copy_rows.get(row) == Some(&true)))
            || self.underline_colors.get(row).is_some_and(Option::is_some)
            || self.annotations.get(row).is_some_and(Option::is_some)
            || self.cols > usize::from(u16::MAX)
        {
            return None;
        }
        let text = AsciiRepaints::text(&self.cells.storage.text, saved);
        let bytes = text.as_bytes();
        debug_assert!(self[row][..len].iter().zip(bytes).all(|(cell, &ch)| {
            let mut expected = TerminalCell {
                character: char::from(ch),
                ..TerminalCell::DEFAULT
            };
            if ch == b' ' {
                if saved.track_spaces {
                    expected.flags.set_printed_space(true);
                } else {
                    expected.flags.mark_untracked_drawn_space();
                }
            }
            *cell == expected
        }));
        debug_assert!(self[row][len..]
            .iter()
            .all(|cell| *cell == TerminalCell::DEFAULT));
        Some(PlainArchive {
            text,
            cols: self.cols as u16,
            space_flags: saved.archive_flags & !ARCHIVE_PLAIN_ASCII,
            id: self.row_id(row),
            wrapped: self.row_wrapped[row],
        })
    }
}
