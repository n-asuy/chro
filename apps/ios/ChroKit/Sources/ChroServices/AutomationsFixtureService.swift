import ChroDomain
import Foundation

/// Two automations of the `automations` scenario, written by hand in the
/// server's shapes (the captures predate automations):
///
/// - "Dependency check" (weekdays 9:00) continues one session. Its runs: a
///   report, a run with nothing to report, one skipped by its check, one that
///   failed before its turn, a person's turn, a late report whose request
///   repeats the first, and a last run with nothing to report, so the session
///   is quiet.
/// - "Nightly test sweep" (daily 2:00) is paused; its one report is unread.
///
/// Times are relative to `now`, so dividers read "Yesterday 9:00" and full dates before it.
enum AutomationCapture {
    static let dependencyID = "a1d0c4e2-dependency-check"
    static let sweepID = "b7e93f10-nightly-sweep"
    static let dependencySession = "d3e9a0b1-dep"
    static let sweepSession = "f1c27b44-swp"
    static let pinnedIDs: Set<String> = [dependencySession, sweepSession]
    static let dependencyRequest = "List the dependencies that have security fixes, and open a pull request for each one that applies cleanly."
    static let sweepRequest = "Run the whole test suite and report the tests that failed or took more than 30 seconds."
    /// What the server puts in front of a scheduled request (crates/runtime automations `scheduled_prompt`).
    static let instruction = "Scheduled run. Do the work again now, checking the current state yourself: what earlier runs in this conversation found may have changed. Only if, having done that, there is nothing worth reporting, reply with exactly NO_REPORT and nothing else."

    static func scheduledPrompt(_ request: String) -> String { "<context>\n\(instruction)\n</context>\n\n\(request)" }

    static var zone: TimeZone { .current }

    /// `hour:minute` on the day `daysAgo` days before `now`, in `zone`.
    static func at(_ hour: Int, _ minute: Int = 0, daysAgo: Int, now: Date) -> Date {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = zone
        let day = calendar.startOfDay(for: calendar.date(byAdding: .day, value: -daysAgo, to: now) ?? now)
        return calendar.date(byAdding: DateComponents(hour: hour, minute: minute), to: day) ?? day
    }

    static func runID(_ session: String, _ index: Int) -> String { "\(session)-run-\(index)" }

    static func sessions(now: Date) -> [SessionSummary] {
        [
            SessionSummary(id: dependencySession, shortID: "d3e9", projectID: MockCapture.inventory.id, title: "Dependency check", status: "completed",
                           summary: "Nothing new since the last report: lodash 4.17.21 and undici 6.21.1 are merged.", agent: .codex, model: "GPT-6.1 Sol",
                           branch: "ch/d3e9-dependency-check", targetBranch: "main", icon: "shield", updatedAt: at(9, 2, daysAgo: 1, now: now)),
            SessionSummary(id: sweepSession, shortID: "f1c2", projectID: MockCapture.inventory.id, title: "Nightly test sweep", status: "completed",
                           summary: "2 tests failed and 1 took 41 seconds.", agent: .claudeCode, model: "Haiku 5.5",
                           branch: "ch/f1c2-nightly-test-sweep", targetBranch: "main", icon: "flask", updatedAt: at(2, 9, daysAgo: 1, now: now)),
        ]
    }

