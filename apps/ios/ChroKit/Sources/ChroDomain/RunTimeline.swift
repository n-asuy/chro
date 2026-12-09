import Foundation

/// One request and everything after it, as the conversation groups entries.
public struct TimelineTurn: Equatable, Sendable {
    /// The turn's own key (its first entry's id).
    public var key: String
    /// The task run the turn belongs to.
    public var runID: String
    /// What was asked; nil when the turn has no request of its own.
    public var request: String?
    /// When it was asked, if known.
    public var at: Date?

    public init(key: String, runID: String, request: String?, at: Date?) {
        self.key = key
        self.runID = runID
        self.request = request
        self.at = at
    }
}

/// The part of a folded run that is in the conversation; no turns for a skipped run.
public struct QuietRun<Turn> {
    public var run: AutomationRun
    public var turns: [Turn]
}

extension QuietRun: Equatable where Turn: Equatable {}

public enum TimelineBlock<Turn> {
    /// Turns of one run, or a person's; `hideRequest` when the request repeats the one shown above.
    case turns(key: String, run: AutomationRun?, hideRequest: Bool, turns: [Turn])
    /// Runs with nothing to say, folded into one row.
    case quiet(key: String, runs: [QuietRun<Turn>])
    /// A run that failed before it could start a turn.
    case failed(key: String, run: AutomationRun)

    public var key: String {
        switch self {
        case .turns(let key, _, _, _), .quiet(let key, _), .failed(let key, _): key
        }
    }
}

extension TimelineBlock: Equatable where Turn: Equatable {}

/// How an automation's runs divide the conversation of the session they ran
/// in (run-timeline.ts): a divider before each run, runs with nothing to say
/// folded into one row, and a row for a run that failed before it could start a turn.
public enum RunTimeline {
    /// The runs that belong in a session's conversation, oldest first. A run that
    /// never reached a session belongs to the session the automation keeps; with
    /// a new session per run it belongs to none.
    public static func sessionRuns(_ automation: Automation, runs: [AutomationRun], sessionID: String) -> [AutomationRun] {
        let keepsThisSession = automation.reuseSession && automation.sessionID == sessionID
        return runs.filter { run in run.sessionID.map { $0 == sessionID } ?? keepsThisSession }.reversed()
    }

    /// - Parameter keepOpen: runs watched as they ran: these stay where they are
    ///   when they turn out quiet, so nothing folds away under the reader.
    public static func arrange<Turn>(_ turns: [Turn], describe: (Turn) -> TimelineTurn, runs: [AutomationRun],
                                     keepOpen: Set<String>) -> [TimelineBlock<Turn>] {
        var byTurn: [String: AutomationRun] = [:]
        for run in runs { if let taskRunID = run.taskRunID { byTurn[taskRunID] = run } }
        let turnless = runs.filter { $0.taskRunID == nil && $0.outcome != .running }
        var blocks: [TimelineBlock<Turn>] = []
        var shownRequest: String?
        var next = 0
        var started = false

        func pushQuiet(_ entry: QuietRun<Turn>) {
            if case .quiet(let key, var folded)? = blocks.last {
                folded.append(entry)
                blocks[blocks.count - 1] = .quiet(key: key, runs: folded)
            } else {
                blocks.append(.quiet(key: "quiet:\(entry.run.id)", runs: [entry]))
            }
        }
        func pushTurnless(_ run: AutomationRun) {
            if run.outcome.isQuiet { pushQuiet(QuietRun(run: run, turns: [])) } else { blocks.append(.failed(key: "failed:\(run.id)", run: run)) }
        }
        /// When a run that has no turn came to nothing.
        func settledAt(_ run: AutomationRun) -> Date { run.finishedAt ?? run.scheduledFor }

        var index = 0
        while index < turns.count {
            let first = describe(turns[index])
            var ofRun: [Turn] = []
            while index < turns.count, describe(turns[index]).runID == first.runID {
                ofRun.append(turns[index])
                index += 1
            }
            let run = byTurn[first.runID]

            if let at = run?.startedAt ?? first.at {
                while next < turnless.count, settledAt(turnless[next]) <= at {
                    // Before the first loaded turn lies history that is not loaded.
                    if started { pushTurnless(turnless[next]) }
                    next += 1
                }
            }
            started = true

            if let run, run.outcome.isQuiet, !keepOpen.contains(run.id) {
                pushQuiet(QuietRun(run: run, turns: ofRun))
                continue
            }
            let request = first.request.map { PromptContent.parse($0).text.trimmingCharacters(in: .whitespacesAndNewlines) }
            let hideRequest = run != nil && request.map { !$0.isEmpty && $0 == shownRequest } == true
            if run != nil, let request, !request.isEmpty { shownRequest = request }
            blocks.append(.turns(key: first.key, run: run, hideRequest: hideRequest, turns: ofRun))
        }
        if started { for run in turnless[next...] { pushTurnless(run) } }
        return blocks
    }
}
