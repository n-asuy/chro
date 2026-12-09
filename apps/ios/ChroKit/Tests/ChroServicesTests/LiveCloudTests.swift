import ChroDomain
import Foundation
import Testing
@testable import ChroLinkTesting
@testable import ChroServices

/// Cloud sign-in and the flag registry over the link. The cloud itself is
/// never contacted: the fake desktop answers the routes.
@Suite(.timeLimit(.minutes(1)))
struct LiveCloudTests {
    let desktop = FakeDesktop()

    /// A phone whose link is up.
    private func connected() async throws -> LiveWorkspace { try await desktop.panelPhone().phone.workspace }

    @Test func statusDecodesEveryField() async throws {
        desktop.reply("GET /rpc/cloud/status", ["configured": true, "signed_in": true, "busy": false, "email": "developer@example.test",
                                                "sign_in_url": NSNull(), "error": NSNull()])
        let workspace = try await connected()
        #expect(try await workspace.cloudStatus() == CloudStatus(configured: true, signedIn: true, busy: false, email: "developer@example.test", error: nil))
        #expect(desktop.violations.isEmpty)
    }

    @Test(arguments: [("not_configured", CloudSignInError.notConfigured), ("unreachable", .unreachable), ("cancelled", .cancelled),
                      ("timed_out", .timedOut), ("not_allowed", .notAllowed), ("failed", .failed)])
    func statusDecodesTheErrorCodes(wire: String, code: CloudSignInError) async throws {
        desktop.reply("GET /rpc/cloud/status", ["configured": true, "signed_in": false, "busy": false, "email": NSNull(), "sign_in_url": NSNull(), "error": wire])
        let workspace = try await connected()
        #expect(try await workspace.cloudStatus().error == code)
    }

    /// A code this build does not know still reads as a failed sign-in.
    @Test func anUnknownErrorCodeIsAFailedSignIn() async throws {
        desktop.reply("GET /rpc/cloud/status", ["configured": true, "signed_in": false, "busy": false, "email": NSNull(), "sign_in_url": NSNull(), "error": "new_code"])
        let workspace = try await connected()
        #expect(try await workspace.cloudStatus().error == .failed)
    }

    /// Absent fields are the desktop's undefined ones.
    @Test func absentOptionalFieldsAreNil() async throws {
        desktop.reply("GET /rpc/cloud/status", ["configured": false, "signed_in": false, "busy": false])
        let workspace = try await connected()
        #expect(try await workspace.cloudStatus() == CloudStatus(configured: false, signedIn: false, busy: false, email: nil, error: nil))
    }

    @Test func signInCancelAndSignOutPostToTheHost() async throws {
        desktop.reply("POST /rpc/cloud/login", ["started": true])
        desktop.reply("POST /rpc/cloud/cancel", [String: Any]())
        desktop.reply("POST /rpc/cloud/logout", ["signed_in": false])
        let workspace = try await connected()
        try await workspace.startCloudSignIn()
        try await workspace.cancelCloudSignIn()
        try await workspace.signOutOfCloud()
        for action in ["login", "cancel", "logout"] { #expect(desktop.requests("POST", "/rpc/cloud/\(action)").count == 1) }
        #expect(desktop.violations.isEmpty)
    }

    @Test func aRefusedSignInThrows() async throws {
        desktop.reply("POST /rpc/cloud/login", ["error": "Cloud is not configured"], status: 400)
        let workspace = try await connected()
        await #expect(throws: ServiceError.self) { try await workspace.startCloudSignIn() }
    }

    @Test func aWaitingResultIsReadAndItsChoiceNamesTheTurn() async throws {
        desktop.reply("GET /rpc/cloud/sessions/s1/waiting-result", ["task_run_id": "run-1", "task_id": "s1", "snapshot": "[]", "result": "[]",
                                                                   "outcome": "diverged", "conflicts": NSNull()])
        desktop.reply("POST /rpc/cloud/sessions/s1/waiting-result/resolution", ["outcome": "merged", "conflicts": ["a.txt"]])
        let workspace = try await connected()
        let waiting = try #require(try await workspace.waitingCloudResult(sessionID: "s1"))
        #expect(waiting == CloudWaitingResult(taskRunID: "run-1"))
        #expect(try await workspace.resolveCloudResult(sessionID: "s1", waiting, choice: .merge) == CloudResolution(outcome: "merged", conflicts: ["a.txt"]))
        let body = try #require(desktop.requests("POST", "/rpc/cloud/sessions/s1/waiting-result/resolution").first?.bodyObject as? [String: String])
        #expect(body == ["task_run_id": "run-1", "choice": "merge"])
        #expect(desktop.violations.isEmpty)
    }

    @Test func noWaitingResultIsNil() async throws {
        desktop.reply("GET /rpc/cloud/sessions/s1/waiting-result", NSNull())
        let workspace = try await connected()
        #expect(try await workspace.waitingCloudResult(sessionID: "s1") == nil)
    }

    /// An older desktop does not let phones see the choice: nothing is shown.
    @Test func anOlderDesktopShowsNoResult() async throws {
        desktop.reply("GET /rpc/cloud/sessions/s1/waiting-result", ["error": "forbidden"], status: 403)
        let workspace = try await connected()
        #expect(try await workspace.waitingCloudResult(sessionID: "s1") == nil)
    }

    @Test func theFlagRegistryIsKeyedByFlag() async throws {
        desktop.reply("GET /rpc/flags/registry", ["flags": [["key": "edge_toolbar", "enabled": true], ["key": "session_references_popover", "enabled": false]]])
        let workspace = try await connected()
        #expect(try await workspace.flagRegistry() == ["edge_toolbar": true, "session_references_popover": false])
    }

    // MARK: Starting a session

    private func startBody(_ location: ExecutionLocation) async throws -> [String: Any] {
        let workspace = try await connected()
        let request = NewSessionRequest(projectID: FakeDesktop.panelProject, prompt: "Add a stock check", runtime: RuntimeChoice(agent: .claudeCode),
                                        baseBranch: "main", useWorktree: true, executionLocation: location)
        let started = try await workspace.startSession(request)
        return try #require(desktop.requests("POST", "/rpc/tasks/\(started.id)/messages").first?.bodyObject as? [String: Any])
    }

    @Test func aSessionOnThisComputerSaysSo() async throws {
        let body = try await startBody(.computer)
        #expect(body["execution_location"] as? String == "computer")
        #expect(body["use_worktree"] as? Bool == true)
    }

    @Test func aCloudSessionNamesCloud() async throws {
        let body = try await startBody(.cloud)
        #expect(body["execution_location"] as? String == "cloud")
        #expect(body["target_branch"] as? String == "main")
    }

    /// A session keeps where it started: later turns never name a location.
    @Test func aFollowUpNamesNoLocation() async throws {
        let (phone, _) = try await desktop.panelPhone()
        desktop.reply("GET /rpc/tasks/\(FakeDesktop.panelSession)/runs", ["runs": [Any]()])
        try await phone.workspace.send(sessionID: FakeDesktop.panelSession, prompt: "And a test", runtime: RuntimeChoice(agent: .claudeCode), imageIDs: [])
        let body = try #require(desktop.requests("POST", "/rpc/tasks/\(FakeDesktop.panelSession)/messages").first?.bodyObject as? [String: Any])
        #expect(body["execution_location"] == nil)
    }
}
