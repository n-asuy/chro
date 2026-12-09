import ChroAPI
import ChroDomain
import Foundation
import Testing
@testable import ChroLink
@testable import ChroLinkTesting
@testable import ChroServices

/// `/rpc/automations` over the link (automation-client.ts).
@Suite(.timeLimit(.minutes(1)))
struct LiveAutomationsTests {
    let desktop = FakeDesktop()

    nonisolated(unsafe) static let run: [String: Any] = [
        "id": "run-1", "automation_id": "auto-1", "scheduled_for": "2026-11-29T00:00:00Z", "started_at": "2026-11-29T00:00:05Z",
        "finished_at": "2026-11-29T00:03:00Z", "trigger": "schedule", "outcome": "no_report", "session_id": "task-1",
        "task_run_id": "task-run-1", "detail": NSNull(), "read_at": NSNull(),
    ]

    static func automation(enabled: Bool = true) -> [String: Any] {
        [
            "id": "auto-1", "project_id": "project-1", "project_name": "chro-orig", "name": "Dependency check", "prompt": "Check.",
            "schedule": ["kind": "weekdays", "time": "09:00"], "timezone": "Asia/Tokyo", "executor_profile": NSNull(),
            "use_worktree": true, "reuse_session": true, "session_id": "task-1", "precheck_command": NSNull(), "precheck_timeout_secs": 60,
            "notify": "reported", "missed_run_grace_minutes": 720, "enabled": enabled, "completed": false,
            "next_run_at": enabled ? "2026-11-30T00:00:00Z" : NSNull(), "created_at": "2026-11-20T00:00:00Z",
            "updated_at": "2026-11-29T00:03:00Z", "last_run": run, "unread": false, "session_ids": ["task-1"],
        ]
    }

    /// A phone whose link is up.
    private func workspace() async throws -> LiveWorkspace { try await desktop.panelPhone().phone.workspace }

    @Test func readsTheListAndADetail() async throws {
        desktop.reply("GET /rpc/automations", ["automations": [Self.automation()], "quiet_session_ids": ["task-1"], "session_runs": [Self.run]])
        desktop.reply("GET /rpc/automations/auto-1", ["automation": Self.automation(), "runs": [Self.run]])
        let workspace = try await workspace()
        let list = try #require(try await workspace.automationList())
        #expect(list.automations.map(\.name) == ["Dependency check"])
        #expect(list.quietSessionIDs == ["task-1"])
        #expect(list.sessionRuns.map(\.outcome) == [.noReport])
        #expect(try await workspace.automationDetail(id: "auto-1").runs.map(\.id) == ["run-1"])
    }

    /// A server from before automations refuses the route to phones (RPC `forbidden`) or has none (403, 404).
    @Test func aServerWithoutAutomationsHasNone() async throws {
        let workspace = try await workspace()
        #expect(try await workspace.automationList() == nil)
        for status in [403, 404] {
            desktop.edit { $0.failures["/rpc/automations"] = (status, "refused") }
            #expect(try await workspace.automationList() == nil)
        }
        desktop.edit { $0.failures["/rpc/automations"] = (500, "database is locked") }
        await #expect(throws: ServiceError.unavailable("database is locked")) { try await workspace.automationList() }
    }

    /// A drifting server fails at the boundary; nothing of its answer is shown.
    @Test func aResponseOutsideTheContractFails() async throws {
        var drifted = Self.automation()
        drifted["notify"] = "sometimes"
        desktop.reply("GET /rpc/automations", ["automations": [drifted], "quiet_session_ids": [], "session_runs": []])
        let workspace = try await workspace()
        await #expect(throws: ServiceError.unavailable("Unexpected response from the desktop (/rpc/automations).")) { try await workspace.automationList() }
    }

