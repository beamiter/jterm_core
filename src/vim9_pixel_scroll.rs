//! Bounded, direct precision scrolling over real semantic margin rows.
//! Precision pixels are integrated once. Only explicitly phased, unaccelerated
//! finger input can start a local coast, on receipt of a real touchpad stop.
//! Discrete notches follow a short transition driven by the GUI frame clock.
//! One generation-checked request per split may be in flight. A render carries
//! its request id before the response, so unrelated frames are never treated as
//! scroll acknowledgements. Hosts clear this state before keyboard/edit input.

use super::{
    Vim9Command, Vim9RenderFrame, Vim9RenderMetrics, Vim9RenderRect, Vim9RenderWindow,
    Vim9ScrollAnimation, Vim9Viewport,
};
use std::time::Instant;

#[path = "vim9_kinetic.rs"]
mod kinetic;
use kinetic::Kinetic;

#[derive(Clone, Debug)]
pub struct Vim9PixelScroll {
    window: i64,
    buffer: i64,
    changedtick: u64,
    view: Vim9RenderRect,
    metrics: Vim9RenderMetrics,
    leftcol: usize,
    textoff: usize,
    topline: u64,
    /// Smoothscroll offset of the acknowledged topline; with topline it names
    /// the first display row of a wrapped viewport (render protocol 9).
    skipcol: usize,
    /// Desired motion relative to the last acknowledged viewport, including
    /// the request in flight. The fraction persists between render frames.
    desired: f64,
    /// Motion actually exposed using available source rows. Input can run
    /// ahead of these rows, but an acknowledgement must not reveal that debt
    /// as an instantaneous jump in the next viewport.
    presented: f64,
    before: f64,
    after: f64,
    last_step: f64,
    sent: Option<(u64, i32, bool)>,
    clock: Instant,
    touchpad: Kinetic,
    wheel_tail: Vim9ScrollAnimation,
    wheel_target: f64,
    wheel_applied: f64,
}

impl Vim9PixelScroll {
    pub fn new(window: &Vim9RenderWindow, metrics: Vim9RenderMetrics) -> Option<Self> {
        if !window.native_scroll
            || window.window <= 0
            || window.buffer <= 0
            || window.topline == 0
            || !metrics.is_valid()
        {
            return None;
        }
        Some(Self {
            window: window.window,
            buffer: window.buffer,
            changedtick: window.changedtick,
            view: window.view.clone(),
            metrics,
            leftcol: window.leftcol,
            textoff: window.textoff,
            topline: window.topline,
            skipcol: window.skipcol,
            desired: 0.0,
            presented: 0.0,
            before: Self::coverage(window, false),
            after: Self::coverage(window, true),
            last_step: 0.0,
            sent: None,
            clock: Instant::now(),
            touchpad: Kinetic::Idle,
            wheel_tail: Vim9ScrollAnimation::default(),
            wheel_target: 0.0,
            wheel_applied: 0.0,
        })
    }

    fn matches(&self, window: &Vim9RenderWindow, metrics: Vim9RenderMetrics) -> bool {
        // A source-bound drag freezes its displayed fraction before entering
        // characterwise Visual mode. That image remains valid for pointer
        // hit testing even though Visual mode does not admit new scrolls.
        (window.native_scroll || window.native_pointer)
            && self.window == window.window
            && self.buffer == window.buffer
            && self.changedtick == window.changedtick
            && self.view == window.view
            && self.metrics == metrics
            && self.leftcol == window.leftcol
            && self.textoff == window.textoff
    }

    pub fn push(&mut self, delta_lines: f64) {
        if !delta_lines.is_finite() {
            return;
        }
        self.cancel_touchpad();
        // A precision device already includes the OS's motion profile. Retire
        // an unfinished notch transition at its current position, then follow
        // the supplied pixels directly; never add a second momentum curve.
        self.advance(self.clock.elapsed().as_secs_f64());
        self.clear_wheel();
        self.integrate(delta_lines);
    }

    /// Feed only direct finger deltas from a backend with explicit lift-off
    /// and no platform momentum. All other precision streams use `push`.
    pub fn push_touchpad(&mut self, delta_lines: f64, now: Instant) {
        if !delta_lines.is_finite() || delta_lines == 0.0 {
            return;
        }
        let now = now.saturating_duration_since(self.clock).as_secs_f64();
        if self.touchpad.active() {
            self.stop_animation();
        }
        self.advance(now);
        self.clear_wheel();
        self.integrate(delta_lines);
        self.touchpad.record(
            delta_lines.clamp(-120.0, 120.0) * f64::from(self.metrics.line_height),
            now,
        );
    }

    /// Returns true when the host should request animation frames. Releasing
    /// a slow gesture keeps the current sub-row position exactly as shown.
    pub fn release_touchpad(&mut self, now: Instant) -> bool {
        self.touchpad.release(
            now.saturating_duration_since(self.clock).as_secs_f64(),
            f64::from(self.metrics.line_height),
        )
    }

    /// Invalidate velocity on renewed contact without resetting the viewport.
    pub fn cancel_touchpad(&mut self) {
        if self.touchpad.active() {
            self.desired = self.presented;
        }
        self.touchpad = Kinetic::Idle;
    }

    fn integrate(&mut self, delta_lines: f64) {
        if !delta_lines.is_finite() || delta_lines == 0.0 {
            return;
        }
        let debt = self.desired - self.presented;
        if debt.abs() > self.settle_distance() && debt * delta_lines < 0.0 {
            // A reversal should move the visible image immediately, not first
            // pay off motion that never reached the screen during a slow ack.
            self.desired = self.presented;
        }
        let previous = self.desired;
        self.desired = (self.desired + delta_lines.clamp(-120.0, 120.0)).clamp(-120.0, 120.0);
        let rounded = self.desired.round();
        if (self.desired - rounded).abs() <= 8.0 * f64::EPSILON * self.desired.abs().max(1.0) {
            self.desired = rounded;
        }
        self.presented = self.clamp_presentation(self.desired - (previous - self.presented));
    }

