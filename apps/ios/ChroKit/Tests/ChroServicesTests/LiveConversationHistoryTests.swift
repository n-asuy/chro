import ChroAPI
import ChroDomain
import Foundation
import Testing
@testable import ChroLink
@testable import ChroLinkTesting
@testable import ChroServices

/// Loading a conversation's history as the desktop does (use-conversation-history.ts):
/// a replay that did not end by itself is retried after 1 s and 3 s, then reported
/// with a Retry; an authoritative empty replay is the history; and nothing that was
/// loaded goes while a stream starts over.
@Suite(.timeLimit(.minutes(1)))
struct LiveConversationHistoryTests {
    static let task = LiveConversationTests.task
    private static let logs = "/streams/task-runs/:id/logs"
    let desktop = FakeDesktop()

    private static func patch(_ path: String, _ value: Any, op: String = "add") -> [String: Any] { ["op": op, "path": path, "value": value] }
    private static func patchMessage(_ ops: [[String: Any]]) -> [String: Any] { ["type": "json_patch", "payload": ops] }
    private static func entry(_ index: Int, _ text: String) -> String {
        FakeDesktop.text(["JsonPatch": [patch("/entries/\(index)", LiveConversationTests.entry("assistant_message", text))]])
    }

    private static let replayStarted = FakeDesktop.text(["replayStarted": true])
    private static let finished = FakeDesktop.text(["finished": true])
    private static let failure = FakeDesktop.text(["error": "database is locked"])
    private static let failed = ConversationHistory.failed("Couldn't load conversation history")

    private func key(_ run: String) -> String { FakeDesktop.streamKey(Self.logs, id: run) }

    /// A session of `count` finished runs, each with a prompt and a reply.
    private func seed(_ count: Int, active: String? = nil) {
        desktop.edit { d in
            d.projects = [FakeDesktop.project(LiveConversationTests.project, name: "inventory-service", path: "/Users/me/inventory-service")]
            d.tasks = [Self.task: FakeDesktop.task(Self.task, project: LiveConversationTests.project, title: "Restock")]
            var runs: [String: Any] = [:]
            var sessions: [String: Any] = [:]
            for index in 1...max(1, count) where count > 0 {
                let run = "r\(index)"
                runs[run] = LiveConversationTests.run(run, status: run == active ? "running" : "completed", at: index)
                sessions["s\(index)"] = ["id": "s\(index)", "task_run_id": run, "prompt": "prompt \(index)"]
                d.streamSnapshots[self.key(run)] = [Self.replayStarted, Self.entry(0, "turn \(index)")] + (run == active ? [] : [Self.finished])
            }
            d.streamSnapshots[FakeDesktop.streamKey("/streams/tasks/:task_id/runs", id: Self.task)] =
                [FakeDesktop.text(Self.patchMessage([Self.patch("/task_runs", runs, op: "replace")]))]
            d.streamSnapshots[FakeDesktop.streamKey("/streams/tasks/:task_id/sessions", id: Self.task)] =
                [FakeDesktop.text(Self.patchMessage([Self.patch("/task_sessions", sessions, op: "replace")]))]
        }
    }

    /// Everything one reader of the conversation was shown.
    private final class Reader: @unchecked Sendable {
        private let lock = NSLock()
        private var values: [SessionConversation] = []
        private var task: Task<Void, Never>?

        init(_ workspace: LiveWorkspace) {
            task = Task { [weak self] in
                for await value in workspace.conversation(sessionID: LiveConversationHistoryTests.task) {
                    guard let self else { return }
                    self.lock.withLock { self.values.append(value) }
                }
            }
        }

        var last: SessionConversation? { lock.withLock { values.last } }
        var all: [SessionConversation] { lock.withLock { values } }
        var texts: [String] { (last?.entries ?? []).compactMap { $0.kind.assistantContent ?? $0.kind.userContent } }
        var history: ConversationHistory? { last?.history }
        func close() async {
            task?.cancel()
            await task?.value
        }
    }

    /// Runs the retries out: the replays fail at once each time.
    private func giveUp(_ reader: Reader) async throws {
        for backoff in [Duration.seconds(1), .seconds(3)] {
            try await desktop.historyClock.waitForSleep(backoff)
            #expect(reader.history == .loading, "still retrying")
            desktop.historyClock.advance(by: backoff)
        }
        try await eventually("gave up") { reader.history == Self.failed }
    }

