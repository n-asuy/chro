//! Settings › General › Beta features (beta-features-section.tsx): the
//! desktop's cloud sign-in, and the features the desktop offers with this
//! phone's switches.
use super::components::{
    error_line, small_primary_button, spinner, switch, GhostButton, Row, Section,
};
use super::SettingsSheet;
use crate::services::cloud::{text as cloud_text, CloudAccess, CloudControl};
use crate::services::flags::FeatureFlag;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use gpui::{div, prelude::*, px, AnyElement, App, Context, IntoElement};

/// A feature with wording. This list, not the flag registry, decides what
/// appears: a flag for half-built work stays invisible. The edge toolbar is a
/// desktop window and is left out.
const FEATURES: [(FeatureFlag, &str, &str); 1] = [(
    FeatureFlag::SessionReferencesPopover,
    "Task references",
    "Show which tasks a session uses, and which reference it, from the composer.",
)];

pub(super) fn section(sheet: &mut SettingsSheet, cx: &mut Context<SettingsSheet>) -> AnyElement {
    let context = sheet.context(cx);
    let mut rows = vec![cloud_row(&context.cloud, cx)];
    for (flag, title, description) in FEATURES {
        if !context.flags.is_offered(flag) {
            continue;
        }
        let flags = context.flags.clone();
        rows.push(
            Row::new(title)
                .description(description)
                .control(switch(
                    format!("switch-{}", flag.key()),
                    context.flags.is_enabled(flag),
                    true,
                    cx,
                    move |on, _, _| flags.set_enabled(flag, on),
                ))
                .render(cx),
        );
    }
    Section::new(rows)
        .heading("Beta features")
        .description("Features still being tested. Turn them on or off on this machine.")
        .render(cx)
}

fn run(
    cloud: &CloudAccess,
    cx: &mut App,
    action: impl FnOnce(CloudAccess) -> futures::future::BoxFuture<'static, ()>,
) {
    let work = action(cloud.clone());
    cx.spawn(async move |_| work.await).detach();
}

/// Cloud sessions: the switch, how the sign-in stands, and its buttons. The
/// sign-in continues in the desktop's browser, so there is no link to copy here.
fn cloud_row(cloud: &CloudAccess, cx: &mut Context<SettingsSheet>) -> AnyElement {
    let p = cx.palette().clone();
    let row = cloud.state().sign_in_row();
    let mut built = Row::new(cloud_text::TITLE)
        .description(row.description)
        .first(true);
    if let Some(toggle) = row.toggle {
        let cloud = cloud.clone();
        built = built.control(switch(
            "switch-cloud-sessions",
            toggle.on,
            toggle.enabled,
            cx,
            move |on, _, cx| {
                run(&cloud, cx, move |c| {
                    Box::pin(async move { c.set_signed_in(on).await })
                })
            },
        ));
    }
    if let Some(error) = row.error {
        built = built.extra(error_line(error, cx));
    }
    let control: Option<AnyElement> = row.control.map(|control| {
        let cloud = cloud.clone();
        match control {
            CloudControl::Retry => GhostButton::new("cloud-retry", cloud_text::RETRY_CONNECTION)
                .bordered()
                .on_click(move |_, _, cx| {
                    run(&cloud, cx, |c| Box::pin(async move { c.refresh().await }))
                })
                .render(cx),
            CloudControl::SignIn => small_primary_button(
                "cloud-sign-in",
                cloud_text::SIGN_IN,
                true,
                cx,
                move |_, _, cx| run(&cloud, cx, |c| Box::pin(async move { c.sign_in().await })),
            ),
            CloudControl::SigningIn => div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(spinner("cloud-signing-in", 16., p.t300))
                .child(
                    GhostButton::new("cloud-cancel", "Cancel")
                        .on_click(move |_, _, cx| {
                            run(&cloud, cx, |c| Box::pin(async move { c.cancel().await }))
                        })
                        .render(cx),
                )
                .into_any_element(),
            CloudControl::SignedIn {
                label,
                can_sign_out,
            } => div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_style(TextStyle::new(13.))
                        .text_color(p.fg)
                        .child(label),
                )
                .child(
                    GhostButton::new("cloud-sign-out", cloud_text::SIGN_OUT)
                        .bordered()
                        .enabled(can_sign_out)
                        .on_click(move |_, _, cx| {
                            run(&cloud, cx, |c| Box::pin(async move { c.sign_out().await }))
                        })
                        .render(cx),
                )
                .into_any_element(),
        }
    });
    if let Some(control) = control {
        built = built.extra(control);
    }
    built.render(cx)
}
