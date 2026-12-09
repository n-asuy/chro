import ChroDomain
import Foundation
import Testing
@testable import ChroLinkTesting
@testable import ChroServices

/// Archive and delete with their confirmations (session-removal.tsx), on a
/// scripted desktop.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct SessionRemovalTests {
    let desktop = ScriptedSessions()
    let removal: SessionRemoval
    let log = NoticeLog()

    init() {
        removal = SessionRemoval(sessions: desktop, rereadDelays: [.zero, .milliseconds(1), .milliseconds(1)])
        removal.onNotice = { [log] in log.notices.append($0) }
        removal.onDeleting = { [log] in log.closed.append($0) }
    }

    static func session(_ id: String = "s-1", title: String? = "Fix login", status: String = "completed", running: Bool = false) -> SessionSummary {
        SessionSummary(id: id, shortID: id, projectID: "p", title: title, status: status, isRunning: running, agent: .claudeCode, updatedAt: Date(timeIntervalSince1970: 0))
    }

    nonisolated static let plan = SessionDeletePlan(branch: "ch/a", worktrees: ["/w"], uncommittedFiles: 1)
    nonisolated static let lost = ServiceError.outcomeUnknown("Disconnected from the desktop.")

    // MARK: Delete confirmation

    @Test func deleteAsksWithThePlanReadFromTheDesktop() async throws {
        desktop.plan = .success(Self.plan)
        removal.askToDelete(Self.session())
        #expect(removal.deleteRequest == .init(session: Self.session(), plan: .loading))
        #expect(removal.deleteRequest?.canDelete == false)
        try await eventually("plan") { await removal.deleteRequest?.plan == .ready(Self.plan) }
        #expect(removal.deleteRequest?.canDelete == true)
        #expect(desktop.calls == ["plan s-1"])
        #expect(removal.deleting.isEmpty)
    }

    /// The desktop's dialog shows why and offers no Delete.
    @Test func aPlanThatCannotBeReadShowsWhyAndCannotBeConfirmed() async throws {
        desktop.plan = .failure(.unavailable("this endpoint is not available to paired devices"))
        removal.askToDelete(Self.session())
        try await eventually("unreadable") { await removal.deleteRequest?.plan == .unreadable("this endpoint is not available to paired devices") }
        #expect(removal.deleteRequest?.canDelete == false)
        #expect(removal.deleteRequest?.description == "this endpoint is not available to paired devices")
        #expect(log.notices.isEmpty)
    }

    @Test func cancellingDeletesNothing() async throws {
        desktop.plan = .success(Self.plan)
        removal.askToDelete(Self.session())
        removal.dismissDelete()
        try await Task.sleep(for: .milliseconds(20))
        #expect(removal.deleteRequest == nil, "a plan that arrives late does not bring the dialog back")
        #expect(desktop.calls == ["plan s-1"])
        #expect(removal.deleting.isEmpty)
    }

    @Test func aLatePlanOfAnotherSessionIsDropped() async throws {
        desktop.plan = .success(Self.plan)
        desktop.planGate = Gate()
        removal.askToDelete(Self.session("s-1"))
        try await eventually("asked") { desktop.calls == ["plan s-1"] }
        let first = desktop.planGate
        desktop.planGate = nil
        desktop.plan = .failure(.unavailable("gone"))
        removal.askToDelete(Self.session("s-2"))
        try await eventually("second") { await removal.deleteRequest?.plan == .unreadable("gone") }
        desktop.plan = .success(Self.plan)
        first?.open()
        try await Task.sleep(for: .milliseconds(20))
        #expect(removal.deleteRequest == .init(session: Self.session("s-2"), plan: .unreadable("gone")))
    }

    // MARK: Delete

    @Test func theSessionLeavesAtOnceAndAToastReportsWhenTheDeleteIsDone() async throws {
        desktop.gate = Gate()
        removal.confirmDelete(Self.session())
        #expect(removal.isDeleting("s-1"), "hidden before the desktop answers")
        #expect(removal.deleteRequest == nil)
        #expect(log.closed == ["s-1"], "its open screen closes")
        try await eventually("sent") { desktop.calls == ["delete s-1"] }
        #expect(log.notices.isEmpty)
        desktop.gate?.open()
        try await eventually("reported") { await log.notices == [.deleted(title: "Fix login")] }
        #expect(removal.isDeleting("s-1"), "hidden until the stream drops it")
    }

    @Test func aFailedDeleteReturnsTheSessionAndSaysWhy() async throws {
        desktop.delete = .failure(.unavailable("run did not stop"))
        removal.confirmDelete(Self.session())
        #expect(removal.isDeleting("s-1"))
        try await eventually("reported") { await log.notices == [.deleteFailed(title: "Fix login", reason: "run did not stop")] }
        #expect(!removal.isDeleting("s-1"))
        #expect(desktop.calls == ["delete s-1"], "an answer is final: nothing is read again")
    }

    @Test func anUntitledSessionIsNamedAsTheListNamesIt() async throws {
        removal.confirmDelete(Self.session(title: nil))
        try await eventually("reported") { await log.notices == [.deleted(title: "Unconfirmed Session")] }
    }

    @Test func confirmingTwiceSendsOneDelete() async throws {
        desktop.gate = Gate()
        removal.confirmDelete(Self.session())
        removal.confirmDelete(Self.session())
        desktop.gate?.open()
        try await eventually("reported") { await log.notices.count == 1 }
        #expect(desktop.calls == ["delete s-1"])
    }

    // MARK: A lost answer

    @Test func aLostAnswerToADeleteThatTookEffectIsReportedAsDone() async throws {
        desktop.delete = .failure(Self.lost)
        desktop.statuses = [.success(nil)]
        removal.confirmDelete(Self.session())
        try await eventually("reported") { await log.notices == [.deleted(title: "Fix login")] }
        #expect(removal.isDeleting("s-1"))
        #expect(desktop.calls == ["delete s-1", "status s-1"])
    }

    /// The desktop keeps deleting after the link drops, so a session still there
    /// is read again before it counts as a failure.
    @Test func aDeleteStillRunningOnTheDesktopIsWaitedFor() async throws {
        desktop.delete = .failure(Self.lost)
        desktop.statuses = [.success("completed"), .failure(Self.lost), .success(nil)]
        removal.confirmDelete(Self.session())
        try await eventually("reported") { await log.notices == [.deleted(title: "Fix login")] }
        #expect(desktop.calls == ["delete s-1", "status s-1", "status s-1", "status s-1"])
    }

    @Test func aLostAnswerToADeleteThatDidNotHappenReturnsTheSession() async throws {
        desktop.delete = .failure(Self.lost)
        desktop.statuses = [.success("completed")]
        removal.confirmDelete(Self.session())
        try await eventually("read again") { desktop.calls.contains("status s-1") }
        try await eventually("reported") { await log.notices == [.deleteFailed(title: "Fix login", reason: "Disconnected from the desktop.")] }
        #expect(!removal.isDeleting("s-1"))
    }

    /// The outcome belongs to the desktop it was sent to.
    @Test func switchingDesktopsDropsDeletesUnderWay() async throws {
        desktop.gate = Gate()
        desktop.delete = .failure(Self.lost)
        removal.confirmDelete(Self.session())
        try await eventually("sent") { desktop.calls == ["delete s-1"] }
        removal.reset()
        #expect(removal.deleting.isEmpty)
        desktop.gate?.open()
        try await Task.sleep(for: .milliseconds(20))
        #expect(log.notices.isEmpty)
        #expect(desktop.calls == ["delete s-1"], "another desktop is not asked about it")
    }

    // MARK: Archive counts

    @Test func anArchivedSessionUnderDeleteLeavesItsProjectsCountUntilTheHostCountsItOut() async throws {
        desktop.gate = Gate()
        removal.confirmDelete(Self.session("a-1", status: "cancelled"))
        #expect(removal.visibleArchived(counted: 1, in: "p") == 0, "the Archive button goes with the last row")
        #expect(removal.visibleArchived(counted: 1, in: "other") == 1)
        // The host drops the row before it answers: it is not subtracted twice.
        removal.receive(counts: ["p": SessionCounts(live: 0, archived: 2)], replacing: ["p": SessionCounts(live: 0, archived: 3)])
        #expect(removal.visibleArchived(counted: 2, in: "p") == 2)
        desktop.gate?.open()
        try await eventually("reported") { await log.notices.count == 1 }
        #expect(removal.visibleArchived(counted: 2, in: "p") == 2)
    }

    @Test func aFailedDeleteOfAnArchivedSessionCountsAgain() async throws {
        desktop.delete = .failure(.unavailable("no"))
        removal.confirmDelete(Self.session("a-1", status: "cancelled"))
        #expect(removal.visibleArchived(counted: 1, in: "p") == 0)
        try await eventually("reported") { await log.notices.count == 1 }
        #expect(removal.visibleArchived(counted: 1, in: "p") == 1)
    }

    // MARK: Archive

    @Test func anIdleSessionArchivesAtOnceAndUndoRestoresItsStatus() async throws {
        let session = Self.session(status: "failed")
        removal.archive(session)
        #expect(removal.stopRequest == nil)
        try await eventually("reported") { await log.notices == [.archived(session)] }
        #expect(desktop.calls == ["archive s-1"])
        removal.undoArchive(session)
        try await eventually("undone") { desktop.calls == ["archive s-1", "restore s-1 failed"] }
        #expect(log.notices == [.archived(session)])
    }

    @Test func aRunningSessionAsksFirstBecauseArchivingStopsIt() async throws {
        let session = Self.session(status: "in_progress", running: true)
        removal.archive(session)
        #expect(removal.stopRequest == session)
        try await Task.sleep(for: .milliseconds(10))
        #expect(desktop.calls.isEmpty)
        removal.dismissStop()
        #expect(removal.stopRequest == nil)
        #expect(desktop.calls.isEmpty)

        removal.archive(session)
        removal.confirmStop(session)
        #expect(removal.stopRequest == nil)
        try await eventually("reported") { await log.notices == [.archived(session)] }
        #expect(desktop.calls == ["archive s-1 stopping"])
    }

    @Test func aFailedArchiveSaysWhy() async throws {
        desktop.archive = .failure(.unavailable("stop failed"))
        removal.confirmStop(Self.session(running: true))
        try await eventually("reported") { await log.notices == [.archiveFailed(reason: "stop failed")] }
    }

    @Test func aLostAnswerToAnArchiveThatTookEffectOffersUndo() async throws {
        desktop.archive = .failure(Self.lost)
        desktop.statuses = [.success("cancelled")]
        removal.archive(Self.session())
        try await eventually("reported") { await log.notices == [.archived(Self.session())] }
    }

    @Test func aLostAnswerToAnArchiveThatDidNotHappenIsAFailure() async throws {
        desktop.archive = .failure(Self.lost)
        desktop.statuses = [.success("completed")]
        removal.archive(Self.session())
        try await eventually("reported") { await log.notices == [.archiveFailed(reason: "Disconnected from the desktop.")] }
        #expect(desktop.calls == ["archive s-1", "status s-1"], "a status is written in one step: one reading settles it")
    }

    // MARK: Restore

    @Test func restoringFromTheArchiveReturnsTheInitialStatus() async {
        #expect(await removal.restore("s-1"))
        #expect(desktop.calls == ["restore s-1 pending"])
        #expect(log.notices.isEmpty)
    }

    @Test func aFailedRestoreSaysWhy() async {
        desktop.restore = .failure(.unavailable("no"))
        #expect(await removal.restore("s-1") == false)
        #expect(log.notices == [.restoreFailed(reason: "no")])
    }

    @Test func aLostAnswerToARestoreThatTookEffectIsNotAFailure() async {
        desktop.restore = .failure(Self.lost)
        desktop.statuses = [.success("pending")]
        #expect(await removal.restore("s-1"))
        #expect(log.notices.isEmpty)
    }

    @Test func aLostAnswerToARestoreThatDidNotHappenIsAFailure() async {
        desktop.restore = .failure(Self.lost)
        desktop.statuses = [.success("cancelled")]
        #expect(await removal.restore("s-1") == false)
        #expect(log.notices == [.restoreFailed(reason: "Disconnected from the desktop.")])
    }
}

