//! Motion policy shared by every surface: the easing curves the reference
//! stylesheet names, the eased blend between an element's resting, hover,
//! pressed and focused colors, and the system's reduced-motion preference.

pub mod ambient;
pub mod frame;
mod layout;
mod presence;
mod rect;
mod reveal;
mod select;
mod selection;
mod tween;
mod viewport;

pub use layout::LayoutMotionExt;
pub use presence::*;
pub use rect::RectOverlay;
pub use reveal::{RevealExt, RevealTracker};
pub use select::Select;
pub use selection::{selected_ranges, SelectionLayers, SelectionTarget};
pub use tween::{Motion, TweenExt, ValueTween};
pub use viewport::ViewportHeightLimit;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::{App, StateTransition};
use ui_core::MOTION;

static REDUCED_MOTION: AtomicBool = AtomicBool::new(false);

/// Installs the app-wide state transition and reads the motion preference.
pub fn init(cx: &mut App) {
    // Color and opacity blends are dissolves, not movement, so they stay on
    // when the system asks to reduce motion. The reference behaves the same in
    // practice: its rows, tabs and conversation controls declare their own
    // `transition-colors`, which the reduced-motion rule does not override.
    cx.set_default_state_transition(Some(StateTransition::new(
        Duration::from_millis(MOTION.fast),
        ui_standard_ease,
    )));
    // Scroll containers get the platform physics a browser view has on
    // macOS: rubber-banding at the ends, momentum into the overscroll, and
    // gestures latched to the container they started in.
    cx.set_elastic_scrolling(true);
    sync_with_system(cx);
}

/// Re-reads the host's motion preference. Call whenever a window becomes
/// active, which is when a changed accessibility setting is first observable.
pub fn sync_with_system(cx: &App) {
    REDUCED_MOTION.store(
        crate::shell::host::ShellHost::clock(cx)
            .environment()
            .reduced_motion,
        Ordering::Relaxed,
    );
}

