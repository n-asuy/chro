use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use ui_core::host::{Clock, Tick};

use gpui::prelude::*;
use gpui::{
    point, px, AnyElement, App, Bounds, ContentMask, Context, Element, ElementId, FocusHandle,
    GlobalElementId, InspectorElementId, LayoutId, Pixels, Point, Window,
};

use super::css_ease;

pub const POPUP_DURATION: Duration = Duration::from_millis(150);
pub const DIALOG_DURATION: Duration = Duration::from_millis(200);

#[derive(Clone, Copy)]
pub enum PopupSide {
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug)]
pub struct PresenceFrame {
    closing: bool,
    elapsed: Duration,
}

impl PresenceFrame {
    pub fn interactive(self) -> bool {
        !self.closing
    }

    pub fn opacity(self, duration: Duration) -> f32 {
        let progress = css_ease(self.elapsed.as_secs_f32() / duration.as_secs_f32());
        if self.closing {
            1.0 - progress
        } else {
            progress
        }
    }

    fn popup_offset(self, side: PopupSide) -> Point<Pixels> {
        let distance = if self.closing {
            0.0
        } else {
            2.0 * (1.0 - self.opacity(POPUP_DURATION))
        };
        match side {
            PopupSide::Top => point(px(0.0), px(distance)),
            PopupSide::Bottom => point(px(0.0), px(-distance)),
            PopupSide::Left => point(px(distance), px(0.0)),
            PopupSide::Right => point(px(-distance), px(0.0)),
        }
    }
}

struct Presence<T> {
    value: Option<T>,
    changed_at: Tick,
    closing: bool,
}

impl<T> Default for Presence<T> {
    fn default() -> Self {
        Self {
            value: None,
            changed_at: Tick(0),
            closing: false,
        }
    }
}

impl<T: Clone> Presence<T> {
    fn sample(
        &mut self,
        value: Option<T>,
        now: Tick,
        duration: Duration,
    ) -> Option<(T, PresenceFrame)> {
        if value.is_some() {
            if self.value.is_none() || self.closing {
                self.changed_at = now;
            }
            self.closing = false;
            self.value = value;
        } else if self.value.is_some() && !self.closing {
            self.changed_at = now;
            self.closing = true;
        }
        let elapsed = crate::motion::elapsed(now, self.changed_at);
        if self.closing && elapsed >= duration {
            self.value = None;
        }
        self.value.clone().map(|value| {
            (
                value,
                PresenceFrame {
                    closing: self.closing,
                    elapsed,
                },
            )
        })
    }
}

/// Owns the last render data, rather than delaying the application close action.
/// Dismissal and keyboard routing take effect before the retained pixels fade.
#[derive(Clone)]
pub struct SurfaceStore {
    entries: Rc<RefCell<HashMap<String, SurfaceEntry>>>,
    frame: Rc<Cell<u64>>,
    /// The shell's clock; presence fades are timed against it.
    clock: Rc<dyn Clock>,
}

struct SurfaceEntry {
    state: Box<dyn Any>,
    expires_at: Option<Tick>,
    last_frame: u64,
}

impl SurfaceStore {
    pub fn new(clock: Rc<dyn Clock>) -> Self {
        Self {
            entries: Rc::default(),
            frame: Rc::default(),
            clock,
        }
    }

    pub fn begin_frame(&self) {
        self.frame.set(self.frame.get().wrapping_add(1));
    }

    fn finish_frame(&self) {
        self.entries
            .borrow_mut()
            .retain(|_, entry| entry.last_frame == self.frame.get());
    }

    pub fn root(&self, element: AnyElement) -> AnyElement {
        SurfaceElement {
            element,
            inert: false,
            offset: Point::default(),
            animating: false,
            focus_id: None,
            frame: None,
            prune_store: Some(self.clone()),
        }
        .into_any_element()
    }

