import ChroAPI
import ChroDomain
import ChroServices
import SwiftUI
import UIKit

/// What the timeline asks its screen to do.
struct TimelineActions {
    var openSession: (String) -> Void
    /// "Continue in a new session from here"; nil where the session cannot continue.
    var continueFromRun: ((String) -> Void)?
    var viewImage: (_ name: String, _ path: String) -> Void
    /// The Retry of an error that stopped a turn; nil where the session cannot send.
    var retry: ((_ prompt: String) -> Void)?
}

/// The conversation (conversation-view.tsx): one block per user turn, its prompt
/// pinned while the turn's response scrolls under it. Every loaded row is laid
/// out at its own height: a lazy stack estimates the rows it has not drawn, and
/// opened at its end it can place and measure them over and over without
/// settling. The runs loaded at a time bound the rows (history paging).
struct ConversationTimeline: View {
    @Bindable var model: SessionModel
    let session: SessionSummary
    let conversation: SessionConversation
    let actions: TimelineActions
    /// Lines a collapsed prompt keeps: one when the visible conversation is too short for two.
    var promptLines = 2
    /// The automation runs that divide the conversation; nil for a session no automation runs in.
    var runs: RunTimelineRuns?

    /// The gutter sits inside every row, so a pinned prompt's background spans the full width.
    static let gutter: CGFloat = 12

    var body: some View {
        let turns = ConversationLayout.turns(conversation.entries, approvalOnCard: approvalOnCard)
        let find = model.findState
        let positions = Dictionary(turns.enumerated().map { ($1.id, $0) }, uniquingKeysWith: { first, _ in first })
        VStack(alignment: .leading, spacing: 0) {
            if conversation.hasEarlierHistory {
                // conversation-view.tsx history loader.
                Button { model.loadEarlierHistory() } label: {
                    Text(model.isLoadingEarlier ? "Loading earlier history..." : "Load earlier history")
                        .textStyle(TextStyle(size: 13, weight: 500))
                        .foregroundStyle(Palette.t300)
                        .padding(.horizontal, 12)
                        .frame(minHeight: 44)
                        .contentShape(Rectangle())
                }
                .buttonStyle(PressableStyle())
                .disabled(model.isLoadingEarlier)
                .frame(maxWidth: .infinity)
                .padding(.bottom, 16)
            }
            if let origin = conversation.continuation {
                if let inherited = origin.nativeEntries {
                    ForEach(ConversationLayout.turns(inherited)) { turn in
                        turnView(turn, showsActions: true, isInherited: true, find: find)
                    }
                } else if case .digest(let user, let assistant) = origin.history {
                    DigestSummary(user: user, assistant: assistant).padding(.horizontal, Self.gutter)
                }
                ForkBoundary(origin: origin) { actions.openSession(origin.sourceSessionID) }.padding(.horizontal, Self.gutter)
            }
            if let runs, !runs.runs.isEmpty {
                let now = Date.now
                ForEach(arrange(turns, runs), id: \.key) { block in
                    blockView(block, runs: runs, now: now, find: find) { turn, hideRequest in
                        ownTurn(turn, position: positions[turn.id] ?? 0, count: turns.count, hideRequest: hideRequest, find: find)
                    }
                }
            } else {
                ForEach(turns) { turn in
                    ownTurn(turn, position: positions[turn.id] ?? 0, count: turns.count, hideRequest: false, find: find)
                }
            }
        }
        .padding(.bottom, 16)
        .coordinateSpace(.named(ConversationRows.space))
    }

    private func ownTurn(_ turn: ConversationTurn, position: Int, count: Int, hideRequest: Bool, find: SessionModel.FindState?) -> some View {
        turnView(turn, showsActions: ConversationLayout.showsMessageActions(turnIndex: position, turnCount: count, isRunning: session.isRunning),
                 isInherited: false, isAtWork: session.isRunning && position == count - 1, hideRequest: hideRequest, find: find)
    }

    /// The turns divided by the automation's runs (conversation-view.tsx `RunTimelineGroups`).
    private func arrange(_ turns: [ConversationTurn], _ runs: RunTimelineRuns) -> [TimelineBlock<ConversationTurn>] {
        // Runs seen at work stay unfolded when they turn out quiet: nothing folds away under the reader.
        for run in runs.runs where run.outcome == .running { model.watchedRuns.insert(run.id) }
        return RunTimeline.arrange(turns, describe: Self.describe, runs: runs.runs, keepOpen: model.watchedRuns)
    }

    private static func describe(_ turn: ConversationTurn) -> TimelineTurn {
        let first = turn.prompt ?? turn.segments.first.flatMap { segment -> ConversationEntry? in
            switch segment {
            case .entry(let entry): entry
            case .steps(let steps): steps.entries.first
            }
        }
        return TimelineTurn(key: turn.id, runID: first?.runID ?? turn.id, request: turn.prompt?.kind.userContent, at: turn.prompt?.timestamp)
    }

    @ViewBuilder private func blockView<Turn: View>(_ block: TimelineBlock<ConversationTurn>, runs: RunTimelineRuns, now: Date, find: SessionModel.FindState?,
                                                    turn: @escaping (ConversationTurn, Bool) -> Turn) -> some View {
        switch block {
        case .turns(_, let run, let hideRequest, let turns):
            if let run { RunDivider(run: run, timezone: runs.timezone, now: now) }
            ForEach(turns) { turn($0, hideRequest) }
        case .failed(_, let run):
            FailedRunRow(run: run, timezone: runs.timezone, now: now)
        case .quiet(let key, let folded):
            // A find reaches into folded runs, as the desktop's search unfolds them.
            let expanded = model.quietRunsOpen.contains(key) || find != nil
            QuietRunsHeader(runs: folded.map(\.run), timezone: runs.timezone, now: now, expanded: expanded) {
                if model.quietRunsOpen.contains(key) { model.quietRunsOpen.remove(key) } else { model.quietRunsOpen.insert(key) }
            }
            if expanded {
                ForEach(folded, id: \.run.id) { quiet in
                    if quiet.turns.isEmpty {
                        SkippedRunRow(run: quiet.run, timezone: runs.timezone, now: now)
                    } else {
                        RunDivider(run: quiet.run, timezone: runs.timezone, now: now)
                        ForEach(quiet.turns) { turn($0, false) }
                    }
                }
            } else {
                // The folded prompts stay reachable by "Jump to a past message".
                ForEach(folded.flatMap(\.turns)) { folded in Color.clear.frame(height: 0).id(folded.prompt?.id ?? folded.id) }
            }
        }
    }