    static func runs(now: Date) -> [AutomationRun] {
        func run(_ id: String, _ automation: String, scheduled: Date, startedAfter: TimeInterval? = 5, took: TimeInterval? = 150,
                 trigger: AutomationRun.Trigger = .schedule, _ outcome: AutomationRun.Outcome, session: String?, turn: String?,
                 detail: String? = nil, read: Bool) -> AutomationRun {
            let started = startedAfter.map { scheduled.addingTimeInterval($0) }
            let finished = took.map { (started ?? scheduled).addingTimeInterval($0) }
            return AutomationRun(id: id, automationID: automation, scheduledFor: scheduled, startedAt: started, finishedAt: finished, trigger: trigger,
                                 outcome: outcome, sessionID: session, taskRunID: turn, detail: detail, readAt: read ? finished : nil)
        }
        let dep = dependencySession
        return [
            run("dep-6", dependencyID, scheduled: at(9, daysAgo: 1, now: now), .noReport, session: dep, turn: runID(dep, 5), read: false),
            run("dep-5", dependencyID, scheduled: at(9, daysAgo: 2, now: now), startedAfter: 42 * 60 + 10, took: 260, .reported, session: dep,
                turn: runID(dep, 4), read: false),
            run("dep-4", dependencyID, scheduled: at(9, daysAgo: 3, now: now), startedAfter: 1, took: 2, .failed, session: nil, turn: nil,
                detail: "The worktree could not be created: ch/d3e9-dependency-check is checked out in another worktree.", read: true),
            run("dep-3", dependencyID, scheduled: at(9, daysAgo: 4, now: now), startedAfter: nil, took: 1, .skippedPrecheck, session: nil, turn: nil,
                detail: "The check exited 1: no lockfile changed since the last run.", read: true),
            run("dep-2", dependencyID, scheduled: at(9, daysAgo: 5, now: now), .noReport, session: dep, turn: runID(dep, 2), read: true),
            run("dep-1", dependencyID, scheduled: at(9, daysAgo: 6, now: now), took: 200, .reported, session: dep, turn: runID(dep, 1), read: true),
            run("swp-1", sweepID, scheduled: at(2, daysAgo: 1, now: now), took: 540, .reported, session: sweepSession, turn: runID(sweepSession, 1), read: false),
        ]
    }

    static func automations(now: Date) -> [Automation] {
        [
            Automation(id: dependencyID, projectID: MockCapture.inventory.id, projectName: MockCapture.inventory.name, name: "Dependency check",
                       prompt: dependencyRequest, schedule: .weekdays(TimeOfDay(hour: 9, minute: 0)), timezone: zone,
                       agent: AutomationAgent(agent: .codex, model: "gpt-6.1-sol", effort: .medium), useWorktree: true, reuseSession: true,
                       sessionID: dependencySession, precheckCommand: "git diff --quiet HEAD@{1} -- package-lock.json", precheckTimeoutSecs: 60,
                       notify: .reported, missedRunGraceMinutes: 720, enabled: true, completed: false, nextRunAt: nextRun(9, now: now),
                       createdAt: at(8, daysAgo: 7, now: now), updatedAt: at(9, 2, daysAgo: 1, now: now), lastRun: nil, unread: false, sessionIDs: []),
            Automation(id: sweepID, projectID: MockCapture.inventory.id, projectName: MockCapture.inventory.name, name: "Nightly test sweep",
                       prompt: sweepRequest, schedule: .daily(TimeOfDay(hour: 2, minute: 0)), timezone: zone, agent: nil, useWorktree: true,
                       reuseSession: true, sessionID: sweepSession, precheckCommand: nil, precheckTimeoutSecs: 60, notify: .reported,
                       missedRunGraceMinutes: 720, enabled: false, completed: false, nextRunAt: nil, createdAt: at(1, daysAgo: 3, now: now),
                       updatedAt: at(2, 9, daysAgo: 1, now: now), lastRun: nil, unread: false, sessionIDs: []),
        ]
    }

    /// The next `hour`:00 after `now`.
    static func nextRun(_ hour: Int, now: Date) -> Date {
        let today = at(hour, daysAgo: 0, now: now)
        return today > now ? today : at(hour, daysAgo: -1, now: now)
    }

