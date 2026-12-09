import ChroDomain
import ChroServices
import Foundation
import Observation

/// What the app shows: pair a desktop, pick one, reach it, set it up, or the workspace.
@MainActor @Observable
final class AppModel {
    enum Phase: Equatable {
        case loading
        case pairing
        case hostList
        /// The active desktop has not answered yet.
        case connecting
        case onboarding
        case workspace
    }

    let services: ChroServiceContainer
    let workspace: WorkspaceStore
    let router = Router()
    let sheets = SheetPresenter()
    let toasts = ToastCenter()
    let drafts = ComposerDrafts()
    let flags: FeatureFlags
    let cloud: CloudAccess

    private(set) var pairing: PairingState?
    private(set) var onboardingComplete: Bool?
    /// Pairing another desktop from the host list.
    var isAddingHost = false
    /// A `chro://pair` link the user confirmed; shown over everything while it pairs.
    var linkPairing: PairingModel?

    @ObservationIgnored private var subscription: Task<Void, Never>?
    @ObservationIgnored private var checkedHostID: String?
    @ObservationIgnored private var onboardingCheck: Task<Void, Never>?

    init(services: ChroServiceContainer) {
        self.services = services
        workspace = WorkspaceStore(services: services)
        flags = FeatureFlags(service: services.flags)
        cloud = CloudAccess(service: services.cloud, flags: flags)
        let removal = workspace.removal
        removal.onNotice = { [toasts] notice in toasts.show(notice, from: removal) }
        workspace.automations.onNotice = { [toasts] notice in toasts.show(notice.text) }
        removal.onDeleting = { [router, workspace] sessionID in
            router.close(sessionID: sessionID)
            if workspace.focusedSessionID == sessionID { workspace.focusedSessionID = nil }
        }
    }

    var phase: Phase {
        guard let pairing else { return .loading }
        guard pairing.activeHost != nil else { return pairing.hosts.isEmpty || isAddingHost ? .pairing : .hostList }
        switch onboardingComplete {
        // A refusal shows over the workspace, which it keeps read-only.
        case nil: return pairing.connection.isRefused ? .workspace : .connecting
        case false?: return .onboarding
        case true?: return .workspace
        }
    }

    func start() {
        guard subscription == nil else { return }
        subscription = Task { [weak self, services] in
            for await state in services.pairing.hosts() { self?.receive(state) }
        }
    }

    private func receive(_ state: PairingState) {
        pairing = state
        if state.activeHostID != nil { isAddingHost = false }
        if state.activeHostID != checkedHostID { switchHost(to: state.activeHostID) }
        checkOnboarding()
    }

    private func switchHost(to hostID: String?) {
        checkedHostID = hostID
        onboardingComplete = nil
        onboardingCheck?.cancel()
        onboardingCheck = nil
        flags.reset()
        cloud.reset()
        workspace.removal.reset()
        workspace.automations.reset()
        router.reset(to: [])
        sheets.dismiss()
        guard hostID != nil else { workspace.stop(); return }
        workspace.start()
    }

    /// Asks the active desktop whether it is set up, once it is connected. Asking an
    /// unreachable one would hold the screen until the request timed out; a call the
    /// link drops is asked again on the next connection.
    private func checkOnboarding() {
        guard onboardingComplete == nil, onboardingCheck == nil, pairing?.connection == .connected, let hostID = checkedHostID else { return }
        onboardingCheck = Task { [weak self, services] in
            let complete = try? await services.onboarding.isOnboardingComplete()
            guard let self, !Task.isCancelled, checkedHostID == hostID else { return }
            if complete == nil { try? await Task.sleep(for: Self.onboardingRetryDelay) }
            guard !Task.isCancelled, checkedHostID == hostID else { return }
            onboardingCheck = nil
            onboardingComplete = complete
            checkOnboarding()
        }
    }

    private static let onboardingRetryDelay: Duration = .seconds(2)

    /// Onboarding finished (or skipped); land on the opened project when there is one.
    func finishOnboarding(landing: Route?) {
        onboardingComplete = true
        router.reset(to: landing.map { [$0] } ?? [])
    }

    /// A `chro://pair?code=` link: confirm, then pair over whatever is on screen.
    func handle(url: URL) {
        guard url.scheme?.lowercased() == "chro", url.host?.lowercased() == "pair" else { return }
        let code = url.absoluteString
        sheets.present {
            PairingConfirmSheet(code: code) { [weak self] in self?.pairFromLink(code) }
        }
    }

    private func pairFromLink(_ code: String) {
        let model = PairingModel(service: services.pairing)
        linkPairing = model
        model.pair(code, source: .link) { [weak self] _ in self?.linkPairing = nil }
    }
}
