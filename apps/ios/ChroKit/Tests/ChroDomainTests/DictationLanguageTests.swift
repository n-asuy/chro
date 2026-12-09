import ChroDomain
import Testing

/// Which language a dictation listens for: the one chosen in Settings, else
/// the first of the phone's languages the recognizer reads.
@Suite struct DictationLanguageTests {
    private let supported = ["en_GB", "en_US", "ja_JP", "fr_FR", "fr_CA", "zh_CN", "zh_TW", "yue_CN"]

    @Test func automaticTakesThePreferredLanguagesInOrder() {
        #expect(DictationLanguage.resolve(chosen: nil, preferred: ["ja-JP", "en-US"], supported: supported) == "ja_JP")
        #expect(DictationLanguage.resolve(chosen: nil, preferred: ["de-DE", "en-GB"], supported: supported) == "en_GB")
    }

    @Test func automaticKeepsThePreferredRegion() {
        #expect(DictationLanguage.resolve(chosen: nil, preferred: ["fr-CA"], supported: supported) == "fr_CA")
        #expect(DictationLanguage.resolve(chosen: nil, preferred: ["en-US"], supported: supported) == "en_US")
    }

    @Test func aRegionNotReadTakesTheLanguagesLikelyRegion() {
        #expect(DictationLanguage.resolve(chosen: nil, preferred: ["ja"], supported: supported) == "ja_JP")
        #expect(DictationLanguage.resolve(chosen: nil, preferred: ["en-JP"], supported: supported) == "en_US")
        #expect(DictationLanguage.resolve(chosen: nil, preferred: ["fr-BE"], supported: supported) == "fr_FR")
    }

    @Test func elseAnyRegionOfTheLanguage() {
        #expect(DictationLanguage.resolve(chosen: nil, preferred: ["en-US"], supported: ["en_GB", "ja_JP"]) == "en_GB")
    }

    @Test func aScriptPicksItsChineseRegion() {
        #expect(DictationLanguage.resolve(chosen: nil, preferred: ["zh-Hant-TW"], supported: supported) == "zh_TW")
        #expect(DictationLanguage.resolve(chosen: nil, preferred: ["zh-Hans-CN"], supported: supported) == "zh_CN")
        #expect(DictationLanguage.resolve(chosen: nil, preferred: ["zh-Hant"], supported: supported) == "zh_TW")
    }

    @Test func noPreferredLanguageReadMeansNone() {
        #expect(DictationLanguage.resolve(chosen: nil, preferred: ["de-DE", "ko-KR"], supported: supported) == nil)
        #expect(DictationLanguage.resolve(chosen: nil, preferred: ["en-US"], supported: []) == nil)
    }

    @Test func theChosenLanguageWins() {
        #expect(DictationLanguage.resolve(chosen: "fr_FR", preferred: ["ja-JP"], supported: supported) == "fr_FR")
        #expect(DictationLanguage.resolve(chosen: "fr-FR", preferred: ["ja-JP"], supported: supported) == "fr_FR")
    }

    @Test func aChosenLanguageNoLongerReadFallsBackToAutomatic() {
        #expect(DictationLanguage.resolve(chosen: "de_DE", preferred: ["ja-JP"], supported: supported) == "ja_JP")
    }

    @Test func optionsAreSortedByTheirNames() {
        let names = ["en_US": "English (United States)", "ja_JP": "Japanese (Japan)", "fr_FR": "French (France)"]
        let options = DictationLanguage.options(["ja_JP", "en_US", "fr_FR"]) { names[$0] ?? $0 }
        #expect(options.map(\.id) == ["en_US", "fr_FR", "ja_JP"])
        #expect(options.map(\.label) == ["English (United States)", "French (France)", "Japanese (Japan)"])
    }

    @Test func optionsAreListedOnce() {
        let options = DictationLanguage.options(["en_US", "en-US", "ja_JP"]) { $0 }
        #expect(options.map(\.id) == ["en_US", "ja_JP"])
    }
}
