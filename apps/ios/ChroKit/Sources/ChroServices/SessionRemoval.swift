import ChroDomain
import Foundation
import Observation

/// Archive and delete for the session list, with their confirmations (session-removal.tsx).
///
/// Archive hides a session and keeps everything, so an idle one archives at
/// once and the toast offers undo; only a running one asks first, because
/// archiving stops it. Delete removes the conversation and the worktrees only
/// that session uses, keeps the branch, and always asks, saying what goes.
/// Once confirmed the session leaves the list at once and the delete runs on;
/// a toast reports when it is done, or the session returns if it failed.
///
/// A change whose answer was lost may have taken effect, so the desktop's
/// state is read again before it is reported as a failure.
@MainActor @Observable
public final class SessionRemoval {
    /// What the confirmation knows about the delete.
    public enum PlanReading: Equatable, Sendable {
        case loading
        case ready(SessionDeletePlan)
        case unreadable(String)
    }

    /// A delete waiting for its confirmation.
    public struct DeleteRequest: Equatable, Sendable {
        public var session: SessionSummary
        public var plan: PlanReading

        public init(session: SessionSummary, plan: PlanReading) {
            self.session = session
            self.plan = plan
        }

        public var title: String { SessionRemovalText.deleteTitle(session.displayTitle) }

        public var description: String {
            switch plan {
            case .loading: " "
            case .ready(let plan): SessionRemovalText.deleteDescription(plan)
            case .unreadable(let reason): reason
            }
        }

        /// Deleting is offered once the dialog can say what goes.
        public var canDelete: Bool { if case .ready = plan { true } else { false } }
    }

    /// What a toast reports.
    public enum Notice: Equatable, Sendable {
        /// Offers `undoArchive` of the session as it was.
        case archived(SessionSummary)
        case archiveFailed(reason: String)
        case restoreFailed(reason: String)
        case deleted(title: String)
        case deleteFailed(title: String, reason: String)
    }

    /// The status a session restored from the archive starts over with.
    public static let restoredStatus = "pending"

    public private(set) var deleteRequest: DeleteRequest?
    /// A running session waiting for "Stop and archive".
    public private(set) var stopRequest: SessionSummary?
    /// Sessions hidden everywhere. Ids leave this set only when their delete
    /// fails: on success the stream drops the session, and keeping the id hides
    /// it until that patch lands.
    public private(set) var deleting: Set<String> = []
    /// Archived sessions under delete that the host's counts still include, per project.
    private var stillCounted: [String: [String]] = [:]

    @ObservationIgnored public var onNotice: (Notice) -> Void = { _ in }
    /// A confirmed delete of this session has begun: its open screen closes.
    @ObservationIgnored public var onDeleting: (String) -> Void = { _ in }

    @ObservationIgnored private let sessions: any SessionsService
    /// The waits before each reading after a lost delete. The desktop keeps
    /// deleting after the link drops (stopping a run takes seconds), so a session
    /// that is still there is read again.
    @ObservationIgnored private let rereadDelays: [Duration]
    /// Distinguishes the desktops: an outcome belongs to the one it was asked of.
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var planReading: Task<Void, Never>?

    public init(sessions: any SessionsService, rereadDelays: [Duration] = [.zero] + Array(repeating: .seconds(2), count: 4)) {
        self.sessions = sessions
        self.rereadDelays = rereadDelays
    }

    public func isDeleting(_ sessionID: String) -> Bool { deleting.contains(sessionID) }

    /// Another desktop is active: what was asked of the previous one no longer concerns this list.
    public func reset() {
        generation += 1
        planReading?.cancel()
        deleteRequest = nil
        stopRequest = nil
        deleting = []
        stillCounted = [:]
    }

    // MARK: Delete

    public func askToDelete(_ session: SessionSummary) {
        planReading?.cancel()
        deleteRequest = DeleteRequest(session: session, plan: .loading)
        planReading = Task { [sessions] in
            let reading: PlanReading
            do {
                reading = .ready(try await sessions.deletePlan(sessionID: session.id))
            } catch {
                reading = .unreadable(Self.reason(error))
            }
            guard !Task.isCancelled else { return }
            deleteRequest?.plan = reading
        }
    }

