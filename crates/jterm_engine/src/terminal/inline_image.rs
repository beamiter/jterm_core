use super::{Terminal, VerticalMotion};
use crate::grid::WideContinuationProtection;
use std::sync::{Arc, Weak};

/// Identity allocated by the terminal that owns the grid. A client image ID
/// belongs to its protocol adapter and is never used as a cell identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InlineImageId(u64);

impl InlineImageId {
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Tightly packed, unassociated RGBA8 pixels owned by an immutable image.
#[derive(PartialEq, Eq)]
pub struct InlineRaster {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl std::fmt::Debug for InlineRaster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InlineRaster")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("byte_len", &self.rgba.len())
            .finish()
    }
}

impl InlineRaster {
    pub(crate) fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        let expected = usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?
            .checked_mul(4)?;
        (expected != 0 && rgba.len() == expected).then_some(Self {
            width,
            height,
            rgba,
        })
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
}

/// Resource retained by live, archived and published image rows.
#[derive(Debug, PartialEq, Eq)]
pub struct InlineImage {
    id: InlineImageId,
    columns: u16,
    rows: u16,
    raster: Option<Arc<InlineRaster>>,
    source_rect: Option<(u32, u32, u32, u32)>,
    cell_offset: (u32, u32),
    explicit_dimensions: (bool, bool),
    preserves_cells: bool,
}

impl InlineImage {
    pub(crate) fn preserves_cells(&self) -> bool {
        self.preserves_cells
    }

    pub fn id(&self) -> InlineImageId {
        self.id
    }

    pub fn columns(&self) -> u16 {
        self.columns
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }

    pub fn raster(&self) -> Option<&InlineRaster> {
        self.raster.as_deref()
    }

    /// Whether columns and rows were explicitly supplied by the image client.
    pub fn explicit_dimensions(&self) -> (bool, bool) {
        self.explicit_dimensions
    }

    /// Requested pixel inset within the first cell; views clamp to cell size.
    pub fn cell_offset(&self) -> (u32, u32) {
        self.cell_offset
    }

    /// Source pixel rectangle within the shared immutable raster.
    pub fn source_rect(&self) -> Option<(u32, u32, u32, u32)> {
        self.source_rect
    }

    /// Borrow backing independently for a view-native texture.
    pub fn shared_raster(&self) -> Option<Arc<InlineRaster>> {
        self.raster.clone()
    }
}

/// One row of an inline image, attached to its first physical column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InlineImageRow {
    pub image: InlineImageId,
    pub slice: u16,
}

/// Each live, archived or immutable frame annotation shares the resource's
/// lifetime. The raster store holds only a weak reference to this lease.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ImageAnnotation {
    image: Arc<InlineImage>,
    slice: u16,
}

impl ImageAnnotation {
    pub(crate) fn resource(&self) -> (&InlineImage, u16) {
        (&self.image, self.slice)
    }

    pub(crate) fn row(&self) -> InlineImageRow {
        InlineImageRow {
            image: self.image.id,
            slice: self.slice,
        }
    }
}

/// A primary-screen reservation checked against the live frame revision.
pub struct PreparedInlineImage {
    epoch: u64,
    revision: u64,
    column: usize,
    row: usize,
    columns: u16,
    rows: u16,
    moves_cursor: bool,
    graphics: bool,
    preserve_cells: bool,
}

/// Stable engine references that let a renderer retire its raster backing.
pub struct PlacedInlineImage {
    image: InlineImageId,
    lease: Weak<InlineImage>,
}

impl PlacedInlineImage {
    pub fn id(&self) -> InlineImageId {
        self.image
    }

    /// Old retained frames keep their image backing charged until release.
    pub fn is_retained(&self) -> bool {
        self.lease.strong_count() != 0
    }
}

impl Terminal {
    /// Validate the rectangle before an adapter acknowledges a display.
    /// Cursor coordinates are physical, zero-based, and supplied in (x, y)
    /// order. Restrict placement to the primary screen and to rows reached
    /// by ordinary line feeds.
    pub fn prepare_inline_image(
        &self,
        cursor: (usize, usize),
        columns: u16,
        rows: u16,
        moves_cursor: bool,
    ) -> Option<PreparedInlineImage> {
        self.prepare_image(cursor, columns, rows, moves_cursor, false)
    }