    /// The MCP approval the card under the conversation is answering.
    private var approvalOnCard: String? {
        if case .mcp(let id, _)? = conversation.pendingApproval { return id }
        return nil
    }

    private func turnView(_ turn: ConversationTurn, showsActions: Bool, isInherited: Bool, isAtWork: Bool = false, hideRequest: Bool = false,
                          find: SessionModel.FindState?) -> some View {
        TurnView(model: model, turn: turn, actions: actions, showsActions: showsActions, isInherited: isInherited, promptLines: promptLines,
                 hideRequest: hideRequest, pendingApprovalID: conversation.pendingApproval?.approvalID, find: find)
            .equatable()
            .environment(\.isTextStreaming, isAtWork)
    }
}

/// One turn. Drawn again only when something it shows changed: while the last
/// turn streams, the ones before it stay as they are.
private struct TurnView: View, Equatable {
    @Bindable var model: SessionModel
    let turn: ConversationTurn
    let actions: TimelineActions
    let showsActions: Bool
    let isInherited: Bool
    let promptLines: Int
    /// The prompt repeats the one shown above (an automation's same request): left out, its place kept.
    let hideRequest: Bool
    let pendingApprovalID: String?
    let find: SessionModel.FindState?
    @State private var height: CGFloat = 0

    nonisolated static func == (a: TurnView, b: TurnView) -> Bool {
        MainActor.assumeIsolated {
            a.turn == b.turn && a.showsActions == b.showsActions && a.isInherited == b.isInherited && a.promptLines == b.promptLines
                && a.hideRequest == b.hideRequest && a.pendingApprovalID == b.pendingApprovalID && a.find == b.find && (a.actions.continueFromRun == nil) == (b.actions.continueFromRun == nil)
        }
    }

    /// An inherited turn is dimmed in its body only: a translucent pinned prompt would show the rows scrolling under it.
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let prompt = turn.prompt, hideRequest {
                // Where "Jump to a past message" and a find match land.
                Color.clear.frame(height: 0).id(prompt.id)
            } else if let prompt = turn.prompt {
                PromptCard(model: model, entry: prompt, highlight: highlight(for: prompt.id), collapsedLines: promptLines, isDimmed: isInherited,
                           viewImage: actions.viewImage)
                    .modifier(PinsWithinTurn(turnHeight: height))
                    .reportsPlace(prompt.id)
                    .zIndex(1)
                    .id(prompt.id)
            }
            ForEach(turn.segments) { segment in
                segmentView(segment)
                    .padding(.horizontal, ConversationTimeline.gutter)
                    .opacity(isInherited ? 0.8 : 1)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
    }

    private func highlight(for entryID: String) -> FindHighlight? {
        find.map { FindHighlight(query: $0.query, activeLocalIndex: $0.active?.entryID == entryID ? $0.active?.localIndex : nil) }
    }

    @ViewBuilder private func segmentView(_ segment: ConversationSegment) -> some View {
        switch segment {
        case .steps(let steps):
            StepsView(model: model, steps: steps, pendingApprovalID: pendingApprovalID)
                .padding(.bottom, 8)
                .reportsPlace(steps.id)
                .id(steps.id)
        case .entry(let entry):
            VStack(alignment: .leading, spacing: 0) {
                EntryView(entry: entry, highlight: highlight(for: entry.id), retry: actions.retry)
                if showsActions, entry.id == turn.lastAssistantEntryID, let content = entry.kind.assistantContent {
                    MessageActions(model: model, entryID: entry.id, copyText: content, time: turn.replyTime,
                                   onContinue: turn.anchorRunID.flatMap { run in actions.continueFromRun.map { action in { action(run) } } })
                }
            }
            .padding(.bottom, 8)
            .reportsPlace(entry.id)
            .id(entry.id)
        }
    }
}

/// Where the conversation's rows lie in its content, top to bottom: what a
/// reader's place is measured from.
struct ConversationRows: PreferenceKey {
    /// The conversation's content, whose top is 0 however it is scrolled.
    static let space = "conversation-content"
    static let defaultValue: [ReadingPosition.Row] = []
    static func reduce(value: inout [ReadingPosition.Row], nextValue: () -> [ReadingPosition.Row]) { value += nextValue() }
}

private extension View {
    func reportsPlace(_ id: String) -> some View {
        background {
            GeometryReader { proxy in
                let frame = proxy.frame(in: .named(ConversationRows.space))
                Color.clear.preference(key: ConversationRows.self, value: [ReadingPosition.Row(id: id, top: frame.minY, bottom: frame.maxY)])
            }
        }
    }
}

/// Keeps a turn's prompt at the top of the conversation while its response
/// scrolls under it (`sticky`), moving it as drawn without laying anything out again.
private struct PinsWithinTurn: ViewModifier {
    let turnHeight: CGFloat

    func body(content: Content) -> some View {
        content.visualEffect { effect, proxy in
            let scrolledPast = -proxy.frame(in: .scrollView(axis: .vertical)).minY
            return effect.offset(y: min(max(0, scrolledPast), max(0, turnHeight - proxy.size.height)))
        }
    }
}

// MARK: - Prompt card

