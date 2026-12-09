import ChroDomain
import ChroServices
import SwiftUI
import UIKit

extension EnvironmentValues {
    /// The sessions and images the conversation on screen names; nil where none are looked up.
    @Entry var conversationReferences: ConversationReferences?
    /// Content the reader is not looking at changed height: the conversation keeps their place (`keepingReadersPlace`).
    @Entry var conversationGrew: (@MainActor @Sendable (ContentGrowth) -> Void)?
}

extension WorkspaceStore {
    /// The session a slug names, as the list holds it where it does.
    func mentionedSession(_ slug: String, in references: ConversationReferences?) -> SessionSummary? {
        references?.session(slug: slug).map { session($0.id) ?? $0 }
    }

    func mentionLabel(_ slug: String, in references: ConversationReferences?) -> String? {
        mentionedSession(slug, in: references).map { SessionMention.label(title: $0.title, fallback: slug) }
    }

    /// Opens a session the way the list does.
    func openSession(_ id: String, router: Router) {
        noteOpened(id)
        router.push(.session(id: id))
    }
}

/// components/agent-logo.tsx as a glyph inside a text.
@MainActor
enum AgentLogoGlyph {
    private static var cache: [String: UIImage] = [:]

    static func text(_ agent: AgentKind, side: CGFloat) -> Text {
        switch agent {
        case .claudeCode: return glyph("Brand/agent-claude", side: side, template: false)
        case .codex: return glyph("Brand/agent-codex", side: side, template: true)
        case .pi: return Text(verbatim: "π").font(.custom("Georgia", fixedSize: side * 19 / 24).weight(.bold))
        case .antigravity: return Text(verbatim: "A").font(.system(size: side * 19 / 24, weight: .bold))
        case .hermes: return Text(verbatim: "☤").font(.system(size: side * 20 / 24))
        default: return Text(verbatim: String(agent.displayName.prefix(1))).font(.system(size: side * 19 / 24, weight: .bold))
        }
    }

    /// An image inside a text is drawn at its own size, so it is made at the size, with the gap before the label.
    private static func glyph(_ name: String, side: CGFloat, template: Bool) -> Text {
        let key = "\(name)@\(side)"
        let image = cache[key] ?? UIGraphicsImageRenderer(size: CGSize(width: side + 3, height: side)).image { _ in
            guard let source = UIImage(named: name), source.size.width > 0, source.size.height > 0 else { return }
            let scale = min(side / source.size.width, side / source.size.height)
            let size = CGSize(width: source.size.width * scale, height: source.size.height * scale)
            source.draw(in: CGRect(x: (side - size.width) / 2, y: (side - size.height) / 2, width: size.width, height: size.height))
        }
        cache[key] = image
        return Text(Image(uiImage: image).renderingMode(template ? .template : .original)).baselineOffset(-1)
    }
}

/// Tap opens a session named in the text, a long press shows its preview
/// (session-mention.tsx; the long press stands for the pointer's hover).
struct SessionMentionTargets: ViewModifier {
    let hasMentions: Bool
    @Environment(\.conversationReferences) private var references
    @Environment(\.sessionPreviewsOpen) private var previewsOpen
    @Environment(WorkspaceStore.self) private var store
    @Environment(Router.self) private var router
    @Environment(SheetPresenter.self) private var sheets
    @Environment(\.externalScreens) private var external

    /// How far past its line a mention still takes the finger, within the line spacing.
    private static let slack: CGFloat = 5

    private struct Target: Identifiable {
        var id: String
        var slug: String
        var rect: CGRect
        /// The first line of a mention: the one VoiceOver reads.
        var isFirst: Bool
    }

    func body(content: Content) -> some View {
        if hasMentions {
            content.overlayPreferenceValue(Text.LayoutKey.self) { layouts in
                GeometryReader { proxy in
                    ForEach(targets(layouts, in: proxy)) { target in
                        if let session = store.mentionedSession(target.slug, in: references) { area(target, session) }
                    }
                }
            }
        } else {
            content
        }
    }

    private func area(_ target: Target, _ session: SessionSummary) -> some View {
        Color.clear
            .contentShape(Rectangle())
            .frame(width: target.rect.width, height: target.rect.height)
            // Ahead of the message's own text selection, which takes a long press too.
            .highPriorityGesture(LongPressGesture(minimumDuration: 0.48).onEnded { _ in preview(session) }.exclusively(before: TapGesture().onEnded { open(session) }))
            .accessibilityElement()
            .accessibilityHidden(!target.isFirst)
            .accessibilityLabel(session.title ?? target.slug)
            .accessibilityAddTraits(.isLink)
            .accessibilityIdentifier("session-mention:\(target.slug)")
            .accessibilityAction { open(session) }
            .accessibilityAction(named: "Show details") { preview(session) }
            .offset(x: target.rect.minX, y: target.rect.minY)
    }

