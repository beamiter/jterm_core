//! Finger motion on backends that report a real stop and supply no momentum.
//! Times are seconds on the owning pixel controller's monotonic clock.
#[derive(Clone, Debug, Default)]
pub(super) enum Kinetic {
    #[default]
    Idle,
    Tracking {
        last: f64,
        pending: f64,
        speed: f64,
        samples: u8,
    },
    Coasting {
        last: f64,
        speed: f64,
    },
}

impl Kinetic {
    // Track in logical pixels per second, independent of monitor scale. Limit
    // travel in display rows too, so tiny fonts cannot produce large jumps.
    const PAUSE: f64 = 0.060;
    const DECAY: f64 = 0.105;

    pub(super) fn record(&mut self, pixels: f64, now: f64) {
        if let Self::Tracking {
            last,
            pending,
            speed,
            samples,
        } = self
        {
            let dt = now - *last;
            if (0.0..Self::PAUSE).contains(&dt) && pixels.signum() == speed.signum() {
                // Coalesced dispatch can give several events the same time.
                // Don't convert one batch into a fling by dividing by zero.
                *pending += pixels;
                if dt >= 0.003 {
                    let recent = *pending / dt;
                    *speed = if *samples == 0 {
                        recent
                    } else {
                        // Smooth high-rate sample jitter. Give braking priority.
                        let weight = 1.0 - (-dt / 0.024).exp();
                        (*speed + (recent - *speed) * weight)
                            .clamp(-recent.abs() * 2.0, recent.abs() * 2.0)
                    };
                    *samples = samples.saturating_add(1);
                    *last = now;
                    *pending = 0.0;
                }
                return;
            }
        }
        // A new contact, reversal or pause invalidates the old velocity.
        *self = Self::Tracking {
            last: now,
            pending: 0.0,
            speed: pixels.signum(),
            samples: 0,
        };
    }

    pub(super) fn release(&mut self, now: f64, height: f64) -> bool {
        let Self::Tracking {
            last,
            speed,
            samples,
            ..
        } = *self
        else {
            return false;
        };
        *self = Self::Idle;
        let age = now - last;
        if samples < 2 || !(0.0..Self::PAUSE).contains(&age) {
            return false;
        }
        let speed = speed * (-age / 0.040).exp();
        if speed.abs() < 120.0 {
            return false;
        }
        let limit = (height * 120.0).min(3200.0);
        *self = Self::Coasting {
            last: now,
            speed: speed.clamp(-limit, limit),
        };
        true
    }

    pub(super) fn advance(&mut self, now: f64) -> f64 {
        let Self::Coasting { last, speed } = *self else {
            return 0.0;
        };
        let dt = now - last;
        if dt <= 0.0 {
            return 0.0;
        }
        if dt > 0.120 {
            // A stalled or suspended frame clock must not teleport the view.
            *self = Self::Idle;
            return 0.0;
        }
        // Integrate the exponential exactly down to a fixed speed, even when
        // the last frame straddles the cutoff. No integer-row snap at rest.
        let next = speed * (-dt / Self::DECAY).exp();
        if next.abs() <= 8.0 {
            *self = Self::Idle;
            (speed - speed.signum() * 8.0) * Self::DECAY
        } else {
            *self = Self::Coasting {
                last: now,
                speed: next,
            };
            (speed - next) * Self::DECAY
        }
    }

    pub(super) fn active(&self) -> bool {
        matches!(self, Self::Coasting { .. })
    }

    pub(super) fn blocked(&mut self, lines: i32) {
        if let Self::Tracking { speed, .. } | Self::Coasting { speed, .. } = self {
            if speed.signum() == f64::from(lines).signum() {
                *self = Self::Idle;
            }
        }
    }
}
