//! The app's bottom sheet: the phone's form of a desktop menu, popover or
//! dialog. One sheet shows at a time; presenting another replaces it. The rise
//! and fall are a spring sampled per frame and applied as the panel's offset,
//! so content a sheet loads a moment later moves with it. Dragging the grabber
//! down lowers it.
use super::motion::Motion;
use crate::theme::ThemeExt;
use gpui::{
    canvas, div, prelude::*, px, AnyView, Bounds, Context, DispatchPhase, IntoElement, Pixels,
    TouchDragEvent, TouchPhase, Window,
};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

/// A drag lowers the sheet when it travels this far.
const DISMISS_DISTANCE: f32 = 120.;
/// Height of the zone at the panel's top that a finger can drag.
const GRAB_ZONE: f32 = 28.;

struct Layer {
    id: u64,
    view: AnyView,
    shape: Shape,
    /// How far the sheet has risen: 0 below the screen, 1 resting.
    motion: Motion,
    leaving: bool,
    /// The panel's height from the last frame (unknown before the first).
    height: Rc<Cell<Option<Pixels>>>,
    /// How far a finger has pulled the panel down.
    drag: Rc<Cell<f32>>,
    /// The touch under way began on the grabber. Decided once: the panel
    /// moves with the finger, so its top is elsewhere by the next event.
    grabbed: Rc<Cell<bool>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// Takes its content's height, up to [`fitted_max_height`].
    Fitted,
    /// Covers 92% of the screen, below the status bar.
    Tall,
    /// Fitted, its page grey under white tables.
    Grouped,
}

/// The tallest a fitted sheet grows: the scrim always shows above it, so a
/// tap there (or a pull on the grabber) closes it however long its content.
fn fitted_max_height(screen: Pixels, top_inset: Pixels) -> Pixels {
    (screen - top_inset - px(16.))
        .min(screen * 0.88)
        .max(px(180.))
}

/// The grabber's row at the top of every panel.
const GRABBER_ROW: f32 = 13.;

/// The panel's padding under its content: 30pt above the screen's bottom
/// edge, or 12pt above the keyboard.
fn bottom_padding(keyboard: Pixels) -> Pixels {
    if keyboard > px(0.) {
        (keyboard + px(12.)).max(px(30.))
    } else {
        px(30.)
    }
}

/// A tall sheet's height, clear of the status bar.
fn tall_height(screen: Pixels, top_inset: Pixels) -> Pixels {
    (screen * 0.92).min(screen - top_inset - px(12.))
}

#[derive(Default)]
pub struct Sheets {
    layers: Vec<Layer>,
    next_id: u64,
    /// Slows the motion down (`-ChroMotionScale`).
    motion_scale: Option<f32>,
}

impl Sheets {
    pub fn new(motion_scale: Option<f32>) -> Self {
        Self {
            motion_scale,
            ..Self::default()
        }
    }

    fn motion(&self, from: f32, to: f32, now: Instant) -> Motion {
        Motion::new(from, to, now).scaled(self.motion_scale.unwrap_or(1.))
    }

    /// Shows `view` in a sheet, replacing the one on screen. A tall sheet
    /// takes 92% of the screen; a fitted one takes its content's height.
    pub fn present(&mut self, view: AnyView, tall: bool, cx: &mut Context<Self>) {
        let shape = if tall { Shape::Tall } else { Shape::Fitted };
        self.present_shaped(view, shape, cx);
    }

    /// Shows a fitted sheet of white tables on a grey page.
    pub fn present_grouped(&mut self, view: AnyView, cx: &mut Context<Self>) {
        self.present_shaped(view, Shape::Grouped, cx);
    }

    fn present_shaped(&mut self, view: AnyView, shape: Shape, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.lower_all(now);
        self.next_id += 1;
        self.layers.push(Layer {
            id: self.next_id,
            view,
            shape,
            motion: self.motion(0., 1., now),
            leaving: false,
            height: Rc::default(),
            drag: Rc::default(),
            grabbed: Rc::default(),
        });
        cx.notify();
    }

    /// The height a fitted sheet's content can take before it scrolls:
    /// the panel's cap less the grabber and the padding under the content,
    /// which grows with the keyboard. A sheet with a long list gives the list
    /// what is left after its own header and fields.
    pub fn content_room(window: &Window) -> Pixels {
        let insets = window.insets();
        fitted_max_height(window.viewport_size().height, insets.effective().top)
            - px(GRABBER_ROW)
            - bottom_padding(insets.ime.bottom)
    }