@MainActor
final class NoticeLog {
    var notices: [SessionRemoval.Notice] = []
    var closed: [String] = []
}

/// Holds a scripted answer until the test opens it.
final class Gate: @unchecked Sendable {
    private let lock = NSLock()
    private var isOpen = false
    private var waiting: [CheckedContinuation<Void, Never>] = []

    func open() {
        let ready = lock.withLock { () -> [CheckedContinuation<Void, Never>] in
            isOpen = true
            defer { waiting = [] }
            return waiting
        }
        ready.forEach { $0.resume() }
    }

    func wait() async {
        await withCheckedContinuation { continuation in
            let now = lock.withLock { () -> Bool in
                if !isOpen { waiting.append(continuation) }
                return isOpen
            }
            if now { continuation.resume() }
        }
    }
}

/// The removal calls of `SessionsService`, each answering what the test says.
final class ScriptedSessions: SessionsService, @unchecked Sendable {
    private let lock = NSLock()
    private var recorded: [String] = []
    var plan: Result<SessionDeletePlan, ServiceError> = .success(SessionRemovalTests.plan)
    var delete: Result<Void, ServiceError> = .success(())
    var archive: Result<Void, ServiceError> = .success(())
    var restore: Result<Void, ServiceError> = .success(())
    /// What each reading of the status answers; the last one repeats.
    var statuses: [Result<String?, ServiceError>] = []
    var planGate: Gate?
    var gate: Gate?

