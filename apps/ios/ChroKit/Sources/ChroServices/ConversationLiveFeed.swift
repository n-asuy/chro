import ChroAPI
import ChroDomain
import ChroLink
import Foundation

/// What one feed holds (for tests and diagnostics).
struct FeedRetention: Equatable, Sendable {
    var isOpen: Bool
    /// Run logs held.
    var logs: Int
    /// Run log subscriptions running.
    var runFeeds: Int
    /// The stream documents and logs, as JSON bytes (measured when the feed closes).
    var bytes: Int
}

/// The conversations of a `LiveWorkspace`: one feed per session, running while
/// a screen reads it. A closed feed keeps its last state for the next open,
/// within an LRU bounded by `maxInactiveFeeds` and `inactiveByteBudget`; a feed
/// being read is never evicted.
final class LiveConversations: @unchecked Sendable {
    static let maxInactiveFeeds = 8
    static let inactiveByteBudget = 4 * 1024 * 1024

    private let lock = NSLock()
    private var feeds: [String: LiveConversationFeed] = [:]
    private var readers: [String: Int] = [:]
    /// Closed feeds, least recently closed first, with their measured bytes.
    private var inactive: [(id: String, bytes: Int)] = []

    /// The conversation for one reader; the feed runs while at least one reads it.
    func stream(_ sessionID: String, workspace: LiveWorkspace) -> AsyncStream<SessionConversation> {
        let feed = lock.withLock { () -> LiveConversationFeed in
            let feed = feeds[sessionID] ?? LiveConversationFeed(sessionID: sessionID, workspace: workspace)
            feeds[sessionID] = feed
            readers[sessionID, default: 0] += 1
            if readers[sessionID] == 1 {
                inactive.removeAll { $0.id == sessionID }
                feed.start()
            }
            return feed
        }
        let inner = feed.broadcast.stream()
        return AsyncStream(bufferingPolicy: .bufferingNewest(1)) { continuation in
            let relay = Task {
                for await value in inner { continuation.yield(value) }
                continuation.finish()
            }
            // Not under the runtime's lock of the ending reader: `release` takes `lock`
            // and publishes, which takes other tasks' runtime locks.
            continuation.onTermination = { [weak self] _ in
                relay.cancel()
                Task { self?.release(sessionID) }
            }
        }
    }

    private func release(_ sessionID: String) {
        lock.withLock {
            readers[sessionID, default: 1] -= 1
            guard readers[sessionID] == 0, let feed = feeds[sessionID] else { return }
            readers[sessionID] = nil
            inactive.append((sessionID, feed.stop()))
            var total = inactive.reduce(0) { $0 + $1.bytes }
            while !inactive.isEmpty, inactive.count > Self.maxInactiveFeeds || total > Self.inactiveByteBudget {
                let evicted = inactive.removeFirst()
                total -= evicted.bytes
                feeds[evicted.id] = nil
            }
        }
    }

    func existing(_ sessionID: String) -> LiveConversationFeed? { lock.withLock { feeds[sessionID] } }

    /// Every held feed.
    var retention: [String: FeedRetention] {
        let held = lock.withLock {
            feeds.map { id, feed in (id, feed, readers[id] != nil, inactive.first { $0.id == id }?.bytes ?? 0) }
        }
        return Dictionary(uniqueKeysWithValues: held.map { id, feed, isOpen, bytes in
            let counts = feed.counts
            return (id, FeedRetention(isOpen: isOpen, logs: counts.logs, runFeeds: counts.runFeeds, bytes: bytes))
        })
    }
}

/// One session's conversation over the link, from the streams the desktop's
/// session view reads: the runs, their task sessions (each turn's prompt),
/// the queue, each shown run's log (entries and approvals), and for the
/// selected run its branch status (refetched on repo events) and diff totals.
final class LiveConversationFeed: @unchecked Sendable {
    let sessionID: String
    private weak var workspace: LiveWorkspace?
    let broadcast: ServiceBroadcast<SessionConversation>

