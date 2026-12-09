//! The language a dictation listens for. Recognizers on the phone need one
//! stated, so "automatic" is the first of the phone's languages (most
//! preferred first) that the recognizer reads; a language chosen in Settings
//! wins while the recognizer still reads it.

/// One language to choose in Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanguageOption {
    /// The recognizer's identifier (`ja_JP`).
    pub id: String,
    pub label: String,
}

/// The recognizer's identifier (`ja_JP`) for the language to listen for,
/// `None` when none of them is read.
pub fn resolve<S: AsRef<str>>(
    chosen: Option<&str>,
    preferred: &[S],
    supported: &[S],
) -> Option<String> {
    let supported: Vec<Tag> = supported.iter().map(|s| Tag::new(s.as_ref())).collect();
    if let Some(chosen) = chosen.map(Tag::new) {
        if let Some(found) = supported.iter().find(|tag| tag.same(&chosen)) {
            return Some(found.identifier());
        }
    }
    preferred
        .iter()
        .map(|p| Tag::new(p.as_ref()))
        .find_map(|language| matching(&language, &supported))
        .map(Tag::identifier)
}

/// The languages to choose from, by name, each once.
pub fn options<S: AsRef<str>>(
    supported: &[S],
    name: impl Fn(&str) -> String,
) -> Vec<LanguageOption> {
    let mut seen: Vec<Tag> = Vec::new();
    let mut options: Vec<LanguageOption> = Vec::new();
    for tag in supported.iter().map(|s| Tag::new(s.as_ref())) {
        if seen.iter().any(|t| t.same(&tag)) {
            continue;
        }
        let id = tag.identifier();
        options.push(LanguageOption {
            label: name(&id),
            id,
        });
        seen.push(tag);
    }
    options.sort_by_key(|o| o.label.to_lowercase());
    options
}

/// The same language and region; else the region the language is most
/// likely spoken in (ja → JP, zh-Hant → TW); else any region of it.
fn matching<'a>(language: &Tag, supported: &'a [Tag]) -> Option<&'a Tag> {
    let same: Vec<&Tag> = supported
        .iter()
        .filter(|t| t.language == language.language)
        .collect();
    if let Some(region) = &language.region {
        if let Some(exact) = same.iter().find(|t| t.region.as_ref() == Some(region)) {
            return Some(exact);
        }
    }
    if let Some(likely) = language.likely_region() {
        if let Some(found) = same.iter().find(|t| t.region.as_deref() == Some(likely)) {
            return Some(found);
        }
    }
    same.first().copied()
}

/// A BCP 47 tag or a locale identifier (`zh-Hant-TW`, `en_US`), by its parts.
#[derive(Clone, Debug)]
struct Tag {
    language: String,
    script: Option<String>,
    region: Option<String>,
}

impl Tag {
    fn new(identifier: &str) -> Self {
        let mut parts = identifier.split(['-', '_']).filter(|p| !p.is_empty());
        let language = parts.next().unwrap_or_default().to_lowercase();
        let rest: Vec<&str> = parts.collect();
        let script = rest.iter().find(|p| p.len() == 4).map(|p| {
            let mut s = p.to_lowercase();
            s[..1].make_ascii_uppercase();
            s
        });
        let region = rest
            .iter()
            .find(|p| p.len() == 2 || (p.len() == 3 && p.chars().all(|c| c.is_ascii_digit())))
            .map(|p| p.to_uppercase());
        Self {
            language,
            script,
            region,
        }
    }

    /// The same language and region (the script does not tell recognizers apart).
    fn same(&self, other: &Tag) -> bool {
        self.language == other.language && self.region == other.region
    }

    /// The recognizer's spelling.
    fn identifier(&self) -> String {
        match &self.region {
            Some(region) => format!("{}_{}", self.language, region),
            None => self.language.clone(),
        }
    }

    /// CLDR's likely region of the language (and script).
    fn likely_region(&self) -> Option<&'static str> {
        let lookup = |key: &str| {
            LIKELY_REGIONS
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, region)| *region)
        };
        self.script
            .as_ref()
            .and_then(|script| lookup(&format!("{}-{}", self.language, script)))
            .or_else(|| lookup(&self.language))
    }
}