    pub fn is_mounted(&self, key: &str) -> bool {
        self.entries.borrow().get(key).is_some_and(|entry| {
            entry
                .expires_at
                .is_none_or(|deadline| self.clock.monotonic() < deadline)
        })
    }

    pub fn render<T: Clone + 'static>(
        &self,
        key: impl Into<String>,
        value: Option<T>,
        duration: Duration,
        render: impl FnOnce(T) -> AnyElement,
    ) -> Option<AnyElement> {
        let key = key.into();
        let value = if CURRENT_PRESENCE.get().is_some_and(|frame| frame.closing) {
            None
        } else {
            value
        };
        let sample = self.sample_at(&key, value, duration, self.clock.monotonic());
        sample.map(|(value, frame)| {
            let element = with_presence(frame, || render(value));
            SurfaceElement {
                element,
                inert: frame.closing,
                offset: Point::default(),
                animating: frame.elapsed < duration,
                focus_id: Some(gpui::SharedString::from(key).into()),
                frame: Some(frame),
                prune_store: None,
            }
            .into_any_element()
        })
    }
    /// Root popup content belongs above native child views. Keep this separate
    /// from inline presence surfaces and dialogs containing deferred selects.
    pub fn render_overlay<T: Clone + 'static>(
        &self,
        key: impl Into<String>,
        value: Option<T>,
        duration: Duration,
        render: impl FnOnce(T) -> AnyElement,
    ) -> Option<AnyElement> {
        self.render(key, value, duration, render)
            .map(|element| gpui::deferred(element).into_any_element())
    }

    fn sample_at<T: Clone + 'static>(
        &self,
        key: &str,
        value: Option<T>,
        duration: Duration,
        now: Tick,
    ) -> Option<(T, PresenceFrame)> {
        let mut entries = self.entries.borrow_mut();
        let entry = entries
            .entry(key.to_owned())
            .or_insert_with(|| SurfaceEntry {
                state: Box::new(Presence::<T>::default()),
                expires_at: None,
                last_frame: self.frame.get(),
            });
        entry.last_frame = self.frame.get();
        let sample = entry
            .state
            .downcast_mut::<Presence<T>>()
            .expect("surface key has one data type")
            .sample(value, now, duration);
        entry.expires_at = sample.as_ref().and_then(|(_, frame)| {
            frame
                .closing
                .then_some(now.saturating_add(duration.saturating_sub(frame.elapsed)))
        });
        if sample.is_none() {
            entries.remove(key);
        }
        sample
    }
}

thread_local! {
    static CURRENT_PRESENCE: Cell<Option<PresenceFrame>> = const { Cell::new(None) };
}

pub fn surface_interactive() -> bool {
    CURRENT_PRESENCE
        .get()
        .is_none_or(PresenceFrame::interactive)
}

fn with_presence<R>(frame: PresenceFrame, render: impl FnOnce() -> R) -> R {
    struct Reset(Option<PresenceFrame>);
    impl Drop for Reset {
        fn drop(&mut self) {
            CURRENT_PRESENCE.set(self.0);
        }
    }
    let _reset = Reset(CURRENT_PRESENCE.replace(Some(frame)));
    render()
}

/// Guards outside-click and keyboard callbacks as well as ordinary hit testing.
pub trait SurfaceListener<T> {
    fn surface_listener<E>(
        &self,
        listener: impl Fn(&mut T, &E, &mut Window, &mut Context<T>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static;
}

impl<T: 'static> SurfaceListener<T> for Context<'_, T> {
    fn surface_listener<E>(
        &self,
        listener: impl Fn(&mut T, &E, &mut Window, &mut Context<T>) + 'static,
    ) -> impl Fn(&E, &mut Window, &mut App) + 'static {
        let interactive = CURRENT_PRESENCE
            .get()
            .is_none_or(PresenceFrame::interactive);
        self.listener(move |view, event, window, cx| {
            if interactive {
                listener(view, event, window, cx);
            }
        })
    }
}

pub(super) fn is_closing() -> bool {
    CURRENT_PRESENCE.get().is_some_and(|frame| frame.closing)
}

pub trait SurfaceMotionExt: Styled + InteractiveElement + IntoElement + Sized + 'static {
    fn popup_motion(self, side: PopupSide) -> AnyElement {
        let frame = CURRENT_PRESENCE.get();
        let offset = frame.map_or(Point::default(), |frame| frame.popup_offset(side));
        self.surface_motion(POPUP_DURATION, offset)
    }