    private let lock = NSLock()
    /// Between `start` and `stop`: only then are run logs followed.
    private var running = false
    private var tasks: [Task<Void, Never>] = []
    private var runFeeds: [String: Task<Void, Never>] = [:]
    private var branchFeed: (runID: String, tasks: [Task<Void, Never>])?

    // Stream documents.
    private var runsDocument = JSONValue.object([:])
    /// `runsDocument`'s runs, oldest first, derived once per change of the document.
    private var runList: [ConversationWire.Run] = []
    private var runsReady = false
    private var sessionsReady = false
    /// Why the runs or their prompts cannot be read now, by stream.
    private var documentErrors: [String: String] = [:]
    /// The host's default runtime was asked for (it seeds a session without runs).
    private var fallbackSettled = false
    private var sessionsDocument = JSONValue.object([:])
    private var queueDocument = JSONValue.object([:])
    private var logs: [String: ConversationWire.RunLog] = [:]
    /// How the logs being read now are read.
    private var reading: [String: LogReading] = [:]
    /// Runs whose history could not be loaded.
    private var failedRuns: Set<String> = []
    /// The first load has settled: every shown run was loaded or failed.
    private var historySettled = false
    /// The run streaming live: its turn ends in the working sentinel (`ConversationWire.liveRun`).
    private var liveRunID: String?
    private var branchValue: JSONValue?
    private var diffFiles: [String: (Int, Int)] = [:]
    private var outgoing: [ConversationWire.ContextRef] = []
    private var incoming: [ConversationWire.ContextRef] = []
    private var referencesState = ReferencesState.loading
    private var refsRunCount = -1
    private var continuation: ContinuationOrigin?
    private var originLoaded = false
    private var fallbackRuntime: RuntimeChoice?
    private var models: [ModelOption] = LiveWorkspace.staticModels
    /// Counts derived conversations (see `publish`).
    private var snapshotRevision: UInt64 = 0
    /// How many finished runs are shown, newest first (three per page).
    private var historyLimit = ConversationWire.historyPage

    init(sessionID: String, workspace: LiveWorkspace) {
        self.sessionID = sessionID
        self.workspace = workspace
        broadcast = ServiceBroadcast(SessionConversation(sessionID: sessionID, isLoaded: false, history: .loading, runtime: RuntimeChoice(agent: .claudeCode), hasRun: false))
    }

    private enum LogReading {
        /// Streamed while its run is active.
        case live
        /// Replayed because its run came to be shown.
        case shown
        /// Replayed because the reader asked for it.
        case requested
    }

    // MARK: Lifecycle (driven by `LiveConversations`)

    func start() {
        lock.withLock { running = true }
        let spawned = [
            followDocument(Self.runsStream) { feed, operations in feed.applyRuns(operations) },
            followDocument(Self.sessionsStream) { feed, operations in feed.applySessions(operations) },
            follow(stream: "/streams/tasks/:task_id/queue", params: ["task_id": sessionID]) { feed, message in feed.applyQueue(message) },
            Task { [weak self] in await self?.loadFallbackRuntime() },
        ]
        lock.withLock { tasks = spawned }
    }

    /// Stops every stream, returns the history to its first page and keeps only
    /// that page's logs. Returns the bytes still held.
    func stop() -> Int {
        let (all, runs, branch) = lock.withLock { () -> ([Task<Void, Never>], [Task<Void, Never>], [Task<Void, Never>]) in
            defer {
                running = false
                tasks = []
                runFeeds = [:]
                branchFeed = nil
                reading = [:]
                failedRuns = []
                historySettled = false
                documentErrors = [:]
                liveRunID = nil
                refsRunCount = -1
                historyLimit = ConversationWire.historyPage
                let kept = historyWindow(runList)
                logs = logs.filter { kept.contains($0.key) }
            }
            return (tasks, Array(runFeeds.values), branchFeed?.tasks ?? [])
        }
        (all + runs + branch).forEach { $0.cancel() }
        publish()
        return retainedBytes
    }

    var counts: (logs: Int, runFeeds: Int) { lock.withLock { (logs.count, runFeeds.count) } }