/// `.ucard`: the turn's prompt on the gray card, pills above the text. A long
/// prompt collapses to its pills and two lines (one on a short screen), fading
/// into the card, and comments pinned on a page wait behind the fold; the chevron
/// that opens or closes it has its own strip at the card's foot.
struct PromptCard: View {
    @Bindable var model: SessionModel
    let entry: ConversationEntry
    let highlight: FindHighlight?
    var collapsedLines = 2
    /// An inherited prompt: the card and its text are muted, the pinned background stays opaque.
    var isDimmed = false
    let viewImage: (_ name: String, _ path: String) -> Void
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    private static let size: CGFloat = 15
    /// The gap below the last kept line, before the next one would start (conversation-view.tsx COLLAPSED_HEIGHT slack).
    private static let slack: CGFloat = 6

    private var style: TextStyle { TextStyle(size: Self.size, weight: 500) }
    private var lineSpacing: CGFloat { style.scaledSize(dynamicTypeSize) * 0.625 - 3 }

    /// The kept lines' height, from the prompt font's metrics rather than a measurement.
    private var collapsedTextHeight: CGFloat {
        let lines = CGFloat(max(1, collapsedLines))
        return lines * style.uiFont(dynamicTypeSize).lineHeight + (lines - 1) * lineSpacing
    }

    var body: some View {
        let content = PromptContent.parse(entry.kind.userContent ?? "")
        let keptHeight = collapsedTextHeight + Self.slack
        let textOverflows = (model.promptTextHeights[entry.id] ?? 0) > keptHeight + 1
        let overflows = textOverflows || !content.annotationCards.isEmpty
        let isOpen = model.promptsOpen.contains(entry.id)
        // A find match inside a collapsed prompt opens it.
        let expanded = isOpen || highlight?.activeLocalIndex != nil
        let collapsed = textOverflows && !expanded
        VStack(alignment: .leading, spacing: 4) {
            if !content.pills.isEmpty || expanded && !content.annotationCards.isEmpty {
                PromptAttachments(content: content, showsCards: expanded, viewImage: viewImage).padding(.top, 2)
            }
            promptText(content.text)
                .background(GeometryReader { proxy in Color.clear.preference(key: HeightKey.self, value: proxy.size.height) })
                .frame(height: collapsed ? keptHeight : nil, alignment: .top)
                .clipped()
                // Clipping hides the overflow but does not stop it taking touches meant for the rows below.
                .allowsHitTesting(!collapsed)
                .overlay(alignment: .bottom) {
                    if collapsed {
                        LinearGradient(colors: [Palette.bg80.opacity(0), Palette.bg80], startPoint: .top, endPoint: .bottom)
                            .frame(height: Self.slack * 2)
                            .allowsHitTesting(false)
                    }
                }
                .contentShape(Rectangle())
                // The desktop reveals the time and Copy under the pointer; a phone holds the prompt.
                .contextMenu {
                    Section(entry.timestamp.map(MessageTime.format) ?? "") {
                        Button("Copy") { UIPasteboard.general.string = PromptContent.copyText(entry.kind.userContent ?? "") }
                    }
                }
            // The chevron has its own strip at the card's foot: it never covers a line of the prompt.
            if overflows {
                Button { if isOpen { model.promptsOpen.remove(entry.id) } else { model.promptsOpen.insert(entry.id) } } label: {
                    Icon(.chevronDown, size: 16)
                        .rotationEffect(.degrees(expanded ? 180 : 0))
                        .foregroundStyle(Palette.t300)
                        .frame(maxWidth: .infinity, minHeight: 18)
                        .contentShape(Rectangle().inset(by: -13))
                }
                .buttonStyle(.plain)
                .accessibilityLabel(expanded ? "Collapse message" : "Expand message")
            }
        }
        .padding(.horizontal, 14)
        .padding(.top, 6)
        .padding(.bottom, overflows ? 2 : 6)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 6).fill(Palette.bg80))
        .opacity(isDimmed ? 0.8 : 1)
        .onPreferenceChange(HeightKey.self) { height in
            if abs(height - (model.promptTextHeights[entry.id] ?? 0)) > 0.5 { model.promptTextHeights[entry.id] = height }
        }
        .padding(.horizontal, ConversationTimeline.gutter)
        .padding(.top, 4)
        .background(Palette.bg)
    }

    private func promptText(_ text: String) -> some View {
        var builder = InlineTextBuilder(size: Self.size, dynamicTypeSize: dynamicTypeSize, weight: 500, highlight: highlight)
        let attributed = builder.leaf(text, font: style.font(dynamicTypeSize), color: Palette.fg)
        return Text(attributed)
            .lineSpacing(lineSpacing)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
    }

    private struct HeightKey: PreferenceKey {
        static let defaultValue: CGFloat = 0
        static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
    }
}

/// What a prompt carries above its text (UserMessageContent): pills, then the comments pinned on pages.
struct PromptAttachments: View {
    let content: PromptContent
    var showsCards = true
    /// Opens an attached image; nil where a pill only names it.
    let viewImage: ((_ name: String, _ path: String) -> Void)?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !content.pills.isEmpty {
                FlowLayout(spacing: 6) {
                    ForEach(Array(content.pills.enumerated()), id: \.offset) { _, attachment in pill(attachment) }
                }
            }
            if showsCards {
                ForEach(Array(content.annotationCards.enumerated()), id: \.offset) { _, card in PageAnnotationsCard(card: card) }
            }
        }
    }

    @ViewBuilder private func pill(_ attachment: PromptAttachment) -> some View {
        switch attachment {
        case .image(let name, let path):
            if let viewImage {
                Button { viewImage(name, path) } label: { PillLabel(icon: .image, text: name, skill: false).pillHitArea() }
                    .buttonStyle(.plain)
                    .accessibilityLabel(name)
            } else {
                PillLabel(icon: .image, text: name, skill: false)
            }
        case .skill:
            PillLabel(icon: .hammer, text: attachment.label, skill: true)
        case .session(let id):
            SessionReferencePill(id: id, fallback: attachment.label)
        case .file(_, let isDirectory):
            PillLabel(icon: isDirectory ? .folder : .fileText, text: attachment.label, skill: false)
        case .annotations:
            EmptyView()
        }
    }
}

