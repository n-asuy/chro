//! The notices around the conversation (SwiftUI app: Session/SessionPromptArea.swift
//! `CleanedWorkspaceNotice`, `ConflictBannerView`; Session/CloudResultCard.swift;
//! Session/ConversationTimeline.swift `ForkBoundary`, `DigestSummary`).
use super::colors::alpha;
use super::SessionScreen;
use crate::services::conversation::cloud_result::{self, CloudResultChoice, CloudResultState};
use crate::services::conversation::ConflictBanner;
use crate::shell::Sheets;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::{icon, sheet_header, BigButton};
use gpui::{
    div, prelude::*, px, rgb, AnyElement, App, Context, Entity, Hsla, IntoElement, SharedString,
    WeakEntity, Window,
};

/// The warning tint (`Palette.amber`) and the banner's text (`Palette.amber700`).
fn amber(cx: &App) -> (Hsla, Hsla) {
    (cx.palette().amber, rgb(0xB45309).into())
}

/// The worktree-cleaned notice at the top of the composer card.
pub fn cleaned_workspace(cx: &App) -> AnyElement {
    let p = cx.palette();
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(8.))
        .px(px(12.))
        .py(px(8.))
        .rounded(px(8.))
        .bg(p.bg90)
        .text_style(TextStyle::new(12.))
        .text_color(p.t300)
        .child(div().pt(px(1.)).child(icon("circle-slash", 14., p.t300)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child("This session's workspace was cleaned up. Sending a message restores it from the branch."),
        )
        .into_any_element()
}

/// `.cbanner` (conflict-banner.tsx). "Open in Editor" hands the worktree to an
/// editor on the desktop, which the phone cannot reach, so it is not offered.
pub fn conflict_banner(
    banner: &ConflictBanner,
    is_aborting: bool,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let p = cx.palette().clone();
    let (base, text) = amber(cx);
    let confirm = banner.clone();
    div()
        .id("conflict-banner")
        .max_h(px(230.))
        .overflow_y_scroll()
        .rounded(px(6.))
        .bg(alpha(base, 0.1))
        .border_1()
        .border_color(alpha(base, 0.4))
        .child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(10.))
                .px(px(12.))
                .py(px(10.))
                .text_style(TextStyle::new(14.).line_height(1.55))
                .text_color(text)
                .child(div().pt(px(3.)).child(icon("circle-alert", 16., text)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(banner.message())
                        .when(!banner.visible_files().is_empty(), |column| {
                            column.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .text_style(TextStyle::new(13.))
                                    .child(
                                        div()
                                            .font_weight(gpui::FontWeight(500.))
                                            .child(banner.files_heading()),
                                    )
                                    .children(banner.visible_files().iter().map(|file| {
                                        div()
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(file.clone())
                                    })),
                            )
                        })
                        .child(
                            div()
                                .id("conflict-abort")
                                .mt(px(4.))
                                .min_h(px(44.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .bg(p.bg)
                                .border_1()
                                .border_color(alpha(p.destructive, 0.4))
                                .text_style(TextStyle::new(13.5).weight(500.))
                                .text_color(p.destructive)
                                .when(is_aborting, |b| b.opacity(0.5))
                                .child(banner.abort_title())
                                .when(!is_aborting, |b| {
                                    b.on_click(cx.listener(move |this, _, _, cx| {
                                        this.confirm_abort(confirm.clone(), cx)
                                    }))
                                }),
                        ),
                ),
        )
        .into_any_element()
}

/// The confirmation of an abort, as a sheet.
pub struct AbortConfirmation {
    pub banner: ConflictBanner,
    pub screen: WeakEntity<SessionScreen>,
    pub sheets: Entity<Sheets>,
}

impl Render for AbortConfirmation {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self.banner.abort_title();
        let close = cx.listener(|this, _, _, cx| this.sheets.update(cx, |s, cx| s.dismiss(cx)));
        div()
            .flex()
            .flex_col()
            .child(sheet_header(title.clone(), close, cx))
            .child(
                div()
                    .px(px(16.))
                    .pb(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        BigButton::new("abort-confirm", title)
                            .destructive()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sheets.update(cx, |s, cx| s.dismiss(cx));
                                let banner = this.banner.clone();
                                this.screen
                                    .update(cx, |screen, cx| screen.abort_conflict(banner, cx))
                                    .ok();
                            })),
                    )
                    .child(BigButton::new("abort-cancel", "Cancel").outline().on_click(
                        cx.listener(|this, _, _, cx| this.sheets.update(cx, |s, cx| s.dismiss(cx))),
                    )),
            )
    }
}