    // MARK: Failure and Retry

    @Test func aReplayThatFailsIsRetriedAfterOneAndThreeSecondsThenReported() async throws {
        seed(1)
        desktop.edit { $0.streamSnapshots[key("r1")] = [Self.replayStarted, Self.entry(0, "half"), Self.failure] }
        let reader = Reader(try desktop.phone().workspace)
        try await giveUp(reader)
        #expect(reader.last?.entries == [], "a partial replay is never the history")
        #expect(reader.last?.hasEarlierHistory == true, "what Retry loads")
        #expect(reader.last?.isLoaded == true, "the composer does not wait for the history")
        // No retry of its own after that.
        try await Task.sleep(for: .milliseconds(2300))
        #expect(desktop.subscriptions(Self.logs, id: "r1") == 0)
        #expect(reader.history == Self.failed)
    }

    @Test func retryLoadsTheHistory() async throws {
        seed(2)
        let good = desktop.streamSnapshots
        desktop.edit { d in for run in ["r1", "r2"] { d.streamSnapshots[key(run)] = [Self.failure] } }
        let phone = try desktop.phone()
        let reader = Reader(phone.workspace)
        // Both runs fail at once and wait out the same backoffs.
        for backoff in [Duration.seconds(1), .seconds(3)] {
            try await eventually("both wait") { desktop.historyClock.pending.filter { $0 == backoff }.count == 2 }
            desktop.historyClock.advance(by: backoff)
        }
        try await eventually("gave up") { reader.history == Self.failed }
        desktop.edit { $0.streamSnapshots = good }
        await phone.workspace.loadEarlierHistory(sessionID: Self.task)
        try await eventually("loaded") { reader.history == .loaded }
        #expect(reader.texts == ["prompt 1", "turn 1", "prompt 2", "turn 2"])
        #expect(reader.last?.hasEarlierHistory == false)
    }

    @Test func theFailureStaysOnScreenWhileRetryRuns() async throws {
        seed(1)
        desktop.edit { $0.streamSnapshots[key("r1")] = [Self.failure] }
        let phone = try desktop.phone()
        let reader = Reader(phone.workspace)
        try await giveUp(reader)
        let retried = Flag()
        let retry = Task {
            await phone.workspace.loadEarlierHistory(sessionID: Self.task)
            retried.set()
        }
        try await desktop.historyClock.waitForSleep(.seconds(1))
        #expect(reader.history == Self.failed, "the message stays, its button disabled")
        #expect(reader.last?.hasEarlierHistory == true)
        #expect(!retried.isSet, "the button is disabled until the retry is over")
        for backoff in [Duration.seconds(1), .seconds(3)] {
            try await desktop.historyClock.waitForSleep(backoff)
            desktop.historyClock.advance(by: backoff)
        }
        await retry.value
        #expect(reader.history == Self.failed)
    }

    private final class Flag: @unchecked Sendable {
        private let lock = NSLock()
        private var value = false
        func set() { lock.withLock { value = true } }
        var isSet: Bool { lock.withLock { value } }
    }

    @Test func aSilentReplayIsAnIncompleteOne() async throws {
        seed(1)
        desktop.edit { $0.streamSnapshots[key("r1")] = [Self.replayStarted, Self.entry(0, "half")] }
        let reader = Reader(try desktop.phone().workspace)
        for backoff in [Duration.seconds(1), .seconds(3)] {
            try await fallSilent(for: .seconds(30)) { desktop.historyClock.pending.contains(backoff) }
            #expect(reader.history != Self.failed)
            desktop.historyClock.advance(by: backoff)
        }
        try await fallSilent(for: .seconds(30)) { reader.history == Self.failed }
        #expect(reader.last?.entries == [])
    }

    /// Lets `limit` pass, again while messages that were still on their way moved it on, until `condition` holds.
    private func fallSilent(for limit: Duration, until condition: @escaping @Sendable () -> Bool) async throws {
        try await eventually("silence noticed") {
            if condition() { return true }
            if desktop.historyClock.pending.contains(limit) { desktop.historyClock.advance(by: limit) }
            return false
        }
    }

