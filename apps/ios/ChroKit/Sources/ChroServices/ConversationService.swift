import ChroDomain
import Foundation

/// The approval a session's latest run is blocked on: the agent's question or an MCP tool call.
public enum PendingApproval: Equatable, Sendable {
    case question(approvalID: String, questions: [QuestionPrompt.Question])
    case mcp(approvalID: String, prompt: McpApprovalPrompt)

    public var approvalID: String {
        switch self {
        case .question(let id, _), .mcp(let id, _): return id
        }
    }
}

/// How the user answered a pending approval.
public enum ApprovalResponse: Equatable, Sendable {
    case question(QuestionOutcome)
    case mcp(McpDecision)
}

/// A message waiting in the session's queue (`session_queue`); it becomes the next turn.
public struct QueuedPrompt: Identifiable, Equatable, Sendable, Hashable {
    public var id: String
    /// The prompt as it will be sent, with its context markup.
    public var prompt: String

    public init(id: String, prompt: String) {
        self.id = id
        self.prompt = prompt
    }
}

/// A row of the Refs sheet: a related session or a referenced path.
public struct SessionReference: Identifiable, Equatable, Sendable, Hashable {
    public enum Target: Equatable, Sendable, Hashable {
        case session(id: String)
        case path(String, isDirectory: Bool)
    }

    public var target: Target
    public var relation: SessionRelation

    public init(target: Target, relation: SessionRelation) {
        self.target = target
        self.relation = relation
    }

    public var id: String {
        switch target {
        case .session(let id): return "session:\(id):\(relation.rawValue)"
        case .path(let path, _): return "path:\(path):\(relation.rawValue)"
        }
    }
}

/// Loading a conversation's history (use-conversation-history.ts).
public enum ConversationHistory: Equatable, Sendable {
    /// The first load has not settled.
    case loading
    /// The entries are the history, even when there are none.
    case loaded
    /// The history could not be loaded, for this reason.
    case failed(String)
}

/// The branch chip's numbers and the conflict a rebase or merge stopped on.
public struct SessionBranchStatus: Equatable, Sendable {
    public struct Conflict: Equatable, Sendable {
        public var operation: ConflictOperation
        public var files: [String]

        public init(operation: ConflictOperation, files: [String]) {
            self.operation = operation
            self.files = files
        }
    }

    public var additions: Int
    public var deletions: Int
    public var commitsBehind: Int
    /// The branch the run integrates into (`branchStatus.target_branch`).
    public var targetBranch: String?
    public var conflict: Conflict?

    public init(additions: Int = 0, deletions: Int = 0, commitsBehind: Int = 0, targetBranch: String? = nil, conflict: Conflict? = nil) {
        self.additions = additions
        self.deletions = deletions
        self.commitsBehind = commitsBehind
        self.targetBranch = targetBranch
        self.conflict = conflict
    }
}

/// How the references of a session stand (session-references-popover.tsx).
public enum ReferencesState: Equatable, Sendable { case loading, loaded, failed }

/// Everything the session screen shows besides the session's own summary.
public struct SessionConversation: Equatable, Sendable {
    public var sessionID: String
    /// The session's own entries, oldest first.
    public var entries: [ConversationEntry]
    /// Set when the session continues another one: drawn above `entries`.
    public var continuation: ContinuationOrigin?
    /// The session's runs are known (its composer can start).
    public var isLoaded: Bool
    /// Whether the entries are the history: failing to load it is not having none.
    public var history: ConversationHistory
    /// Older turns exist that are not loaded yet ("Load earlier history").
    public var hasEarlierHistory: Bool
    public var pendingApproval: PendingApproval?
    public var queue: [QueuedPrompt]
    public var references: [SessionReference]
    /// Whether `references` could be read: failing is not "none".
    public var referencesState: ReferencesState
    public var branchStatus: SessionBranchStatus
    /// Worktree or Local checkout (the branch chip's facts).
    public var usesWorktree: Bool
    /// What the next turn runs with: the model pill.
    public var runtime: RuntimeChoice
    /// A run exists, so the runtime is fixed.
    public var hasRun: Bool

    /// The runtime a new composer starts from: nil until the conversation has loaded, so
    /// the placeholder published before the runs arrive is never taken for the session's.
    public var composerSeed: RuntimeChoice? { isLoaded ? runtime : nil }