    /// The JSON size of the documents and logs held.
    private var retainedBytes: Int {
        let encoder = JSONEncoder()
        func size(_ value: JSONValue) -> Int { (try? encoder.encode(value).count) ?? 0 }
        return lock.withLock {
            [runsDocument, sessionsDocument, queueDocument].reduce(0) { $0 + size($1) }
                + logs.values.reduce(0) { total, log in
                    total + log.entries.values.reduce(0) { $0 + size($1) } + log.approvals.values.reduce(0) { $0 + size($1) }
                }
        }
    }

    // MARK: Following streams

    /// Keeps `stream` subscribed on the current link: a reconnection starts it
    /// over from the server's snapshot; an ended stream is subscribed again.
    private func follow(stream: String, params: [String: String], onStart: (@Sendable (LiveConversationFeed) -> Void)? = nil,
                        onMessage: @escaping @Sendable (LiveConversationFeed, Data) -> Void) -> Task<Void, Never> {
        let owner = WeakFeed(self)
        return Task {
            while !Task.isCancelled {
                switch await Self.read(stream, params, of: owner, onStart: onStart, onMessage: { feed, data in
                    onMessage(feed, data)
                    return true
                }) {
                case .gone, .done: return
                case .ended, .failed: break
                }
                guard (try? await Task.sleep(for: LiveWorkspace.resubscribeDelay)) != nil else { return }
            }
        }
    }

    /// A reading does not keep its feed.
    private struct WeakFeed: @unchecked Sendable {
        private(set) weak var feed: LiveConversationFeed?
        init(_ feed: LiveConversationFeed) { self.feed = feed }
    }

    /// How one subscription ended.
    private enum StreamEnd {
        /// `onMessage` had all it wanted.
        case done
        /// The server ended the stream.
        case ended
        /// The stream broke off, or there is no desktop to read it from.
        case failed
        /// The feed is gone, or the link ended for good.
        case gone
    }

    /// Reads one subscription to its end; a reconnection of the link is not its end.
    private static func read(_ stream: String, _ params: [String: String], of owner: WeakFeed,
                             onStart: (@Sendable (LiveConversationFeed) -> Void)?,
                             onMessage: @Sendable (LiveConversationFeed, Data) -> Bool) async -> StreamEnd {
        guard let workspace = owner.feed?.workspace, let link = try? await workspace.link() else { return .failed }
        let encoded = (try? JSONSerialization.data(withJSONObject: params, options: [.sortedKeys])) ?? Data("{}".utf8)
        do {
            for try await event in await link.subscribe(stream: stream, params: encoded) {
                guard let feed = owner.feed else { return .gone }
                switch event {
                case .started: onStart?(feed)
                case .message(let data): if !onMessage(feed, data) { return .done }
                }
            }
            return Task.isCancelled ? .gone : .ended
        } catch let error as LinkError where error == .stopped || error == .authFailed || error == .incompatibleAPI {
            return .gone
        } catch {
            Diagnostics.streams.error("\(stream, privacy: .public) ended: \(String(describing: error), privacy: .public)")
            return .failed
        }
    }

    // MARK: The runs and their prompts (json-patch-stream-registry.ts)

    static let runsStream = "/streams/tasks/:task_id/runs"
    static let sessionsStream = "/streams/tasks/:task_id/sessions"
    /// How long a snapshot may take (CONNECT_TIMEOUT_MS, FIRST_MESSAGE_TIMEOUT_MS).
    static let firstMessageLimit: Duration = .seconds(15)

    /// Follows one of the documents the history is made from. A failure is said until
    /// data flows again; a stream that never answers is one, and is subscribed again.
    private func followDocument(_ stream: String, apply: @escaping @Sendable (LiveConversationFeed, [JSONValue]) -> Void) -> Task<Void, Never> {
        let owner = WeakFeed(self)
        return Task { [sessionID] in
            while !Task.isCancelled {
                guard let clock = owner.feed?.workspace?.historyClock else { return }
                let started = Flag()
                let end = await SilenceDeadline.reading(within: Self.firstMessageLimit, clock: clock) { silence in
                    await Self.read(stream, ["task_id": sessionID], of: owner, onStart: { _ in
                        started.set()
                        silence.heard()
                    }, onMessage: { feed, data in
                        silence.disarm()
                        if let operations = feed.document(stream, message: data) { apply(feed, operations) }
                        return true
                    })
                }
                guard let feed = owner.feed, !Task.isCancelled else { return }
                switch end {
                case .gone?, .done?: return
                case .ended?: break
                case .failed?: feed.say("Connection failed", of: stream)
                case nil: feed.say(started.isSet ? "Stream stalled: no data received" : "Stream connect timed out", of: stream)
                }
                guard (try? await Task.sleep(for: LiveWorkspace.resubscribeDelay)) != nil else { return }
            }
        }
    }