/// A referenced session, read as its title the way a mention in prose is, with
/// its preview on a long press. A session the phone does not hold keeps its id.
private struct SessionReferencePill: View {
    let id: String
    let fallback: String
    @Environment(\.sessionPreviewsOpen) private var previewsOpen
    @Environment(\.externalScreens) private var external
    @Environment(WorkspaceStore.self) private var store
    @Environment(SheetPresenter.self) private var sheets

    var body: some View {
        if let session = store.session(id) {
            PillLabel(icon: .messageSquare, text: SessionMention.label(title: session.title, fallback: fallback), skill: false)
                .pillHitArea()
                .onLongPressGesture(minimumDuration: 0.48) { preview(session) }
                .accessibilityElement(children: .combine)
                .accessibilityAction(named: "Show details") { preview(session) }
                .accessibilityIdentifier("session-reference:\(id)")
        } else {
            PillLabel(icon: .messageSquare, text: fallback, skill: false)
        }
    }

    private func preview(_ session: SessionSummary) {
        guard previewsOpen else { return }
        UIImpactFeedbackGenerator(style: .medium).impactOccurred()
        SessionPreviewSheet.present(session, store: store, sheets: sheets, external: external)
    }
}

/// Comments pinned on a rendered page, as sent with a message (page-annotations-card.tsx):
/// each with the element it targets, which is what the agent acts on.
private struct PageAnnotationsCard: View {
    let card: PromptContent.AnnotationCard

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 6) {
                Icon(.mousePointerClick, size: 12)
                Text(card.heading).lineLimit(1)
            }
            .textStyle(TextStyle(size: 12.5))
            .foregroundStyle(Palette.t300)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            ForEach(Array(card.notes.enumerated()), id: \.offset) { index, note in
                Rectangle().fill(Palette.border).frame(height: 1)
                HStack(alignment: .top, spacing: 8) {
                    Text("\(index + 1)").textStyle(TextStyle(size: 10, weight: 600)).foregroundStyle(.white)
                        .frame(width: 16, height: 16).background(Circle().fill(Palette.noteBadge))
                        .padding(.top, 2)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(note.comment).textStyle(TextStyle(size: 14)).foregroundStyle(Palette.fg)
                        Text("\(note.element) · \(note.selector)").textStyle(.code(11)).foregroundStyle(Palette.t300).lineLimit(1)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .accessibilityElement(children: .combine)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Palette.bg)
        .clipShape(RoundedRectangle(cornerRadius: 6))
        .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.border))
    }
}

/// `.upill`: a prompt's attachment.
struct PillLabel: View {
    let icon: LucideName
    let text: String
    let skill: Bool

    var body: some View {
        HStack(spacing: 4) {
            Icon(icon, size: 12)
            Text(text).lineLimit(1)
        }
        .textStyle(TextStyle(size: 12.5))
        .foregroundStyle(skill ? Palette.skillPillText : Palette.textLink)
        .padding(.horizontal, 6)
        .padding(.vertical, 2)
        .background(RoundedRectangle(cornerRadius: 4).fill(skill ? Palette.skillPillFill : Palette.pillFill))
    }
}

private extension View {
    /// A pill takes the finger past its edges, without pushing the pills beside it apart.
    func pillHitArea() -> some View { contentShape(Rectangle().inset(by: -10)) }
}

/// When a message was sent or answered, in the phone's clock (formatMessageTime).
enum MessageTime {
    static func format(_ date: Date) -> String { date.formatted(.dateTime.hour().minute()) }
}

// MARK: - Entries

/// A segment that is not a timeline: assistant text, the Run with line,
/// system and error messages, raw output.
struct EntryView: View {
    let entry: ConversationEntry
    let highlight: FindHighlight?
    var retry: ((_ prompt: String) -> Void)?

    var body: some View {
        switch entry.kind {
        case .assistantMessage(let markdown):
            MarkdownView(markdown: markdown, highlight: highlight)
                .padding(.horizontal, 14)
                .padding(.vertical, 4)
                .textSelection(.enabled)
        case .systemMessage(let text):
            if let line = RunWithLine.parse(text) {
                RunWithRow(line: line)
            } else {
                CollapsibleMessage(text: text)
            }
        case .errorMessage(let text, let kind):
            ErrorCard(text: text, highlight: highlight, retry: kind.retryPrompt.flatMap { prompt in retry.map { retry in { retry(prompt) } } })
        case .stdout(let text):
            Text(text).textStyle(.code(13)).foregroundStyle(Palette.fg).padding(.horizontal, 14).padding(.vertical, 4)
        case .stderr(let text):
            Text(text).textStyle(.code(13)).foregroundStyle(Palette.destructive).padding(.horizontal, 14).padding(.vertical, 4)
        case .userMessage(let text):
            Text(PromptContent.parse(text).text).textStyle(TextStyle(size: 15, weight: 500)).padding(.horizontal, 14)
        case .thinking, .loading, .toolUse:
            EmptyView()
        }
    }
}

/// `.runwith`: "Run with  Haiku 5.5  reasoning effort:  High".
struct RunWithRow: View {
    let line: RunWithLine

    var body: some View {
        HStack(spacing: 6) {
            Text("Run with")
            Text(line.model).fontWeight(.medium)
            if let effort = line.effort {
                Text("reasoning effort:")
                Text(effort).fontWeight(.medium)
            }
        }
        .textStyle(TextStyle(size: 13))
        .foregroundStyle(Palette.t300)
        .padding(.horizontal, 14)
        .padding(.vertical, 6)
        .accessibilityElement(children: .combine)
    }
}

/// A multi-line system message collapses to its first line (CollapsibleEntry).
struct CollapsibleMessage: View {
    let text: String
    @State private var open = false

    var body: some View {
        let notice = CollapsibleNotice(text)
        CollapsibleRow(notice: notice, isOpen: open, chevron: Palette.t300) { open.toggle() } content: {
            MarkdownView(markdown: notice.shown(isOpen: open), size: 14, color: Palette.t300)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 4)
    }
}

