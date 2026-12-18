//! Continuous logical-pixel motion for native Block and Chat transcripts.
//!
//! One instance belongs to one tab/pane, not to a window-wide input loop.
//! Frontends own the document, reading anchor, follow-live policy and frame
//! clock. This module owns only the presented position and its destination.
//! Use [`CanvasMotion::jump_to`] for precision touchpad/scrollbar movement;
//! the operating system has already supplied that movement and its momentum.
//! Use [`CanvasMotion::scroll_by`] for discrete wheels and
//! [`CanvasMotion::set_target`] for a growing live edge or explicit navigation.
//!
//! Keep the fractional position after motion settles. Paint, clipping and hit
//! testing must all use that same position. A terminal-backed projection may
//! split it into whole rows plus a fractional translation and one overscan row;
//! rounding the final position back to a row recreates the visible jump.

/// Toolkit-independent, critically damped motion in logical pixels.
///
/// The closed-form update uses elapsed seconds, so a 60 Hz display and a
/// 144 Hz display follow the same trajectory. Repeated output retargets the
/// existing motion without restarting an easing timer or losing velocity.
/// No animation, timer or allocation runs when the position has settled.
#[derive(Clone, Debug)]
pub struct CanvasMotion {
    position: f64,
    target: f64,
    velocity: f64,
    lower: f64,
    upper: f64,
    reduced_motion: bool,
}

impl Default for CanvasMotion {
    fn default() -> Self {
        Self::new(0.0)
    }
}

impl CanvasMotion {
    // About 95% of an ordinary wheel step arrives in 150 ms. Unlike a fixed
    // per-frame multiplier this remains the same on high-refresh displays.
    const RESPONSE: f64 = 32.0;
    const SETTLED_DISTANCE: f64 = 0.05;
    const SETTLED_SPEED: f64 = 0.5;
    const MAX_FRAME_GAP: f64 = 0.25;
    // Far above a bounded transcript's extent, while preventing overflow in
    // the spring even if a native allocation briefly reports bad geometry.
    const MAX_COORDINATE: f64 = 1.0e12;

    pub fn new(position: f64) -> Self {
        let position = if position.is_finite() {
            position.clamp(-Self::MAX_COORDINATE, Self::MAX_COORDINATE)
        } else {
            0.0
        };
        Self {
            position,
            target: position,
            velocity: 0.0,
            lower: -Self::MAX_COORDINATE,
            upper: Self::MAX_COORDINATE,
            reduced_motion: false,
        }
    }

    pub fn position(&self) -> f64 {
        self.position
    }

    pub fn target(&self) -> f64 {
        self.target
    }

    /// Current logical pixels per second; useful for diagnostics, not for
    /// applying an additional frontend inertia multiplier.
    pub fn velocity(&self) -> f64 {
        self.velocity
    }

    pub fn is_animating(&self) -> bool {
        self.position != self.target || self.velocity != 0.0
    }

    /// Update the valid scroll range after layout. Invalid geometry is ignored.
    /// Expanding the range never moves a reader; the host explicitly retargets
    /// the live edge only while its own follow-live state is enabled.
    pub fn set_bounds(&mut self, lower: f64, upper: f64) {
        if !lower.is_finite() || !upper.is_finite() || lower > upper {
            return;
        }
        self.lower = lower.clamp(-Self::MAX_COORDINATE, Self::MAX_COORDINATE);
        self.upper = upper.clamp(-Self::MAX_COORDINATE, Self::MAX_COORDINATE);
        self.position = self.clamp(self.position);
        self.target = self.clamp(self.target);
        self.reconcile_direction();
    }

    /// Move the destination without moving the presented pixels. Updating an
    /// unchanged destination does not restart or prolong the motion.
    pub fn set_target(&mut self, position: f64) {
        if !position.is_finite() {
            return;
        }
        self.target = self.clamp(position);
        if self.reduced_motion {
            self.jump_to(self.target);
        } else {
            self.reconcile_direction();
        }
    }

    /// Accumulate a discrete wheel step. Reversing direction starts at the
    /// presented position, so a fresh upward wheel does not first have to
    /// cancel a queued downward destination that has not been shown yet.
    pub fn scroll_by(&mut self, delta: f64) {
        if !delta.is_finite() || delta == 0.0 {
            return;
        }
        let pending = self.target - self.position;
        let reversing = (pending != 0.0 && pending.signum() != delta.signum())
            || (self.velocity != 0.0 && self.velocity.signum() != delta.signum());
        if reversing {
            self.cancel();
        }
        // Clamp the input before addition, so even a finite f64::MAX event
        // cannot overflow and poison all subsequent ordinary input.
        self.set_target(self.target + delta.clamp(-Self::MAX_COORDINATE, Self::MAX_COORDINATE));
    }