    private final class Flag: @unchecked Sendable {
        private let lock = NSLock()
        private var value = false
        func set() { lock.withLock { value = true } }
        var isSet: Bool { lock.withLock { value } }
    }

    private func say(_ error: String, of stream: String) {
        lock.withLock { documentErrors[stream] = error }
        publish()
    }

    /// The patch `data` carries, if it carries one; an error is said instead.
    private func document(_ stream: String, message data: Data) -> [JSONValue]? {
        if let error = Self.error(data) {
            say(error, of: stream)
            return nil
        }
        guard let operations = Self.patch(data) else { return nil }
        lock.withLock { documentErrors[stream] = nil }
        return operations
    }

    /// `{"error": …}`: the server could not read the stream.
    private static func error(_ data: Data) -> String? {
        guard let value = try? JSONDecoder().decode(JSONValue.self, from: data) else { return nil }
        return value["error"]?.stringValue
    }

    private static func patch(_ data: Data) -> [JSONValue]? {
        do {
            guard case .patch(let operations) = try StreamMessage(data) else { return nil }
            return operations
        } catch {
            Diagnostics.streams.error("stream message unreadable (\(data.count) bytes): \(String(describing: error), privacy: .public)")
            return nil
        }
    }

    /// Applies a stream's patch to one of its documents; a patch that does not apply is logged.
    private static func apply(_ operations: [JSONValue], to document: inout JSONValue, stream: String) {
        var patched = document
        do {
            try JSONPatch.apply(operations, to: &patched)
            document = patched
        } catch {
            Diagnostics.streams.error("\(stream, privacy: .public) patch not applied: \(String(describing: error), privacy: .public)")
        }
    }

    private func applyRuns(_ operations: [JSONValue]) {
        lock.withLock {
            Self.apply(operations, to: &runsDocument, stream: Self.runsStream)
            runList = ConversationWire.runs(runsDocument)
            runsReady = true
        }
        followRuns()
        publish()
    }

    private func applySessions(_ operations: [JSONValue]) {
        lock.withLock {
            Self.apply(operations, to: &sessionsDocument, stream: Self.sessionsStream)
            sessionsReady = true
        }
        publish()
    }

    private func applyQueue(_ data: Data) {
        guard let operations = Self.patch(data) else { return }
        lock.withLock { Self.apply(operations, to: &queueDocument, stream: "/streams/tasks/:task_id/queue") }
        publish()
    }

    // MARK: Runs

    /// The newest finished runs within the history limit, and every active one. Call with `lock` held.
    private func historyWindow(_ runs: [ConversationWire.Run]) -> Set<String> {
        Set(runs.filter(\.isActive).map(\.id) + runs.filter { !$0.isActive }.suffix(historyLimit).map(\.id))
    }

    /// The runs shown: the history window and every run loaded since the session was
    /// opened, so a turn that ends never takes an older one from the reader. Call with
    /// `lock` held.
    private func shownRuns(_ runs: [ConversationWire.Run]) -> [ConversationWire.Run] {
        let window = historyWindow(runs)
        return runs.filter { window.contains($0.id) || logs[$0.id] != nil }
    }

    /// The selected run: the active one, else the newest (task-run-selection.ts).
    private static func selected(_ runs: [ConversationWire.Run]) -> ConversationWire.Run? {
        runs.last { $0.status == "running" } ?? runs.last { $0.isActive } ?? runs.last
    }

