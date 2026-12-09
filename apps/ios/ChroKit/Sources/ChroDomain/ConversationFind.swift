import Foundation

/// "Find in conversation": case-insensitive matches in the text the reader
/// sees (prompt text, assistant messages, error cards), counted text node by
/// text node in display order, as the desktop's highlighter walks the DOM.
public enum ConversationFind {
    public struct Match: Equatable, Sendable, Hashable {
        public var entryID: String
        /// The match's position among its entry's matches.
        public var localIndex: Int

        public init(entryID: String, localIndex: Int) {
            self.entryID = entryID
            self.localIndex = localIndex
        }
    }

    /// Non-overlapping, case-insensitive occurrences of `query` in `text`.
    public static func ranges(of query: String, in text: String) -> [Range<String.Index>] {
        let needle = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !needle.isEmpty else { return [] }
        var found: [Range<String.Index>] = []
        var start = text.startIndex
        while start < text.endIndex, let range = text.range(of: needle, options: [.caseInsensitive], range: start..<text.endIndex) {
            found.append(range)
            start = range.upperBound
        }
        return found
    }

    /// The text nodes of an entry, in the order they render. `sessionLabel` names
    /// the sessions the reader sees in place of their slugs.
    public static func textNodes(of kind: ConversationEntryKind, sessionLabel: (String) -> String? = { _ in nil }) -> [String] {
        switch kind {
        case .userMessage(let content): return [PromptContent.parse(content).text]
        case .assistantMessage(let markdown), .errorMessage(let markdown, _):
            return MarkdownDocument.parsed(markdown).namingSessions(sessionLabel).textNodes
        default: return []
        }
    }

    /// Every match, in display order.
    public static func matches(query: String, in entries: [ConversationEntry], sessionLabel: (String) -> String? = { _ in nil }) -> [Match] {
        guard !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return [] }
        return entries.flatMap { entry -> [Match] in
            let count = count(of: query, in: textNodes(of: entry.kind, sessionLabel: sessionLabel))
            return (0..<count).map { Match(entryID: entry.id, localIndex: $0) }
        }
    }

    public static func count(of query: String, in nodes: [String]) -> Int { nodes.reduce(0) { $0 + ranges(of: query, in: $1).count } }

    /// `{current}/{total}`, with nothing found reading `0/0`.
    public static func counter(current: Int, total: Int) -> String { total == 0 ? "0/0" : "\(current + 1)/\(total)" }

    /// The next match index, wrapping both ways.
    public static func step(_ current: Int, by delta: Int, total: Int) -> Int {
        guard total > 0 else { return 0 }
        return ((current + delta) % total + total) % total
    }
}

extension MarkdownDocument {
    /// Text and code leaves in render order.
    public var textNodes: [String] { texts.flatMap(\.nodes) }

    /// The ordinal of each text's first match, by the text's index.
    public func firstMatchOrdinals(of query: String) -> [Int] {
        var ordinals: [Int] = []
        var count = 0
        for text in texts {
            ordinals.append(count)
            count += ConversationFind.count(of: query, in: text.nodes)
        }
        return ordinals
    }
}