    /// Skips the motion: sheets on their way down are gone, the rest at rest.
    #[cfg(test)]
    pub(crate) fn settle_for_tests(&mut self) {
        let now = Instant::now();
        self.layers.retain(|l| !l.leaving);
        for layer in &mut self.layers {
            layer.motion = Motion::new(1., 1., now);
        }
    }

    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.lower_all(Instant::now());
        cx.notify();
    }

    /// Whether a sheet is shown (not one on its way down).
    pub fn is_presented(&self) -> bool {
        self.layers.iter().any(|l| !l.leaving)
    }

    fn lower_all(&mut self, now: Instant) {
        let scale = self.motion_scale.unwrap_or(1.);
        for layer in self.layers.iter_mut().filter(|l| !l.leaving) {
            layer.motion = Motion::new(layer.motion.value(now), 0., now).scaled(scale);
            layer.leaving = true;
        }
    }

    /// The end of a drag: lower the sheet from where the finger left it, or
    /// let it rise back.
    fn release(&mut self, id: u64, cx: &mut Context<Self>) {
        let now = Instant::now();
        let scale = self.motion_scale.unwrap_or(1.);
        if let Some(layer) = self.layers.iter_mut().find(|l| l.id == id && !l.leaving) {
            let pulled = layer.drag.replace(0.);
            let travel = layer.height.get().map_or(1., f32::from).max(1.);
            let shown = (1. - pulled / travel).clamp(0., 1.);
            if pulled > DISMISS_DISTANCE {
                layer.motion = Motion::new(shown, 0., now).scaled(scale);
                layer.leaving = true;
            } else {
                layer.motion = Motion::new(shown, 1., now).scaled(scale);
            }
        }
        cx.notify();
    }
}

