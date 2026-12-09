import ChroDomain
import ChroServices
import SwiftUI
import UIKit

/// The session screen (SingleAgentSessionView): header, branch chip,
/// conversation, and the prompt area.
struct SessionScreen: View {
    let sessionID: String
    @Environment(WorkspaceStore.self) private var store
    @Environment(Router.self) private var router
    @Environment(SheetPresenter.self) private var sheets
    @Environment(ToastCenter.self) private var toasts
    @Environment(\.externalScreens) private var external
    @State private var viewedImage: ViewedImage?
    /// A session the list does not hold (an archived one), asked for by id.
    @State private var unlisted: SessionSummary?

    private var session: SessionSummary? { store.session(sessionID) ?? unlisted }

    /// The shell's entry point (`ExternalScreens.session`).
    @MainActor static func screen(_ sessionID: String) -> AnyView { AnyView(SessionScreen(sessionID: sessionID)) }

    /// The session's latest result while it is in a terminal state; nil while it runs or before it has one.
    private static func terminalWatermark(_ session: SessionSummary) -> Date? {
        !session.isRunning && (session.status == "completed" || session.status == "failed") ? session.updatedAt : nil
    }

    var body: some View {
        let model = SessionModels.shared.model(sessionID, services: store.services)
        Group {
            if let session {
                let references = model.references(paths: external.pathLinks?.resolver)
                SessionContent(model: model, session: session, isScratch: store.isScratch(session.projectID), viewedImage: $viewedImage)
                    // Path links in this conversation resolve against the session's task.
                    .environment(\.pathLinkScope, PathLinks.Scope(projectID: session.projectID, sessionID: session.id))
                    .environment(\.conversationReferences, references)
                    .onAppear { model.sessionLabel = { store.mentionLabel($0, in: references) } }
            } else {
                VStack(spacing: 0) {
                    NavBar(title: "", onBack: { router.pop() })
                    Spacer()
                }
            }
        }
        .background(Palette.bg.ignoresSafeArea())
        .task(id: session?.projectID) {
            if session == nil { unlisted = try? await store.services.conversation.session(id: sessionID) }
            guard let session else { return }
            model.onUploadFailure = { [toasts] message in toasts.show(message) }
            model.onActionFailure = { [toasts] title, description in toasts.show(title, description: description) }
            model.start(projectID: session.projectID, isScratch: store.isScratch(session.projectID))
        }
        // A result seen as it lands is read (use-session-read-state.ts `useMarkViewedWhenActive`):
        // the unread mark clears and the automation's report is handed back as read.
        .task(id: session.flatMap(Self.terminalWatermark)) {
            guard session.flatMap(Self.terminalWatermark) != nil else { return }
            await store.services.uiState.markViewed(sessionID: sessionID)
        }
        .onAppear { store.automations.beginViewing(sessionID) }
        .onDisappear {
            model.stopFeed()
            store.automations.endViewing(sessionID)
        }
        .fullScreenCover(item: $viewedImage) { image in
            PromptImageViewer(name: image.name, path: image.path, sessionID: sessionID, services: store.services) { viewedImage = nil }
        }
    }
}

private struct SessionContent: View {
    static let endID = "conversation-end"
    @Bindable var model: SessionModel
    let session: SessionSummary
    let isScratch: Bool
    @Binding var viewedImage: ViewedImage?
    @Environment(WorkspaceStore.self) private var store
    @Environment(Router.self) private var router
    @Environment(SheetPresenter.self) private var sheets
    @Environment(ToastCenter.self) private var toasts
    @Environment(\.externalScreens) private var external
    @FocusState private var titleFocused: Bool
    /// The visible height of the conversation, which decides how much a pinned prompt may take.
    @State private var viewportHeight: CGFloat = 0
    @State private var screenHeight: CGFloat = 0
    @State private var scroller = ConversationScroller()
    /// Under this, a pinned prompt collapses to one line so the response stays readable (iPhone SE with a question card).
    private static let shortViewport: CGFloat = 220