    fn dialog_content_motion(self) -> AnyElement {
        self.surface_motion(DIALOG_DURATION, Point::default())
    }

    fn palette_content_motion(self) -> AnyElement {
        let opacity = CURRENT_PRESENCE
            .get()
            .map_or(1.0, |frame| frame.opacity(DIALOG_DURATION));
        self.surface_motion(DIALOG_DURATION, point(px(0.0), px(-8.0 * (1.0 - opacity))))
    }

    fn question_button_motion(mut self, padding: f32) -> AnyElement {
        if let Some(frame) = CURRENT_PRESENCE.get() {
            let progress = (frame.elapsed.as_secs_f32() / 0.08).min(1.0);
            let spring = super::framer_spring_no_bounce_progress(progress);
            let scale = if frame.closing {
                1.0 - 0.15 * spring
            } else {
                0.85 + 0.15 * spring
            };
            let opacity = super::framer_ease_out((frame.elapsed.as_secs_f32() / 0.1).min(1.0));
            let opacity = if frame.closing {
                1.0 - opacity
            } else {
                opacity
            };
            let base_opacity = self.style().opacity.unwrap_or(1.0);
            self = self
                .text_size(px(11.5 * scale))
                .px(px(padding * scale))
                .py(px(5.0 * scale))
                .rounded(px(5.0 * scale))
                .opacity(base_opacity * opacity);
        }
        SurfaceElement {
            element: self
                .state_transition(gpui::StateTransition::none())
                .into_any_element(),
            inert: CURRENT_PRESENCE
                .get()
                .is_some_and(|frame| !frame.interactive()),
            offset: Point::default(),
            animating: false,
            focus_id: None,
            frame: None,
            prune_store: None,
        }
        .into_any_element()
    }

    fn toast_motion(self) -> AnyElement {
        let opacity = CURRENT_PRESENCE
            .get()
            .map_or(1.0, |frame| frame.opacity(POPUP_DURATION));
        self.surface_motion(POPUP_DURATION, point(px(0.0), px(8.0 * (1.0 - opacity))))
    }

    fn tooltip_motion(self, slide: f32) -> AnyElement {
        let offset = CURRENT_PRESENCE.get().map_or(0.0, |frame| {
            if frame.closing {
                0.0
            } else {
                slide * (1.0 - frame.opacity(POPUP_DURATION))
            }
        });
        self.surface_motion(POPUP_DURATION, point(px(0.0), px(offset)))
    }

    fn backdrop_motion(self, mut color: gpui::Rgba) -> Self {
        if let Some(frame) = CURRENT_PRESENCE.get() {
            color.a *= frame.opacity(POPUP_DURATION);
        }
        self.bg(color)
            .state_transition(gpui::StateTransition::new(Duration::ZERO, css_ease))
    }

    fn surface_motion(mut self, duration: Duration, offset: Point<Pixels>) -> AnyElement {
        if let Some(frame) = CURRENT_PRESENCE.get() {
            self.style().opacity = Some(frame.opacity(duration));
        }
        SurfaceElement {
            element: self
                .state_transition(gpui::StateTransition::new(Duration::ZERO, css_ease))
                .into_any_element(),
            inert: false,
            offset,
            animating: false,
            focus_id: None,
            frame: None,
            prune_store: None,
        }
        .into_any_element()
    }
}

impl<E: Styled + InteractiveElement + IntoElement + 'static> SurfaceMotionExt for E {}

