import ChroDomain
import Foundation
import Testing
@testable import ChroServices

/// The cloud service under the test's control: each call answers the next
/// scripted result, or waits until the test releases it.
private final class ScriptedCloud: CloudService, @unchecked Sendable {
    enum Step { case answer(CloudStatus), done, fail, held }

    private let lock = NSLock()
    private var script: [Step] = []
    private var waiting: [CheckedContinuation<Step, Never>] = []
    private var log: [String] = []

    var calls: [String] { lock.withLock { log } }
    func then(_ steps: Step...) { lock.withLock { script.append(contentsOf: steps) } }

    /// Ends the oldest held call.
    func release(_ step: Step) {
        let continuation = lock.withLock { waiting.removeFirst() }
        continuation.resume(returning: step)
    }

    var heldCount: Int { lock.withLock { waiting.count } }

    private func next(_ name: String) async throws -> Step {
        let step = lock.withLock { () -> Step in
            log.append(name)
            return script.isEmpty ? .fail : script.removeFirst()
        }
        let settled: Step
        if case .held = step {
            settled = await withCheckedContinuation { continuation in lock.withLock { waiting.append(continuation) } }
        } else {
            settled = step
        }
        if case .fail = settled { throw ServiceError.unavailable("Failed to fetch") }
        return settled
    }

    func cloudStatus() async throws -> CloudStatus {
        guard case .answer(let status) = try await next("status") else { throw ServiceError.unavailable("unscripted") }
        return status
    }

    func startCloudSignIn() async throws { _ = try await next("login") }
    func cancelCloudSignIn() async throws { _ = try await next("cancel") }
    func signOutOfCloud() async throws { _ = try await next("logout") }
    func waitingCloudResult(sessionID: String) async throws -> CloudWaitingResult? { nil }
    func resolveCloudResult(sessionID: String, _ result: CloudWaitingResult, choice: CloudResultChoice) async throws -> CloudResolution {
        throw ServiceError.unavailable("unscripted")
    }
}

/// Poll timers the test fires.
private final class ManualPolls: @unchecked Sendable {
    private let lock = NSLock()
    private var pending: [UUID: CheckedContinuation<Void, any Error>] = [:]
    private(set) var intervals: [Duration] = []

    var pendingCount: Int { lock.withLock { pending.count } }

    @Sendable func sleep(_ duration: Duration) async throws {
        let id = UUID()
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                let cancelled = lock.withLock { () -> Bool in
                    if Task.isCancelled { return true }
                    intervals.append(duration)
                    pending[id] = continuation
                    return false
                }
                if cancelled { continuation.resume(throwing: CancellationError()) }
            }
        } onCancel: {
            lock.withLock { pending.removeValue(forKey: id) }?.resume(throwing: CancellationError())
        }
    }

    func fire() {
        let all = lock.withLock { () -> [CheckedContinuation<Void, any Error>] in
            defer { pending.removeAll() }
            return Array(pending.values)
        }
        for continuation in all { continuation.resume() }
    }
}

private struct FixedFlags: FlagsService {
    func flagRegistry() async throws -> [String: Bool] { ["session_references_popover": true] }
}

/// lib/cloud-access-store.ts and settings/components/__tests__/cloud-sign-in.test.tsx.
@MainActor @Suite(.timeLimit(.minutes(1)))
struct CloudAccessTests {
    private let cloud = ScriptedCloud()
    private let polls = ManualPolls()
    private let defaults = UserDefaults(suiteName: "chro.cloud.\(UUID().uuidString)")!
    private let flags: FeatureFlags
    private let access: CloudAccess

    init() {
        flags = FeatureFlags(service: FixedFlags(), defaults: defaults)
        access = CloudAccess(service: cloud, flags: flags, sleep: polls.sleep)
    }

    private static func status(configured: Bool = true, signedIn: Bool = false, busy: Bool = false, email: String? = nil,
                               error: CloudSignInError? = nil) -> CloudStatus {
        CloudStatus(configured: configured, signedIn: signedIn, busy: busy, email: email, error: error)
    }

    /// Signed out on a host whose build can use Cloud.
    private func ready() async {
        cloud.then(.answer(Self.status()))
        await access.refresh()
    }

