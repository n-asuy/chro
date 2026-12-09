//! A touch that rests on an element (UIKit's long press, the phone's form of
//! a desktop right click). GPUI recognises the gesture; an element claims it
//! by preventing the default, so the tap that would follow is not delivered.
use gpui::{
    canvas, prelude::*, App, DispatchPhase, HitboxBehavior, IntoElement, LongPressEvent,
    MouseButton, MouseDownEvent, TouchPhase, Window,
};
use std::rc::Rc;

/// An invisible layer filling its (relatively positioned) parent that runs
/// `handler` on a long press there, or on a secondary click with a pointer.
/// Its hitbox does not block the parent's own clicks.
pub fn long_press_target(handler: impl Fn(&mut Window, &mut App) + 'static) -> impl IntoElement {
    let handler = Rc::new(handler);
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let on_press = handler.clone();
            let target = hitbox.clone();
            window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && event.phase == TouchPhase::Started
                    && !window.default_prevented()
                    && target.is_hovered(window)
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    on_press(window, cx);
                }
            });
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Right
                    && hitbox.is_hovered(window)
                {
                    cx.stop_propagation();
                    handler(window, cx);
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}
