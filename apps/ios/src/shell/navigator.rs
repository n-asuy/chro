//! The workspace's navigation stack: the root tabs at the bottom of it,
//! screens pushed above them sliding in from the right, and the edge swipe
//! that takes the top one back. Screens come from a factory; a route the
//! factory does not build yet is not offered (`can_open`), so no control
//! opens a screen that is not there.
//!
//! The root reaches the window's bottom edge, so its tab bar can sit over the
//! home indicator; pushed screens end above the home indicator and the
//! keyboard. The screen under the top one is clipped to what the top one
//! leaves uncovered, which takes its UIKit views (drawn above everything
//! GPUI draws) out of the way of the screen sliding over them.
use super::motion::{Motion, Samples};
use super::route::Route;
use crate::theme::ThemeExt;
use gpui::{
    div, linear_color_stop, linear_gradient, prelude::*, px, AnyView, App, BackGestureEvent,
    BackGesturePhase, Context, IntoElement, Pixels, Window,
};
use std::rc::Rc;
use std::time::Instant;

/// The screens of a workspace: whether a route has one (answered without
/// building it, so a control can be offered or hidden), and building it.
#[derive(Clone)]
pub struct ScreenFactory {
    pub has: HasScreen,
    pub build: BuildScreen,
}

/// Whether a route has a screen.
pub type HasScreen = Rc<dyn Fn(&Route, &App) -> bool>;
/// The screen of a route, or `None` when it does not exist.
pub type BuildScreen = Rc<dyn Fn(&Route, &mut Window, &mut App) -> Option<AnyView>>;

/// How far the screen under the top one moves left while the top one covers it.
const PARALLAX: f32 = 0.3;

struct Page {
    route: Route,
    view: AnyView,
}

/// What the top of the stack is doing. `visible` is how much of the top
/// screen covers the one under it: 1 at rest, 0 off to the right.
enum Transition {
    Pushing(Motion),
    Popping { page: Page, motion: Motion },
    Dragging { progress: f32, samples: Samples },
    Settling(Motion),
}

pub struct Navigator {
    root: AnyView,
    pages: Vec<Page>,
    factory: ScreenFactory,
    transition: Option<Transition>,
    /// Slows the motion down (`-ChroMotionScale`).
    motion_scale: f32,
}

impl Navigator {
    pub fn new(root: AnyView, factory: ScreenFactory) -> Self {
        Self {
            root,
            pages: Vec::new(),
            factory,
            transition: None,
            motion_scale: 1.,
        }
    }

    pub fn with_motion_scale(mut self, scale: Option<f32>) -> Self {
        self.motion_scale = scale.unwrap_or(1.);
        self
    }

    pub fn routes(&self) -> Vec<Route> {
        self.pages.iter().map(|p| p.route.clone()).collect()
    }

    /// Keep the root live throughout transitions, including an interactive pop.
    pub(crate) fn root_is_covered(&self) -> bool {
        !self.pages.is_empty() && self.transition.is_none()
    }

    pub fn top(&self) -> Option<&Route> {
        self.pages.last().map(|p| &p.route)
    }

    /// Two pages can have the same route but own different live resources.
    pub(crate) fn top_view(&self) -> Option<&AnyView> {
        self.pages.last().map(|page| &page.view)
    }

    /// Whether `route` has a screen, so a control that opens it may be shown.
    /// Whether `route` has a screen, so a control that opens it may be
    /// shown. Answered without building the screen.
    pub fn can_open(&self, route: &Route, _window: &mut Window, cx: &mut App) -> bool {
        (self.factory.has)(route, cx)
    }

    /// Pushes `route`'s screen; false when that screen does not exist.
    pub fn push(&mut self, route: Route, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(view) = (self.factory.build)(&route, window, cx) else {
            return false;
        };
        self.pages.push(Page { route, view });
        self.transition = Some(Transition::Pushing(
            Motion::new(0., 1., Instant::now()).scaled(self.motion_scale),
        ));
        cx.notify();
        true
    }

    pub fn pop(&mut self, cx: &mut Context<Self>) {
        self.pop_from(1., 0., cx);
    }

