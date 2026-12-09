import ChroAPI
import Foundation
import Testing
@testable import ChroDomain

/// Port of automations/domain/__tests__/automation-contract.test.ts.
struct AutomationContractTests {
    typealias F = AutomationFixture

    private func expectError(_ path: String, _ body: () throws -> Void) {
        #expect {
            try body()
        } throws: { error in
            (error as? AutomationContractError)?.path == path
        }
    }

    @Test func readsEveryScheduleKind() throws {
        #expect(try AutomationContract.schedule(.object(["kind": "interval", "minutes": 30])) == .interval(minutes: 30))
        #expect(try AutomationContract.schedule(.object(["kind": "daily", "time": "02:00"])) == .daily(TimeOfDay(hour: 2, minute: 0)))
        #expect(try AutomationContract.schedule(.object(["kind": "weekdays", "time": "09:00"])) == .weekdays(TimeOfDay(hour: 9, minute: 0)))
        #expect(try AutomationContract.schedule(.object(["kind": "weekly", "weekday": 1, "time": "10:00"]))
            == .weekly(weekday: 1, TimeOfDay(hour: 10, minute: 0)))
        #expect(try AutomationContract.schedule(.object(["kind": "once", "at": "2026-11-27T09:00:00Z"])) == .once(at: F.date("2026-11-27T09:00:00Z")))
        #expect(try AutomationContract.schedule(.object(["kind": "custom", "rrule": "FREQ=HOURLY"])) == .custom(rrule: "FREQ=HOURLY"))
    }

    @Test func rejectsAnUnknownKindABadTimeAndAnOutOfRangeWeekday() {
        expectError("schedule.kind") { _ = try AutomationContract.schedule(.object(["kind": "monthly"])) }
        expectError("schedule.time") { _ = try AutomationContract.schedule(.object(["kind": "daily", "time": "9:00"])) }
        expectError("schedule.weekday") { _ = try AutomationContract.schedule(.object(["kind": "weekly", "weekday": 7, "time": "10:00"])) }
    }

    @Test func readsTheContractShape() throws {
        let parsed = try AutomationContract.automation(F.wire())
        #expect(parsed == F.automation(agent: AutomationAgent(agent: .codex, model: "gpt-6.1-sol", effort: .medium)))
    }

    @Test func fillsAnOmittedProfileOverrideWithNil() throws {
        let parsed = try AutomationContract.automation(F.wire(["executor_profile": .object(["executor": "HERMES"])]))
        #expect(parsed.agent == AutomationAgent(agent: .hermes, model: nil, effort: nil))
    }

    @Test func acceptsANullProfileANullLastRunAndAMissingOptionalString() throws {
        guard case .object(var raw) = F.wire(["executor_profile": .null, "last_run": .null]) else { return }
        raw["precheck_command"] = nil
        let parsed = try AutomationContract.automation(.object(raw))
        #expect(parsed.agent == nil)
        #expect(parsed.lastRun == nil)
        #expect(parsed.precheckCommand == nil)
    }

    @Test func namesTheFieldThatDrifted() {
        expectError("automation.notify") { _ = try AutomationContract.automation(F.wire(["notify": "sometimes"])) }
        expectError("automation.last_run.outcome") {
            _ = try AutomationContract.automation(F.wire(["last_run": F.wireRun(["outcome": "ok"])]))
        }
        expectError("automation.timezone") { _ = try AutomationContract.automation(F.wire(["timezone": "Mars/Olympus"])) }
        expectError("automation.next_run_at") { _ = try AutomationContract.automation(F.wire(["next_run_at": "soon"])) }
    }

    @Test func parsesTheListWithItsQuietSessions() throws {
        let list = try AutomationContract.list(.object(["automations": .array([F.wire()]), "quiet_session_ids": .array(["task-2"]),
                                                        "session_runs": .array([])]))
        #expect(list.automations.count == 1)
        #expect(list.quietSessionIDs == ["task-2"])
    }

    @Test func locatesABadItemByIndex() {
        expectError("response.automations[1].id") {
            _ = try AutomationContract.list(.object(["automations": .array([F.wire(), .object(["id": 1])]), "quiet_session_ids": .array([]),
                                                     "session_runs": .array([])]))
        }
        expectError("response.quiet_session_ids") {
            _ = try AutomationContract.list(.object(["automations": .array([]), "quiet_session_ids": .array([1]), "session_runs": .array([])]))
        }
        expectError("response.session_runs") {
            _ = try AutomationContract.list(.object(["automations": .array([]), "quiet_session_ids": .array([])]))
        }
    }

    @Test func parsesTheDetailWithItsRuns() throws {
        let detail = try AutomationContract.detail(.object(["automation": F.wire(), "runs": .array([F.wireRun(), F.wireRun(["id": "run-0"])])]))
        #expect(detail.runs.map(\.id) == ["run-1", "run-0"])
    }

    @Test func parsesTheAnswersOfTheActions() throws {
        #expect(try AutomationContract.run(F.wireRun(["trigger": "manual", "outcome": "running", "finished_at": .null])).trigger == .manual)
        #expect(try AutomationContract.automation(F.wire(["enabled": false])).enabled == false)
    }
}