    static func conversation(_ sessionID: String, now: Date) -> SessionConversation? {
        func turn(_ run: String, at: Date, _ kinds: [ConversationEntryKind]) -> [ConversationEntry] {
            kinds.enumerated().map { ConversationEntry(id: "\(run):\($0)", runID: run, timestamp: at, kind: $1) }
        }
        func tool(_ command: String, _ output: String) -> ConversationEntryKind {
            .toolUse(ToolUse(toolName: "Bash", action: .commandRun(command: command, result: CommandResult(exitStatus: .exitCode(0), output: output)),
                             status: .success))
        }
        switch sessionID {
        case dependencySession:
            let dep = dependencySession
            let prompt = ConversationEntryKind.userMessage(scheduledPrompt(dependencyRequest))
            let entries =
                turn(runID(dep, 1), at: at(9, daysAgo: 6, now: now), [
                    prompt, tool("npm audit --json | jq '.vulnerabilities | keys'", "[\n  \"lodash\",\n  \"undici\"\n]"),
                    .assistantMessage("Two dependencies have security fixes:\n\n- **lodash** 4.17.20 → 4.17.21 (prototype pollution)\n- **undici** 6.19.2 → 6.21.1 (request smuggling)\n\nI opened a pull request for each; both apply cleanly and the tests pass."),
                ])
                + turn(runID(dep, 2), at: at(9, daysAgo: 5, now: now), [prompt, tool("npm audit --json | jq '.vulnerabilities | keys'", "[\n  \"lodash\",\n  \"undici\"\n]"),
                                                                       .assistantMessage("NO_REPORT")])
                + turn(runID(dep, 3), at: at(14, 20, daysAgo: 3, now: now), [
                    .userMessage("Merge the lodash pull request only; leave undici for the review on Monday."),
                    .assistantMessage("Merged the lodash bump into main. The undici pull request stays open for Monday's review."),
                ])
                + turn(runID(dep, 4), at: at(9, 42, daysAgo: 2, now: now), [
                    prompt, tool("npm audit --json | jq '.vulnerabilities | keys'", "[\n  \"undici\"\n]"),
                    .assistantMessage("undici 6.21.1 is still unmerged: its pull request has been open for four days. It is the last dependency with a security fix."),
                ])
                + turn(runID(dep, 5), at: at(9, daysAgo: 1, now: now), [prompt, tool("npm audit --json | jq '.vulnerabilities | keys'", "[]"),
                                                                       .assistantMessage("NO_REPORT")])
            return SessionConversation(sessionID: dep, entries: entries, branchStatus: SessionBranchStatus(additions: 4, deletions: 4, targetBranch: "main"),
                                       runtime: RuntimeChoice(agent: .codex, model: "GPT-6.1 Sol"), hasRun: true)
        case sweepSession:
            let entries = turn(runID(sweepSession, 1), at: at(2, daysAgo: 1, now: now), [
                .userMessage(scheduledPrompt(sweepRequest)), tool("npm test -- --reporter=json > report.json; jq '.numFailedTests' report.json", "2"),
                .assistantMessage("2 tests failed: `restock.test.ts › rounds partial cases` and `ledger.test.ts › keeps the order of corrections`.\n\n`reconcile.test.ts` took 41 seconds."),
            ])
            return SessionConversation(sessionID: sweepSession, entries: entries, branchStatus: SessionBranchStatus(targetBranch: "main"),
                                       runtime: RuntimeChoice(agent: .claudeCode, model: "Haiku 5.5"), hasRun: true)
        default:
            return nil
        }
    }
}

/// The fixture desktop's automations and their runs.
final class FixtureAutomations: @unchecked Sendable {
    private let lock = NSLock()
    private var automations: [Automation]
    /// Newest first.
    private var runs: [AutomationRun]
    private var manualCount = 0

    init(scenario: FixtureScenario, now: Date) {
        let seeded = scenario == .automations
        automations = seeded ? AutomationCapture.automations(now: now) : []
        runs = seeded ? AutomationCapture.runs(now: now) : []
    }

