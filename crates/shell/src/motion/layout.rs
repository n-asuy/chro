use crate::shell::host::ShellHost;

use gpui::prelude::*;
use gpui::{
    point, px, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, Position, Size, Style, Window,
};

use super::tween::ValueTween;
use super::Motion;

pub trait LayoutMotionExt: IntoElement + Sized + 'static {
    fn animate_layout(self, id: impl Into<ElementId>, motion: Motion) -> LayoutMotion {
        LayoutMotion {
            element: self.into_any_element(),
            id: id.into(),
            motion,
            popped: super::presence::is_closing(),
        }
    }
}
impl<E: IntoElement + 'static> LayoutMotionExt for E {}

pub struct LayoutMotion {
    element: gpui::AnyElement,
    id: ElementId,
    motion: Motion,
    popped: bool,
}

struct LayoutState {
    origin: ValueTween<2>,
    size: Size<Pixels>,
}

impl Element for LayoutMotion {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let child = self.element.request_layout(window, cx);
        let now = ShellHost::now(cx);
        if self.popped {
            let size = window.with_element_state(
                id.expect("layout motion has an id"),
                |state: Option<LayoutState>, _| {
                    (
                        state.as_ref().map_or(Size::default(), |state| state.size),
                        state.unwrap_or_else(|| LayoutState {
                            origin: ValueTween {
                                from: [0.0; 2],
                                to: [0.0; 2],
                                changed_at: now,
                                motion: self.motion,
                            },
                            size: Size::default(),
                        }),
                    )
                },
            );
            let mut style = Style {
                position: Position::Absolute,
                ..Style::default()
            };
            style.size.width = size.width.into();
            style.size.height = size.height.into();
            (window.request_layout(style, [child], cx), ())
        } else {
            (child, ())
        }
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let now = ShellHost::now(cx);
        let offset = window.with_element_state(
            id.expect("layout motion has an id"),
            |state: Option<LayoutState>, window| {
                let target = [f32::from(bounds.origin.x), f32::from(bounds.origin.y)];
                let mut state = state.unwrap_or(LayoutState {
                    origin: ValueTween {
                        from: target,
                        to: target,
                        changed_at: now,
                        motion: self.motion,
                    },
                    size: bounds.size,
                });
                if !self.popped {
                    state.origin.retarget(target, self.motion, now);
                    state.size = bounds.size;
                }
                if crate::motion::elapsed(now, state.origin.changed_at)
                    < state.origin.motion.duration
                {
                    window.request_animation_frame();
                }
                let [left, top] = state.origin.value(now);
                (
                    point(px(left) - bounds.origin.x, px(top) - bounds.origin.y),
                    state,
                )
            },
        );
        window.with_element_offset(offset, |window| self.element.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element.paint(window, cx);
    }
}