    var body: some View {
        let automation = store.automations.automation(forSession: session.id)
        let branch = isScratch ? nil : session.branch
        VStack(spacing: 0) {
            header
            if branch != nil || automation != nil { chipRow(branch: branch, automation: automation) }
            ZStack(alignment: .top) {
                conversationArea
                if model.isFinding { FindBar(model: model).padding(.horizontal, 12).padding(.top, 4) }
            }
            if let conversation = model.conversation, let composer = model.composer {
                SessionPromptArea(model: model, session: session, conversation: conversation, isScratch: isScratch, composer: composer, openSession: open)
                    .task(id: session.id) { await composer.load() }
                    .environment(\.approvalCardMaxHeight, screenHeight > 0 ? min(400, screenHeight / 2) : 400)
            }
        }
        .background(GeometryReader { geometry in
            Color.clear
                .onAppear { screenHeight = geometry.size.height }
                .onChange(of: geometry.size.height) { _, height in screenHeight = height }
        })
    }

    // MARK: Header

    private var header: some View {
        HStack(spacing: 2) {
            BackButton { model.commitTitle(session.title); router.pop() }
            if model.isEditingTitle {
                TextField("", text: $model.titleDraft)
                    .textStyle(.navTitle)
                    .multilineTextAlignment(.center)
                    .focused($titleFocused)
                    .submitLabel(.done)
                    .onSubmit { model.commitTitle(session.title) }
                    .onChange(of: titleFocused) { _, focused in if !focused { model.commitTitle(session.title) } }
                    .padding(.vertical, 4)
                    .overlay(alignment: .bottom) { Rectangle().fill(Palette.primary).frame(height: 1) }
                    .onAppear { titleFocused = true }
                    .accessibilityLabel("Edit title")
            } else {
                Button { model.beginTitleEdit(session.title) } label: {
                    Text(session.title ?? "")
                        .textStyle(.navTitle)
                        .foregroundStyle(Palette.fg)
                        .lineLimit(1)
                        .frame(maxWidth: .infinity, minHeight: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(session.title ?? "")
                .accessibilityHint("Edit title")
            }
            IconButton(icon: .search, size: 19, label: "Find in conversation") { model.toggleFind() }
            if !isScratch, let dock = external.dock {
                IconButton(icon: .panelRight, size: 20, label: "Open right panel") {
                    sheets.present(tall: true) { dock(DockContext(projectID: session.projectID, sessionID: session.id, panel: nil)) }
                }
            }
        }
        .padding(.horizontal, 4)
        .frame(height: 48)
    }

    /// The schedule chip of a session an automation runs in, then the branch chip.
    private func chipRow(branch: String?, automation: Automation?) -> some View {
        let status = model.conversation?.branchStatus ?? SessionBranchStatus()
        let target = status.targetBranch ?? session.targetBranch
        let schedule = automation.map { ScheduleChip(automation: $0, model: store.automations, composer: store.services.composer) }
        // Side by side when both fit, else the schedule above the branch (a phone is narrower than the desktop's header).
        return ViewThatFits(in: .horizontal) {
            HStack(spacing: 8) {
                schedule.fixedSize()
                branchChip(branch, status: status, target: target)?.fixedSize()
                Spacer(minLength: 0)
            }
            VStack(alignment: .leading, spacing: 0) {
                schedule
                branchChip(branch, status: status, target: target)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 16)
        .padding(.bottom, 2)
    }

    private func branchChip(_ branch: String?, status: SessionBranchStatus, target: String?) -> RunStatusChip? {
        branch.map { branch in
            RunStatusChip(branch: branch, target: target, additions: status.additions, deletions: status.deletions, behind: status.commitsBehind,
                          open: external.dock.map { dock in
                              { sheets.present(tall: true) { dock(DockContext(projectID: session.projectID, sessionID: session.id, panel: .sourceControl)) } }
                          }) {
                sheets.present {
                    BranchFactsSheet(branch: branch, usesWorktree: model.conversation?.usesWorktree ?? true, from: target,
                                     shortID: String(session.id.replacingOccurrences(of: "-", with: "").prefix(8)).lowercased())
                }
            }
        }
    }

    // MARK: Conversation

    @ViewBuilder private var conversationArea: some View {
        // While the automation's runs load the conversation waits, so it is laid out once, with its dividers.
        let timeline = store.automations.timeline(forSession: session.id)
        if timeline == .loading {
            Spinner(size: 26).foregroundStyle(Palette.t300).frame(maxWidth: .infinity, maxHeight: .infinity)
        } else if let conversation = model.conversation, conversation.entries.isEmpty, case .failed(let reason) = conversation.history {
            HistoryFailure(reason: reason, isRetrying: model.isLoadingEarlier,
                           retry: conversation.hasEarlierHistory ? { model.loadEarlierHistory() } : nil)
        } else if let conversation = model.conversation, !conversation.entries.isEmpty || conversation.isLoaded && conversation.history != .loading {
            let navItems = ConversationLayout.navItems(conversation.entries)
            ScrollViewReader { proxy in
                ScrollView {
                    VStack(spacing: 0) {
                        ConversationTimeline(model: model, session: session, conversation: conversation, actions: TimelineActions(
                            openSession: open,
                            continueFromRun: canContinue ? { run in continueFrom(run) } : nil,
                            viewImage: { name, path in viewedImage = ViewedImage(name: name, path: path) },
                            retry: { prompt in model.retryTurn(prompt) }
                        ), promptLines: viewportHeight > 0 && viewportHeight < Self.shortViewport ? 1 : 2, runs: RunTimelineRuns(timeline))
                        Color.clear.frame(height: 1).id(Self.endID)
                    }
                    .background(ConversationScroller.Anchor(scroller: scroller))
                    .onPreferenceChange(ConversationRows.self) { rows in MainActor.assumeIsolated { scroller.laidOut(rows) } }
                }
                .scrollDismissesKeyboard(.interactively)
                .coordinateSpace(.named(ContentGrowth.space))
                .environment(\.conversationGrew) { growth in
                    // After the layout that grew it: the content above the reader is part of the offset by then.
                    Task { @MainActor in
                        if scroller.isFollowing { proxy.scrollTo(Self.endID, anchor: .bottom) } else { scroller.keepPlace(past: growth) }
                    }
                }
                .accessibilityIdentifier("conversation")
                .background(GeometryReader { geometry in
                    Color.clear
                        .onAppear { viewportHeight = geometry.size.height }
                        .onChange(of: geometry.size.height) { _, height in viewportHeight = height }
                })
                // Open where the reader left the conversation, else at its end, before the push shows it.
                .modifier(OpensConversation(sessionID: session.id, scroller: scroller, model: model) { proxy.scrollTo(Self.endID, anchor: .bottom) })
                // New content keeps the end in view while the reader is there.
                .onChange(of: conversation.entries) { _, _ in
                    if scroller.isFollowing { proxy.scrollTo(Self.endID, anchor: .bottom) }
                }
                // A send follows the end again (scrollToBottomSignal): its prompt is the next content.
                .onChange(of: model.submitCount) { _, _ in scroller.resume() }
                // Earlier turns arrive above what the reader looks at.
                .onChange(of: model.isLoadingEarlier) { _, loading in if loading { scroller.hold() } }
                .onChange(of: model.activeMatch) { _, match in
                    guard let match else { return }
                    scroller.release()
                    // At once, as the desktop does (use-conversation-find.ts): the next key would interrupt
                    // an animation. After the layout that shows the source of a diagram the match is in.
                    Task { @MainActor in proxy.scrollTo(match.entryID, anchor: .center) }
                }
                .overlay(alignment: .trailing) {
                    if navItems.count >= ConversationLayout.navigatorMinimumPrompts {
                        MessageNavTicks(count: navItems.count) {
                            sheets.present {
                                MessageNavSheet(items: navItems, activeID: navItems.last?.id) { id in
                                    scroller.release()
                                    withAnimation { proxy.scrollTo(id, anchor: .top) }
                                }
                            }
                        }
                    }
                }
            }
        } else {
            Spinner(size: 26).foregroundStyle(Palette.t300).frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    /// A session continues from a turn when it has a checkout to branch: scratch chats, and git sessions whose worktree is still there.
    private var canContinue: Bool { !session.worktreeDeleted && (isScratch || session.branch != nil) }

    private func open(_ sessionID: String) { store.openSession(sessionID, router: router) }

    private func continueFrom(_ runID: String) {
        Task {
            do {
                let forked = try await store.services.conversation.continueFromRun(sessionID: session.id, runID: runID)
                open(forked.id)
            } catch {
                toasts.show("Could not continue in a new session")
            }
        }
    }
}

/// Opens the conversation where the reader left it, or at its end: placed before the
/// first frame, so the push slides in the final layout. The end is settled once the
/// rows have measured; a place is kept by the scroller as they do.
private struct OpensConversation: ViewModifier {
    let sessionID: String
    let scroller: ConversationScroller
    let model: SessionModel
    let scrollToEnd: () -> Void

    func body(content: Content) -> some View {
        content
            .onAppear {
                scroller.open(at: model.readingPosition)
                model.readingPosition = nil
                if scroller.isFollowing { scrollToEnd() }
            }
            .task(id: sessionID) {
                try? await Task.sleep(for: .milliseconds(350))
                if scroller.isFollowing { scrollToEnd() }
            }
            .onDisappear { model.readingPosition = scroller.readingPosition }
    }
}

/// The history could not be loaded (task-conversation.tsx): why, and Retry where there is history to ask for.
private struct HistoryFailure: View {
    let reason: String
    let isRetrying: Bool
    let retry: (() -> Void)?

    var body: some View {
        VStack(spacing: 8) {
            Text(reason).textStyle(TextStyle(size: 15)).foregroundStyle(Palette.t300).multilineTextAlignment(.center)
            if let retry {
                Button(action: retry) {
                    Text("Retry")
                        .textStyle(TextStyle(size: 13, weight: 500))
                        .foregroundStyle(Palette.t300)
                        .padding(.horizontal, 12)
                        .minimumHitArea()
                }
                .buttonStyle(PressableStyle())
                .disabled(isRetrying)
                .opacity(isRetrying ? 0.5 : 1)
            }
        }
        .padding(.horizontal, 24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// Content of the conversation that changed height after it was laid out, for a
/// reason the reader had no part in: an image arrived, a slug became a title.
struct ContentGrowth: Equatable {
    /// The conversation's scroll view, whose top is 0.
    static let space = "conversation-viewport"

    var delta: CGFloat
    /// Where its foot was before: above the reader at or under 0.
    var footBefore: CGFloat
}

/// Reports the height change an answer brings, once per answer. Other changes of
/// height (streamed text, a turned phone) are the conversation's own to follow.
/// The change of height may be told before or after the change of the answer.
private struct KeepsReadersPlace<Answer: Equatable>: ViewModifier {
    let answer: Answer
    @Environment(\.conversationGrew) private var grew
    @State private var laidOut = LaidOut()

    /// The answer the height on screen was reported for.
    private final class LaidOut {
        var answer: Answer?
    }

    func body(content: Content) -> some View {
        content
            .background {
                if let grew {
                    GeometryReader { proxy in
                        Color.clear.onChange(of: proxy.size.height) { old, new in
                            guard let known = laidOut.answer, known != answer else { return }
                            laidOut.answer = answer
                            grew(ContentGrowth(delta: new - old, footBefore: proxy.frame(in: .named(ContentGrowth.space)).minY + old))
                        }
                    }
                }
            }
            .onAppear { laidOut.answer = answer }
    }
}

extension View {
    /// When `answer` arrives and changes this view's height, the conversation's
    /// end stays in view for a reader following it, and what another reader looks
    /// at stays where it is.
    func keepingReadersPlace(when answer: some Equatable) -> some View { modifier(KeepsReadersPlace(answer: answer)) }
}

/// Whether the conversation follows its end, and the place it keeps otherwise
/// (task-conversation.tsx, rules in `ConversationFollow` and `ReadingPosition`), read
/// from the UIScrollView under the SwiftUI ScrollView: it watches the offset and
/// whether the reader's finger moves it. The screen scrolls to the end while
/// `isFollowing`; the only offsets set here keep the reader where they are.
@MainActor
final class ConversationScroller {
    private var follow = ConversationFollow()
    private weak var scrollView: UIScrollView?
    private var observations: [NSKeyValueObservation] = []
    /// The rows as last laid out.
    private var rows: [ReadingPosition.Row] = []
    /// What the reader is kept at while `follow` holds.
    private var place: ReadingPosition?
    private var lastGeometry: ConversationFollow.Geometry?
    private var hasOpened = false

    var isFollowing: Bool { follow.isFollowing }

    /// Where the reader is.
    var readingPosition: ReadingPosition? {
        if follow.isHolding, let place { return place }
        return current.map { ReadingPosition(geometry: $0, isFollowing: isFollowing, rows: rows) }
    }

    /// The offsets now, or the last ones once the conversation has left the screen.
    private var current: ConversationFollow.Geometry? {
        guard let scrollView, scrollView.window != nil else { return lastGeometry }
        return geometry(scrollView)
    }

    /// Lives inside the scrolled content to find the UIScrollView that hosts it.
    struct Anchor: UIViewRepresentable {
        let scroller: ConversationScroller

        func makeUIView(context: Context) -> AnchorView {
            let view = AnchorView()
            view.isUserInteractionEnabled = false
            view.scroller = scroller
            return view
        }

        func updateUIView(_ view: AnchorView, context: Context) { view.scroller = scroller }
    }

    final class AnchorView: UIView {
        weak var scroller: ConversationScroller?

        override func didMoveToWindow() {
            super.didMoveToWindow()
            guard window != nil else { return }
            var ancestor = superview
            while let view = ancestor, !(view is UIScrollView) { ancestor = view.superview }
            if let scrollView = ancestor as? UIScrollView { scroller?.attach(scrollView) }
        }
    }

    private func attach(_ scrollView: UIScrollView) {
        guard scrollView !== self.scrollView else { return }
        self.scrollView = scrollView
        observations = [
            scrollView.observe(\.contentOffset, options: [.old, .new]) { [weak self] _, change in
                guard change.oldValue != change.newValue else { return }
                MainActor.assumeIsolated { self?.moved() }
            },
            // The content's size follows the rows' layout; a place is only reached once both are there.
            scrollView.observe(\.contentSize, options: [.old, .new]) { [weak self] _, change in
                guard change.oldValue != change.newValue else { return }
                MainActor.assumeIsolated { self?.keepHeldPlace() }
            },
        ]
        keepHeldPlace()
    }

    /// The offsets measured from the top of the scrollable range.
    private func geometry(_ scrollView: UIScrollView) -> ConversationFollow.Geometry {
        let inset = scrollView.adjustedContentInset
        return ConversationFollow.Geometry(offset: scrollView.contentOffset.y + inset.top,
                                           bottomOffset: scrollView.contentSize.height + inset.top + inset.bottom - scrollView.bounds.height)
    }

    private func moved() {
        guard let scrollView, scrollView.window != nil else { return }
        let byReader = scrollView.isTracking || scrollView.isDragging || scrollView.isDecelerating
        let geometry = geometry(scrollView)
        lastGeometry = geometry
        follow.scrolled(to: geometry, byReader: byReader)
    }

    /// The conversation is on screen: at the place the reader left, else as it was,
    /// and at its end the first time.
    func open(at position: ReadingPosition?) {
        defer { hasOpened = true }
        switch position {
        case .rows:
            place = position
            follow.hold()
            keepHeldPlace()
        case .end: resume()
        case nil: if !hasOpened { resume() }
        }
    }

    /// The rows were laid out.
    func laidOut(_ rows: [ReadingPosition.Row]) {
        self.rows = rows
        keepHeldPlace()
    }

    /// Keeps the reader where they are until they move: content is about to arrive above them.
    func hold() {
        guard let current else { return }
        place = .place(at: current, rows: rows)
        follow.hold()
    }

    private func keepHeldPlace() {
        guard follow.isHolding, let scrollView, let offset = place?.offset(in: rows) else { return }
        let inset = scrollView.adjustedContentInset
        let end = scrollView.contentSize.height + inset.bottom - scrollView.bounds.height
        let target = max(-inset.top, min(CGFloat(offset) - inset.top, end))
        if abs(scrollView.contentOffset.y - target) > 0.5 { scrollView.contentOffset.y = target }
    }

    /// Content the reader has scrolled past grew: what they look at moves with it.
    func keepPlace(past growth: ContentGrowth) {
        // A held place moves with its row.
        guard !follow.isHolding else { return }
        guard let scrollView, growth.footBefore <= 0, growth.delta != 0, !scrollView.isTracking, !scrollView.isDecelerating else { return }
        scrollView.contentOffset.y += growth.delta
    }

    /// A send: follow again from the end the screen is scrolling to.
    func resume() {
        follow.jumped(to: current ?? ConversationFollow.Geometry(offset: 0, bottomOffset: 0))
    }

    /// The screen is about to take the reader elsewhere on purpose.
    func release() { follow.release() }
}

/// The branch chip (RunStatusPill): branch → target, diff stats, commits behind.
/// Tap opens Source Control; a long press shows the chip's facts.
private struct RunStatusChip: View {
    let branch: String
    let target: String?
    let additions: Int
    let deletions: Int
    let behind: Int
    let open: (() -> Void)?
    let facts: () -> Void

    var body: some View {
        HStack(spacing: 6) {
            Icon(.gitBranch, size: 15)
            Text(branch).lineLimit(1).truncationMode(.tail)
            if let target, target != branch {
                Text("→").foregroundStyle(Palette.t300)
                Text(target).foregroundStyle(Palette.t200).lineLimit(1).fixedSize()
            }
            if additions > 0 || deletions > 0 {
                (Text("+\(additions)").foregroundColor(Palette.emerald600) + Text(" ") + Text("-\(deletions)").foregroundColor(Palette.red500))
                    .textStyle(.code(12))
                    .fixedSize()
            }
            if behind > 0 {
                Text("↓\(behind)").textStyle(TextStyle(size: 11, weight: 500)).foregroundStyle(Palette.t300)
                    .padding(.horizontal, 6).padding(.vertical, 2)
                    .background(RoundedRectangle(cornerRadius: 4).fill(Palette.bg80))
                    .fixedSize()
            }
        }
        .textStyle(.chip)
        .foregroundStyle(Palette.fg)
        .padding(.horizontal, 10)
        .frame(height: 32)
        .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Palette.border))
        .frame(minHeight: 44)
        .contentShape(Rectangle())
        .onTapGesture { open?() }
        .onLongPressGesture(minimumDuration: 0.48) { facts() }
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(.isButton)
        .accessibilityLabel("Open Source Control")
        .accessibilityValue(branch)
        .accessibilityAction(named: "Show details") { facts() }
    }
}

/// The right-edge rail of past prompts (conversation-message-nav.tsx): one tick
/// per prompt, the current one longer. Tapping opens the list.
private struct MessageNavTicks: View {
    let count: Int
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            VStack(alignment: .trailing, spacing: 6) {
                ForEach(0..<count, id: \.self) { index in
                    let active = index == count - 1
                    Capsule().fill(active ? Palette.fg : Palette.t300.opacity(0.4)).frame(width: active ? 16 : 10, height: 2)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 10)
            .frame(minWidth: 44, minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .padding(.trailing, 2)
        .accessibilityLabel("Jump to a past message")
    }
}

/// `.findbar` (conversation-find-bar.tsx).
private struct FindBar: View {
    @Bindable var model: SessionModel
    @FocusState private var focused: Bool

    var body: some View {
        let total = model.findMatches.count
        HStack(spacing: 2) {
            Icon(.search, size: 15).foregroundStyle(Palette.t300)
            TextField("", text: $model.findQuery, prompt: Text("Find in conversation...").foregroundStyle(Palette.t300))
                .textStyle(TextStyle(size: 15))
                .foregroundStyle(Palette.fg)
                .focused($focused)
                .submitLabel(.search)
                .onSubmit { model.stepFind(1); focused = true }
                .onChange(of: model.findQuery) { _, _ in model.findIndex = 0 }
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
                .frame(height: 36)
                .accessibilityLabel("Find in conversation")
            if !model.findQuery.trimmingCharacters(in: .whitespaces).isEmpty {
                Text(ConversationFind.counter(current: model.findIndex, total: total))
                    .textStyle(TextStyle(size: 12.5, tabular: true)).foregroundStyle(Palette.t300).padding(.horizontal, 4)
            }
            findButton(.arrowUp, "Previous match") { model.stepFind(-1) }
            findButton(.arrowDown, "Next match") { model.stepFind(1) }
            findButton(.x, "Close find bar") { model.toggleFind() }
        }
        .padding(.leading, 10)
        .padding(.trailing, 4)
        .padding(.vertical, 3)
        .background(RoundedRectangle(cornerRadius: 8).surface(Palette.bg, elevation: .floating))
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.border))
        .onAppear { focused = true }
    }

    private func findButton(_ icon: LucideName, _ label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) { Icon(icon, size: 16).frame(width: 36, height: 44).contentShape(Rectangle()) }
            .buttonStyle(PressableStyle())
            .foregroundStyle(Palette.t200)
            .accessibilityLabel(label)
    }
}
