//! The design system's elevations as GPUI shadows (SwiftUI app:
//! DesignSystem/Elevation.swift, globals.css `--color-shadow-*`).
use crate::theme::{Appearance, Theme};
use gpui::{px, App, BoxShadow};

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
