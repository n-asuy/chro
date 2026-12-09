use std::time::Duration;

use ui_core::host::Tick;

use gpui::prelude::*;
use gpui::{App, ElementId, RenderOnce, Window};

use super::{ui_standard_ease, POPUP_DURATION};

#[derive(Clone, Copy)]
pub struct Motion {
    pub duration: Duration,
    pub easing: fn(f32) -> f32,
}

impl Motion {
    pub const fn new(milliseconds: u64, easing: fn(f32) -> f32) -> Self {
        Self {
            duration: Duration::from_millis(milliseconds),
            easing,
        }
    }
}

#[derive(Clone)]
pub struct ValueTween<const N: usize> {
    pub(super) from: [f32; N],
    pub(super) to: [f32; N],
    pub(super) changed_at: Tick,
    pub(super) motion: Motion,
}

impl<const N: usize> ValueTween<N> {
    pub fn new(target: [f32; N], motion: Motion, now: Tick) -> Self {
        Self {
            from: target,
            to: target,
            changed_at: now,
            motion,
        }
    }
    pub fn is_animating(&self, now: Tick) -> bool {
        self.from != self.to && crate::motion::elapsed(now, self.changed_at) < self.motion.duration
    }
    pub fn value(&self, now: Tick) -> [f32; N] {
        let elapsed = crate::motion::elapsed(now, self.changed_at);
        if elapsed >= self.motion.duration {
            return self.to;
        }
        let progress =
            (self.motion.easing)(elapsed.as_secs_f32() / self.motion.duration.as_secs_f32());
        std::array::from_fn(|index| {
            self.from[index] + (self.to[index] - self.from[index]) * progress
        })
    }

    pub fn retarget(&mut self, to: [f32; N], motion: Motion, now: Tick) {
        if self.to != to {
            self.from = self.value(now);
            self.to = to;
            self.changed_at = now;
            self.motion = motion;
        }
    }
}

pub trait TweenExt: IntoElement + Sized + 'static {
    fn tween(
        self,
        id: impl Into<ElementId>,
        target: f32,
        apply: impl FnOnce(Self, f32) -> Self + 'static,
    ) -> Tween<Self, 1> {
        self.tween_with(
            id,
            target,
            Motion {
                duration: POPUP_DURATION,
                easing: ui_standard_ease,
            },
            apply,
        )
    }

    fn tween_with(
        self,
        id: impl Into<ElementId>,
        target: f32,
        motion: Motion,
        apply: impl FnOnce(Self, f32) -> Self + 'static,
    ) -> Tween<Self, 1> {
        self.tween_values(id, [target], motion, move |element, [value]| {
            apply(element, value)
        })
    }

    fn tween_values<const N: usize>(
        self,
        id: impl Into<ElementId>,
        target: [f32; N],
        motion: Motion,
        apply: impl FnOnce(Self, [f32; N]) -> Self + 'static,
    ) -> Tween<Self, N> {
        Tween {
            element: self,
            id: id.into(),
            target,
            motion,
            apply: Box::new(apply),
        }
    }
}
impl<E: IntoElement + 'static> TweenExt for E {}

#[derive(IntoElement)]
pub struct Tween<E: IntoElement + 'static, const N: usize> {
    element: E,
    id: ElementId,
    target: [f32; N],
    motion: Motion,
    apply: Box<dyn FnOnce(E, [f32; N]) -> E>,
}

impl<E: IntoElement + 'static, const N: usize> RenderOnce for Tween<E, N> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let now = crate::shell::host::ShellHost::now(cx);
        let value = window.with_global_id(self.id, |id, window| {
            window.with_element_state(id, |state: Option<ValueTween<N>>, window| {
                let mut state = state.unwrap_or(ValueTween {
                    from: self.target,
                    to: self.target,
                    changed_at: now,
                    motion: self.motion,
                });
                state.retarget(self.target, self.motion, now);
                if state.from != state.to
                    && crate::motion::elapsed(now, state.changed_at) < state.motion.duration
                {
                    window.request_animation_frame();
                }
                (state.value(now), state)
            })
        });
        (self.apply)(self.element, value).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_tween_retargets_from_the_current_position() {
        let now = Tick(1_000_000);
        let motion = Motion::new(150, ui_standard_ease);
        let mut tween = ValueTween {
            from: [0.0],
            to: [16.0],
            changed_at: now,
            motion,
        };
        let midpoint = now.saturating_add(Duration::from_millis(75));
        let value = tween.value(midpoint);
        assert!((value[0] - 16.0 * ui_standard_ease(0.5)).abs() < 0.001);
        tween.retarget([0.0], motion, midpoint);
        assert_eq!(tween.value(midpoint), value);
        assert_eq!(tween.value(midpoint.saturating_add(POPUP_DURATION)), [0.0]);
    }

    #[test]
    fn retarget_uses_the_old_curve_before_changing_timing() {
        let now = Tick(1_000_000);
        let mut tween = ValueTween {
            from: [0.0, 10.0],
            to: [100.0, 20.0],
            changed_at: now,
            motion: Motion::new(100, |t| t),
        };
        let midpoint = now.saturating_add(Duration::from_millis(50));
        tween.retarget(
            [0.0, 0.0],
            Motion::new(220, super::super::framer_spring_bounce_progress),
            midpoint,
        );
        assert_eq!(tween.value(midpoint), [50.0, 15.0]);
        assert_eq!(
            tween.value(midpoint.saturating_add(Duration::from_millis(220))),
            [0.0, 0.0]
        );
    }

    #[test]
    fn unchanged_target_does_not_restart_or_change_the_curve() {
        let now = Tick(1_000_000);
        let mut tween = ValueTween {
            from: [0.0],
            to: [1.0],
            changed_at: now,
            motion: Motion::new(100, |t| t),
        };
        tween.retarget(
            [1.0],
            Motion::new(220, ui_standard_ease),
            now.saturating_add(Duration::from_millis(50)),
        );
        assert_eq!(
            tween.value(now.saturating_add(Duration::from_millis(100))),
            [1.0]
        );
    }
}
