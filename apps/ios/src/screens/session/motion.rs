//! The conversation's motion: the live label's sweep and the working step's
//! braille spinner (SwiftUI app: Session/ConversationAnimations.swift,
//! ConversationText.swift `BrailleSpinner`; desktop: text-shimmer.tsx,
//! braille-spinner.tsx).
use super::colors::{alpha, ConversationColors};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use gpui::{
    div, prelude::*, px, Animation, AnimationExt, App, ElementId, HighlightStyle, Hsla,
    IntoElement, SharedString, StyledText, Window,
};
use std::time::Duration;

/// text-shimmer.tsx `bg-[length:250%_100%]`: the highlight gradient is this many label widths wide.
const GRADIENT_SCALE: f32 = 2.5;
/// One sweep of the highlight.
const SWEEP: Duration = Duration::from_secs(2);

/// Where the highlight's peak sits, as a fraction of the label's width, at
/// `phase` (0 to 1) of one sweep. The CSS animates `background-position` from
/// 100% to 0%, so the peak runs left to right, entering a quarter width before
/// the label and leaving a quarter width after it.
pub fn highlight_center(phase: f32) -> f32 {
    let travel = GRADIENT_SCALE - 1.;
    -travel * (1. - phase) + GRADIENT_SCALE / 2.
}

/// How much of the highlight colour a glyph at `position` (a fraction of the
/// label's width) takes: the gradient's stops at 40%, 50%, 60% of its width.
pub fn highlight_weight(position: f32, center: f32) -> f32 {
    let half_band = 0.1 * GRADIENT_SCALE;
    (1. - (position - center).abs() / half_band).clamp(0., 1.)
}

/// The live label: a resting grey with a highlight crossing it left to right
/// every two seconds. Each glyph takes the gradient's colour at its place.
#[derive(IntoElement)]
pub struct TextShimmer {
    id: ElementId,
    text: SharedString,
    style: TextStyle,
}

impl TextShimmer {
    pub fn new(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            style: TextStyle::new(14.).weight(500.),
        }
    }

    pub fn style(mut self, style: TextStyle) -> Self {
        self.style = style;
        self
    }
}

fn mix(from: Hsla, to: Hsla, t: f32) -> Hsla {
    let a = from.to_rgb();
    let b = to.to_rgb();
    gpui::Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
    .into()
}

impl RenderOnce for TextShimmer {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let base = ConversationColors::of(cx).shimmer_base;
        let fg = cx.palette().fg;
        let text = self.text.clone();
        let glyphs: Vec<(usize, usize)> = text
            .char_indices()
            .map(|(at, c)| (at, at + c.len_utf8()))
            .collect();
        let count = glyphs.len().max(1) as f32;
        div()
            .text_style(self.style)
            .text_color(base)
            .whitespace_nowrap()
            .overflow_hidden()
            .text_ellipsis()
            .with_animation(
                self.id,
                Animation::new(SWEEP).repeat(),
                move |label, phase| {
                    let center = highlight_center(phase);
                    let highlights = glyphs.iter().enumerate().filter_map(|(n, range)| {
                        let weight = highlight_weight((n as f32 + 0.5) / count, center);
                        (weight > 0.).then(|| {
                            (
                                range.0..range.1,
                                HighlightStyle {
                                    color: Some(mix(base, fg, weight)),
                                    ..Default::default()
                                },
                            )
                        })
                    });
                    label.child(
                        StyledText::new(text.clone())
                            .with_highlights(highlights.collect::<Vec<_>>()),
                    )
                },
            )
    }
}

/// braille-spinner.tsx: ⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏, one frame every 90 ms, drawn as dots
/// (the bundled faces have no braille glyphs).
pub fn braille_spinner(id: impl Into<ElementId>, cx: &App) -> impl IntoElement {
    const FRAMES: [u8; 10] = [0x0B, 0x19, 0x39, 0x38, 0x3C, 0x34, 0x26, 0x27, 0x07, 0x0F];
    let color = alpha(cx.palette().t300, 0.9);
    let cell = move |dots: u8| braille_cell(dots, color);
    div()
        .size(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .with_animation(
            id,
            Animation::new(Duration::from_millis(90 * FRAMES.len() as u64)).repeat(),
            move |spinner, phase| {
                let frame = ((phase * FRAMES.len() as f32) as usize).min(FRAMES.len() - 1);
                spinner.child(cell(FRAMES[frame]))
            },
        )
}

/// One braille cell: dots 1-3 and 7 down the left column, 4-6 and 8 down the right.
fn braille_cell(dots: u8, color: Hsla) -> impl IntoElement {
    const PLACES: [(u8, f32, f32); 6] = [
        (0x01, 0., 0.),
        (0x02, 0., 1.),
        (0x04, 0., 2.),
        (0x08, 1., 0.),
        (0x10, 1., 1.),
        (0x20, 1., 2.),
    ];
    let dot = px(2.);
    let step = 3.5;
    div()
        .relative()
        .w(px(2. + step))
        .h(px(2. + 2. * step))
        .children(
            PLACES
                .iter()
                .filter(|(bit, _, _)| dots & bit != 0)
                .map(|(_, x, y)| {
                    div()
                        .absolute()
                        .left(px(x * step))
                        .top(px(y * step))
                        .size(dot)
                        .rounded_full()
                        .bg(color)
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_peak_enters_before_the_label_and_leaves_after_it() {
        assert!((highlight_center(0.) - -0.25).abs() < 1e-6);
        assert!((highlight_center(1.) - 1.25).abs() < 1e-6);
        assert_eq!(highlight_weight(0.5, 0.5), 1.);
        assert_eq!(highlight_weight(0.0, 0.5), 0.);
        assert!(highlight_weight(0.6, 0.5) > 0.5);
    }
}