    fn coverage(window: &Vim9RenderWindow, down: bool) -> f64 {
        (1..=8)
            .take_while(|distance| {
                let row = if down {
                    window.view.rows as i32 + distance - 1
                } else {
                    -distance
                };
                window.overscan.iter().any(|edge| edge.row == row)
            })
            .count() as f64
    }

    fn settle_distance(&self) -> f64 {
        0.05 / f64::from(self.metrics.line_height)
    }

    fn movable_debt(&self) -> f64 {
        self.clamp_presentation(self.desired) - self.presented
    }

    fn presentation_bounds(&self) -> Option<(f64, f64)> {
        let mut low = -self.before;
        let mut high = self.after;
        if let Some((_, lines, true)) = self.sent {
            // A large reversal while a commit is in flight must also fit the
            // replacement viewport's margin. Protocol 3 only supplies two
            // rows; use observed capacity rather than assuming protocol 4's
            // eight rows. Hold only the unseen remainder until the ack,
            // rather than showing pixels that would
            // disappear on receipt of the next source frame.
            let capacity = self.before.max(self.after);
            low = low.max(f64::from(lines) - capacity);
            high = high.min(f64::from(lines) + capacity);
        }
        (low <= high).then_some((low, high))
    }

    fn clamp_presentation(&self, value: f64) -> f64 {
        self.presentation_bounds()
            .map_or(0.0, |(low, high)| value.clamp(low, high))
    }

    fn advance(&mut self, now: f64) {
        // Only input stalled by missing source rows gets this catch-up. Raw
        // touchpad input inside the sampled area is still applied exactly once
        // and directly, including momentum already supplied by the OS.
        let elapsed = (now - self.last_step).max(0.0);
        self.last_step = now;
        let debt = self.movable_debt();
        if elapsed > 0.0 && debt != 0.0 {
            // Integrate the rate cap and exponential exactly. Clamping an
            // Euler step would give 60/120/240 Hz different trajectories.
            const RATE: f64 = 120.0;
            const TAU: f64 = 0.040;
            let linear_time = ((debt.abs() - RATE * TAU) / RATE).max(0.0);
            let remaining = if elapsed <= linear_time {
                debt.abs() - RATE * elapsed
            } else {
                debt.abs().min(RATE * TAU) * (-(elapsed - linear_time) / TAU).exp()
            };
            self.presented += debt.signum() * (debt.abs() - remaining);
            if self.movable_debt().abs() < self.settle_distance() {
                self.presented = self.clamp_presentation(self.desired);
            }
        }
        self.advance_wheel(now);
        let coast = self.touchpad.advance(now);
        if coast != 0.0 && self.desired == self.presented {
            // A fling must not manufacture scroll debt behind a delayed Vim
            // acknowledgement. Let real finger input catch up first and use
            // only the rows available for this animation frame.
            let next = self.presented + coast / f64::from(self.metrics.line_height);
            self.presented = self.clamp_presentation(next);
            self.desired = self.presented;
        }
    }

    /// Discrete wheel notches become a short continuous input trajectory.
    /// Reconcile on animation frames even when Vim has not published new paint.
    /// This advances the real viewport incrementally instead of jumping three
    /// rows first and animating a disconnected copy afterwards.
    pub fn push_wheel(&mut self, delta_lines: f64) {
        self.push_wheel_at(delta_lines, self.clock.elapsed().as_secs_f64());
    }

    fn push_wheel_at(&mut self, delta_lines: f64, now: f64) {
        if !delta_lines.is_finite() || delta_lines == 0.0 {
            return;
        }
        self.cancel_touchpad();
        self.advance(now);
        let pending = self.wheel_target - self.wheel_applied;
        if pending != 0.0 && pending.signum() != delta_lines.signum() {
            // Reverse from the visible position rather than paying down the
            // previous notch's unplayed tail. In-flight Vim requests retain
            // their original source identity and acknowledgement ordering.
            self.clear_wheel();
        }
        let target = (self.wheel_target + delta_lines.clamp(-120.0, 120.0)).clamp(-120.0, 120.0);
        self.wheel_tail.retarget(
            (target - self.wheel_target) * f64::from(self.metrics.line_height),
            now,
        );
        self.wheel_target = target;
    }

    fn advance_wheel(&mut self, now: f64) {
        let position =
            self.wheel_target - self.wheel_tail.offset(now) / f64::from(self.metrics.line_height);
        self.integrate(position - self.wheel_applied);
        self.wheel_applied = position;
        if !self.wheel_tail.is_active(now) {
            self.clear_wheel();
        }
    }

    fn clear_wheel(&mut self) {
        self.wheel_tail.clear();
        self.wheel_target = 0.0;
        self.wheel_applied = 0.0;
    }

    /// Keep the GUI frame clock running until the final fractional step has
    /// actually been integrated, including when the timer passed its deadline.
    pub fn is_animating(&self) -> bool {
        self.touchpad.active()
            || self.movable_debt() != 0.0
            || self.wheel_target != self.wheel_applied
            || self
                .wheel_tail
                .is_active(self.clock.elapsed().as_secs_f64())
    }

    /// A source-bound press freezes the image that supplied its byte target.
    /// Keep its existing fractional transform, but retire future wheel motion.
    pub fn stop_animation(&mut self) {
        self.cancel_touchpad();
        self.clear_wheel();
        self.desired = self.presented;
    }

    pub fn request_id(&self) -> Option<u64> {
        self.sent.map(|(id, _, _)| id)
    }

