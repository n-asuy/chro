import Foundation

/// The Rebase onto / Merge into buttons of Source Control
/// (source-control-panel.tsx). The buttons stay visible in a worktree scope;
/// each says why it is inert instead of hiding.
public struct IntegrationState: Equatable, Sendable {
    /// The run's target branch; nil until the server reports it.
    public var targetBranch: String?
    /// Against the target branch (not the upstream that drives Push/Pull).
    public var commitsAhead: Int
    public var commitsBehind: Int
    /// Whether merging would change the target at all. Commits ahead can cancel
    /// out or already be contained in the target; the server refuses such a
    /// merge. nil while unknown, which does not block Merge.
    public var hasChangesToMerge: Bool?
    public var conflictedFileCount: Int
    public var isRebaseInProgress: Bool
    public var isRebasing: Bool
    public var isMerging: Bool
    public var didMerge: Bool

    public init(targetBranch: String?, commitsAhead: Int, commitsBehind: Int, hasChangesToMerge: Bool? = nil, conflictedFileCount: Int,
                isRebaseInProgress: Bool, isRebasing: Bool = false, isMerging: Bool = false, didMerge: Bool = false) {
        self.targetBranch = targetBranch
        self.commitsAhead = commitsAhead
        self.commitsBehind = commitsBehind
        self.hasChangesToMerge = hasChangesToMerge
        self.conflictedFileCount = conflictedFileCount
        self.isRebaseInProgress = isRebaseInProgress
        self.isRebasing = isRebasing
        self.isMerging = isMerging
        self.didMerge = didMerge
    }

    /// A half-finished history rewrite makes integration unsafe.
    public var isBlocked: Bool { conflictedFileCount > 0 || isRebaseInProgress }
    private var base: String { targetBranch ?? "base" }
    private var landsNothing: Bool { commitsAhead > 0 && hasChangesToMerge == false }
    private var hasWorkToLand: Bool { commitsAhead > 0 && !landsNothing }

    public var canRebase: Bool { targetBranch != nil && !isBlocked && !isRebasing && commitsBehind > 0 }
    public var canMerge: Bool { targetBranch != nil && !isBlocked && !isMerging && hasWorkToLand }

    public var rebaseLabel: String { isRebasing ? "Rebasing…" : "Rebase onto \(base)" }
    public var mergeLabel: String { isMerging ? "Merging…" : didMerge ? "Merged" : "Merge into \(base)" }
    public var rebaseBadge: String? { commitsBehind > 0 ? "\(commitsBehind) behind" : nil }
    public var mergeBadge: String? { hasWorkToLand ? "\(commitsAhead) ahead" : nil }

    public var rebaseHint: String {
        if isBlocked { return "Resolve the in-progress rebase first" }
        guard targetBranch != nil else { return "Waiting for the run's target branch" }
        return commitsBehind == 0 ? "Already up to date with \(base)" : "Replay this branch on top of \(base)"
    }

    public var mergeHint: String {
        if isBlocked { return "Resolve the in-progress rebase first" }
        guard targetBranch != nil else { return "Waiting for the run's target branch" }
        if commitsAhead == 0 { return "No commits to merge yet" }
        if landsNothing { return "These commits add no changes to \(base)" }
        return commitsBehind > 0 ? "Replay this branch on top of \(base), then merge it" : "Merge this branch into \(base)"
    }

    public var blockedNotice: String? {
        if conflictedFileCount > 0 {
            return "Resolve \(conflictedFileCount) conflicted \(conflictedFileCount == 1 ? "file" : "files") to continue"
        }
        return isRebaseInProgress ? "Finish the in-progress rebase to continue" : nil
    }
}
