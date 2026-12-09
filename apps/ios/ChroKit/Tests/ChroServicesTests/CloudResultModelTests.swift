import ChroDomain
import Foundation
import Testing
@testable import ChroServices

/// The desktop answering for one session's waiting result.
private final class WaitingDesktop: CloudService, @unchecked Sendable {
    private let lock = NSLock()
    var waiting: CloudWaitingResult?
    var resolution = CloudResolution(outcome: "merged", conflicts: [])
    var refusal: ServiceError?
    /// The choice takes effect, then its answer is lost.
    var losesAnswer = false
    private(set) var choices: [(String, CloudResultChoice)] = []

    func cloudStatus() async throws -> CloudStatus { CloudStatus(configured: true, signedIn: true, busy: false) }
    func startCloudSignIn() async throws {}
    func cancelCloudSignIn() async throws {}
    func signOutOfCloud() async throws {}

    func waitingCloudResult(sessionID: String) async throws -> CloudWaitingResult? { lock.withLock { waiting } }

    func resolveCloudResult(sessionID: String, _ result: CloudWaitingResult, choice: CloudResultChoice) async throws -> CloudResolution {
        try lock.withLock {
            choices.append((result.taskRunID, choice))
            if let refusal { throw refusal }
            waiting = nil
            if losesAnswer { throw ServiceError.outcomeUnknown("The desktop did not answer in time.") }
            return resolution
        }
    }
}

@MainActor
struct CloudResultModelTests {
    fileprivate let desktop = WaitingDesktop()

    private func model() -> CloudResultModel { CloudResultModel(service: desktop, sessionID: "s1") }

    @Test func aWaitingResultShowsAndAChoiceNamesIt() async {
        desktop.waiting = CloudWaitingResult(taskRunID: "run-1")
        let model = model()
        await model.refresh()
        #expect(model.state == .waiting(CloudWaitingResult(taskRunID: "run-1")))
        await model.choose(.keep)
        #expect(desktop.choices.map(\.0) == ["run-1"])
        #expect(desktop.choices.map(\.1) == [.keep])
        #expect(model.state == .none)
        #expect(model.busy == nil)
    }

    @Test func nothingWaitingShowsNothing() async {
        let model = model()
        await model.refresh()
        #expect(model.state == .none)
        await model.choose(.merge)
        #expect(desktop.choices.isEmpty)
    }

    @Test func aMergeWithConflictsListsThemUntilDismissed() async {
        desktop.waiting = CloudWaitingResult(taskRunID: "run-1")
        desktop.resolution = CloudResolution(outcome: "merged", conflicts: ["src/stock.ts", "README.md"])
        let model = model()
        await model.refresh()
        await model.choose(.merge)
        #expect(model.state == .conflicts(["src/stock.ts", "README.md"]))
        // The turns changed (the merge ended the wait): the list stays.
        await model.refresh()
        #expect(model.state == .conflicts(["src/stock.ts", "README.md"]))
        model.dismissConflicts()
        #expect(model.state == .none)
    }

    @Test func aRefusedChoiceKeepsTheCardWithTheDesktopsReason() async {
        desktop.waiting = CloudWaitingResult(taskRunID: "run-1")
        desktop.refusal = .unavailable("bad request: The cloud result was already dealt with")
        let model = model()
        await model.refresh()
        await model.choose(.replace)
        #expect(model.state == .waiting(CloudWaitingResult(taskRunID: "run-1")))
        #expect(model.error == "Could not apply the choice. Try again.")
    }

    @Test func aCloudReasonIsShownInTheDesktopsWords() async {
        desktop.waiting = CloudWaitingResult(taskRunID: "run-1")
        desktop.refusal = .unavailable("Cloud transfer failed: timed out")
        let model = model()
        await model.refresh()
        await model.choose(.replace)
        #expect(model.error == "Could not exchange this session’s files with Cloud. Retry the turn.")
    }

    @Test func aLostAnswerIsDecidedByReadingTheResultAgain() async {
        desktop.waiting = CloudWaitingResult(taskRunID: "run-1")
        desktop.losesAnswer = true
        let model = model()
        await model.refresh()
        await model.choose(.keep)
        #expect(model.state == .none)
        #expect(model.error == nil)
    }

    @Test func aReadClearsTheError() async {
        desktop.waiting = CloudWaitingResult(taskRunID: "run-1")
        desktop.refusal = .unavailable("boom")
        let model = model()
        await model.refresh()
        await model.choose(.keep)
        #expect(model.error != nil)
        await model.refresh()
        #expect(model.error == nil)
        #expect(model.state == .waiting(CloudWaitingResult(taskRunID: "run-1")))
    }
}