/// A notice and the chevron that opens it: the chevron toggles, and so does the
/// text around the links it holds.
private struct CollapsibleRow<Content: View>: View {
    let notice: CollapsibleNotice
    let isOpen: Bool
    let chevron: Color
    let toggle: () -> Void
    @ViewBuilder let content: () -> Content

    var body: some View {
        HStack(alignment: .top, spacing: 6) {
            content()
            if notice.isCollapsible {
                Button(action: toggle) {
                    Icon(.chevronDown, size: 16).rotationEffect(.degrees(isOpen ? 0 : -90)).foregroundStyle(chevron)
                        .frame(width: 24, height: 24)
                        .contentShape(Rectangle().inset(by: -10))
                }
                .buttonStyle(.plain)
                .accessibilityLabel(isOpen ? "Collapse message" : "Expand message")
            }
        }
        .contentShape(Rectangle())
        .onTapGesture { if notice.isCollapsible { toggle() } }
    }
}

/// `.errcard`: an error message is the one red row of a conversation. A turn it
/// stopped can be taken up again with Retry.
struct ErrorCard: View {
    let text: String
    let highlight: FindHighlight?
    let retry: (() -> Void)?
    @State private var open = false

    var body: some View {
        let notice = CollapsibleNotice(text)
        // A find match in the folded lines opens them.
        let isOpen = open || highlight?.activeLocalIndex != nil
        VStack(alignment: .leading, spacing: 8) {
            CollapsibleRow(notice: notice, isOpen: isOpen, chevron: Palette.red500) { open.toggle() } content: {
                MarkdownView(markdown: notice.shown(isOpen: isOpen), color: Palette.destructive, highlight: highlight)
                    .textSelection(.enabled)
            }
            if let retry {
                Button(action: retry) {
                    HStack(spacing: 6) {
                        Icon(.refreshCw, size: 14)
                        Text("Retry")
                    }
                    .textStyle(TextStyle(size: 13, weight: 500))
                    .foregroundStyle(Palette.destructive)
                    .padding(.horizontal, 10)
                    .frame(height: 30)
                    .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Palette.destructive.opacity(0.4)))
                    .minimumHitArea()
                }
                .buttonStyle(.plain)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.horizontal, 14)
        .padding(.vertical, 6)
        .background(RoundedRectangle(cornerRadius: 4).fill(Palette.destructive.opacity(0.1)))
        .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Palette.destructive.opacity(0.4)))
    }
}

/// `.mact`: the time, Copy and "Continue in a new session from here", always visible on touch.
struct MessageActions: View {
    @Bindable var model: SessionModel
    let entryID: String
    let copyText: String
    let time: Date?
    let onContinue: (() -> Void)?

    var body: some View {
        let copied = model.copiedEntryID == entryID
        HStack(spacing: 0) {
            if let time {
                Text(MessageTime.format(time)).textStyle(TextStyle(size: 12, tabular: true)).padding(.leading, 8).padding(.trailing, 2)
            }
            Button {
                UIPasteboard.general.string = copyText
                model.copiedEntryID = entryID
                Task {
                    try? await Task.sleep(for: .seconds(1.5))
                    if model.copiedEntryID == entryID { model.copiedEntryID = nil }
                }
            } label: {
                Icon(copied ? .check : .copy, size: 15).frame(width: 44, height: 44).contentShape(Rectangle())
            }
            .buttonStyle(PressableStyle(cornerRadius: 4))
            .accessibilityLabel(copied ? "Copied" : "Copy")
            if let onContinue {
                Button(action: onContinue) {
                    Icon(.gitBranch, size: 15).frame(width: 44, height: 44).contentShape(Rectangle())
                }
                .buttonStyle(PressableStyle(cornerRadius: 4))
                .accessibilityLabel("Continue in a new session from here")
            }
        }
        .foregroundStyle(Palette.t300)
        .padding(.horizontal, 6)
    }
}

/// The boundary above a continued session's own turns.
struct ForkBoundary: View {
    let origin: ContinuationOrigin
    let open: () -> Void

    var body: some View {
        HStack(spacing: 12) {
            Rectangle().fill(Palette.border).frame(height: 1)
            Button(action: open) {
                HStack(spacing: 6) {
                    Icon(.gitBranch, size: 15)
                    Text(origin.linkTitle).textStyle(TextStyle(size: 14)).lineLimit(1).fixedSize()
                }
                .foregroundStyle(Palette.primary)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint(origin.sourceTitle ?? "")
            Rectangle().fill(Palette.border).frame(height: 1)
        }
        .padding(.horizontal, 4)
        .padding(.vertical, 16)
    }
}

/// A digest continuation: the source's last prompt and reply, muted.
struct DigestSummary: View {
    let user: String?
    let assistant: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let user { Text(user).fontWeight(.medium) }
            if let assistant { Text(assistant) }
        }
        .textStyle(TextStyle(size: 14, lineHeight: 1.625))
        .foregroundStyle(Palette.t300)
        .padding(.horizontal, 14)
        .padding(.bottom, 8)
    }
}

// MARK: - Steps

/// `.steps`: a run of working entries behind one header (thinking-steps.tsx).
struct StepsView: View {
    @Bindable var model: SessionModel
    let steps: StepsSegment
    let pendingApprovalID: String?