    /// Follows the logs of active runs and loads those of finished ones as they come to
    /// be shown, releases those of runs that are no longer shown (their logs too),
    /// and follows the selected run's branch.
    private func followRuns() {
        let (runs, shown) = lock.withLock { (runList, shownRuns(runList)) }
        let shownIDs = Set(shown.map(\.id))
        let released = lock.withLock { () -> [Task<Void, Never>] in
            let gone = runFeeds.keys.filter { !shownIDs.contains($0) }
            defer {
                for id in gone {
                    runFeeds[id] = nil
                    reading[id] = nil
                }
                failedRuns.formIntersection(shownIDs)
                logs = logs.filter { shownIDs.contains($0.key) }
            }
            return gone.compactMap { runFeeds[$0] }
        }
        released.forEach { $0.cancel() }
        for run in shown {
            let isNew = lock.withLock { () -> Bool in
                guard running, runFeeds[run.id] == nil else { return false }
                runFeeds[run.id] = Task {}
                if run.isActive {
                    // Shown from now on, and not taken back when the run ends before its log says anything.
                    logs[run.id] = logs[run.id] ?? ConversationWire.RunLog()
                    reading[run.id] = .live
                } else {
                    reading[run.id] = reading[run.id] ?? .shown
                }
                return true
            }
            guard isNew else { continue }
            let owner = WeakFeed(self)
            let task = Task {
                if run.isActive {
                    await Self.followLog(of: run.id, for: owner)
                    guard owner.feed?.continuesAsHistory(run.id) ?? false else { return }
                }
                await owner.feed?.loadHistory(run.id)
            }
            let kept = lock.withLock { () -> Bool in
                guard runFeeds[run.id] != nil else { return false }
                runFeeds[run.id] = task
                return true
            }
            if !kept { task.cancel() }
        }
        if let selected = Self.selected(runs) { followBranch(selected) }
        let refresh = lock.withLock { () -> Bool in
            defer { refsRunCount = runs.count }
            return refsRunCount != runs.count
        }
        if refresh { Task { [weak self] in await self?.loadReferences() } }
    }

    // MARK: Logs

    static let logStream = "/streams/task-runs/:id/logs"
    /// Silence after which a replay is given up as incomplete (HISTORIC_LOAD_IDLE_TIMEOUT_MS).
    static let replayIdleLimit: Duration = .seconds(30)
    /// The waits before an incomplete replay is tried again (HISTORY_RETRY_BACKOFF_MS).
    static let replayBackoff: [Duration] = [.seconds(1), .seconds(3)]
    /// `conversationHistoryLoadFailed`.
    static let loadFailed = "Couldn't load conversation history"

    /// Streams a live run's log to its `finished` marker. A stream that ends without one
    /// is subscribed again while the run is active; a run that has ended meanwhile is
    /// left to be read as history.
    private static func followLog(of runID: String, for owner: WeakFeed) async {
        while !Task.isCancelled {
            let end = await read(logStream, ["id": runID], of: owner, onStart: { feed in
                feed.lock.withLock { feed.logs[runID, default: ConversationWire.RunLog()].replayStarts() }
            }, onMessage: { feed, data in feed.applyLog(runID, data) })
            switch end {
            case .done, .gone: return
            case .ended, .failed: break
            }
            guard let feed = owner.feed, feed.lock.withLock({ feed.runList.first { $0.id == runID }?.isActive ?? false }),
                  (try? await Task.sleep(for: LiveWorkspace.resubscribeDelay)) != nil else { return }
        }
    }

    /// Applies one message of a live log; false once the log ended.
    private func applyLog(_ runID: String, _ data: Data) -> Bool {
        let (applied, ended) = lock.withLock { () -> (Bool, Bool) in
            // A message already in flight when the run stopped being shown is dropped with its log.
            guard runFeeds[runID] != nil else { return (false, true) }
            switch ConversationWire.LogMessage(data) {
            case .patch(let operations): logs[runID, default: ConversationWire.RunLog()].apply(operations)
            case .finished:
                logs[runID, default: ConversationWire.RunLog()].finish()
                return (true, true)
            case .failure(let error):
                Diagnostics.streams.error("log of run \(runID, privacy: .public) failed: \(error, privacy: .public)")
                return (false, false)
            case .replayStarted, .ignored: return (false, false)
            }
            return (true, false)
        }
        if applied { publish() }
        return !ended
    }