    /// The list as the server derives it: each automation's last run and sessions, each session's latest run, the quiet sessions.
    var list: AutomationList {
        lock.withLock {
            var latest: [String: AutomationRun] = [:]
            for run in runs.reversed() { if let session = run.sessionID { latest[session] = run } }
            let views = automations.map { automation in
                var view = automation
                let own = runs.filter { $0.automationID == automation.id }
                view.lastRun = own.first
                view.unread = own.contains { $0.readAt == nil && $0.outcome != .running && !$0.outcome.isQuiet }
                var sessions: [String] = []
                for run in own.reversed() { if let session = run.sessionID, !sessions.contains(session) { sessions.append(session) } }
                view.sessionIDs = sessions
                return view
            }
            let sessionRuns = latest.values.sorted { $0.scheduledFor < $1.scheduledFor }
            return AutomationList(automations: views, quietSessionIDs: sessionRuns.filter(\.outcome.isQuiet).compactMap(\.sessionID).sorted(),
                                  sessionRuns: sessionRuns)
        }
    }

    func detail(_ id: String) throws -> AutomationDetail {
        guard let automation = list.automations.first(where: { $0.id == id }) else { throw ServiceError.notFound("Automation") }
        return AutomationDetail(automation: automation, runs: lock.withLock { runs.filter { $0.automationID == id } })
    }

    func automation(_ id: String) throws -> Automation {
        guard let automation = list.automations.first(where: { $0.id == id }) else { throw ServiceError.notFound("Automation") }
        return automation
    }

    func setEnabled(_ id: String, _ enabled: Bool, now: Date) throws -> Automation {
        try lock.withLock {
            guard let index = automations.firstIndex(where: { $0.id == id }) else { throw ServiceError.notFound("Automation") }
            automations[index].enabled = enabled
            let hour: Int = switch automations[index].schedule {
            case .daily(let time), .weekdays(let time), .weekly(_, let time): time.hour
            default: 9
            }
            automations[index].nextRunAt = enabled ? AutomationCapture.nextRun(hour, now: now) : nil
            automations[index].updatedAt = now
        }
        return try automation(id)
    }

    func markRead(_ id: String, now: Date) throws -> Automation {
        lock.withLock {
            for index in runs.indices where runs[index].automationID == id && runs[index].readAt == nil && runs[index].outcome != .running {
                runs[index].readAt = now
            }
        }
        return try automation(id)
    }

    func startManualRun(_ id: String, taskRunID: String, sessionID: String, now: Date) -> AutomationRun {
        lock.withLock {
            manualCount += 1
            let run = AutomationRun(id: "manual-\(manualCount)", automationID: id, scheduledFor: now, startedAt: now, finishedAt: nil, trigger: .manual,
                                    outcome: .running, sessionID: sessionID, taskRunID: taskRunID, detail: nil, readAt: nil)
            runs.insert(run, at: 0)
            return run
        }
    }

    /// The session's running automation run ends with a report, as the server settles it after the turn.
    func settle(sessionID: String, now: Date) {
        lock.withLock {
            for index in runs.indices where runs[index].sessionID == sessionID && runs[index].outcome == .running {
                runs[index].outcome = .reported
                runs[index].finishedAt = now
            }
        }
    }
}

extension FixtureWorkspace: AutomationsService {
    public func automationList() async throws -> AutomationList? { automationState.list }

    public func automationDetail(id: String) async throws -> AutomationDetail { try automationState.detail(id) }

    public func setAutomationEnabled(id: String, _ enabled: Bool) async throws -> Automation {
        try await Task.sleep(for: .milliseconds(300))
        return try automationState.setEnabled(id, enabled, now: now())
    }

    /// Starts a turn with the scheduled prompt in the session the automation continues.
    public func runAutomationNow(id: String) async throws -> AutomationRun {
        let automation = try automationState.automation(id)
        guard !automation.completed, let sessionID = automation.sessionID else { throw ServiceError.refused("Could not update the automation.") }
        let runtime = conversationBroadcast(sessionID).value.runtime
        try await send(sessionID: sessionID, prompt: AutomationCapture.scheduledPrompt(automation.prompt), runtime: runtime, imageIDs: [])
        let turn = conversationBroadcast(sessionID).value.entries.last?.runID ?? ""
        return automationState.startManualRun(id, taskRunID: turn, sessionID: sessionID, now: now())
    }

    public func markAutomationRead(id: String) async throws -> Automation { try automationState.markRead(id, now: now()) }
}