    var body: some View {
        let open = model.stepsOpen[steps.id] ?? steps.awaitingApproval
        let label = steps.headerText
        VStack(alignment: .leading, spacing: 0) {
            Button { model.stepsOpen[steps.id] = !open } label: {
                HStack(spacing: 6) {
                    if steps.isLive {
                        TextShimmer(text: label)
                    } else {
                        Text(label).textStyle(TextStyle(size: 14, weight: open ? 500 : 400)).lineLimit(1)
                            .foregroundStyle(open ? Palette.fg : Palette.t300)
                    }
                    Icon(.chevronRight, size: 15).foregroundStyle(Palette.t300).rotationEffect(.degrees(open ? 90 : 0))
                }
                .padding(8)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(PressableStyle())
            .accessibilityLabel(label)
            .accessibilityValue(open ? "Expanded" : "Collapsed")
            // The shimmer has no text of its own to read; UI tests find the working header by it.
            .accessibilityIdentifier(steps.isLive ? "steps-live" : "steps")
            if open {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(steps.entries.enumerated()), id: \.element.id) { index, entry in
                        StepRow(model: model, entry: entry, isLast: index == steps.entries.count - 1, pendingApprovalID: pendingApprovalID)
                    }
                }
            }
        }
        .padding(.horizontal, 6)
    }
}

/// `.step`: the icon column with its connector, then the step's body.
struct StepRow: View {
    @Bindable var model: SessionModel
    let entry: ConversationEntry
    let isLast: Bool
    let pendingApprovalID: String?

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            VStack(spacing: 4) {
                if case .loading = entry.kind {
                    BrailleSpinner().frame(height: 22)
                } else {
                    Circle().fill(Palette.t300.opacity(0.6)).frame(width: 6, height: 6).padding(.top, 7)
                }
                if !isLast { Rectangle().fill(Palette.border.opacity(0.6)).frame(width: 1).frame(maxHeight: .infinity) }
            }
            .frame(width: 14)
            VStack(alignment: .leading, spacing: 6) { content }
                .padding(.top, 1)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
    }

    @ViewBuilder private var content: some View {
        switch entry.kind {
        case .loading(let text):
            TextShimmer(text: ConversationLayout.loadingStepText(text))
        case .thinking(let text):
            MarkdownView(markdown: text, size: 14, color: Palette.t300)
        case .toolUse(let tool):
            let row = ToolRow(tool)
            if let plan = row.plan {
                PlanCard(plan: plan)
            } else if row.isQuestion {
                QuestionTranscriptRow(tool: tool, isDialogShown: { if case .pendingApproval(let id, _) = tool.status { return id == pendingApprovalID } else { return false } }())
            } else {
                ToolRowView(model: model, entryID: entry.id, row: row)
            }
        default:
            EmptyView()
        }
    }
}

/// `.toolrow`: label, summary and, when it has detail, the disclosure.
struct ToolRowView: View {
    @Bindable var model: SessionModel
    let entryID: String
    let row: ToolRow
    @Environment(\.externalScreens) private var external
    @Environment(\.pathLinkScope) private var pathLinkScope
    @Environment(Router.self) private var router
    @Environment(SheetPresenter.self) private var sheets

    private var pathLinks: PathLinkContext { PathLinkContext(links: external.pathLinks, scope: pathLinkScope) }

    /// conversation-view.tsx ToolSummaryText: when the summary is exactly the
    /// file the tool touched and that file resolves, it is a link to open it.
    private var summaryTarget: PathLinks.Target? {
        guard let path = row.linkedPath, row.summary == path else { return nil }
        return pathLinks.target(path)
    }

    var body: some View {
        let open = model.toolsOpen.contains(entryID) != row.startsExpanded
        VStack(alignment: .leading, spacing: 6) {
            if let target = summaryTarget, let summary = row.summary {
                linkedHeader(summary: summary, target: target, open: open)
            } else {
                header(open: open)
            }
            if let note = row.statusNote {
                switch note {
                case .pending(let text): Text(text).textStyle(TextStyle(size: 12)).foregroundStyle(Palette.t300)
                case .denied(let text): Text(text).textStyle(TextStyle(size: 12)).foregroundStyle(Palette.destructive)
                }
            }
            if open, row.canExpand, let detail = row.detail { ToolDetailView(detail: detail) }
        }
        .task(id: row.linkedPath) {
            guard let path = row.linkedPath, row.summary == path else { return }
            await pathLinks.resolve([path])
        }
    }

    private func toggle() {
        if model.toolsOpen.contains(entryID) { model.toolsOpen.remove(entryID) } else { model.toolsOpen.insert(entryID) }
    }