/// Offsets affect paint bounds only; absolute popup layout and text stay intact.
struct SurfaceElement {
    element: AnyElement,
    inert: bool,
    offset: Point<Pixels>,
    animating: bool,
    focus_id: Option<ElementId>,
    frame: Option<PresenceFrame>,
    prune_store: Option<SurfaceStore>,
}

impl Element for SurfaceElement {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        self.focus_id.clone()
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        if self.animating {
            window.request_animation_frame();
        }
        (
            if let Some(frame) = self.frame {
                with_presence(frame, || self.element.request_layout(window, cx))
            } else {
                self.element.request_layout(window, cx)
            },
            (),
        )
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(id) = id {
            window.with_element_state(id, |state: Option<FocusHandle>, window| {
                let focus = state.unwrap_or_else(|| cx.focus_handle());
                if self.inert && focus.contains_focused(window, cx) {
                    window.blur(cx);
                }
                if !self.inert {
                    window.set_focus_handle(&focus, cx);
                }
                ((), focus)
            });
        }
        window.with_element_offset(self.offset, |window| {
            if self.inert {
                // Empty hit-test masks let pointer events reach the underlying UI.
                window.with_content_mask(
                    Some(ContentMask {
                        bounds: Bounds::default(),
                    }),
                    |window| self.element.prepaint(window, cx),
                );
            } else {
                self.element.prepaint(window, cx);
            }
        });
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
        if let Some(store) = &self.prune_store {
            // Descendant components have now sampled, including deferred menus.
            store.finish_frame();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn native_popup_paints_after_later_root_content(cx: &mut gpui::TestAppContext) {
        struct PopupFixture(Rc<RefCell<Vec<&'static str>>>);
        impl gpui::Render for PopupFixture {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                let popup_order = self.0.clone();
                let root_order = self.0.clone();
                let popup =
                    SurfaceStore::new(std::rc::Rc::new(crate::shell::host::ManualClock::new()))
                        .render_overlay("native-popup", Some(()), POPUP_DURATION, |_| {
                            gpui::canvas(
                                |_, _, _| (),
                                move |_, _, _, _| popup_order.borrow_mut().push("popup"),
                            )
                            .size_full()
                            .into_any_element()
                        })
                        .unwrap();
                gpui::div().size_full().child(popup).child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |_, _, _, _| root_order.borrow_mut().push("root"),
                    )
                    .size_full(),
                )
            }
        }
        let order = Rc::new(RefCell::new(Vec::new()));
        // Deferred draws are painted by a window frame, so the fixture is the
        // window's root view rather than an element drawn on its own.
        let (_view, cx) = cx.add_window_view(|_, _| PopupFixture(order.clone()));
        cx.run_until_parked();
        assert_eq!(*order.borrow(), ["root", "popup"]);
    }

    #[test]
    fn popup_retains_the_last_value_until_exit_finishes() {
        let now = Tick(1_000_000);
        let mut presence = Presence::default();
        let (_, enter) = presence
            .sample(Some("menu"), now, Duration::from_millis(150))
            .unwrap();
        assert_eq!(enter.opacity(Duration::from_millis(150)), 0.0);
        assert!(enter.interactive());
        let (_, open) = presence
            .sample(
                Some("updated"),
                now.saturating_add(Duration::from_millis(150)),
                Duration::from_millis(150),
            )
            .unwrap();
        assert_eq!(open.opacity(Duration::from_millis(150)), 1.0);
        let (value, exit) = presence
            .sample(
                None,
                now.saturating_add(Duration::from_millis(160)),
                Duration::from_millis(150),
            )
            .unwrap();
        assert_eq!(value, "updated");
        assert!(!exit.interactive());
        assert_eq!(exit.opacity(Duration::from_millis(150)), 1.0);
        assert!(presence
            .sample(
                None,
                now.saturating_add(Duration::from_millis(309)),
                Duration::from_millis(150)
            )
            .is_some());
        assert!(presence
            .sample(
                None,
                now.saturating_add(Duration::from_millis(310)),
                Duration::from_millis(150)
            )
            .is_none());
    }

    #[test]
    fn reopening_during_exit_starts_a_fresh_entrance() {
        let now = Tick(1_000_000);
        let duration = Duration::from_millis(150);
        let mut presence = Presence::default();
        presence.sample(Some(1), now, duration);
        presence.sample(None, now.saturating_add(duration), duration);
        let (value, frame) = presence
            .sample(
                Some(2),
                now.saturating_add(duration + Duration::from_millis(50)),
                duration,
            )
            .unwrap();
        assert_eq!(value, 2);
        assert!(frame.interactive());
        assert_eq!(frame.opacity(duration), 0.0);
        assert!(presence
            .sample(Some(2), now.saturating_add(duration * 2), duration)
            .is_some());
    }

    #[test]
    fn layers_have_independent_durations_and_popup_exit_has_no_slide() {
        let frame = PresenceFrame {
            closing: true,
            elapsed: Duration::from_millis(150),
        };
        assert_eq!(frame.opacity(Duration::from_millis(150)), 0.0);
        assert!(frame.opacity(Duration::from_millis(200)) > 0.0);
        assert_eq!(frame.popup_offset(PopupSide::Bottom), Point::default());
        let enter = PresenceFrame {
            closing: false,
            elapsed: Duration::ZERO,
        };
        assert_eq!(
            enter.popup_offset(PopupSide::Bottom),
            point(px(0.0), px(-2.0))
        );
        assert_eq!(enter.popup_offset(PopupSide::Top), point(px(0.0), px(2.0)));
        assert_eq!(
            enter.popup_offset(PopupSide::Right),
            point(px(-2.0), px(0.0))
        );
        assert_eq!(enter.popup_offset(PopupSide::Left), point(px(2.0), px(0.0)));
    }

    #[test]
    fn removing_a_surface_owner_releases_its_snapshot_and_restarts_entrance() {
        let store = SurfaceStore::new(std::rc::Rc::new(crate::shell::host::ManualClock::new()));
        let now = Tick(1_000_000);
        store.begin_frame();
        store.sample_at("owned-popup", Some(7), POPUP_DURATION, now);
        store.finish_frame();
        assert!(store.is_mounted("owned-popup"));
        store.begin_frame();
        store.finish_frame();
        assert!(!store.is_mounted("owned-popup"));
        store.begin_frame();
        let (_, frame) = store
            .sample_at(
                "owned-popup",
                Some(8),
                POPUP_DURATION,
                now.saturating_add(POPUP_DURATION),
            )
            .unwrap();
        assert_eq!(frame.opacity(POPUP_DURATION), 0.0);
    }

    #[test]
    fn nested_presence_restores_the_outer_input_policy() {
        assert!(surface_interactive());
        with_presence(
            PresenceFrame {
                closing: true,
                elapsed: Duration::ZERO,
            },
            || {
                assert!(!surface_interactive());
                with_presence(
                    PresenceFrame {
                        closing: false,
                        elapsed: Duration::ZERO,
                    },
                    || assert!(surface_interactive()),
                );
                assert!(!surface_interactive());
            },
        );
        assert!(surface_interactive());
    }

    #[test]
    fn initially_absent_surfaces_do_not_mount() {
        let mut presence = Presence::<usize>::default();
        assert!(presence
            .sample(None, Tick(1_000_000), Duration::from_millis(150))
            .is_none());
    }

    #[test]
    fn absent_menu_surfaces_build_zero_elements_across_a_resize() {
        let store = SurfaceStore::new(std::rc::Rc::new(crate::shell::host::ManualClock::new()));
        let mut built = 0;
        for _ in 0..241 {
            let element = store.render("message-navigation", None::<()>, POPUP_DURATION, |_| {
                built += 1;
                panic!("an absent menu must not construct its element tree")
            });
            assert!(element.is_none());
        }
        assert_eq!(built, 0);
    }
}
