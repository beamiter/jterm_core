//! A wide scalar in the last free cell may turn out to be narrow. Undo
//! only an early wrap to an adjacent live row, never a scroll or a pending
//! wrap caused by the preceding character.
use super::*;
use crate::graphic_write::GraphicStep;
use crate::grid::{PrintCheckpoint, WrapCheckpoint};
use crate::native_terminal::{NativeEffect, NativeTerminalHost};

pub(crate) struct EarlyWrap {
    row: usize,
    cols: usize,
    ids: [RawRowId; 2],
    revision: u64,
    wrap: WrapCheckpoint,
    source: PrintCheckpoint,
    target: PrintCheckpoint,
    before: PrintCheckpoint,
    target_wrapped: bool,
    placed: bool,
}

impl EarlyWrap {
    pub(crate) fn capture<H: NativeTerminalHost>(host: &mut H) -> Option<Box<Self>> {
        let vt = host.native_terminal();
        let screen = &vt.screen;
        let grid = &screen.grid;
        let row = screen.cursor_row;
        let cols = grid.cols();
        if screen.cursor_col + 1 != cols
            || !(2..=4096).contains(&cols)
            || screen.pending_wrap
            || screen.insert_mode
            || screen.use_alt_buffer
            || screen.has_partial_horizontal_margins()
            || !vt.protocol.modes().contains(&7)
            || screen.wrap_target() != (row + 1, false)
        {
            return None;
        }
        let ids = [grid.raw_row_id(row)?, grid.raw_row_id(row + 1)?];
        // Don't split a preexisting wide pair or erase an adjacent head.
        for (r, c) in [(row, cols - 1), (row + 1, 0), (row + 1, 1)] {
            let flags = grid.get(r, c).flags;
            if flags.wide() || flags.wide_continuation() {
                return None;
            }
        }
        if !ids.iter().all(|id| id.is_tracked()) || !host.permits_frost_edge_growth(ids[0]) {
            return None;
        }
        let grid = &host.native_terminal().screen.grid;
        Some(Box::new(Self {
            row,
            cols,
            ids,
            revision: grid.identity_revision(),
            wrap: grid.checkpoint_wrap(row),
            source: grid.checkpoint_print(row, 0, cols, false),
            target: grid.checkpoint_print(row + 1, 0, cols, false),
            before: grid.checkpoint_print(row + 1, 0, 2, false),
            target_wrapped: grid.row_wrapped[row + 1],
            placed: false,
        }))
    }

    fn intact(&self, screen: &ScreenState) -> bool {
        let grid = &screen.grid;
        !screen.insert_mode
            && !screen.use_alt_buffer
            && !screen.has_partial_horizontal_margins()
            && grid.cols() == self.cols
            && grid.identity_revision() == self.revision
            && screen.cursor_row == self.row + 1
            && grid.raw_row_id(self.row) == Some(self.ids[0])
            && grid.raw_row_id(self.row + 1) == Some(self.ids[1])
            && grid.row_wrapped[self.row]
            && grid.row_wrapped[self.row + 1] == self.target_wrapped
            && grid.print_checkpoint_matches(self.row, &self.source)
            && grid.print_checkpoint_matches(self.row + 1, &self.target)
    }

    // A host can change either row during Wrap, ObserveIdle or Written.
    // Validate the target before overwrite and seal it before publishing.
    #[inline]
    pub(crate) fn dispatch<H: NativeTerminalHost>(
        state: &mut Option<Box<Self>>,
        host: &mut H,
        effect: GraphicStep,
    ) {
        if state.is_none() {
            return host.native_effect(NativeEffect::Graphic(effect));
        }
        Self::dispatch_checked(state, host, effect)
    }

    #[cold]
    fn dispatch_checked<H: NativeTerminalHost>(
        state: &mut Option<Box<Self>>,
        host: &mut H,
        effect: GraphicStep,
    ) {
        let wrapped = matches!(effect, GraphicStep::Wrap);
        let cursor = if wrapped {
            None
        } else {
            let s = &host.native_terminal().screen;
            Some((s.cursor_row, s.cursor_col, s.pending_wrap))
        };
        if let (Some(saved), GraphicStep::Written { mutation, .. }) = (state.as_mut(), &effect) {
            if mutation.row_id != saved.ids[1]
                || mutation.printed != Some(0..2)
                || mutation.changed != (0..2)
            {
                *state = None;
            } else {
                saved.target = host.native_terminal().screen.grid.checkpoint_print(
                    saved.row + 1,
                    0,
                    saved.cols,
                    false,
                );
                saved.placed = true;
            }
        }
        host.native_effect(NativeEffect::Graphic(effect));
        if let Some(saved) = state {
            let screen = &host.native_terminal().screen;
            if wrapped {
                // Wrap may mark the former last column as a copy gap.
                screen.grid.accept_wrap_margin(saved.row, &mut saved.source);
            }
            if !saved.intact(screen)
                || cursor.is_some_and(|before| {
                    before != (screen.cursor_row, screen.cursor_col, screen.pending_wrap)
                })
                || (!saved.placed && (screen.cursor_col != 0 || screen.pending_wrap))
            {
                *state = None;
            }
        }
    }
}

impl NativeGraphemeInput {
    /// The caller has just admitted this extension against the live anchor.
    pub(crate) fn contract_early_wrap<H: NativeTerminalHost>(
        &mut self,
        host: &mut H,
        scope: NonZeroU64,
        extension: &Extension,
        profile: GraphicProfile,
    ) -> Result<bool, AdmissionError> {
        let Some(saved) = self.early_wrap.take() else {
            return Ok(false);
        };
        if !saved.placed || !host.permits_frost_edge_growth(saved.ids[1]) {
            return Ok(false);
        }
        let vt = host.native_terminal();
        let screen = &mut vt.screen;
        if !vt.protocol.modes().contains(&7) || !saved.intact(screen) {
            return Ok(false);
        }
        let column = saved.cols - 1;
        if screen.grid.row_annotations(saved.row).is_some_and(|line| {
            !line.can_store_after_displacing(column..column + 1, extension.text.len())
        }) {
            return Err(AdmissionError::AnnotationBudget);
        }
        let head = self
            .active
            .as_ref()
            .ok_or(AdmissionError::StaleAnchor)?
            .cells[0]
            .character;
        screen.grid.restore_print(saved.row + 1, saved.before);
        screen.grid.restore_wrap(saved.wrap);
        screen.cursor_row = saved.row;
        screen.cursor_col = column;
        screen.pending_wrap = false;
        let mutation = self.finish_contracted_head(scope, screen, extension, true, profile, head);
        // Only the replacement head owns output. The former wide footprint
        // is damaged too, but its restored cells do not belong to this write.
        host.native_effect(NativeEffect::Graphic(GraphicStep::Composed(RowMutation {
            row: saved.row + 1,
            row_id: saved.ids[1],
            changed: 0..2,
            printed: None,
        })));
        // A callback may have replaced the VT. Never publish a mutation
        // against a different owner, and never rewind a completed edit.
        if !self
            .active
            .as_ref()
            .is_some_and(|a| a.valid(scope, &host.native_terminal().screen))
        {
            self.invalidate();
            return Err(AdmissionError::StaleAnchor);
        }
        host.native_effect(NativeEffect::Graphic(GraphicStep::Written {
            mutation,
            columns: column..column + 1,
        }));
        Ok(true)
    }
}