    @Test func startsUnknown() {
        #expect(access.configured == nil)
        #expect(!access.signedIn && !access.busy && !access.isAvailable)
        #expect(access.error == nil)
    }

    @Test func refreshAdoptsTheStatusAndOptsIntoCloud() async {
        cloud.then(.answer(Self.status(signedIn: true, email: "developer@example.test")))
        await access.refresh()
        #expect(access.configured == true)
        #expect(access.signedIn)
        #expect(access.email == "developer@example.test")
        #expect(flags.isEnabled(.cloudSessions))
        #expect(access.isAvailable)
        #expect(polls.pendingCount == 0)
    }

    @Test func anExpiredTokenHidesCloud() async {
        cloud.then(.answer(Self.status(signedIn: true)), .answer(Self.status()))
        await access.refresh()
        #expect(access.isAvailable)
        await access.refresh()
        #expect(!access.isAvailable)
        #expect(!flags.isEnabled(.cloudSessions))
    }

    /// Access and the flag are both required (useCloudSessions).
    @Test func availabilityNeedsTheFlagToo() async {
        cloud.then(.answer(Self.status(signedIn: true)))
        await access.refresh()
        flags.setEnabled(.cloudSessions, false)
        #expect(access.signedIn)
        #expect(!access.isAvailable)
    }

    @Test(arguments: [
        (CloudSignInError.notConfigured, "Cloud sessions are not available in this build."),
        (.unreachable, "Cannot reach the cloud service. Check your connection and try again."),
        (.cancelled, "Sign-in cancelled. Sign in again when you’re ready."),
        (.timedOut, "Sign-in timed out. Start again and finish signing in in your browser."),
        (.notAllowed, "This account cannot use cloud sessions. Check Access permissions and try signing in again."),
        (.failed, "Could not sign in to Cloud. Try signing in again."),
    ])
    func errorCodesReadIndependently(code: CloudSignInError, text: String) async {
        cloud.then(.answer(Self.status(error: code)))
        await access.refresh()
        #expect(access.error == text)
        #expect(!access.signedIn)
    }

    @Test func anUnansweredStatusIsUnreachableAndLeavesConfigurationUnknown() async {
        await access.refresh()
        #expect(access.configured == nil)
        #expect(access.error == CloudText.signInUnreachable)
        #expect(!access.signedIn && !access.busy)
    }

    @Test func aCancelledRefreshChangesNothing() async {
        cloud.then(.answer(Self.status(signedIn: true)), .held)
        await access.refresh()
        let refresh = Task { await access.refresh() }
        await until { self.cloud.heldCount == 1 }
        refresh.cancel()
        cloud.release(.fail)
        await refresh.value
        #expect(access.signedIn)
        #expect(access.error == nil)
    }

    @Test func aBusyStatusIsPolledEvery750MillisecondsUntilItEnds() async {
        cloud.then(.answer(Self.status(busy: true)), .answer(Self.status(busy: true)), .answer(Self.status(signedIn: true)))
        await access.refresh()
        #expect(access.busy)
        await until { self.polls.pendingCount == 1 }
        polls.fire()
        await until { self.cloud.calls.count == 2 && self.polls.pendingCount == 1 }
        #expect(access.busy)
        polls.fire()
        await until { self.access.signedIn }
        #expect(!access.busy)
        #expect(polls.pendingCount == 0)
        #expect(polls.intervals == [.milliseconds(750), .milliseconds(750)])
    }

    @Test func signingInStartsTheFlowAndFollowsIt() async {
        await ready()
        cloud.then(.done, .answer(Self.status(busy: true)), .answer(Self.status(signedIn: true, email: "developer@example.test")))
        await access.signIn()
        #expect(cloud.calls == ["status", "login", "status"])
        #expect(access.busy && !access.signedIn)
        await until { self.polls.pendingCount == 1 }
        polls.fire()
        await until { self.access.signedIn }
        #expect(access.email == "developer@example.test")
    }

