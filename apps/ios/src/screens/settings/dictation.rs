//! Settings › General › Dictation (dictation-settings-section.tsx; the
//! SwiftUI app's DictationSettingsSection.swift). This phone's own setting:
//! the desktop's dictation runs on the desktop. Absent where the phone
//! cannot dictate.
use super::components::{select_button, Row, Section};
use super::SettingsSheet;
use crate::bridge::dictation::{self, language, text as words, Dictation, SpeechLanguageStatus};
use crate::services::settings::SettingsPane;
use crate::ui::dictation::{
    dictation_model_action, dictation_model_description, dictation_model_progress,
};
use gpui::{div, prelude::*, px, AnyElement, Context, Entity};

/// The option that hands the choice back to the phone's languages.
const AUTOMATIC_ID: &str = "automatic";

/// The language chosen in Settings while the recognizer still reads it,
/// spelled as the options are; `None` reads as automatic.
pub(crate) fn chosen_language(chosen: Option<&str>, languages: &[String]) -> Option<String> {
    chosen.and_then(|chosen| language::resolve(Some(chosen), &[] as &[String], languages))
}

/// The option list: Automatic (naming the language it picks now), then every
/// language the recognizer reads, by name.
pub(crate) fn language_groups(
    languages: &[String],
    automatic: Option<&str>,
    name: impl Fn(&str) -> String,
) -> Vec<Vec<(String, String)>> {
    let automatic_label = match automatic {
        Some(language) => format!("{} ({})", words::AUTOMATIC, name(language)),
        None => words::AUTOMATIC.to_owned(),
    };
    vec![
        vec![(AUTOMATIC_ID.to_owned(), automatic_label)],
        language::options(languages, name)
            .into_iter()
            .map(|option| (option.id, option.label))
            .collect(),
    ]
}

/// What picking an option chooses: `None` is automatic.
pub(crate) fn picked_language(id: &str) -> Option<String> {
    (id != AUTOMATIC_ID).then(|| id.to_owned())
}

pub(super) fn section(cx: &mut Context<SettingsSheet>) -> Option<AnyElement> {
    let dictation = Dictation::shared(cx);
    let state = dictation.read(cx);
    if !state.is_supported() {
        return None;
    }
    let status: Option<SpeechLanguageStatus> = state.status().cloned();
    let downloadable = status.as_ref().is_some_and(|s| s.is_downloadable);
    let mut rows = Vec::new();
    if downloadable {
        let extra = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(dictation_model_description(&dictation, cx))
            .children(dictation_model_progress(&dictation, cx));
        let mut row = Row::new(words::MODEL_ROW_TITLE).first(true).extra(extra);
        if let Some(action) = dictation_model_action(&dictation, cx) {
            row = row.control(action);
        }
        rows.push(row.render(cx));
    }
    rows.push(language_row(&dictation, !downloadable, cx));
    if let Some(status) = status.filter(|s| !s.is_downloadable) {
        rows.push(
            Row::new(words::RECOGNITION_TITLE)
                .description(words::recognition(status.place))
                .render(cx),
        );
    }
    Some(Section::new(rows).heading(words::SETTINGS_TITLE).render(cx))
}

fn language_row(
    dictation: &Entity<Dictation>,
    first: bool,
    cx: &mut Context<SettingsSheet>,
) -> AnyElement {
    let state = dictation.read(cx);
    let languages = state.languages().unwrap_or_default().to_vec();
    let chosen = chosen_language(state.chosen_language(), &languages);
    let automatic = state.automatic_language();
    let value = chosen
        .as_deref()
        .map(dictation::language_name)
        .unwrap_or_else(|| words::AUTOMATIC.to_owned());
    let this = cx.entity().downgrade();
    let dictation = dictation.clone();
    let picker = select_button(
        "settings-dictation-language",
        value,
        true,
        cx,
        move |_, _, cx| {
            let groups =
                language_groups(&languages, automatic.as_deref(), dictation::language_name);
            let selected = chosen.clone().unwrap_or_else(|| AUTOMATIC_ID.to_owned());
            let dictation = dictation.clone();
            this.update(cx, |sheet, cx| {
                sheet.present_options(
                    SettingsPane::General,
                    words::LANGUAGE_TITLE,
                    groups,
                    Some(selected),
                    move |id, _, cx| {
                        dictation.update(cx, |d, cx| d.choose(picked_language(&id), cx));
                    },
                    cx,
                );
            })
            .ok();
        },
    );
    Row::new(words::LANGUAGE_TITLE)
        .description(words::LANGUAGE_DESCRIPTION)
        .first(first)
        .control(picker)
        .render(cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn languages() -> Vec<String> {
        ["en_US", "ja_JP", "en-US", "fr_FR"]
            .into_iter()
            .map(String::from)
            .collect()
    }

    fn name(id: &str) -> String {
        match id {
            "en_US" => "English (United States)",
            "ja_JP" => "Japanese (Japan)",
            "fr_FR" => "French (France)",
            other => other,
        }
        .to_owned()
    }

    #[test]
    fn automatic_names_the_language_it_picks_and_leads_the_options() {
        let groups = language_groups(&languages(), Some("ja_JP"), name);
        assert_eq!(
            groups[0],
            vec![(
                "automatic".to_owned(),
                "Automatic (Japanese (Japan))".to_owned()
            )]
        );
        let labels: Vec<&str> = groups[1].iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(
            labels,
            [
                "English (United States)",
                "French (France)",
                "Japanese (Japan)"
            ]
        );
    }

    #[test]
    fn automatic_without_a_readable_language_is_just_automatic() {
        assert_eq!(language_groups(&[], None, name)[0][0].1, "Automatic");
    }

    #[test]
    fn a_choice_the_recognizer_no_longer_reads_shows_as_automatic() {
        assert_eq!(
            chosen_language(Some("ja-JP"), &languages()).as_deref(),
            Some("ja_JP")
        );
        assert_eq!(chosen_language(Some("de_DE"), &languages()), None);
        assert_eq!(chosen_language(None, &languages()), None);
    }

    #[test]
    fn picking_automatic_clears_the_choice() {
        assert_eq!(picked_language("automatic"), None);
        assert_eq!(picked_language("ja_JP").as_deref(), Some("ja_JP"));
    }
}
