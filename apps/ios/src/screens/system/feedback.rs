//! feedback/feedback-popover.tsx as a sheet (the SwiftUI app's
//! FeedbackSheet.swift): pick a category, then write and send. Feedback goes
//! to the cloud API, as on the desktop.
use super::SystemContext;
use crate::screens::settings::components::{sheet_header, small_primary_button};
use crate::services::system::{FeedbackCategory, FeedbackSender};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::icon;
use crate::ui::text_area::TextArea;
use gpui::{
    div, img, prelude::*, px, AnyElement, App, Context, Entity, Hsla, Image, ImageFormat,
    IntoElement, Rgba, SharedString, Window,
};
use std::sync::Arc;

/// The maintainer's profile the menu links to.
pub const FOLLOW_URL: &str = "https://x.com/n_asuy";
pub const FOLLOW_HANDLE: &str = "@n_asuy";
const PLACEHOLDER: &str = "Share your thoughts with us…";

pub struct FeedbackSheet {
    context: SystemContext,
    sender: FeedbackSender,
    category: Option<FeedbackCategory>,
    field: Option<Entity<TextArea>>,
    sending: bool,
}

impl FeedbackSheet {
    pub fn new(context: SystemContext) -> Self {
        Self::with_sender(context, FeedbackSender::production())
    }

    /// Sends to another endpoint (a local stand-in during checks).
    pub fn with_sender(context: SystemContext, sender: FeedbackSender) -> Self {
        Self {
            context,
            sender,
            category: None,
            field: None,
            sending: false,
        }
    }

    pub fn category(&self) -> Option<FeedbackCategory> {
        self.category
    }

    /// The compose step of `category`, its field focused.
    pub fn compose(
        &mut self,
        category: FeedbackCategory,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = TextArea::build(cx);
        field.update(cx, |field, _| {
            field.set_placeholder(PLACEHOLDER);
            field.set_min_lines(6);
        });
        cx.observe(&field, |_, _, cx| cx.notify()).detach();
        let focus = field.read(cx).focus_handle();
        window.focus(&focus, cx);
        self.field = Some(field);
        self.category = Some(category);
        cx.notify();
    }

    fn message(&self, cx: &App) -> String {
        self.field
            .as_ref()
            .map(|f| f.read(cx).content().trim().to_owned())
            .unwrap_or_default()
    }

    pub fn send(&mut self, cx: &mut Context<Self>) {
        let (Some(category), message) = (self.category, self.message(cx)) else {
            return;
        };
        if message.is_empty() || self.sending {
            return;
        }
        self.sending = true;
        cx.notify();
        let reply = self.sender.send(category, &message);
        let shell = self.context.shell.clone();
        cx.spawn(async move |this, cx| {
            let result = reply.await;
            cx.update(|cx| match result {
                Ok(()) => {
                    shell.sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
                    shell.toasts.update(cx, |toasts, cx| {
                        toasts.title("Thanks for your feedback!", cx)
                    });
                }
                Err(error) => {
                    tracing::warn!(%error, "feedback was not sent");
                    this.update(cx, |sheet, cx| {
                        sheet.sending = false;
                        cx.notify();
                    })
                    .ok();
                    shell.toasts.update(cx, |toasts, cx| {
                        toasts.title("Couldn't send feedback. Please try again.", cx)
                    });
                }
            });
        })
        .detach();
    }

    fn close(&self, cx: &mut App) {
        self.context
            .shell
            .sheets
            .update(cx, |sheets, cx| sheets.dismiss(cx));
    }

    fn menu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let this = cx.entity().downgrade();
        let row = |id: SharedString| {
            div()
                .id(id)
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .px(px(12.))
                .py(px(6.))
                .min_h(px(52.))
                .rounded(px(6.))
                .active(|s| s.bg(p.muted))
        };
        let mut rows: Vec<AnyElement> =
            FeedbackCategory::ALL
                .into_iter()
                .map(|category| {
                    row(SharedString::from(format!("feedback-{}", category.wire())))
                        .child(icon(category.icon(), 18., p.t300))
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_style(TextStyle::new(14.).weight(500.))
                                        .text_color(p.fg)
                                        .child(category.title()),
                                )
                                .child(
                                    div()
                                        .text_style(TextStyle::new(12.5))
                                        .text_color(p.t300)
                                        .child(category.detail()),
                                ),
                        )
                        .on_click(cx.listener(move |sheet, _, window, cx| {
                            sheet.compose(category, window, cx)
                        }))
                        .into_any_element()
                })
                .collect();
        rows.push(div().h(px(1.)).my(px(4.)).bg(p.muted).into_any_element());
        rows.push(
            row("feedback-follow".into())
                .child(img(profile_mark(p.t300)).size(px(16.)))
                .child(
                    div()
                        .flex_1()
                        .text_style(TextStyle::new(14.))
                        .text_color(p.fg)
                        .child("Follow on X"),
                )
                .child(
                    div()
                        .text_style(TextStyle::new(12.5))
                        .text_color(p.t300)
                        .child(FOLLOW_HANDLE),
                )
                .on_click(|_, _, cx| cx.open_url(FOLLOW_URL))
                .into_any_element(),
        );
        div()
            .flex()
            .flex_col()
            .child(sheet_header(
                "Feedback",
                None,
                Vec::new(),
                move |_, _, cx| {
                    this.update(cx, |sheet, cx| sheet.close(cx)).ok();
                },
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px(px(8.))
                    .pt(px(4.))
                    .pb(px(8.))
                    .children(rows),
            )
            .into_any_element()
    }

    fn compose_view(&mut self, category: FeedbackCategory, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let this = cx.entity().downgrade();
        let back = cx.listener(|sheet, _, _, cx| {
            sheet.category = None;
            sheet.field = None;
            cx.notify();
        });
        let can_send = !self.message(cx).is_empty() && !self.sending;
        let field = div()
            .w_full()
            .px(px(12.))
            .py(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(p.border)
            .text_style(TextStyle::new(15.))
            .text_color(p.fg)
            .children(self.field.clone());
        div()
            .flex()
            .flex_col()
            .child(sheet_header(
                category.title(),
                Some(Box::new(back)),
                Vec::new(),
                move |_, _, cx| {
                    this.update(cx, |sheet, cx| sheet.close(cx)).ok();
                },
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(10.))
                    .px(px(16.))
                    .child(field)
                    .child(small_primary_button(
                        "feedback-send",
                        if self.sending { "Sending…" } else { "Send" },
                        can_send,
                        cx,
                        cx.listener(|sheet, _, _, cx| sheet.send(cx)),
                    )),
            )
            .into_any_element()
    }
}

impl Render for FeedbackSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::screens::settings::components::screen_root().child(match self.category {
            Some(category) => self.compose_view(category, cx),
            None => self.menu(cx),
        })
    }
}

/// The profile service's logo the desktop shows beside "Follow on X" (24×24 path).
fn profile_mark(color: Hsla) -> Arc<Image> {
    let rgba: Rgba = color.into();
    let channel = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    let fill = format!(
        "#{:02x}{:02x}{:02x}",
        channel(rgba.r),
        channel(rgba.g),
        channel(rgba.b)
    );
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill-rule="evenodd" fill="{fill}" d="M18.244 2.25H21.552L14.325 10.51L22.827 21.75H16.17L10.956 14.933L4.99 21.75H1.68L9.41 12.915L1.254 2.25H8.08L12.793 8.481Z M17.083 19.77H18.916L7.084 4.126H5.117Z"/></svg>"#
    );
    Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
}
