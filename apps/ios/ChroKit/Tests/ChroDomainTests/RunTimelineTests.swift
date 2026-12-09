import Foundation
import Testing
@testable import ChroDomain

/// Port of automations/domain/__tests__/run-timeline.test.ts.
struct RunTimelineTests {
    typealias F = AutomationFixture

    private static func at(_ hour: Int) -> String { String(format: "2026-11-29T%02d:00:00Z", hour) }

    private func turn(_ runID: String, _ hour: Int, request: String? = "Check deps.") -> TimelineTurn {
        TimelineTurn(key: "\(runID):0", runID: runID, request: request, at: F.date(Self.at(hour)))
    }

    private func ran(_ id: String, _ hour: Int, _ outcome: AutomationRun.Outcome = .reported) -> AutomationRun {
        F.run(id: id, scheduledFor: Self.at(hour), startedAt: Self.at(hour), finishedAt: Self.at(hour), outcome: outcome, taskRunID: "turn-\(id)")
    }

    private func without(_ id: String, _ hour: Int, _ outcome: AutomationRun.Outcome) -> AutomationRun {
        F.run(id: id, scheduledFor: Self.at(hour), startedAt: Self.at(hour), finishedAt: Self.at(hour), outcome: outcome, sessionID: nil, taskRunID: nil)
    }

    /// Blocks as short strings: what the reader sees, in order.
    private func arrange(_ turns: [TimelineTurn], _ runs: [AutomationRun], keepOpen: Set<String> = []) -> [String] {
        RunTimeline.arrange(turns, describe: { $0 }, runs: runs, keepOpen: keepOpen).map { block in
            switch block {
            case .turns(_, let run, let hideRequest, _): "\(run?.id ?? "person")\(hideRequest ? "-" : "")"
            case .quiet(_, let runs): "quiet(\(runs.map(\.run.id).joined(separator: ",")))"
            case .failed(_, let run): "failed(\(run.id))"
            }
        }
    }

    @Test func leavesAConversationWithoutRunsAsItIs() {
        #expect(arrange([turn("x", 1), turn("y", 2)], []) == ["person", "person"])
    }

    @Test func showsARepeatedRequestOnceAndAgainWhenItWasEdited() {
        #expect(arrange([turn("turn-a", 1, request: "<context>\nhow to report\n</context>\n\nCheck."), turn("turn-b", 2, request: "Check."),
                         turn("turn-c", 3, request: "Check twice.")],
                        [ran("a", 1), ran("b", 2), ran("c", 3)]) == ["a", "b-", "c"])
    }

    @Test func neverHidesWhatAPersonAsked() {
        #expect(arrange([turn("turn-a", 1, request: "Check."), turn("x", 2, request: "Check.")], [ran("a", 1)]) == ["a", "person"])
    }

    @Test func foldsConsecutiveQuietRunsWithOrWithoutATurn() {
        #expect(arrange([turn("turn-a", 1), turn("turn-b", 2), turn("turn-d", 4), turn("turn-e", 5)],
                        [ran("a", 1), ran("b", 2, .noReport), without("c", 3, .skippedPrecheck), ran("d", 4, .noReport), ran("e", 5)])
            == ["a", "quiet(b,c,d)", "e-"])
    }

    @Test func keepsTheRequestVisibleWhenOnlyAFoldedRunCarriedIt() {
        #expect(arrange([turn("turn-a", 1), turn("turn-b", 2)], [ran("a", 1, .noReport), ran("b", 2)]) == ["quiet(a)", "b"])
    }

    @Test func doesNotFoldARunTheReaderWatched() {
        #expect(arrange([turn("turn-a", 1)], [ran("a", 1, .noReport)], keepOpen: ["a"]) == ["a"])
    }

    @Test func placesRunsWithoutATurnByTimeAmongAPersonsTurnsToo() {
        #expect(arrange([turn("turn-a", 1), turn("x", 3)], [ran("a", 1), without("b", 2, .failed), without("c", 4, .skippedMissed)])
            == ["a", "failed(b)", "person", "quiet(c)"])
    }

    @Test func leavesOutWhatHappenedBeforeTheLoadedHistory() {
        #expect(arrange([turn("turn-b", 5)], [without("a", 1, .failed), ran("b", 5)]) == ["b"])
        #expect(arrange([], [without("a", 1, .failed)]) == [])
    }

    @Test func leavesOutARunThatHasNotStartedItsTurnYet() {
        #expect(arrange([turn("turn-a", 1)], [ran("a", 1), without("b", 2, .running)]) == ["a"])
    }

    @Test func keepsThePartsOfOneRunTogether() {
        let blocks = RunTimeline.arrange([TimelineTurn(key: "turn-a:0", runID: "turn-a", request: nil, at: nil),
                                          TimelineTurn(key: "turn-a:1", runID: "turn-a", request: "Check.", at: F.date(Self.at(1)))],
                                         describe: { $0 }, runs: [ran("a", 1)], keepOpen: [])
        #expect(blocks.count == 1)
    }

    @Test func keysEachBlockStably() {
        let blocks = RunTimeline.arrange([turn("turn-a", 1), turn("turn-b", 2), turn("x", 3)],
                                         describe: { $0 }, runs: [ran("a", 1), ran("b", 2, .noReport), without("c", 4, .failed)], keepOpen: [])
        #expect(blocks.map(\.key) == ["turn-a:0", "quiet:b", "x:0", "failed:c"])
    }

    // MARK: sessionTimelineRuns

    let mine = F.run(id: "mine", sessionID: "task-1")
    let other = F.run(id: "other", sessionID: "task-2")

    @Test func takesThisSessionsRunsOldestFirstWithThoseThatReachedNone() {
        let skipped = without("skipped", 1, .skippedMissed)
        #expect(RunTimeline.sessionRuns(F.automation(), runs: [mine, other, skipped], sessionID: "task-1").map(\.id) == ["skipped", "mine"])
    }

    @Test func takesOnlyItsOwnRunsWhenEveryRunStartsANewSession() {
        let skipped = without("skipped", 1, .skippedMissed)
        #expect(RunTimeline.sessionRuns(F.automation(reuseSession: false, sessionID: nil), runs: [mine, skipped], sessionID: "task-1").map(\.id)
            == ["mine"])
    }
}

