import Foundation

/// The facts the leading marker needs (task-read-state.ts).
public struct MarkerFields: Equatable, Sendable {
    public var isRunning: Bool
    /// The session's latest-turn outcome.
    public var status: String
    public var worktreeDeleted: Bool
    /// Read watermark: advances when a run completes.
    public var updatedAt: Date

    public init(isRunning: Bool, status: String, worktreeDeleted: Bool, updatedAt: Date) {
        self.isRunning = isRunning
        self.status = status
        self.worktreeDeleted = worktreeDeleted
        self.updatedAt = updatedAt
    }
}

/// Leading glyph of a session row; `nil` draws the hollow circle.
public enum StatusMarker: Equatable, Sendable {
    case cleaned, completedUnread, failedUnread

    /// - Parameter quiet: an automation's session whose last run is not delivered
    ///   to the inbox (nothing to report, skipped) reads as viewed.
    public static func derive(_ fields: MarkerFields, lastViewedAt: Date?, quiet: Bool = false) -> StatusMarker? {
        if fields.isRunning { return nil }
        if fields.worktreeDeleted { return .cleaned }
        guard fields.status == "completed" || fields.status == "failed" else { return nil }
        if quiet { return nil }
        if let lastViewedAt, lastViewedAt >= fields.updatedAt { return nil }
        return fields.status == "failed" ? .failedUnread : .completedUnread
    }

    /// The desktop's labels (en.ts sessionStatus*).
    public var label: String {
        switch self {
        case .cleaned: return "Workspace cleaned up (restored on your next message)"
        case .completedUnread: return "Completed (unread)"
        case .failedUnread: return "Failed (unread)"
        }
    }
}

/// What leads a session row (session-leading-marker.tsx): a session an
/// automation runs in shows a clock, else with session icons on its icon; either
/// carries the unread result or failure on its corner. With icons off it is the
/// status mark, and a reclaimed worktree is always its struck-through bullet.
public enum LeadingMarker: Equatable, Sendable {
    public enum Badge: Equatable, Sendable { case completed, failed }

    case clock(badge: Badge?)
    /// A `SessionIcon` name.
    case icon(String, badge: Badge?)
    case status(StatusMarker?)

    public static func resolve(_ marker: StatusMarker?, icon: String?, scheduled: Bool, showsIcons: Bool) -> LeadingMarker {
        if marker == .cleaned { return .status(.cleaned) }
        let badge: Badge? = switch marker {
        case .completedUnread?: .completed
        case .failedUnread?: .failed
        default: nil
        }
        if scheduled { return .clock(badge: badge) }
        if showsIcons { return .icon(SessionIcon.resolve(icon), badge: badge) }
        return .status(marker)
    }
}

/// Session icons: names the server's titling call picks from and a person
/// chooses among. Drawings come from the phone's committed path catalog
/// (scripts/assets/session-icons.json).
public enum SessionIcon {
    public static let names = [
        "agent", "search", "pencil", "shield", "flask", "book", "box", "chat", "eye", "bolt", "terminal", "globe", "code", "server",
        "database", "cloud", "phone", "monitor", "browser", "branch", "bug", "rocket", "chart", "coin", "cart", "mail", "calendar",
        "music", "camera", "image", "map", "home", "building", "people", "user", "heart", "star", "flag", "leaf", "sun", "moon", "key",
        "lock", "gift", "coffee", "gamepad", "puzzle", "wrench",
    ]

    /// Drawn for a session that has no icon yet: one titled before icons existed,
    /// or whose titling call failed or named no icon.
    public static let fallback = "chat"

    private static let known = Set(names)

    /// The session's icon when it is one of the set, else the neutral default.
    public static func resolve(_ icon: String?) -> String {
        guard let icon, known.contains(icon) else { return fallback }
        return icon
    }
}

public struct SublineInput: Equatable, Sendable {
    public var note: String?
    public var summary: String?
    public var forkedFromTitle: String?
    public var delegatedFromTitle: String?

    public init(note: String?, summary: String?, forkedFromTitle: String?, delegatedFromTitle: String?) {
        self.note = note
        self.summary = summary
        self.forkedFromTitle = forkedFromTitle
        self.delegatedFromTitle = delegatedFromTitle
    }
}

/// The one fact a session row shows under its title (session-subline.ts).
public enum Subline: Equatable, Sendable {
    case note(String), summary(String), forked(String), delegated(String), project(String)

    public static func derive(_ input: SublineInput, isRunning: Bool, showProject: Bool, projectName: String?, nestedUnderDelegator: Bool) -> Subline? {
        if isRunning, let note = input.note, !note.isEmpty { return .note(note) }
        if let summary = input.summary, !summary.isEmpty { return .summary(summary) }
        if let note = input.note, !note.isEmpty { return .note(note) }
        if let forked = input.forkedFromTitle, !forked.isEmpty { return .forked(forked) }
        if let delegated = input.delegatedFromTitle, !delegated.isEmpty, !nestedUnderDelegator { return .delegated(delegated) }
        if showProject, let projectName, !projectName.isEmpty { return .project(projectName) }
        return nil
    }

    /// Text as the desktop renders it (en.ts continuedFrom / delegatedFrom).
    public var text: String {
        switch self {
        case .note(let text), .summary(let text), .project(let text): return text
        case .forked(let title): return "Continued from \(title)"
        case .delegated(let title): return "Delegated from \(title)"
        }
    }
}