    var calls: [String] { lock.withLock { recorded } }
    private func record(_ call: String) { lock.withLock { recorded.append(call) } }

    func deletePlan(sessionID: String) async throws -> SessionDeletePlan {
        record("plan \(sessionID)")
        await planGate?.wait()
        return try plan.get()
    }

    func delete(sessionID: String) async throws {
        record("delete \(sessionID)")
        await gate?.wait()
        try delete.get()
    }

    func archive(sessionID: String, stoppingRun: Bool) async throws {
        record("archive \(sessionID)\(stoppingRun ? " stopping" : "")")
        try archive.get()
    }

    func restore(sessionID: String, to status: String) async throws {
        record("restore \(sessionID) \(status)")
        try restore.get()
    }

    func status(of sessionID: String) async throws -> String? {
        record("status \(sessionID)")
        let answer = lock.withLock { statuses.count > 1 ? statuses.removeFirst() : statuses.first }
        return try answer?.get()
    }

    func sessions() -> AsyncStream<[SessionSummary]> { AsyncStream { $0.finish() } }
    func sessionCounts() -> AsyncStream<[String: SessionCounts]> { AsyncStream { $0.finish() } }
    func showMoreSessions(projectID: String) async throws {}
    func searchSessions(matching query: String) async throws -> [SessionSummary] { [] }
    func holdSession(sessionID: String) async {}
    func archivedSessions(projectID: String, matching query: String, offset: Int) async throws -> ArchivedPage { ArchivedPage(sessions: [], total: 0) }
    func startSession(_ request: NewSessionRequest) async throws -> SessionSummary { throw ServiceError.notFound("Session") }
    func continueSession(sessionID: String, in checkout: ContinuationCheckout) async throws -> SessionSummary { throw ServiceError.notFound("Session") }
}
