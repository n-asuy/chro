import Foundation

/// A system or error entry: one of several lines collapses to its first
/// (conversation-view.tsx CollapsibleEntry).
public struct CollapsibleNotice: Equatable, Sendable {
    public var text: String
    public var firstLine: String
    public var isCollapsible: Bool

    public init(text: String, firstLine: String, isCollapsible: Bool) {
        self.text = text
        self.firstLine = firstLine
        self.isCollapsible = isCollapsible
    }

    public init(_ text: String) {
        self.init(text: text, firstLine: text.components(separatedBy: "\n")[0], isCollapsible: text.contains("\n"))
    }

    public func shown(isOpen: Bool) -> String { isOpen || !isCollapsible ? text : firstLine }
}

extension ConversationErrorKind {
    /// The follow-up the entry's Retry sends (single-agent-session.tsx
    /// `retryTurnWith`); nil where the turn cannot simply be taken up again.
    public var retryPrompt: String? {
        switch self {
        case .malformedToolCall:
            return "Your previous tool call was malformed and did not run, so the turn stopped. Re-issue that tool call as a proper tool call and continue from where you left off."
        case .apiError:
            return "The previous turn stopped on a server-side API error before doing any work. Continue from where you left off."
        case .setupRequired, .other:
            return nil
        }
    }
}
