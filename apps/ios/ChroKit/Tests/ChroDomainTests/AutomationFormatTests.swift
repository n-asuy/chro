import Foundation
import Testing
@testable import ChroDomain

/// Port of automations/domain/__tests__/automation-format.test.ts and the chip
/// label of automation-list.test.ts, with the English dictionary (the app is English-only).
struct AutomationFormatTests {
    typealias F = AutomationFixture
    /// Sunday 2026-11-29 10:00 in Tokyo.
    let now = F.date("2026-11-29T01:00:00Z")
    let tokyo = F.tokyo
    let newYork = TimeZone(identifier: "America/New_York")!

    private func time(_ text: String) -> TimeOfDay { TimeOfDay(text)! }

    @Test func readsTheWallClockOfTheGivenZone() {
        #expect(AutomationFormat.zonedParts(now, tokyo) == ZonedParts(year: 2026, month: 11, day: 29, hour: 10, minute: 0, weekday: 0))
        let there = AutomationFormat.zonedParts(now, newYork)
        #expect(there.day == 28 && there.hour == 20 && there.weekday == 6)
    }

    @Test func labelsEveryPreset() {
        #expect(AutomationFormat.scheduleLabel(.weekdays(time("09:00"))) == "Weekdays 9:00")
        #expect(AutomationFormat.scheduleLabel(.daily(time("02:00"))) == "Daily 2:00")
        #expect(AutomationFormat.scheduleLabel(.weekly(weekday: 1, time("10:00"))) == "Every Mon 10:00")
        #expect(AutomationFormat.scheduleLabel(.weekly(weekday: 0, time("18:30"))) == "Every Sun 18:30")
        #expect(AutomationFormat.scheduleLabel(.interval(minutes: 30)) == "Every 30 min")
        #expect(AutomationFormat.scheduleLabel(.interval(minutes: 90)) == "Every 90 min")
        #expect(AutomationFormat.scheduleLabel(.interval(minutes: 120)) == "Every 2 h")
        #expect(AutomationFormat.scheduleLabel(.once(at: F.date("2026-11-27T09:00:00Z"))) == "Once")
        #expect(AutomationFormat.scheduleLabel(.custom(rrule: "FREQ=HOURLY")) == "Custom")
    }

    @Test func dropsTheLeadingZeroOfTheHourOnly() {
        #expect(time("09:05").label == "9:05")
        #expect(time("00:00").label == "0:00")
        #expect(time("23:59").label == "23:59")
        #expect(TimeOfDay("9:00") == nil)
        #expect(TimeOfDay("24:00") == nil)
    }

    @Test func addsTheTimezoneToATimeOfDaySchedule() {
        let zone = AutomationFormat.timezoneLabel(tokyo)
        #expect(zone == "Japan Standard Time")
        #expect(AutomationFormat.scheduleDetailLabel(.weekdays(time("09:00")), timezone: tokyo) == "Weekdays 9:00 (\(zone))")
    }

