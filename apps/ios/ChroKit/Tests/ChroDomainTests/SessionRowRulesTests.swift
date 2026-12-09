import Foundation
import Testing
@testable import ChroDomain

/// Ports of task-read-state.ts (leading marker) and session-subline.ts.
struct SessionRowRulesTests {
    let updated = Date(timeIntervalSince1970: 1_800_000_000)

    func fields(running: Bool = false, status: String = "completed", worktreeDeleted: Bool = false) -> MarkerFields {
        MarkerFields(isRunning: running, status: status, worktreeDeleted: worktreeDeleted, updatedAt: updated)
    }

    @Test func runningSessionsShowNoMarker() {
        #expect(StatusMarker.derive(fields(running: true), lastViewedAt: nil) == nil)
    }

    @Test func cleanedWorktreeWinsOverReadState() {
        #expect(StatusMarker.derive(fields(worktreeDeleted: true), lastViewedAt: nil) == .cleaned)
    }

    @Test func onlyTerminalStatusesCanBeUnread() {
        #expect(StatusMarker.derive(fields(status: "in_progress"), lastViewedAt: nil) == nil)
        #expect(StatusMarker.derive(fields(status: "cancelled"), lastViewedAt: nil) == nil)
    }

    @Test func unreadCompletedAndFailed() {
        #expect(StatusMarker.derive(fields(status: "completed"), lastViewedAt: nil) == .completedUnread)
        #expect(StatusMarker.derive(fields(status: "failed"), lastViewedAt: updated.addingTimeInterval(-1)) == .failedUnread)
    }

    @Test func viewingAtOrAfterTheUpdateClearsTheMarker() {
        #expect(StatusMarker.derive(fields(), lastViewedAt: updated) == nil)
        #expect(StatusMarker.derive(fields(), lastViewedAt: updated.addingTimeInterval(5)) == nil)
    }

    /// task-read-state.test.ts "deriveTaskStatusDot for a quiet session".
    @Test func aQuietSessionReadsAnUnviewedResultAsViewed() {
        #expect(StatusMarker.derive(fields(status: "completed"), lastViewedAt: nil, quiet: true) == nil)
        #expect(StatusMarker.derive(fields(status: "failed"), lastViewedAt: nil, quiet: true) == nil)
    }

    @Test func aQuietSessionStillMarksAReclaimedWorktree() {
        #expect(StatusMarker.derive(fields(worktreeDeleted: true), lastViewedAt: nil, quiet: true) == .cleaned)
    }

    // MARK: Leading marker (session-leading-marker.tsx)

    @Test func aScheduledSessionShowsTheClockInEitherModeWithItsBadge() {
        #expect(LeadingMarker.resolve(.completedUnread, icon: "bug", scheduled: true, showsIcons: true) == .clock(badge: .completed))
        #expect(LeadingMarker.resolve(nil, icon: nil, scheduled: true, showsIcons: false) == .clock(badge: nil))
        #expect(LeadingMarker.resolve(.failedUnread, icon: nil, scheduled: true, showsIcons: false) == .clock(badge: .failed))
    }

    @Test func withIconsOnASessionShowsItsIconOrTheDefault() {
        #expect(LeadingMarker.resolve(nil, icon: "rocket", scheduled: false, showsIcons: true) == .icon("rocket", badge: nil))
        #expect(LeadingMarker.resolve(.failedUnread, icon: nil, scheduled: false, showsIcons: true) == .icon("chat", badge: .failed))
        #expect(LeadingMarker.resolve(nil, icon: "not-an-icon", scheduled: false, showsIcons: true) == .icon("chat", badge: nil))
    }

    @Test func withIconsOffOrAReclaimedWorktreeItIsTheStatusMark() {
        #expect(LeadingMarker.resolve(.completedUnread, icon: "rocket", scheduled: false, showsIcons: false) == .status(.completedUnread))
        #expect(LeadingMarker.resolve(.cleaned, icon: "rocket", scheduled: true, showsIcons: true) == .status(.cleaned))
        #expect(LeadingMarker.resolve(nil, icon: nil, scheduled: false, showsIcons: false) == .status(nil))
    }

    /// The canonical server's titling list and every bundled drawing stay aligned.
    @Test func theIconSetMatchesTheServerAndBundledAssets() throws {
        let ios = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appending(path: "../../..").standardizedFileURL
        let source = ios.appending(path: "../../crates/executors/src/session_title.rs").standardizedFileURL
        let text = try String(contentsOf: source, encoding: .utf8)
        let start = try #require(text.range(of: "pub const TASK_ICONS:"))
        let end = try #require(text.range(of: "];", range: start.upperBound..<text.endIndex))
        let matches = try NSRegularExpression(pattern: #""([a-z]+)""#).matches(in: text, range: NSRange(start.upperBound..<end.lowerBound, in: text))
        let names = matches.compactMap { Range($0.range(at: 1), in: text).map { String(text[$0]) } }
        #expect(names == SessionIcon.names)
        let paths = try JSONDecoder().decode([String: String].self, from: Data(contentsOf: ios.appending(path: "scripts/assets/session-icons.json")))
        #expect(Set(paths.keys) == Set(names))
        for name in names {
            let svg = ios.appending(path: "ChroMobile/Resources/Assets.xcassets/SessionIcon/\(name).imageset/\(name).svg")
            let drawing = try #require(paths[name])
            #expect(try String(contentsOf: svg, encoding: .utf8).contains("<path d=\"\(drawing)\""))
        }
        #expect(SessionIcon.fallback == "chat")
    }

    func input(note: String? = nil, summary: String? = nil, forkedFrom: String? = nil, delegatedFrom: String? = nil) -> SublineInput {
        SublineInput(note: note, summary: summary, forkedFromTitle: forkedFrom, delegatedFromTitle: delegatedFrom)
    }

    @Test func runningNoteBeatsSummary() {
        #expect(Subline.derive(input(note: "running tests", summary: "done"), isRunning: true, showProject: false, projectName: nil, nestedUnderDelegator: false) == .note("running tests"))
        #expect(Subline.derive(input(note: "running tests", summary: "done"), isRunning: false, showProject: false, projectName: nil, nestedUnderDelegator: false) == .summary("done"))
    }

    @Test func provenanceThenProject() {
        #expect(Subline.derive(input(forkedFrom: "A"), isRunning: false, showProject: true, projectName: "p", nestedUnderDelegator: false) == .forked("A"))
        #expect(Subline.derive(input(delegatedFrom: "B"), isRunning: false, showProject: true, projectName: "p", nestedUnderDelegator: true) == .project("p"))
        #expect(Subline.derive(input(delegatedFrom: "B"), isRunning: false, showProject: false, projectName: nil, nestedUnderDelegator: false) == .delegated("B"))
        #expect(Subline.derive(input(), isRunning: false, showProject: false, projectName: "p", nestedUnderDelegator: false) == nil)
    }

    @Test func displayedTextUsesTheDesktopStrings() {
        #expect(Subline.forked("A").text == "Continued from A")
        #expect(Subline.delegated("B").text == "Delegated from B")
        #expect(Subline.project("p").text == "p")
    }
}
