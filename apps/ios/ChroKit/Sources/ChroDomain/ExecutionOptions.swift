import Foundation

/// Where a new session runs.
public enum ExecutionLocation: String, CaseIterable, Sendable, Hashable {
    case computer, cloud

    public var label: String {
        switch self {
        case .computer: CloudText.locationComputer
        case .cloud: CloudText.locationCloud
        }
    }

    /// The muted text after the label in the picker.
    public var detail: String? { self == .cloud ? CloudText.defaultEnvironment : nil }

    /// What the picker's search looks in.
    public var searchText: String { [label, detail].compactMap(\.self).joined(separator: " ") }

    /// The muted text after the label for a session of `agent`: Cloud names the
    /// agent when it runs only on this computer (execution-options-controls.tsx).
    public func detail(for agent: AgentKind) -> String? {
        isOffered(to: agent) ? detail : "\(agent.displayName): \(CloudText.computerOnly)"
    }

    /// Whether a session of `agent` can run here.
    public func isOffered(to agent: AgentKind) -> Bool { self == .computer || agent.runsInCloud }

    /// The models a session here can pick: Cloud keeps the runtimes its image carries.
    public func offered(_ models: [ModelOption]) -> [ModelOption] {
        models.filter { isOffered(to: $0.agent) }
    }

    /// The location a session starts with: Cloud counts only while it is available.
    public func effective(cloudEnabled: Bool) -> ExecutionLocation { cloudEnabled ? self : .computer }
}

/// What a new session works in: a worktree of its own, or the project's checkout.
public enum CheckoutMode: CaseIterable, Sendable, Hashable {
    case worktree, currentCheckout

    public init(useWorktree: Bool) { self = useWorktree ? .worktree : .currentCheckout }

    public var usesWorktree: Bool { self == .worktree }

    public var label: String {
        switch self {
        case .worktree: "Worktree"
        case .currentCheckout: "Current checkout"
        }
    }
}

/// The search field of the execution pickers (execution-options-controls.tsx).
public enum PickerSearch {
    /// The rows whose text contains `search`, ignoring case and surrounding space.
    public static func rows<Row>(_ rows: [Row], matching search: String, by text: (Row) -> String) -> [Row] {
        let needle = search.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return needle.isEmpty ? rows : rows.filter { text($0).lowercased().contains(needle) }
    }
}

/// The branch a new session's worktree starts from (use-session-execution-options.ts).
public enum BaseBranch {
    /// A chosen branch that still exists stays; otherwise the checked-out one.
    public static func resolve(previous: String?, branches: [String], current: String?) -> String? {
        if let previous, branches.contains(previous) { return previous }
        return current ?? previous
    }
}
