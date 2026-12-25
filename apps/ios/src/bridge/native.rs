//! UIKit views shown in GPUI's layout.
//!
//! A [`NativeSlot`] holds one UIKit view. Its [`NativeSlot::element`] takes a
//! place in a GPUI layout like any element; while that element is painted,
//! the view is shown over the GPUI window at the element's bounds, clipped to
//! what encloses it (a scroll view, the screen in a navigation transition).
//! When the element is not painted (its screen left the stack, the screen
//! behind it is covered), the view is hidden; dropping the slot removes it.
//!
//! UIKit views are drawn above everything GPUI draws. [`cover_marker`] sits
//! between the app's screens and its sheets: while a sheet is presented,
//! slots painted before the marker (on the screens under the sheet) are
//! hidden, and slots painted after it (inside the sheet) stay shown.
//!
//! Frames are applied after each draw, all at once, so a view never shows
//! the bounds of half a frame.
use gpui::{canvas, App, Bounds, IntoElement, Pixels, Styled, Window};
use std::cell::RefCell;
use std::rc::{Rc, Weak};

/// Where a slot was painted in the current draw.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Placement {
    draw: u64,
    order: u64,
    bounds: Bounds<Pixels>,
    clip: Bounds<Pixels>,
}

/// What each draw left: which slots were painted, and where.
#[derive(Default)]
struct Layer {
    draw: u64,
    order: u64,
    /// The cover marker's order in this draw, when a sheet covers the screens.
    cover: Option<u64>,
    sweep_scheduled: bool,
    slots: Vec<Weak<RefCell<SlotState>>>,
}

thread_local! {
    static LAYER: RefCell<Layer> = RefCell::new(Layer::default());
}

/// What a slot shows when the draw is over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Shown {
    Hidden,
    /// The view's frame and the clip around it, in window points.
    At {
        bounds: Bounds<Pixels>,
        clip: Bounds<Pixels>,
    },
}

pub(crate) struct SlotState {
    placement: Option<Placement>,
    shown: Shown,
    view: Box<dyn PlatformView>,
}

/// How a slot reaches its UIKit view.
pub(crate) trait PlatformView {
    /// Shows the view at `shown` (or hides it), attaching it to `window`'s
    /// view on first use.
    fn apply(&mut self, shown: Shown);
    /// Takes the view out of the window.
    fn detach(&mut self);
}

/// One UIKit view placed by a GPUI element.
#[derive(Clone)]
pub struct NativeSlot {
    state: Rc<RefCell<SlotState>>,
}

impl NativeSlot {
    pub(crate) fn new(view: Box<dyn PlatformView>) -> Self {
        let state = Rc::new(RefCell::new(SlotState {
            placement: None,
            shown: Shown::Hidden,
            view,
        }));
        LAYER.with_borrow_mut(|layer| layer.slots.push(Rc::downgrade(&state)));
        Self { state }
    }

    /// The element that gives the view its place; it fills what it is given.
    pub fn element(&self) -> impl IntoElement {
        let state = Rc::downgrade(&self.state);
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                if let Some(state) = state.upgrade() {
                    placed(&state, bounds, window, cx);
                }
            },
        )
        .size_full()
    }

    /// Takes the view off the window until its element is painted again.
    pub fn dismiss(&self) {
        let mut state = self.state.borrow_mut();
        state.placement = None;
        if state.shown != Shown::Hidden {
            state.shown = Shown::Hidden;
            state.view.apply(Shown::Hidden);
        }
    }
}

impl Drop for SlotState {
    fn drop(&mut self) {
        self.view.detach();
    }
}

fn placed(
    state: &Rc<RefCell<SlotState>>,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let clip = window.content_mask().bounds;
    let (draw, order) = LAYER.with_borrow_mut(|layer| {
        layer.order += 1;
        (layer.draw, layer.order)
    });
    state.borrow_mut().placement = Some(Placement {
        draw,
        order,
        bounds,
        clip,
    });
    schedule_sweep(cx);
}

/// Ensures `sweep()` runs after a draw that removed a screen without painting
/// any replacement slots or cover marker, so its UIKit views are hidden.
pub fn sweep_after_draw() -> impl IntoElement {
    canvas(|_, _, _| {}, |_, _, _, cx| schedule_sweep(cx))
        .absolute()
        .size_0()
}