/// CLDR likely subtags (supplemental/likelySubtags) for the languages the
/// system's recognizers read, with a script where it decides the region.
const LIKELY_REGIONS: &[(&str, &str)] = &[
    ("zh-Hant", "TW"),
    ("zh-Hans", "CN"),
    ("yue-Hans", "CN"),
    ("yue-Hant", "HK"),
    ("af", "ZA"),
    ("ar", "EG"),
    ("bg", "BG"),
    ("bn", "BD"),
    ("ca", "ES"),
    ("cs", "CZ"),
    ("cy", "GB"),
    ("da", "DK"),
    ("de", "DE"),
    ("el", "GR"),
    ("en", "US"),
    ("es", "ES"),
    ("et", "EE"),
    ("eu", "ES"),
    ("fa", "IR"),
    ("fi", "FI"),
    ("fil", "PH"),
    ("fr", "FR"),
    ("ga", "IE"),
    ("gl", "ES"),
    ("gu", "IN"),
    ("he", "IL"),
    ("hi", "IN"),
    ("hr", "HR"),
    ("hu", "HU"),
    ("id", "ID"),
    ("is", "IS"),
    ("it", "IT"),
    ("ja", "JP"),
    ("kk", "KZ"),
    ("kn", "IN"),
    ("ko", "KR"),
    ("lt", "LT"),
    ("lv", "LV"),
    ("ml", "IN"),
    ("mr", "IN"),
    ("ms", "MY"),
    ("mt", "MT"),
    ("nb", "NO"),
    ("nl", "NL"),
    ("no", "NO"),
    ("pa", "IN"),
    ("pl", "PL"),
    ("pt", "BR"),
    ("ro", "RO"),
    ("ru", "RU"),
    ("sk", "SK"),
    ("sl", "SI"),
    ("sr", "RS"),
    ("sv", "SE"),
    ("sw", "TZ"),
    ("ta", "IN"),
    ("te", "IN"),
    ("th", "TH"),
    ("tr", "TR"),
    ("uk", "UA"),
    ("ur", "PK"),
    ("vi", "VN"),
    ("wuu", "CN"),
    ("yue", "HK"),
    ("zh", "CN"),
];

#[cfg(test)]
mod tests {
    use super::*;

    const SUPPORTED: &[&str] = &[
        "en_GB", "en_US", "ja_JP", "fr_FR", "fr_CA", "zh_CN", "zh_TW", "yue_CN",
    ];

    fn auto(preferred: &[&str]) -> Option<String> {
        resolve(None, preferred, SUPPORTED)
    }

    #[test]
    fn automatic_takes_the_preferred_languages_in_order() {
        assert_eq!(auto(&["ja-JP", "en-US"]).as_deref(), Some("ja_JP"));
        assert_eq!(auto(&["de-DE", "en-GB"]).as_deref(), Some("en_GB"));
    }

    #[test]
    fn automatic_keeps_the_preferred_region() {
        assert_eq!(auto(&["fr-CA"]).as_deref(), Some("fr_CA"));
        assert_eq!(auto(&["en-US"]).as_deref(), Some("en_US"));
    }

    #[test]
    fn a_region_not_read_takes_the_languages_likely_region() {
        assert_eq!(auto(&["ja"]).as_deref(), Some("ja_JP"));
        assert_eq!(auto(&["en-JP"]).as_deref(), Some("en_US"));
        assert_eq!(auto(&["fr-BE"]).as_deref(), Some("fr_FR"));
    }

    #[test]
    fn else_any_region_of_the_language() {
        assert_eq!(
            resolve(None, &["en-US"], &["en_GB", "ja_JP"]).as_deref(),
            Some("en_GB")
        );
    }

    #[test]
    fn a_script_picks_its_chinese_region() {
        assert_eq!(auto(&["zh-Hant-TW"]).as_deref(), Some("zh_TW"));
        assert_eq!(auto(&["zh-Hans-CN"]).as_deref(), Some("zh_CN"));
        assert_eq!(auto(&["zh-Hant"]).as_deref(), Some("zh_TW"));
    }

    #[test]
    fn no_preferred_language_read_means_none() {
        assert_eq!(auto(&["de-DE", "ko-KR"]), None);
        assert_eq!(resolve(None, &["en-US"], &[]), None);
    }

    #[test]
    fn the_chosen_language_wins() {
        assert_eq!(
            resolve(Some("fr_FR"), &["ja-JP"], SUPPORTED).as_deref(),
            Some("fr_FR")
        );
        assert_eq!(
            resolve(Some("fr-FR"), &["ja-JP"], SUPPORTED).as_deref(),
            Some("fr_FR")
        );
    }

    #[test]
    fn a_chosen_language_no_longer_read_falls_back_to_automatic() {
        assert_eq!(
            resolve(Some("de_DE"), &["ja-JP"], SUPPORTED).as_deref(),
            Some("ja_JP")
        );
    }

    #[test]
    fn options_are_sorted_by_their_names() {
        let name = |id: &str| match id {
            "en_US" => "English (United States)".to_owned(),
            "ja_JP" => "Japanese (Japan)".to_owned(),
            "fr_FR" => "French (France)".to_owned(),
            other => other.to_owned(),
        };
        let listed = options(&["ja_JP", "en_US", "fr_FR"], name);
        assert_eq!(
            listed.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
            ["en_US", "fr_FR", "ja_JP"]
        );
        assert_eq!(listed[0].label, "English (United States)");
    }

    #[test]
    fn options_are_listed_once() {
        let listed = options(&["en_US", "en-US", "ja_JP"], str::to_owned);
        assert_eq!(
            listed.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
            ["en_US", "ja_JP"]
        );
    }
}