    /// Loads a finished run's history, trying an incomplete replay again after each
    /// backoff. What a replay brings is shown once it is complete, all at once: until
    /// then, and when none completes, what is already loaded stays.
    private func loadHistory(_ runID: String) async {
        guard let clock = workspace?.historyClock else { return }
        for wait in Self.replayBackoff.map(Optional.some) + [nil] {
            let (log, isComplete) = await replay(runID)
            guard !Task.isCancelled else { return }
            if isComplete { return settle(runID, log) }
            guard let wait else { break }
            guard (try? await clock.sleep(for: wait)) != nil else { return }
        }
        settle(runID, nil)
    }

    /// The following of a live log ended: whether its run has ended too, with the log not read to its end.
    private func continuesAsHistory(_ runID: String) -> Bool {
        lock.withLock {
            guard !Task.isCancelled, runFeeds[runID] != nil else { return false }
            let continues = !(logs[runID]?.finished ?? false) && runList.contains { $0.id == runID && !$0.isActive }
            reading[runID] = continues ? .shown : nil
            return continues
        }
    }

    /// A load ended: with the run's whole log, or with none.
    private func settle(_ runID: String, _ log: ConversationWire.RunLog?) {
        lock.withLock {
            guard runFeeds[runID] != nil else { return }
            reading[runID] = nil
            if var log {
                // An empty replay erases no turn (shouldReplaceLiveEntriesWithReplay).
                if log.entries.isEmpty, let shown = logs[runID] { log = shown }
                log.finish()
                logs[runID] = log
                failedRuns.remove(runID)
            } else if !(logs[runID]?.finished ?? false) {
                failedRuns.insert(runID)
                // Its log ended without saying so: it is no longer at work.
                if liveRunID == runID { liveRunID = nil }
            }
        }
        publish()
    }

    /// A finished run's log and whether it is complete: the server ended it, by its
    /// `finished` marker or by ending the stream. A replay that fell silent, broke off
    /// or reported an error may be partial.
    private func replay(_ runID: String) async -> (log: ConversationWire.RunLog, isComplete: Bool) {
        guard let clock = workspace?.historyClock else { return (ConversationWire.RunLog(), false) }
        let replayed = Replay()
        let owner = WeakFeed(self)
        let end = await SilenceDeadline.reading(within: Self.replayIdleLimit, clock: clock) { silence in
            await Self.read(Self.logStream, ["id": runID], of: owner, onStart: { _ in
                silence.heard()
                replayed.restart()
            }, onMessage: { _, data in
                silence.heard()
                return replayed.read(data)
            })
        }
        return (replayed.log, (end == .done || end == .ended) && !replayed.failed)
    }

    /// The log a replay has read so far.
    private final class Replay: @unchecked Sendable {
        private let lock = NSLock()
        private var value = ConversationWire.RunLog()
        private var error = false

        var log: ConversationWire.RunLog { lock.withLock { value } }
        var failed: Bool { lock.withLock { error } }

        func restart() {
            lock.withLock {
                value = ConversationWire.RunLog()
                error = false
            }
        }

        /// False once the replay ended.
        func read(_ data: Data) -> Bool {
            lock.withLock {
                switch ConversationWire.LogMessage(data) {
                case .patch(let operations): value.apply(operations)
                case .finished:
                    value.finish()
                    return false
                case .failure(let message):
                    Diagnostics.streams.error("replay failed: \(message, privacy: .public)")
                    error = true
                    return false
                case .replayStarted, .ignored: break
                }
                return true
            }
        }
    }

    // MARK: Branch

