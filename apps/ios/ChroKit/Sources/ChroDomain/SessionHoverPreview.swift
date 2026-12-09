import ChroAPI
import Foundation

/// One turn of a session's history, as the preview lists it.
public struct ExchangeTurn: Identifiable, Equatable, Sendable, Hashable {
    /// The turn's task session.
    public var id: String
    /// The prompt as one line.
    public var prompt: String
    public var createdAt: Date

    public init(id: String, prompt: String, createdAt: Date) {
        self.id = id
        self.prompt = prompt
        self.createdAt = createdAt
    }
}

/// A turn's prompt and reply.
public struct SessionExchange: Equatable, Sendable {
    public var user: String?
    public var assistant: String?

    public init(user: String?, assistant: String?) {
        self.user = user
        self.assistant = assistant
    }
}

/// What the preview of a session shows (session-preview.tsx).
public enum SessionHoverPreview {
    /// Enough of an enormous reply; the preview scrolls for what its height cuts.
    static let replyLimit = 4_000

    public static func reply(_ text: String) -> String {
        guard text.count > replyLimit else { return text }
        var cut = String(text.prefix(replyLimit))
        while cut.last?.isWhitespace == true { cut.removeLast() }
        return cut + "…"
    }

    /// The turns, newest first, once there are two to choose between.
    public static func history(_ turns: [ExchangeTurn]) -> [ExchangeTurn]? { turns.count > 1 ? turns : nil }

    public static func provenance(forkedFrom: String?, delegatedFrom: String?) -> String? {
        forkedFrom.map { "Continued from \($0)" } ?? delegatedFrom.map { "Delegated from \($0)" }
    }

    /// The first question of a pending AskUserQuestion; a permission prompt is not one.
    public static func pendingQuestion(toolName: String?, input: JSONValue?) -> String? {
        guard toolName == QuestionPrompt.toolName else { return nil }
        return (input?["questions"]?.arrayValue ?? []).lazy
            .compactMap { $0["question"]?.stringValue?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .first { !$0.isEmpty }
    }

    public enum Detail: Equatable, Sendable {
        case empty
        case shown(SessionExchange, pendingQuestion: String?)

        /// The blocked question belongs to the running, newest turn only.
        public init(exchange: SessionExchange, pendingQuestion: String?, isNewest: Bool) {
            let question = isNewest ? pendingQuestion : nil
            let isEmpty = (exchange.user ?? "").isEmpty && (exchange.assistant ?? "").isEmpty && question == nil
            self = isEmpty ? .empty : .shown(exchange, pendingQuestion: question)
        }
    }
}
