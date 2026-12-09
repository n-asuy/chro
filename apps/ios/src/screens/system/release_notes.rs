//! system/release-notes-modal.tsx as a pushed screen (the SwiftUI app's
//! ReleaseNotesScreen.swift): every release this build carries, newest
//! first, with the running build's marked Current.
use crate::services::system::{
    bundled_releases, current_version, is_current, split_inline_code, version_label, Release,
};
use crate::shell::Navigator;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::{icon, text};
use gpui::{
    div, prelude::*, px, AnyElement, App, Context, HighlightStyle, IntoElement, SharedString,
    StyledText, WeakEntity, Window,
};

pub struct ReleaseNotesScreen {
    navigator: WeakEntity<Navigator>,
    releases: Vec<Release>,
    current: String,
}

impl ReleaseNotesScreen {
    pub fn new(navigator: WeakEntity<Navigator>) -> Self {
        Self::with_releases(navigator, bundled_releases(), current_version().to_owned())
    }

    pub fn with_releases(
        navigator: WeakEntity<Navigator>,
        releases: Vec<Release>,
        current: String,
    ) -> Self {
        Self {
            navigator,
            releases,
            current,
        }
    }
}

/// Plain text with `code` spans on a muted chip.
fn note(note: &str, cx: &App) -> StyledText {
    let p = cx.palette();
    let mut text = String::new();
    let mut highlights = Vec::new();
    let mut code_color = p.fg;
    code_color.a *= 0.9;
    for segment in split_inline_code(note) {
        let start = text.len();
        text.push_str(&segment.text);
        if segment.code {
            highlights.push((
                start..text.len(),
                HighlightStyle {
                    color: Some(code_color),
                    background_color: Some(p.muted),
                    ..HighlightStyle::default()
                },
            ));
        }
    }
    StyledText::new(SharedString::from(text)).with_highlights(highlights)
}

fn entry(release: &Release, current: bool, cx: &App) -> AnyElement {
    let p = cx.palette();
    let mut bullet = p.t300;
    bullet.a *= 0.5;
    let mut body = p.fg;
    body.a *= 0.85;
    let mut chip = p.primary;
    chip.a = 0.1;
    div()
        .flex()
        .flex_col()
        .gap(px(11.))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_style(TextStyle::new(15.).weight(600.))
                        .text_color(p.fg)
                        .child(version_label(&release.version)),
                )
                .when(current, |line| {
                    line.child(
                        div()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded(px(999.))
                            .bg(chip)
                            .text_style(TextStyle::new(10.5).weight(500.))
                            .text_color(p.primary)
                            .child("CURRENT"),
                    )
                }),
        )
        .when(!release.notes.is_empty(), |e| {
            e.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .children(release.notes.iter().map(|n| {
                        let line_height = 14.5 * 1.625;
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(px(9.))
                            .child(
                                div()
                                    .h(px(line_height))
                                    .flex()
                                    .items_center()
                                    .child(div().size(px(4.)).rounded(px(2.)).bg(bullet)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_style(TextStyle::new(14.5).line_height(1.625))
                                    .text_color(body)
                                    .child(note(n, cx)),
                            )
                    })),
            )
        })
        .into_any_element()
}

impl Render for ReleaseNotesScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let navigator = self.navigator.clone();
        let mut divider = p.border;
        divider.a *= 0.6;
        let body: AnyElement = if self.releases.is_empty() {
            div()
                .px(px(18.))
                .pt(px(6.))
                .text_style(TextStyle::new(13.))
                .text_color(p.t300)
                .child("No release notes yet.")
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(25.))
                .px(px(18.))
                .pt(px(6.))
                .pb(px(40.))
                .children(
                    self.releases
                        .iter()
                        .map(|r| entry(r, is_current(&r.version, &self.current), cx)),
                )
                .into_any_element()
        };
        crate::screens::settings::components::screen_root()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(
                div()
                    .relative()
                    .h(px(48.))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .px(px(52.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_style(text::NAV_TITLE)
                                    .text_color(p.fg)
                                    .child("Release notes"),
                            )
                            .child(
                                div()
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded(px(999.))
                                    .bg(p.muted)
                                    .text_style(TextStyle::new(11.5).weight(500.))
                                    .text_color(p.t300)
                                    .child(version_label(&self.current)),
                            ),
                    )
                    .child(
                        div()
                            .id("release-notes-back")
                            .ml(px(4.))
                            .min_w(px(44.))
                            .min_h(px(44.))
                            .pl(px(2.))
                            .pr(px(6.))
                            .flex()
                            .items_center()
                            .active(|s| s.opacity(0.6))
                            .child(icon("chevron-left-sw2_2", 26., p.primary))
                            .on_click(move |_, _, cx| {
                                navigator.update(cx, |navigator, cx| navigator.pop(cx)).ok();
                            }),
                    ),
            )
            .child(div().h(px(1.)).bg(divider))
            .child(
                div()
                    .id("release-notes")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}