    private func followBranch(_ run: ConversationWire.Run) {
        let previous = lock.withLock { () -> [Task<Void, Never>]? in
            guard branchFeed?.runID != run.id else { return nil }
            defer {
                branchFeed = (run.id, [])
                branchValue = nil
                diffFiles = [:]
            }
            return branchFeed?.tasks ?? []
        }
        guard let previous else { return }
        previous.forEach { $0.cancel() }
        let started = [
            Task { [weak self] in await self?.loadBranchStatus(run.id) },
            follow(stream: "/streams/task-runs/:id/repo-events", params: ["id": run.id]) { feed, _ in
                Task { await feed.loadBranchStatus(run.id) }
            },
            follow(stream: "/rpc/task-runs/:id/diff", params: ["id": run.id], onStart: { feed in feed.lock.withLock { feed.diffFiles = [:] } }) { feed, data in
                guard let operations = Self.patch(data) else { return }
                feed.lock.withLock { ConversationWire.applyDiff(operations, to: &feed.diffFiles) }
                feed.publish()
            },
        ]
        lock.withLock { if branchFeed?.runID == run.id { branchFeed?.tasks = started } else { started.forEach { $0.cancel() } } }
    }

    func loadBranchStatus(_ runID: String) async {
        guard let workspace, let value = try? await workspace.json(JSONValue.self, RawRequest(path: RawRequest.path("rpc", "task-runs", runID, "branch-status"))) else { return }
        lock.withLock { if branchFeed?.runID == runID { branchValue = value } }
        publish()
    }

    // MARK: References and origin

    private struct RefList: Decodable { let refs: [JSONValue] }

    func loadReferences() async {
        guard let workspace else { return }
        async let out = try? workspace.json(RefList.self, RawRequest(path: RawRequest.path("rpc", "tasks", sessionID, "context-refs")))
        async let into = try? workspace.json(RefList.self, RawRequest(path: RawRequest.path("rpc", "tasks", sessionID, "referenced-by")))
        let (outgoingRefs, incomingRefs) = await (out, into)
        lock.withLock {
            if let outgoingRefs { outgoing = outgoingRefs.refs.compactMap(ConversationWire.ContextRef.init) }
            if let incomingRefs { incoming = incomingRefs.refs.compactMap(ConversationWire.ContextRef.init) }
            referencesState = outgoingRefs == nil || incomingRefs == nil ? .failed : .loaded
        }
        publish()
        await loadOrigin()
    }

    /// The fork edge's source history (conversation-fork-origin.tsx).
    private func loadOrigin() async {
        guard let workspace else { return }
        let edge = lock.withLock { () -> ConversationWire.ContextRef? in
            guard !originLoaded else { return nil }
            return outgoing.first { $0.kind == "fork" && $0.targetTaskID != nil }
        }
        guard let edge, let source = edge.targetTaskID else { return }
        lock.withLock { originLoaded = true }
        let history: ContinuationOrigin.History
        if edge.mode == "native" {
            struct Runs: Decodable { let runs: [JSONValue] }
            let runs = ((try? await workspace.json(Runs.self, RawRequest(path: RawRequest.path("rpc", "tasks", source, "runs"))))?.runs ?? [])
                .compactMap(ConversationWire.Run.init).sorted { $0.createdAt < $1.createdAt }
            let inlined = ContinuationOrigin.inlinedRuns(ascending: runs.map(\.id), anchorRunID: edge.anchorRunID)
            var entries: [ConversationEntry] = []
            for runID in inlined {
                // Shown for reading only: a partial replay is better than a gap.
                entries += ConversationWire.entries(run: runID, log: await replay(runID).log, prompt: nil)
            }
            history = .native(entries.map { var copy = $0; copy.isInherited = true; return copy })
        } else {
            struct LastMessage: Decodable { let user: String?; let assistant: String? }
            let last = try? await workspace.json(LastMessage.self, RawRequest(path: RawRequest.path("rpc", "tasks", source, "last-message")))
            history = .digest(user: last?.user, assistant: last?.assistant)
        }
        lock.withLock { continuation = ContinuationOrigin(sourceSessionID: source, sourceTitle: edge.label, history: history) }
        publish()
    }

    private func loadFallbackRuntime() async {
        guard let workspace else { return }
        let catalogue = (try? await workspace.models()) ?? LiveWorkspace.staticModels
        let runtime = try? await workspace.defaultRuntime()
        lock.withLock {
            models = catalogue
            fallbackRuntime = runtime
            fallbackSettled = true
        }
        publish()
    }

    // MARK: History paging