    pub(crate) fn prepare_graphics_placement(
        &self,
        cursor: (usize, usize),
        columns: u16,
        rows: u16,
        moves_cursor: bool,
    ) -> Option<PreparedInlineImage> {
        self.prepare_image(cursor, columns, rows, moves_cursor, true)
    }

    fn prepare_image(
        &self,
        cursor: (usize, usize),
        columns: u16,
        rows: u16,
        moves_cursor: bool,
        graphics: bool,
    ) -> Option<PreparedInlineImage> {
        if (!graphics && self.alternate_screen_active())
            || self.vt.screen.pending_wrap
            || cursor != (self.vt.screen.cursor_col, self.vt.screen.cursor_row)
            || columns == 0
            || rows == 0
            || cursor.0.checked_add(usize::from(columns))? > self.vt.screen.grid.cols()
            || usize::from(rows) > self.vt.screen.grid.rows()
            || ((graphics && !moves_cursor || cursor.1 > self.vt.screen.scroll_region_bottom)
                && cursor.1.checked_add(usize::from(rows))? > self.vt.screen.grid.rows())
        {
            return None;
        }
        self.next_inline_image_id.checked_add(1)?;
        self.revision.checked_add(1)?;
        Some(PreparedInlineImage {
            epoch: self.epoch.get(),
            revision: self.revision,
            column: cursor.0,
            row: cursor.1,
            columns,
            rows,
            moves_cursor,
            graphics,
            preserve_cells: false,
        })
    }

    // Named stationary views share the graphics plane only where its cell
    // anchors are representable. Preserve scalar/style cells underneath them.
    pub(crate) fn protect_graphics_placement(
        &self,
        mut prepared: PreparedInlineImage,
        named: bool,
        ignored: &[InlineImageId],
        protected: &[InlineImageId],
    ) -> Option<PreparedInlineImage> {
        let right = prepared.column + usize::from(prepared.columns);
        for row in prepared.row..prepared.row + usize::from(prepared.rows) {
            if named {
                let cell = self.vt.screen.grid.get(row, prepared.column);
                if cell.flags.wide() || cell.flags.wide_continuation() {
                    return None;
                }
            }
            let Some(annotations) = self.vt.screen.grid.row_annotations(row) else {
                continue;
            };
            if named && annotations.text(prepared.column).is_some() {
                return None;
            }
            for (column, image, _) in annotations.images() {
                if ignored.contains(&image.id()) {
                    continue;
                }
                if (named || protected.contains(&image.id()))
                    && column < right
                    && column + usize::from(image.columns()) > prepared.column
                {
                    return None;
                }
            }
        }
        prepared.preserve_cells = named;
        Some(prepared)
    }

    /// Reserve image rows without injecting output bytes or touching the
    /// shell's saved cursor register. A newer feed/resize voids the ticket.
    pub fn place_inline_image(
        &mut self,
        prepared: PreparedInlineImage,
    ) -> Option<PlacedInlineImage> {
        self.commit_inline_image(prepared, None, None, (0, 0), (true, true))
    }

    pub(crate) fn place_inline_raster(
        &mut self,
        prepared: PreparedInlineImage,
        raster: Arc<InlineRaster>,
        source_rect: Option<(u32, u32, u32, u32)>,
        cell_offset: (u32, u32),
        explicit_dimensions: (bool, bool),
    ) -> Option<PlacedInlineImage> {
        self.commit_inline_image(
            prepared,
            Some(raster),
            source_rect,
            cell_offset,
            explicit_dimensions,
        )
    }