    @Test func pausesRunsAndMarksReadWithTheDesktopsRoutes() async throws {
        desktop.reply("PATCH /rpc/automations/auto-1", Self.automation(enabled: false))
        var manual = Self.run
        manual["trigger"] = "manual"
        manual["outcome"] = "running"
        desktop.reply("POST /rpc/automations/auto-1/run", manual)
        desktop.reply("POST /rpc/automations/auto-1/read", Self.automation())
        let workspace = try await workspace()
        #expect(try await workspace.setAutomationEnabled(id: "auto-1", false).enabled == false)
        #expect(desktop.requests("PATCH", "/rpc/automations/auto-1").first?.bodyObject as? [String: Bool] == ["enabled": false])
        #expect(try await workspace.runAutomationNow(id: "auto-1").trigger == .manual)
        _ = try await workspace.markAutomationRead(id: "auto-1")
        #expect(desktop.requests("POST", "/rpc/automations/auto-1/read").count == 1)
    }

    @Test func aLostAnswerToAChangeHasAnUnknownOutcome() async throws {
        desktop.edit { $0.rpcErrors["PATCH /rpc/automations/auto-1"] = ("deadline_exceeded", "The desktop did not answer in time.") }
        let workspace = try await workspace()
        await #expect(throws: ServiceError.outcomeUnknown("The desktop did not answer in time.")) {
            try await workspace.setAutomationEnabled(id: "auto-1", false)
        }
    }

    @Test func theSessionIconAndTheIconsPreferenceComeFromTheDesktop() async throws {
        desktop.edit { $0.uiState[SessionListPreferences.Key.sessionIcons] = false }
        let workspace = try await workspace()
        try await desktop.upsertTask(FakeDesktop.task("task-1", project: FakeDesktop.panelProject).merging(["icon": "rocket"]) { $1 })
        try await eventually("listed") { workspace.sessionList.value.contains { $0.id == "task-1" && $0.icon == "rocket" } }
        try await eventually("icons off") { workspace.preferenceState.value.sessionIcons == false }
    }
}

/// A desktop whose answers a test scripts.
actor ScriptedAutomations: AutomationsService {
    var list: AutomationList?
    var runs: [String: [AutomationRun]] = [:]
    var failure: ServiceError?
    /// Applied before `failure` is thrown, as a desktop that loses its answer.
    var applies = true
    private(set) var listCalls = 0
    private(set) var reads: [String] = []
    private(set) var listGate: CheckedContinuation<Void, Never>?
    var holdsList = false

    init(_ list: AutomationList?) { self.list = list }

    func setList(_ list: AutomationList?) { self.list = list }
    func setFailure(_ failure: ServiceError?, applies: Bool = true) {
        self.failure = failure
        self.applies = applies
    }
    func setRuns(_ id: String, _ runs: [AutomationRun]) { self.runs[id] = runs }
    func hold(_ on: Bool) {
        holdsList = on
        if !on { listGate?.resume(); listGate = nil }
    }

    func automationList() async throws -> AutomationList? {
        listCalls += 1
        if holdsList { await withCheckedContinuation { listGate = $0 } }
        return list
    }

    func automationDetail(id: String) async throws -> AutomationDetail {
        guard let automation = list?.automations.first(where: { $0.id == id }) else { throw ServiceError.notFound("Automation") }
        return AutomationDetail(automation: automation, runs: runs[id] ?? [])
    }

    private func change<T>(_ apply: () -> T) throws -> T {
        if let failure {
            if applies { _ = apply() }
            throw failure
        }
        return apply()
    }

    func setAutomationEnabled(id: String, _ enabled: Bool) async throws -> Automation {
        try change {
            guard let index = list?.automations.firstIndex(where: { $0.id == id }) else { return list!.automations[0] }
            list?.automations[index].enabled = enabled
            return list!.automations[index]
        }
    }

    func runAutomationNow(id: String) async throws -> AutomationRun {
        try change {
            let run = AutomationRun(id: "manual-1", automationID: id, scheduledFor: .now, startedAt: .now, finishedAt: nil, trigger: .manual,
                                    outcome: .running, sessionID: "task-1", taskRunID: "turn-manual", detail: nil, readAt: nil)
            if let index = list?.automations.firstIndex(where: { $0.id == id }) { list?.automations[index].lastRun = run }
            return run
        }
    }

    func markAutomationRead(id: String) async throws -> Automation {
        reads.append(id)
        if let index = list?.automations.firstIndex(where: { $0.id == id }) { list?.automations[index].unread = false }
        return list!.automations[0]
    }
}