/// Marks where the app's sheets begin in the paint order. With `covering`,
/// slots painted before it are hidden for this draw.
pub fn cover_marker(covering: bool) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, _, _, cx| {
            LAYER.with_borrow_mut(|layer| {
                layer.order += 1;
                layer.cover = covering.then_some(layer.order);
            });
            schedule_sweep(cx);
        },
    )
    .absolute()
    .size_0()
}

fn schedule_sweep(cx: &mut App) {
    let first = LAYER.with_borrow_mut(|layer| !std::mem::replace(&mut layer.sweep_scheduled, true));
    if first {
        cx.defer(|_| sweep());
    }
}

/// After a draw: shows what was painted where it was painted, hides the rest.
fn sweep() {
    let (slots, draw, cover) = LAYER.with_borrow_mut(|layer| {
        layer.slots.retain(|slot| slot.strong_count() > 0);
        let slots: Vec<_> = layer.slots.iter().filter_map(Weak::upgrade).collect();
        let finished = (slots, layer.draw, layer.cover);
        layer.draw += 1;
        layer.order = 0;
        layer.cover = None;
        layer.sweep_scheduled = false;
        finished
    });
    for slot in slots {
        let mut slot = slot.borrow_mut();
        let shown = match slot.placement {
            Some(p) if p.draw == draw && cover.is_none_or(|cover| p.order > cover) => {
                match p.bounds.intersect(&p.clip) {
                    clip if clip.size.width > Pixels::ZERO && clip.size.height > Pixels::ZERO => {
                        Shown::At {
                            bounds: p.bounds,
                            clip,
                        }
                    }
                    _ => Shown::Hidden,
                }
            }
            _ => Shown::Hidden,
        };
        if shown != slot.shown {
            slot.shown = shown;
            slot.view.apply(shown);
        }
    }
}

#[cfg(target_os = "ios")]
pub(crate) use uikit::*;

#[cfg(target_os = "ios")]
mod uikit {
    //! The UIKit side: the GPUI window's view and controllers, and a view
    //! placed in a clipping container on it.
    use super::{PlatformView, Shown};
    use objc2::rc::Retained;
    use objc2::MainThreadMarker;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_ui_kit::{UIView, UIViewController};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    pub(crate) fn main_thread() -> MainThreadMarker {
        MainThreadMarker::new().expect("UIKit is used on the main thread")
    }

    /// The UIKit view GPUI draws into.
    pub(crate) fn host_view(window: &gpui::Window) -> Option<Retained<UIView>> {
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::UiKit(handle) = handle.as_raw() else {
            return None;
        };
        let view = handle.ui_view.as_ptr().cast::<UIView>();
        // SAFETY: GPUI's window keeps its view alive; retaining it is sound.
        unsafe { Retained::retain(view) }
    }

    /// The controller to present from: the window's root controller, or the
    /// one it already presents.
    pub(crate) fn presenting_controller(
        window: &gpui::Window,
    ) -> Option<Retained<UIViewController>> {
        let mut controller = host_view(window)?.window()?.rootViewController()?;
        while let Some(presented) = controller.presentedViewController() {
            controller = presented;
        }
        Some(controller)
    }

    pub(crate) fn rect(bounds: gpui::Bounds<gpui::Pixels>) -> CGRect {
        CGRect::new(
            CGPoint::new(f64::from(bounds.origin.x), f64::from(bounds.origin.y)),
            CGSize::new(f64::from(bounds.size.width), f64::from(bounds.size.height)),
        )
    }

    /// Hook for a view that lays out its own parts when its frame changes.
    pub(crate) type Layout = Box<dyn Fn(&UIView, CGSize)>;

    /// A view in a clipping container over the GPUI window's view.
    pub(crate) struct ClippedView {
        host: Retained<UIView>,
        clip: Retained<UIView>,
        view: Retained<UIView>,
        layout: Option<Layout>,
    }

    impl ClippedView {
        pub(crate) fn new(
            host: Retained<UIView>,
            view: Retained<UIView>,
            layout: Option<Layout>,
        ) -> Self {
            let mtm = main_thread();
            let clip = UIView::new(mtm);
            clip.setClipsToBounds(true);
            clip.setHidden(true);
            clip.addSubview(&view);
            host.addSubview(&clip);
            Self {
                host,
                clip,
                view,
                layout,
            }
        }
    }