    /// The loaded turns show; the failed one waits under "Load earlier history".
    @Test func aFailedRunAmongLoadedOnesIsLoadedWithEarlierHistory() async throws {
        seed(3)
        let good = desktop.streamSnapshots
        desktop.edit { $0.streamSnapshots[key("r2")] = [Self.failure] }
        let phone = try desktop.phone()
        let reader = Reader(phone.workspace)
        for backoff in [Duration.seconds(1), .seconds(3)] {
            try await desktop.historyClock.waitForSleep(backoff)
            desktop.historyClock.advance(by: backoff)
        }
        try await eventually("gave up") { reader.history == Self.failed }
        #expect(reader.texts == ["prompt 1", "turn 1", "prompt 3", "turn 3"])
        #expect(reader.last?.hasEarlierHistory == true)
        desktop.edit { $0.streamSnapshots = good }
        await phone.workspace.loadEarlierHistory(sessionID: Self.task)
        try await eventually("loaded") { reader.history == .loaded && reader.last?.hasEarlierHistory == false }
        #expect(reader.texts == ["prompt 1", "turn 1", "prompt 2", "turn 2", "prompt 3", "turn 3"])
    }

    @Test func loadingEarlierHistoryLastsUntilItArrived() async throws {
        seed(5)
        let phone = try desktop.phone()
        let reader = Reader(phone.workspace)
        try await eventually("three") { reader.texts.count == 6 && reader.history == .loaded }
        #expect(reader.last?.hasEarlierHistory == true)
        await phone.workspace.loadEarlierHistory(sessionID: Self.task)
        try await eventually("five") { reader.texts.count == 10 }
        #expect(reader.last?.hasEarlierHistory == false)
        #expect(!reader.all.contains { $0.entries.count > 6 && $0.entries.first?.kind.userContent == nil }, "a turn arrives whole, under its prompt")
    }

    // MARK: Empty

    @Test func anEmptyReplayIsTheHistory() async throws {
        seed(1)
        desktop.edit { d in
            d.streamSnapshots[key("r1")] = [Self.replayStarted, Self.finished]
            d.streamSnapshots[FakeDesktop.streamKey("/streams/tasks/:task_id/sessions", id: Self.task)] =
                [FakeDesktop.text(Self.patchMessage([Self.patch("/task_sessions", [String: Any](), op: "replace")]))]
        }
        let reader = Reader(try desktop.phone().workspace)
        try await eventually("loaded") { reader.history == .loaded }
        #expect(reader.last?.entries == [])
        #expect(reader.last?.hasEarlierHistory == false)
        #expect(desktop.historyClock.pending.allSatisfy { $0 > .seconds(3) }, "nothing is retried")
    }

    /// A clean close ends a replay as `finished` does.
    @Test func aReplayTheServerEndsIsComplete() async throws {
        seed(1)
        desktop.edit { $0.streamSnapshots[key("r1")] = [Self.replayStarted, Self.entry(0, "turn 1")] }
        let reader = Reader(try desktop.phone().workspace)
        try await eventually("read") { desktop.subscriptions(Self.logs, id: "r1") == 1 }
        let responder = try #require(desktop.responders.last)
        let subscription = try #require(responder.subscriptions.first { $0.params["id"] == "r1" && $0.stream == Self.logs })
        try await responder.endSubscription(subscription.subscriptionId)
        try await eventually("loaded") { reader.history == .loaded }
        #expect(reader.texts == ["prompt 1", "turn 1"])
    }

    @Test func aReplayTheServerEndsWithAnErrorIsNot() async throws {
        seed(1)
        desktop.edit { $0.streamSnapshots[key("r1")] = [Self.replayStarted] }
        let reader = Reader(try desktop.phone().workspace)
        try await eventually("read") { desktop.subscriptions(Self.logs, id: "r1") == 1 }
        let responder = try #require(desktop.responders.last)
        let subscription = try #require(responder.subscriptions.first { $0.params["id"] == "r1" && $0.stream == Self.logs })
        try await responder.endSubscription(subscription.subscriptionId, error: ("internal", "boom"))
        try await desktop.historyClock.waitForSleep(.seconds(1))
        #expect(reader.history == .loading)
        #expect(reader.last?.entries == [])
    }

