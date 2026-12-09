import ChroAPI
import Foundation

/// The automations contract between the desktop's chro-server and its apps
/// (`docs/20261129_automations-design.md` §11, automation-contract.ts). Keys
/// are snake_case, times RFC 3339 in UTC.
///
/// Responses are parsed, not decoded leniently: a server that drifts from the
/// contract fails at the boundary with the path of the field
/// (`AutomationContractError`) instead of rendering a wrong row.

/// "HH:MM", 24-hour, in the automation's timezone.
public struct TimeOfDay: Equatable, Hashable, Sendable {
    public var hour: Int
    public var minute: Int

    public init(hour: Int, minute: Int) {
        self.hour = hour
        self.minute = minute
    }

    /// `^([01]\d|2[0-3]):[0-5]\d$`
    public init?(_ text: String) {
        let parts = text.split(separator: ":", omittingEmptySubsequences: false)
        guard parts.count == 2, parts[0].count == 2, parts[1].count == 2,
              parts.allSatisfy({ $0.allSatisfy(\.isASCII) && $0.allSatisfy(\.isNumber) }),
              let hour = Int(parts[0]), let minute = Int(parts[1]), (0...23).contains(hour), (0...59).contains(minute)
        else { return nil }
        self.init(hour: hour, minute: minute)
    }

    /// "09:00" reads "9:00".
    public var label: String { "\(hour):\(String(format: "%02d", minute))" }
}

public enum AutomationSchedule: Equatable, Hashable, Sendable {
    case interval(minutes: Int)
    case daily(TimeOfDay)
    case weekdays(TimeOfDay)
    /// 0 is Sunday.
    case weekly(weekday: Int, TimeOfDay)
    case once(at: Date)
    case custom(rrule: String)
}

/// When a run's result is delivered to the inbox.
public enum AutomationNotify: String, CaseIterable, Sendable {
    case reported, always, failed, never
}

/// The agent an automation runs with; nil on the automation runs the app's default.
public struct AutomationAgent: Equatable, Hashable, Sendable {
    public var agent: AgentKind
    /// The model's value (`gpt-6.1-sol`), not its label.
    public var model: String?
    public var effort: Effort?

    public init(agent: AgentKind, model: String? = nil, effort: Effort? = nil) {
        self.agent = agent
        self.model = model
        self.effort = effort
    }
}

public struct AutomationRun: Identifiable, Equatable, Hashable, Sendable {
    public enum Trigger: String, CaseIterable, Sendable { case schedule, manual }

    public enum Outcome: String, CaseIterable, Sendable {
        case running, reported, failed
        case noReport = "no_report"
        case skippedPrecheck = "skipped_precheck"
        case skippedMissed = "skipped_missed"
        case skippedOverlap = "skipped_overlap"

        /// Nothing to say: the run stays out of the inbox and folds in the conversation.
        public var isQuiet: Bool {
            switch self {
            case .noReport, .skippedPrecheck, .skippedMissed, .skippedOverlap: true
            case .running, .reported, .failed: false
            }
        }
    }

    public var id: String
    public var automationID: String
    public var scheduledFor: Date
    public var startedAt: Date?
    public var finishedAt: Date?
    public var trigger: Trigger
    public var outcome: Outcome
    /// None for a run that never reached a session (skipped, or failed on the way).
    public var sessionID: String?
    /// The session's task run the turn is; none before the turn started.
    public var taskRunID: String?
    public var detail: String?
    public var readAt: Date?

    public init(id: String, automationID: String, scheduledFor: Date, startedAt: Date?, finishedAt: Date?, trigger: Trigger, outcome: Outcome,
                sessionID: String?, taskRunID: String?, detail: String?, readAt: Date?) {
        self.id = id
        self.automationID = automationID
        self.scheduledFor = scheduledFor
        self.startedAt = startedAt
        self.finishedAt = finishedAt
        self.trigger = trigger
        self.outcome = outcome
        self.sessionID = sessionID
        self.taskRunID = taskRunID
        self.detail = detail
        self.readAt = readAt
    }
}

