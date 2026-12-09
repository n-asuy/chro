//! Pointer and keyboard color field for project identity colors.

use crate::{palette as p, settings_policy::project_field_color};
use gpui::prelude::*;
use gpui::{
    canvas, div, fill, point, px, size, App, Bounds, MouseButton, Pixels, SharedString, Window,
};
use std::cell::Cell;
use std::rc::Rc;
use ui_core::i18n::{Locale, TranslationKey as T};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Selection {
    pub x: f32,
    pub y: f32,
    pub saturation: f32,
}
impl Default for Selection {
    fn default() -> Self {
        Self {
            x: 265.0 / 360.0,
            y: (0.92 - 0.62) / 0.62,
            saturation: 55.0,
        }
    }
}
impl Selection {
    pub fn hex(self) -> String {
        project_field_color(self.x, self.y, self.saturation)
    }
}

/// Project colors stay visibly tinted: the slider never reaches gray.
const MIN_SATURATION: f32 = 10.0;

type Pick = Rc<dyn Fn(&Selection, &mut Window, &mut App)>;

pub fn field(
    id: &'static str,
    selection: Selection,
    locale: Locale,
    on_pick: impl Fn(&Selection, &mut Window, &mut App) + 'static,
) -> gpui::Div {
    let pick: Pick = Rc::new(on_pick);
    let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let measured = bounds.clone();
    let pointer_bounds = bounds.clone();
    let pointer_pick = pick.clone();
    let key_pick = pick.clone();
    let slider_pick = pick.clone();
    let slider_bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
    let slider_measured = slider_bounds.clone();
    let slider_click_bounds = slider_bounds.clone();
    let slider_move_bounds = slider_bounds.clone();
    let slider_move_pick = pick.clone();
    let slider_key_pick = pick;
    div()
        .flex()
        .flex_col()
        .gap(px(9.0))
        .child(
            div()
                .id(id)
                .focusable()
                .tab_stop(true)
                .relative()
                .w_full()
                .h(px(96.0))
                .rounded(px(7.0))
                .overflow_hidden()
                .cursor(gpui::CursorStyle::Crosshair)
                .focus_visible(p::focus_ring_style)
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    cx.stop_propagation();
                    let bounds = pointer_bounds.get();
                    let x = (f32::from(event.position.x - bounds.origin.x)
                        / f32::from(bounds.size.width))
                    .clamp(0.0, 1.0);
                    let y = (f32::from(event.position.y - bounds.origin.y)
                        / f32::from(bounds.size.height))
                    .clamp(0.0, 1.0);
                    pointer_pick(&Selection { x, y, ..selection }, window, cx);
                })
                .on_key_down(move |event, window, cx| {
                    let mut next = selection;
                    match event.keystroke.key.as_str() {
                        "left" => next.x = (next.x - 0.01).max(0.0),
                        "right" => next.x = (next.x + 0.01).min(1.0),
                        "up" => next.y = (next.y - 0.01).max(0.0),
                        "down" => next.y = (next.y + 0.01).min(1.0),
                        _ => return,
                    }
                    cx.stop_propagation();
                    window.prevent_default();
                    key_pick(&next, window, cx);
                })
                .child(
                    canvas(
                        move |bounds, _window, _cx| {
                            measured.set(bounds);
                            bounds
                        },
                        move |_, bounds, window, _cx| {
                            for row in 0..24 {
                                for column in 0..72 {
                                    let color = Selection {
                                        x: column as f32 / 71.0,
                                        y: row as f32 / 23.0,
                                        ..selection
                                    }
                                    .hex();
                                    let color =
                                        u32::from_str_radix(&color[1..], 16).unwrap_or_default();
                                    let cell = Bounds::new(
                                        bounds.origin
                                            + point(
                                                bounds.size.width * column as f32 / 72.0,
                                                bounds.size.height * row as f32 / 24.0,
                                            ),
                                        size(
                                            bounds.size.width / 72.0 + px(0.5),
                                            bounds.size.height / 24.0 + px(0.5),
                                        ),
                                    );
                                    window.paint_quad(fill(cell, gpui::rgb(color)));
                                }
                            }
                        },
                    )
                    .absolute()
                    .inset_0()
                    .w_full()
                    .h(px(96.0)),
                )
                .child(
                    div()
                        .absolute()
                        .left(gpui::relative(selection.x))
                        .top(gpui::relative(selection.y))
                        .size(px(8.0))
                        .rounded_full()
                        .border_1()
                        .border_color(gpui::white())
                        .bg(gpui::black()),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p::muted())
                        .child(locale.original_text(T::ProjectColorSaturation)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{id}-saturation")))
                        .focusable()
                        .tab_stop(true)
                        .relative()
                        .flex_1()
                        .h(px(16.0))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                            cx.stop_propagation();
                            let b = slider_click_bounds.get();
                            slider_pick(
                                &Selection {
                                    saturation: ((f32::from(event.position.x - b.origin.x)
                                        / f32::from(b.size.width))
                                        * 100.0)
                                        .clamp(MIN_SATURATION, 100.0),
                                    ..selection
                                },
                                window,
                                cx,
                            );
                        })
                        .on_mouse_move(move |event, window, cx| {
                            if event.pressed_button != Some(MouseButton::Left) {
                                return;
                            }
                            let b = slider_move_bounds.get();
                            slider_move_pick(
                                &Selection {
                                    saturation: ((f32::from(event.position.x - b.origin.x)
                                        / f32::from(b.size.width))
                                        * 100.0)
                                        .clamp(MIN_SATURATION, 100.0),
                                    ..selection
                                },
                                window,
                                cx,
                            );
                        })
                        .on_key_down(move |event, window, cx| {
                            let delta = match event.keystroke.key.as_str() {
                                "left" | "down" => -1.0,
                                "right" | "up" => 1.0,
                                _ => return,
                            };
                            cx.stop_propagation();
                            window.prevent_default();
                            slider_key_pick(
                                &Selection {
                                    saturation: (selection.saturation + delta)
                                        .clamp(MIN_SATURATION, 100.0),
                                    ..selection
                                },
                                window,
                                cx,
                            );
                        })
                        .child(
                            canvas(
                                move |bounds, _window, _cx| {
                                    slider_measured.set(bounds);
                                    bounds
                                },
                                move |_, bounds, window, _cx| {
                                    window.paint_quad(fill(
                                        Bounds::new(
                                            bounds.origin + point(px(0.0), px(6.0)),
                                            size(bounds.size.width, px(4.0)),
                                        ),
                                        p::input(),
                                    ));
                                },
                            )
                            .absolute()
                            .inset_0()
                            .w_full()
                            .h(px(16.0)),
                        )
                        .child(
                            div()
                                .absolute()
                                .left(gpui::relative(selection.saturation / 100.0))
                                .top(px(2.0))
                                .size(px(12.0))
                                .rounded_full()
                                .bg(p::blue()),
                        ),
                ),
        )
}