    /// Present an exact position immediately, cancelling any pending motion.
    /// Precision input should use `jump_to(position() + raw_pixel_delta)`.
    pub fn jump_to(&mut self, position: f64) {
        if !position.is_finite() {
            return;
        }
        self.position = self.clamp(position);
        self.target = self.position;
        self.velocity = 0.0;
    }

    /// Stop exactly where the reader is looking, retaining fractional pixels.
    pub fn cancel(&mut self) {
        self.target = self.position;
        self.velocity = 0.0;
    }

    /// Rebase coordinates after content above the reading anchor is inserted,
    /// removed or remeasured within the current bounds. Moving both coordinates by
    /// the same amount preserves the on-screen anchor and ongoing trajectory.
    /// If the bounds also change, use [`Self::rebase`] to avoid an intermediate
    /// clamp against either the old or the new extent.
    pub fn shift(&mut self, delta: f64) {
        if !delta.is_finite() || delta == 0.0 {
            return;
        }
        let delta = delta.clamp(-Self::MAX_COORDINATE, Self::MAX_COORDINATE);
        self.position = self.clamp(self.position + delta);
        self.target = self.clamp(self.target + delta);
        self.reconcile_direction();
    }

    /// Atomically update layout bounds and rebase a reading anchor.
    ///
    /// Unlike `set_bounds` followed by `shift`, this translates the old
    /// coordinates before clamping them to the new extent. Otherwise removing
    /// a prefix near the document end can clamp first and subtract the removed
    /// height a second time, visibly jumping away from the reading anchor.
    /// Invalid geometry leaves the entire previous state unchanged.
    pub fn rebase(&mut self, lower: f64, upper: f64, delta: f64) {
        if !lower.is_finite() || !upper.is_finite() || lower > upper || !delta.is_finite() {
            return;
        }
        self.lower = lower.clamp(-Self::MAX_COORDINATE, Self::MAX_COORDINATE);
        self.upper = upper.clamp(-Self::MAX_COORDINATE, Self::MAX_COORDINATE);
        let delta = delta.clamp(-Self::MAX_COORDINATE, Self::MAX_COORDINATE);
        self.position = self.clamp(self.position + delta);
        self.target = self.clamp(self.target + delta);
        self.reconcile_direction();
    }

    /// Honour the desktop's reduced-motion preference without losing an
    /// explicitly requested destination. Direct input stays exact in either mode.
    pub fn set_reduced_motion(&mut self, reduced: bool) {
        self.reduced_motion = reduced;
        if reduced {
            self.jump_to(self.target);
        }
    }

    /// Advance from the last displayed frame by elapsed seconds and return
    /// the new position. Hosts schedule another frame only while
    /// [`is_animating`](Self::is_animating) is true, and reset their frame clock
    /// on remap. A suspended/hidden tab settles instead of replaying old motion.
    pub fn advance(&mut self, dt_seconds: f64) -> f64 {
        if !dt_seconds.is_finite() || dt_seconds <= 0.0 || !self.is_animating() {
            return self.position;
        }
        if self.reduced_motion || dt_seconds > Self::MAX_FRAME_GAP {
            self.jump_to(self.target);
            return self.position;
        }

        // Analytic critically damped spring for a constant destination during
        // this frame: x(t) = target + (d + (v + w*d)*t) * exp(-w*t).
        let distance = self.position - self.target;
        let coefficient = self.velocity + Self::RESPONSE * distance;
        let decay = (-Self::RESPONSE * dt_seconds).exp();
        let next = self.target + (distance + coefficient * dt_seconds) * decay;
        let velocity = (self.velocity - Self::RESPONSE * coefficient * dt_seconds) * decay;

        // A live edge can move backwards when a progress line is rewritten or
        // a card collapses. A previously fast spring must not overshoot it.
        if (next - self.target) * distance <= 0.0
            || ((next - self.target).abs() <= Self::SETTLED_DISTANCE
                && velocity.abs() <= Self::SETTLED_SPEED)
        {
            self.jump_to(self.target);
        } else {
            self.position = self.clamp(next);
            self.velocity = velocity;
            self.reconcile_direction();
        }
        self.position
    }

    fn clamp(&self, position: f64) -> f64 {
        position.clamp(self.lower, self.upper)
    }

    fn reconcile_direction(&mut self) {
        let direction = self.target - self.position;
        if direction == 0.0
            || (self.velocity != 0.0 && self.velocity.signum() != direction.signum())
        {
            self.velocity = 0.0;
        }
    }
}
