import ChroDomain
import Foundation

/// The cloud sign-in a fixture starts in (`-ChroCloud`).
public enum CloudFixtureState: String, Sendable, CaseIterable {
    case signedOut = "signed-out"
    case busy
    case signedIn = "signed-in"
    /// Signed in when the app starts; the sign-in is gone at the next check.
    case expiring
    /// The desktop's build has no Cloud.
    case unavailable
    /// The desktop does not answer.
    case unanswered
    // A sign-in that ended without an account.
    case unreachable
    case cancelled
    case timedOut = "timed-out"
    case notAllowed = "not-allowed"
    case failed
}

/// What the fixture desktop's sessions have waiting from Cloud (`-ChroCloudResult`).
public enum CloudResultFixture: String, Sendable, CaseIterable {
    /// Every session has a result waiting; a merge leaves two conflicts.
    case waiting
    /// As `waiting`, and every choice is refused.
    case refusing
}

/// The desktop's cloud sign-in in memory; nothing is contacted. A sign-in that
/// is started finishes after a few status reads, as if the desktop's browser did it.
public final class CloudFixtureService: CloudService, @unchecked Sendable {
    /// Status reads a started sign-in stays busy for.
    static let readsUntilSignedIn = 4

    private let lock = NSLock()
    private var current: CloudStatus?
    private var remainingReads: Int?
    private var expiresAfterRead = false

    private let results: CloudResultFixture?
    /// Sessions whose waiting result was dealt with.
    private var resolved: Set<String> = []

    public init(_ state: CloudFixtureState = .signedOut, results: CloudResultFixture? = nil) {
        self.results = results
        func ended(_ error: CloudSignInError?) -> CloudStatus { CloudStatus(configured: true, signedIn: false, busy: false, error: error) }
        switch state {
        case .signedOut: current = ended(nil)
        case .busy: current = CloudStatus(configured: true, signedIn: false, busy: true)
        case .signedIn: current = Self.account
        case .expiring:
            current = Self.account
            expiresAfterRead = true
        case .unavailable: current = CloudStatus(configured: false, signedIn: false, busy: false, error: .notConfigured)
        case .unanswered: current = nil
        case .unreachable: current = ended(.unreachable)
        case .cancelled: current = ended(.cancelled)
        case .timedOut: current = ended(.timedOut)
        case .notAllowed: current = ended(.notAllowed)
        case .failed: current = ended(.failed)
        }
    }

    private static let account = CloudStatus(configured: true, signedIn: true, busy: false, email: "developer@example.test")
    private static let signedOut = CloudStatus(configured: true, signedIn: false, busy: false)

    public func cloudStatus() async throws -> CloudStatus {
        try lock.withLock {
            guard let status = current else { throw ServiceError.unavailable("The desktop did not answer in time.") }
            if expiresAfterRead {
                expiresAfterRead = false
                current = Self.signedOut
            }
            if let reads = remainingReads {
                remainingReads = reads > 1 ? reads - 1 : nil
                if remainingReads == nil { current = Self.account }
            }
            return status
        }
    }

    public func startCloudSignIn() async throws {
        lock.withLock {
            current = CloudStatus(configured: true, signedIn: false, busy: true)
            remainingReads = Self.readsUntilSignedIn
        }
    }

    public func cancelCloudSignIn() async throws {
        lock.withLock {
            current = Self.signedOut
            remainingReads = nil
        }
    }

    public func signOutOfCloud() async throws { try await cancelCloudSignIn() }

    public func waitingCloudResult(sessionID: String) async throws -> CloudWaitingResult? {
        lock.withLock { results == nil || resolved.contains(sessionID) ? nil : CloudWaitingResult(taskRunID: "\(sessionID)-cloud-turn") }
    }

    public func resolveCloudResult(sessionID: String, _ result: CloudWaitingResult, choice: CloudResultChoice) async throws -> CloudResolution {
        try lock.withLock {
            if results == .refusing { throw ServiceError.unavailable("Cloud transfer failed: the cloud machine did not answer") }
            resolved.insert(sessionID)
            switch choice {
            case .merge: return CloudResolution(outcome: "merged", conflicts: ["src/stock.ts", "src/shelf/layout.ts"])
            case .replace: return CloudResolution(outcome: "replaced", conflicts: [])
            case .keep: return CloudResolution(outcome: "kept", conflicts: [])
            }
        }
    }
}

/// The fixture desktop's registry: it offers the references popover.
public struct FlagsFixtureService: FlagsService {
    public init() {}

    public func flagRegistry() async throws -> [String: Bool] {
        ["cloud_sessions": false, "edge_toolbar": true, "session_references_popover": true]
    }
}
