import ChroDomain
import Foundation
import Observation

/// A session's cloud result that waits for a choice (cloud-result-notice.tsx).
///
/// - Read again whenever the session's turns start or end; a read starts from
///   nothing shown, as the desktop's does.
/// - While a result waits the session takes no new turn, so the card stays
///   until a choice is made.
/// - A merge that left conflicts lists their files until dismissed.
/// - A choice whose answer was lost is decided by reading the result again:
///   gone means it was made (architecture doc §20.4).
@MainActor @Observable
public final class CloudResultModel {
    public enum State: Equatable, Sendable {
        case none
        case waiting(CloudWaitingResult)
        /// A merge done, with the files it left with conflict markers.
        case conflicts([String])
    }

    public private(set) var state = State.none
    /// The choice under way.
    public private(set) var busy: CloudResultChoice?
    public private(set) var error: String?

    @ObservationIgnored private let service: any CloudService
    @ObservationIgnored private let sessionID: String
    /// Bumped by every read and choice, so an older answer never lands over a newer one.
    @ObservationIgnored private var generation = 0

    public init(service: any CloudService, sessionID: String) {
        self.service = service
        self.sessionID = sessionID
    }

    public func refresh() async {
        generation += 1
        let mine = generation
        if case .waiting = state { state = .none }
        error = nil
        guard let waiting = try? await service.waitingCloudResult(sessionID: sessionID), mine == generation else { return }
        if case .conflicts = state { return }
        state = .waiting(waiting)
    }

    public func choose(_ choice: CloudResultChoice) async {
        guard case .waiting(let waiting) = state, busy == nil else { return }
        generation += 1
        busy = choice
        error = nil
        defer { busy = nil }
        do {
            let resolution = try await service.resolveCloudResult(sessionID: sessionID, waiting, choice: choice)
            state = resolution.conflicts.isEmpty ? .none : .conflicts(resolution.conflicts)
        } catch let failure as ServiceError where failure.isOutcomeUnknown {
            let still = try? await service.waitingCloudResult(sessionID: sessionID)
            if still == waiting {
                error = CloudText.resultFailed
            } else {
                state = .none
            }
        } catch {
            let message = (error as? ServiceError)?.message ?? error.localizedDescription
            self.error = CloudMessages.localize(message, fallback: CloudText.resultFailed)
        }
    }

    public func dismissConflicts() {
        if case .conflicts = state { state = .none }
    }
}