    public init(sessionID: String, entries: [ConversationEntry] = [], continuation: ContinuationOrigin? = nil, isLoaded: Bool = true,
                history: ConversationHistory = .loaded, hasEarlierHistory: Bool = false, pendingApproval: PendingApproval? = nil,
                queue: [QueuedPrompt] = [], references: [SessionReference] = [], referencesState: ReferencesState = .loaded, branchStatus: SessionBranchStatus = SessionBranchStatus(),
                usesWorktree: Bool = true, runtime: RuntimeChoice, hasRun: Bool) {
        self.sessionID = sessionID
        self.entries = entries
        self.continuation = continuation
        self.isLoaded = isLoaded
        self.history = history
        self.hasEarlierHistory = hasEarlierHistory
        self.pendingApproval = pendingApproval
        self.queue = queue
        self.references = references
        self.referencesState = referencesState
        self.branchStatus = branchStatus
        self.usesWorktree = usesWorktree
        self.runtime = runtime
        self.hasRun = hasRun
    }
}

extension SessionConversation {
    /// The id of the prompt shown for a session the phone just started.
    static func startedPromptID(_ sessionID: String) -> String { "\(sessionID):started-prompt" }
    static func startedLoadingID(_ sessionID: String) -> String { "\(sessionID):started-loading" }

    /// A session the phone just started, before its streams answer: the prompt as
    /// sent and the working sentinel, so the screen opens on the turn at work rather
    /// than on an empty page with a spinner (the desktop's pending submission).
    public static func started(sessionID: String, prompt: String, runtime: RuntimeChoice) -> SessionConversation {
        SessionConversation(sessionID: sessionID, entries: [ConversationEntry(id: startedPromptID(sessionID), runID: "", kind: .userMessage(prompt)),
                                                            ConversationEntry(id: startedLoadingID(sessionID), runID: "", kind: .loading(""))],
                            isLoaded: false, runtime: runtime, hasRun: true)
    }

    /// What to show when `incoming` arrives: `incoming`, keeping the started prompt
    /// in front until the streams deliver a prompt of their own, and the started
    /// sentinel until they deliver anything (from then on they decide whether the run works).
    /// A history that is being loaded again keeps the turns shown until their replays arrive.
    public func superseded(by incoming: SessionConversation) -> SessionConversation {
        let incoming = keepingLoadedTurns(under: incoming)
        guard let prompt = entries.first, prompt.id == Self.startedPromptID(sessionID),
              !incoming.entries.contains(where: { $0.kind.userContent != nil })
        else { return incoming }
        var shown = incoming
        let working = entries.filter { $0.id == Self.startedLoadingID(sessionID) }
        shown.entries = [prompt] + (incoming.entries.isEmpty ? working : incoming.entries)
        return shown
    }

    /// `incoming` over the runs this conversation shows: each run stays, in its place,
    /// until `incoming` brings it, while the history is not (or could not be) loaded.
    private func keepingLoadedTurns(under incoming: SessionConversation) -> SessionConversation {
        var shown = incoming
        shown.continuation = incoming.continuation ?? continuation
        // The placeholders of a turn on its way belong to no run.
        let kept = entries.filter { !$0.runID.isEmpty }
        guard incoming.history != .loaded, !kept.isEmpty else { return shown }
        let arrived = Dictionary(grouping: incoming.entries, by: \.runID)
        let keptRuns = Set(kept.map(\.runID))
        var placed: Set<String> = []
        shown.entries = kept.flatMap { entry -> [ConversationEntry] in
            guard let replacement = arrived[entry.runID] else { return [entry] }
            return placed.insert(entry.runID).inserted ? replacement : []
        } + incoming.entries.filter { !keptRuns.contains($0.runID) }
        return shown
    }
}

/// A follow-up the phone has sent and the streams have not answered yet (the
/// desktop's pending submission): the conversation shows its prompt and the
/// working sentinel from the moment of the send.
public struct PendingFollowUp: Equatable, Sendable {
    public var prompt: String
    /// The run of the newest prompt when it was sent.
    private var newestRun: String?

    public init(prompt: String, in conversation: SessionConversation) {
        self.prompt = prompt
        newestRun = Self.newestRun(conversation)
    }

    private static func newestRun(_ conversation: SessionConversation) -> String? {
        conversation.entries.last { $0.kind.userContent != nil }?.runID
    }