    @Test func signingInNeedsAConfiguredIdleHost() async {
        await access.signIn()
        #expect(cloud.calls.isEmpty, "the configuration is unknown")
        cloud.then(.answer(Self.status(configured: false)))
        await access.refresh()
        await access.signIn()
        #expect(cloud.calls == ["status"])
        cloud.then(.answer(Self.status(busy: true)))
        await access.refresh()
        await access.signIn()
        #expect(cloud.calls == ["status", "status"])
    }

    @Test func aSignInThatCouldNotStartSaysWhy() async {
        await ready()
        cloud.then(.fail, .answer(Self.status(configured: false, error: .notConfigured)))
        await access.signIn()
        #expect(access.configured == false)
        #expect(access.error == CloudText.unavailable)
    }

    @Test func aSignInThatCouldNotStartWithoutAReasonFailed() async {
        await ready()
        cloud.then(.fail, .answer(Self.status()))
        await access.signIn()
        #expect(access.error == CloudText.signInFailed)
        #expect(!access.busy)
    }

    @Test func aConnectionLostWhileSigningInIsUnreachable() async {
        await ready()
        cloud.then(.fail, .fail)
        await access.signIn()
        #expect(access.error == CloudText.signInUnreachable)
    }

    @Test func cancellingIgnoresALateLoginAnswer() async {
        await ready()
        cloud.then(.held, .done)
        let signIn = Task { await access.signIn() }
        await until { self.cloud.heldCount == 1 }
        #expect(access.busy)
        await access.cancel()
        cloud.release(.done)
        await signIn.value
        #expect(cloud.calls == ["status", "login", "cancel"])
        #expect(!access.busy && !access.signedIn)
        #expect(access.error == CloudText.signInCancelled)
    }

    @Test func aStaleStatusDoesNotUndoACancellation() async {
        cloud.then(.answer(Self.status(busy: true)), .held, .done)
        await access.refresh()
        await until { self.polls.pendingCount == 1 }
        polls.fire()
        await until { self.cloud.heldCount == 1 }
        await access.cancel()
        cloud.release(.answer(Self.status(signedIn: true, email: "old@example.test")))
        await settle()
        #expect(!access.signedIn)
        #expect(access.email == nil)
        #expect(access.error == CloudText.signInCancelled)
    }

    /// The attempt stays busy until the host confirms, so a retry cannot race it.
    @Test func anUnconfirmedCancellationStaysBusy() async {
        cloud.then(.answer(Self.status(busy: true)), .fail)
        await access.refresh()
        await until { self.polls.pendingCount == 1 }
        await access.cancel()
        #expect(access.busy)
        #expect(access.error == CloudText.signInUnreachable)
        #expect(polls.pendingCount == 0, "polling stopped")
    }

    @Test func signingOutForgetsTheAccount() async {
        cloud.then(.answer(Self.status(signedIn: true, email: "developer@example.test")), .held)
        await access.refresh()
        let signOut = Task { await access.signOut() }
        await until { self.cloud.heldCount == 1 }
        #expect(access.signingOut)
        cloud.release(.done)
        await signOut.value
        #expect(cloud.calls == ["status", "logout"])
        #expect(!access.signedIn && !access.signingOut)
        #expect(access.email == nil)
        #expect(!access.isAvailable)
    }

    @Test func aFailedSignOutKeepsTheAccount() async {
        cloud.then(.answer(Self.status(signedIn: true, email: "developer@example.test")), .fail)
        await access.refresh()
        await access.signOut()
        #expect(access.signedIn && !access.signingOut)
        #expect(access.error == CloudText.signInUnreachable)
    }

    /// Another desktop: nothing of the previous one's state or late answers stays.
    @Test func anotherHostStartsUnknown() async {
        cloud.then(.answer(Self.status(busy: true)), .held)
        await access.refresh()
        await until { self.polls.pendingCount == 1 }
        polls.fire()
        await until { self.cloud.heldCount == 1 }
        access.reset()
        cloud.release(.answer(Self.status(signedIn: true, email: "other@example.test")))
        await settle()
        #expect(access.configured == nil)
        #expect(!access.signedIn && !access.busy)
        #expect(access.email == nil && access.error == nil)
    }