    /// Loads the newest page of finished runs that are not loaded: the ones that failed
    /// and those before the window, which widens to hold them. Returns once each of them
    /// arrived or failed.
    func loadEarlierHistory() async {
        let page = lock.withLock { () -> [String] in
            let finished = runList.filter { !$0.isActive }
            let page = finished.filter { isUnloaded($0) && reading[$0.id] == nil }.suffix(ConversationWire.historyPage)
            guard let first = page.first, let index = finished.firstIndex(of: first) else { return [] }
            historyLimit = max(historyLimit, finished.count - index)
            for run in page {
                reading[run.id] = .requested
                runFeeds[run.id] = nil
            }
            return page.map(\.id)
        }
        followRuns()
        publish()
        for task in lock.withLock({ page.compactMap { runFeeds[$0] } }) { await task.value }
    }

    /// A finished run whose history the reader can ask for: not read to its end, nor
    /// being read without being asked for. Call with `lock` held.
    private func isUnloaded(_ run: ConversationWire.Run) -> Bool {
        guard !run.isActive, !(logs[run.id]?.finished ?? false) else { return false }
        return reading[run.id] == nil || reading[run.id] == .requested
    }

    // MARK: Current facts for actions

    var runs: [ConversationWire.Run] { lock.withLock { runList } }

    // MARK: Assembly

    /// Call with `lock` held.
    private var history: ConversationHistory {
        if historySettled, !failedRuns.isEmpty { return .failed(Self.loadFailed) }
        if let error = documentErrors[Self.runsStream] ?? documentErrors[Self.sessionsStream] { return .failed(error) }
        return historySettled ? .loaded : .loading
    }

    /// Derives the conversation under `lock` with a revision, so a slower publish
    /// of an earlier state never replaces a later one.
    func publish() {
        let (value, revision): (SessionConversation, UInt64) = lock.withLock {
            snapshotRevision += 1
            let runs = runList
            let shown = shownRuns(runs)
            let sessions = ConversationWire.sessions(sessionsDocument)
            liveRunID = ConversationWire.liveRun(runs: runs, logs: logs, current: liveRunID)
            var entries: [ConversationEntry] = []
            // A finished run is shown with its history, prompt and all, once that is loaded.
            for run in shown where run.isActive || logs[run.id] != nil {
                let prompt = sessions.first { $0.runID == run.id && !($0.prompt ?? "").isEmpty }
                entries += ConversationWire.entries(run: run.id, startedAt: run.createdAt, log: logs[run.id], prompt: prompt, isLive: run.id == liveRunID)
            }
            historySettled = historySettled || runsReady && sessionsReady
                && shown.allSatisfy { $0.isActive || logs[$0.id] != nil || failedRuns.contains($0.id) }
            let selected = Self.selected(runs)
            let diff = diffFiles.values.reduce((additions: 0, deletions: 0)) { ($0.additions + $1.0, $0.deletions + $1.1) }
            let branch = branchValue.map { ConversationWire.branchStatus($0, runTarget: selected?.targetBranch, diff: diff) }
                ?? SessionBranchStatus(additions: diff.additions, deletions: diff.deletions, targetBranch: selected?.targetBranch)
            let runtime = ConversationWire.runtime(runs.last?.executorLabel, models: models) ?? fallbackRuntime ?? broadcast.value.runtime
            return (SessionConversation(
                sessionID: sessionID,
                entries: entries,
                continuation: continuation,
                // A session without runs runs with the host's default: loaded once that is known.
                isLoaded: runsReady && (!runs.isEmpty || fallbackSettled),
                history: history,
                hasEarlierHistory: runs.contains(where: isUnloaded),
                pendingApproval: selected.flatMap { ConversationWire.pendingApproval(logs[$0.id], runID: $0.id) },
                queue: ConversationWire.queue(queueDocument),
                references: ConversationWire.references(outgoing: outgoing, incoming: incoming, sessionID: sessionID),
                referencesState: referencesState,
                branchStatus: branch,
                usesWorktree: selected.map { $0.containerRef != nil } ?? true,
                runtime: runtime,
                hasRun: !runs.isEmpty
            ), snapshotRevision)
        }
        broadcast.publish(value, revision: revision)
    }
}
