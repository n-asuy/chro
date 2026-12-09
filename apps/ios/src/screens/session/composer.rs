//! What the conversation puts into the app's one composer (SwiftUI app:
//! Session/SessionPromptArea.swift `composerHeader`, `refsButton` and
//! `sendControls`): the cleaned-workspace notice and the waiting messages
//! above the editor, the Refs button after the model pill, and Send, Add to
//! queue or Stop in place of Send.
use super::colors::alpha;
use super::prompt_content::{Attachment, PromptContent};
use super::SessionScreen;
use crate::screens::home::composer::ComposerParts;
use crate::theme::ThemeExt;
use crate::ui::icon;
use gpui::{div, prelude::*, px, AnyElement, Context, IntoElement, Window};

/// What the send controls show (SendControls).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendControls {
    /// Idle: the solid Send, disabled while the prompt is empty.
    Send { enabled: bool },
    /// A turn runs: the soft Stop, with Add to queue beside it once there is a prompt.
    Running { can_queue: bool },
    /// Stop was pressed: the disabled spinner.
    Stopping,
}

impl SendControls {
    /// Nothing is sent while the prompt is empty or its photos still upload.
    pub fn resolve(
        is_running: bool,
        is_stopping: bool,
        is_empty: bool,
        is_uploading: bool,
    ) -> Self {
        let ready = !is_empty && !is_uploading;
        if is_stopping {
            Self::Stopping
        } else if is_running {
            Self::Running { can_queue: ready }
        } else {
            Self::Send { enabled: ready }
        }
    }
}

/// A queued message's text and what it carries.
pub struct QueuePreview {
    pub text: String,
    pub images: usize,
    pub references: usize,
    pub skills: usize,
}

impl QueuePreview {
    pub fn of(prompt: &str) -> Self {
        let parsed = PromptContent::parse(prompt);
        let mut preview = Self {
            text: parsed.text.trim().to_owned(),
            images: 0,
            references: 0,
            skills: 0,
        };
        for attachment in &parsed.attachments {
            match attachment {
                Attachment::Image { .. } => preview.images += 1,
                Attachment::Skill { .. } => preview.skills += 1,
                _ => preview.references += 1,
            }
        }
        preview
    }
}

/// The conversation's parts of the composer, built each time it is drawn.
pub fn parts(
    screen: &SessionScreen,
    _: &mut Window,
    cx: &mut Context<SessionScreen>,
) -> ComposerParts {
    let dictation = crate::bridge::dictation::Dictation::shared(cx);
    let shown = screen.shown();
    let composer = screen.composer.read(cx);
    // Words being dictated into this composer can be sent before they are in the draft.
    let dictation = dictation.read(cx);
    let dictating = dictation.phase().target() == Some(composer.dictation_target().as_ref())
        && !dictation.live_text().is_empty();
    let is_empty = composer.is_empty(cx) && !dictating;
    let controls = SendControls::resolve(
        shown.is_running(),
        screen.is_stopping,
        is_empty,
        composer.is_uploading(),
    );
    ComposerParts {
        header: super::queue::composer_header(screen, &shown, cx)
            .into_iter()
            .collect(),
        accessory: super::sheets::refs_button(screen, &shown, cx),
        trailing: Some(send_controls(screen, controls, cx)),
    }
}

/// `.round`: the 36pt send, queue and stop buttons.
fn round_button(
    id: &'static str,
    glyph: Option<&'static str>,
    solid: bool,
    enabled: bool,
    cx: &Context<SessionScreen>,
) -> gpui::Stateful<gpui::Div> {
    let p = cx.palette().clone();
    let (fill, foreground) = match (enabled, solid) {
        (false, _) => (p.disabled_fill, p.disabled_foreground),
        (true, true) => (p.primary, p.primary_foreground),
        (true, false) => (alpha(p.primary, 0.1), p.primary),
    };
    div()
        .id(id)
        .size(px(44.))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(36.))
                .rounded_full()
                .bg(fill)
                .flex()
                .items_center()
                .justify_center()
                .child(match glyph {
                    Some(name) => icon(name, if name == "square" { 17. } else { 18. }, foreground)
                        .into_any_element(),
                    None => fluid_ui::spinner::spinner(foreground, 17.).into_any_element(),
                }),
        )
}

fn send_controls(
    screen: &SessionScreen,
    controls: SendControls,
    cx: &mut Context<SessionScreen>,
) -> AnyElement {
    let submitting = screen.is_submitting;
    match controls {
        SendControls::Send { enabled } => {
            let enabled = enabled && !submitting;
            round_button("composer-send", Some("arrow-up-sw3"), true, enabled, cx)
                .when(enabled, |b| {
                    b.on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
                })
                .into_any_element()
        }
        SendControls::Running { can_queue } => div()
            .flex()
            .flex_row()
            .gap(px(6.))
            .when(can_queue, |row| {
                row.child(
                    round_button("queue", Some("list-plus"), true, !submitting, cx)
                        .when(!submitting, |b| {
                            b.on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
                        }),
                )
            })
            .child(
                round_button("stop", Some("square"), false, true, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            )
            .into_any_element(),
        SendControls::Stopping => round_button("stop", None, false, false, cx).into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_follow_the_turn_and_the_draft() {
        assert_eq!(
            SendControls::resolve(false, false, true, false),
            SendControls::Send { enabled: false }
        );
        assert_eq!(
            SendControls::resolve(false, false, false, false),
            SendControls::Send { enabled: true }
        );
        assert_eq!(
            SendControls::resolve(false, false, false, true),
            SendControls::Send { enabled: false },
            "photos still uploading hold the send"
        );
        assert_eq!(
            SendControls::resolve(true, false, true, false),
            SendControls::Running { can_queue: false }
        );
        assert_eq!(
            SendControls::resolve(true, false, false, false),
            SendControls::Running { can_queue: true }
        );
        assert_eq!(
            SendControls::resolve(true, false, false, true),
            SendControls::Running { can_queue: false }
        );
        assert_eq!(
            SendControls::resolve(true, true, false, false),
            SendControls::Stopping
        );
    }

    #[test]
    fn a_queued_preview_counts_what_it_carries() {
        let preview = QueuePreview::of(
            "<context>\n<file path=\"a.rs\" />\n</context>\n![x](/x.png)\nThen this",
        );
        assert_eq!(preview.text, "Then this");
        assert_eq!(
            (preview.images, preview.references, preview.skills),
            (1, 1, 0)
        );
    }
}