    fn commit_inline_image(
        &mut self,
        prepared: PreparedInlineImage,
        raster: Option<Arc<InlineRaster>>,
        source_rect: Option<(u32, u32, u32, u32)>,
        cell_offset: (u32, u32),
        explicit_dimensions: (bool, bool),
    ) -> Option<PlacedInlineImage> {
        if prepared.epoch != self.epoch.get() || prepared.revision != self.revision {
            return None;
        }
        let cursor = (prepared.column, prepared.row);
        self.prepare_image(
            cursor,
            prepared.columns,
            prepared.rows,
            prepared.moves_cursor,
            prepared.graphics,
        )?;
        self.finish_grapheme();
        // Parser-driven placements run inside a feed, whose one revision
        // already covers every row write in byte order.
        if raster.is_none() {
            self.begin_revision(self.revision.checked_add(1)?);
        }
        self.next_inline_image_id = self.next_inline_image_id.checked_add(1)?;
        let image = InlineImageId(self.next_inline_image_id);
        let blank = self.vt.screen.create_blank_cell();
        let lease = Arc::new(InlineImage {
            id: image,
            columns: prepared.columns,
            rows: prepared.rows,
            raster,
            source_rect,
            cell_offset,
            explicit_dimensions,
            preserves_cells: prepared.preserve_cells,
        });
        let stationary = prepared.graphics && !prepared.moves_cursor;
        for slice in 0..prepared.rows {
            let row = if stationary {
                prepared.row + usize::from(slice)
            } else {
                self.vt.screen.cursor_row
            };
            let column = prepared.column;
            let grid = &mut self.vt.screen.grid;
            if !prepared.preserve_cells {
                grid.overwrite_graphic(
                    row,
                    column,
                    1,
                    blank,
                    blank,
                    WideContinuationProtection::FromLead,
                );
            }
            grid.set_image(
                row,
                column,
                ImageAnnotation {
                    image: Arc::clone(&lease),
                    slice,
                },
            );
            if !stationary && slice + 1 < prepared.rows {
                self.motion(VerticalMotion::LineFeed);
            }
        }
        if prepared.moves_cursor {
            self.vt.screen.cursor_col = (prepared.column + usize::from(prepared.columns))
                .min(self.vt.screen.grid.cols() - 1);
        } else {
            self.vt.screen.cursor_col = prepared.column;
            self.vt.screen.cursor_row = prepared.row;
        }
        Some(PlacedInlineImage {
            image,
            lease: Arc::downgrade(&lease),
        })
    }

    pub(crate) fn graphics_placement_is_visible(&self, id: InlineImageId) -> bool {
        (0..self.vt.screen.grid.rows()).any(|row| {
            self.vt
                .screen
                .grid
                .row_annotations(row)
                .is_some_and(|line| line.image_rows().any(|(_, image)| image.image == id))
        })
    }

    /// Remove selected IDs from the active plane and primary history.
    /// Named edits may select fully archived IDs as well as visible ones.
    pub(crate) fn remove_visible_graphics_images(&mut self, ids: &[InlineImageId]) {
        if ids.is_empty() {
            return;
        }
        for &id in ids {
            self.vt.screen.grid.remove_image(id);
        }
        if self.alternate_screen_active() {
            return;
        }
        let mut changed = false;
        for index in 0..self.history.len() {
            if !self.history[index].row_annotations().is_some_and(|line| {
                line.image_rows()
                    .any(|(_, image)| ids.contains(&image.image))
            }) {
                continue;
            }
            let mut row = self.history[index].clone();
            let before = row.retained_bytes();
            if row.remove_graphics_annotations(ids) {
                assert!(
                    row.retained_bytes() <= before,
                    "image cleanup cannot grow a history row"
                );
                self.history
                    .replace(index, row)
                    .expect("non-growing history replacement");
                changed = true;
            }
        }
        if changed {
            // HistoricalWindow also keys page reuse by the frame layout stamp.
            // A metadata-only edit must invalidate an already painted page.
            self.layout = self
                .layout
                .checked_add(1)
                .expect("terminal layout revision overflow");
            if let Ok(cache) = self.retained_layout.get_mut() {
                *cache = Default::default();
            }
        }
    }

