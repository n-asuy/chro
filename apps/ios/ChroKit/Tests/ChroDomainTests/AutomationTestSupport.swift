import ChroAPI
import Foundation
@testable import ChroDomain

/// Builders shared by the automation tests (automations/domain/__tests__/test-support.ts).
enum AutomationFixture {
    static let tokyo = TimeZone(identifier: "Asia/Tokyo")!

    static func date(_ text: String) -> Date { RFC3339.parse(text)! }

    static func run(id: String = "run-1", automationID: String = "auto-1", scheduledFor: String = "2026-11-29T00:00:00Z",
                    startedAt: String? = "2026-11-29T00:00:05Z", finishedAt: String? = "2026-11-29T00:03:00Z",
                    trigger: AutomationRun.Trigger = .schedule, outcome: AutomationRun.Outcome = .reported,
                    sessionID: String? = "task-1", taskRunID: String? = "task-run-1", detail: String? = nil, readAt: String? = nil) -> AutomationRun {
        AutomationRun(id: id, automationID: automationID, scheduledFor: date(scheduledFor), startedAt: startedAt.map(date),
                      finishedAt: finishedAt.map(date), trigger: trigger, outcome: outcome, sessionID: sessionID, taskRunID: taskRunID,
                      detail: detail, readAt: readAt.map(date))
    }

    static func automation(id: String = "auto-1", schedule: AutomationSchedule = .weekdays(TimeOfDay(hour: 9, minute: 0)),
                           agent: AutomationAgent? = AutomationAgent(agent: .codex), reuseSession: Bool = true,
                           sessionID: String? = "task-1", precheckCommand: String? = nil, notify: AutomationNotify = .reported,
                           enabled: Bool = true, completed: Bool = false, nextRunAt: String? = "2026-11-30T00:00:00Z",
                           lastRun: AutomationRun? = run(), unread: Bool = true, sessionIDs: [String] = ["task-1"]) -> Automation {
        Automation(id: id, projectID: "project-1", projectName: "chro-orig", name: "Dependency check",
                   prompt: "List dependencies with security fixes.", schedule: schedule, timezone: tokyo, agent: agent,
                   useWorktree: true, reuseSession: reuseSession, sessionID: sessionID, precheckCommand: precheckCommand,
                   precheckTimeoutSecs: 60, notify: notify, missedRunGraceMinutes: 720, enabled: enabled, completed: completed,
                   nextRunAt: nextRunAt.map(date), createdAt: date("2026-11-20T00:00:00Z"), updatedAt: date("2026-11-29T00:03:00Z"),
                   lastRun: lastRun, unread: unread, sessionIDs: sessionIDs)
    }

    /// The automation as the server sends it (crates/runtime `AutomationView`).
    static func wire(_ overrides: [String: JSONValue] = [:]) -> JSONValue {
        var fields: [String: JSONValue] = [
            "id": "auto-1", "project_id": "project-1", "project_name": "chro-orig", "name": "Dependency check",
            "prompt": "List dependencies with security fixes.",
            "schedule": .object(["kind": "weekdays", "time": "09:00"]), "timezone": "Asia/Tokyo",
            "executor_profile": .object(["executor": "CODEX", "variant": .null, "model": "gpt-6.1-sol", "reasoning_effort": "medium", "speed": .null]),
            "use_worktree": true, "reuse_session": true, "session_id": "task-1", "precheck_command": .null,
            "precheck_timeout_secs": 60, "notify": "reported", "missed_run_grace_minutes": 720, "enabled": true, "completed": false,
            "next_run_at": "2026-11-30T00:00:00Z", "created_at": "2026-11-20T00:00:00Z", "updated_at": "2026-11-29T00:03:00Z",
            "last_run": wireRun(), "unread": true, "session_ids": .array(["task-1"]),
        ]
        fields.merge(overrides) { $1 }
        return .object(fields)
    }

    static func wireRun(_ overrides: [String: JSONValue] = [:]) -> JSONValue {
        var fields: [String: JSONValue] = [
            "id": "run-1", "automation_id": "auto-1", "scheduled_for": "2026-11-29T00:00:00Z", "started_at": "2026-11-29T00:00:05Z",
            "finished_at": "2026-11-29T00:03:00Z", "trigger": "schedule", "outcome": "reported", "session_id": "task-1",
            "task_run_id": "task-run-1", "detail": .null, "read_at": .null,
        ]
        fields.merge(overrides) { $1 }
        return .object(fields)
    }
}

extension JSONValue: ExpressibleByStringLiteral, ExpressibleByBooleanLiteral, ExpressibleByIntegerLiteral {
    public init(stringLiteral value: String) { self = .string(value) }
    public init(booleanLiteral value: Bool) { self = .bool(value) }
    public init(integerLiteral value: Int) { self = .number(Double(value)) }
}