@MainActor
@Suite(.timeLimit(.minutes(1)))
struct AutomationsModelTests {
    static let zone = TimeZone(identifier: "Asia/Tokyo")!
    static let finished = RFC3339.parse("2026-11-29T00:03:00Z")!

    static func run(_ id: String = "run-1", outcome: AutomationRun.Outcome = .reported, session: String? = "task-1",
                    turn: String? = "turn-1", read: Bool = false) -> AutomationRun {
        AutomationRun(id: id, automationID: "auto-1", scheduledFor: finished.addingTimeInterval(-180), startedAt: finished.addingTimeInterval(-175),
                      finishedAt: finished, trigger: .schedule, outcome: outcome, sessionID: session, taskRunID: turn, detail: nil,
                      readAt: read ? finished : nil)
    }

    static func automation(enabled: Bool = true, unread: Bool = true, lastRun: AutomationRun? = run()) -> Automation {
        Automation(id: "auto-1", projectID: "p", projectName: "p", name: "Dependency check", prompt: "Check.",
                   schedule: .weekdays(TimeOfDay(hour: 9, minute: 0)), timezone: zone, agent: nil, useWorktree: true, reuseSession: true,
                   sessionID: "task-1", precheckCommand: nil, precheckTimeoutSecs: 60, notify: .reported, missedRunGraceMinutes: 720,
                   enabled: enabled, completed: false, nextRunAt: enabled ? finished.addingTimeInterval(86_400) : nil, createdAt: finished,
                   updatedAt: finished, lastRun: lastRun, unread: unread, sessionIDs: ["task-1"])
    }

    static func list(_ automation: Automation = automation(), quiet: [String] = [], sessionRuns: [AutomationRun] = [run()]) -> AutomationList {
        AutomationList(automations: [automation], quietSessionIDs: quiet, sessionRuns: sessionRuns)
    }

    static func session(_ id: String, running: Bool = false) -> SessionSummary {
        SessionSummary(id: id, shortID: String(id.prefix(4)), projectID: "p", title: id, status: "completed", isRunning: running, agent: .codex,
                       updatedAt: finished)
    }

    private func settle(_ model: AutomationsModel) async throws {
        try await eventually("settled") { await MainActor.run { model.isSettled } }
    }

    @Test func aConversationWaitsForTheFirstAnswerAndItsRuns() async throws {
        let service = ScriptedAutomations(Self.list())
        await service.setRuns("auto-1", [Self.run()])
        await service.hold(true)
        let model = AutomationsModel(service: service, refreshDelay: .milliseconds(10))
        model.beginViewing("task-1")
        model.follow(sessions: [Self.session("task-1")])
        #expect(model.timeline(forSession: "elsewhere") == .loading, "laid out once, after the list is known")
        await service.hold(false)
        try await settle(model)
        #expect(model.timeline(forSession: "elsewhere") == .none)
        try await eventually("runs loaded") { await MainActor.run { model.timeline(forSession: "task-1") != .loading } }
        #expect(model.timeline(forSession: "task-1") == .ready(runs: [Self.run()], timezone: Self.zone))
    }

    @Test func anOlderHostShowsNoAutomations() async throws {
        let model = AutomationsModel(service: ScriptedAutomations(nil))
        model.follow(sessions: [Self.session("task-1")])
        try await settle(model)
        #expect(model.automation(forSession: "task-1") == nil)
        #expect(model.timeline(forSession: "task-1") == .none)
    }