/// Port of automations/domain/__tests__/automation-read.test.ts.
struct AutomationReadTests {
    typealias F = AutomationFixture
    let unread = F.automation(unread: true)
    let report = F.run(finishedAt: "2026-11-29T00:03:00Z", sessionID: "s1")

    @Test func marksAReportReadOnceItsSessionWasViewedAfterIt() {
        #expect(AutomationReads.toMarkRead([unread], sessionRuns: [report], viewedAt: ["s1": F.date("2026-11-29T00:04:00Z")])
            == [AutomationReads.Read(automationID: "auto-1", key: "auto-1:run-1")])
    }

    @Test func doesSoEvenWhenTheLatestOccurrenceWasASkip() {
        let skipped = F.automation(lastRun: F.run(id: "skip", outcome: .skippedMissed, sessionID: nil), unread: true)
        #expect(AutomationReads.toMarkRead([skipped], sessionRuns: [report], viewedAt: ["s1": F.date("2026-11-29T00:04:00Z")]).count == 1)
    }

    @Test func waitsWhileASessionWithAReportIsUnseen() {
        #expect(AutomationReads.toMarkRead([unread], sessionRuns: [report], viewedAt: ["s1": F.date("2026-11-29T00:02:00Z")]).isEmpty)
        let other = F.run(id: "run-2", sessionID: "s2")
        #expect(AutomationReads.toMarkRead([unread], sessionRuns: [report, other], viewedAt: ["s1": F.date("2026-12-01T00:00:00Z")]).isEmpty)
    }

    @Test func leavesReadAutomationsAndRunningRunsAlone() {
        let viewed = ["s1": F.date("2026-12-01T00:00:00Z")]
        #expect(AutomationReads.toMarkRead([F.automation(unread: false)], sessionRuns: [report], viewedAt: viewed).isEmpty)
        #expect(AutomationReads.toMarkRead([unread], sessionRuns: [F.run(sessionID: "s1", readAt: "2026-11-30T00:00:00Z")], viewedAt: viewed).isEmpty)
        #expect(AutomationReads.toMarkRead([unread], sessionRuns: [F.run(outcome: .running, sessionID: "s1")], viewedAt: viewed).isEmpty)
    }
}

/// automation-list.ts: which automation a session belongs to and its latest run.
struct AutomationIndexTests {
    typealias F = AutomationFixture

    @Test func ownsTheSessionItContinuesAndEverySessionItRanIn() {
        let continuing = F.automation(id: "a", sessionID: "keep", sessionIDs: ["old", "keep"])
        let fresh = F.automation(id: "b", reuseSession: false, sessionID: nil, sessionIDs: ["s1", "s2"])
        let index = AutomationIndex(AutomationList(automations: [continuing, fresh], quietSessionIDs: ["s2"],
                                                   sessionRuns: [F.run(id: "r1", sessionID: "s1"), F.run(id: "r2", sessionID: "s2")]))
        #expect(index.automation(forSession: "keep")?.id == "a")
        #expect(index.automation(forSession: "old")?.id == "a")
        #expect(index.automation(forSession: "s2")?.id == "b")
        #expect(index.automation(forSession: "elsewhere") == nil)
        #expect(index.latestRun(forSession: "s1")?.id == "r1")
        #expect(index.isQuiet("s2") && !index.isQuiet("s1"))
    }
}
