//! What stands in for the workspace's content until the desktop answers: the
//! app's mark at launch, a tab's outline while connecting, and why the
//! desktop may not be answering once it has been silent for a while.
use crate::screens::sessions::list::page_title;
use crate::services::connection::Attempt;
use crate::shell::tabs::covered_bottom;
use crate::shell::Tab;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::elevation::control_fill;
use crate::ui::{glyphs, icon};
use gpui::{
    div, prelude::*, px, svg, Animation, AnimationExt, AnyElement, App, ClickEvent, Hsla,
    IntoElement, SharedString, Transformation, Window,
};
use std::time::{Duration, Instant};

/// Right after launch: the mark alone.
pub fn launch_mark(cx: &App) -> impl IntoElement {
    div()
        .debug_selector(|| "launch-mark".into())
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(glyphs::chro_symbol(72., cx.palette().fg))
}

/// `Connecting…` after a ring that turns in twelve steps a second, so a
/// screen at rest is not redrawn for every frame.
pub fn connecting_label(style: TextStyle, ring: f32, gap: f32, color: Hsla) -> impl IntoElement {
    const STEPS: usize = 12;
    div()
        .debug_selector(|| "connecting-label".into())
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(gap))
        .text_style(style)
        .text_color(color)
        .child(
            svg()
                .path("lucide/loader-circle.svg")
                .size(px(ring))
                .flex_none()
                .text_color(color)
                .with_animation(
                    "connecting-ring",
                    Animation::new(Duration::from_secs(1))
                        .repeat()
                        .with_steps(STEPS),
                    |ring, turned| {
                        ring.with_transformation(Transformation::rotate(gpui::radians(
                            turned * std::f32::consts::TAU,
                        )))
                    },
                ),
        )
        .child("Connecting…")
}

/// The row above a tab's large title, in place of its tools.
pub fn connecting_bar(cx: &App) -> impl IntoElement {
    div()
        .h(px(44.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .child(connecting_label(
            TextStyle::new(14.).weight(600.),
            14.,
            6.,
            cx.palette().t300,
        ))
}

/// A tab under its title with `Connecting…` above it.
fn page(tab: Tab, body: AnyElement, window: &Window, cx: &App) -> gpui::Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(cx.palette().bg)
        .child(connecting_bar(cx))
        .child(
            div()
                .id("connecting-page")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(8.))
                .pb(covered_bottom(&window.insets()) + px(24.))
                .child(page_title(tab.title(), cx))
                .child(body),
        )
}

/// The tab's outline while its content is on the way.
pub fn connecting_page(tab: Tab, window: &Window, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    let body = div()
        .debug_selector(|| "placeholder-rows".into())
        .px(px(12.))
        .when(tab == Tab::Sessions, |body| {
            body.child(
                div()
                    .pt(px(14.))
                    .text_style(TextStyle::new(13.).weight(600.))
                    .text_color(p.t300)
                    .child("Sessions"),
            )
        })
        .child(placeholder_rows(p.muted));
    page(tab, body.into_any_element(), window, cx)
}

