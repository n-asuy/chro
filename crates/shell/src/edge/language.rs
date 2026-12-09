//! The pinned renderer's Intl.DisplayNames catalog and locale sort order.
use serde::Deserialize;
use std::sync::OnceLock;
use ui_core::i18n::Locale;

#[derive(Deserialize)]
pub struct Language {
    pub code: String,
    pub label: String,
}
#[derive(Deserialize)]
struct Catalog {
    en: Vec<Language>,
    ja: Vec<Language>,
}
pub fn options(locale: Locale) -> &'static [Language] {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    let catalog = CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("language-names.json")).expect("bundled language catalog")
    });
    match locale {
        Locale::En => &catalog.en,
        Locale::Ja => &catalog.ja,
    }
}
pub fn name(code: &str, locale: Locale) -> &str {
    options(locale)
        .iter()
        .find(|entry| entry.code == code)
        .map(|entry| entry.label.as_str())
        .unwrap_or(code)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offered_languages_have_localized_names_and_locale_order() {
        for locale in [Locale::En, Locale::Ja] {
            let entries = options(locale);
            assert_eq!(entries.len(), speech_to_text::languages::codes().len());
            for code in speech_to_text::languages::codes() {
                assert!(entries.iter().any(|entry| entry.code == code));
            }
        }
        assert_eq!(name("ja", Locale::En), "Japanese");
        assert_eq!(name("ja", Locale::Ja), "日本語");
        assert_eq!(options(Locale::En)[0].label, "Arabic");
        assert_eq!(options(Locale::Ja)[0].label, "アラビア語");
        assert_eq!(name("unknown", Locale::En), "unknown");
    }
}
