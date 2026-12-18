//! The terminal owns whole source rows. Keep the fractional part in the
//! presentation layer; only a row crossing needs a new runtime projection.
use super::*;
use gtk4::subclass::prelude::*;
use jterm_runtime::transcript_canvas::CanvasMotion;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct HistoryClip {
        pub(super) geometry: Cell<(i32, f32)>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for HistoryClip {
        const NAME: &'static str = "JtermHistoryClip";
        type Type = super::HistoryClip;
        type ParentType = gtk4::Widget;
    }

    impl ObjectImpl for HistoryClip {
        fn dispose(&self) {
            if let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for HistoryClip {
        fn measure(&self, direction: gtk4::Orientation, size: i32) -> (i32, i32, i32, i32) {
            self.obj()
                .first_child()
                .map_or((0, 0, -1, -1), |child| child.measure(direction, size))
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(child) = self.obj().first_child() {
                let (extra, offset) = self.geometry.get();
                // Allocate text, selections and image overlays in one coordinate
                // system. GTK inverts this same transform when routing input.
                let transform = (offset != 0.0).then(|| {
                    gtk4::gsk::Transform::new().translate(&graphene::Point::new(0.0, -offset))
                });
                child.allocate(width, height.saturating_add(extra), baseline, transform);
            }
        }

        fn snapshot(&self, snapshot: &gtk4::Snapshot) {
            let widget = self.obj();
            if let Some(child) = widget.first_child() {
                widget.snapshot_child(&child, snapshot);
            }
        }
    }
}

glib::wrapper! {
    pub struct HistoryClip(ObjectSubclass<imp::HistoryClip>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl HistoryClip {
    pub(super) fn new(child: &gtk4::Overlay) -> Self {
        let clip: Self = glib::Object::builder()
            .property("hexpand", true)
            .property("vexpand", true)
            .property("overflow", gtk4::Overflow::Hidden)
            .build();
        child.set_parent(&clip);
        clip
    }

    fn present(&self, stride: i32, fraction: f64) {
        let geometry = (stride, (fraction * f64::from(stride)) as f32);
        if self.imp().geometry.replace(geometry) != geometry {
            self.queue_allocate();
        }
    }
}

/// Position is in rows relative to the current *requested source anchor*.
/// A buffer trim or an append may change that anchor's absolute index. Neither
/// should move a reader or throw away an in-flight wheel destination.
#[derive(Default)]
pub(super) struct ScrollMotion {
    motion: CanvasMotion,
    last_us: Option<i64>,
}

impl ScrollMotion {
    fn update(
        &mut self,
        row: usize,
        total: usize,
        now: i64,
        input: Option<(f64, bool)>,
        reduced: bool,
    ) -> i64 {
        let lo = -(row as f64);
        let hi = total.saturating_sub(row) as f64;
        let motion = &mut self.motion;
        motion.set_bounds(lo, hi);
        motion.set_reduced_motion(reduced);
        let mut integrated_until = now;
        if let Some(last) = self.last_us {
            motion.advance(now.saturating_sub(last).max(0) as f64 / 1_000_000.0);
            integrated_until = now.max(last);
        }
        if let Some((amount, direct)) = input {
            if direct {
                motion.jump_to(motion.position() + amount);
            } else {
                let starting = !motion.is_animating();
                motion.scroll_by(amount);
                // A fresh gesture should move on the input frame, including
                // when starting from history. Account for that advance once
                // even if a GTK frame or another notch arrives immediately.
                if starting && motion.is_animating() {
                    const INITIAL_US: i64 = 8_333;
                    motion.advance(INITIAL_US as f64 / 1_000_000.0);
                    integrated_until = now.saturating_add(INITIAL_US);
                }
            }
        }
        self.last_us = motion.is_animating().then_some(integrated_until);
        let whole = motion.position().floor();
        motion.rebase(lo - whole, hi - whole, -whole);
        whole as i64
    }

    pub(super) fn fraction(&self) -> f64 {
        self.motion.position()
    }

    pub(super) fn seek_fraction(&mut self, fraction: f64) {
        self.last_us = None;
        self.motion = CanvasMotion::new(fraction);
    }

    pub(super) fn cancel(&mut self) {
        self.last_us = None;
        self.motion.cancel();
    }
}

impl<P: Pty> TerminalPane<P> {
    pub(super) fn present_offset(&self, history: bool) {
        if let Some(clip) = self.viewport.upgrade() {
            let stride = if history {
                self.view.text_grid_metrics().3.max(1)
            } else {
                0
            };
            clip.present(stride, self.motion.borrow().fraction());
        }
    }

    pub(super) fn advance_canvas(&self, now: i64, input: Option<(f64, bool)>) -> bool {
        if !self.view_attached.get()
            || !self.view.widget.is_mapped()
            || (input.is_none() && self.has_selection())
        {
            self.motion.borrow_mut().cancel();
            return false;
        }
        let current = self.scroll_top.get();
        let (next, animated, fraction) = {
            let rail = self.history_rail.borrow();
            let row = rail.row_of(current);
            let mut state = self.motion.borrow_mut();
            let delta = state.update(
                row,
                rail.len(),
                now,
                input,
                !self.view.widget.settings().is_gtk_enable_animations(),
            );
            (
                rail.scroll(current, delta),
                state.motion.is_animating(),
                state.fraction(),
            )
        };
        if current != next {
            self.request_scroll_top(next);
            // The clock's normal update can precede this tick. A local
            // projection is already available, so publish it in this frame.
            // Runtime actors still wake us when the requested window arrives.
            if input.is_none() && matches!(&self.backend, Backend::Host { .. }) {
                self.paint();
            }
        } else if let Some((_, Some(top))) = self.painted_source.get() {
            // A pending new window must move with its own data, never with
            // a fractional offset belonging to the previous source row.
            if self.history_rail.borrow().row_of(next) == top {
                self.present_offset(true);
                self.scroll_update.set(true);
                self.scrollback.set_value(top as f64 + fraction);
                self.scroll_update.set(false);
            }
        }
        animated
    }

    pub(super) fn wheel_canvas(self: &Rc<Self>, dy: f64, direct: bool) {
        let delta = if direct {
            dy / f64::from(self.view.text_grid_metrics().3.max(1))
        } else {
            dy * 3.0
        };
        if !delta.is_finite() || delta == 0.0 {
            return;
        }
        self.clear_selection();
        if !self.advance_canvas(glib::monotonic_time(), Some((delta, direct)))
            || self.ticking.replace(true)
        {
            return;
        }
        let weak = Rc::downgrade(self);
        self.view.widget.add_tick_callback(move |_, _| {
            let Some(pane) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if pane.motion.borrow().last_us.is_some()
                && pane.advance_canvas(glib::monotonic_time(), None)
            {
                glib::ControlFlow::Continue
            } else {
                pane.ticking.set(false);
                glib::ControlFlow::Break
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precision_claims_a_fractional_row_and_does_not_round_back() {
        let mut state = ScrollMotion::default();
        assert_eq!(state.update(25, 25, 0, Some((-0.015625, true)), false), -1);
        assert_eq!(state.fraction(), 0.984375);
        assert_eq!(state.update(24, 50, 20_000, None, false), 0);
        assert_eq!(state.fraction(), 0.984375);
        assert_eq!(
            state.update(24, 50, 21_000, Some((0.015625, true)), false),
            1
        );
        assert_eq!(state.fraction(), 0.0);
    }

    #[test]
    fn wheel_crosses_three_rows_once_and_drains() {
        for hz in [60, 120, 144, 240] {
            let mut state = ScrollMotion::default();
            let mut row = 30;
            for i in 0..=hz {
                let delta = state.update(
                    row,
                    30,
                    i * 1_000_000 / hz,
                    (i == 0).then_some((-3.0, false)),
                    false,
                );
                row = row.saturating_add_signed(delta as isize);
                assert!((0.0..1.0).contains(&state.fraction()));
                assert!((27..=30).contains(&row));
            }
            assert_eq!(row, 27);
            assert_eq!(state.fraction(), 0.0);
            assert_eq!(state.last_us, None);
        }
    }

    #[test]
    fn first_notch_moves_on_input_and_coalesced_ticks_dont_double_count() {
        for (start, amount) in [(30, -3.0), (12, -3.0), (12, 3.0)] {
            let mut state = ScrollMotion::default();
            let mut row: usize = start;
            let now = 2_000_000;
            let whole = state.update(row, 30, now, Some((amount, false)), false);
            row = row.saturating_add_signed(whole as isize);
            let initial = row as f64 + state.fraction();
            assert!((initial - start as f64) * amount.signum() > 0.05);
            for dt in [0, 4_000, 8_000] {
                assert_eq!(state.update(row, 30, now + dt, None, false), 0);
                assert_eq!(row as f64 + state.fraction(), initial);
            }
            let mut reference = CanvasMotion::new(start as f64);
            reference.scroll_by(amount);
            let delta = state.update(row, 30, now + 16_667, None, false);
            row = row.saturating_add_signed(delta as isize);
            assert!((row as f64 + state.fraction() - reference.advance(0.016667)).abs() < 1e-9);
        }
    }

    #[test]
    fn wheel_reversal_and_precision_retire_previous_destination() {
        let mut state = ScrollMotion::default();
        state.update(10, 20, 0, Some((-3.0, false)), false);
        let delta = state.update(10, 20, 40_000, Some((3.0, false)), false);
        let row = 10_usize.saturating_add_signed(delta as isize);
        let fraction = state.fraction();
        assert!(state.motion.target() > fraction);
        state.update(row, 20, 40_000, Some((-0.001, true)), false);
        assert!((state.fraction() - (fraction - 0.001)).abs() < 1e-9);
        assert_eq!(state.last_us, None);
        assert_eq!(state.update(row, 20, 60_000, Some((3.0, false)), true), 3);
        assert_eq!(state.last_us, None);
    }
}
