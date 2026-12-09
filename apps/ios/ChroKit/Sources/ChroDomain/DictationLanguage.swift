import Foundation

/// The language a dictation listens for. Recognizers on the phone need one
/// stated, so "automatic" is the first of the phone's languages (most
/// preferred first) that the recognizer reads; a language chosen in Settings
/// wins while the recognizer still reads it.
public enum DictationLanguage {
    /// One language to choose in Settings.
    public struct Option: Equatable, Sendable, Identifiable {
        public let id: String
        public let label: String
    }

    /// The recognizer's identifier (`ja_JP`) for the language to listen for,
    /// nil when none of them is read.
    public static func resolve(chosen: String?, preferred: [String], supported: [String]) -> String? {
        let supported = supported.map(Tag.init)
        if let chosen, let match = supported.first(where: { $0 == Tag(chosen) }) { return match.identifier }
        for language in preferred.map(Tag.init) {
            if let match = match(language, in: supported) { return match.identifier }
        }
        return nil
    }

    /// The languages to choose from, by name.
    public static func options(_ supported: [String], name: (String) -> String) -> [Option] {
        var seen = Set<Tag>()
        return supported.map(Tag.init).filter { seen.insert($0).inserted }
            .map { Option(id: $0.identifier, label: name($0.identifier)) }
            .sorted { $0.label.localizedStandardCompare($1.label) == .orderedAscending }
    }

    /// The same language and region; else the region the language is most
    /// likely spoken in (ja → JP, zh-Hant → TW); else any region of it.
    private static func match(_ language: Tag, in supported: [Tag]) -> Tag? {
        let same = supported.filter { $0.language == language.language }
        if let region = language.region, let exact = same.first(where: { $0.region == region }) { return exact }
        if let likely = language.likelyRegion, let match = same.first(where: { $0.region == likely }) { return match }
        return same.first
    }

    /// A BCP 47 tag or a locale identifier (`zh-Hant-TW`, `en_US`), by its parts.
    private struct Tag: Hashable {
        let language: String
        let script: String?
        let region: String?

        init(_ identifier: String) {
            let parts = identifier.split(whereSeparator: { $0 == "-" || $0 == "_" }).map(String.init)
            language = parts.first?.lowercased() ?? ""
            script = parts.dropFirst().first { $0.count == 4 }?.capitalized
            region = parts.dropFirst().first { $0.count == 2 || ($0.count == 3 && $0.allSatisfy(\.isNumber)) }?.uppercased()
        }

        /// The recognizer's spelling.
        var identifier: String { [language, region].compactMap { $0 }.joined(separator: "_") }

        var likelyRegion: String? {
            let base = [language, script].compactMap { $0 }.joined(separator: "-")
            return Locale.Language(identifier: base).maximalIdentifier.split(separator: "-").last.map(String.init)
                .flatMap { $0.count == 2 || $0.count == 3 ? $0.uppercased() : nil }
        }

        static func == (a: Tag, b: Tag) -> Bool { a.language == b.language && a.region == b.region }
        func hash(into hasher: inout Hasher) {
            hasher.combine(language)
            hasher.combine(region)
        }
    }
}
