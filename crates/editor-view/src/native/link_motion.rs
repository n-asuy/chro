//! CSS opacity timing for a link's native inline background.

pub(super) struct LinkOpacity {
    from: f32,
    target: f32,
    reverse_start: f32,
    shortening: f32,
    started_ms: f64,
    duration_ms: f64,
}

impl Default for LinkOpacity {
    fn default() -> Self {
        Self {
            from: 0.,
            target: 0.,
            reverse_start: 0.,
            shortening: 1.,
            started_ms: 0.,
            duration_ms: 0.,
        }
    }
}

impl LinkOpacity {
    pub fn sample(&mut self, now_ms: f64, target: f32) -> (f32, bool) {
        let progress = if self.duration_ms == 0. {
            1.
        } else {
            ((now_ms - self.started_ms) / self.duration_ms).clamp(0., 1.) as f32
        };
        let eased = gpui::css_easing::ease(progress);
        let value = self.from + (self.target - self.from) * eased;
        if target != self.target {
            // CSS Transitions' reversing shortening factor preserves velocity
            // and avoids restarting a full-duration fade after a brief hover.
            self.shortening = if target == self.reverse_start {
                (eased * self.shortening + (1. - self.shortening))
                    .abs()
                    .clamp(0., 1.)
            } else {
                1.
            };
            self.reverse_start = self.target;
            self.from = value;
            self.target = target;
            self.started_ms = now_ms;
            self.duration_ms = 150. * f64::from(self.shortening);
            return (value, value != target && self.duration_ms > 0.);
        }
        (value, progress < 1. && self.from != self.target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_uses_the_full_reference_curve_and_duration() {
        let mut motion = LinkOpacity::default();
        assert_eq!(motion.sample(0., 1.).0, 0.);
        for (time, expected) in [(37.5, 0.40851), (75., 0.80240), (112.5, 0.96046)] {
            let (value, running) = motion.sample(time, 1.);
            assert!((value - expected).abs() < 0.0001);
            assert!(running);
        }
        assert_eq!(motion.sample(150., 1.), (1., false));
    }

    #[test]
    fn leaving_mid_transition_preserves_value_and_shortens_the_reverse() {
        let mut motion = LinkOpacity::default();
        motion.sample(0., 1.);
        let before = motion.sample(75., 1.).0;
        assert_eq!(motion.sample(75., 0.).0, before);
        assert!(
            (motion.sample(75. + 150. * f64::from(before) / 2., 0.).0 - before * (1. - 0.80240))
                .abs()
                < 0.0001
        );
        assert_eq!(
            motion.sample(75. + 150. * f64::from(before), 0.),
            (0., false)
        );
    }
}