/// Grey rows that slowly fade and return, ten steps a second.
fn placeholder_rows(fill: Hsla) -> impl IntoElement {
    const WIDTHS: [f32; 6] = [0.78, 0.69, 0.87, 0.61, 0.78, 0.53];
    div().pt(px(12.)).flex().flex_col().with_animation(
        "placeholder-rows",
        Animation::new(Duration::from_millis(1600))
            .repeat()
            .with_steps(16),
        move |rows, phase| {
            let strength = pulse(phase);
            let bar = |width: f32, height: f32, strength: f32| {
                div()
                    .w(gpui::relative(width))
                    .h(px(height))
                    .rounded(px(height / 2.))
                    .bg(fill.opacity(strength))
            };
            rows.children(WIDTHS.map(|width| {
                div()
                    .h(px(58.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .size(px(34.))
                            .flex_none()
                            .rounded(px(10.))
                            .bg(fill.opacity(strength)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(bar(width, 12., strength))
                            .child(bar(width, 8., strength * 0.6)),
                    )
            }))
        },
    )
}

/// 1 at the ends of a cycle, 0.55 in its middle.
fn pulse(phase: f32) -> f32 {
    0.775 + 0.225 * (phase * std::f32::consts::TAU).cos()
}

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A desktop that has not answered for a while.
pub struct Unreachable {
    pub name: String,
    /// `host:port`, for the details.
    pub address: String,
    /// The latest attempt, while the details are open.
    pub details: Option<Attempt>,
    pub on_retry: OnClick,
    pub on_desktops: OnClick,
    pub on_details: OnClick,
}

pub fn unreachable_page(
    tab: Tab,
    desktop: Unreachable,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette().clone();
    let open = desktop.details.is_some();
    let body = div()
        .debug_selector(|| "unreachable".into())
        .flex()
        .flex_col()
        .items_center()
        .px(px(24.))
        .pt(px(60.))
        .child(
            div()
                .size(px(56.))
                .rounded(px(16.))
                .bg(p.muted)
                .flex()
                .items_center()
                .justify_center()
                .child(icon("laptop", 28., p.t200)),
        )
        .child(
            div()
                .pt(px(16.))
                .text_center()
                .text_style(TextStyle::new(19.).weight(650.))
                .text_color(p.fg)
                .child(format!("Can't reach {}", desktop.name)),
        )
        .child(
            div()
                .pt(px(6.))
                .text_center()
                .text_style(TextStyle::new(14.5).line_height(1.55))
                .text_color(p.t300)
                .child(
                    "Chro on this computer may be closed, or the computer may be asleep or on another network. Chro keeps trying.",
                ),
        )
        .child(
            pill_button("unreachable-retry", "Try again", p.fg, p.bg, desktop.on_retry)
                .mt(px(22.)),
        )
        .child(
            pill_button(
                "unreachable-desktops",
                "Desktops",
                control_fill(cx),
                p.fg,
                desktop.on_desktops,
            )
            .mt(px(8.)),
        )
        .child(
            div()
                .id("unreachable-details")
                .debug_selector(|| "unreachable-details".into())
                .mt(px(4.))
                .min_h(px(44.))
                .px(px(12.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .text_style(TextStyle::new(13.5))
                .text_color(p.primary)
                .active(|s| s.opacity(0.6))
                .child("Details")
                .child(icon(
                    if open { "chevron-up" } else { "chevron-down" },
                    14.,
                    p.primary,
                ))
                .on_click(desktop.on_details),
        )
        .when_some(desktop.details, |body, attempt| {
            let now = cx.background_executor().now();
            body.child(
                div()
                    .debug_selector(|| "unreachable-attempt".into())
                    .text_center()
                    .text_style(TextStyle::new(12.).line_height(1.6).mono())
                    .text_color(p.t400)
                    .child(format!(
                        "{} · last tried {}",
                        desktop.address,
                        clock_time(attempt.at, now)
                    ))
                    .children(attempt.error.map(|error| div().child(error))),
            )
        });
    page(tab, body.into_any_element(), window, cx)
}

fn pill_button(
    id: &'static str,
    title: &'static str,
    fill: Hsla,
    color: Hsla,
    on_click: OnClick,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .w_full()
        .h(px(44.))
        .flex_none()
        .rounded(px(22.))
        .bg(fill)
        .flex()
        .items_center()
        .justify_center()
        .text_style(TextStyle::new(15.).weight(600.))
        .text_color(color)
        .active(|s| s.opacity(0.85))
        .child(SharedString::from(title))
        .on_click(on_click)
}

/// The wall-clock time of `at`, as the lists write times.
fn clock_time(at: Instant, now: Instant) -> String {
    let at = chrono::Local::now() - now.saturating_duration_since(at);
    at.format("%-H:%M").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_placeholder_rows_fade_to_the_middle_of_a_cycle_and_back() {
        assert!((pulse(0.) - 1.).abs() < 1e-6);
        assert!((pulse(0.5) - 0.55).abs() < 1e-6);
        assert!((pulse(1.) - 1.).abs() < 1e-6);
    }
}