thread_local! {
    /// Read and set on the UI thread, which owns all motion.
    static LANDS_AT_ONCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Makes motion land on its target at once and request no frames, for a host
/// clock that stands still ([`crate::parity_probe::FrozenClock`] in a parity
/// capture): on such a clock no animation would ever finish, and a frame
/// shows the state every animation is heading to.
pub fn land_at_once(enabled: bool) {
    LANDS_AT_ONCE.with(|lands| lands.set(enabled));
}

/// How long ago `since` was at `now`, as motion counts it: unbounded while
/// motion lands at once, so every animation reads as finished.
pub fn elapsed(now: ui_core::host::Tick, since: ui_core::host::Tick) -> Duration {
    if lands_at_once() {
        Duration::MAX
    } else {
        now.saturating_duration_since(since)
    }
}

/// Whether motion lands at once (see [`land_at_once`]).
pub fn lands_at_once() -> bool {
    LANDS_AT_ONCE.with(std::cell::Cell::get)
}

/// Whether the user asked the system to reduce motion. Movement the reference
/// skips under `prefers-reduced-motion` (view fades, disclosure reveals)
/// switches states immediately while this is true.
pub fn reduced_motion() -> bool {
    REDUCED_MOTION.load(Ordering::Relaxed)
}

/// `--ease-standard`: state and color changes.
pub fn ui_standard_ease(progress: f32) -> f32 {
    cubic_bezier_ease(progress, 0.4, 0.0, 0.2, 1.0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CssEasing {
    Linear,
    Ease,
    EaseInOut,
    EaseOut,
    EdgeOut,
    UiStandard,
    Spring,
}

impl CssEasing {
    pub fn sample(self, progress: f64) -> f64 {
        let p = progress.clamp(0.0, 1.0);
        match self {
            Self::Linear => p,
            Self::Ease => crate::motion::cubic_bezier_ease_f64(p, 0.25, 0.1, 0.25, 1.0),
            Self::EaseInOut => crate::motion::cubic_bezier_ease_f64(p, 0.42, 0.0, 0.58, 1.0),
            Self::EaseOut => crate::motion::cubic_bezier_ease_f64(p, 0.0, 0.0, 0.58, 1.0),
            Self::EdgeOut => crate::motion::cubic_bezier_ease_f64(p, 0.22, 1.0, 0.36, 1.0),
            Self::UiStandard => crate::motion::cubic_bezier_ease_f64(p, 0.4, 0.0, 0.2, 1.0),
            Self::Spring => crate::motion::edge_spring_f64(p),
        }
    }
}

/// The CSS `ease` keyword.
pub fn css_ease(progress: f32) -> f32 {
    CssEasing::Ease.sample(progress as f64) as f32
}

/// Tailwind's `ease-out`.
pub fn tailwind_ease_out(progress: f32) -> f32 {
    cubic_bezier_ease(progress, 0.0, 0.0, 0.2, 1.0)
}

/// Framer Motion's `easeOut`.
pub fn framer_ease_out(progress: f32) -> f32 {
    CssEasing::EaseOut.sample(progress as f64) as f32
}

/// CSS `ease-in-out`, used independently on each side of a keyframe.
#[cfg(test)]
pub fn css_ease_in_out(progress: f32) -> f32 {
    CssEasing::EaseInOut.sample(progress as f64) as f32
}

/// `--edge-ease-out` (distinct from Tailwind's curve).
#[cfg(test)]
pub fn edge_ease_out(progress: f32) -> f32 {
    CssEasing::EdgeOut.sample(progress as f64) as f32
}

/// CSS linear() from --edge-spring. Omitted positions are distributed
/// between their neighbours, including the 0.009 stop at 1.05%.
#[cfg(test)]
pub fn edge_spring(progress: f32) -> f32 {
    edge_spring_f64(progress as f64) as f32
}

pub fn edge_spring_f64(progress: f64) -> f64 {
    const STOPS: &[(f64, f64)] = &[
        (0.0, 0.0),
        (0.0105, 0.009),
        (0.021, 0.035),
        (0.044, 0.141),
        (0.129, 0.723),
        (0.167, 0.938),
        (0.199, 1.017),
        (0.231, 1.041),
        (0.262, 1.039),
        (0.334, 1.014),
        (0.415, 0.999),
        (0.5, 0.996),
        (1.0, 1.0),
    ];
    let t = progress.clamp(0.0, 1.0);
    for stops in STOPS.windows(2) {
        let [(a, from), (b, to)] = [stops[0], stops[1]];
        if t <= b {
            return from + (to - from) * (t - a) / (b - a);
        }
    }
    1.0
}

pub fn cubic_bezier_ease(progress: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    cubic_bezier_ease_f64(progress as f64, x1 as f64, y1 as f64, x2 as f64, y2 as f64) as f32
}

/// Chromium gfx::CubicBezier's spline-seeded solve, used by Blink's CSS
/// timing functions. Retain its polynomial order, four Newton iterations and
/// default epsilon; a more accurate solver produces different CSS progress.
pub fn cubic_bezier_ease_f64(progress: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    const EPSILON: f64 = 1e-7;
    const SPLINE_SAMPLES: usize = 11;
    const MAX_NEWTON_ITERATIONS: usize = 4;
    let x = progress.clamp(0.0, 1.0);
    if x == 0.0 || x == 1.0 {
        return x;
    }
    let cx = 3.0 * x1;
    let bx = 3.0 * (x2 - x1) - cx;
    let ax = 1.0 - cx - bx;
    let cy = 3.0 * y1;
    let by = 3.0 * (y2 - y1) - cy;
    let ay = 1.0 - cy - by;
    let sample_x = |t: f64| ((ax * t + bx) * t + cx) * t;
    let sample_y = |t: f64| ((ay * t + by) * t + cy) * t;
    let derivative_x = |t: f64| (3.0 * ax * t + 2.0 * bx) * t + cx;
    let delta = 1.0 / (SPLINE_SAMPLES - 1) as f64;
    let spline: [f64; SPLINE_SAMPLES] = std::array::from_fn(|i| sample_x(i as f64 * delta));
    let (mut lo, mut hi, mut t) = (0.0, 1.0, x);
    for i in 1..SPLINE_SAMPLES {
        if x <= spline[i] {
            hi = delta * i as f64;
            lo = hi - delta;
            t = lo + (hi - lo) * (x - spline[i - 1]) / (spline[i] - spline[i - 1]);
            break;
        }
    }
    let mut error = 0.0;
    for _ in 0..MAX_NEWTON_ITERATIONS {
        error = sample_x(t) - x;
        if error.abs() < EPSILON {
            return sample_y(t);
        }
        let slope = derivative_x(t);
        if slope.abs() < EPSILON {
            break;
        }
        t -= error / slope;
    }
    if error.abs() < EPSILON {
        return sample_y(t);
    }
    while lo < hi {
        let value = sample_x(t);
        if (value - x).abs() < EPSILON {
            return sample_y(t);
        }
        if x > value {
            lo = t;
        } else {
            hi = t;
        }
        t = (hi + lo) * 0.5;
    }
    sample_y(t)
}

pub fn framer_spring_no_bounce_progress(progress: f32) -> f32 {
    let progress = progress.clamp(0.0, 1.0);
    if progress == 1.0 {
        return 1.0;
    }
    // Framer Motion 11.15 findSpring for any duration with bounce=0 resolves
    // to the same normalized critically-damped response (ω * duration).
    const NORMALIZED_FREQUENCY: f32 = 9.233_414;
    1.0 - (-NORMALIZED_FREQUENCY * progress).exp() * (1.0 + NORMALIZED_FREQUENCY * progress)
}

/// Duration-normalized response for a spring with bounce 0.1 and zero velocity.
pub fn framer_spring_bounce_progress(progress: f32) -> f32 {
    let progress = progress.clamp(0.0, 1.0);
    if progress == 1.0 {
        return 1.0;
    }
    const FREQUENCY: f32 = 8.480_845;
    const DAMPED: f32 = 3.696_714_4;
    1.0 - (-0.9 * FREQUENCY * progress).exp()
        * ((0.9 * FREQUENCY / DAMPED) * (DAMPED * progress).sin() + (DAMPED * progress).cos())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounce_spring_has_exact_endpoints_and_a_small_overshoot() {
        assert_eq!(framer_spring_bounce_progress(0.0), 0.0);
        assert_eq!(framer_spring_bounce_progress(1.0), 1.0);
        assert_eq!(framer_spring_bounce_progress(2.0), 1.0);
        assert!((framer_spring_bounce_progress(0.5) - 0.962_33).abs() < 0.001);
        let peak = (0..=1000)
            .map(|step| framer_spring_bounce_progress(step as f32 / 1000.0))
            .fold(0.0_f32, f32::max);
        assert!(peak > 1.0 && peak < 1.002);
    }

    #[test]
    fn easing_curves_match_their_css_definitions() {
        assert_eq!(ui_standard_ease(0.0), 0.0);
        assert_eq!(ui_standard_ease(1.0), 1.0);
        assert!((ui_standard_ease(0.5) - 0.775_56).abs() < 0.001);
        assert!((tailwind_ease_out(0.5) - 0.839_25).abs() < 0.001);
        assert!((framer_ease_out(0.5) - 0.684_64).abs() < 0.001);
        assert!((framer_spring_no_bounce_progress(0.5) - 0.944_477).abs() < 0.000_1);
    }
}

#[cfg(test)]
mod edge_curve_tests {
    use super::*;
    #[test]
    fn original_edge_spring_keeps_all_authored_stops_and_overshoot() {
        for (x, y) in [
            (0.0, 0.0),
            (0.0105, 0.009),
            (0.021, 0.035),
            (0.044, 0.141),
            (0.129, 0.723),
            (0.167, 0.938),
            (0.199, 1.017),
            (0.231, 1.041),
            (0.262, 1.039),
            (0.334, 1.014),
            (0.415, 0.999),
            (0.5, 0.996),
            (1.0, 1.0),
        ] {
            assert!((edge_spring(x) - y).abs() < 0.00001);
        }
        assert!((edge_ease_out(0.5) - 0.96138).abs() < 0.0001);
        assert!((css_ease_in_out(0.25) - 0.12916).abs() < 0.0001);
    }
}

#[cfg(test)]
mod browser_bezier_progress_tests {
    #[test]
    fn css_progress_matches_measured_browser_timing_function_samples() {
        let spec: serde_json::Value = serde_json::from_str(include_str!(
            "../testdata/20261124-edge-pixel-parity/reference-bezier-progress.json"
        ))
        .unwrap();
        for case in spec["cases"].as_array().unwrap() {
            let controls = case["control_points"].as_array().unwrap();
            let actual = super::cubic_bezier_ease_f64(
                case["phase"].as_f64().unwrap(),
                controls[0].as_f64().unwrap(),
                controls[1].as_f64().unwrap(),
                controls[2].as_f64().unwrap(),
                controls[3].as_f64().unwrap(),
            );
            let expected = case["reference_progress"].as_f64().unwrap();
            // WAAPI serializes double precision; its normalized time may differ
            // by one double ULP. This does not alter the zero-threshold pixel diff.
            assert!(
                (actual - expected).abs() <= f64::EPSILON,
                "{case}: {actual} != {expected}"
            );
        }
    }
}