    @Test func aRunStartingOrEndingFetchesTheListOnceAfterTheyStopArriving() async throws {
        let service = ScriptedAutomations(Self.list())
        let model = AutomationsModel(service: service, refreshDelay: .milliseconds(150))
        model.follow(sessions: [Self.session("task-1")])
        try await settle(model)
        try await eventually("first fetch") { await service.listCalls == 1 }
        model.follow(sessions: [Self.session("task-1")])
        model.follow(sessions: [Self.session("task-1", running: true)])
        model.follow(sessions: [Self.session("task-1", running: true), Self.session("task-2")])
        model.follow(sessions: [Self.session("task-1"), Self.session("task-2")])
        try await Task.sleep(for: .milliseconds(400))
        #expect(await service.listCalls == 2)
    }

    @Test func theQuietSessionAndTheSessionsAutomationComeFromTheList() async throws {
        let service = ScriptedAutomations(Self.list(quiet: ["task-1"], sessionRuns: [Self.run(outcome: .noReport)]))
        let model = AutomationsModel(service: service)
        await model.refresh()
        #expect(model.isQuiet("task-1"))
        #expect(model.automation(forSession: "task-1")?.name == "Dependency check")
    }

    @Test func viewingAReportMarksItReadOnce() async throws {
        let service = ScriptedAutomations(Self.list())
        let model = AutomationsModel(service: service)
        await model.refresh()
        model.noteViews(["task-1": Self.finished.addingTimeInterval(-10)])
        try await Task.sleep(for: .milliseconds(50))
        #expect(await service.reads.isEmpty, "viewed before the report")
        model.noteViews(["task-1": Self.finished.addingTimeInterval(10)])
        model.noteViews(["task-1": Self.finished.addingTimeInterval(20)])
        try await eventually("marked read") { await service.reads == ["auto-1"] }
        try await eventually("read again") { await MainActor.run { model.index.automations.first?.unread == false } }
        #expect(await service.reads == ["auto-1"])
    }

    @Test func pauseShowsAtOnceAndKeepsWhatTheDesktopHolds() async throws {
        let service = ScriptedAutomations(Self.list())
        let model = AutomationsModel(service: service)
        await model.refresh()
        var notices: [AutomationsModel.Notice] = []
        model.onNotice = { notices.append($0) }
        let pausing = Task { await model.setEnabled(Self.automation(), false) }
        await Task.yield()
        #expect(model.automation(forSession: "task-1")?.enabled == false, "optimistic")
        await pausing.value
        #expect(model.automation(forSession: "task-1")?.enabled == false)
        #expect(notices.isEmpty)
    }

    /// §20.4: the answer was lost after the desktop applied it; read again, it is no failure.
    @Test func aPauseWhoseAnswerWasLostIsReadAgain() async throws {
        let service = ScriptedAutomations(Self.list())
        await service.setFailure(.outcomeUnknown("The desktop did not answer in time."))
        let model = AutomationsModel(service: service)
        await model.refresh()
        var notices: [AutomationsModel.Notice] = []
        model.onNotice = { notices.append($0) }
        await model.setEnabled(Self.automation(), false)
        #expect(model.automation(forSession: "task-1")?.enabled == false)
        #expect(notices.isEmpty)

        await service.setFailure(.outcomeUnknown("The desktop did not answer in time."), applies: false)
        await model.setEnabled(Self.automation(enabled: false), true)
        #expect(model.automation(forSession: "task-1")?.enabled == false, "the desktop never resumed it")
        #expect(notices == [.actionFailed])
    }

    @Test func aRefusedPauseShowsTheDesktopsState() async throws {
        let service = ScriptedAutomations(Self.list())
        await service.setFailure(.unavailable("database is locked"), applies: false)
        let model = AutomationsModel(service: service)
        await model.refresh()
        var notices: [AutomationsModel.Notice] = []
        model.onNotice = { notices.append($0) }
        await model.setEnabled(Self.automation(), false)
        #expect(model.automation(forSession: "task-1")?.enabled == true)
        #expect(notices == [.actionFailed])
    }