public struct Automation: Identifiable, Equatable, Hashable, Sendable {
    public var id: String
    public var projectID: String
    public var projectName: String
    public var name: String
    public var prompt: String
    public var schedule: AutomationSchedule
    public var timezone: TimeZone
    public var agent: AutomationAgent?
    public var useWorktree: Bool
    public var reuseSession: Bool
    /// The session every run continues; nil when each run starts a new one.
    public var sessionID: String?
    public var precheckCommand: String?
    public var precheckTimeoutSecs: Int
    public var notify: AutomationNotify
    public var missedRunGraceMinutes: Int
    public var enabled: Bool
    /// A one-off automation after its run.
    public var completed: Bool
    public var nextRunAt: Date?
    public var createdAt: Date
    public var updatedAt: Date
    public var lastRun: AutomationRun?
    public var unread: Bool
    /// Every session this automation has run in.
    public var sessionIDs: [String]

    public init(id: String, projectID: String, projectName: String, name: String, prompt: String, schedule: AutomationSchedule,
                timezone: TimeZone, agent: AutomationAgent?, useWorktree: Bool, reuseSession: Bool, sessionID: String?,
                precheckCommand: String?, precheckTimeoutSecs: Int, notify: AutomationNotify, missedRunGraceMinutes: Int,
                enabled: Bool, completed: Bool, nextRunAt: Date?, createdAt: Date, updatedAt: Date, lastRun: AutomationRun?,
                unread: Bool, sessionIDs: [String]) {
        self.id = id
        self.projectID = projectID
        self.projectName = projectName
        self.name = name
        self.prompt = prompt
        self.schedule = schedule
        self.timezone = timezone
        self.agent = agent
        self.useWorktree = useWorktree
        self.reuseSession = reuseSession
        self.sessionID = sessionID
        self.precheckCommand = precheckCommand
        self.precheckTimeoutSecs = precheckTimeoutSecs
        self.notify = notify
        self.missedRunGraceMinutes = missedRunGraceMinutes
        self.enabled = enabled
        self.completed = completed
        self.nextRunAt = nextRunAt
        self.createdAt = createdAt
        self.updatedAt = updatedAt
        self.lastRun = lastRun
        self.unread = unread
        self.sessionIDs = sessionIDs
    }
}

/// `GET /rpc/automations`.
public struct AutomationList: Equatable, Sendable {
    public var automations: [Automation]
    /// Sessions whose last run is not delivered to the inbox: read for the UI.
    public var quietSessionIDs: [String]
    /// The latest run of each session an automation ran in.
    public var sessionRuns: [AutomationRun]

    public init(automations: [Automation] = [], quietSessionIDs: [String] = [], sessionRuns: [AutomationRun] = []) {
        self.automations = automations
        self.quietSessionIDs = quietSessionIDs
        self.sessionRuns = sessionRuns
    }
}

/// `GET /rpc/automations/:id`.
public struct AutomationDetail: Equatable, Sendable {
    public var automation: Automation
    /// Newest first, at most 50.
    public var runs: [AutomationRun]

    public init(automation: Automation, runs: [AutomationRun]) {
        self.automation = automation
        self.runs = runs
    }
}

public struct AutomationContractError: Error, Equatable, CustomStringConvertible {
    public var path: String
    public var expected: String

    public var description: String { "Automation contract: \(path) should be \(expected)" }
}

/// The parsers of automation-contract.ts, over the response's JSON.
public enum AutomationContract {
    private typealias Fields = [String: JSONValue]

    public static func list(_ value: JSONValue) throws -> AutomationList {
        let json = try object(value, "response")
        let automations = try array(json, "automations", "response")
        let sessionRuns = try array(json, "session_runs", "response")
        return AutomationList(
            automations: try automations.enumerated().map { try automation($1, path: "response.automations[\($0)]") },
            quietSessionIDs: try strings(json, "quiet_session_ids", "response"),
            sessionRuns: try sessionRuns.enumerated().map { try run($1, path: "response.session_runs[\($0)]") }
        )
    }