    /// False means retire the gesture, not retry an obsolete request. Failed
    /// commands cannot leave a phantom fractional viewport behind. Geometry,
    /// source edits and unrequested viewport motion invalidate the binding.
    pub fn reconcile(
        &mut self,
        window: &Vim9RenderWindow,
        metrics: Vim9RenderMetrics,
        request_pending: bool,
    ) -> bool {
        self.reconcile_at(
            window,
            metrics,
            request_pending,
            self.clock.elapsed().as_secs_f64(),
        )
    }

    fn reconcile_at(
        &mut self,
        window: &Vim9RenderWindow,
        metrics: Vim9RenderMetrics,
        request_pending: bool,
        now: f64,
    ) -> bool {
        if !self.matches(window, metrics) {
            return false;
        }
        if !window.native_scroll {
            self.stop_animation();
        }
        self.advance(now);
        if let Some((id, lines, interpolated)) = self.sent {
            if window.scroll_ack == id {
                // A closed fold is one display row: Vim moves topline past all
                // of its lines for one requested row, and protocol 9 counts
                // each wrapped screen row. Protocol 8+ reports display rows.
                let moved = window
                    .scroll_rows
                    .map_or(window.topline as i128 - self.topline as i128, i128::from);
                if moved == i128::from(lines) {
                    self.desired -= f64::from(lines);
                    if interpolated {
                        self.presented -= f64::from(lines);
                    } else {
                        // There were no source rows to display this move.
                        // Do not invent a reverse animation on its receipt.
                        self.presented = 0.0;
                    }
                } else {
                    // File edges and Vim constraints are authoritative. Never
                    // accumulate a debt against a viewport that cannot move,
                    // but retain a reverse gesture queued after this request.
                    self.touchpad.blocked(lines);
                    let queued = self.desired - f64::from(lines);
                    self.desired = if queued * f64::from(lines) < 0.0 {
                        queued
                    } else {
                        0.0
                    };
                    self.presented = self.desired;
                    if (self.wheel_target - self.wheel_applied) * f64::from(lines) >= 0.0 {
                        self.clear_wheel();
                    }
                }
                self.sent = None;
                self.topline = window.topline;
                self.skipcol = window.skipcol;
            } else if !request_pending || !self.same_top(window) {
                return false;
            }
        } else if !self.same_top(window) {
            return false;
        }
        self.before = Self::coverage(window, false);
        self.after = Self::coverage(window, true);
        if self.presentation_bounds().is_none() {
            // A plugin can retire margins without editing the buffer while a
            // request is pending. No common source image remains to translate;
            // retire the gesture rather than clamp with an inverted interval.
            return false;
        }
        self.presented = self.clamp_presentation(self.presented);
        true
    }

    /// Whether `window` still shows the acknowledged first display row. A
    /// smoothscroll skipcol change is an unrequested move, like a topline one.
    fn same_top(&self, window: &Vim9RenderWindow) -> bool {
        window.topline == self.topline && window.skipcol == self.skipcol
    }

    fn command_lines(&self) -> i32 {
        let presented = self.presented.trunc() as i32;
        if presented != 0 {
            return presented;
        }
        // Missing/unsupported margin rows cannot be invented. Keep the
        // existing whole-line route when pixel interpolation is unavailable,
        // including a request that lets Vim retire input at a document edge.
        if (self.desired > 0.0 && self.after == 0.0) || (self.desired < 0.0 && self.before == 0.0) {
            self.desired.trunc() as i32
        } else {
            0
        }
    }

    pub fn command(&self) -> Option<Vim9Command> {
        let lines = self.command_lines();
        if self.sent.is_some() || lines == 0 {
            return None;
        }
        Some(Vim9Command::ScrollView {
            window: self.window,
            buffer: self.buffer,
            changedtick: self.changedtick,
            topline: self.topline,
            leftcol: self.leftcol,
            skipcol: self.skipcol,
            lines,
        })
    }

    /// Call only after the immediately preceding command() was accepted by
    /// Vim9Session::send(). Rejection leaves the local input unsent and bounded.
    pub fn submitted(&mut self, id: u64) {
        let lines = self.command_lines();
        if self.sent.is_none() && id > 0 && lines != 0 {
            self.sent = Some((id, lines, self.presented.trunc() as i32 != 0));
        }
    }