    @Test func aSessionWithoutRunsIsLoaded() async throws {
        seed(0)
        let reader = Reader(try desktop.phone().workspace)
        try await eventually("loaded") { reader.history == .loaded && reader.last?.isLoaded == true }
        #expect(reader.last?.entries == [])
    }

    // MARK: The runs and their prompts (json-patch-stream-registry.ts)

    @Test func aSessionWhoseRunsNeverAnswerSaysSoAfterFifteenSeconds() async throws {
        seed(1)
        let good = desktop.streamSnapshots
        desktop.edit { $0.streamSnapshots[FakeDesktop.streamKey("/streams/tasks/:task_id/runs", id: Self.task)] = [] }
        let reader = Reader(try desktop.phone().workspace)
        try await eventually("subscribed") { desktop.subscriptions("/streams/tasks/:task_id/runs", id: Self.task) == 1 }
        #expect(reader.history == .loading)
        try await fallSilent(for: .seconds(15)) { reader.history == .failed("Stream stalled: no data received") }
        #expect(reader.last?.hasEarlierHistory == false, "nothing for Retry to load: the stream itself is subscribed again")
        desktop.edit { $0.streamSnapshots = good }
        try await eventually("loaded") { reader.history == .loaded }
        #expect(reader.texts == ["prompt 1", "turn 1"])
    }

    @Test func theServersReasonIsShown() async throws {
        seed(1)
        desktop.edit { $0.streamSnapshots[FakeDesktop.streamKey("/streams/tasks/:task_id/runs", id: Self.task)] = [Self.failure] }
        let reader = Reader(try desktop.phone().workspace)
        try await eventually("said so") { reader.history == .failed("database is locked") }
    }

    @Test func aSubscriptionTheHostRefusesIsAFailedConnection() async throws {
        seed(1)
        desktop.edit { $0.streamSnapshots[FakeDesktop.streamKey("/streams/tasks/:task_id/runs", id: Self.task)] = [] }
        let reader = Reader(try desktop.phone().workspace)
        try await eventually("subscribed") { desktop.subscriptions("/streams/tasks/:task_id/runs", id: Self.task) == 1 }
        let responder = try #require(desktop.responders.last)
        let subscription = try #require(responder.subscriptions.first { $0.stream == "/streams/tasks/:task_id/runs" })
        try await responder.endSubscription(subscription.subscriptionId, error: ("not_found", "no such task"))
        try await eventually("said so") { reader.history == .failed("Connection failed") }
    }

    // MARK: Resubscribing

    /// The entries of every value `reader` was shown once it had `count` of them.
    private func neverBelow(_ count: Int, in reader: Reader) -> Bool {
        let shown = reader.all.drop { $0.entries.count < count }
        return shown.allSatisfy { $0.entries.count >= count }
    }

    @Test func aLinkDropKeepsWhatIsLoaded() async throws {
        seed(3, active: "r3")
        let phone = try desktop.phone()
        let reader = Reader(phone.workspace)
        try await eventually("loaded") { reader.texts.count == 6 && reader.history == .loaded }
        // The running run's replay is held back after the reconnect.
        desktop.edit { $0.streamSnapshots[key("r3")] = [Self.replayStarted] }
        try await desktop.dropLink()
        try await eventually("followed again") { desktop.subscriptions(Self.logs, id: "r3") == 1 }
        try await Task.sleep(for: .milliseconds(100))
        #expect(reader.texts.last == "turn 3")
        // The replay takes over, entry by entry, then new output follows.
        try await desktop.push(Self.logs, id: "r3", ["JsonPatch": [Self.patch("/entries/0", LiveConversationTests.entry("assistant_message", "turn 3, longer"))]])
        try await desktop.push(Self.logs, id: "r3", ["JsonPatch": [Self.patch("/entries/1", LiveConversationTests.entry("assistant_message", "and more"))]])
        try await eventually("replayed") { reader.texts.suffix(2) == ["turn 3, longer", "and more"] }
        #expect(neverBelow(6, in: reader))
        #expect(reader.history == .loaded)
        #expect(desktop.violations.isEmpty)
    }