/// cloud-result-notice.tsx: a cloud turn's result that was not applied because
/// the session's files changed while the turn ran. After a merge with
/// conflicts, the files to resolve.
pub fn cloud_result(screen: &SessionScreen, cx: &mut Context<SessionScreen>) -> Option<AnyElement> {
    let result = screen.cloud_result.as_ref()?;
    let view = result.view();
    let p = cx.palette().clone();
    let (base, _) = amber(cx);
    let chrome = |content: gpui::Div| {
        content
            .p(px(12.))
            .w_full()
            .rounded(px(6.))
            .bg(alpha(base, 0.1))
            .border_1()
            .border_color(alpha(base, 0.4))
            .text_style(TextStyle::new(14.).line_height(1.5))
    };
    match view.state {
        CloudResultState::None => None,
        CloudResultState::Waiting { .. } => {
            let busy = view.busy;
            let choices = CloudResultChoice::ALL.into_iter().map(|choice| {
                let result = result.clone();
                div()
                    .id(SharedString::from(format!(
                        "cloud-result-{}",
                        choice.label()
                    )))
                    .min_h(px(44.))
                    .px(px(10.))
                    .py(px(7.))
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(8.))
                    .rounded(px(6.))
                    .bg(p.bg)
                    .border_1()
                    .border_color(p.border)
                    .when(busy.is_some() && busy != Some(choice), |b| b.opacity(0.5))
                    .when(busy == Some(choice), |b| {
                        b.child(
                            div()
                                .pt(px(2.))
                                .child(fluid_ui::spinner::spinner(p.t300, 14.)),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(div().text_color(p.fg).child(choice.label()))
                            .child(
                                div()
                                    .text_style(TextStyle::new(12.5))
                                    .text_color(p.t300)
                                    .child(choice.hint()),
                            ),
                    )
                    .when(busy.is_none(), |b| {
                        b.on_click(move |_, _, cx| {
                            let choose = result.choose(choice);
                            cx.spawn(async move |_| choose.await).detach();
                        })
                    })
            });
            Some(
                chrome(div().flex().flex_col().gap(px(12.)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(px(8.))
                            .child(div().pt(px(2.)).child(icon("cloud-download", 16., p.fg)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .font_weight(gpui::FontWeight(500.))
                                            .text_color(p.fg)
                                            .child(cloud_result::text::TITLE),
                                    )
                                    .child(
                                        div()
                                            .text_color(p.t300)
                                            .child(cloud_result::text::DESCRIPTION),
                                    ),
                            ),
                    )
                    .child(div().flex().flex_col().gap(px(6.)).children(choices))
                    .when_some(view.error, |card, error| {
                        card.child(div().text_color(p.destructive).child(error))
                    })
                    .into_any_element(),
            )
        }
        CloudResultState::Conflicts(files) => {
            let result = result.clone();
            Some(
                chrome(div().flex().flex_col().gap(px(4.)))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight(500.))
                            .text_color(p.fg)
                            .child(cloud_result::text::conflicts(files.len())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .text_style(TextStyle::new(12.5).mono())
                            .text_color(p.t200)
                            .children(files.into_iter().map(|file| {
                                div()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(format!("• {file}"))
                            })),
                    )
                    .child(
                        div()
                            .id("cloud-result-dismiss")
                            .min_h(px(44.))
                            .flex()
                            .items_center()
                            .text_style(TextStyle::new(13.5).weight(500.))
                            .text_color(p.fg)
                            .child(cloud_result::text::DISMISS)
                            .on_click(move |_, _, _| result.dismiss_conflicts()),
                    )
                    .into_any_element(),
            )
        }
    }
}

/// The boundary above a continued session's own turns.
pub fn fork_boundary(source_id: &str, title: &str, cx: &mut Context<SessionScreen>) -> AnyElement {
    let p = cx.palette().clone();
    let source = source_id.to_owned();
    let line = || div().flex_1().h(px(1.)).bg(p.border);
    div()
        .w_full()
        .px(px(super::rows::GUTTER + 4.))
        .py(px(16.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .child(line())
        .child(
            div()
                .id("fork-origin")
                .min_h(px(44.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .text_color(p.primary)
                .child(icon("git-branch", 15., p.primary))
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_style(TextStyle::new(14.))
                        .child(title.to_owned()),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_session(source.clone(), window, cx)
                })),
        )
        .child(line())
        .into_any_element()
}

/// A digest continuation: the source's last prompt and reply, muted.
pub fn digest_summary(user: Option<&str>, assistant: Option<&str>, cx: &App) -> AnyElement {
    let p = cx.palette();
    div()
        .w_full()
        .px(px(super::rows::GUTTER + 14.))
        .pb(px(8.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .text_style(TextStyle::new(14.).line_height(1.625))
        .text_color(p.t300)
        .children(user.map(|user| {
            div()
                .font_weight(gpui::FontWeight(500.))
                .child(user.to_owned())
        }))
        .children(assistant.map(|assistant| div().child(assistant.to_owned())))
        .into_any_element()
}
