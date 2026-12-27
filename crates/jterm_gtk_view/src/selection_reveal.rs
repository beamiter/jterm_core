//! Keep a selected history card visible across deferred GTK layout.

use gtk4::glib;
use gtk4::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

// The viewport can grow while the card changes from a placeholder to real
// output. Preserve a little breathing room only when the card still fits.
fn scroll_delta_to_reveal(top: f64, bottom: f64, page: f64, padding: f64) -> f64 {
    if page <= 0.0 {
        return 0.0;
    }
    let height = bottom - top;
    let padding = padding.clamp(0.0, page / 4.0);
    let delta = if height > page {
        // Keep the command header on screen for oversized output.
        top - padding
    } else {
        let inset = padding.min((page - height) / 2.0);
        if top < inset {
            top - inset
        } else if bottom > page - inset {
            bottom - (page - inset)
        } else {
            0.0
        }
    };
    if delta.abs() <= 0.5 {
        0.0
    } else {
        delta
    }
}

fn reveal_target(current: f64, top: f64, height: f64, range: [f64; 3], padding: f64) -> f64 {
    let [lower, upper, page] = range;
    let delta = scroll_delta_to_reveal(top, top + height, page, padding);
    (current + delta).clamp(lower, (upper - page).max(lower))
}

#[derive(Debug, PartialEq)]
enum SelectedCardScrollStep {
    Wait,
    Adjust(f64),
    Converged,
    Aborted,
}

/// A tick runs before layout. Skip its first sample, then require unchanged
/// allocated geometry on distinct frames after the last correction. The cap
/// aborts unsettled work; reaching it is never evidence of convergence.
struct SelectedCardScrollSettle {
    last_frame: Option<i64>,
    frames: u8,
    quiet_frames: u8,
    last_geometry: Option<[f64; 5]>,
    expected_value: f64,
    padding: f64,
}

impl SelectedCardScrollSettle {
    fn new(current: f64, padding: f64) -> Self {
        Self {
            last_frame: None,
            frames: 0,
            quiet_frames: 0,
            last_geometry: None,
            expected_value: current,
            padding,
        }
    }

    fn step(
        &mut self,
        frame: i64,
        current: f64,
        bounds: Option<(f64, f64)>,
        range: [f64; 3],
    ) -> SelectedCardScrollStep {
        let [lower, upper, page] = range;
        if !current.is_finite()
            || !range.iter().all(|v| v.is_finite())
            || upper < lower
            || page < 0.0
        {
            return SelectedCardScrollStep::Aborted;
        }
        let expected = self.expected_value.clamp(lower, (upper - page).max(lower));
        // Respect a wheel, scrollbar, or other navigation after this request.
        // Even a fractional gesture takes precedence. The half-pixel
        // tolerance used for rounding rectangle edges does not apply here.
        if (current - expected).abs() > 1.0e-7 {
            return SelectedCardScrollStep::Aborted;
        }
        // A legitimate live-range clamp becomes the baseline even when this
        // frame has no usable allocation yet. Later range growth must not turn
        // that accepted clamp into apparent user scrolling.
        self.expected_value = expected;
        if self.last_frame == Some(frame) {
            return SelectedCardScrollStep::Wait;
        }
        let first_frame = self.last_frame.replace(frame).is_none();
        self.frames += 1;
        if self.frames > 12 {
            return SelectedCardScrollStep::Aborted;
        }
        if first_frame {
            return SelectedCardScrollStep::Wait;
        }
        let Some((top, height)) = bounds.filter(|&(top, height)| {
            top.is_finite() && height.is_finite() && height > 0.0 && page > 0.0
        }) else {
            self.quiet_frames = 0;
            self.last_geometry = None;
            return SelectedCardScrollStep::Wait;
        };
        let geometry = [top, height, lower, upper, page];
        let target = reveal_target(current, top, height, range, self.padding);
        let unchanged = self.last_geometry.replace(geometry) == Some(geometry);
        self.expected_value = target;
        if target != current {
            self.quiet_frames = 0;
            return SelectedCardScrollStep::Adjust(target);
        }
        let revealed = if height > page {
            top >= -0.5 && top <= self.padding.clamp(0.0, page / 4.0) + 0.5
        } else {
            top >= -0.5 && top + height <= page + 0.5
        };
        // A clamped no-op can still leave the card clipped while `upper` is
        // stale. Stable numbers alone are not a successful reveal.
        if !revealed {
            self.quiet_frames = 0;
            return SelectedCardScrollStep::Wait;
        }
        self.quiet_frames = if unchanged { self.quiet_frames + 1 } else { 0 };
        if self.quiet_frames >= 2 {
            SelectedCardScrollStep::Converged
        } else {
            SelectedCardScrollStep::Wait
        }
    }
}