    @Test func spellsOutAOneOffRunAndACustomRule() {
        #expect(AutomationFormat.scheduleDetailLabel(.once(at: F.date("2026-12-01T00:00:00Z")), timezone: tokyo) == "Once, Tue 12/1 9:00")
        #expect(AutomationFormat.scheduleDetailLabel(.custom(rrule: "FREQ=HOURLY"), timezone: tokyo)
            == "FREQ=HOURLY (\(AutomationFormat.timezoneLabel(tokyo)))")
        #expect(AutomationFormat.scheduleDetailLabel(.interval(minutes: 30), timezone: tokyo) == "Every 30 min")
    }

    @Test func namesTodayTomorrowAndYesterday() {
        #expect(AutomationFormat.relativeRunTime(F.date("2026-11-29T05:00:00Z"), now: now, timezone: tokyo) == "Today 14:00")
        #expect(AutomationFormat.relativeRunTime(F.date("2026-11-30T00:00:00Z"), now: now, timezone: tokyo) == "Tomorrow 9:00")
        #expect(AutomationFormat.relativeRunTime(F.date("2026-11-28T00:00:00Z"), now: now, timezone: tokyo) == "Yesterday 9:00")
    }

    @Test func usesTheWeekdayWithinTheWeekAndTheDateBeyondIt() {
        #expect(AutomationFormat.relativeRunTime(F.date("2026-12-01T00:00:00Z"), now: now, timezone: tokyo) == "Tue 9:00")
        #expect(AutomationFormat.relativeRunTime(F.date("2026-12-08T00:00:00Z"), now: now, timezone: tokyo) == "12/8 9:00")
        #expect(AutomationFormat.relativeRunTime(F.date("2026-11-17T01:00:00Z"), now: now, timezone: tokyo) == "11/17 10:00")
    }

    @Test func readsDaysInTheAutomationsZoneNotTheMachines() {
        // `now` is 11/28 20:00 in New York; 2026-11-30 00:00 UTC is 11/29 19:00 there.
        #expect(AutomationFormat.relativeRunTime(F.date("2026-11-30T00:00:00Z"), now: now, timezone: newYork) == "Tomorrow 19:00")
    }

    @Test func formatsAFullRunTime() {
        #expect(AutomationFormat.fullRunTime(F.date("2026-12-01T00:00:00Z"), timezone: tokyo) == "Tue 12/1 9:00")
    }

    @Test func labelsOutcomesAndNotify() {
        #expect(AutomationFormat.outcomeLabel(.reported) == "Reported")
        #expect(AutomationFormat.outcomeLabel(.noReport) == "Nothing to report")
        #expect(AutomationFormat.outcomeLabel(.skippedOverlap) == "Skipped")
        #expect(AutomationFormat.outcomeLabel(.failed) == "Failed")
        #expect(AutomationFormat.notifyLabel(.reported) == "When there is a report")
        #expect(AutomationFormat.notifyLabel(.never) == "Never")
    }

    // MARK: The conversation's run labels

    /// Sunday 12:00 in Tokyo.
    let noon = F.date("2026-11-29T03:00:00Z")

    private func at(_ scheduled: String, startedAt: String? = nil, trigger: AutomationRun.Trigger = .schedule,
                    outcome: AutomationRun.Outcome = .reported) -> AutomationRun {
        F.run(scheduledFor: scheduled, startedAt: startedAt ?? scheduled, trigger: trigger, outcome: outcome)
    }

    @Test func namesARunByItsDayAndByItsDateBeyondYesterday() {
        #expect(AutomationFormat.runDividerLabel(at("2026-11-29T00:00:00Z"), now: noon, timezone: tokyo) == "Today 9:00")
        #expect(AutomationFormat.runDividerLabel(at("2026-11-24T00:00:00Z"), now: noon, timezone: tokyo) == "Tue 11/24 9:00")
    }

    @Test func saysWhenARunStartedLateWasAskedForOrFailed() {
        #expect(AutomationFormat.runDividerLabel(at("2026-11-29T00:00:00Z", startedAt: "2026-11-29T00:42:10Z"), now: noon, timezone: tokyo)
            == "Today 9:00 · ran at 9:42")
        #expect(AutomationFormat.runDividerLabel(at("2026-11-28T14:30:00Z", startedAt: "2026-11-28T22:00:00Z"), now: noon, timezone: tokyo)
            == "Yesterday 23:30 · ran at Today 7:00")
        #expect(AutomationFormat.runDividerLabel(at("2026-11-29T00:00:00Z", trigger: .manual), now: noon, timezone: tokyo) == "Today 9:00 · manual")
        #expect(AutomationFormat.runDividerLabel(at("2026-11-28T00:00:00Z", outcome: .failed), now: noon, timezone: tokyo) == "Yesterday 9:00 · Failed")
        #expect(AutomationFormat.runDividerLabel(at("2026-11-29T00:00:00Z", startedAt: "2026-11-29T00:01:00Z", outcome: .running), now: noon, timezone: tokyo)
            == "Today 9:00 · Running")
    }

    @Test func namesTheSpanOfFoldedRuns() {
        let first = at("2026-11-25T00:00:00Z")
        #expect(AutomationFormat.runRangeLabel([first], now: noon, timezone: tokyo) == "Wed 11/25 9:00")
        #expect(AutomationFormat.runRangeLabel([first, at("2026-11-28T00:00:00Z")], now: noon, timezone: tokyo) == "Wed 11/25 – Sat 11/28")
        #expect(AutomationFormat.runRangeLabel([first, at("2026-11-25T03:00:00Z")], now: noon, timezone: tokyo) == "Wed 11/25 9:00 – 12:00")
    }

    @Test func countsFoldedRunsByWhatTheyCameTo() {
        let runs = [F.run(outcome: .noReport), F.run(outcome: .skippedPrecheck), F.run(outcome: .noReport)]
        #expect(AutomationFormat.quietRunsLabel(runs) == "2 with nothing to report · 1 skipped by the check")
        #expect(AutomationFormat.quietRunsLabel([F.run(outcome: .skippedMissed), F.run(outcome: .skippedOverlap)]) == "1 missed · 1 skipped, still running")
    }

    @Test func labelsTheScheduleChip() {
        #expect(AutomationFormat.scheduleChipLabel(F.automation(), now: now) == "Weekdays 9:00 · Next Tomorrow 9:00")
        #expect(AutomationFormat.scheduleChipLabel(F.automation(enabled: false, nextRunAt: nil), now: now) == "Weekdays 9:00 · Paused")
        #expect(AutomationFormat.scheduleChipLabel(F.automation(schedule: .once(at: F.date("2026-11-27T09:00:00Z")), completed: true, nextRunAt: nil),
                                                   now: now) == "Once · Done")
    }

    @Test func describesTheAgentWithItsOverrides() {
        let models = [ModelOption(label: "GPT-6.1 Sol", value: "gpt-6.1-sol", agent: .codex, description: "", efforts: Effort.lowToUltra, supportsFastSpeed: false)]
        #expect(AutomationFormat.agentDetail(nil, models: models) == "Default agent")
        #expect(AutomationFormat.agentDetail(AutomationAgent(agent: .codex, model: "gpt-6.1-sol", effort: .medium), models: models) == "Codex · GPT-6.1 Sol · Medium")
        #expect(AutomationFormat.agentDetail(AutomationAgent(agent: .claudeCode, model: "opus-next"), models: models) == "Claude Code · opus-next")
    }
}
