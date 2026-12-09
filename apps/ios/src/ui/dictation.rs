//! The composer's dictation controls (SwiftUI app:
//! Dictation/DictationControls.swift; the desktop's dictation-button.tsx,
//! dictation-recorder.tsx and dictation-waveform.tsx): the microphone beside
//! Send, the recorder in place of the composer's controls while dictating,
//! the words heard so far, and what stands in the way.
//!
//! The view holding them observes [`Dictation::shared`] (every level and word
//! notifies it) and names its composer with [`composer_target`]; it calls
//! `composer_appeared` / `composer_left` while it is on screen.
use crate::bridge::dictation::{
    self, text as words, Deliver, Dictation, DictationNotice, DictationPermission, DictationPhase,
    SpeechModel, SpeechRecognitionPlace,
};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::icon;
use gpui::{
    canvas, div, fill, point, prelude::*, px, size, AnyElement, App, Bounds, Entity, EntityId,
    IntoElement, SharedString,
};
use std::rc::Rc;
use std::time::SystemTime;

/// Puts dictated words into a composer's draft (at its caret).
pub type DeliverWords = Rc<dyn Fn(String, &mut App)>;

/// The target a composer's dictation is kept under.
pub fn composer_target(composer: EntityId) -> SharedString {
    format!("composer-{composer}").into()
}

