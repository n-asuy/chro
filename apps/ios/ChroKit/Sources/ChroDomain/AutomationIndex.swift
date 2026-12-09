import Foundation

/// The automation list as the session list, header and conversation ask it:
/// whose is this session, is it quiet, what was its latest run
/// (automations-store.ts `derive`, automation-list.ts).
public struct AutomationIndex: Equatable, Sendable {
    public private(set) var list: AutomationList
    private var bySession: [String: Automation] = [:]
    private var runBySession: [String: AutomationRun] = [:]
    private var quiet: Set<String>

    public init(_ list: AutomationList = AutomationList()) {
        self.list = list
        quiet = Set(list.quietSessionIDs)
        // A session an automation continues and every session it ran in are its own.
        for automation in list.automations {
            for id in automation.sessionIDs + [automation.sessionID].compactMap({ $0 }) { bySession[id] = automation }
        }
        for run in list.sessionRuns { if let sessionID = run.sessionID { runBySession[sessionID] = run } }
    }

    public var automations: [Automation] { list.automations }
    public func automation(forSession id: String) -> Automation? { bySession[id] }
    public func automation(id: String) -> Automation? { list.automations.first { $0.id == id } }
    /// The session's latest automation run.
    public func latestRun(forSession id: String) -> AutomationRun? { runBySession[id] }
    /// The session's last run stays out of the inbox, so it reads as viewed.
    public func isQuiet(_ sessionID: String) -> Bool { quiet.contains(sessionID) }
}

/// Handing the server the user's reads (automation-read.ts).
public enum AutomationReads {
    public struct Read: Equatable, Sendable {
        public var automationID: String
        /// Names the runs, so each set of reads is sent once.
        public var key: String
    }

    /// The unread automations whose reports the user has since seen: every
    /// session they have an unread run in was viewed after that run finished.
    public static func toMarkRead(_ automations: [Automation], sessionRuns: [AutomationRun], viewedAt: [String: Date]) -> [Read] {
        automations.compactMap { automation in
            guard automation.unread else { return nil }
            let pending = sessionRuns.filter { $0.automationID == automation.id && $0.readAt == nil && $0.outcome != .running }
            guard !pending.isEmpty else { return nil }
            let seen = pending.allSatisfy { run in
                guard let viewed = run.sessionID.flatMap({ viewedAt[$0] }) else { return false }
                return viewed >= run.finishedAt ?? run.startedAt ?? run.scheduledFor
            }
            guard seen else { return nil }
            return Read(automationID: automation.id, key: "\(automation.id):\(pending.map(\.id).sorted().joined(separator: ","))")
        }
    }
}