    pub fn offset(&self, frame: &Vim9RenderFrame, metrics: Vim9RenderMetrics) -> f32 {
        let Some(window) = frame.windows.iter().find(|w| w.window == self.window) else {
            return 0.0;
        };
        if !self.matches(window, metrics) || !self.same_top(window) {
            return 0.0;
        }
        let mut coverage = 0;
        for distance in 1..=8 {
            let row = if self.presented < 0.0 {
                -distance
            } else {
                window.view.rows as i32 + distance - 1
            };
            if window.overscan.iter().any(|edge| edge.row == row) {
                coverage += 1;
            } else {
                break;
            }
        }
        let offset = -(self
            .presented
            .clamp(-f64::from(coverage), f64::from(coverage)) as f32)
            * metrics.line_height;
        if Vim9Viewport::new(frame, self.window, metrics, offset).is_some() {
            offset
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vim9::Vim9RenderMarginRow;

    fn metrics() -> Vim9RenderMetrics {
        Vim9RenderMetrics {
            origin_x: 0.0,
            origin_y: 0.0,
            cell_width: 8.0,
            line_height: 20.0,
        }
    }
    fn frame(top: u64, ack: u64) -> Vim9RenderFrame {
        let window = Vim9RenderWindow {
            window: 10,
            buffer: 1,
            changedtick: 3,
            topline: top,
            botline: top + 3,
            view: Vim9RenderRect {
                row: 0,
                column: 0,
                rows: 4,
                columns: 10,
            },
            line_count: 100,
            native_scroll: true,
            scroll_ack: ack,
            line_lengths: vec![0; 4],
            overscan: [-2, -1, 4, 5]
                .into_iter()
                .map(|row| Vim9RenderMarginRow {
                    row,
                    line: (top as i64 + i64::from(row)) as u64,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        Vim9RenderFrame {
            supported: true,
            windows: vec![window],
            ..Default::default()
        }
    }
    #[test]
    fn subline_input_moves_immediately_and_persists_without_a_command() {
        let frame = frame(10, 0);
        let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
        scroll.push(0.3125);
        assert_eq!(scroll.offset(&frame, metrics()), -6.25);
        assert!(scroll.command().is_none());
        assert!(scroll.reconcile(&frame.windows[0], metrics(), false));
        assert_eq!(scroll.offset(&frame, metrics()), -6.25);
    }
    #[test]
    fn scroll_capability_is_independent_of_source_pointer_admission() {
        let mut frame = frame(10, 0);
        assert!(!frame.windows[0].native_pointer);
        let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
        scroll.push(0.0125);
        assert_eq!(scroll.offset(&frame, metrics()), -0.25);
        // A click mapping changing does not retire a valid scroll gesture.
        frame.windows[0].native_pointer = true;
        assert!(scroll.reconcile(&frame.windows[0], metrics(), false));
        assert_eq!(scroll.offset(&frame, metrics()), -0.25);
        frame.windows[0].native_scroll = false;
        frame.windows[0].native_pointer = false;
        assert!(!scroll.reconcile(&frame.windows[0], metrics(), false));
        assert!(Vim9PixelScroll::new(&frame.windows[0], metrics()).is_none());
    }
    #[test]
    fn frozen_pointer_fraction_survives_characterwise_visual_mode() {
        let mut frame = frame(10, 0);
        let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
        scroll.push(0.3125);
        scroll.stop_animation();
        frame.mode = "v".into();
        frame.windows[0].native_scroll = false;
        frame.windows[0].native_pointer = true;
        assert!(scroll.reconcile(&frame.windows[0], metrics(), false));
        assert_eq!(scroll.offset(&frame, metrics()), -6.25);
        assert!(Vim9PixelScroll::new(&frame.windows[0], metrics()).is_none());
    }
    #[test]
    fn acknowledgement_rebases_without_double_movement_and_keeps_new_input() {
        let old = frame(10, 0);
        let mut scroll = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        scroll.push(1.25);
        assert!(matches!(
            scroll.command(),
            Some(Vim9Command::ScrollView {
                lines: 1,
                topline: 10,
                ..
            })
        ));
        scroll.submitted(41);
        scroll.push(0.25);
        assert!(scroll.command().is_none());
        let before = scroll.offset(&old, metrics());
        let new = frame(11, 41);
        assert!(scroll.reconcile(&new.windows[0], metrics(), false));
        assert_eq!(scroll.offset(&new, metrics()), before + 20.0);
        assert_eq!(scroll.request_id(), None);
    }
    #[test]
    fn fold_acknowledgement_counts_display_rows_not_hidden_lines() {
        // Row 11 below topline 10 is a closed fold 11..=40. One requested row
        // moves Vim's topline to 11; the next request moves it past the fold.
        let old = frame(10, 0);
        let mut scroll = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        scroll.push(2.25);
        scroll.submitted(51);
        let before = scroll.offset(&old, metrics());
        let mut moved = frame(41, 51);
        moved.windows[0].scroll_rows = Some(2);
        assert!(scroll.reconcile(&moved.windows[0], metrics(), false));
        assert_eq!(scroll.offset(&moved, metrics()), before + 40.0);
        assert_eq!(scroll.request_id(), None);
        // Without scroll_rows the same topline jump would read as a refusal.
        let mut legacy = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        legacy.push(2.25);
        legacy.submitted(52);
        assert!(legacy.reconcile(&frame(41, 52).windows[0], metrics(), false));
        assert_eq!(legacy.offset(&frame(41, 52), metrics()), 0.0);
        // A fold at the file edge can absorb less than requested: Vim's count wins.
        let mut clamped = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        clamped.push(2.0);
        clamped.submitted(53);
        let mut edge = frame(11, 53);
        edge.windows[0].scroll_rows = Some(1);
        assert!(clamped.reconcile(&edge.windows[0], metrics(), false));
        assert!(clamped.command().is_none());
        assert_eq!(clamped.offset(&edge, metrics()), 0.0);
    }
    /// Line 10 wraps onto two rows. With `skip` smoothscroll hides its first
    /// part, so the viewport starts at part 1.
    fn wrapped(skip: bool, ack: u64) -> Vim9RenderFrame {
        let mut frame = frame(10, ack);
        (frame.rows, frame.columns, frame.window, frame.buffer) = (4, 10, 10, 1);
        frame.changedtick = 3;
        frame.view = frame.windows[0].view.clone();
        let window = &mut frame.windows[0];
        let margins: [(i32, u64, u32, u32); 4] = if skip {
            window.skipcol = 10;
            window.botline = 13;
            window.display_lines = vec![10, 11, 12, 13];
            window.wrap_parts = vec![1, 0, 0, 0];
            window.wrap_rows = vec![2, 1, 1, 1];
            [(-2, 9, 0, 1), (-1, 10, 0, 2), (4, 14, 0, 1), (5, 15, 0, 1)]
        } else {
            window.botline = 12;
            window.display_lines = vec![10, 10, 11, 12];
            window.wrap_parts = vec![0, 1, 0, 0];
            window.wrap_rows = vec![2, 2, 1, 1];
            [(-2, 8, 0, 1), (-1, 9, 0, 1), (4, 13, 0, 1), (5, 14, 0, 1)]
        };
        window.fold_ends = vec![0; 4];
        window.overscan = margins
            .into_iter()
            .map(|(row, line, part, parts)| Vim9RenderMarginRow {
                row,
                line,
                part,
                parts,
                ..Default::default()
            })
            .collect();
        assert!(frame.valid());
        frame
    }
    #[test]
    fn smoothscroll_skipcol_names_the_first_display_row() {
        let old = wrapped(true, 0);
        let mut scroll = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        scroll.push(1.25);
        assert!(matches!(
            scroll.command(),
            Some(Vim9Command::ScrollView {
                topline: 10,
                skipcol: 10,
                lines: 1,
                ..
            })
        ));
        scroll.submitted(61);
        let before = scroll.offset(&old, metrics());
        assert_eq!(before, -25.0);
        // One wrapped row up: Vim reports one display row and clears skipcol.
        let mut moved = frame(11, 61);
        moved.windows[0].scroll_rows = Some(1);
        assert!(scroll.reconcile(&moved.windows[0], metrics(), false));
        assert_eq!(scroll.offset(&moved, metrics()), before + 20.0);
        assert!(matches!(
            scroll.command(),
            None | Some(Vim9Command::ScrollView { skipcol: 0, .. })
        ));
        // The same topline with a different skipcol is an unrequested move.
        let mut fresh = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        fresh.push(0.25);
        let unskipped = wrapped(false, 0);
        assert_eq!(fresh.offset(&unskipped, metrics()), 0.0);
        assert!(!fresh.reconcile(&unskipped.windows[0], metrics(), false));
        // An acknowledgement rebases onto Vim's new skipcol.
        let mut back = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        back.push(-1.0);
        assert!(matches!(
            back.command(),
            Some(Vim9Command::ScrollView { lines: -1, .. })
        ));
        back.submitted(62);
        let mut revealed = wrapped(false, 62);
        revealed.windows[0].scroll_rows = Some(-1);
        assert!(back.reconcile(&revealed.windows[0], metrics(), false));
        assert!(back.reconcile(&revealed.windows[0], metrics(), false));
        assert!(back.command().is_none());
    }
    #[test]
    fn failed_or_unrelated_acknowledgements_retire_the_gesture() {
        let old = frame(10, 0);
        let mut scroll = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        scroll.push(1.0);
        scroll.submitted(41);
        assert!(scroll.reconcile(&old.windows[0], metrics(), true));
        assert!(!scroll.reconcile(&old.windows[0], metrics(), false));
        assert!(!scroll.reconcile(&frame(11, 40).windows[0], metrics(), true));
    }
    #[test]
    fn source_geometry_and_external_navigation_cancel_without_replay() {
        let old = frame(10, 0);
        let original = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        for case in 0..7 {
            let mut new = old.clone();
            let w = &mut new.windows[0];
            match case {
                0 => w.buffer += 1,
                1 => w.changedtick += 1,
                2 => w.view.column += 1,
                3 => w.leftcol += 1,
                4 => w.textoff += 1,
                5 => w.topline += 1,
                _ => w.native_scroll = false,
            }
            assert!(!original.clone().reconcile(w, metrics(), false));
        }
        let scaled = Vim9RenderMetrics {
            line_height: 21.0,
            ..metrics()
        };
        assert!(!original.clone().reconcile(&old.windows[0], scaled, false));
    }
    #[test]
    fn presentation_never_exposes_unsampled_rows() {
        let mut frame = frame(10, 0);
        let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
        scroll.push(1000.0);
        assert_eq!(scroll.offset(&frame, metrics()), -40.0);
        assert!(matches!(
            scroll.command(),
            Some(Vim9Command::ScrollView { lines: 2, .. })
        ));
        frame.windows[0].overscan.retain(|r| r.row != 5);
        assert_eq!(scroll.offset(&frame, metrics()), -20.0);
        frame.windows[0].overscan.clear();
        assert_eq!(scroll.offset(&frame, metrics()), 0.0);
        assert!(scroll.reconcile(&frame.windows[0], metrics(), false));
        assert!(matches!(
            scroll.command(),
            Some(Vim9Command::ScrollView { lines: 120, .. })
        ));
    }
    #[test]
    fn reversal_integrates_signed_pixels_without_discarding_the_fraction() {
        let frame = frame(10, 0);
        let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
        scroll.push(0.5);
        scroll.push(-0.25);
        assert_eq!(scroll.offset(&frame, metrics()), -5.0);
        scroll.push(-0.5);
        assert_eq!(scroll.offset(&frame, metrics()), 5.0);
    }
    #[test]
    fn decimal_noise_and_invalid_input_do_not_lose_whole_lines() {
        let frame = frame(10, 0);
        let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
        for _ in 0..10 {
            scroll.push(0.1);
        }
        scroll.push(f64::NAN);
        scroll.push(f64::INFINITY);
        assert!(matches!(
            scroll.command(),
            Some(Vim9Command::ScrollView { lines: 1, .. })
        ));
    }
    #[test]
    fn a_clamped_vim_viewport_does_not_leave_scroll_debt() {
        let old = frame(10, 0);
        let mut scroll = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        scroll.push(1.5);
        scroll.submitted(4);
        let new = frame(10, 4);
        assert!(scroll.reconcile(&new.windows[0], metrics(), false));
        assert_eq!(scroll.offset(&new, metrics()), 0.0);
        assert!(scroll.command().is_none());
    }

    fn wheel_frame(top: u64, ack: u64) -> Vim9RenderFrame {
        let mut frame = frame(top, ack);
        frame.windows[0].overscan = (-8..0)
            .chain(4..12)
            .map(|row| Vim9RenderMarginRow {
                row,
                line: (top as i64 + i64::from(row)) as u64,
                ..Default::default()
            })
            .collect();
        frame
    }

    fn swipe(scroll: &mut Vim9PixelScroll, pixels: f64) -> Instant {
        let end = scroll.clock + std::time::Duration::from_millis(30);
        for age in [30, 20, 10, 0] {
            scroll.push_touchpad(
                pixels / f64::from(scroll.metrics.line_height),
                end - std::time::Duration::from_millis(age),
            );
        }
        end
    }

    #[test]
    fn phased_touchpad_coasts_only_after_lift_and_preserves_logical_distance() {
        for (hz, height) in [(60, 20.0), (120, 17.5), (240, 31.25)] {
            let frame = wheel_frame(20, 0);
            let m = Vim9RenderMetrics {
                line_height: height,
                ..metrics()
            };
            let mut scroll = Vim9PixelScroll::new(&frame.windows[0], m).unwrap();
            let end = swipe(&mut scroll, -4.0);
            assert_eq!(scroll.offset(&frame, m), 16.0);
            assert!(!scroll.is_animating());
            assert!(scroll.release_touchpad(end));
            assert!(
                !scroll.release_touchpad(end),
                "a duplicate stop adds no impulse"
            );
            let mut previous = 16.0;
            for tick in 1..=hz {
                let now = 0.030 + f64::from(tick) / f64::from(hz);
                assert!(scroll.reconcile_at(&frame.windows[0], m, false, now));
                let offset = scroll.offset(&frame, m);
                assert!(offset >= previous);
                previous = offset;
            }
            assert!(!scroll.is_animating());
            assert!((previous - (16.0 + (400.0 - 8.0) * 0.105)).abs() < 0.001);
        }
    }

    #[test]
    fn precision_adjustment_pause_reversal_and_coalesced_packets_do_not_fling() {
        let frame = wheel_frame(20, 0);
        for case in ["slow", "pause", "brake", "reverse", "batch", "cancel"] {
            let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
            let mut end = swipe(&mut scroll, if case == "slow" { 0.25 } else { 5.0 });
            end += std::time::Duration::from_millis(10);
            match case {
                "pause" => end += std::time::Duration::from_millis(90),
                "brake" => scroll.push_touchpad(0.005, end),
                "reverse" => scroll.push_touchpad(-0.25, end),
                "batch" => {
                    scroll.cancel_touchpad();
                    for _ in 0..10 {
                        scroll.push_touchpad(0.1, end);
                    }
                }
                "cancel" => scroll.stop_animation(),
                _ => {}
            }
            let offset = scroll.offset(&frame, metrics());
            assert!(!scroll.release_touchpad(end), "{case}");
            assert!(scroll.reconcile_at(&frame.windows[0], metrics(), false, 0.2));
            assert_eq!(scroll.offset(&frame, metrics()), offset, "{case}");
            assert!(!scroll.is_animating());
        }
    }

    #[test]
    fn coast_rebases_through_ack_and_stops_at_last_presented_drag_pixel() {
        let frame = wheel_frame(20, 0);
        let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
        let end = swipe(&mut scroll, 5.0);
        scroll.submitted(55);
        assert!(scroll.release_touchpad(end));
        assert!(scroll.reconcile_at(&frame.windows[0], metrics(), true, 0.055));
        assert!(scroll.command().is_none());
        let before = scroll.offset(&frame, metrics());
        assert!(before < -20.0);
        let moved = wheel_frame(21, 55);
        assert!(scroll.reconcile_at(&moved.windows[0], metrics(), false, 0.055));
        assert!((scroll.offset(&moved, metrics()) - (before + 20.0)).abs() < 0.001);
        scroll.stop_animation();
        let frozen = scroll.offset(&moved, metrics());
        assert!(scroll.reconcile_at(&moved.windows[0], metrics(), false, 0.1));
        assert_eq!(scroll.offset(&moved, metrics()), frozen);
        assert!(!scroll.is_animating());
    }

    #[test]
    fn inertia_cannot_build_up_behind_a_delayed_ack() {
        let frame = wheel_frame(20, 0);
        let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
        let end = swipe(&mut scroll, 40.0);
        scroll.submitted(55);
        assert!(scroll.release_touchpad(end));
        let next = wheel_frame(28, 55);
        assert!(scroll.reconcile_at(&next.windows[0], metrics(), false, 0.080));
        assert_eq!(scroll.offset(&next, metrics()), 0.0);
        assert!(scroll.reconcile_at(&next.windows[0], metrics(), false, 1.0));
        assert_eq!(scroll.offset(&next, metrics()), 0.0);
        assert!(scroll.command().is_none());
        assert!(!scroll.is_animating());
    }

    #[test]
    fn renewed_input_edge_and_stalled_frame_clock_interrupt_coasting() {
        let frame = wheel_frame(20, 0);
        let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
        let end = swipe(&mut scroll, 5.0);
        assert!(scroll.release_touchpad(end));
        let mut next = scroll.clone();
        next.push_touchpad(-0.125, end + std::time::Duration::from_millis(10));
        assert_eq!(next.offset(&frame, metrics()), -17.5);
        assert!(!next.is_animating());
        next = scroll.clone();
        next.push(-0.125);
        assert_eq!(next.offset(&frame, metrics()), -17.5);
        assert!(!next.is_animating());
        next = scroll.clone();
        assert!(next.reconcile_at(&frame.windows[0], metrics(), false, 1.0));
        assert_eq!(next.offset(&frame, metrics()), -20.0);
        assert!(!next.is_animating());
        scroll.submitted(77);
        let edge = wheel_frame(20, 77);
        assert!(scroll.reconcile_at(&edge.windows[0], metrics(), false, 0.04));
        assert!(!scroll.is_animating());
        assert!(scroll.command().is_none());
    }

    #[test]
    fn wheel_notches_follow_time_at_60_120_and_240_hz_and_keep_exact_distance() {
        for hz in [60.0, 120.0, 240.0] {
            let frame = wheel_frame(20, 0);
            let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
            scroll.push_wheel_at(3.0, 0.0);
            assert!(
                scroll.command().is_none(),
                "a notch must not jump three rows immediately"
            );
            let mut previous = 0.0;
            for tick in 1..=(hz * 0.15) as usize {
                let now = tick as f64 / hz;
                assert!(scroll.reconcile_at(&frame.windows[0], metrics(), false, now));
                let moved = -f64::from(scroll.offset(&frame, metrics())) / 20.0;
                assert!(moved >= previous && moved <= 3.0 + 1e-6);
                assert!(moved - previous < 1.3, "{hz} Hz: {previous} -> {moved}");
                previous = moved;
            }
            assert_eq!(previous, 3.0);
            assert!(!scroll.is_animating());
            assert!(matches!(
                scroll.command(),
                Some(Vim9Command::ScrollView { lines: 3, .. })
            ));
        }
    }

    #[test]
    fn wheel_ack_preserves_the_same_source_pixel_position_during_animation() {
        let old = wheel_frame(20, 0);
        let mut scroll = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        scroll.push_wheel_at(3.0, 0.0);
        assert!(scroll.reconcile_at(&old.windows[0], metrics(), false, 0.04));
        scroll.submitted(8);
        let before = 20.0 - scroll.offset(&old, metrics()) / 20.0;
        let new = wheel_frame(22, 8);
        assert!(scroll.reconcile_at(&new.windows[0], metrics(), false, 0.04));
        let after = 22.0 - scroll.offset(&new, metrics()) / 20.0;
        assert!((after - before).abs() < 0.00001, "{before} -> {after}");
        assert!(scroll.reconcile_at(&new.windows[0], metrics(), false, 0.15));
        assert_eq!(scroll.offset(&new, metrics()), -20.0);
    }

    #[test]
    fn reversing_a_wheel_cancels_unplayed_motion_and_source_press_freezes_it() {
        let frame = wheel_frame(20, 0);
        let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
        scroll.push_wheel_at(3.0, 0.0);
        scroll.reconcile_at(&frame.windows[0], metrics(), false, 0.03);
        let before = scroll.offset(&frame, metrics());
        scroll.push_wheel_at(-3.0, 0.03);
        assert_eq!(scroll.offset(&frame, metrics()), before);
        scroll.reconcile_at(&frame.windows[0], metrics(), false, 0.04);
        assert!(
            scroll.offset(&frame, metrics()) > before,
            "reverse on the very next frame"
        );
        let frozen = scroll.offset(&frame, metrics());
        scroll.stop_animation();
        scroll.reconcile_at(&frame.windows[0], metrics(), false, 0.3);
        assert_eq!(scroll.offset(&frame, metrics()), frozen);
        assert!(!scroll.is_animating());
    }

    #[test]
    fn reaching_a_file_edge_retires_remaining_wheel_animation() {
        let old = wheel_frame(20, 0);
        let mut scroll = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        scroll.push_wheel_at(3.0, 0.0);
        scroll.reconcile_at(&old.windows[0], metrics(), false, 0.02);
        scroll.submitted(8);
        let edge = wheel_frame(20, 8);
        assert!(scroll.reconcile_at(&edge.windows[0], metrics(), false, 0.03));
        assert!(!scroll.is_animating());
        scroll.reconcile_at(&edge.windows[0], metrics(), false, 1.0);
        assert_eq!(scroll.offset(&edge, metrics()), 0.0);
        assert!(scroll.command().is_none());
    }

    fn visual_origin(scroll: &Vim9PixelScroll, frame: &Vim9RenderFrame) -> f64 {
        frame.windows[0].topline as f64
            - f64::from(scroll.offset(frame, metrics())) / f64::from(metrics().line_height)
    }

    #[test]
    fn saturated_precision_input_keeps_the_displayed_origin_across_each_ack() {
        for direction in [-1.0, 1.0] {
            let mut frame = wheel_frame(40, 0);
            let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
            scroll.integrate(20.25 * direction);
            assert_eq!(visual_origin(&scroll, &frame), 40.0 + 8.0 * direction);
            let mut request = 1;
            for tick in 0..200 {
                let now = tick as f64 / 120.0;
                assert!(scroll.reconcile_at(&frame.windows[0], metrics(), false, now));
                if let Some(Vim9Command::ScrollView { lines, .. }) = scroll.command() {
                    assert!(lines.abs() <= 8, "never commit invisible backlog");
                    scroll.submitted(request);
                    let before = visual_origin(&scroll, &frame);
                    frame = wheel_frame(
                        (frame.windows[0].topline as i64 + i64::from(lines)) as u64,
                        request,
                    );
                    assert!(scroll.reconcile_at(&frame.windows[0], metrics(), false, now));
                    assert!(
                        (visual_origin(&scroll, &frame) - before).abs() < 1e-6,
                        "ack must not snap to a row or expose blocked motion"
                    );
                    request += 1;
                }
            }
            assert!((visual_origin(&scroll, &frame) - (40.0 + 20.25 * direction)).abs() < 1e-6);
            assert!(!scroll.is_animating());
            assert!(scroll.command().is_none());
        }
    }

    #[test]
    fn backlog_catchup_is_pixel_continuous_and_refresh_rate_independent() {
        let mut samples = Vec::new();
        for hz in [60.0, 120.0, 144.0, 240.0] {
            let old = wheel_frame(20, 0);
            let mut scroll = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
            scroll.integrate(20.25);
            scroll.submitted(1);
            let next = wheel_frame(28, 1);
            assert!(scroll.reconcile_at(&next.windows[0], metrics(), false, 0.0));
            assert_eq!(scroll.offset(&next, metrics()), 0.0);
            assert!(scroll.is_animating());
            let mut previous = visual_origin(&scroll, &next);
            let mut fractional = false;
            // Same target and no further commits isolate the integration from
            // bridge scheduling; 1/6 second is shared by all four rates.
            for tick in 1..=(hz / 6.0) as usize {
                scroll.reconcile_at(&next.windows[0], metrics(), false, tick as f64 / hz);
                let current = visual_origin(&scroll, &next);
                assert!(current > previous);
                assert!(current - previous <= 120.0 / hz + 1e-5);
                fractional |= (current - current.round()).abs() > 0.01;
                previous = current;
            }
            assert!(fractional, "the renderer must move between logical rows");
            samples.push(previous);
        }
        assert!(samples
            .iter()
            .all(|sample| (sample - samples[0]).abs() < 1e-5));
    }

    #[test]
    fn ordinary_quarter_pixel_events_have_no_added_tail_or_row_snap() {
        let mut frame = wheel_frame(20, 0);
        let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
        for tick in 1..=400 {
            let now = tick as f64 / 240.0;
            scroll.reconcile_at(&frame.windows[0], metrics(), false, now);
            scroll.integrate(0.25 / 20.0);
            let origin = 20.0 + tick as f64 * 0.25 / 20.0;
            assert!((visual_origin(&scroll, &frame) - origin).abs() < 1e-6);
            assert!(!scroll.is_animating(), "ordinary OS pixels are direct");
            if let Some(Vim9Command::ScrollView { lines, .. }) = scroll.command() {
                scroll.submitted(tick);
                frame = wheel_frame(
                    (frame.windows[0].topline as i64 + i64::from(lines)) as u64,
                    tick,
                );
                scroll.reconcile_at(&frame.windows[0], metrics(), false, now);
                assert!((visual_origin(&scroll, &frame) - origin).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn reversal_and_pointer_capture_retire_only_unseen_backlog() {
        let frame = wheel_frame(20, 0);
        let mut scroll = Vim9PixelScroll::new(&frame.windows[0], metrics()).unwrap();
        scroll.integrate(20.25);
        scroll.integrate(-0.25);
        assert_eq!(visual_origin(&scroll, &frame), 27.75);
        assert_eq!(scroll.desired, 7.75);
        assert!(!scroll.is_animating());
        scroll.integrate(20.0);
        let before = visual_origin(&scroll, &frame);
        scroll.stop_animation();
        scroll.reconcile_at(&frame.windows[0], metrics(), false, 1.0);
        assert_eq!(visual_origin(&scroll, &frame), before);
        assert_eq!(scroll.desired, scroll.presented);
    }

    #[test]
    fn in_flight_reversal_stays_inside_both_source_viewports() {
        let old = wheel_frame(40, 0);
        let mut scroll = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        scroll.integrate(8.0);
        scroll.submitted(1);
        scroll.integrate(-10.0);
        let origin = visual_origin(&scroll, &old);
        assert_eq!(origin, 40.0, "hold the part outside the replacement margin");
        let next = wheel_frame(48, 1);
        scroll.reconcile_at(&next.windows[0], metrics(), false, 0.0);
        assert_eq!(visual_origin(&scroll, &next), origin);
        assert!(matches!(
            scroll.command(),
            Some(Vim9Command::ScrollView { lines: -8, .. })
        ));
        scroll.submitted(2);
        let returned = wheel_frame(40, 2);
        scroll.reconcile_at(&returned.windows[0], metrics(), false, 0.0);
        assert_eq!(visual_origin(&scroll, &returned), origin);
        assert!(scroll.is_animating());
    }

    #[test]
    fn legacy_two_row_margins_preserve_reversal_continuity() {
        for direction in [-1.0, 1.0] {
            let old = frame(30, 0);
            let mut scroll = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
            scroll.integrate(2.0 * direction);
            scroll.submitted(1);
            scroll.integrate(-3.0 * direction);
            let origin = visual_origin(&scroll, &old);
            let next = frame((30.0 + 2.0 * direction) as u64, 1);
            scroll.reconcile_at(&next.windows[0], metrics(), false, 0.0);
            assert_eq!(visual_origin(&scroll, &next), origin);
        }
    }

    #[test]
    fn retired_margins_during_a_pending_commit_retire_the_gesture() {
        let old = wheel_frame(40, 0);
        for retained in [0, 1, 2] {
            let mut scroll = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
            scroll.integrate(8.0);
            scroll.submitted(1);
            let mut next = old.clone();
            next.windows[0]
                .overscan
                .retain(|edge| edge.row >= -retained && edge.row < 4 + retained);
            assert!(!scroll.reconcile_at(&next.windows[0], metrics(), true, 0.01));
        }
    }

    #[test]
    fn a_blocked_old_request_does_not_eat_a_new_reverse_pixel_gesture() {
        let old = wheel_frame(40, 0);
        let mut scroll = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        scroll.integrate(2.0);
        scroll.submitted(1);
        scroll.integrate(-0.25);
        let edge = wheel_frame(40, 1);
        scroll.reconcile_at(&edge.windows[0], metrics(), false, 0.0);
        assert_eq!(scroll.desired, -0.25);
        assert_eq!(scroll.offset(&edge, metrics()), 5.0);
        assert!(!scroll.is_animating());
    }

    #[test]
    fn no_margin_compatibility_does_not_invent_a_reverse_animation() {
        let mut old = wheel_frame(20, 0);
        old.windows[0].overscan.clear();
        let mut scroll = Vim9PixelScroll::new(&old.windows[0], metrics()).unwrap();
        scroll.integrate(3.0);
        assert_eq!(scroll.offset(&old, metrics()), 0.0);
        assert!(!scroll.is_animating());
        assert!(matches!(
            scroll.command(),
            Some(Vim9Command::ScrollView { lines: 3, .. })
        ));
        scroll.submitted(1);
        let next = wheel_frame(23, 1);
        scroll.reconcile_at(&next.windows[0], metrics(), false, 0.0);
        assert_eq!(scroll.offset(&next, metrics()), 0.0);
        assert!(!scroll.is_animating());
    }
}