/// Reveal the active edge of a history selection after its layout settles.
///
/// The caller marks the card with `block-selection-active` and advances
/// `generation` when the active edge changes. Requests hold neither the
/// card nor its generation alive. Unmapping the scroller, reusing a card,
/// or moving the scrollbar cancels the outstanding correction.
///
/// `padding_px` is a preferred vertical inset, reduced to keep the whole
/// card visible when it fits. A taller card keeps its command header visible.
pub fn reveal_selected_card(
    scroll: &gtk4::ScrolledWindow,
    card: &impl IsA<gtk4::Widget>,
    generation: &Rc<Cell<u64>>,
    padding_px: f64,
) {
    if !scroll.is_mapped() {
        return;
    }
    let card: &gtk4::Widget = card.as_ref();
    let widget = card.downgrade();
    let requested_generation = generation.get();
    let generation = Rc::downgrade(generation);
    let settle = RefCell::new(SelectedCardScrollSettle::new(
        scroll.vadjustment().value(),
        padding_px.max(0.0),
    ));
    let tick_id: Rc<RefCell<Option<gtk4::TickCallbackId>>> = Rc::new(RefCell::new(None));
    let unmap_id: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::new(RefCell::new(None));
    let tick_for_unmap = tick_id.clone();
    let unmap_for_unmap = unmap_id.clone();
    *unmap_id.borrow_mut() = Some(scroll.connect_unmap(move |scroll| {
        if let Some(id) = tick_for_unmap.borrow_mut().take() {
            id.remove();
        }
        if let Some(id) = unmap_for_unmap.borrow_mut().take() {
            scroll.disconnect(id);
        }
    }));
    let tick_for_callback = tick_id.clone();
    let id = scroll.add_tick_callback(move |scroll, clock| {
        let finish = || {
            tick_for_callback.borrow_mut().take();
            if let Some(id) = unmap_id.borrow_mut().take() {
                scroll.disconnect(id);
            }
            glib::ControlFlow::Break
        };
        // A pooled widget can outlive the card that requested this reveal.
        let (Some(widget), Some(generation)) = (widget.upgrade(), generation.upgrade()) else {
            return finish();
        };
        if !scroll.is_mapped()
            || generation.get() != requested_generation
            || !widget.has_css_class("block-selection-active")
            || !widget.is_ancestor(scroll)
        {
            return finish();
        }
        let adj = scroll.vadjustment();
        let bounds = widget
            .compute_bounds(scroll)
            .map(|bounds| (f64::from(bounds.y()), f64::from(bounds.height())));
        let step = settle.borrow_mut().step(
            clock.frame_counter(),
            adj.value(),
            bounds,
            [adj.lower(), adj.upper(), adj.page_size()],
        );
        match step {
            SelectedCardScrollStep::Adjust(target) => adj.set_value(target),
            SelectedCardScrollStep::Converged | SelectedCardScrollStep::Aborted => return finish(),
            SelectedCardScrollStep::Wait => {}
        }
        // Ticks are Update-phase callbacks, not an allocation guarantee. Queue
        // layout explicitly; the next distinct frame can verify its result.
        scroll.queue_allocate();
        glib::ControlFlow::Continue
    });
    *tick_id.borrow_mut() = Some(id);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scroll_value_for_viewport_rect(
        current: f64,
        top: f64,
        height: f64,
        lower: f64,
        upper: f64,
        page: f64,
    ) -> f64 {
        reveal_target(current, top, height, [lower, upper, page], 0.0)
    }

    #[test]
    fn selected_card_scroll_keeps_fully_visible_cards_stationary() {
        for (top, height) in [(100.0, 72.0), (0.0, 72.0), (528.0, 72.0), (0.0, 600.0)] {
            assert_eq!(
                scroll_value_for_viewport_rect(1000.0, top, height, 0.0, 3000.0, 600.0),
                1000.0,
                "top={top}, height={height}",
            );
        }
    }

    #[test]
    fn selected_card_scroll_reveals_only_the_clipped_edge() {
        for (top, height, expected) in [
            (-20.0, 72.0, 980.0),
            (-100.0, 72.0, 900.0),
            (550.0, 72.0, 1022.0),
            (650.0, 72.0, 1122.0),
            (-20.0, 600.0, 980.0),
            (20.0, 600.0, 1020.0),
        ] {
            assert_eq!(
                scroll_value_for_viewport_rect(1000.0, top, height, 0.0, 3000.0, 600.0),
                expected,
                "top={top}, height={height}",
            );
        }
    }

    #[test]
    fn selected_card_scroll_tolerates_half_pixel_edge_rounding() {
        for (top, expected) in [
            (-0.49, 1000.0),
            (-0.5, 1000.0),
            (-0.51, 999.49),
            (528.49, 1000.0),
            (528.5, 1000.0),
            (528.51, 1000.51),
        ] {
            let target = scroll_value_for_viewport_rect(1000.0, top, 72.0, 0.0, 3000.0, 600.0);
            assert!(
                (target - expected).abs() < 1e-9,
                "top={top}, target={target}"
            );
        }
    }

    #[test]
    fn selected_card_scroll_keeps_oversized_card_headers_visible() {
        for (top, expected) in [
            (-900.0, 100.0),
            (-100.0, 900.0),
            (-0.51, 999.49),
            (-0.5, 1000.0),
            (0.0, 1000.0),
            (0.5, 1000.0),
            (0.51, 1000.51),
            (100.0, 1100.0),
            (650.0, 1650.0),
        ] {
            let target = scroll_value_for_viewport_rect(1000.0, top, 800.0, 0.0, 3000.0, 600.0);
            assert!(
                (target - expected).abs() < 1e-9,
                "top={top}, target={target}"
            );
            let next_top = top - (target - 1000.0);
            assert_eq!(
                scroll_value_for_viewport_rect(target, next_top, 800.0, 0.0, 3000.0, 600.0),
                target,
                "oversized card must not oscillate between its top and bottom",
            );
        }
    }

    #[test]
    fn selected_card_scroll_clamps_to_live_adjustment_bounds() {
        for (current, top, height, lower, upper, page, expected) in [
            (100.0, -200.0, 72.0, 20.0, 1000.0, 200.0, 20.0),
            (700.0, 200.0, 72.0, 20.0, 1000.0, 200.0, 772.0),
            (700.0, 500.0, 72.0, 20.0, 1000.0, 200.0, 800.0),
            (100.0, -200.0, 800.0, 20.0, 1000.0, 200.0, 20.0),
            (700.0, 500.0, 800.0, 20.0, 1000.0, 200.0, 800.0),
            (20.0, 10.0, 72.0, 20.0, 100.0, 200.0, 20.0),
            (20.0, -10.0, 72.0, 20.0, 10.0, 200.0, 20.0),
            (100.0, 40.0, 72.0, 20.0, 1000.0, 0.0, 100.0),
        ] {
            assert_eq!(
                scroll_value_for_viewport_rect(current, top, height, lower, upper, page),
                expected,
            );
        }
    }

    #[test]
    fn selected_card_scroll_is_minimal_bounded_and_idempotent() {
        for page in [1.0, 72.0, 200.0, 600.0] {
            for height in [0.0, 1.0, 72.0, 200.0, 600.0, 800.0] {
                for current in [20.0, 100.0, 1000.0, 2400.0] {
                    for top in [-1200.0, -100.0, -0.5, 0.0, 0.5, 100.0, 550.0, 1200.0] {
                        let target = scroll_value_for_viewport_rect(
                            current, top, height, 20.0, 3000.0, page,
                        );
                        assert!((20.0..=3000.0 - page).contains(&target));
                        let next_top = top - (target - current);
                        assert_eq!(
                            scroll_value_for_viewport_rect(
                                target, next_top, height, 20.0, 3000.0, page,
                            ),
                            target,
                            "page={page}, height={height}, current={current}, top={top}",
                        );
                        if height <= page {
                            // Feasible adjustments are [card_bottom - page, card_top].
                            // Outside the half-pixel tolerance, the nearest point is
                            // the unique minimum movement that reveals the whole card.
                            let visible = top >= -0.5 && top + height <= page + 0.5;
                            let nearest = if visible {
                                current
                            } else {
                                current.clamp(current + top + height - page, current + top)
                            };
                            assert_eq!(target, nearest.clamp(20.0, 3000.0 - page));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn selected_card_settle_waits_for_layout_and_verifies_the_corrected_rectangle() {
        use SelectedCardScrollStep::{Adjust, Converged, Wait};
        let mut settle = SelectedCardScrollSettle::new(1000.0, 0.0);
        let range = [0.0, 3000.0, 600.0];
        assert_eq!(settle.step(10, 1000.0, Some((528.0, 72.0)), range), Wait);
        // Selection reveals a review shelf in the layout after the first tick.
        assert_eq!(
            settle.step(11, 1000.0, Some((528.0, 116.0)), range),
            Adjust(1044.0)
        );
        // Another callback in the SAME frame still sees the old allocation.
        assert_eq!(settle.step(11, 1044.0, Some((528.0, 116.0)), range), Wait);
        assert_eq!(settle.step(12, 1044.0, Some((484.0, 116.0)), range), Wait);
        assert_eq!(settle.step(13, 1044.0, Some((484.0, 116.0)), range), Wait);
        assert_eq!(
            settle.step(14, 1044.0, Some((484.0, 116.0)), range),
            Converged
        );
    }

    #[test]
    fn selected_card_settle_rechecks_height_changes_after_a_scroll() {
        use SelectedCardScrollStep::{Adjust, Converged, Wait};
        let mut settle = SelectedCardScrollSettle::new(1000.0, 0.0);
        let range = [0.0, 3000.0, 600.0];
        assert_eq!(settle.step(1, 1000.0, Some((550.0, 72.0)), range), Wait);
        assert_eq!(
            settle.step(2, 1000.0, Some((550.0, 72.0)), range),
            Adjust(1022.0)
        );
        // Realization triggered by scrolling grows the card on the next layout.
        assert_eq!(
            settle.step(3, 1022.0, Some((528.0, 116.0)), range),
            Adjust(1066.0)
        );
        assert_eq!(settle.step(4, 1066.0, Some((484.0, 116.0)), range), Wait);
        assert_eq!(settle.step(5, 1066.0, Some((484.0, 116.0)), range), Wait);
        assert_eq!(
            settle.step(6, 1066.0, Some((484.0, 116.0)), range),
            Converged
        );
    }

    #[test]
    fn selected_card_settle_yields_to_external_scroll_but_accepts_live_clamping() {
        use SelectedCardScrollStep::{Aborted, Wait};
        let mut settle = SelectedCardScrollSettle::new(1000.0, 0.0);
        assert_eq!(
            settle.step(1, 1000.0, Some((100.0, 72.0)), [0.0, 3000.0, 600.0]),
            Wait
        );
        assert_eq!(
            settle.step(2, 980.0, Some((120.0, 72.0)), [0.0, 3000.0, 600.0]),
            Aborted
        );
        let mut clamped = SelectedCardScrollSettle::new(1000.0, 0.0);
        assert_eq!(
            clamped.step(1, 800.0, Some((100.0, 72.0)), [0.0, 1400.0, 600.0]),
            Wait
        );
        assert_eq!(
            clamped.step(2, 800.0, Some((100.0, 72.0)), [0.0, 1400.0, 600.0]),
            Wait
        );
    }

    #[test]
    fn selected_card_settle_resets_quiet_frames_for_any_geometry_change() {
        use SelectedCardScrollStep::{Converged, Wait};
        for changed in [
            [101.0, 72.0, 0.0, 3000.0, 600.0],
            [100.0, 73.0, 0.0, 3000.0, 600.0],
            [100.0, 72.0, 1.0, 3000.0, 600.0],
            [100.0, 72.0, 0.0, 3001.0, 600.0],
            [100.0, 72.0, 0.0, 3000.0, 601.0],
        ] {
            let mut settle = SelectedCardScrollSettle::new(1000.0, 0.0);
            for frame in 1..=3 {
                assert_eq!(
                    settle.step(frame, 1000.0, Some((100.0, 72.0)), [0.0, 3000.0, 600.0]),
                    Wait
                );
            }
            let [top, height, lower, upper, page] = changed;
            let bounds = Some((top, height));
            let range = [lower, upper, page];
            assert_eq!(settle.step(4, 1000.0, bounds, range), Wait);
            assert_eq!(settle.step(5, 1000.0, bounds, range), Wait);
            assert_eq!(settle.step(6, 1000.0, bounds, range), Converged);
        }
    }

    #[test]
    fn selected_card_settle_exhaustion_and_missing_allocations_abort() {
        use SelectedCardScrollStep::{Aborted, Wait};
        for missing in [false, true] {
            let mut settle = SelectedCardScrollSettle::new(1000.0, 0.0);
            for frame in 1..=12 {
                let bounds = if missing {
                    None
                } else {
                    Some((100.0, 72.0 + (frame % 2) as f64))
                };
                assert_eq!(
                    settle.step(frame, 1000.0, bounds, [0.0, 3000.0, 600.0]),
                    Wait
                );
            }
            assert_eq!(settle.step(13, 1000.0, None, [0.0, 3000.0, 600.0]), Aborted);
        }
        for (bounds, range) in [
            (Some((0.0, 0.0)), [0.0, 3000.0, 600.0]),
            (Some((0.0, 72.0)), [0.0, 3000.0, 0.0]),
        ] {
            let mut settle = SelectedCardScrollSettle::new(1000.0, 0.0);
            for frame in 1..=12 {
                assert_eq!(settle.step(frame, 1000.0, bounds, range), Wait);
            }
            assert_eq!(settle.step(13, 1000.0, bounds, range), Aborted);
        }
    }

    #[test]
    fn selected_card_settle_same_frame_duplicates_cannot_overscroll() {
        use SelectedCardScrollStep::{Aborted, Adjust, Wait};
        let mut first = SelectedCardScrollSettle::new(1000.0, 0.0);
        let mut duplicate = SelectedCardScrollSettle::new(1000.0, 0.0);
        let bounds = Some((100.0, 800.0));
        let range = [0.0, 3000.0, 600.0];
        assert_eq!(first.step(1, 1000.0, bounds, range), Wait);
        assert_eq!(duplicate.step(1, 1000.0, bounds, range), Wait);
        assert_eq!(first.step(2, 1000.0, bounds, range), Adjust(1100.0));
        assert_eq!(duplicate.step(2, 1100.0, bounds, range), Aborted);
    }

    #[test]
    fn selected_card_settle_stable_but_clipped_is_not_convergence() {
        use SelectedCardScrollStep::{Aborted, Wait};
        for (bounds, range) in [
            (Some((550.0, 72.0)), [0.0, 1600.0, 600.0]),
            (Some((-20.0, 72.0)), [1000.0, 3000.0, 600.0]),
            (Some((20.0, 800.0)), [0.0, 1600.0, 600.0]),
        ] {
            let mut settle = SelectedCardScrollSettle::new(1000.0, 0.0);
            for frame in 1..=12 {
                assert_eq!(settle.step(frame, 1000.0, bounds, range), Wait);
            }
            assert_eq!(settle.step(13, 1000.0, bounds, range), Aborted);
        }
    }

    #[test]
    fn selected_card_settle_retains_a_clamp_before_the_first_layout() {
        use SelectedCardScrollStep::{Adjust, Wait};
        let mut settle = SelectedCardScrollSettle::new(1000.0, 0.0);
        assert_eq!(
            settle.step(1, 800.0, Some((900.0, 72.0)), [0.0, 1400.0, 600.0]),
            Wait,
        );
        assert_eq!(
            settle.step(2, 800.0, Some((900.0, 72.0)), [0.0, 3000.0, 600.0]),
            Adjust(1172.0),
        );
    }

    #[test]
    fn selected_card_settle_retains_a_clamp_during_missing_allocation() {
        use SelectedCardScrollStep::{Adjust, Wait};
        for missing in [None, Some((900.0, 0.0))] {
            let mut settle = SelectedCardScrollSettle::new(1000.0, 0.0);
            assert_eq!(
                settle.step(1, 1000.0, Some((700.0, 72.0)), [0.0, 3000.0, 600.0]),
                Wait,
            );
            assert_eq!(settle.step(2, 800.0, missing, [0.0, 1400.0, 600.0]), Wait);
            assert_eq!(
                settle.step(3, 800.0, Some((900.0, 72.0)), [0.0, 3000.0, 600.0]),
                Adjust(1172.0),
            );
        }
    }

    #[test]
    fn reveal_scroll_keeps_fully_visible_blocks_stable() {
        assert_eq!(scroll_delta_to_reveal(30.0, 80.0, 200.0, 18.0), 0.0);
    }

    #[test]
    fn reveal_scroll_moves_only_enough_for_clipped_blocks() {
        assert_eq!(scroll_delta_to_reveal(-12.0, 40.0, 200.0, 18.0), -30.0);
        assert_eq!(scroll_delta_to_reveal(180.0, 230.0, 200.0, 18.0), 48.0);
    }

    #[test]
    fn reveal_scroll_aligns_tall_blocks_to_the_top() {
        assert_eq!(scroll_delta_to_reveal(40.0, 260.0, 200.0, 18.0), 22.0);
    }

    #[test]
    fn padded_reveal_reduces_the_inset_when_the_whole_card_can_fit() {
        assert_eq!(scroll_delta_to_reveal(18.0, 208.0, 200.0, 18.0), 13.0);
        assert_eq!(scroll_delta_to_reveal(5.0, 195.0, 200.0, 18.0), 0.0);
    }

    #[test]
    fn a_fractional_bar_move_cancels_the_reveal_even_before_layout() {
        let mut settle = SelectedCardScrollSettle::new(100.0, 18.0);
        assert_eq!(
            settle.step(1, 100.01, None, [0.0, 2000.0, 600.0]),
            SelectedCardScrollStep::Aborted
        );
    }

    #[test]
    fn a_padded_oversized_card_converges_with_its_header_in_view() {
        use SelectedCardScrollStep::{Adjust, Converged, Wait};
        let mut settle = SelectedCardScrollSettle::new(100.0, 18.0);
        let range = [0.0, 2000.0, 600.0];
        assert_eq!(settle.step(1, 100.0, None, range), Wait);
        assert_eq!(
            settle.step(2, 100.0, Some((84.0, 860.0)), range),
            Adjust(166.0)
        );
        for frame in 3..=4 {
            assert_eq!(settle.step(frame, 166.0, Some((18.0, 860.0)), range), Wait);
        }
        assert_eq!(settle.step(5, 166.0, Some((18.0, 860.0)), range), Converged);
    }

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn layout_growth_is_corrected_and_cancelled_requests_never_resume() {
        use std::time::{Duration, Instant};

        fn wait_for(description: &str, ready: impl Fn() -> bool) {
            let until = Instant::now() + Duration::from_secs(4);
            while !ready() {
                assert!(Instant::now() < until, "{description}");
                if !glib::MainContext::default().iteration(false) {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }

        fn advance_frames(scroll: &gtk4::ScrolledWindow, frames: u8) {
            let count = Rc::new(Cell::new(0));
            let ticks = count.clone();
            scroll.add_tick_callback(move |_, _| {
                ticks.set(ticks.get() + 1);
                if ticks.get() >= frames {
                    glib::ControlFlow::Break
                } else {
                    glib::ControlFlow::Continue
                }
            });
            wait_for("frame clock", || count.get() >= frames);
        }

        gtk4::init().unwrap();
        let scroll = gtk4::ScrolledWindow::new();
        let list = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        card.add_css_class("block-selection-active");
        card.set_height_request(64);
        for height in [1400, 1000] {
            let spacer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            spacer.set_height_request(height);
            list.append(&spacer);
            if height == 1400 {
                list.append(&card);
            }
        }
        scroll.set_child(Some(&list));
        let window = gtk4::Window::builder()
            .default_width(420)
            .default_height(300)
            .child(&scroll)
            .build();
        window.present();
        let adj = scroll.vadjustment();
        wait_for("initial layout", || {
            card.is_mapped() && adj.upper() > 2000.0 && adj.page_size() > 0.0
        });
        let generation = Rc::new(Cell::new(0));
        reveal_selected_card(&scroll, &card, &generation, 18.0);
        wait_for("placeholder revealed", || adj.value() > 100.0);
        card.set_height_request(170);
        advance_frames(&scroll, 15);
        let bounds = card.compute_bounds(&scroll).unwrap();
        assert!(bounds.height() >= 170.0);
        assert!(bounds.y() >= 17.5);
        assert!(f64::from(bounds.y() + bounds.height()) <= adj.page_size() - 17.5);

        adj.set_value(0.0);
        reveal_selected_card(&scroll, &card, &generation, 18.0);
        generation.set(1);
        advance_frames(&scroll, 4);
        assert_eq!(adj.value(), 0.0, "selection was replaced");

        reveal_selected_card(&scroll, &card, &generation, 0.0);
        adj.set_value(20.25);
        advance_frames(&scroll, 4);
        assert_eq!(adj.value(), 20.25, "reader's scrollbar takes precedence");

        adj.set_value(0.0);
        reveal_selected_card(&scroll, &card, &generation, 18.0);
        scroll.set_visible(false);
        wait_for("scroller unmapped", || !scroll.is_mapped());
        scroll.set_visible(true);
        wait_for("scroller remapped", || scroll.is_mapped());
        advance_frames(&scroll, 4);
        assert_eq!(adj.value(), 0.0, "unmapped requests stay cancelled");

        reveal_selected_card(&scroll, &card, &generation, 18.0);
        let weak_generation = Rc::downgrade(&generation);
        drop(generation);
        assert!(weak_generation.upgrade().is_none());
        advance_frames(&scroll, 4);
        assert_eq!(adj.value(), 0.0, "recycled shells have no old owner");

        let weak_card = card.downgrade();
        let weak_scroll = scroll.downgrade();
        window.close();
        drop((adj, card, list, scroll, window));
        wait_for("card and pane released", || {
            weak_card.upgrade().is_none() && weak_scroll.upgrade().is_none()
        });
    }
}