    fn pop_from(&mut self, visible: f32, speed: f32, cx: &mut Context<Self>) {
        if let Some(page) = self.pages.pop() {
            self.transition = Some(Transition::Popping {
                page,
                motion: Motion::new(visible, 0., Instant::now())
                    .with_speed(speed)
                    .scaled(self.motion_scale),
            });
            cx.notify();
        }
    }

    /// Replaces the whole stack above the root, without motion.
    pub fn reset(&mut self, routes: Vec<Route>, window: &mut Window, cx: &mut Context<Self>) {
        self.pages = routes
            .into_iter()
            .filter_map(|route| {
                (self.factory.build)(&route, window, cx).map(|view| Page { route, view })
            })
            .collect();
        self.transition = None;
        cx.notify();
    }

    /// Swaps the top screen in place (the project switcher keeps the tab, changes the project).
    pub fn replace_top(
        &mut self,
        route: Route,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(view) = (self.factory.build)(&route, window, cx) else {
            return false;
        };
        let page = Page { route, view };
        match self.pages.last_mut() {
            Some(top) => *top = page,
            None => self.pages.push(page),
        }
        cx.notify();
        true
    }

    /// Closes every screen of a session that is being deleted.
    pub fn close_session(&mut self, session_id: &str, cx: &mut Context<Self>) {
        self.pages
            .retain(|p| p.route.session_id() != Some(session_id));
        cx.notify();
    }

    fn on_back_gesture(&mut self, event: &BackGestureEvent, cx: &mut Context<Self>) {
        if self.pages.is_empty() {
            return;
        }
        let now = Instant::now();
        let progress = event.progress.clamp(0., 1.);
        let mut samples = match self.transition.take() {
            Some(Transition::Dragging { samples, .. })
                if !matches!(event.phase, BackGesturePhase::Started) =>
            {
                samples
            }
            _ => Samples::default(),
        };
        let speed = -samples.record(now, progress);
        match event.phase {
            BackGesturePhase::Started | BackGesturePhase::Progressed => {
                self.transition = Some(Transition::Dragging { progress, samples });
            }
            BackGesturePhase::Committed => {
                crate::bridge::haptics::light_impact();
                self.pop_from(1. - progress, speed, cx);
            }
            BackGesturePhase::Cancelled => {
                self.transition = Some(Transition::Settling(
                    Motion::new(1. - progress, 1., now)
                        .with_speed(speed)
                        .scaled(self.motion_scale),
                ));
            }
        }
        cx.notify();
    }

    /// The top screen's coverage now, and whether it is still moving.
    fn visible(&mut self, now: Instant) -> (f32, bool) {
        let (visible, finished) = match &self.transition {
            None => (1., true),
            Some(Transition::Pushing(m) | Transition::Settling(m)) => {
                (m.value(now), m.is_finished(now))
            }
            Some(Transition::Popping { motion, .. }) => {
                (motion.value(now), motion.is_finished(now))
            }
            Some(Transition::Dragging { progress, .. }) => (1. - progress, false),
        };
        if finished {
            self.transition = None;
            return (1., false);
        }
        (visible.clamp(0., 1.), true)
    }
}