    @Test func runNowTellsTheRunStartedAndALostAnswerIsDecidedByTheList() async throws {
        let service = ScriptedAutomations(Self.list())
        let model = AutomationsModel(service: service)
        await model.refresh()
        var notices: [AutomationsModel.Notice] = []
        model.onNotice = { notices.append($0) }
        await model.runNow(Self.automation())
        #expect(notices == [.runStarted(name: "Dependency check")])

        await service.setList(Self.list())
        await model.refresh()
        await service.setFailure(.outcomeUnknown("lost"))
        await model.runNow(Self.automation())
        await service.setList(Self.list())
        await model.refresh()
        await service.setFailure(.outcomeUnknown("lost"), applies: false)
        await model.runNow(Self.automation())
        #expect(notices == [.runStarted(name: "Dependency check"), .runStarted(name: "Dependency check"), .actionFailed])
    }
}

/// The `automations` fixture scenario that drives the UI tests and screenshots.
struct AutomationsFixtureTests {
    let workspace = FixtureWorkspace(scenario: .automations, titleDelay: .milliseconds(10))

    @Test func holdsAQuietSessionAndAPausedOneWithAnUnreadReport() async throws {
        let list = try #require(try await workspace.automationList())
        #expect(list.automations.map(\.name) == ["Dependency check", "Nightly test sweep"])
        #expect(list.quietSessionIDs == [AutomationCapture.dependencySession])
        let sweep = try #require(list.automations.last)
        #expect(!sweep.enabled && sweep.unread)
        #expect(workspace.sessionList.value.contains { $0.id == AutomationCapture.dependencySession && $0.icon == "shield" })
    }

    @Test func theDependencyChecksConversationHasEveryKindOfRun() async throws {
        let detail = try await workspace.automationDetail(id: AutomationCapture.dependencyID)
        let automation = detail.automation
        let runs = RunTimeline.sessionRuns(automation, runs: detail.runs, sessionID: AutomationCapture.dependencySession)
        let conversation = workspace.conversationBroadcast(AutomationCapture.dependencySession).value
        let turns = ConversationLayout.turns(conversation.entries)
        let blocks = RunTimeline.arrange(turns, describe: { turn in
            TimelineTurn(key: turn.id, runID: turn.prompt?.runID ?? "", request: turn.prompt?.kind.userContent, at: turn.prompt?.timestamp)
        }, runs: runs, keepOpen: [])
        let shapes = blocks.map { block -> String in
            switch block {
            case .turns(_, let run, let hide, _): run.map { "run\(hide ? "-" : "")(\($0.id))" } ?? "person"
            case .quiet(_, let runs): "quiet(\(runs.map(\.run.id).joined(separator: ",")))"
            case .failed(_, let run): "failed(\(run.id))"
            }
        }
        #expect(shapes == ["run(dep-1)", "quiet(dep-2,dep-3)", "failed(dep-4)", "person", "run-(dep-5)", "quiet(dep-6)"])
    }

    @Test func runNowStartsATurnPauseStopsTheScheduleAndReadingClearsTheReport() async throws {
        let run = try await workspace.runAutomationNow(id: AutomationCapture.dependencyID)
        #expect(run.trigger == .manual && run.outcome == .running)
        let conversation = workspace.conversationBroadcast(AutomationCapture.dependencySession).value
        #expect(conversation.entries.last?.runID == run.taskRunID)
        #expect(workspace.sessionList.value.first { $0.id == AutomationCapture.dependencySession }?.isRunning == true)

        let paused = try await workspace.setAutomationEnabled(id: AutomationCapture.dependencyID, false)
        #expect(!paused.enabled && paused.nextRunAt == nil)
        let read = try await workspace.markAutomationRead(id: AutomationCapture.sweepID)
        #expect(!read.unread)
    }
}
