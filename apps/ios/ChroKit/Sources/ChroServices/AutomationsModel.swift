import ChroDomain
import Foundation
import Observation

/// The automation list the session list, the session header and the
/// conversation share (automations-store.ts, use-automations-sync.ts,
/// use-run-timeline.ts, use-automation-actions.ts).
///
/// - Fetched once, then again whenever a session's run starts or ends, which is
///   when an automation's last result and next run change; runs starting and
///   ending close together share one fetch.
/// - Every change fetches the list afterwards, so what the screens show is the
///   desktop's word. Pause and Resume show the new state while they are under
///   way; a change whose answer was lost is read again before it is reported
///   as failed (architecture doc §20.4).
/// - The user's reads are handed to the desktop: once the session an automation
///   reported into was viewed after the report, its runs are marked read, once
///   per set of runs.
/// - A desktop without automations (an older host) answers nothing to show,
///   and no automation UI appears.
@MainActor @Observable
public final class AutomationsModel {
    /// What a toast tells.
    public enum Notice: Equatable, Sendable {
        case runStarted(name: String)
        case actionFailed

        /// en.ts automationRunStarted / automationActionFailed.
        public var text: String {
            switch self {
            case .runStarted(let name): "Started a run of “\(name)”."
            case .actionFailed: "Could not update the automation."
            }
        }
    }

    /// What a session's conversation knows of the runs that divide it.
    public enum Timeline: Equatable, Sendable {
        /// No automation runs in this session.
        case none
        /// Laid out once the runs are known, so the dividers are there from the first frame.
        case loading
        /// The session's runs, oldest first, read in the automation's timezone.
        case ready(runs: [AutomationRun], timezone: TimeZone)
    }

    public private(set) var index = AutomationIndex()
    /// The first answer has come: a list, an older host's refusal, or a failure.
    public private(set) var isSettled = false
    /// Each automation's runs (its detail, newest first), for the conversations open.
    private var runsByAutomation: [String: [AutomationRun]] = [:]
    /// Pause or Resume under way: the state it asked for.
    private var requestedEnabled: [String: Bool] = [:]
    /// Sessions whose conversation is on screen, counted.
    private var viewing: [String: Int] = [:]
    /// The models' labels, for the agent row of the header's menu.
    public private(set) var models: [ModelOption] = []

    @ObservationIgnored public var onNotice: (Notice) -> Void = { _ in }
    @ObservationIgnored private let service: any AutomationsService
    @ObservationIgnored private let refreshDelay: Duration
    @ObservationIgnored private var inflight: Task<Void, Never>?
    @ObservationIgnored private var again = false
    @ObservationIgnored private var runSignature: String?
    @ObservationIgnored private var lastRefreshFailed = false
    @ObservationIgnored private var pendingRefresh: Task<Void, Never>?
    @ObservationIgnored private var sentReads: Set<String> = []
    @ObservationIgnored private var viewedAt: [String: Date] = [:]
    @ObservationIgnored private var loadingDetails: Set<String> = []

    /// - Parameter refreshDelay: runs starting and ending within it share one fetch.
    public init(service: any AutomationsService, refreshDelay: Duration = .milliseconds(400)) {
        self.service = service
        self.refreshDelay = refreshDelay
    }

    // MARK: Reading

    /// The automation the session belongs to, with a Pause or Resume under way already applied.
    public func automation(forSession sessionID: String) -> Automation? {
        index.automation(forSession: sessionID).map(applyingRequests)
    }

    public func isQuiet(_ sessionID: String) -> Bool { index.isQuiet(sessionID) }

    public func timeline(forSession sessionID: String) -> Timeline {
        guard isSettled else { return .loading }
        guard let automation = index.automation(forSession: sessionID) else { return .none }
        guard let runs = runsByAutomation[automation.id] else {
            // Without a run here there is nothing to place: show the conversation at once.
            return index.latestRun(forSession: sessionID) == nil ? .ready(runs: [], timezone: automation.timezone) : .loading
        }
        return .ready(runs: RunTimeline.sessionRuns(automation, runs: runs, sessionID: sessionID), timezone: automation.timezone)
    }

    private func applyingRequests(_ automation: Automation) -> Automation {
        guard let enabled = requestedEnabled[automation.id] else { return automation }
        var shown = automation
        shown.enabled = enabled
        return shown
    }

    // MARK: Keeping current

    /// Another desktop became active: nothing of this one's automations stays.
    public func reset() {
        pendingRefresh?.cancel()
        index = AutomationIndex()
        isSettled = false
        runsByAutomation = [:]
        requestedEnabled = [:]
        runSignature = nil
        lastRefreshFailed = false
        sentReads = []
        viewedAt = [:]
        models = []
    }