    impl PlatformView for ClippedView {
        fn apply(&mut self, shown: Shown) {
            match shown {
                Shown::Hidden => self.clip.setHidden(true),
                Shown::At { bounds, clip } => {
                    let inner = gpui::Bounds {
                        origin: bounds.origin - clip.origin,
                        size: bounds.size,
                    };
                    self.clip.setFrame(rect(clip));
                    self.view.setFrame(rect(inner));
                    if let Some(layout) = &self.layout {
                        layout(&self.view, rect(inner).size);
                    }
                    if self.clip.superview().is_none() {
                        self.host.addSubview(&self.clip);
                    }
                    self.host.bringSubviewToFront(&self.clip);
                    self.clip.setHidden(false);
                }
            }
        }

        fn detach(&mut self) {
            self.clip.removeFromSuperview();
        }
    }
}

/// A slot that shows nothing (platforms without UIKit, and tests).
pub(crate) struct NoView;

impl PlatformView for NoView {
    fn apply(&mut self, _: Shown) {}
    fn detach(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{div, prelude::*, px, size, Context, TestAppContext};

    /// Records what the slot was told.
    struct Recorder(Rc<RefCell<Vec<Shown>>>);

    impl PlatformView for Recorder {
        fn apply(&mut self, shown: Shown) {
            self.0.borrow_mut().push(shown);
        }
        fn detach(&mut self) {
            self.0.borrow_mut().push(Shown::Hidden);
        }
    }

    struct Screen {
        slot: NativeSlot,
        visible: bool,
        covered: bool,
        offset: f32,
    }

    impl Render for Screen {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .relative()
                .when(self.visible, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(self.offset))
                            .left(px(10.))
                            .w(px(100.))
                            .h(px(50.))
                            .child(self.slot.element()),
                    )
                })
                .child(cover_marker(self.covered))
        }
    }

    fn screen(
        cx: &mut TestAppContext,
    ) -> (
        gpui::Entity<Screen>,
        &mut gpui::VisualTestContext,
        Rc<RefCell<Vec<Shown>>>,
    ) {
        let log = Rc::new(RefCell::new(Vec::new()));
        let slot = NativeSlot::new(Box::new(Recorder(log.clone())));
        let (screen, cx) = cx.add_window_view(|_, _| Screen {
            slot,
            visible: true,
            covered: false,
            offset: 20.,
        });
        cx.run_until_parked();
        (screen, cx, log)
    }

    fn at(y: f32) -> Shown {
        let bounds = Bounds::new(gpui::point(px(10.), px(y)), size(px(100.), px(50.)));
        Shown::At {
            bounds,
            clip: bounds,
        }
    }

    fn redraw(
        screen: &gpui::Entity<Screen>,
        cx: &mut gpui::VisualTestContext,
        change: impl FnOnce(&mut Screen),
    ) {
        screen.update(cx, |screen, cx| {
            change(screen);
            cx.notify();
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn shows_the_view_where_its_element_is_painted(cx: &mut TestAppContext) {
        let (screen, cx, log) = screen(cx);
        assert_eq!(log.borrow().last(), Some(&at(20.)));
        redraw(&screen, cx, |s| s.offset = 40.);
        assert_eq!(log.borrow().last(), Some(&at(40.)));
    }

    #[gpui::test]
    fn hides_the_view_when_its_element_is_not_painted(cx: &mut TestAppContext) {
        let (screen, cx, log) = screen(cx);
        redraw(&screen, cx, |s| s.visible = false);
        assert_eq!(log.borrow().last(), Some(&Shown::Hidden));
        redraw(&screen, cx, |s| s.visible = true);
        assert_eq!(log.borrow().last(), Some(&at(20.)));
    }

    #[gpui::test]
    fn a_sheet_covers_the_views_painted_before_it(cx: &mut TestAppContext) {
        let (screen, cx, log) = screen(cx);
        redraw(&screen, cx, |s| s.covered = true);
        assert_eq!(log.borrow().last(), Some(&Shown::Hidden));
        redraw(&screen, cx, |s| s.covered = false);
        assert_eq!(log.borrow().last(), Some(&at(20.)));
    }

    #[gpui::test]
    fn only_changes_are_applied(cx: &mut TestAppContext) {
        let (screen, cx, log) = screen(cx);
        let before = log.borrow().len();
        redraw(&screen, cx, |_| {});
        assert_eq!(log.borrow().len(), before);
    }
}