impl Render for Navigator {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width: Pixels = window.viewport_size().width;
        let (visible, moving) = self.visible(Instant::now());
        if moving && !matches!(self.transition, Some(Transition::Dragging { .. })) {
            window.request_animation_frame();
        }
        let bg = cx.palette().bg;
        let bottom = crate::bridge::keyboard::effective_bottom(window);
        // The screen on top (the leaving one while popping) and the one under
        // it, each with whether it is a pushed screen.
        let page = |page: &Page| (page.view.clone(), true);
        let root = || (self.root.clone(), false);
        let (top, under): (Option<AnyView>, (AnyView, bool)) = match &self.transition {
            Some(Transition::Popping { page: leaving, .. }) => (
                Some(leaving.view.clone()),
                self.pages.last().map_or_else(root, page),
            ),
            _ => match self.pages.len() {
                0 => (None, root()),
                n => (
                    Some(self.pages[n - 1].view.clone()),
                    if n >= 2 {
                        page(&self.pages[n - 2])
                    } else {
                        root()
                    },
                ),
            },
        };
        let (under, under_is_pushed) = under;
        let layer = |pushed: bool| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(width)
                .bg(bg)
                .when(pushed, |layer| layer.pb(bottom))
        };
        let covered = if top.is_some() { visible } else { 0. };
        let show_under = top.is_none() || moving;
        let edge_shadow = moving && visible > 0. && visible < 1.;
        div()
            .id("navigator")
            .relative()
            .size_full()
            .overflow_hidden()
            .when(show_under, |stack| {
                stack.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(width * (1. - covered))
                        .overflow_hidden()
                        .child(
                            layer(under_is_pushed)
                                .left(width * (-PARALLAX * covered))
                                .child(under),
                        ),
                )
            })
            .when(!show_under, |stack| {
                stack.child(crate::bridge::native::sweep_after_draw())
            })
            .when_some(top, |stack, top| {
                stack.child(
                    div()
                        .id("navigator-top")
                        .absolute()
                        .inset_0()
                        .occlude()
                        .when(!self.pages.is_empty(), |layer| {
                            layer.on_back_gesture(
                                cx.listener(|this, event, _, cx| this.on_back_gesture(event, cx)),
                            )
                        })
                        .child(
                            layer(true)
                                .left(width * (1. - visible))
                                .when(edge_shadow, |page| {
                                    // A thin gradient avoids rasterizing a full-height
                                    // blurred shadow on every transition frame.
                                    page.child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .bottom_0()
                                            .left(px(-8.))
                                            .w(px(8.))
                                            .bg(linear_gradient(
                                                90.,
                                                linear_color_stop(gpui::hsla(0., 0., 0., 0.), 0.),
                                                linear_color_stop(
                                                    gpui::hsla(0., 0., 0., 0.1 * visible),
                                                    1.,
                                                ),
                                            )),
                                    )
                                })
                                .child(top),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::route::PanelRoute;
    use gpui::{point, TestAppContext, VisualTestContext};

    struct Screen(&'static str);

    impl Render for Screen {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0)
        }
    }

    fn navigator(cx: &mut TestAppContext) -> (gpui::Entity<Navigator>, &mut VisualTestContext) {
        cx.update(crate::theme::Theme::install_for_tests);
        cx.add_window_view(|_, cx| {
            let root = cx.new(|_| Screen("root")).into();
            // Home screens exist; sessions do not yet.
            let exists = |route: &Route| matches!(route, Route::Home { .. } | Route::Panel(_));
            let factory = ScreenFactory {
                has: Rc::new(move |route, _| exists(route)),
                build: Rc::new(move |route, _, cx| {
                    BUILT.with(|n| n.set(n.get() + 1));
                    exists(route).then(|| cx.new(|_| Screen("page")).into())
                }),
            };
            Navigator::new(root, factory)
        })
    }

    thread_local! {
        static BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn home(id: &str) -> Route {
        Route::Home {
            project_id: id.into(),
        }
    }

    #[gpui::test]
    fn root_is_only_skipped_behind_a_settled_page(cx: &mut TestAppContext) {
        let (nav, cx) = navigator(cx);
        nav.update_in(cx, |nav, window, cx| {
            assert!(!nav.root_is_covered());
            nav.push(home("p"), window, cx);
            assert!(!nav.root_is_covered());
            nav.visible(Instant::now() + std::time::Duration::from_secs(1));
            assert!(nav.root_is_covered());
            nav.pop(cx);
            assert!(!nav.root_is_covered());
        });
    }

    #[gpui::test]
    fn covered_screens_stop_rendering_once_settled(cx: &mut TestAppContext) {
        use std::cell::Cell;

        struct CountingScreen(Rc<Cell<usize>>);
        impl Render for CountingScreen {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.set(self.0.get() + 1);
                div().size_full()
            }
        }

        cx.update(crate::theme::Theme::install_for_tests);
        let root_renders = Rc::new(Cell::new(0));
        let root_for_view = root_renders.clone();
        let first_renders = Rc::new(Cell::new(0));
        let first_for_factory = first_renders.clone();
        let (nav, cx) = cx.add_window_view(move |_, cx| {
            let root = cx.new(|_| CountingScreen(root_for_view.clone())).into();
            let factory = ScreenFactory {
                has: Rc::new(|_, _| true),
                build: Rc::new(move |route, _, cx| {
                    let count = if matches!(route, Route::Home { .. }) {
                        first_for_factory.clone()
                    } else {
                        Rc::new(Cell::new(0))
                    };
                    Some(cx.new(|_| CountingScreen(count)).into())
                }),
            };
            Navigator::new(root, factory)
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert!(root_renders.get() > 0);

        nav.update_in(cx, |nav, window, cx| {
            nav.reset(vec![home("p")], window, cx);
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let root_after_settle = root_renders.get();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert_eq!(root_renders.get(), root_after_settle);

        nav.update_in(cx, |nav, window, cx| {
            nav.reset(
                vec![home("p"), Route::Panel(PanelRoute::ReleaseNotes)],
                window,
                cx,
            );
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let first_after_settle = first_renders.get();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert_eq!(
            first_renders.get(),
            first_after_settle,
            "a pushed screen covered by another settled page must not re-render"
        );
    }

    #[gpui::test]
    fn pushes_only_screens_that_exist(cx: &mut TestAppContext) {
        let (nav, cx) = navigator(cx);
        nav.update_in(cx, |nav, window, cx| {
            let built = BUILT.with(|n| n.get());
            assert!(nav.can_open(&home("p"), window, cx));
            assert!(!nav.can_open(&Route::Session { id: "s".into() }, window, cx));
            assert_eq!(BUILT.with(|n| n.get()), built, "asking builds nothing");
            assert!(nav.push(home("p"), window, cx));
            assert!(!nav.push(Route::Session { id: "s".into() }, window, cx));
            assert_eq!(nav.routes(), [home("p")]);
            nav.pop(cx);
            assert!(nav.routes().is_empty());
        });
    }

    #[gpui::test]
    fn the_edge_swipe_pops_when_committed_and_keeps_the_screen_when_cancelled(
        cx: &mut TestAppContext,
    ) {
        let (nav, cx) = navigator(cx);
        nav.update_in(cx, |nav, window, cx| {
            nav.push(home("a"), window, cx);
            nav.push(home("b"), window, cx);
        });
        let swipe = |phase, progress| BackGestureEvent {
            phase,
            start_position: point(px(1.), px(300.)),
            progress,
        };
        cx.simulate_event(swipe(BackGesturePhase::Started, 0.));
        cx.simulate_event(swipe(BackGesturePhase::Progressed, 0.4));
        cx.simulate_event(swipe(BackGesturePhase::Cancelled, 0.4));
        nav.read_with(cx, |nav, _| {
            assert_eq!(nav.routes(), [home("a"), home("b")])
        });
        cx.simulate_event(swipe(BackGesturePhase::Started, 0.));
        cx.simulate_event(swipe(BackGesturePhase::Progressed, 0.7));
        cx.simulate_event(swipe(BackGesturePhase::Committed, 0.7));
        nav.read_with(cx, |nav, _| assert_eq!(nav.routes(), [home("a")]));
    }

    #[gpui::test]
    fn closing_a_session_drops_its_screens(cx: &mut TestAppContext) {
        let (nav, cx) = navigator(cx);
        nav.update_in(cx, |nav, window, cx| {
            nav.push(home("p"), window, cx);
            nav.push(
                Route::Panel(PanelRoute::Diff {
                    session_id: "s1".into(),
                    path: None,
                }),
                window,
                cx,
            );
            nav.push(Route::Panel(PanelRoute::ReleaseNotes), window, cx);
            nav.close_session("s1", cx);
            assert_eq!(
                nav.routes(),
                [home("p"), Route::Panel(PanelRoute::ReleaseNotes)]
            );
            nav.reset(
                vec![home("x"), Route::Session { id: "s".into() }],
                window,
                cx,
            );
            assert_eq!(nav.routes(), [home("x")]);
            assert!(nav.replace_top(home("y"), window, cx));
            assert_eq!(nav.top(), Some(&home("y")));
        });
    }

    #[gpui::test]
    fn a_uikit_view_of_the_screen_under_the_top_one_is_hidden(cx: &mut TestAppContext) {
        use crate::bridge::native::{NativeSlot, PlatformView, Shown};
        use std::cell::RefCell;

        struct Log(Rc<RefCell<Vec<Shown>>>);
        impl PlatformView for Log {
            fn apply(&mut self, shown: Shown) {
                self.0.borrow_mut().push(shown);
            }
            fn detach(&mut self) {}
        }

        struct Root(NativeSlot);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.element())
            }
        }

        cx.update(crate::theme::Theme::install_for_tests);
        let log = Rc::new(RefCell::new(Vec::new()));
        let slot = NativeSlot::new(Box::new(Log(log.clone())));
        let (nav, cx) = cx.add_window_view(move |_, cx| {
            let root = cx.new(|_| Root(slot)).into();
            let factory = ScreenFactory {
                has: Rc::new(|_, _| true),
                build: Rc::new(|_, _, cx| Some(cx.new(|_| Screen("page")).into())),
            };
            Navigator::new(root, factory)
        });
        cx.run_until_parked();
        let last = || log.borrow().last().copied();
        assert!(
            matches!(last(), Some(Shown::At { .. })),
            "shown at the root"
        );

        nav.update_in(cx, |nav, window, cx| nav.reset(vec![home("p")], window, cx));
        cx.run_until_parked();
        assert_eq!(last(), Some(Shown::Hidden), "covered by the pushed screen");

        nav.update_in(cx, |nav, window, cx| nav.reset(Vec::new(), window, cx));
        cx.run_until_parked();
        assert!(matches!(last(), Some(Shown::At { .. })), "back at the root");
    }

    #[gpui::test]
    fn taps_on_the_top_screen_do_not_reach_the_screen_under_it(cx: &mut TestAppContext) {
        use crate::ui::text_area::TextArea;
        use gpui::{Modifiers, TouchEvent, TouchId, TouchPhase};
        use std::cell::Cell;

        struct UnderList(Rc<Cell<usize>>);
        impl Render for UnderList {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let clicks = self.0.clone();
                div()
                    .id("under-session-row")
                    .size_full()
                    .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
            }
        }

        struct TopPrompt(gpui::Entity<TextArea>);
        impl Render for TopPrompt {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let focus = self.0.read(cx).focus_handle();
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .p(px(16.))
                    .child(
                        div()
                            .id("top-editor")
                            .min_h(px(32.))
                            .child(self.0.clone())
                            .on_click(move |_, window, cx| {
                                window.focus(&focus, cx);
                                window.request_virtual_keyboard();
                            }),
                    )
            }
        }

        cx.update(crate::theme::Theme::install_for_tests);
        let under_clicks = Rc::new(Cell::new(0));
        let prompt = cx.update(TextArea::build);
        let (nav, cx) = {
            let under_clicks = under_clicks.clone();
            let prompt = prompt.clone();
            cx.add_window_view(move |_, cx| {
                let root = cx.new(|_| UnderList(under_clicks.clone())).into();
                let factory = ScreenFactory {
                    has: Rc::new(|_, _| true),
                    build: Rc::new(move |_, _, cx| {
                        let prompt = prompt.clone();
                        Some(cx.new(|_| TopPrompt(prompt)).into())
                    }),
                };
                Navigator::new(root, factory)
            })
        };
        nav.update_in(cx, |nav, window, cx| {
            nav.reset(vec![home("p")], window, cx);
        });
        cx.run_until_parked();

        // Tap within the left 70% of the screen, where the parallaxed root screen sits behind top.
        let viewport = nav.update_in(cx, |_, window, _| window.viewport_size());
        let target = point(px(80.), viewport.height - px(28.));
        for phase in [TouchPhase::Started, TouchPhase::Ended] {
            cx.simulate_event(TouchEvent {
                id: TouchId(1),
                phase,
                position: target,
                predicted_position: None,
                force: None,
            });
        }
        cx.simulate_click(target, Modifiers::default());

        assert_eq!(
            under_clicks.get(),
            0,
            "the underlying session list never receives taps through the top screen"
        );
        nav.update_in(cx, |_, window, cx| {
            assert!(
                prompt.read(cx).focus_handle().is_focused(window),
                "tapping the prompt focuses the text area"
            );
        });
    }
}