    /// A newer prompt has arrived: from then on the streams show the turn.
    /// (Earlier runs arrive before it, with "Load earlier history".)
    public func isAnswered(by conversation: SessionConversation) -> Bool { Self.newestRun(conversation) != newestRun }

    /// `conversation` with the sent turn at its end.
    public func shown(in conversation: SessionConversation) -> SessionConversation {
        var shown = conversation
        shown.entries += [
            ConversationEntry(id: "\(conversation.sessionID):pending-prompt", runID: "", timestamp: nil, kind: .userMessage(prompt)),
            ConversationEntry(id: "\(conversation.sessionID):pending-loading", runID: "", kind: .loading("")),
        ]
        return shown
    }
}

/// An image uploaded for a prompt; the prompt links it by path.
public struct UploadedImage: Equatable, Sendable {
    public var id: String
    public var name: String
    public var path: String

    public init(id: String, name: String, path: String) {
        self.id = id
        self.name = name
        self.path = path
    }
}

/// One session's conversation and what the session screen can do with it.
/// Session facts (title, running, branch) come from `SessionsService`.
public protocol ConversationService: Sendable {
    /// The conversation, kept current: the first value is the replayed history.
    func conversation(sessionID: String) -> AsyncStream<SessionConversation>
    /// Loads the next page of turns that are not loaded, older ones and those that failed
    /// (the desktop loads three runs at a time). Returns once they arrived or failed.
    func loadEarlierHistory(sessionID: String) async
    /// Reads the session's references again, as opening them does.
    func reloadReferences(sessionID: String) async
    /// Send the next turn. The prompt carries its context markup (`PromptContent.format`).
    func send(sessionID: String, prompt: String, runtime: RuntimeChoice, imageIDs: [String]) async throws
    /// Queue a prompt while a turn runs.
    func enqueue(sessionID: String, prompt: String) async throws
    func updateQueued(sessionID: String, itemID: String, prompt: String) async throws
    func removeQueued(sessionID: String, itemID: String) async throws
    /// Move a queued prompt to `index` (0 runs next).
    func moveQueued(sessionID: String, itemID: String, to index: Int) async throws
    /// Stop the running turn and send this queued prompt now.
    func sendQueuedNow(sessionID: String, itemID: String) async throws
    func stop(sessionID: String) async throws
    func respond(sessionID: String, approvalID: String, response: ApprovalResponse) async throws
    func rename(sessionID: String, title: String) async throws
    /// "Continue in a new session from here": fork at a turn's run into a new idle session.
    func continueFromRun(sessionID: String, runID: String) async throws -> SessionSummary
    /// Abort the rebase or merge that stopped on conflicts.
    func abortConflict(sessionID: String) async throws
    /// Upload an image for the session's next prompt.
    func uploadImage(sessionID: String, data: Data, fileName: String, contentType: String) async throws -> UploadedImage
    /// The bytes of an image a prompt links (its markdown path), for the full-screen viewer.
    func image(sessionID: String, path: String) async throws -> Data
    // What a conversation names (ConversationReferences).

    /// The session a slug names; nil when the host knows none by it.
    func session(slug: String) async throws -> SessionSummary?
    /// A session the phone does not hold (an archived one); nil when the host has none.
    func session(id: String) async throws -> SessionSummary?
    /// A file of a checkout, for an image of a reply; nil when the host answers that it is not there or not given.
    func replyFile(_ path: String, in checkout: CheckoutScope) async throws -> Data?
    /// An image attached to a message (`.chro-context/<file>`); nil when the host has none.
    func attachedImage(sessionID: String?, path: String) async throws -> ReplyImage?
    /// An image a reply of the session names by an absolute path outside every
    /// checkout; nil when the host does not serve it (no reply names it, not an
    /// image, or a host from before phones could ask).
    func replyImage(sessionID: String, absolutePath: String) async throws -> ReplyImage?

    // A session's preview (SessionHoverPreview).

    /// The session's turns, newest first.
    func exchangeTurns(sessionID: String) async throws -> [ExchangeTurn]
    /// The newest prompt and reply.
    func lastExchange(sessionID: String) async throws -> SessionExchange
    func exchange(sessionID: String, turnID: String) async throws -> SessionExchange
    /// The question the session waits on, if it waits on one.
    func pendingQuestion(sessionID: String) async throws -> String?
}
