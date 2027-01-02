//! What the recognizer reads: its sample rate and its languages, by the codes
//! the system and the settings use.

/// Sample rate of the audio the recognizer reads.
pub const RECOGNIZER_RATE: f64 = 16_000.0;

/// Language codes and the names the recognizer answers to.
const LANGUAGES: [(&str, &str); 30] = [
    ("ar", "Arabic"),
    ("cs", "Czech"),
    ("da", "Danish"),
    ("de", "German"),
    ("el", "Greek"),
    ("en", "English"),
    ("es", "Spanish"),
    ("fa", "Persian"),
    ("fi", "Finnish"),
    ("fil", "Filipino"),
    ("fr", "French"),
    ("hi", "Hindi"),
    ("hu", "Hungarian"),
    ("id", "Indonesian"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("mk", "Macedonian"),
    ("ms", "Malay"),
    ("nl", "Dutch"),
    ("pl", "Polish"),
    ("pt", "Portuguese"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("sv", "Swedish"),
    ("th", "Thai"),
    ("tr", "Turkish"),
    ("vi", "Vietnamese"),
    ("yue", "Cantonese"),
    ("zh", "Chinese"),
];

/// The codes the settings offer.
pub fn codes() -> Vec<&'static str> {
    LANGUAGES.iter().map(|(code, _)| *code).collect()
}

/// A language code for an explicit locale or recognizer name.
pub fn code(locale_or_name: &str) -> Option<&'static str> {
    let input = locale_or_name.trim();
    let language = input.split(['-', '_']).next()?;
    LANGUAGES
        .iter()
        .find(|(code, name)| {
            code.eq_ignore_ascii_case(language) || name.eq_ignore_ascii_case(input)
        })
        .map(|(code, _)| *code)
}

/// The recognizer's name for a locale ("ja-JP", "zh-Hans", "en").
pub fn name(locale: &str) -> Option<&'static str> {
    let language = locale.split(['-', '_']).next().unwrap_or_default();
    LANGUAGES
        .iter()
        .find(|(code, _)| code.eq_ignore_ascii_case(language))
        .map(|(_, name)| *name)
}

/// The languages a dictation can be in, most likely first: the one chosen in
/// the settings, else the system's. Empty when neither names one the
/// recognizer reads.
pub fn expected(chosen: Option<&str>, preferred: &[String]) -> Vec<&'static str> {
    if let Some(name) = chosen.and_then(name) {
        return vec![name];
    }
    let mut names = Vec::new();
    for name in preferred.iter().filter_map(|locale| name(locale)) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The expected language to read again in, when another one was detected: a
/// short or unclear utterance can be taken for a neighbouring language and
/// then written fluently in it.
pub fn instead_of(detected: &str, expected: &[String]) -> Option<String> {
    if expected.iter().any(|name| name == detected) {
        return None;
    }
    expected.first().cloned()
}

/// The system's languages, most preferred first.
#[cfg(target_os = "macos")]
pub fn preferred() -> Vec<String> {
    objc2_foundation::NSLocale::preferredLanguages()
        .iter()
        .map(|s| s.to_string())
        .collect()
}

#[cfg(not(target_os = "macos"))]
pub fn preferred() -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system(locales: &[&str]) -> Vec<String> {
        locales.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn locales_map_to_the_recognizers_names() {
        assert_eq!(name("ja-JP"), Some("Japanese"));
        assert_eq!(name("zh-Hans-CN"), Some("Chinese"));
        assert_eq!(name("pt_BR"), Some("Portuguese"));
        assert_eq!(name("xx"), None);
    }

    #[test]
    fn a_chosen_language_is_the_only_one_expected() {
        assert_eq!(expected(Some("fr"), &system(&["ja-JP"])), ["French"]);
    }

    #[test]
    fn automatic_expects_the_systems_languages_in_order() {
        assert_eq!(
            expected(None, &system(&["en-JP", "ja-JP", "en-US"])),
            ["English", "Japanese"]
        );
    }

    #[test]
    fn a_choice_the_recognizer_does_not_read_is_automatic() {
        assert_eq!(expected(Some("xx"), &system(&["ja-JP"])), ["Japanese"]);
    }

    #[test]
    fn only_an_unexpected_language_is_read_again() {
        let expected = system(&["English", "Japanese"]);
        assert_eq!(instead_of("Japanese", &expected), None);
        assert_eq!(instead_of("Chinese", &expected), Some("English".into()));
        assert_eq!(instead_of("Spanish", &[]), None);
    }
}
