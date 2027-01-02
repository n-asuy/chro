//! The floating card docked beneath System Settings with a draggable Chro
//! bundle chip. Follows Chro's card palette and UI locale.

use std::ops::Range;
use std::sync::Arc;

use ::shell::palette as p;
use gpui::prelude::*;
use gpui::{
    div, img, point, px, rgba, svg, BoxShadow, Context, CursorStyle, Entity, FontWeight,
    HighlightStyle, Image, ImageFormat, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point,
    StyledText, Window,
};
use ui_core::i18n::Locale;

use super::mac::PrivacyGuide;
use super::model::GUIDE_MARGIN;
use super::native;

const APP_DISPLAY_NAME: &str = "Chro";
const CARD_RADIUS: f32 = 16.0;
const ICON_SIZE: f32 = 28.0;
/// Pointer movement (in points) with left button down before starting a drag.
const DRAG_THRESHOLD: f32 = 3.0;

/// The one-sentence instruction and the byte range of the permission list's
/// name in it, which the card emphasizes.
fn instruction(locale: Locale) -> (String, Range<usize>) {
    let (before, list, after) = match locale {
        Locale::Ja => (
            "Chro を上のリストにドラッグして「",
            "画面収録とシステムオーディオ録音",
            "」を許可してください",
        ),
        Locale::En => (
            "Drag into the list above to allow ",
            "Screen & System Audio Recording",
            "",
        ),
    };
    let start = before.len();
    (format!("{before}{list}{after}"), start..start + list.len())
}

/// Shadows short enough to fade out inside the window's `GUIDE_MARGIN`: a
/// wider one is cut off at the window edge and shows as a step.
fn card_shadows(dark: bool) -> Vec<BoxShadow> {
    let shadow = |color: u32, y: f32, blur: f32, inset: bool| BoxShadow {
        color: rgba(color).into(),
        offset: point(px(0.0), px(y)),
        blur_radius: px(blur),
        spread_radius: px(0.0),
        inset,
    };
    // GPUI paints shadows in vector order, so the widest one goes first.
    if dark {
        vec![
            shadow(0x00000066, 4.0, 8.0, false),
            shadow(0x00000066, 1.0, 3.0, false),
            shadow(0xffffff0f, 1.0, 0.0, true),
        ]
    } else {
        vec![
            shadow(0x1e28461a, 4.0, 8.0, false),
            shadow(0x1e28461a, 1.0, 3.0, false),
        ]
    }
}

/// Six dots, two across and three down: the chip can be picked up.
fn drag_grip() -> impl IntoElement {
    let dot = || div().size(px(2.0)).rounded_full().bg(p::quiet_text());
    let column = || {
        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children((0..3).map(|_| dot()))
    };
    div()
        .flex_none()
        .flex()
        .gap(px(2.0))
        .opacity(0.8)
        .child(column())
        .child(column())
}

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
        let (fill, outline) = if p::is_dark() {
            (rgba(0xffffff0f), rgba(0xffffff24))
        } else {
            (rgba(0x1414160d), rgba(0x1414161f))
        };
        let mut chip = div()
            .id("privacy-guide-app")
            .flex_none()
            .flex()
            .items_center()
            .h(px(36.0))
            .gap(px(8.0))
            .pl(px(6.0))
            .pr(px(12.0))
            .rounded(px(10.0))
            .bg(fill)
            .border_1()
            .border_color(outline)
            .shadow(p::raised_shadows())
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
            }))
            .child(drag_grip());
        if let Some(icon) = self.icon.clone() {
            chip = chip.child(img(icon).size(px(ICON_SIZE)).flex_none());
        }
        chip.child(
            div()
                .text_size(px(14.0))
                .line_height(px(20.0))
                .font_weight(FontWeight::SEMIBOLD)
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
        let (text, list_name) = instruction(crate::native_menu::current_locale());
        let instruction = div()
            .flex_1()
            .min_w_0()
            .text_size(px(13.0))
            .line_height(px(17.0))
            .text_color(p::text())
            .child(StyledText::new(text).with_highlights([(
                list_name,
                HighlightStyle {
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
            )]));
        let guide = self.guide.clone();
        let close = div()
            .id("privacy-guide-close")
            .group("privacy-guide-close")
            .flex_none()
            .self_start()
            .mt(px(8.0))
            .size(px(26.0))
            .rounded(px(7.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style.bg(p::hover()))
            .on_click(move |_, _, cx| {
                // Ending hides this card's window, which cannot be updated
                // again until its own click has been handled.
                let guide = guide.clone();
                cx.defer(move |cx| guide.update(cx, |guide, cx| guide.end(cx)));
            })
            .child(
                // An svg paints only in its own text color, never its parent's.
                svg()
                    .path("icons/x.svg")
                    .size(px(14.0))
                    .text_color(p::muted())
                    .group_hover("privacy-guide-close", |style| style.text_color(p::text())),
            );
        let body = div()
            .flex()
            .size_full()
            .items_center()
            .gap(px(12.0))
            .pl(px(12.0))
            .pr(px(8.0))
            .rounded(px(CARD_RADIUS))
            .bg(p::card_bg())
            .border_1()
            .border_color(if p::is_dark() {
                rgba(0xffffff1a)
            } else {
                rgba(0x14141617)
            })
            .shadow(card_shadows(p::is_dark()))
            .child(self.app_chip(cx))
            .child(
                svg()
                    .path("icons/arrow-up.svg")
                    .size(px(18.0))
                    .flex_none()
                    .text_color(p::blue()),
            )
            .child(instruction)
            .child(close);
        div()
            .size_full()
            .p(px(GUIDE_MARGIN as f32))
            .font(p::ui_font())
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_shadows_fade_out_inside_the_window_margin() {
        for dark in [false, true] {
            for shadow in card_shadows(dark).iter().filter(|shadow| !shadow.inset) {
                // The blur's standard deviation is half its radius, and
                // nothing is painted past three deviations.
                let reach = f32::from(shadow.offset.y).abs() + 1.5 * f32::from(shadow.blur_radius);
                assert!(reach <= GUIDE_MARGIN as f32, "dark {dark}: {reach}");
            }
        }
    }

    #[test]
    fn the_instruction_is_one_sentence_that_emphasizes_only_the_list_name() {
        for (locale, sentence, list_name) in [
            (
                Locale::En,
                "Drag into the list above to allow Screen & System Audio Recording",
                "Screen & System Audio Recording",
            ),
            (
                Locale::Ja,
                "Chro を上のリストにドラッグして「画面収録とシステムオーディオ録音」を許可してください",
                "画面収録とシステムオーディオ録音",
            ),
        ] {
            let (text, emphasized) = instruction(locale);
            assert_eq!(text, sentence);
            assert_eq!(&text[emphasized], list_name);
        }
    }
}
