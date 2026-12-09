//! Bringing the app and its windows to the foreground. Every activation
//! goes through here, so a process that must stay in the background, a
//! parity capture on a Mac someone else is using, switches it off once.

use std::cell::Cell;

use gpui::{App, Window};

thread_local! {
    /// Read and set on the UI thread, which owns every window.
    static SUPPRESSED: Cell<bool> = const { Cell::new(false) };
}

/// From now on nothing brings the app or a window to the foreground.
pub fn suppress() {
    SUPPRESSED.with(|suppressed| suppressed.set(true));
}

/// Whether activation is switched off (see [`suppress`]).
pub fn suppressed() -> bool {
    SUPPRESSED.with(Cell::get)
}

/// Brings the app to the foreground, unless activation is switched off.
pub fn app(cx: &mut App) {
    if !suppressed() {
        cx.activate(true);
    }
}

/// Brings `window` to the front and gives it keyboard input, unless
/// activation is switched off.
pub fn window(window: &Window) {
    if !suppressed() {
        window.activate_window();
    }
}

#[cfg(test)]
mod tests {
    use gpui::{div, Render};

    struct Empty;
    impl Render for Empty {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            div()
        }
    }

    #[gpui::test]
    fn a_suppressed_process_activates_no_window(cx: &mut gpui::TestAppContext) {
        let first = cx.add_window(|_, _| Empty);
        let second = cx.add_window(|_, _| Empty);
        let active = |handle: gpui::WindowHandle<Empty>, cx: &mut gpui::TestAppContext| {
            handle
                .update(cx, |_, window, _| window.is_window_active())
                .unwrap()
        };
        first
            .update(cx, |_, window, _| super::window(window))
            .unwrap();
        cx.run_until_parked();
        assert!(active(first, cx), "activation brings the window forward");
        super::suppress();
        second
            .update(cx, |_, window, _| super::window(window))
            .unwrap();
        cx.update(super::app);
        cx.run_until_parked();
        assert!(!active(second, cx), "a suppressed process leaves it behind");
        assert!(active(first, cx));
    }
}
