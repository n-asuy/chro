//! The floating card docked beneath System Settings with a draggable Chro
//! bundle chip. Follows Chro's floating surface palette and UI locale.

use std::sync::Arc;

use ::shell::palette as p;
use gpui::prelude::*;
use gpui::{
    div, img, px, svg, Context, CursorStyle, Entity, FontWeight, Image, ImageFormat, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, Window,
};
use ui_core::i18n::Locale;

use super::mac::PrivacyGuide;
use super::model::GUIDE_MARGIN;
use super::native;

const APP_DISPLAY_NAME: &str = "Chro";
const CARD_RADIUS: f32 = 16.0;
const ICON_SIZE: f32 = 32.0;
/// Pointer movement (in points) with left button down before starting a drag.
const DRAG_THRESHOLD: f32 = 3.0;

pub struct GuideCard {
    guide: Entity<PrivacyGuide>,
    icon: Option<Arc<Image>>,
    /// Where the button went down on the app chip until a drag begins.
    press: Option<Point<Pixels>>,
}

impl GuideCard {
    pub fn new(guide: Entity<PrivacyGuide>, cx: &mut Context<Self>) -> Self {
        cx.observe(&guide, |_, _, cx| cx.notify()).detach();
        let icon = native::app_icon_png((ICON_SIZE * 2.0) as isize)
            .map(|png| Arc::new(Image::from_bytes(ImageFormat::Png, png)));
        Self {
            guide,
            icon,
            press: None,
        }
    }

    fn app_chip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut chip = div()
            .id("privacy-guide-app")
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(10.0))
            .bg(p::floating_control())
            .border_1()
            .border_color(p::card_border())
            .cursor(CursorStyle::OpenHand)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|card, event: &MouseDownEvent, _, _| {
                    card.press = Some(event.position);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|card, _, _, _| {
                    card.press = None;
                }),
            )
            .on_mouse_move(cx.listener(|card, event: &MouseMoveEvent, window, _| {
                let Some(start) = card.press else {
                    return;
                };
                if event.pressed_button != Some(MouseButton::Left) {
                    card.press = None;
                    return;
                }
                let moved = event.position - start;
                if f32::from(moved.x).hypot(f32::from(moved.y)) >= DRAG_THRESHOLD {
                    // AppKit takes the pointer from here and never delivers mouse_up.
                    card.press = None;
                    native::begin_app_drag(window);
                }
            }));
        if let Some(icon) = self.icon.clone() {
            chip = chip.child(img(icon).size(px(ICON_SIZE)).flex_none());
        }
        chip.child(
            div()
                .text_size(px(13.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(p::text())
                .child(APP_DISPLAY_NAME),
        )
    }
}

impl Render for GuideCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.guide.read(cx).pane().is_none() {
            return div().size_full();
        }
        let ja = matches!(crate::native_menu::current_locale(), Locale::Ja);
        let title = if ja {
            "画面収録とシステムオーディオ録音"
        } else {
            "Screen & System Audio Recording"
        };
        let instruction = if ja {
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(17.0))
                        .text_color(p::text())
                        .child(format!("上のリストへドラッグして「{title}」を許可")),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(15.0))
                        .text_color(p::muted())
                        .child("許可したあと、必要なら Chro を再起動してください。"),
                )
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(px(17.0))
                        .text_color(p::text())
                        .child(format!("Drag into the list above to allow {title}")),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(15.0))
                        .text_color(p::muted())
                        .child("Quit and reopen Chro if macOS asks after allowing."),
                )
        };
        let guide = self.guide.clone();
        let close = div()
            .id("privacy-guide-close")
            .flex_none()
            .size(px(26.0))
            .rounded(px(7.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(p::muted())
            .hover(|style| style.bg(p::floating_hover()).text_color(p::text()))
            .on_click(move |_, _, cx| {
                guide.update(cx, |guide, cx| guide.end(cx));
            })
            .child(svg().path("icons/x.svg").size(px(14.0)));
        let body = div()
            .flex()
            .size_full()
            .items_center()
            .gap(px(12.0))
            .pl(px(12.0))
            .pr(px(10.0))
            .rounded(px(CARD_RADIUS))
            .bg(p::floating_surface())
            .shadow(p::floating_shadows(false))
            .child(self.app_chip(cx))
            .child(
                svg()
                    .path("icons/arrow-up.svg")
                    .size(px(18.0))
                    .flex_none()
                    .text_color(p::blue()),
            )
            .child(div().flex_1().min_w_0().child(instruction))
            .child(close);
        div()
            .size_full()
            .p(px(GUIDE_MARGIN as f32))
            .font(p::ui_font())
            .child(body)
    }
}