/// The composer's microphone; nothing where the phone cannot dictate.
pub fn dictation_button(
    dictation: &Entity<Dictation>,
    target: SharedString,
    deliver: DeliverWords,
    cx: &App,
) -> Option<AnyElement> {
    if !dictation.read(cx).is_supported() {
        return None;
    }
    let p = cx.palette();
    let dictation = dictation.clone();
    Some(
        div()
            // The keyboard has a "Dictate" key of its own.
            .id("composer-dictate")
            .size(px(36.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(18.))
            .active(|s| s.bg(p.pressed))
            .child(icon("mic", 18., p.t300))
            .on_click(move |_, _, cx| {
                let deliver = deliver.clone();
                let deliver: Deliver = Box::new(move |words, cx| deliver(words, cx));
                dictation
                    .update(cx, |d, cx| d.toggle(&target, deliver, cx))
                    .detach();
            })
            .into_any_element(),
    )
}

/// In place of the composer's controls while dictating: the voice, how long,
/// and how to end it. Send stays beside it and sends what was said.
pub fn dictation_recorder(dictation: &Entity<Dictation>, cx: &App) -> AnyElement {
    let p = cx.palette().clone();
    let state = dictation.read(cx);
    let phase = state.phase().clone();
    let reading = phase.is_finishing();
    let levels: Rc<[f32]> = state.levels().into();
    let (cancel, finish) = (dictation.clone(), dictation.clone());
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .min_h(px(40.))
        .child(
            div()
                .flex_1()
                .h(px(24.))
                .pl(px(4.))
                .when(reading, |d| d.opacity(0.4))
                .child(waveform(levels, p.fg)),
        )
        .when(
            matches!(
                phase,
                DictationPhase::Recording {
                    place: SpeechRecognitionPlace::Server,
                    ..
                }
            ),
            |row| row.child(icon("cloud", 14., p.t300)),
        )
        .when_some(phase.started_at(), |row, started| {
            row.child(
                div()
                    .text_style(TextStyle::new(12.).weight(500.))
                    .text_color(p.t300)
                    .child(elapsed(started, SystemTime::now())),
            )
        })
        .child(
            div()
                .id("dictation-cancel")
                .size(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(18.))
                .active(|s| s.bg(p.pressed))
                .child(icon("x", 17., p.t300))
                .on_click(move |_, _, cx| {
                    cancel.update(cx, |d, cx| d.cancel(cx)).detach();
                }),
        )
        .child(
            div()
                .id("dictation-finish")
                .size(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(p.primary.opacity(0.1))
                .child(if phase.is_recording() {
                    icon("check-sw3", 16., p.primary).into_any_element()
                } else {
                    fluid_ui::spinner::spinner(p.primary, 16.).into_any_element()
                })
                .when(phase.is_recording(), |button| {
                    button.on_click(move |_, _, cx| {
                        finish.update(cx, |d, cx| d.finish(cx)).detach();
                    })
                }),
        )
        .into_any_element()
}

/// "m:ss" since `started`.
pub fn elapsed(started: SystemTime, now: SystemTime) -> String {
    let seconds = now
        .duration_since(started)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// The words heard so far, under what was typed, until they go in.
pub fn dictation_live_words(
    dictation: &Entity<Dictation>,
    target: &str,
    cx: &App,
) -> Option<AnyElement> {
    let state = dictation.read(cx);
    if state.phase().target() != Some(target) || state.live_text().is_empty() {
        return None;
    }
    Some(
        div()
            .id("dictation-live-words")
            .w_full()
            .text_style(TextStyle::new(15.).line_height(1.625))
            .text_color(cx.palette().t300)
            .line_clamp(4)
            .child(SharedString::from(state.live_text().to_owned()))
            .into_any_element(),
    )
}

/// What the microphone has to say, inside the composer it was used from.
pub fn dictation_notice(
    dictation: &Entity<Dictation>,
    target: &str,
    cx: &App,
) -> Option<AnyElement> {
    let notice = dictation.read(cx).notice()?.clone();
    if notice.target != target {
        return None;
    }
    let p = cx.palette().clone();
    let content: Vec<AnyElement> = match &notice.notice {
        DictationNotice::Model => model_notice(dictation, cx),
        DictationNotice::Blocked(permission) => vec![
            div()
                .child(match permission {
                    DictationPermission::Microphone => words::MICROPHONE_OFF,
                    DictationPermission::SpeechRecognition => words::SPEECH_RECOGNITION_OFF,
                })
                .into_any_element(),
            ghost_button(
                "dictation-open-settings",
                words::OPEN_SETTINGS,
                cx,
                |_, _, cx| dictation::open_settings(cx),
            ),
        ],
        DictationNotice::Silent => vec![div().child(words::SILENT).into_any_element()],
        DictationNotice::Failed(reason) => {
            vec![div().child(words::failed(reason)).into_any_element()]
        }
        DictationNotice::NoLanguage => vec![div().child(words::NO_LANGUAGE).into_any_element()],
    };
    let dismiss = dictation.clone();
    let target = notice.target.clone();
    Some(
        div()
            .id("dictation-notice")
            .flex()
            .flex_row()
            .items_start()
            .gap(px(8.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
            .bg(p.bg90)
            .border_1()
            .border_color(p.border)
            .text_style(TextStyle::new(13.).line_height(1.5))
            .text_color(p.fg)
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .children(content),
            )
            .child(
                div()
                    .id("dictation-dismiss")
                    .mt(px(-10.))
                    .mr(px(-8.))
                    .size(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon("x", 14., p.t300))
                    .on_click(move |_, _, cx| {
                        dismiss.update(cx, |d, cx| d.dismiss_notice(&target, cx));
                    }),
            )
            .into_any_element(),
    )
}

/// The model to download before dictating, with its progress.
fn model_notice(dictation: &Entity<Dictation>, cx: &App) -> Vec<AnyElement> {
    if dictation.read(cx).status().map(|s| &s.model) == Some(&SpeechModel::Ready) {
        return vec![div().child(words::MODEL_READY).into_any_element()];
    }
    let mut parts = vec![
        div()
            .text_style(TextStyle::new(13.).weight(600.))
            .child(words::MODEL_TITLE)
            .into_any_element(),
        dictation_model_description(dictation, cx),
    ];
    parts.extend(dictation_model_progress(dictation, cx));
    if let Some(action) = dictation_model_action(dictation, cx) {
        parts.push(
            div()
                .flex()
                .flex_row()
                .child(div().flex_1())
                .child(action)
                .into_any_element(),
        );
    }
    parts
}

/// The model's state in one sentence (also Settings › General › Dictation).
pub fn dictation_model_description(dictation: &Entity<Dictation>, cx: &App) -> AnyElement {
    let state = dictation.read(cx);
    let model = state
        .status()
        .map(|s| s.model.clone())
        .unwrap_or(SpeechModel::Absent);
    let language = state
        .language()
        .map(|l| dictation::language_name(&l))
        .unwrap_or_default();
    div()
        .text_style(TextStyle::new(12.5).line_height(1.5))
        .text_color(cx.palette().t300)
        .child(words::model(&model, &language))
        .into_any_element()
}

/// The download's progress bar, while downloading.
pub fn dictation_model_progress(dictation: &Entity<Dictation>, cx: &App) -> Option<AnyElement> {
    let Some(SpeechModel::Downloading(share)) = dictation.read(cx).status().map(|s| &s.model)
    else {
        return None;
    };
    let p = cx.palette();
    let share = share.clamp(0., 1.) as f32;
    Some(
        div()
            .h(px(4.))
            .w_full()
            .rounded(px(2.))
            .bg(p.muted)
            .child(
                div()
                    .h_full()
                    .w(gpui::relative(share))
                    .rounded(px(2.))
                    .bg(p.primary),
            )
            .into_any_element(),
    )
}

/// Download, or stop downloading; nothing once the model is there.
pub fn dictation_model_action(dictation: &Entity<Dictation>, cx: &App) -> Option<AnyElement> {
    let model = dictation.read(cx).status().map(|s| s.model.clone())?;
    let dictation = dictation.clone();
    match model {
        SpeechModel::Ready => None,
        SpeechModel::Downloading(_) => Some(ghost_button(
            "dictation-cancel-download",
            words::CANCEL_DOWNLOAD,
            cx,
            move |_, _, cx| dictation.update(cx, |d, cx| d.cancel_download(cx)),
        )),
        SpeechModel::Absent | SpeechModel::Failed(_) => {
            let title = if model == SpeechModel::Absent {
                words::DOWNLOAD
            } else {
                words::RETRY
            };
            let p = cx.palette();
            Some(
                div()
                    .id("dictation-download")
                    .min_h(px(36.))
                    .px(px(14.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .bg(p.primary)
                    .text_color(p.primary_foreground)
                    .text_style(TextStyle::new(13.5).weight(500.))
                    .active(|s| s.opacity(0.85))
                    .child(title)
                    .on_click(move |_, _, cx| {
                        dictation.update(cx, |d, cx| d.download_model(cx)).detach();
                    })
                    .into_any_element(),
            )
        }
    }
}

/// `.ghostbtn` bordered: a quiet text button.
fn ghost_button(
    id: &'static str,
    title: &'static str,
    cx: &App,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut App) + 'static,
) -> AnyElement {
    let p = cx.palette();
    div()
        .id(id)
        .flex()
        .flex_row()
        .child(
            div()
                .h(px(36.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .border_1()
                .border_color(p.border)
                .text_style(TextStyle::new(13.5))
                .text_color(p.t300)
                .child(title),
        )
        .active(|s| s.opacity(0.6))
        .on_click(on_click)
        .into_any_element()
}

const BAR_WIDTH: f32 = 2.;
const BAR_STEP: f32 = 4.;
const MIN_BAR_HEIGHT: f32 = 2.;
/// One bar for this many levels, so the voice moves at a readable pace.
const LEVELS_PER_BAR: usize = 2;

/// The bars of the waveform, oldest first: the loudest of each pair of
/// levels, aligned so the newest level always ends a bar.
pub fn bars(levels: &[f32]) -> Vec<f32> {
    let start = levels.len() % LEVELS_PER_BAR;
    levels[start..]
        .chunks(LEVELS_PER_BAR)
        .map(|chunk| chunk.iter().copied().fold(0., f32::max))
        .collect()
}

/// The voice as it was spoken: bars that follow the microphone's level,
/// newest on the right.
fn waveform(levels: Rc<[f32]>, color: gpui::Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds: Bounds<gpui::Pixels>, _, window, _| {
            let bars = bars(&levels);
            let width = f32::from(bounds.size.width);
            let height = f32::from(bounds.size.height);
            let count = (width / BAR_STEP) as usize;
            for index in 0..count {
                let level = bars.len().checked_sub(index + 1).map_or(0., |i| bars[i]);
                let bar = (level * height).max(MIN_BAR_HEIGHT);
                let x = width - (index + 1) as f32 * BAR_STEP + BAR_STEP - BAR_WIDTH;
                let origin = bounds.origin + point(px(x), px((height - bar) / 2.));
                let color = if level > 0. {
                    color
                } else {
                    color.opacity(0.35)
                };
                window.paint_quad(
                    fill(Bounds::new(origin, size(px(BAR_WIDTH), px(bar))), color)
                        .corner_radii(px(BAR_WIDTH / 2.)),
                );
            }
        },
    )
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_newest_level_ends_a_bar() {
        assert_eq!(bars(&[0.1, 0.5, 0.2, 0.3]), [0.5, 0.3]);
        assert_eq!(bars(&[0.9, 0.1, 0.5, 0.2]), [0.9, 0.5]);
        assert_eq!(bars(&[0.9, 0.1, 0.5]), [0.5]);
        assert!(bars(&[]).is_empty());
    }

    #[test]
    fn shows_minutes_and_seconds() {
        let start = SystemTime::UNIX_EPOCH;
        assert_eq!(elapsed(start, start + Duration::from_secs(65)), "1:05");
        assert_eq!(elapsed(start + Duration::from_secs(5), start), "0:00");
    }
}
