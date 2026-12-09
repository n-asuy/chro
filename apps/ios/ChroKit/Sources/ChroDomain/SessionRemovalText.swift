import Foundation

/// What deleting a session removes beyond its conversation and logs
/// (`GET /rpc/tasks/:id/delete-plan`).
public struct SessionDeletePlan: Decodable, Equatable, Sendable {
    /// Kept by the delete.
    public var branch: String?
    /// Worktrees only this session uses; removed with it.
    public var worktrees: [String]
    /// Uncommitted files in those worktrees; nil when unreadable.
    public var uncommittedFiles: Int?

    public init(branch: String?, worktrees: [String], uncommittedFiles: Int?) {
        self.branch = branch
        self.worktrees = worktrees
        self.uncommittedFiles = uncommittedFiles
    }
}

/// The words of archiving and deleting a session (session-removal.tsx, en.ts).
public enum SessionRemovalText {
    public static let archived = "Archived"
    public static let undo = "Undo"
    public static let archiveFailed = "Could not archive"
    public static let archiveRunningTitle = "Archive a running session?"
    public static let stopAndArchive = "Stop and archive"
    public static let delete = "Delete"
    public static let cancel = "Cancel"
    public static let restore = "Restore"

    public static func archiveRunningDescription(_ title: String) -> String { "\u{201C}\(title)\u{201D} will be stopped, then archived." }
    public static func deleteTitle(_ title: String) -> String { "Delete \u{201C}\(title)\u{201D}?" }
    public static func deleted(_ title: String) -> String { "Deleted \u{201C}\(title)\u{201D}" }
    public static func deleteFailed(_ title: String) -> String { "Could not delete \u{201C}\(title)\u{201D}" }

    /// describeSessionDelete: the delete confirmation's description, from what the delete removes.
    public static func deleteDescription(_ plan: SessionDeletePlan) -> String {
        var parts = [plan.worktrees.isEmpty ? "This deletes the conversation. " : "This deletes the conversation and worktree. "]
        if !plan.worktrees.isEmpty {
            switch plan.uncommittedFiles {
            case nil: parts.append("Could not check for uncommitted changes. ")
            case let count? where count > 0: parts.append("Uncommitted changes (\(count) files) are lost too. ")
            default: break
            }
        }
        if let branch = plan.branch, !branch.isEmpty { parts.append("The branch stays. ") }
        parts.append("This cannot be undone.")
        return parts.joined()
    }
}