    private func open(_ session: SessionSummary) {
        sheets.dismiss()
        store.openSession(session.id, router: router)
    }

    /// A session named inside a preview opens, but does not retarget the preview it is shown in.
    private func preview(_ session: SessionSummary) {
        guard previewsOpen else { return }
        UIImpactFeedbackGenerator(style: .medium).impactOccurred()
        SessionPreviewSheet.present(session, store: store, sheets: sheets, external: external)
    }

    private func targets(_ layouts: Text.LayoutKey.Value, in proxy: GeometryProxy) -> [Target] {
        var targets: [Target] = []
        for anchored in layouts {
            let origin = proxy[anchored.origin]
            for line in anchored.layout {
                var open: Target?
                for run in line {
                    let mention = run[SessionMentionAttribute.self]
                    let rect = run.typographicBounds.rect.offsetBy(dx: origin.x, dy: origin.y)
                    let key = mention.map { "\($0.slug):\($0.occurrence)" }
                    if let current = open, let key, current.id.hasPrefix(key + ":") {
                        open?.rect = current.rect.union(rect)
                    } else {
                        if let open { targets.append(open) }
                        open = mention.map { mention in
                            let lines = targets.filter { $0.id.hasPrefix("\(mention.slug):\(mention.occurrence):") }.count
                            return Target(id: "\(mention.slug):\(mention.occurrence):\(lines)", slug: mention.slug, rect: rect, isFirst: lines == 0)
                        }
                    }
                }
                if let open { targets.append(open) }
            }
        }
        return targets.map { target in
            var target = target
            target.rect = target.rect.insetBy(dx: 0, dy: -Self.slack)
            return target
        }
    }
}

extension EnvironmentValues {
    /// Off inside a preview: what it names does not open another over it.
    @Entry var sessionPreviewsOpen = true
}

// MARK: - Preview

/// The preview of a session as a sheet (session-preview.tsx): who ran it and
/// when, its turns, and the prompt and reply of the chosen one. The desktop's
/// turn rail stands beside the exchange; on a phone it stands above it.
struct SessionPreviewSheet: View {
    let session: SessionSummary
    let references: ConversationReferences
    @Environment(WorkspaceStore.self) private var store
    @Environment(Router.self) private var router
    @Environment(SheetPresenter.self) private var sheets
    @State private var turns: [ExchangeTurn]?
    @State private var latest: Loaded<SessionExchange> = .loading
    @State private var past: [String: Loaded<SessionExchange>] = [:]
    @State private var question: String?
    /// The chosen past turn; nil shows the newest.
    @State private var selected: String?
    @State private var promptOpen = false

    enum Loaded<Value> {
        case loading
        case loaded(Value)
        case failed
    }

    @MainActor static func present(_ session: SessionSummary, store: WorkspaceStore, sheets: SheetPresenter, external: ExternalScreens) {
        let references = ConversationReferences(conversation: store.services.conversation, paths: external.pathLinks?.resolver)
        sheets.present {
            SessionPreviewSheet(session: store.session(session.id) ?? session, references: references)
                .environment(\.conversationReferences, references)
                .environment(\.pathLinkScope, PathLinks.Scope(projectID: session.projectID, sessionID: session.id))
                .environment(\.sessionPreviewsOpen, false)
        }
    }