    /// The label toggles the detail; the blue path opens the file.
    private func linkedHeader(summary: String, target: PathLinks.Target, open: Bool) -> some View {
        HStack(spacing: 8) {
            Button(action: toggle) {
                HStack(spacing: 8) {
                    Icon(icon, size: 13)
                    Text(row.label).textStyle(TextStyle(size: 13, weight: 500)).lineLimit(1).fixedSize()
                }
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(!row.canExpand)
            .accessibilityLabel(row.label)
            .accessibilityValue(row.canExpand ? (open ? "Expanded" : "Collapsed") : "")
            Button { PathLinks.open(target, router: router, sheets: sheets, external: external) } label: {
                Text(summary).textStyle(.code(12)).lineLimit(1).truncationMode(.tail)
                    .foregroundStyle(Palette.blue600)
                    .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel(summary)
            .accessibilityAddTraits(.isLink)
            .accessibilityIdentifier("path-link:\(summary)")
            if row.canExpand {
                Button(action: toggle) {
                    Icon(.chevronDown, size: 13).rotationEffect(.degrees(open ? 0 : -90)).frame(minWidth: 24, minHeight: 44).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityHidden(true)
            }
        }
        .foregroundStyle(Palette.t300)
    }

    private func header(open: Bool) -> some View {
        Button(action: toggle) {
                HStack(spacing: 8) {
                    Icon(icon, size: 13)
                    Text(row.label).textStyle(TextStyle(size: 13, weight: 500)).lineLimit(1).fixedSize()
                    if let summary = row.summary {
                        Text(summary).textStyle(.code(12)).lineLimit(1).truncationMode(.tail)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    } else {
                        Spacer(minLength: 0)
                    }
                    if row.canExpand { Icon(.chevronDown, size: 13).rotationEffect(.degrees(open ? 0 : -90)) }
                }
                .foregroundStyle(Palette.t300)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(!row.canExpand)
            .accessibilityLabel([row.label, row.summary].compactMap { $0 }.joined(separator: " "))
            .accessibilityValue(row.canExpand ? (open ? "Expanded" : "Collapsed") : "")
    }

    private var icon: LucideName {
        switch row.icon {
        case .terminal: return .terminal
        case .eye: return .eye
        case .squarePen: return .squarePen
        case .squareCheck: return .squareCheckBig
        case .globe: return .globe
        case .search: return .search
        case .hammer: return .hammer
        }
    }
}

/// A plan the agent proposed, folded under its title (PlanPresentationCard).
private struct PlanCard: View {
    let plan: ToolRow.Plan
    @State private var open = false

    /// `border-400/40`, `bg-50 dark:bg-950/50`, `text-700 dark:text-300`.
    private var tint: (border: Color, fill: Color, text: Color) {
        switch plan.tone {
        case .proposed: return (Color(hex: 0x60A5FA), Palette.dynamic(ThemedColor(light: 0xEFF6FF, dark: 0x121B34)), Palette.dynamic(ThemedColor(light: 0x1D4ED8, dark: 0x93C5FD)))
        case .denied: return (Color(hex: 0xF87171), Palette.dynamic(ThemedColor(light: 0xFEF2F2, dark: 0x2E1313)), Palette.dynamic(ThemedColor(light: 0xB91C1C, dark: 0xFCA5A5)))
        case .timedOut: return (Color(hex: 0xFBBF24), Palette.dynamic(ThemedColor(light: 0xFFFBEB, dark: 0x2C1A0D)), Palette.dynamic(ThemedColor(light: 0xB45309, dark: 0xFCD34D)))
        }
    }

    var body: some View {
        let tint = tint
        VStack(alignment: .leading, spacing: 0) {
            Button { open.toggle() } label: {
                HStack(spacing: 6) {
                    Text("Plan").textStyle(TextStyle(size: 13, weight: 600)).frame(maxWidth: .infinity, alignment: .leading)
                    Icon(.chevronDown, size: 16).rotationEffect(.degrees(open ? 0 : -90))
                }
                .padding(.horizontal, 12)
                .frame(minHeight: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityLabel("Plan")
            .accessibilityValue(open ? "Expanded" : "Collapsed")
            if open {
                MarkdownView(markdown: plan.markdown, size: 14, color: tint.text).padding(.horizontal, 12).padding(.bottom, 8)
            }
        }
        .foregroundStyle(tint.text)
        .background(tint.fill)
        .clipShape(RoundedRectangle(cornerRadius: 4))
        .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(tint.border.opacity(0.4)))
    }
}

/// The expanded body of a tool row: command sections, file changes, arguments, todos.
struct ToolDetailView: View {
    let detail: ToolRow.Detail

    var body: some View {
        switch detail {
        case .command(let sections):
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(sections.enumerated()), id: \.offset) { _, section in
                    SectionTitle(text: section.title)
                    switch section.body {
                    case .code(let code):
                        ScrollView { Text(code).textStyle(.code(12.5)).foregroundStyle(Palette.fg).frame(maxWidth: .infinity, alignment: .leading) }
                            .frame(maxHeight: 190)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.horizontal, 12).padding(.vertical, 8)
                            .textSelection(.enabled)
                    case .note(let text):
                        Text(text).textStyle(TextStyle(size: 12.5)).foregroundStyle(Palette.t300).padding(.horizontal, 12).padding(.vertical, 8)
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.border.opacity(0.5)))
            .clipShape(RoundedRectangle(cornerRadius: 8))
        case .fileChanges(let path, let changes):
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(changes.enumerated()), id: \.offset) { _, change in FileChangeView(path: path, change: change) }
            }
        case .structured(let arguments, let result):
            VStack(alignment: .leading, spacing: 0) {
                if let arguments { SectionTitle(text: "Arguments", strong: true); StructuredValueView(value: StructuredValue(arguments)).padding(.horizontal, 12).padding(.vertical, 8) }
                if let result { SectionTitle(text: "Result", strong: true); StructuredValueView(value: StructuredValue(result)).padding(.horizontal, 12).padding(.vertical, 8) }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Palette.border))
        case .todos(let todos):
            VStack(alignment: .leading, spacing: 0) {
                SectionTitle(text: "Todos", strong: true)
                ForEach(Array(todos.enumerated()), id: \.offset) { _, todo in
                    Divider()
                    HStack(spacing: 8) {
                        Text(todo.status == "done" ? "✓" : "").textStyle(TextStyle(size: 10)).frame(width: 16, height: 16)
                            .overlay(Circle().strokeBorder(Palette.border))
                        Text(todo.content).frame(maxWidth: .infinity, alignment: .leading)
                        Text(todo.status).foregroundStyle(Palette.t300.opacity(0.8))
                    }
                    .textStyle(TextStyle(size: 12))
                    .padding(.horizontal, 12).padding(.vertical, 6)
                }
            }
            .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Palette.border))
        }
    }
}

private struct SectionTitle: View {
    let text: String
    var strong = false

    var body: some View {
        Text(text)
            .textStyle(TextStyle(size: 10, weight: strong ? 600 : 500, tracking: 0.05, uppercase: true))
            .foregroundStyle(Palette.t300)
            .padding(.horizontal, 12)
            .padding(.vertical, 3)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Palette.muted.opacity(strong ? 0.6 : 0.4))
    }
}

/// FileChangesList: a unified diff, a written file, a deletion or a rename.
private struct FileChangeView: View {
    let path: String
    let change: ToolFileChange