    /// main.tsx: at once, then every 15 seconds while the app is in front.
    @Test func staysFreshWhileTheAppIsInFront() async {
        cloud.then(.answer(Self.status()), .answer(Self.status(signedIn: true)))
        let fresh = Task { await access.keepFresh() }
        await until { self.polls.pendingCount == 1 }
        #expect(flags.isLoaded)
        #expect(access.configured == true && !access.signedIn)
        polls.fire()
        await until { self.access.signedIn && self.polls.pendingCount == 1 }
        #expect(polls.intervals == [.seconds(15), .seconds(15)])
        fresh.cancel()
        await fresh.value
        #expect(cloud.calls == ["status", "status"])
        #expect(access.signedIn)
    }

    // MARK: Choosing Cloud in the composer

    @Test func choosingCloudChecksTheSignInFirst() async {
        cloud.then(.answer(Self.status(signedIn: true)))
        #expect(await access.refusalToRunInCloud() == nil)
        #expect(cloud.calls == ["status"], "it never signs in by itself")
    }

    @Test func choosingCloudIsRefusedWhenSignedOut() async {
        cloud.then(.answer(Self.status()))
        #expect(await access.refusalToRunInCloud() == "Sign in to Cloud first.")
        #expect(await access.refusalToRunInCloud() == "Sign in to Cloud first.", "and when the host does not answer")
    }

    // MARK: The Settings row

    @Test func theRowBeforeTheHostAnswered() async {
        #expect(access.signInRow == CloudSignInRow(description: "Run agents in the cloud and bring their work back to this computer.",
                                                  toggle: nil, error: nil, control: .retry))
        await access.refresh()
        #expect(access.signInRow.error == CloudText.signInUnreachable)
        #expect(access.signInRow.control == .retry)
    }

    @Test func theRowInABuildWithoutCloud() async {
        cloud.then(.answer(Self.status(configured: false, error: .notConfigured)))
        await access.refresh()
        #expect(access.signInRow == CloudSignInRow(description: "Cloud sessions are not available in this build.", toggle: nil, error: nil, control: nil))
    }

    @Test func theRowSignedOutBusyAndSignedIn() async {
        await ready()
        #expect(access.signInRow.toggle == .init(isOn: false, isEnabled: true))
        #expect(access.signInRow.control == .signIn)
        cloud.then(.answer(Self.status(busy: true)))
        await access.refresh()
        #expect(access.signInRow == CloudSignInRow(description: "Continue signing in in your browser.",
                                                  toggle: .init(isOn: false, isEnabled: false), error: nil, control: .signingIn))
        cloud.then(.answer(Self.status(signedIn: true, email: "developer@example.test")))
        await access.refresh()
        #expect(access.signInRow.toggle == .init(isOn: true, isEnabled: true))
        #expect(access.signInRow.control == .signedIn(label: "developer@example.test", canSignOut: true))
        cloud.then(.answer(Self.status(signedIn: true, email: "")))
        await access.refresh()
        #expect(access.signInRow.control == .signedIn(label: "Signed in to Cloud.", canSignOut: true))
    }

    // MARK: The fixture behind the simulator checks

    @Test func theFixtureSignsInAfterAFewReads() async {
        let access = CloudAccess(service: CloudFixtureService(), flags: flags, sleep: polls.sleep)
        await access.refresh()
        #expect(access.signInRow.control == .signIn)
        await access.signIn()
        #expect(access.busy)
        while access.busy {
            await until { self.polls.pendingCount == 1 }
            polls.fire()
            await until { !access.busy || self.polls.pendingCount == 1 }
        }
        #expect(access.signedIn)
        await access.signOut()
        #expect(access.signInRow.control == .signIn)
    }

    @Test func theFixturesExpiringSignInIsRefusedWhenChosen() async {
        let access = CloudAccess(service: CloudFixtureService(.expiring), flags: flags, sleep: polls.sleep)
        await access.refresh()
        #expect(access.isAvailable)
        #expect(await access.refusalToRunInCloud() == "Sign in to Cloud first.")
        #expect(!access.isAvailable)
    }

    // MARK: Waiting

    private func until(_ condition: @MainActor () -> Bool) async {
        while !condition() { await Task.yield() }
    }

    /// Lets a released answer reach the store.
    private func settle() async {
        for _ in 0..<200 { await Task.yield() }
    }
}