impl Render for Sheets {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        self.layers
            .retain(|l| !(l.leaving && l.motion.is_finished(now)));
        if self.layers.is_empty() {
            return div();
        }
        if self.layers.iter().any(|l| !l.motion.is_finished(now)) {
            window.request_animation_frame();
        }
        let p = cx.palette().clone();
        let screen = window.viewport_size().height;
        let top_inset = window.insets().effective().top;
        let padding = bottom_padding(window.insets().ime.bottom);
        let scrim = self
            .layers
            .iter()
            .map(|l| l.motion.value(now))
            .fold(0f32, f32::max);
        let presented = self.is_presented();
        let mut scrim_color = p.scrim;
        scrim_color.a *= scrim;
        let mut stack = div().absolute().inset_0().child(
            div()
                .id("sheet-scrim")
                .absolute()
                .inset_0()
                .bg(scrim_color)
                .when(presented, |s| {
                    s.occlude()
                        .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx)))
                }),
        );
        for layer in &self.layers {
            let shown = layer.motion.value(now);
            let travel = layer.height.get().unwrap_or(screen);
            let offset = travel * (1. - shown) + px(layer.drag.get().max(0.));
            let measured = layer.height.clone();
            let drag = layer.drag.clone();
            let grabbed = layer.grabbed.clone();
            let id = layer.id;
            let sheets = cx.entity().downgrade();
            let grab_zone = Rc::new(Cell::new(Bounds::<Pixels>::default()));
            let zone = grab_zone.clone();
            stack = stack.child(
                div()
                    .id(("sheet", id))
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(-offset)
                    .map(|panel| match layer.shape {
                        Shape::Tall => panel.h(tall_height(screen, top_inset)),
                        Shape::Fitted | Shape::Grouped => {
                            panel.max_h(fitted_max_height(screen, top_inset))
                        }
                    })
                    .flex()
                    .flex_col()
                    // 30pt above the screen's bottom edge, or above the keyboard.
                    .pb(padding)
                    .rounded_t(px(34.))
                    .bg(if layer.shape == Shape::Grouped {
                        crate::ui::elevation::grouped_page(cx)
                    } else {
                        p.bg
                    })
                    .occlude()
                    // Taps on the panel stay in the panel.
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .w_full()
                            .h(px(GRABBER_ROW))
                            .flex()
                            .justify_center()
                            .pt(px(6.))
                            .child(div().w(px(36.)).h(px(5.)).rounded(px(2.5)).bg(p.grabber)),
                    )
                    // Content taller than the panel scrolls under the grabber.
                    .child(
                        div()
                            .id(("sheet-body", id))
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(layer.view.clone()),
                    )
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                measured.set(Some(bounds.size.height));
                                zone.set(Bounds::new(
                                    bounds.origin,
                                    gpui::size(bounds.size.width, px(GRAB_ZONE)),
                                ));
                            },
                            move |_, _, window, _| {
                                let drag = drag.clone();
                                let grabbed = grabbed.clone();
                                let sheets = sheets.clone();
                                let zone = grab_zone.clone();
                                window.on_mouse_event(
                                    move |event: &TouchDragEvent, phase, window, cx| {
                                        if phase != DispatchPhase::Bubble {
                                            return;
                                        }
                                        match event.phase {
                                            TouchPhase::Started => {
                                                grabbed.set(
                                                    zone.get().contains(&event.start_position),
                                                );
                                                if grabbed.get() {
                                                    window.prevent_default();
                                                }
                                            }
                                            TouchPhase::Moved => {
                                                if grabbed.get() {
                                                    drag.set(f32::from(
                                                        event.position.y - event.start_position.y,
                                                    ));
                                                    window.refresh();
                                                }
                                            }
                                            TouchPhase::Ended | TouchPhase::Cancelled => {
                                                if grabbed.replace(false) {
                                                    sheets
                                                        .update(cx, |sheets, cx| {
                                                            sheets.release(id, cx)
                                                        })
                                                        .ok();
                                                }
                                            }
                                        }
                                    },
                                );
                            },
                        )
                        .absolute()
                        .inset_0(),
                    ),
            );
        }
        stack
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    struct Content;
    impl Render for Content {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().h(px(200.)).child("menu")
        }
    }

    fn sheets(cx: &mut TestAppContext) -> (gpui::Entity<Sheets>, &mut VisualTestContext) {
        cx.update(crate::theme::Theme::install_for_tests);
        cx.add_window_view(|_, _| Sheets::default())
    }

    #[gpui::test]
    fn presenting_replaces_and_dismissing_lowers(cx: &mut TestAppContext) {
        let (sheets, cx) = sheets(cx);
        sheets.update_in(cx, |sheets, _, cx| {
            assert!(!sheets.is_presented());
            sheets.present(cx.new(|_| Content).into(), false, cx);
            sheets.present(cx.new(|_| Content).into(), true, cx);
            assert!(sheets.is_presented());
            assert_eq!(sheets.layers.iter().filter(|l| !l.leaving).count(), 1);
            sheets.dismiss(cx);
            assert!(!sheets.is_presented());
        });
    }

    #[gpui::test]
    fn a_long_pull_lowers_the_sheet_and_a_short_one_lets_it_rise_back(cx: &mut TestAppContext) {
        let (sheets, cx) = sheets(cx);
        let id = sheets.update_in(cx, |sheets, _, cx| {
            sheets.present(cx.new(|_| Content).into(), false, cx);
            sheets.layers[0].id
        });
        sheets.update_in(cx, |sheets, _, cx| {
            sheets.layers[0].drag.set(40.);
            sheets.release(id, cx);
            assert!(sheets.is_presented());
            sheets.layers[0].drag.set(DISMISS_DISTANCE + 10.);
            sheets.release(id, cx);
            assert!(!sheets.is_presented());
        });
    }

    #[gpui::test]
    fn a_pull_that_begins_on_the_grabber_moves_the_sheet_until_the_finger_leaves(
        cx: &mut TestAppContext,
    ) {
        use gpui::point;
        let (sheets, cx) = sheets(cx);
        let present = |cx: &mut VisualTestContext| {
            sheets.update_in(cx, |sheets, window, cx| {
                sheets.layers.clear();
                sheets.present(cx.new(|_| Content).into(), false, cx);
                sheets.layers[0].motion = Motion::new(1., 1., Instant::now());
                window.refresh();
            });
            cx.run_until_parked();
            sheets.update_in(cx, |sheets, window, _| {
                let height = sheets.layers[0]
                    .height
                    .get()
                    .expect("the panel was laid out");
                window.viewport_size().height - height
            })
        };
        let pull = |cx: &mut VisualTestContext, from: Pixels, steps: &[f32]| {
            let start_position = point(px(80.), from);
            let touch = |phase, by: f32| TouchDragEvent {
                phase,
                start_position,
                position: point(px(80.), from + px(by)),
            };
            cx.simulate_event(touch(TouchPhase::Started, 8.));
            for by in steps {
                cx.simulate_event(touch(TouchPhase::Moved, *by));
            }
            cx.simulate_event(touch(TouchPhase::Ended, *steps.last().unwrap()));
        };

        let top = present(cx);
        // Past the grabber's own height, where the panel's top has moved off
        // the place the finger came down.
        pull(cx, top + px(6.), &[20., 60., 110., DISMISS_DISTANCE + 20.]);
        sheets.read_with(cx, |sheets, _| assert!(!sheets.is_presented()));

        let top = present(cx);
        pull(cx, top + px(6.), &[20., 60.]);
        sheets.read_with(cx, |sheets, _| {
            assert!(sheets.is_presented());
            assert_eq!(sheets.layers[0].drag.get(), 0., "it rises back");
        });
        pull(cx, top + px(90.), &[20., 200.]);
        sheets.read_with(cx, |sheets, _| assert!(sheets.is_presented()));
    }

    struct Tower;
    impl Render for Tower {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().h(px(2400.)).child("fifty rows")
        }
    }

    #[gpui::test]
    fn a_sheet_taller_than_the_screen_stops_below_the_status_bar_and_still_closes(
        cx: &mut TestAppContext,
    ) {
        use gpui::{point, size, Modifiers};
        let (sheets, cx) = sheets(cx);
        cx.simulate_resize(size(px(402.), px(874.)));
        let present = |cx: &mut VisualTestContext| {
            sheets.update_in(cx, |sheets, window, cx| {
                sheets.layers.clear();
                sheets.present(cx.new(|_| Tower).into(), false, cx);
                sheets.layers[0].motion = Motion::new(1., 1., Instant::now());
                window.refresh();
            });
            cx.run_until_parked();
            sheets.update_in(cx, |sheets, window, _| {
                let screen = window.viewport_size().height;
                let top_inset = window.insets().effective().top;
                let height = sheets.layers[0]
                    .height
                    .get()
                    .expect("the panel was laid out");
                assert!(
                    height <= fitted_max_height(screen, top_inset),
                    "{height:?} fits the screen"
                );
                let top = screen - height;
                assert!(top >= top_inset + px(16.), "the scrim shows above {top:?}");
                top
            })
        };

        present(cx);
        cx.simulate_click(point(px(80.), px(12.)), Modifiers::default());
        sheets.read_with(cx, |sheets, _| assert!(!sheets.is_presented()));

        let top = present(cx);
        let start_position = point(px(80.), top + px(6.));
        let touch = |phase, by: f32| TouchDragEvent {
            phase,
            start_position,
            position: point(px(80.), top + px(6. + by)),
        };
        cx.simulate_event(touch(TouchPhase::Started, 0.));
        cx.simulate_event(touch(TouchPhase::Moved, DISMISS_DISTANCE + 20.));
        cx.simulate_event(touch(TouchPhase::Ended, DISMISS_DISTANCE + 20.));
        sheets.read_with(cx, |sheets, _| assert!(!sheets.is_presented()));
    }

    #[test]
    fn a_tall_sheet_and_the_cap_of_a_fitted_one_leave_the_status_bar_uncovered() {
        let (screen, top) = (px(874.), px(62.));
        assert_eq!(fitted_max_height(screen, top), screen * 0.88);
        assert_eq!(fitted_max_height(screen, px(120.)), screen - px(136.));
        assert_eq!(fitted_max_height(px(200.), px(62.)), px(180.));
        assert_eq!(tall_height(screen, top), screen - top - px(12.));
        assert_eq!(tall_height(screen, px(0.)), screen * 0.92);
    }

    #[gpui::test]
    fn taps_while_a_sheet_is_presented_do_not_reach_the_screen_under_it(cx: &mut TestAppContext) {
        use gpui::{point, Modifiers};

        struct Host {
            under_clicks: Rc<Cell<usize>>,
            sheets: gpui::Entity<Sheets>,
        }
        impl Render for Host {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let clicks = self.under_clicks.clone();
                div()
                    .relative()
                    .size_full()
                    .child(
                        div()
                            .id("under")
                            .size_full()
                            .on_click(move |_, _, _| clicks.set(clicks.get() + 1)),
                    )
                    .child(self.sheets.clone())
            }
        }

        cx.update(crate::theme::Theme::install_for_tests);
        let under_clicks = Rc::new(Cell::new(0));
        let (host, cx) = {
            let under_clicks = under_clicks.clone();
            cx.add_window_view(move |_, cx| Host {
                under_clicks,
                sheets: cx.new(|_| Sheets::default()),
            })
        };
        let sheets = host.read_with(cx, |h, _| h.sheets.clone());
        sheets.update_in(cx, |sheets, _, cx| {
            sheets.present(cx.new(|_| Content).into(), false, cx);
            sheets.layers[0].motion = Motion::new(1., 1., Instant::now());
        });
        cx.run_until_parked();

        let viewport = host.update_in(cx, |_, window, _| window.viewport_size());
        // Tap inside the sheet panel near the bottom.
        cx.simulate_click(
            point(px(80.), viewport.height - px(40.)),
            Modifiers::default(),
        );
        assert_eq!(under_clicks.get(), 0);
        sheets.read_with(cx, |s, _| assert!(s.is_presented()));

        // Tap on the scrim above the sheet: dismisses the sheet without clicking through.
        cx.simulate_click(point(px(80.), px(20.)), Modifiers::default());
        assert_eq!(under_clicks.get(), 0);
        sheets.read_with(cx, |s, _| assert!(!s.is_presented()));
    }
}
