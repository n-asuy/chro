import Foundation

/// Sessions an agent names in prose by the eight-character base62 slug the
/// `chro` CLI prints (`20CFfEXi`): remark-session-mention.ts. Whether a word
/// names a session is known only against the host's sessions, so the document
/// offers candidates and is rewritten once they are known.
public enum SessionMention {
    /// A slug standing on its own: not part of a longer word, a path segment, a
    /// hyphenated name or a file name. A sentence-ending period is allowed.
    static let pattern = try! NSRegularExpression(pattern: #"(?<![A-Za-z0-9_./\\-])[0-9A-Za-z]{8}(?![A-Za-z0-9_/\\-]|\.[A-Za-z0-9_])"#)

    public static func isSlugShaped(_ text: String) -> Bool {
        text.utf8.count == 8 && text.utf8.allSatisfy { (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0) }
    }

    /// Long enough to tell sessions apart, short enough to sit inside a sentence.
    static let labelLimit = 24

    /// How a session reads wherever it is referenced (session-label.ts): the
    /// opening of its title, or `fallback` when it has none.
    public static func label(title: String?, fallback: String) -> String {
        let trimmed = (title ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return fallback }
        guard trimmed.unicodeScalars.count > labelLimit else { return trimmed }
        var opening = String(String.UnicodeScalarView(trimmed.unicodeScalars.prefix(labelLimit)))
        while opening.last?.isWhitespace == true { opening.removeLast() }
        return opening + "…"
    }
}

extension MarkdownDocument {
    /// Every word and code span that may name a session, once each. Text that
    /// already links somewhere and code blocks name none.
    public var sessionSlugCandidates: [String] {
        var seen: Set<String> = []
        return proseTexts.flatMap(\.runs).flatMap(Self.slugCandidates).filter { seen.insert($0).inserted }
    }

    private static func slugCandidates(_ run: Run) -> [String] {
        guard run.link == nil else { return [] }
        switch run.content {
        case .text(let text):
            let ns = text as NSString
            return SessionMention.pattern.matches(in: text, range: NSRange(location: 0, length: ns.length)).map { ns.substring(with: $0.range) }
        case .code(let text):
            return SessionMention.isSlugShaped(text) ? [text] : []
        default:
            return []
        }
    }

    /// The document with every slug `label` knows shown as its session; an
    /// unknown one stays the text it was.
    public func namingSessions(_ label: (String) -> String?) -> MarkdownDocument {
        mappingProse { text in
            var text = text
            text.runs = text.runs.flatMap { run -> [Run] in
                guard Self.slugCandidates(run).contains(where: { label($0) != nil }) else { return [run] }
                switch run.content {
                case .code(let slug):
                    return [Run(.session(slug: slug, label: label(slug) ?? slug), style: run.style)]
                case .text(let source):
                    let parts = Self.split(source, by: SessionMention.pattern, text: Run.Content.text) { match, ns in
                        let slug = ns.substring(with: match.range)
                        return label(slug).map { .session(slug: slug, label: $0) } ?? .text(slug)
                    }
                    return parts.reduce(into: [Run]()) { runs, part in
                        // A word that names no session rejoins the text around it.
                        if case .text(let more) = part, case .text(let before)? = runs.last?.content {
                            runs[runs.count - 1].content = .text(before + more)
                        } else {
                            runs.append(Run(part, style: run.style))
                        }
                    }
                default:
                    return [run]
                }
            }
            return text
        }
    }
}
