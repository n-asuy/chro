//! The design system's elevations as GPUI shadows.
use crate::theme::{Appearance, Theme};
use gpui::{px, rgba, App, Background, BoxShadow, Hsla, Styled};

fn shadows(layers: [(f32, f32, f32); 2]) -> Vec<BoxShadow> {
    layers
        .into_iter()
        .filter(|(alpha, _, _)| *alpha > 0.)
        .map(|(alpha, radius, y)| BoxShadow {
            color: gpui::hsla(0., 0., 0., alpha),
            offset: gpui::point(px(0.), px(y)),
            blur_radius: px(radius),
            spread_radius: px(0.),
            inset: false,
        })
        .collect()
}

fn dark(cx: &App) -> bool {
    cx.global::<Theme>().appearance == Appearance::Dark
}

/// A selected segment on its track, a chip on a bar.
pub fn hairline_shadow(cx: &App) -> Vec<BoxShadow> {
    let alpha = if dark(cx) { 0.35 } else { 0.05 };
    shadows([(alpha, 1., 1.), (0., 0., 0.)])
}

/// A card, a banner, a popover list.
pub fn raised_shadow(cx: &App) -> Vec<BoxShadow> {
    shadows(if dark(cx) {
        [(0.35, 1., 1.), (0.45, 3., 2.)]
    } else {
        [(0.10, 1., 1.), (0.07, 4., 3.)]
    })
}

/// A toolbar floating over scrolling content.
pub fn floating_shadow(cx: &App) -> Vec<BoxShadow> {
    shadows(if dark(cx) {
        [(0.40, 2., 2.), (0.50, 6., 5.)]
    } else {
        [(0.10, 1., 1.), (0.08, 8., 4.)]
    })
}

/// The one wide, faint shadow of glass, and the light along its upper inner edge.
fn glass_shadow(cx: &App) -> Vec<BoxShadow> {
    let (drop, light) = if dark(cx) { (0.35, 0.08) } else { (0.06, 0.9) };
    vec![
        BoxShadow::new(px(0.), px(1.), gpui::hsla(0., 0., 1., light)).inset(),
        BoxShadow::new(px(0.), px(8.), gpui::hsla(0., 0., 0., drop)).blur_radius(px(24.)),
    ]
}

/// The material of a control that floats over content: a high-opacity
/// translucent fill, a hairline edge and `glass_shadow`. Real-time backdrop
/// blur is skipped so Metal does not copy the framebuffer on every scroll and
/// transition frame. The corners come from the element.
pub fn glass<E: Styled>(element: E, cx: &App) -> E {
    let (fill, edge) = if dark(cx) {
        (rgba(0x2E2F35E8), rgba(0xFFFFFF1A))
    } else {
        (rgba(0xFFFFFFEC), rgba(0x0000000F))
    };
    element
        .bg(fill)
        .border(px(0.5))
        .border_color(edge)
        .shadow(glass_shadow(cx))
}

/// A card that floats over content and must hide it: the page's colour with
/// glass's edge and shadow.
pub fn floating_card<E: Styled>(element: E, cx: &App) -> E {
    let page = cx.global::<Theme>().palette.bg;
    let edge = if dark(cx) { 0xFFFFFF1A } else { 0x0000000F };
    element
        .bg(page)
        .border(px(0.5))
        .border_color(rgba(edge))
        .shadow(glass_shadow(cx))
}

/// The page behind white tables.
pub fn grouped_page(cx: &App) -> Hsla {
    gpui::rgb(if dark(cx) { 0x101114 } else { 0xF2F2F7 }).into()
}

/// The flat fill of a small control on the page: no edge, no shadow.
pub fn control_fill(cx: &App) -> Hsla {
    rgba(if dark(cx) { 0x7676803D } else { 0x7676801F }).into()
}

/// The page's colour from `top` opacity to `bottom`: content fades out under
/// floating controls instead of ending at a rule.
pub fn page_fade(top: f32, bottom: f32, cx: &App) -> Background {
    let page = cx.global::<Theme>().palette.bg;
    gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(page.opacity(top), 0.),
        gpui::linear_color_stop(page.opacity(bottom), 1.),
    )
}
