//! A critically damped spring sampled per frame: screens slide and sheets
//! rise and fall with it, and never overshoot their resting place.
use std::time::{Duration, Instant};

/// The spring's response (iOS's default for sheets and navigation).
const RESPONSE: f32 = 0.3;
/// The residual below which the motion counts as finished (about 317 ms for
/// `RESPONSE = 0.3`, avoiding ~124 ms of sub-1% tail redraws on both screens).
const SETTLED: f32 = 0.01;

/// How far a critically damped spring has travelled after `t` seconds, 0..=1.
fn travelled(t: f32) -> f32 {
    let omega = std::f32::consts::TAU / RESPONSE;
    1. - (1. + omega * t) * (-omega * t).exp()
}

/// The time the spring takes to come within `SETTLED` of its target.
fn settling() -> Duration {
    let mut t = 0f32;
    while 1. - travelled(t) > SETTLED {
        t += 0.001;
    }
    Duration::from_secs_f32(t)
}

/// A value moving from `from` to `to` on the spring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub from: f32,
    pub to: f32,
    pub start: Instant,
    /// Slows the motion down (`> 1`) for checks that capture frames.
    pub scale: f32,
}

impl Motion {
    pub fn new(from: f32, to: f32, start: Instant) -> Self {
        Self {
            from,
            to,
            start,
            scale: 1.,
        }
    }

    /// The same motion, `scale` times slower.
    pub fn scaled(self, scale: f32) -> Self {
        Self { scale, ..self }
    }

    pub fn value(&self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.start).as_secs_f32() / self.scale;
        if t >= settling().as_secs_f32() {
            return self.to;
        }
        self.from + (self.to - self.from) * travelled(t)
    }

    pub fn is_finished(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start).as_secs_f32() / self.scale
            >= settling().as_secs_f32()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn settles_in_under_half_a_second() {
        let settle = settling();
        assert!(
            settle > Duration::from_millis(300) && settle < Duration::from_millis(500),
            "{settle:?}"
        );
    }
}