    private var service: any ConversationService { store.services.conversation }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
            if let history = turns.flatMap(SessionHoverPreview.history) {
                rail(history)
            } else if turns == nil {
                Spinner(size: 14).foregroundStyle(Palette.t300).frame(maxWidth: .infinity).padding(.vertical, 10)
            }
            detail
        }
        .padding(.bottom, 8)
        .task(id: session.updatedAt) { await load() }
        .task(id: selected) { await loadSelected() }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(spacing: 8) {
                AgentLogo(agent: session.agent, size: 16)
                Text(session.title ?? "").textStyle(TextStyle(size: 16, weight: 600)).foregroundStyle(Palette.fg).lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                Text(RelativeTime.format(session.updatedAt)).textStyle(TextStyle(size: 13, tabular: true)).foregroundStyle(Palette.t300)
                DoneButton { sheets.dismiss() }
            }
            if let provenance = SessionHoverPreview.provenance(forkedFrom: session.forkedFromTitle,
                                                              delegatedFrom: session.delegatedFromID.flatMap { store.session($0)?.displayTitle }) {
                Text(provenance).textStyle(TextStyle(size: 13)).foregroundStyle(Palette.t300).lineLimit(1)
            }
        }
        .padding(.leading, 18)
        .padding(.trailing, 8)
    }

    private func rail(_ history: [ExchangeTurn]) -> some View {
        ScrollView {
            VStack(spacing: 2) {
                ForEach(history) { turn in
                    let isSelected = turn.id == (selected ?? history[0].id)
                    Button { select(turn.id == history[0].id ? nil : turn.id) } label: {
                        HStack(alignment: .firstTextBaseline, spacing: 8) {
                            Text(turn.prompt).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
                            Text(RelativeTime.format(turn.createdAt)).textStyle(TextStyle(size: 12, tabular: true)).foregroundStyle(Palette.t300)
                        }
                        .textStyle(TextStyle(size: 14))
                        .foregroundStyle(isSelected ? Palette.fg : Palette.t300)
                        .padding(.horizontal, 10)
                        .frame(minHeight: 44)
                        .background(RoundedRectangle(cornerRadius: 6).fill(isSelected ? Palette.bg80 : .clear))
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(PressableStyle())
                    .accessibilityAddTraits(isSelected ? .isSelected : [])
                }
            }
            .padding(.horizontal, 8)
        }
        .scrollBounceBehavior(.basedOnSize)
        .frame(maxHeight: 150)
        .fixedSize(horizontal: false, vertical: true)
        .padding(.bottom, 8)
        .overlay(alignment: .bottom) { Rectangle().fill(Palette.border.opacity(0.7)).frame(height: 1) }
    }

    @ViewBuilder private var detail: some View {
        switch selected.map({ past[$0] ?? .loading }) ?? latest {
        case .failed:
            note("Couldn't load the reply")
        case .loading:
            HStack(spacing: 8) {
                Spinner(size: 14)
                Text("Loading reply…")
            }
            .textStyle(TextStyle(size: 14))
            .foregroundStyle(Palette.t300)
            .padding(18)
        case .loaded(let exchange):
            switch SessionHoverPreview.Detail(exchange: exchange, pendingQuestion: question, isNewest: selected == nil) {
            case .empty: note("No reply yet")
            case .shown(let exchange, let question): shown(exchange, question: question)
            }
        }
    }

    private func note(_ text: String) -> some View {
        Text(text).textStyle(TextStyle(size: 14)).foregroundStyle(Palette.t300).padding(18)
    }

    private func shown(_ exchange: SessionExchange, question: String?) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                if let user = exchange.user, !user.isEmpty { PreviewPrompt(content: user, isOpen: $promptOpen) }
                if let question {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Waiting for your answer").textStyle(TextStyle(size: 12, weight: 500)).foregroundStyle(Palette.t300)
                        Text(question).textStyle(TextStyle(size: 14)).foregroundStyle(Palette.fg)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.border))
                }
                if let assistant = exchange.assistant, !assistant.isEmpty {
                    MarkdownView(markdown: SessionHoverPreview.reply(assistant), size: 14, flatHeadings: true).padding(.horizontal, 4)
                }
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 12)
        }
        .scrollBounceBehavior(.basedOnSize)
        .frame(maxHeight: 400)
        .fixedSize(horizontal: false, vertical: true)
    }

    private func select(_ id: String?) {
        selected = id
        promptOpen = false
    }

    private func load() async {
        async let turns = try? service.exchangeTurns(sessionID: session.id)
        async let exchange = try? service.lastExchange(sessionID: session.id)
        async let pending = session.awaitingInput ? try? service.pendingQuestion(sessionID: session.id) : nil
        latest = await exchange.map(Loaded.loaded) ?? .failed
        question = await pending ?? nil
        self.turns = await turns ?? []
    }

    /// A past turn does not change, so it is asked for once.
    private func loadSelected() async {
        guard let selected else { return }
        if case .loaded? = past[selected] { return }
        past[selected] = .loading
        let exchange = try? await service.exchange(sessionID: session.id, turnID: selected)
        past[selected] = exchange.map(Loaded.loaded) ?? .failed
    }
}

/// A prompt inside a preview: its pills and text, long text folded.
private struct PreviewPrompt: View {
    let content: String
    @Binding var isOpen: Bool
    private static let foldedLines = 4

    var body: some View {
        let parsed = PromptContent.parse(content)
        VStack(alignment: .leading, spacing: 6) {
            PromptAttachments(content: parsed, viewImage: nil)
            if !parsed.text.isEmpty {
                Text(parsed.text).textStyle(TextStyle(size: 14, weight: 500)).foregroundStyle(Palette.fg)
                    .lineLimit(isOpen ? nil : Self.foldedLines)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(RoundedRectangle(cornerRadius: 6).fill(Palette.bg80))
        .contentShape(Rectangle())
        .onTapGesture { isOpen.toggle() }
    }
}