    public static func detail(_ value: JSONValue) throws -> AutomationDetail {
        let json = try object(value, "response")
        let runs = try array(json, "runs", "response")
        return AutomationDetail(automation: try automation(json["automation"] ?? .null, path: "response.automation"),
                                runs: try runs.enumerated().map { try run($1, path: "response.runs[\($0)]") })
    }

    public static func automation(_ value: JSONValue, path: String = "automation") throws -> Automation {
        let json = try object(value, path)
        // Arguments are read in order, so the first field that drifted is the one named.
        return Automation(
            id: try string(json, "id", path),
            projectID: try string(json, "project_id", path),
            projectName: try string(json, "project_name", path),
            name: try string(json, "name", path),
            prompt: try string(json, "prompt", path),
            schedule: try schedule(json["schedule"] ?? .null, path: "\(path).schedule"),
            timezone: try zone(json, "timezone", path),
            agent: try agent(json["executor_profile"], path: "\(path).executor_profile"),
            useWorktree: try bool(json, "use_worktree", path),
            reuseSession: try bool(json, "reuse_session", path),
            sessionID: try optionalString(json, "session_id", path),
            precheckCommand: try optionalString(json, "precheck_command", path),
            precheckTimeoutSecs: try integer(json, "precheck_timeout_secs", path),
            notify: try oneOf(json, "notify", path),
            missedRunGraceMinutes: try integer(json, "missed_run_grace_minutes", path),
            enabled: try bool(json, "enabled", path),
            completed: try bool(json, "completed", path),
            nextRunAt: try optionalDate(json, "next_run_at", path),
            createdAt: try date(json, "created_at", path),
            updatedAt: try date(json, "updated_at", path),
            lastRun: try json["last_run"].flatMap { $0 == .null ? nil : try run($0, path: "\(path).last_run") },
            unread: try bool(json, "unread", path),
            sessionIDs: try strings(json, "session_ids", path)
        )
    }

    public static func run(_ value: JSONValue, path: String = "run") throws -> AutomationRun {
        let json = try object(value, path)
        return AutomationRun(
            id: try string(json, "id", path),
            automationID: try string(json, "automation_id", path),
            scheduledFor: try date(json, "scheduled_for", path),
            startedAt: try optionalDate(json, "started_at", path),
            finishedAt: try optionalDate(json, "finished_at", path),
            trigger: try oneOf(json, "trigger", path),
            outcome: try oneOf(json, "outcome", path),
            sessionID: try optionalString(json, "session_id", path),
            taskRunID: try optionalString(json, "task_run_id", path),
            detail: try optionalString(json, "detail", path),
            readAt: try optionalDate(json, "read_at", path)
        )
    }

    public static func schedule(_ value: JSONValue, path: String = "schedule") throws -> AutomationSchedule {
        let json = try object(value, path)
        let kinds = ["interval", "daily", "weekdays", "weekly", "once", "custom"]
        guard case .string(let kind)? = json["kind"], kinds.contains(kind) else {
            throw AutomationContractError(path: "\(path).kind", expected: "one of \(kinds.joined(separator: " | "))")
        }
        switch kind {
        case "interval": return .interval(minutes: try integer(json, "minutes", path))
        case "daily": return .daily(try time(json, path))
        case "weekdays": return .weekdays(try time(json, path))
        case "weekly":
            let weekday = try integer(json, "weekday", path)
            guard (0...6).contains(weekday) else { throw AutomationContractError(path: "\(path).weekday", expected: "0..6") }
            return .weekly(weekday: weekday, try time(json, path))
        case "once": return .once(at: try date(json, "at", path))
        default: return .custom(rrule: try string(json, "rrule", path))
        }
    }