    @Test func aLinkDropWhileLoadingIsNotAFailure() async throws {
        seed(1)
        desktop.edit { $0.streamSnapshots[key("r1")] = [Self.replayStarted, Self.entry(0, "half")] }
        let reader = Reader(try desktop.phone().workspace)
        try await eventually("reading") { desktop.subscriptions(Self.logs, id: "r1") == 1 }
        desktop.edit { $0.streamSnapshots[key("r1")] = [Self.replayStarted, Self.entry(0, "turn 1"), Self.finished] }
        try await desktop.dropLink()
        try await eventually("loaded") { reader.history == .loaded }
        #expect(reader.texts == ["prompt 1", "turn 1"])
    }

    @Test func reopeningKeepsTheTurnsUntilTheirReplaysAreComplete() async throws {
        seed(3)
        let phone = try desktop.phone()
        let first = Reader(phone.workspace)
        try await eventually("loaded") { first.texts.count == 6 && first.history == .loaded }
        await first.close()
        try await eventually("closed") { phone.workspace.conversations.retention[Self.task]?.isOpen == false }
        desktop.edit { d in for run in ["r1", "r2", "r3"] { d.streamSnapshots[key(run)] = [Self.replayStarted] } }
        let second = Reader(phone.workspace)
        try await eventually("replaying") { ["r1", "r2", "r3"].allSatisfy { desktop.subscriptions(Self.logs, id: $0) == 1 } }
        #expect(second.texts.count == 6)
        #expect(second.history == .loaded)
        #expect(second.last?.hasEarlierHistory == false)
        try await desktop.push(Self.logs, id: "r2", ["JsonPatch": [Self.patch("/entries/0", LiveConversationTests.entry("assistant_message", "turn 2 as stored"))]])
        try await Task.sleep(for: .milliseconds(50))
        #expect(second.texts.dropFirst(3).first == "turn 2", "not until its replay is complete")
        try await desktop.push(Self.logs, id: "r2", ["finished": true])
        try await eventually("replaced") { second.texts.count == 6 && second.texts.dropFirst(3).first == "turn 2 as stored" }
        #expect(second.all.allSatisfy { $0.entries.count == 6 })
    }

    /// shouldReplaceLiveEntriesWithReplay: neither an incomplete nor an empty replay erases what was shown.
    @Test func aReplayThatFailsOrIsEmptyLeavesTheTurnsThere() async throws {
        seed(2)
        let phone = try desktop.phone()
        let first = Reader(phone.workspace)
        try await eventually("loaded") { first.texts.count == 4 && first.history == .loaded }
        await first.close()
        try await eventually("closed") { phone.workspace.conversations.retention[Self.task]?.isOpen == false }
        desktop.edit { d in
            d.streamSnapshots[key("r1")] = [Self.failure]
            d.streamSnapshots[key("r2")] = [Self.replayStarted, Self.finished]
        }
        let second = Reader(phone.workspace)
        for backoff in [Duration.seconds(1), .seconds(3)] {
            try await desktop.historyClock.waitForSleep(backoff)
            desktop.historyClock.advance(by: backoff)
        }
        try await Task.sleep(for: .milliseconds(100))
        #expect(second.texts == ["prompt 1", "turn 1", "prompt 2", "turn 2"])
        #expect(second.history == .loaded, "what is shown is complete")
        #expect(second.last?.hasEarlierHistory == false)
    }

    /// A run the link lost sight of as it ended: its turn stays, and is read to its end.
    @Test func aRunThatEndedWhileItsLogWasCutOffIsReadToItsEnd() async throws {
        seed(2, active: "r2")
        let phone = try desktop.phone()
        let reader = Reader(phone.workspace)
        try await eventually("live") { reader.last?.entries.last?.kind == .loading("") && reader.texts.last == "turn 2" }
        try await desktop.push("/streams/tasks/:task_id/runs", id: Self.task,
                               Self.patchMessage([Self.patch("/task_runs/r2", LiveConversationTests.run("r2", status: "completed", at: 2))]))
        try await eventually("the run ended") { phone.workspace.conversations.existing(Self.task)?.runs.last?.status == "completed" }
        desktop.edit { $0.streamSnapshots[key("r2")] = [Self.replayStarted, Self.entry(0, "turn 2"), Self.entry(1, "done"), Self.finished] }
        let responder = try #require(desktop.responders.last)
        let subscription = try #require(responder.subscriptions.first { $0.params["id"] == "r2" && $0.stream == Self.logs })
        try await responder.endSubscription(subscription.subscriptionId, error: ("internal", "boom"))
        try await eventually("read to its end") { reader.texts.suffix(2) == ["turn 2", "done"] }
        #expect(reader.last?.entries.contains { $0.kind == .loading("") } == false)
        #expect(neverBelow(4, in: reader))
    }