    /// Follows the session list: a run starting or stopping anywhere fetches the list again.
    /// The first call fetches it at once.
    public func follow(sessions: [SessionSummary]) {
        let signature = sessions.map { "\($0.id):\($0.isRunning)" }.sorted().joined(separator: "|")
        if runSignature == nil {
            runSignature = signature
            Task { await refresh() }
            return
        }
        // A fetch that failed (the link was not up yet) is tried again on the list's next news.
        guard signature != runSignature || lastRefreshFailed else { return }
        runSignature = signature
        pendingRefresh?.cancel()
        pendingRefresh = Task { [refreshDelay] in
            guard (try? await Task.sleep(for: refreshDelay)) != nil else { return }
            await self.refresh()
        }
    }

    /// One fetch at a time; one asked for meanwhile runs once more after it, so the last answer follows the last change.
    public func refresh() async {
        if let inflight {
            again = true
            await inflight.value
            return
        }
        let task = Task {
            repeat {
                again = false
                await fetchOnce()
            } while again
            // Released in the same step as the last `again` check: a refresh asked for
            // after it starts a new fetch instead of being lost.
            inflight = nil
        }
        inflight = task
        await task.value
    }

    private func fetchOnce() async {
        do {
            index = AutomationIndex(try await service.automationList() ?? AutomationList())
            lastRefreshFailed = false
        } catch {
            lastRefreshFailed = true
        }
        isSettled = true
        sendReads()
        await loadViewedDetails()
    }

    /// A conversation on screen asks for its automation's runs, again after every list fetch.
    public func beginViewing(_ sessionID: String) {
        viewing[sessionID, default: 0] += 1
        Task { await loadViewedDetails() }
    }

    public func endViewing(_ sessionID: String) {
        guard let count = viewing[sessionID] else { return }
        viewing[sessionID] = count > 1 ? count - 1 : nil
    }

    private func loadViewedDetails() async {
        let ids = Set(viewing.keys.compactMap { index.automation(forSession: $0)?.id })
        await withTaskGroup(of: Void.self) { group in
            for id in ids where !loadingDetails.contains(id) {
                loadingDetails.insert(id)
                group.addTask { await self.loadDetail(id) }
            }
        }
    }

    private func loadDetail(_ id: String) async {
        defer { loadingDetails.remove(id) }
        do {
            runsByAutomation[id] = try await service.automationDetail(id: id).runs
        } catch {
            // Shown without dividers rather than not at all; runs read before stay.
            if runsByAutomation[id] == nil { runsByAutomation[id] = [] }
        }
    }

    /// The models' labels for the header's agent row, read once.
    public func loadModels(from composer: any ComposerService) async {
        guard models.isEmpty, let loaded = try? await composer.models() else { return }
        models = loaded
    }

    // MARK: Reads

    /// The read watermarks (the shared `session:read-state:v1`): reports of sessions viewed
    /// since are marked read, each set of runs once.
    public func noteViews(_ viewedAt: [String: Date]) {
        self.viewedAt = viewedAt
        sendReads()
    }

    private func sendReads() {
        for read in AutomationReads.toMarkRead(index.automations, sessionRuns: index.list.sessionRuns, viewedAt: viewedAt)
        where !sentReads.contains(read.key) {
            sentReads.insert(read.key)
            Task {
                do {
                    _ = try await service.markAutomationRead(id: read.automationID)
                } catch {
                    sentReads.remove(read.key)
                }
                await refresh()
            }
        }
    }

    // MARK: Actions

    /// Run now, skipping the precheck. A run whose answer was lost counts as started
    /// when the desktop's list shows a manual run it did not have before.
    public func runNow(_ automation: Automation) async {
        let before = index.automation(id: automation.id)?.lastRun?.id
        do {
            _ = try await service.runAutomationNow(id: automation.id)
            onNotice(.runStarted(name: automation.name))
            await refresh()
        } catch let error as ServiceError where error.isOutcomeUnknown {
            await refresh()
            let last = index.automation(id: automation.id)?.lastRun
            onNotice(last.map { $0.id != before && $0.trigger == .manual } == true ? .runStarted(name: automation.name) : .actionFailed)
        } catch {
            onNotice(.actionFailed)
            await refresh()
        }
    }

    /// Pause or Resume. The new state shows at once; a lost answer is read again, and
    /// is no failure when the desktop holds the state asked for.
    public func setEnabled(_ automation: Automation, _ enabled: Bool) async {
        requestedEnabled[automation.id] = enabled
        defer { requestedEnabled[automation.id] = nil }
        do {
            _ = try await service.setAutomationEnabled(id: automation.id, enabled)
            await refresh()
        } catch let error as ServiceError where error.isOutcomeUnknown {
            await refresh()
            if index.automation(id: automation.id)?.enabled != enabled { onNotice(.actionFailed) }
        } catch {
            onNotice(.actionFailed)
            await refresh()
        }
    }
}