    private static func agent(_ value: JSONValue?, path: String) throws -> AutomationAgent? {
        guard let value, value != .null else { return nil }
        let json = try object(value, path)
        let agent = AgentKind(rawValue: try string(json, "executor", path))
        _ = try optionalString(json, "variant", path)
        if let speed = try optionalString(json, "speed", path), !["standard", "fast"].contains(speed) {
            throw AutomationContractError(path: "\(path).speed", expected: "a known value")
        }
        let effort = try optionalString(json, "reasoning_effort", path).map { raw in
            guard let effort = Effort(rawValue: raw) else { throw AutomationContractError(path: "\(path).reasoning_effort", expected: "a known value") }
            return effort
        }
        return AutomationAgent(agent: agent, model: try optionalString(json, "model", path), effort: effort)
    }

    // MARK: Fields

    private static func object(_ value: JSONValue, _ path: String) throws -> Fields {
        guard case .object(let fields) = value else { throw AutomationContractError(path: path, expected: "an object") }
        return fields
    }

    private static func array(_ json: Fields, _ key: String, _ path: String) throws -> [JSONValue] {
        guard case .array(let items)? = json[key] else { throw AutomationContractError(path: "\(path).\(key)", expected: "an array") }
        return items
    }

    private static func string(_ json: Fields, _ key: String, _ path: String) throws -> String {
        guard case .string(let value)? = json[key] else { throw AutomationContractError(path: "\(path).\(key)", expected: "a string") }
        return value
    }

    private static func optionalString(_ json: Fields, _ key: String, _ path: String) throws -> String? {
        switch json[key] {
        case nil, .null?: return nil
        case .string(let value)?: return value
        default: throw AutomationContractError(path: "\(path).\(key)", expected: "a string or null")
        }
    }

    private static func strings(_ json: Fields, _ key: String, _ path: String) throws -> [String] {
        guard case .array(let items)? = json[key] else { throw AutomationContractError(path: "\(path).\(key)", expected: "a string array") }
        return try items.map { item in
            guard case .string(let value) = item else { throw AutomationContractError(path: "\(path).\(key)", expected: "a string array") }
            return value
        }
    }

    private static func bool(_ json: Fields, _ key: String, _ path: String) throws -> Bool {
        guard case .bool(let value)? = json[key] else { throw AutomationContractError(path: "\(path).\(key)", expected: "a boolean") }
        return value
    }

    private static func integer(_ json: Fields, _ key: String, _ path: String) throws -> Int {
        guard case .number(let value)? = json[key], value.isFinite, value == value.rounded(), abs(value) < 1e15 else {
            throw AutomationContractError(path: "\(path).\(key)", expected: "an integer")
        }
        return Int(value)
    }

    private static func date(_ json: Fields, _ key: String, _ path: String) throws -> Date {
        guard let date = RFC3339.parse(try string(json, key, path)) else {
            throw AutomationContractError(path: "\(path).\(key)", expected: "an RFC 3339 time")
        }
        return date
    }

    private static func optionalDate(_ json: Fields, _ key: String, _ path: String) throws -> Date? {
        guard let text = try optionalString(json, key, path) else { return nil }
        guard let date = RFC3339.parse(text) else { throw AutomationContractError(path: "\(path).\(key)", expected: "an RFC 3339 time or null") }
        return date
    }

    private static func zone(_ json: Fields, _ key: String, _ path: String) throws -> TimeZone {
        guard let zone = TimeZone(identifier: try string(json, key, path)) else {
            throw AutomationContractError(path: "\(path).\(key)", expected: "an IANA timezone")
        }
        return zone
    }

    private static func time(_ json: Fields, _ path: String) throws -> TimeOfDay {
        guard let time = TimeOfDay(try string(json, "time", path)) else { throw AutomationContractError(path: "\(path).time", expected: "\"HH:MM\"") }
        return time
    }

    private static func oneOf<T: RawRepresentable & CaseIterable>(_ json: Fields, _ key: String, _ path: String) throws -> T where T.RawValue == String {
        guard case .string(let raw)? = json[key], let value = T(rawValue: raw) else {
            throw AutomationContractError(path: "\(path).\(key)", expected: "one of \(T.allCases.map(\.rawValue).joined(separator: " | "))")
        }
        return value
    }
}
