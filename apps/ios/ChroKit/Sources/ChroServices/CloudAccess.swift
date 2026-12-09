import ChroDomain
import Foundation
import Observation

/// lib/cloud-access-store.ts: the paired desktop's cloud sign-in as the
/// composer and Settings show it.
///
/// Each action that changes the sign-in takes a new revision. An answer that
/// belongs to an earlier one is dropped, so a status or a login that was still
/// on its way cannot undo a cancellation, a sign-out or a change of host.
@MainActor @Observable
public final class CloudAccess {
    /// How often a sign-in under way is asked about.
    static let pollInterval = Duration.milliseconds(750)
    /// How often the status is read while the app is in the foreground.
    static let refreshInterval = Duration.seconds(15)

    /// Whether the desktop's build can use Cloud; nil until it answered.
    public private(set) var configured: Bool?
    public private(set) var signedIn = false
    public private(set) var busy = false
    public private(set) var signingOut = false
    public private(set) var email: String?
    public private(set) var error: String?

    private let service: any CloudService
    private let flags: FeatureFlags
    @ObservationIgnored private let sleep: @Sendable (Duration) async throws -> Void
    @ObservationIgnored private var revision = 0
    @ObservationIgnored private var poll: Task<Void, Never>?

    public init(service: any CloudService, flags: FeatureFlags,
                sleep: @escaping @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) }) {
        self.service = service
        self.flags = flags
        self.sleep = sleep
    }

    /// Cloud can be chosen for a new session: the feature is on and the desktop is signed in.
    public var isAvailable: Bool { flags.isEnabled(.cloudSessions) && signedIn }

    public func refresh() async {
        let current = revision
        do {
            let status = try await service.cloudStatus()
            guard current == revision else { return }
            configured = status.configured
            signedIn = status.signedIn
            busy = status.busy
            email = status.email
            error = status.error?.text
            flags.setEnabled(.cloudSessions, status.signedIn)
            stopPolling()
            if status.busy { scheduleRefresh() }
        } catch {
            // A caller that went away (the app left the foreground) says nothing about the desktop.
            guard current == revision, !Task.isCancelled else { return }
            signedIn = false
            busy = false
            self.error = CloudText.signInUnreachable
            flags.setEnabled(.cloudSessions, false)
        }
    }

    /// Reads the flags and the sign-in now, and again for as long as the caller runs.
    public func keepFresh() async {
        while !Task.isCancelled {
            if !flags.isLoaded { await flags.load() }
            await refresh()
            try? await sleep(Self.refreshInterval)
        }
    }

    public func signIn() async {
        guard !busy, configured == true else { return }
        let current = begin()
        busy = true
        signedIn = false
        email = nil
        error = nil
        flags.setEnabled(.cloudSessions, false)
        let started: Bool
        do {
            try await service.startCloudSignIn()
            started = true
        } catch {
            started = false
        }
        guard current == revision else { return }
        // The status says how the attempt is going, or why it could not start.
        await refresh()
        if !started, error == nil { error = CloudText.signInFailed }
    }

    /// The attempt stays busy until the desktop confirms the cancellation, so a
    /// retry cannot race a transfer still running and save the old account.
    public func cancel() async {
        let current = begin()
        do {
            try await service.cancelCloudSignIn()
            guard current == revision else { return }
            busy = false
            error = CloudText.signInCancelled
        } catch {
            guard current == revision else { return }
            self.error = CloudText.signInUnreachable
        }
    }

    public func signOut() async {
        let current = begin()
        signingOut = true
        error = nil
        do {
            try await service.signOutOfCloud()
            guard current == revision else { return }
            signedIn = false
            signingOut = false
            busy = false
            email = nil
            flags.setEnabled(.cloudSessions, false)
        } catch {
            guard current == revision else { return }
            signingOut = false
            self.error = CloudText.signInUnreachable
        }
    }

    /// Another host: nothing is known about its sign-in yet.
    public func reset() {
        _ = begin()
        configured = nil
        signedIn = false
        busy = false
        signingOut = false
        email = nil
        error = nil
    }

    /// Checks the desktop's sign-in before Cloud is chosen for a new session
    /// (execution-options-controls.tsx `selectCloud`): nil, or why it may not be.
    public func refusalToRunInCloud() async -> String? {
        await refresh()
        return signedIn ? nil : CloudMessages.localize("Sign in to Cloud first", fallback: CloudText.signInFailed)
    }

    private func begin() -> Int {
        revision += 1
        stopPolling()
        return revision
    }

    private func stopPolling() {
        poll?.cancel()
        poll = nil
    }

    private func scheduleRefresh() {
        poll = Task { [weak self, sleep] in
            guard (try? await sleep(Self.pollInterval)) != nil, !Task.isCancelled, let self else { return }
            // Fired: the refresh it starts is not a timer to cancel any more.
            poll = nil
            await refresh()
        }
    }
}

/// The Cloud sessions row of Settings > Beta features (beta-features-section.tsx).
public struct CloudSignInRow: Equatable, Sendable {
    public struct Toggle: Equatable, Sendable {
        public var isOn: Bool
        public var isEnabled: Bool

        public init(isOn: Bool, isEnabled: Bool) {
            self.isOn = isOn
            self.isEnabled = isEnabled
        }
    }

    /// What is under the description.
    public enum Control: Equatable, Sendable {
        case retry
        case signIn
        case signingIn
        case signedIn(label: String, canSignOut: Bool)
    }

    public var description: String
    public var toggle: Toggle?
    public var error: String?
    public var control: Control?

    public init(description: String, toggle: Toggle?, error: String?, control: Control?) {
        self.description = description
        self.toggle = toggle
        self.error = error
        self.control = control
    }
}

extension CloudAccess {
    public var signInRow: CloudSignInRow {
        let control: CloudSignInRow.Control? = switch configured {
        case nil: .retry
        case false?: nil
        case true? where busy: .signingIn
        case true? where signedIn: .signedIn(label: email.flatMap { $0.isEmpty ? nil : $0 } ?? CloudText.signedIn, canSignOut: !signingOut)
        case true?: .signIn
        }
        return CloudSignInRow(
            description: configured == false ? CloudText.unavailable : busy ? CloudText.continueInBrowser : CloudText.description,
            toggle: configured == true ? .init(isOn: signedIn, isEnabled: !busy && !signingOut) : nil,
            error: configured == false ? nil : error,
            control: control
        )
    }
}