    pub(crate) fn graphics_raster_has_history_reference(&self, raster: &InlineRaster) -> bool {
        !self.alternate_screen_active()
            && self.history.iter().any(|row| {
                row.row_annotations().is_some_and(|line| {
                    line.images().any(|(_, image, _)| {
                        image
                            .raster()
                            .is_some_and(|other| std::ptr::eq(other, raster))
                    })
                })
            })
    }

    pub(crate) fn remove_graphics_placement(&mut self, placement: &PlacedInlineImage) {
        self.vt.screen.grid.remove_image(placement.id());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Limits;

    const LIMITS: Limits = Limits {
        max_rows: 5,
        max_cols: 8,
        max_cells: 40,
    };

    #[test]
    fn publish_and_erase_image_rows_with_their_cell_delta() {
        let mut terminal = Terminal::new(5, 8).unwrap();
        terminal.feed(b"\x1b[2;3H").unwrap();
        let before = terminal.frame().unwrap();
        let prepared = terminal.prepare_inline_image((2, 1), 3, 2, true).unwrap();
        let image = terminal.place_inline_image(prepared).unwrap();
        let frame = terminal.frame().unwrap();
        assert_eq!(frame.cursor().paint_position(), (2, 5));
        for (row, slice) in [(1, 0), (2, 1)] {
            assert_eq!(
                frame.inline_image_rows(row).collect::<Vec<_>>(),
                [(
                    2,
                    InlineImageRow {
                        image: image.id(),
                        slice
                    }
                )]
            );
        }
        assert_eq!(
            before.apply(&before.delta_to(&frame).unwrap(), LIMITS),
            Ok(frame.clone())
        );

        terminal.feed(b"outside").unwrap();
        assert!(image.is_retained());
        terminal.feed(b"\x1b[2;3H\x1b[2X\x1b[3;3H ").unwrap();
        let erased = terminal.frame().unwrap();
        assert!(erased.inline_image_rows(1).next().is_none());
        assert!(erased.inline_image_rows(2).next().is_none());
        assert!(image.is_retained(), "a reader still owns the earlier frame");
        assert_eq!(
            frame.apply(&frame.delta_to(&erased).unwrap(), LIMITS),
            Ok(erased)
        );
        drop(frame);
        assert!(!image.is_retained());
    }

    #[test]
    fn image_slices_follow_rectangular_scroll_and_cell_edits() {
        let mut terminal = Terminal::new(5, 8).unwrap();
        terminal.feed(b"\x1b[2;1H").unwrap();
        let prepared = terminal.prepare_inline_image((0, 1), 1, 1, false).unwrap();
        let outside = terminal.place_inline_image(prepared).unwrap();
        terminal.feed(b"\x1b[2;3H").unwrap();
        let prepared = terminal.prepare_inline_image((2, 1), 3, 2, false).unwrap();
        let inside = terminal.place_inline_image(prepared).unwrap();
        terminal.feed(b"\x1b[?69h\x1b[3;6s\x1b[2;4r").unwrap();
        let history = terminal.history_extent();
        let mut readers = Vec::new();
        for (packet, column) in [
            (b"\x1b[S".as_slice(), Some(2)),
            (b"\x1b[2;3H\x1b[@", Some(3)),
            (b"\x1b[2;3H\x1b[P", Some(2)),
            (b"\x1b[2;3H\x1b[4X", None),
        ] {
            let before = terminal.frame().unwrap();
            terminal.feed(packet).unwrap();
            let after = terminal.frame().unwrap();
            let mut expected = vec![(
                0,
                InlineImageRow {
                    image: outside.id(),
                    slice: 0,
                },
            )];
            if let Some(column) = column {
                expected.push((
                    column,
                    InlineImageRow {
                        image: inside.id(),
                        slice: 1,
                    },
                ));
            }
            assert_eq!(after.inline_image_rows(1).collect::<Vec<_>>(), expected);
            assert!(after.inline_image_rows(2).next().is_none());
            assert!(after.inline_image_rows(3).next().is_none());
            assert_eq!(terminal.history_extent(), history);
            assert_eq!(
                before.apply(&before.delta_to(&after).unwrap(), LIMITS),
                Ok(after)
            );
            readers.push(before);
        }
        assert!(
            inside.is_retained(),
            "prior frames retain the moved image lease"
        );
        drop(readers);
        assert!(!inside.is_retained());
        assert!(
            outside.is_retained(),
            "the anchor outside the columns never moved"
        );
    }

    #[test]
    fn image_rows_follow_archive_reflow_and_expire_with_history() {
        let mut terminal = Terminal::new(3, 10).unwrap();
        terminal.feed(b"abcdefghij").unwrap();
        terminal.feed(b"xy").unwrap();
        let image = terminal.prepare_inline_image((2, 1), 2, 1, false).unwrap();
        let image = terminal.place_inline_image(image).unwrap();
        terminal.feed(b"\r\n\r\n\r\n").unwrap();
        assert!(image.is_retained());
        terminal.resize(3, 8).unwrap();
        let layout = terminal.history_layout().unwrap();
        let page = terminal
            .projected_history_page(&layout, 0, layout.len())
            .unwrap();
        let visible = (0..page.row_count)
            .flat_map(|row| {
                page.inline_image_rows(row)
                    .map(move |(column, image)| (row, column, image))
            })
            .collect::<Vec<_>>();
        assert_eq!(
            visible,
            [(
                1,
                4,
                InlineImageRow {
                    image: image.id(),
                    slice: 0
                }
            )]
        );
        drop(page);
        terminal.feed(b"\x1b[3J").unwrap();
        terminal.frame().unwrap();
        assert!(!image.is_retained());
    }

    #[test]
    fn only_current_primary_cursor_can_commit_and_no_move_preserves_decsc() {
        let mut terminal = Terminal::new(4, 8).unwrap();
        terminal.feed(b"\x1b[4;7H\x1b7\x1b[2;2H").unwrap();
        let stale = terminal.prepare_inline_image((1, 1), 1, 2, false).unwrap();
        terminal.feed(b"\x1b[31m").unwrap();
        assert!(terminal.place_inline_image(stale).is_none());
        let reservation = terminal.prepare_inline_image((1, 1), 1, 2, false).unwrap();
        terminal.place_inline_image(reservation).unwrap();
        assert_eq!(terminal.frame().unwrap().cursor().paint_position(), (1, 1));
        terminal.feed(b"\x1b8").unwrap();
        assert_eq!(terminal.frame().unwrap().cursor().paint_position(), (3, 6));

        terminal.feed(b"\x1b[?1049h").unwrap();
        assert!(terminal.prepare_inline_image((0, 0), 1, 1, true).is_none());
    }
}

#[cfg(test)]
mod scalar_overlay_validation {
    use super::*;
    use crate::row_annotations::RowAnnotations;
    #[test]
    fn only_flagged_scalar_image_anchors_accept_nonblank_cells() {
        let t = Terminal::new(2, 4).unwrap();
        let base = *t.vt.screen.grid.get(0, 0);
        for preserve in [false, true] {
            let image = Arc::new(InlineImage {
                id: InlineImageId(1),
                columns: 1,
                rows: 1,
                raster: Some(Arc::new(
                    InlineRaster::new(1, 1, vec![1, 2, 3, 255]).unwrap(),
                )),
                source_rect: Some((0, 0, 1, 1)),
                cell_offset: (0, 0),
                explicit_dimensions: (true, true),
                preserves_cells: preserve,
            });
            let mut annotations = RowAnnotations::default();
            annotations.set_image(0, ImageAnnotation { image, slice: 0 });
            let mut cell = base;
            cell.character = 'A';
            assert_eq!(annotations.valid_for(&[cell]), preserve);
            cell.character = ' ';
            assert!(annotations.valid_for(&[cell]));
            cell.flags.set_wide(true);
            assert!(!annotations.valid_for(&[cell]));
            cell.flags.set_wide(false);
            cell.flags.set_wide_continuation(true);
            assert!(!annotations.valid_for(&[cell]));
        }
    }
}