    @Test func aRunCutOffAsItEndedIsNotShownAtWorkForever() async throws {
        seed(2, active: "r2")
        let phone = try desktop.phone()
        let reader = Reader(phone.workspace)
        try await eventually("live") { reader.last?.entries.last?.kind == .loading("") && reader.texts.last == "turn 2" }
        try await desktop.push("/streams/tasks/:task_id/runs", id: Self.task,
                               Self.patchMessage([Self.patch("/task_runs/r2", LiveConversationTests.run("r2", status: "completed", at: 2))]))
        try await eventually("the run ended") { phone.workspace.conversations.existing(Self.task)?.runs.last?.status == "completed" }
        desktop.edit { $0.streamSnapshots[key("r2")] = [Self.failure] }
        let responder = try #require(desktop.responders.last)
        let subscription = try #require(responder.subscriptions.first { $0.params["id"] == "r2" && $0.stream == Self.logs })
        try await responder.endSubscription(subscription.subscriptionId, error: ("internal", "boom"))
        for backoff in [Duration.seconds(1), .seconds(3)] {
            try await desktop.historyClock.waitForSleep(backoff)
            desktop.historyClock.advance(by: backoff)
        }
        try await eventually("no longer at work") { reader.last?.entries.contains { $0.kind == .loading("") } == false }
        #expect(reader.texts == ["prompt 1", "turn 1", "prompt 2", "turn 2"], "what was watched stays")
        #expect(reader.last?.hasEarlierHistory == true)
    }
}

/// What a screen shows when its conversation is loaded again from nothing
/// (a feed that was released and opened again).
struct ReloadedConversationTests {
    private func entry(_ run: String, _ text: String) -> ConversationEntry {
        ConversationEntry(id: "\(run):0", runID: run, kind: .assistantMessage(text))
    }

    private func conversation(_ entries: [ConversationEntry], _ history: ConversationHistory) -> SessionConversation {
        SessionConversation(sessionID: "s", entries: entries, history: history, runtime: RuntimeChoice(agent: .claudeCode), hasRun: true)
    }

    private var shown: SessionConversation { conversation([entry("r1", "1"), entry("r2", "2"), entry("r3", "3")], .loaded) }

    @Test func aTurnStaysUntilItsOwnReplayReplacesIt() {
        #expect(shown.superseded(by: conversation([], .loading)).entries == shown.entries)
        let partly = shown.superseded(by: conversation([entry("r2", "2 again"), entry("r4", "4")], .loading))
        #expect(partly.entries.map(\.kind) == ["1", "2 again", "3", "4"].map(ConversationEntryKind.assistantMessage))
        #expect(partly.history == .loading)
    }

    @Test func turnsThatCouldNotBeLoadedAgainStay() {
        let failed = shown.superseded(by: conversation([entry("r3", "3")], .failed("Couldn't load conversation history")))
        #expect(failed.entries.map(\.kind) == shown.entries.map(\.kind))
    }

    @Test func theLoadedHistoryIsTakenAsItIs() {
        #expect(shown.superseded(by: conversation([entry("r3", "3")], .loaded)).entries == [entry("r3", "3")])
        #expect(shown.superseded(by: conversation([], .loaded)).entries == [])
    }

    @Test func theInheritedHistoryStaysUntilItIsReadAgain() {
        var continued = shown
        continued.continuation = ContinuationOrigin(sourceSessionID: "src", sourceTitle: "Count", history: .native([entry("s1", "0")]))
        #expect(continued.superseded(by: conversation([], .loading)).continuation == continued.continuation)
    }

    /// Each value is shown over the previous one, so nothing is kept twice.
    @Test func reloadingStepByStepEndsAtTheLoadedHistory() {
        var current = shown
        let loaded = conversation([entry("r2", "b"), entry("r3", "c"), entry("r4", "d")], .loaded)
        for value in [conversation([], .loading), conversation([entry("r3", "c")], .loading), conversation([entry("r2", "b"), entry("r3", "c")], .loading), loaded] {
            current = current.superseded(by: value)
        }
        #expect(current == loaded)
    }
}
