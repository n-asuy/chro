import ChroDomain
import Foundation

/// Why the last cloud sign-in ended without an account (the desktop's codes).
public enum CloudSignInError: String, Sendable, Equatable, CaseIterable {
    case notConfigured = "not_configured"
    case unreachable
    case cancelled
    case timedOut = "timed_out"
    case notAllowed = "not_allowed"
    case failed

    /// lib/cloud-access-store.ts `errors`.
    public var text: String {
        switch self {
        case .notConfigured: CloudText.unavailable
        case .unreachable: CloudText.signInUnreachable
        case .cancelled: CloudText.signInCancelled
        case .timedOut: CloudText.signInTimeout
        case .notAllowed: CloudText.accountRefused
        case .failed: CloudText.signInFailed
        }
    }
}

/// The desktop's cloud sign-in. Its sign-in link stays on the desktop: the
/// browser the sign-in continues in is the desktop's.
public struct CloudStatus: Equatable, Sendable {
    /// The desktop's build can use Cloud at all.
    public var configured: Bool
    public var signedIn: Bool
    /// A sign-in is under way.
    public var busy: Bool
    public var email: String?
    public var error: CloudSignInError?

    public init(configured: Bool, signedIn: Bool, busy: Bool, email: String? = nil, error: CloudSignInError? = nil) {
        self.configured = configured
        self.signedIn = signedIn
        self.busy = busy
        self.email = email
        self.error = error
    }
}

/// A cloud turn's result kept aside: the session's files changed while the
/// turn ran, so it waits for a choice before the session takes another turn.
public struct CloudWaitingResult: Equatable, Sendable {
    /// The turn the result is of; the choice names it, so it never lands on another.
    public var taskRunID: String

    public init(taskRunID: String) { self.taskRunID = taskRunID }
}

/// The three choices about a waiting result. Whichever is made, both sides
/// stay recoverable under Git refs.
public enum CloudResultChoice: String, Sendable, CaseIterable {
    case merge, replace, keep

    public var label: String {
        switch self {
        case .merge: CloudText.resultMerge
        case .replace: CloudText.resultReplace
        case .keep: CloudText.resultKeep
        }
    }

    public var hint: String {
        switch self {
        case .merge: CloudText.resultMergeHint
        case .replace: CloudText.resultReplaceHint
        case .keep: CloudText.resultKeepHint
        }
    }
}

/// What a choice did: a merge can leave files with conflict markers.
public struct CloudResolution: Equatable, Sendable {
    public var outcome: String
    public var conflicts: [String]

    public init(outcome: String, conflicts: [String]) {
        self.outcome = outcome
        self.conflicts = conflicts
    }
}

/// The paired desktop's access to Cloud. Every call is the desktop's own
/// route; the phone never talks to the cloud itself.
public protocol CloudService: Sendable {
    func cloudStatus() async throws -> CloudStatus
    /// Opens the sign-in in the desktop's browser.
    func startCloudSignIn() async throws
    func cancelCloudSignIn() async throws
    func signOutOfCloud() async throws
    /// The session's result waiting for a choice; nil when there is none, and
    /// on a desktop that does not let phones make the choice.
    func waitingCloudResult(sessionID: String) async throws -> CloudWaitingResult?
    func resolveCloudResult(sessionID: String, _ result: CloudWaitingResult, choice: CloudResultChoice) async throws -> CloudResolution
}
