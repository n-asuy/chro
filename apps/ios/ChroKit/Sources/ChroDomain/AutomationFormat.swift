import Foundation

/// Wall-clock fields of an instant in a timezone; `weekday` 0 is Sunday.
public struct ZonedParts: Equatable, Sendable {
    public var year: Int
    public var month: Int
    public var day: Int
    public var hour: Int
    public var minute: Int
    public var weekday: Int
}

/// Labels for schedules, run times and results (automation-format.ts and the
/// chip label of automation-list.ts), with the desktop's English strings.
///
/// Every time is shown in the automation's own timezone: "Weekdays 9:00" and
/// "Next Mon 9:00" agree even when the phone's zone differs.
public enum AutomationFormat {
    private static let weekdayNames = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]
    /// A run's start this far past its time is worth naming.
    private static let lateAfter: TimeInterval = 2 * 60

    public static func zonedParts(_ date: Date, _ timezone: TimeZone) -> ZonedParts {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timezone
        let fields = calendar.dateComponents([.year, .month, .day, .hour, .minute, .weekday], from: date)
        return ZonedParts(year: fields.year ?? 0, month: fields.month ?? 0, day: fields.day ?? 0, hour: fields.hour ?? 0,
                          minute: fields.minute ?? 0, weekday: (fields.weekday ?? 1) - 1)
    }

    /// Calendar days from `from` to `to`, both read in `timezone`.
    public static func calendarDaysBetween(_ from: Date, _ to: Date, _ timezone: TimeZone) -> Int {
        var utc = Calendar(identifier: .gregorian)
        utc.timeZone = TimeZone(identifier: "UTC")!
        func day(_ date: Date) -> Date {
            let parts = zonedParts(date, timezone)
            return utc.date(from: DateComponents(year: parts.year, month: parts.month, day: parts.day)) ?? date
        }
        return Int((day(to).timeIntervalSince(day(from)) / 86_400).rounded())
    }

    public static func weekdayName(_ weekday: Int) -> String { weekdayNames[((weekday % 7) + 7) % 7] }

    /// The timezone's human name ("Japan Standard Time"), else its identifier.
    public static func timezoneLabel(_ timezone: TimeZone) -> String {
        timezone.localizedName(for: .generic, locale: Locale(identifier: "en_US")) ?? timezone.identifier
    }

    private static func clock(_ parts: ZonedParts) -> String { "\(parts.hour):\(String(format: "%02d", parts.minute))" }
    private static func monthDay(_ parts: ZonedParts) -> String { "\(parts.month)/\(parts.day)" }

    // MARK: Schedules

    /// The schedule in a few words: "Weekdays 9:00", "Every 30 min", "Once".
    public static func scheduleLabel(_ schedule: AutomationSchedule) -> String {
        switch schedule {
        case .interval(let minutes):
            minutes >= 60 && minutes % 60 == 0 ? "Every \(minutes / 60) h" : "Every \(minutes) min"
        case .daily(let time): "Daily \(time.label)"
        case .weekdays(let time): "Weekdays \(time.label)"
        case .weekly(let weekday, let time): "Every \(weekdayName(weekday)) \(time.label)"
        case .once: "Once"
        case .custom: "Custom"
        }
    }

    /// The schedule with what the short label leaves out: its zone, a one-off's time, the rule.
    public static func scheduleDetailLabel(_ schedule: AutomationSchedule, timezone: TimeZone) -> String {
        switch schedule {
        case .interval: scheduleLabel(schedule)
        case .once(let at): "Once, \(fullRunTime(at, timezone: timezone))"
        case .custom(let rrule): "\(rrule) (\(timezoneLabel(timezone)))"
        default: "\(scheduleLabel(schedule)) (\(timezoneLabel(timezone)))"
        }
    }

    // MARK: Run times

    /// "Today 9:00", "Tomorrow 2:00", "Mon 9:00" within the week, "12/8 9:00" beyond it.
    public static func relativeRunTime(_ date: Date, now: Date, timezone: TimeZone) -> String {
        let parts = zonedParts(date, timezone)
        let days = calendarDaysBetween(now, date, timezone)
        let time = clock(parts)
        switch days {
        case 0: return "Today \(time)"
        case 1: return "Tomorrow \(time)"
        case -1: return "Yesterday \(time)"
        case 2..<7: return "\(weekdayName(parts.weekday)) \(time)"
        default: return "\(monthDay(parts)) \(time)"
        }
    }

    /// A run time with its date: "Tue 12/1 9:00".
    public static func fullRunTime(_ date: Date, timezone: TimeZone) -> String {
        let parts = zonedParts(date, timezone)
        return "\(weekdayName(parts.weekday)) \(monthDay(parts)) \(clock(parts))"
    }

    /// "Today 9:00", "Yesterday 9:00", else the full date.
    private static func namedRunTime(_ date: Date, now: Date, timezone: TimeZone) -> String {
        let days = calendarDaysBetween(now, date, timezone)
        return days == 0 || days == -1 ? relativeRunTime(date, now: now, timezone: timezone) : fullRunTime(date, timezone: timezone)
    }

    /// The line above a run in the conversation: "Tue 11/24 9:00", "Today 9:00 · ran at 9:42", "Yesterday 9:00 · Failed".
    public static func runDividerLabel(_ run: AutomationRun, now: Date, timezone: TimeZone) -> String {
        var parts = [namedRunTime(run.scheduledFor, now: now, timezone: timezone)]
        if run.trigger == .manual {
            parts.append("manual")
        } else if let started = run.startedAt, started.timeIntervalSince(run.scheduledFor) >= lateAfter {
            let sameDay = calendarDaysBetween(run.scheduledFor, started, timezone) == 0
            parts.append("ran at \(sameDay ? clock(zonedParts(started, timezone)) : namedRunTime(started, now: now, timezone: timezone))")
        }
        if run.outcome == .failed || run.outcome == .running { parts.append(outcomeLabel(run.outcome)) }
        return parts.joined(separator: " · ")
    }

    /// The time a row of folded runs covers: "Yesterday 9:00", "Wed 11/25 – Sat 11/28", "Wed 11/25 9:00 – 12:00".
    public static func runRangeLabel(_ runs: [AutomationRun], now: Date, timezone: TimeZone) -> String {
        guard let first = runs.first?.scheduledFor, let last = runs.last?.scheduledFor else { return "" }
        if runs.count < 2 { return namedRunTime(first, now: now, timezone: timezone) }
        func day(_ date: Date) -> String {
            let parts = zonedParts(date, timezone)
            return "\(weekdayName(parts.weekday)) \(monthDay(parts))"
        }
        let (from, to) = (day(first), day(last))
        if from != to { return "\(from) – \(to)" }
        return "\(namedRunTime(first, now: now, timezone: timezone)) – \(clock(zonedParts(last, timezone)))"
    }

    private static let quietPhrases: [(AutomationRun.Outcome, String)] = [
        (.noReport, "with nothing to report"),
        (.skippedPrecheck, "skipped by the check"),
        (.skippedMissed, "missed"),
        (.skippedOverlap, "skipped, still running"),
    ]

    /// What folded runs came to: "2 with nothing to report · 1 skipped by the check".
    public static func quietRunsLabel(_ runs: [AutomationRun]) -> String {
        quietPhrases.compactMap { outcome, phrase in
            let count = runs.filter { $0.outcome == outcome }.count
            return count > 0 ? "\(count) \(phrase)" : nil
        }.joined(separator: " · ")
    }

    /// A run that failed before it could ask the agent anything: "Thu 11/26 9:00 failed: <why>".
    public static func failedRunLabel(_ run: AutomationRun, now: Date, timezone: TimeZone) -> String {
        let label = "\(runRangeLabel([run], now: now, timezone: timezone)) failed"
        return run.detail.map { "\(label): \($0)" } ?? label
    }

    // MARK: Results and settings

    public static func outcomeLabel(_ outcome: AutomationRun.Outcome) -> String {
        switch outcome {
        case .running: "Running"
        case .reported: "Reported"
        case .noReport: "Nothing to report"
        case .failed: "Failed"
        case .skippedPrecheck, .skippedMissed, .skippedOverlap: "Skipped"
        }
    }

    public static func notifyLabel(_ notify: AutomationNotify) -> String {
        switch notify {
        case .reported: "When there is a report"
        case .always: "Every run"
        case .failed: "Only when it fails"
        case .never: "Never"
        }
    }

    /// "Codex · GPT-6.1 Sol · Medium": the agent, then the overrides it carries (use-automation-labels.ts).
    public static func agentDetail(_ agent: AutomationAgent?, models: [ModelOption]) -> String {
        guard let agent else { return "Default agent" }
        let model = agent.model.map { value in models.first { $0.agent == agent.agent && $0.value == value }?.label ?? value }
        return [agent.agent.displayName, model, agent.effort?.label].compactMap { $0 }.joined(separator: " · ")
    }

    /// The session header chip: "Weekdays 9:00 · Next Mon 9:00", paused, or done.
    public static func scheduleChipLabel(_ automation: Automation, now: Date) -> String {
        let schedule = scheduleLabel(automation.schedule)
        if automation.completed { return "\(schedule) · Done" }
        guard automation.enabled, let next = automation.nextRunAt else { return "\(schedule) · Paused" }
        return "\(schedule) · Next \(relativeRunTime(next, now: now, timezone: automation.timezone))"
    }

    /// The chip's "Next run" row: the full time, or why there is none.
    public static func nextRunDetail(_ automation: Automation) -> String {
        if let next = automation.nextRunAt { return fullRunTime(next, timezone: automation.timezone) }
        return automation.completed ? "Completed" : "Paused"
    }
}