    public func dismissDelete() {
        planReading?.cancel()
        deleteRequest = nil
    }

    public func confirmDelete(_ session: SessionSummary) {
        dismissDelete()
        guard deleting.insert(session.id).inserted else { return }
        if session.status == TaskRow.archivedStatus { stillCounted[session.projectID, default: []].append(session.id) }
        onDeleting(session.id)
        let generation = generation
        Task {
            let failure = await runDelete(session.id, generation)
            guard generation == self.generation else { return }
            stillCounted[session.projectID]?.removeAll { $0 == session.id }
            if let failure {
                deleting.remove(session.id)
                onNotice(.deleteFailed(title: session.displayTitle, reason: failure))
            } else {
                onNotice(.deleted(title: session.displayTitle))
            }
        }
    }

    /// Why the delete failed, or nil when the session is gone.
    private func runDelete(_ sessionID: String, _ generation: Int) async -> String? {
        do {
            try await sessions.delete(sessionID: sessionID)
            return nil
        } catch let error as ServiceError where error.isOutcomeUnknown {
            for delay in rereadDelays {
                try? await Task.sleep(for: delay)
                guard generation == self.generation else { break }
                if await isGone(sessionID) { return nil }
            }
            return error.message
        } catch {
            return Self.reason(error)
        }
    }

    /// The host was read and no longer has the session.
    private func isGone(_ sessionID: String) async -> Bool {
        do { return try await sessions.status(of: sessionID) == nil } catch { return false }
    }

    /// The project's archived sessions as the list shows them: the host's count
    /// without those under delete.
    public func visibleArchived(counted: Int, in projectID: String) -> Int {
        max(0, counted - (stillCounted[projectID]?.count ?? 0))
    }

    /// The host's counts changed: sessions it counted out are not subtracted again.
    public func receive(counts: [String: SessionCounts], replacing previous: [String: SessionCounts]) {
        for (projectID, waiting) in stillCounted where !waiting.isEmpty {
            let countedOut = (previous[projectID]?.archived ?? 0) - (counts[projectID]?.archived ?? 0)
            if countedOut > 0 { stillCounted[projectID] = Array(waiting.dropFirst(countedOut)) }
        }
    }

    // MARK: Archive

    public func archive(_ session: SessionSummary) {
        if session.isRunning { stopRequest = session } else { archiveNow(session) }
    }

    public func dismissStop() { stopRequest = nil }

    public func confirmStop(_ session: SessionSummary) {
        stopRequest = nil
        archiveNow(session)
    }

    private func archiveNow(_ session: SessionSummary) {
        let generation = generation
        Task {
            let failure = await settle(session.id, isDone: { $0 == TaskRow.archivedStatus }) {
                try await self.sessions.archive(sessionID: session.id, stoppingRun: session.isRunning)
            }
            guard generation == self.generation else { return }
            onNotice(failure.map(Notice.archiveFailed) ?? .archived(session))
        }
    }

    /// Returns an archived session to the status it had.
    public func undoArchive(_ session: SessionSummary) {
        Task { await restore(session.id, to: session.status) }
    }

    /// Whether the session left the archive.
    @discardableResult
    public func restore(_ sessionID: String, to status: String = restoredStatus) async -> Bool {
        let generation = generation
        let failure = await settle(sessionID, isDone: { $0 != TaskRow.archivedStatus }) {
            try await self.sessions.restore(sessionID: sessionID, to: status)
        }
        guard generation == self.generation else { return false }
        if let failure { onNotice(.restoreFailed(reason: failure)) }
        return failure == nil
    }

    /// Runs a status change; when its answer is lost, one reading of the
    /// status says whether it took effect. Returns why it failed.
    private func settle(_ sessionID: String, isDone: (String) -> Bool, _ change: () async throws -> Void) async -> String? {
        do {
            try await change()
            return nil
        } catch {
            if (error as? ServiceError)?.isOutcomeUnknown == true, let status = try? await sessions.status(of: sessionID), isDone(status) { return nil }
            return Self.reason(error)
        }
    }

    private static func reason(_ error: any Error) -> String { (error as? ServiceError)?.message ?? error.localizedDescription }
}
