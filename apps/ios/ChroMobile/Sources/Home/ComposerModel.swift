import ChroDomain
import ChroServices
import Foundation
import Observation

/// The state of one composer: the draft, its context references, and what
/// the session runs with. Home and New session share it per project; the
/// conversation screen can drive the same view with its own model.
@MainActor @Observable
final class ComposerModel {
    let projectID: String
    let isScratch: Bool
    let services: ChroServiceContainer

    var text = ""
    /// Where the caret was last in `text` (character offsets), for dictated
    /// words; nil before the field reports one (iOS 17 has no caret to read).
    var caret: Range<Int>?
    /// Bumped when `caret` was moved here and the field should show it.
    private(set) var caretMoves = 0
    var references: [ComposerReference] = []
    var runtime = RuntimeChoice(agent: .claudeCode)
    /// "From": the branch a worktree starts from; nil leaves it to the desktop.
    var baseBranch: String?
    private(set) var branches: [BranchOption] = []
    var useWorktree = true
    /// Until the desktop says otherwise, a project's folder is a Git repository.
    private(set) var isRepository = true
    /// Where the session runs; it counts as Cloud only while Cloud is available.
    var executionLocation = ExecutionLocation.computer
    /// The desktop's sign-in is being checked before Cloud is chosen; nothing is sent meanwhile.
    private(set) var isChoosingCloud = false
    /// Why Cloud could not be chosen.
    private(set) var locationError: String?
    private(set) var models: [ModelOption] = []
    private(set) var isSending = false
    /// A session that has run keeps its runtime: models of other runtimes are offered disabled.
    var runtimeLocked = false
    /// When set, picked photos go here instead of becoming pills (the conversation uploads them first).
    @ObservationIgnored var photoIntake: (@MainActor (ComposerReference) -> Void)?
    /// The composer of an existing session starts from that session's runtime, not the default.
    private let followsSession: Bool

    init(projectID: String, isScratch: Bool, services: ChroServiceContainer, sessionRuntime: RuntimeChoice? = nil) {
        self.projectID = projectID
        self.isScratch = isScratch
        self.services = services
        followsSession = sessionRuntime != nil
        if let sessionRuntime { runtime = sessionRuntime }
    }

    func load() async {
        if models.isEmpty { models = (try? await services.composer.models()) ?? [] }
        if !followsSession, text.isEmpty, references.isEmpty, runtime.model == nil, let runtime = try? await services.composer.defaultRuntime() {
            self.runtime = runtime
        }
        if !followsSession, !isScratch { await loadBranches() }
    }

    /// use-session-execution-options.ts: the project's local branches; the
    /// base branch follows the checked-out one until another is picked. A
    /// folder without Git has no branches and no worktrees to choose.
    func loadBranches() async {
        guard let loaded = try? await services.composer.branches(projectID: projectID) else { return }
        isRepository = loaded.isRepository
        branches = loaded.branches
        guard loaded.isRepository else {
            useWorktree = false
            baseBranch = nil
            resetExecutionLocation()
            return
        }
        baseBranch = BaseBranch.resolve(previous: baseBranch, branches: loaded.branches.map(\.name), current: loaded.branches.first(where: \.isCurrent)?.name)
    }

    /// Every new session starts on this computer (single-agent-session.tsx).
    func resetExecutionLocation() {
        executionLocation = .computer
        locationError = nil
    }

    /// Cloud is chosen only once the desktop confirms it is signed in.
    func chooseCloud(_ access: CloudAccess) async {
        locationError = nil
        isChoosingCloud = true
        defer { isChoosingCloud = false }
        if let refusal = await access.refusalToRunInCloud() {
            locationError = refusal
        } else {
            executionLocation = .cloud
        }
    }

    var isEmpty: Bool { text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && references.isEmpty }
    var canSend: Bool { !isEmpty && !isSending && !isChoosingCloud }

    /// The models the model sheet offers: Cloud keeps the runtimes it can run.
    var offeredModels: [ModelOption] { executionLocation.offered(models) }

    var efforts: [Effort] { runtime.efforts(in: models) }
    var supportsFastSpeed: Bool { runtime.supportsFastSpeed(in: models) }

    func pick(model: ModelOption) { runtime.pick(model) }

    func attach(_ reference: ComposerReference) {
        if reference.kind == .image, let photoIntake {
            photoIntake(reference)
            return
        }
        if !references.contains(where: { $0.id == reference.id }) { references.append(reference) }
    }

    func detach(_ reference: ComposerReference) { references.removeAll { $0.id == reference.id } }

    /// Dictated words at the caret (or at the end), spaced like typed ones.
    func insertDictated(_ words: String) {
        let inserted = TranscriptText.insert(words, into: text, replacing: caret)
        text = inserted.text
        // Without a caret from the field (iOS 17) the words keep going at the end.
        guard caret != nil else { return }
        caret = inserted.caret..<inserted.caret
        caretMoves += 1
    }

    /// The `@`/`/` the user typed to open the picker is replaced by the pill.
    func consumeTrigger() {
        if text.hasSuffix("@") || text.hasSuffix("/") { text.removeLast() }
    }

    /// Start the session; on success the draft is cleared.
    func send(cloudEnabled: Bool) async throws -> SessionSummary {
        guard canSend else { throw ServiceError.invalid("A prompt is required.") }
        isSending = true
        defer { isSending = false }
        let request = NewSessionRequest(projectID: projectID, prompt: text.trimmingCharacters(in: .whitespacesAndNewlines), runtime: runtime,
                                        baseBranch: isScratch ? nil : baseBranch, useWorktree: !isScratch && useWorktree,
                                        executionLocation: executionLocation.effective(cloudEnabled: cloudEnabled && !isScratch), references: references)
        let session = try await services.sessions.startSession(request)
        text = ""
        references = []
        return session
    }
}

/// Composer drafts survive leaving and reopening a project's launcher.
@MainActor @Observable
final class ComposerDrafts {
    private var models: [String: ComposerModel] = [:]

    func model(projectID: String, isScratch: Bool, services: ChroServiceContainer) -> ComposerModel {
        if let existing = models[projectID] { return existing }
        let created = ComposerModel(projectID: projectID, isScratch: isScratch, services: services)
        models[projectID] = created
        return created
    }
}
