//! Closed-form damped springs, sampled in seconds.
use std::collections::VecDeque;
use std::time::Instant;

/// A short trailing window filters noisy touch samples and forgets a held flick.
#[derive(Default)]
pub(super) struct Samples(VecDeque<(Instant, f32)>);

impl Samples {
    pub(super) fn record(&mut self, now: Instant, position: f32) -> f32 {
        self.0.push_back((now, position));
        while let Some(&(time, start)) = self.0.front() {
            let dt = now.duration_since(time).as_secs_f32();
            if dt <= 0.1 {
                // Coalesced events in one dispatch cannot establish a speed.
                return if dt >= 0.004 {
                    (position - start) / dt
                } else {
                    0.
                };
            }
            self.0.pop_front();
        }
        0.
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub from: f32,
    pub to: f32,
    pub start: Instant,
    pub scale: f32,
    velocity: f32,
    response: f32,
    damping: f32,
    tolerance: f32,
}

impl Motion {
    pub fn new(from: f32, to: f32, start: Instant) -> Self {
        Self {
            from,
            to,
            start,
            scale: 1.,
            velocity: 0.,
            response: 0.28,
            damping: 1.,
            tolerance: 0.005,
        }
    }

    pub fn snappy(from: f32, to: f32, start: Instant) -> Self {
        Self {
            response: 0.21,
            damping: 0.88,
            tolerance: 0.001,
            ..Self::new(from, to, start)
        }
    }

    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn keyboard(from: f32, to: f32, start: Instant) -> Self {
        Self {
            response: 0.23,
            damping: 1.05,
            tolerance: 0.5,
            ..Self::new(from, to, start)
        }
    }

    /// Initial progress per second, positive toward the target.
    pub fn with_velocity(self, velocity: f32) -> Self {
        Self { velocity, ..self }
    }

    pub(super) fn with_speed(self, units_per_second: f32) -> Self {
        if self.from == self.to {
            self
        } else {
            self.with_velocity(units_per_second / (self.to - self.from))
        }
    }

    pub fn scaled(self, scale: f32) -> Self {
        Self { scale, ..self }
    }

    // Solve for the remaining fraction r with r(0)=1, r'(0)=-velocity.
    // Return both position and speed so crossing the target cannot stop a flick.
    fn sample(&self, now: Instant) -> (f32, bool) {
        let t = now.saturating_duration_since(self.start).as_secs_f32() / self.scale;
        let w = std::f32::consts::TAU / self.response;
        let a = self.damping * w;
        let b = a - self.velocity;
        let d = (w * w - a * a).abs().sqrt();
        let (c, s) = if self.damping > 1. {
            let slow = ((-a + d) * t).exp();
            let fast = ((-a - d) * t).exp();
            ((slow + fast) * 0.5, (slow - fast) / (2. * d))
        } else {
            let decay = (-a * t).exp();
            if self.damping == 1. {
                (decay, t * decay)
            } else {
                (decay * (d * t).cos(), decay * (d * t).sin() / d)
            }
        };
        let remaining = c + b * s;
        let speed = -self.velocity * c + (a * self.velocity - w * w) * s;
        let span = self.to - self.from;
        let done = t > 0. && span.abs() * remaining.hypot(speed / w) <= self.tolerance;
        (
            if done {
                self.to
            } else {
                self.from + span * (1. - remaining)
            },
            done,
        )
    }

    pub fn value(&self, now: Instant) -> f32 {
        self.sample(now).0
    }
    pub fn is_finished(&self, now: Instant) -> bool {
        self.sample(now).1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn rises_monotonically_without_overshoot_and_settles() {
        let start = Instant::now();
        let motion = Motion::new(0., 1., start);
        let mut last = 0.;
        for ms in (0..600).step_by(10) {
            let v = motion.value(start + Duration::from_millis(ms));
            assert!(v >= last && v <= 1., "{ms} ms: {v}");
            last = v;
        }
        assert_eq!(motion.value(start + Duration::from_secs(1)), 1.);
        assert!(motion.is_finished(start + Duration::from_secs(1)));
        assert!(!motion.is_finished(start + Duration::from_millis(100)));
    }

    #[test]
    fn starts_from_where_a_drag_left_it() {
        let start = Instant::now();
        let falling = Motion::new(0.6, 0., start);
        assert_eq!(falling.value(start), 0.6);
        assert!(falling.value(start + Duration::from_millis(100)) < 0.6);
        assert_eq!(falling.value(start + Duration::from_secs(1)), 0.);
    }

    #[test]
    fn both_presets_keep_signed_release_speed() {
        let start = Instant::now();
        for motion in [Motion::new(0.7, 1., start), Motion::snappy(0.7, 0., start)] {
            let m = motion.with_speed(-2.);
            let speed = (m.value(start + Duration::from_micros(100)) - m.from) * 10000.;
            assert!((speed + 2.).abs() < 0.05);
        }
    }

    #[test]
    fn compact_menu_arrives_before_navigation() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let menu = Motion::snappy(0., 1., start);
        assert!(menu.value(at(190)) > 0.99);
        assert!(menu.value(at(220)) > 1.);
    }

    #[test]
    fn settles_in_under_half_a_second() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let normal = Motion::new(0., 1., start);
        assert!(!normal.is_finished(at(300)));
        assert!(normal.is_finished(at(490)));
    }
}
