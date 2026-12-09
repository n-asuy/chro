import ChroAPI
import Foundation
import Testing
@testable import ChroDomain

/// describeSessionDelete and the removal strings of en.ts.
struct SessionRemovalTextTests {
    struct Case: Sendable, CustomTestStringConvertible {
        var worktrees: [String]
        var uncommitted: Int?
        var branch: String?
        var expected: String
        var testDescription: String { "\(worktrees.count) worktrees, \(uncommitted.map(String.init) ?? "unknown") uncommitted, branch \(branch ?? "none")" }
    }

    static let conversation = "This deletes the conversation. "
    static let worktree = "This deletes the conversation and worktree. "
    static let unknown = "Could not check for uncommitted changes. "
    static let branchStays = "The branch stays. "
    static let final = "This cannot be undone."

    /// Every combination of worktrees, uncommitted files and branch.
    static let cases: [Case] = [
        // Without a worktree of its own the uncommitted count says nothing.
        Case(worktrees: [], uncommitted: 0, branch: nil, expected: conversation + final),
        Case(worktrees: [], uncommitted: 4, branch: nil, expected: conversation + final),
        Case(worktrees: [], uncommitted: nil, branch: nil, expected: conversation + final),
        Case(worktrees: [], uncommitted: 0, branch: "ch/a", expected: conversation + branchStays + final),
        Case(worktrees: [], uncommitted: 4, branch: "ch/a", expected: conversation + branchStays + final),
        Case(worktrees: [], uncommitted: nil, branch: "ch/a", expected: conversation + branchStays + final),
        Case(worktrees: ["/w"], uncommitted: 0, branch: nil, expected: worktree + final),
        Case(worktrees: ["/w"], uncommitted: 4, branch: nil, expected: worktree + "Uncommitted changes (4 files) are lost too. " + final),
        Case(worktrees: ["/w"], uncommitted: nil, branch: nil, expected: worktree + unknown + final),
        Case(worktrees: ["/w"], uncommitted: 0, branch: "ch/a", expected: worktree + branchStays + final),
        Case(worktrees: ["/w", "/v"], uncommitted: 4, branch: "ch/a", expected: worktree + "Uncommitted changes (4 files) are lost too. " + branchStays + final),
        Case(worktrees: ["/w"], uncommitted: nil, branch: "ch/a", expected: worktree + unknown + branchStays + final),
        // The desktop tests the branch for truth: an empty one is none.
        Case(worktrees: ["/w"], uncommitted: 0, branch: "", expected: worktree + final),
    ]

    @Test(arguments: cases) func describesWhatTheDeleteRemoves(_ c: Case) {
        let plan = SessionDeletePlan(branch: c.branch, worktrees: c.worktrees, uncommittedFiles: c.uncommitted)
        #expect(SessionRemovalText.deleteDescription(plan) == c.expected)
    }

    @Test func thePlanDecodesAsTheServerSendsIt() throws {
        let plan = try APIDecoder.make().decode(SessionDeletePlan.self, from: Data(#"{"branch":"ch/a","worktrees":["/w"],"uncommitted_files":2}"#.utf8))
        #expect(plan == SessionDeletePlan(branch: "ch/a", worktrees: ["/w"], uncommittedFiles: 2))
        let unread = try APIDecoder.make().decode(SessionDeletePlan.self, from: Data(#"{"branch":null,"worktrees":[],"uncommitted_files":null}"#.utf8))
        #expect(unread == SessionDeletePlan(branch: nil, worktrees: [], uncommittedFiles: nil))
    }

    @Test func titlesNameTheSession() {
        #expect(SessionRemovalText.deleteTitle("Fix login") == "Delete \u{201C}Fix login\u{201D}?")
        #expect(SessionRemovalText.deleted("Fix login") == "Deleted \u{201C}Fix login\u{201D}")
        #expect(SessionRemovalText.deleteFailed("Fix login") == "Could not delete \u{201C}Fix login\u{201D}")
        #expect(SessionRemovalText.archiveRunningDescription("Fix login") == "\u{201C}Fix login\u{201D} will be stopped, then archived.")
    }
}