    var body: some View {
        switch change {
        case .edit(let diff):
            VStack(alignment: .leading, spacing: 4) {
                Text(path).textStyle(TextStyle(size: 12, weight: 500)).foregroundStyle(Palette.t300)
                ScrollView([.vertical]) {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(Array(ToolDiffLine.lines(diff).enumerated()), id: \.offset) { _, line in
                            DiffLine(line: line)
                        }
                    }
                    .padding(.vertical, 8)
                }
                .frame(maxHeight: 256)
                .fixedSize(horizontal: false, vertical: true)
                .background(RoundedRectangle(cornerRadius: 4).fill(Palette.muted.opacity(0.3)))
            }
        case .write(let content):
            VStack(alignment: .leading, spacing: 4) {
                Text("+ \(path)").textStyle(TextStyle(size: 12, weight: 500)).foregroundStyle(Palette.fileWritten)
                ScrollView {
                    Text(content).textStyle(.code(12)).foregroundStyle(Palette.fg.opacity(0.8))
                        .padding(12).frame(maxWidth: .infinity, alignment: .leading)
                }
                    .frame(maxHeight: 256)
                    .fixedSize(horizontal: false, vertical: true)
                    .background(Color.green.opacity(0.05))
                    .overlay(alignment: .leading) { Rectangle().fill(Color.green.opacity(0.5)).frame(width: 2) }
            }
        case .delete:
            Text("\u{2212} Deleted \(path)").textStyle(TextStyle(size: 12)).foregroundStyle(Palette.fileDeleted)
        case .rename(let newPath):
            Text("→ Renamed \(path) → \(newPath)").textStyle(TextStyle(size: 12)).foregroundStyle(Palette.textLink)
        }
    }
}

private struct DiffLine: View {
    let line: String

    var body: some View {
        let (fill, bar, color): (Color, Color?, Color) = {
            switch ToolDiffLine.kind(line) {
            case .hunk: return (Color.blue.opacity(0.05), nil, Palette.t300)
            case .added: return (Color.green.opacity(0.1), Color.green.opacity(0.5), Palette.diffAddedText)
            case .removed: return (Color.red.opacity(0.1), Color.red.opacity(0.5), Palette.diffRemovedText)
            case .context: return (.clear, nil, Palette.fg.opacity(0.8))
            }
        }()
        Text(line.isEmpty ? " " : line)
            .textStyle(.code(12))
            .foregroundStyle(color)
            .padding(.leading, 8)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(fill)
            .overlay(alignment: .leading) { if let bar { Rectangle().fill(bar).frame(width: 2) } }
    }
}

/// renderStructuredValue: keys in small caps, scalars in mono.
private struct StructuredValueView: View {
    let value: StructuredValue

    var body: some View {
        switch value {
        case .muted(let text):
            Text(text).textStyle(.code(11)).foregroundStyle(Palette.t300)
        case .scalar(let text):
            Text(text).textStyle(.code(11)).foregroundStyle(Palette.fg)
        case .block(let text):
            Text(text).textStyle(.code(11)).foregroundStyle(Palette.fg)
                .padding(.horizontal, 8).padding(.vertical, 4)
                .frame(maxWidth: .infinity, alignment: .leading)
                .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Palette.border.opacity(0.4)))
        case .headed(let line, let value):
            VStack(alignment: .leading, spacing: 8) {
                Text(line).textStyle(.code(11)).foregroundStyle(Palette.t300)
                StructuredValueView(value: value)
            }
        case .items(let items):
            VStack(alignment: .leading, spacing: 4) {
                ForEach(Array(items.enumerated()), id: \.offset) { _, item in
                    StructuredValueView(value: item).padding(.horizontal, 8).padding(.vertical, 4)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Palette.border.opacity(0.4)))
                }
            }
        case .fields(let fields):
            VStack(alignment: .leading, spacing: 4) {
                ForEach(Array(fields.enumerated()), id: \.offset) { _, field in
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        Text(field.key).textStyle(TextStyle(size: 10, tracking: 0.05, uppercase: true)).foregroundStyle(Palette.t300).frame(minWidth: 88, alignment: .leading)
                        StructuredValueView(value: field.value)
                    }
                }
            }
        }
    }
}

/// The AskUserQuestion row inside a timeline: a status line or the answer card.
struct QuestionTranscriptRow: View {
    let tool: ToolUse
    let isDialogShown: Bool

    var body: some View {
        let (arguments, result): (JSONValue?, JSONValue?) = {
            if case .tool(_, let arguments, let result) = tool.action { return (arguments, result) }
            return (nil, nil)
        }()
        let isError: Bool = { switch tool.status { case .failed, .denied: return true; default: return false } }()
        let state = QuestionTranscript.derive(questions: QuestionPrompt.questions(from: arguments), isPending: tool.status.isPendingApproval,
                                              isDialogShown: isDialogShown, result: result, isError: isError)
        switch state {
        case .asking:
            TextShimmer(text: "Asking question...", style: TextStyle(size: 13)).padding(.horizontal, 8)
        case .status(let label, let status):
            HStack(spacing: 8) {
                Text(label)
                Text("•").foregroundStyle(Palette.t300.opacity(0.5))
                Text(status).lineLimit(1)
            }
            .textStyle(TextStyle(size: 13))
            .foregroundStyle(Palette.t300)
            .frame(minHeight: 28)
            .padding(.horizontal, 8)
            .accessibilityElement(children: .combine)
        case .answeredWithoutEntries:
            Text("Question answered").textStyle(TextStyle(size: 13)).foregroundStyle(Palette.t300).frame(minHeight: 28).padding(.horizontal, 8)
        case .answered(let pairs):
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 6) {
                    Icon(.circleHelp, size: 15)
                    Text(state.cardTitle)
                }
                .textStyle(TextStyle(size: 13))
                .foregroundStyle(Palette.t300)
                .padding(.horizontal, 10)
                .frame(height: 32)
                Rectangle().fill(Palette.border).frame(height: 1)
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(Array(pairs.enumerated()), id: \.offset) { _, pair in
                        VStack(alignment: .leading, spacing: 2) {
                            Text(pair.question).fontWeight(.medium).foregroundStyle(Palette.fg)
                            Text(pair.answer).foregroundStyle(Palette.t300)
                        }
                    }
                }
                .textStyle(TextStyle(size: 13))
                .padding(10)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 8).fill(Palette.muted.opacity(0.3)))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.border))
            .padding(.horizontal, 8)
        }
    }
}
