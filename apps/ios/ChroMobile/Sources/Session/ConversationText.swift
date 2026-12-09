import ChroDomain
import ChroServices
import SwiftUI
import UIKit

/// components/braille-spinner.tsx: ⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏, one frame every 90 ms.
struct BrailleSpinner: View {
    private static let frames = Array("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏")

    var body: some View {
        TimelineView(.periodic(from: .now, by: 0.09)) { context in
            let frame = Int(context.date.timeIntervalSinceReferenceDate / 0.09) % Self.frames.count
            Text(String(Self.frames[frame]))
                .textStyle(.code(14))
                .foregroundStyle(Palette.t300.opacity(0.9))
        }
        .accessibilityHidden(true)
    }
}

/// Which find match is current, for highlighting text nodes.
struct FindHighlight: Equatable {
    var query: String
    /// The active match's index among this entry's matches.
    var activeLocalIndex: Int?
}

/// Colours the conversation's text takes from Tailwind's light and dark pairs.
extension Palette {
    /// `text-blue-600 dark:text-blue-400`: paths, code addresses and sessions a reply links.
    static let textLink = dynamic(ThemedColor(light: 0x2563EB, dark: 0x60A5FA))
    /// `bg-blue-50 dark:bg-blue-950`
    static let pillFill = dynamic(ThemedColor(light: 0xEFF6FF, dark: 0x172554))
    /// `text-emerald-700 dark:text-emerald-300`
    static let skillPillText = dynamic(ThemedColor(light: 0x047857, dark: 0x6EE7B7))
    /// `bg-emerald-50 dark:bg-emerald-950`
    static let skillPillFill = dynamic(ThemedColor(light: 0xECFDF5, dark: 0x022C22))
    /// `bg-blue-600 dark:bg-blue-500`: the number of a pinned comment.
    static let noteBadge = dynamic(ThemedColor(light: 0x2563EB, dark: 0x3B82F6))
    /// `text-green-700 dark:text-green-300`, `text-red-700 dark:text-red-300`: a diff's lines.
    static let diffAddedText = dynamic(ThemedColor(light: 0x15803D, dark: 0x86EFAC))
    static let diffRemovedText = dynamic(ThemedColor(light: 0xB91C1C, dark: 0xFCA5A5))
    /// `text-emerald-600 dark:text-emerald-400`, `text-red-600 dark:text-red-400`: a written and a deleted file.
    static let fileWritten = dynamic(ThemedColor(light: 0x059669, dark: 0x34D399))
    static let fileDeleted = dynamic(ThemedColor(light: 0xDC2626, dark: 0xF87171))
}

/// A session named in a text: carried by its run, so its place in the laid out text is known.
struct SessionMentionAttribute: TextAttribute {
    var slug: String
    /// Tells two mentions of one session in one text apart.
    var occurrence: Int
}

/// Builds a text from inline runs, highlighting find matches text node by text node.
@MainActor
struct InlineTextBuilder {
    var size: CGFloat
    /// The reader's text size: every font the builder makes scales with it.
    var dynamicTypeSize: DynamicTypeSize
    var weight: CGFloat = 400
    var color: Color = Palette.fg
    /// Slanted, as a quote is set (Inter has no italic face, so a browser slants it too).
    var oblique = false
    var highlight: FindHighlight?
    /// Whether a path opens something (path links).
    var opensPath: (String) -> Bool = { _ in false }
    /// The agent of a session named in the text, for its icon.
    var agent: (_ slug: String) -> AgentKind? = { _ in nil }
    /// Matches already counted in earlier text nodes of the same entry.
    private(set) var ordinal = 0
    private var mentions = 0

    init(size: CGFloat, dynamicTypeSize: DynamicTypeSize, weight: CGFloat = 400, color: Color = Palette.fg, highlight: FindHighlight?, startOrdinal: Int = 0) {
        self.size = size
        self.dynamicTypeSize = dynamicTypeSize
        self.weight = weight
        self.color = color
        self.highlight = highlight
        ordinal = startOrdinal
    }

    /// Inter at a mock size and weight, scaled to the reader's text size.
    func font(_ size: CGFloat, weight: CGFloat = 400) -> Font {
        let font = TextStyle(size: size, weight: weight).uiFont(dynamicTypeSize)
        guard oblique else { return Font(font) }
        return Font(UIFont(descriptor: font.fontDescriptor.withMatrix(CGAffineTransform(a: 1, b: 0, c: tan(14 * .pi / 180), d: 1, tx: 0, ty: 0)), size: font.pointSize))
    }

    /// The monospaced face at a mock size, scaled to the reader's text size.
    func codeFont(_ size: CGFloat) -> Font { TextStyle.code(size).font(dynamicTypeSize) }

    /// A mock size at the reader's text size (for line spacing).
    func scaled(_ size: CGFloat) -> CGFloat { TextStyle(size: size).scaledSize(dynamicTypeSize) }

    mutating func build(_ runs: [MarkdownDocument.Run]) -> Text {
        var text = Text(verbatim: "")
        var open = AttributedString()
        for run in runs {
            if case .session(let slug, let label) = run.content {
                text = text + Text(open) + mention(slug, label: label, style: run.style)
                open = AttributedString()
            } else {
                open += attributed(run)
            }
        }
        return text + Text(open)
    }

    private func color(_ style: MarkdownDocument.Style) -> Color { style.contains(.emphasis) ? color.opacity(0.8) : color }

    private mutating func attributed(_ run: MarkdownDocument.Run) -> AttributedString {
        let isCode: Bool = { if case .code = run.content { return true } else { return false } }()
        var weight = run.style.contains(.strong) ? max(weight, 600) : weight
        var tint = color(run.style)
        var url: URL?
        switch run.content {
        case .lineBreak:
            return AttributedString("\n")
        case .wikilink(let path, _):
            url = PathLinks.url(for: .note(path))
            tint = Palette.blue600
        case .code(let text) where run.link == nil:
            // markdown.tsx: an address reads as a link wherever it is written; a path once it is known to exist.
            if let address = WebAddress.resolve(text) { url = address } else if opensPath(text) { url = PathLinks.url(for: .path(text)) }
            if url != nil { tint = Palette.textLink }
        default:
            guard let link = run.link else { break }
            switch LinkDestination(link) {
            case .web(let address):
                url = address
                tint = Palette.blue600
            case .anchor:
                tint = Palette.blue600
            case .path(let path) where opensPath(path):
                url = PathLinks.url(for: .path(path))
                tint = Palette.textLink
            case .path:
                break
            }
            if tint != color(run.style), !isCode { weight = max(weight, 500) }
        }
        var piece = leaf(run.node ?? "", font: isCode ? codeFont(size - 2) : font(size, weight: weight), color: tint)
        if run.style.contains(.strikethrough) { piece.strikethroughStyle = .single }
        piece.link = url
        if isCode { piece.mergeAttributes(AttributeContainer().backgroundColor(Palette.muted), mergePolicy: .keepCurrent) }
        return piece
    }

    /// session-mention.tsx: the agent's icon and the label, inline so a long label wraps with the sentence.
    private mutating func mention(_ slug: String, label: String, style: MarkdownDocument.Style) -> Text {
        mentions += 1
        let piece = leaf(label, font: font(size, weight: style.contains(.strong) ? 600 : 500), color: Palette.textLink)
        let icon = agent(slug).map { AgentLogoGlyph.text($0, side: scaled(12)) + Text(verbatim: "\u{202F}") } ?? Text(verbatim: "")
        return (icon.foregroundStyle(Palette.textLink) + Text(piece)).customAttribute(SessionMentionAttribute(slug: slug, occurrence: mentions))
    }

    /// One text node: plain text with its find matches tinted.
    mutating func leaf(_ text: String, font: Font, color: Color) -> AttributedString {
        var piece = AttributedString(text)
        piece.font = font
        piece.foregroundColor = color
        guard let highlight else { return piece }
        for range in ConversationFind.ranges(of: highlight.query, in: text) {
            let active = highlight.activeLocalIndex == ordinal
            ordinal += 1
            guard let lower = AttributedString.Index(range.lowerBound, within: piece),
                  let upper = AttributedString.Index(range.upperBound, within: piece) else { continue }
            piece[lower..<upper].backgroundColor = Palette.primary.opacity(active ? 0.5 : 0.25)
        }
        return piece
    }
}

/// Markdown an agent wrote (components/markdown.tsx): paragraphs, headings,
/// lists, quotes, code blocks, tables, images and rules at the conversation's reading size.
struct MarkdownView: View {
    let markdown: String
    var size: CGFloat = 15
    var color: Color = Palette.fg
    var highlight: FindHighlight?
    /// Every heading at body size in bold, for previews where document-scale headings would shout.
    var flatHeadings = false

    @Environment(\.externalScreens) private var external
    @Environment(\.pathLinkScope) private var pathLinkScope
    @Environment(\.conversationReferences) private var references
    @Environment(\.isTextStreaming) private var isStreaming
    @Environment(WorkspaceStore.self) private var store
    @Environment(Router.self) private var router
    @Environment(SheetPresenter.self) private var sheets

    private var pathLinks: PathLinkContext { PathLinkContext(links: external.pathLinks, scope: pathLinkScope) }

    var body: some View {
        let document = MarkdownDocument.parsed(markdown)
        let named = references == nil ? document : document.namingSessions { store.mentionLabel($0, in: references) }
        MarkdownBlocks(blocks: named.blocks, style: MarkdownStyle(size: size, color: color, flatHeadings: flatHeadings, highlight: highlight,
                                                                 ordinals: highlight.map { named.firstMatchOrdinals(of: $0.query) } ?? [],
                                                                 unfinishedCode: isStreaming ? named.unfinishedCodeIndex(in: markdown) : nil))
            .frame(maxWidth: .infinity, alignment: .leading)
            .openingPathLinks(pathLinks, router: router, sheets: sheets, external: external)
            // markdown.tsx waits 150 ms for streamed text to settle before asking about what it names.
            .task(id: ReferenceTask(markdown: markdown, scope: pathLinkScope)) {
                let paths = Self.pathCandidates(document), slugs = references == nil ? [] : document.sessionSlugCandidates
                guard !paths.isEmpty || !slugs.isEmpty, (try? await Task.sleep(for: .milliseconds(150))) != nil else { return }
                async let pathsResolved: Void = pathLinks.resolve(paths)
                async let sessionsResolved: Void? = references?.resolveSessions(slugs)
                _ = await (pathsResolved, sessionsResolved)
            }
    }

    /// Every code span and link destination that may name a path; code blocks are never probed.
    static func pathCandidates(_ document: MarkdownDocument) -> [String] {
        document.proseTexts.flatMap(\.runs).compactMap { run in
            if let link = run.link {
                if case .path(let path) = LinkDestination(link) { return path }
                return nil
            }
            if case .code(let text) = run.content, WebAddress.resolve(text) == nil { return text }
            return nil
        }
    }

    /// What a message's references depend on: its text and where they resolve.
    private struct ReferenceTask: Equatable {
        var markdown: String
        var scope: PathLinks.Scope?
    }
}

/// How a Markdown text is set.
struct MarkdownStyle {
    var size: CGFloat
    var color: Color
    var flatHeadings: Bool
    var oblique = false
    var highlight: FindHighlight?
    /// The ordinal of each text's first find match, by the text's index.
    var ordinals: [Int]
    /// The code block still being written.
    var unfinishedCode: Int?

    var quoted: MarkdownStyle {
        var style = self
        style.oblique = true
        return style
    }

    func firstOrdinal(_ text: MarkdownDocument.Text) -> Int { ordinals.indices.contains(text.index) ? ordinals[text.index] : 0 }

    /// The reader is shown a find match in `text`.
    func holdsActiveMatch(_ text: MarkdownDocument.Text) -> Bool {
        guard let highlight, let active = highlight.activeLocalIndex else { return false }
        let first = firstOrdinal(text)
        return (first..<first + ConversationFind.count(of: highlight.query, in: text.nodes)).contains(active)
    }

    func lineSpacing(_ dynamicTypeSize: DynamicTypeSize) -> CGFloat { TextStyle(size: size).scaledSize(dynamicTypeSize) * 0.625 - 3 }
}

/// The blocks of a document, or of a list item or quote inside it.
private struct MarkdownBlocks: View {
    let blocks: [MarkdownDocument.Block]
    let style: MarkdownStyle
    var spacing: CGFloat = 12

    var body: some View {
        VStack(alignment: .leading, spacing: spacing) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { _, block in MarkdownBlock(block: block, style: style) }
        }
    }
}

private struct MarkdownBlock: View {
    let block: MarkdownDocument.Block
    let style: MarkdownStyle
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        switch block {
        case .paragraph(let text):
            MarkdownText(text: text, style: style)
        case .heading(let level, let text):
            let size = style.flatHeadings ? style.size : [20, 18, 16, 16, 14, 14][min(level, 6) - 1]
            MarkdownText(text: text, style: style, size: size, weight: 600, opacity: !style.flatHeadings && level >= 4 ? 0.8 : 1)
                .textCase(!style.flatHeadings && level == 6 ? .uppercase : nil)
                .padding(.top, style.flatHeadings ? 0 : level <= 2 ? 6 : 2)
        case .list(let ordered, let start, let items):
            VStack(alignment: .leading, spacing: 4) {
                ForEach(Array(items.enumerated()), id: \.offset) { offset, item in
                    HStack(alignment: .firstTextBaseline, spacing: 8) {
                        if let checked = item.checked {
                            Image(systemName: checked ? "checkmark.square" : "square").textStyle(TextStyle(size: style.size - 2)).foregroundStyle(style.color)
                        } else {
                            Text(ordered ? "\(start + offset)." : "•").textStyle(TextStyle(size: style.size)).foregroundStyle(style.color)
                                .frame(minWidth: 14, alignment: .trailing)
                        }
                        MarkdownBlocks(blocks: item.blocks, style: style, spacing: 4)
                    }
                }
            }
            .padding(.leading, 4)
        case .quote(let blocks):
            MarkdownBlocks(blocks: blocks, style: style.quoted)
                .opacity(0.8)
                .padding(.leading, 12)
                .overlay(alignment: .leading) { Rectangle().fill(Palette.t300.opacity(0.4)).frame(width: 2) }
        case .code(let language, let text) where DiagramSource.isDiagram(language: language) && text.index != style.unfinishedCode:
            DiagramBlock(source: text.plain, showsSource: style.holdsActiveMatch(text)) { codeText(text) }
        case .code(_, let text):
            codeText(text)
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: 6).fill(Palette.muted))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.border.opacity(0.5)))
        case .table(let alignments, let header, let rows):
            table(alignments, header, rows)
        case .rule:
            Rectangle().fill(Palette.muted).frame(height: 1).padding(.vertical, 12)
        }
    }

    private func codeText(_ text: MarkdownDocument.Text) -> some View {
        var builder = InlineTextBuilder(size: 12, dynamicTypeSize: dynamicTypeSize, color: style.color, highlight: style.highlight, startOrdinal: style.firstOrdinal(text))
        return Text(builder.leaf(text.plain, font: builder.codeFont(12), color: style.color))
            .lineSpacing(4)
            .fixedSize(horizontal: false, vertical: true)
    }

    /// Its columns share the width at hand (`MarkdownTable`); a cell measures its words in the font it is set in.
    private func table(_ alignments: [MarkdownDocument.Alignment], _ header: [MarkdownDocument.Text], _ rows: [[MarkdownDocument.Text]]) -> some View {
        MarkdownTable(
            header: zip(header, alignments).map { cell, alignment in
                MarkdownTable.Cell(content: MarkdownText(text: cell, style: style, size: 12, weight: 600, color: Palette.t300), alignment: alignment,
                                   longestWord: longestWord(of: cell, size: 12, weight: 600, transform: { $0.uppercased() }))
            },
            rows: rows.map { row in
                zip(row, alignments).map { cell, alignment in
                    MarkdownTable.Cell(content: MarkdownText(text: cell, style: style, size: 14, color: Palette.fg), alignment: alignment,
                                       longestWord: longestWord(of: cell, size: 14, weight: 400))
                }
            }
        )
    }

    private func longestWord(of cell: MarkdownDocument.Text, size: CGFloat, weight: CGFloat, transform: (String) -> String = { $0 }) -> CGFloat {
        let font = TextStyle(size: size, weight: weight).uiFont(dynamicTypeSize)
        return MarkdownTableColumns.unbreakableRuns(of: cell.plain).map { transform($0).size(withAttributes: [.font: font]).width }.max() ?? 0
    }
}

/// One text of the document; its images stand on lines of their own.
private struct MarkdownText: View {
    let text: MarkdownDocument.Text
    let style: MarkdownStyle
    var size: CGFloat?
    var weight: CGFloat = 400
    var color: Color?
    var opacity: Double = 1

    @Environment(\.externalScreens) private var external
    @Environment(\.pathLinkScope) private var pathLinkScope
    @Environment(\.conversationReferences) private var references
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(WorkspaceStore.self) private var store

    var body: some View {
        let pieces = text.pieces
        if pieces.count <= 1, case .text(let runs)? = pieces.first {
            words(runs, startOrdinal: style.firstOrdinal(text))
        } else if !pieces.isEmpty {
            VStack(alignment: .leading, spacing: 8) {
                ForEach(Array(pieces.enumerated()), id: \.offset) { offset, piece in
                    switch piece {
                    case .text(let runs): words(runs, startOrdinal: ordinal(before: offset, in: pieces))
                    case .image(let alt, let source): ReplyImageView(alt: alt, source: source)
                    }
                }
            }
        } else {
            Text(verbatim: "")
        }
    }

    private func ordinal(before offset: Int, in pieces: [MarkdownDocument.Text.Piece]) -> Int {
        guard let highlight = style.highlight else { return 0 }
        return style.firstOrdinal(text) + pieces.prefix(offset).reduce(0) { count, piece in
            guard case .text(let runs) = piece else { return count }
            return count + ConversationFind.count(of: highlight.query, in: runs.compactMap(\.node))
        }
    }

    private func words(_ runs: [MarkdownDocument.Run], startOrdinal: Int) -> some View {
        let links = PathLinkContext(links: external.pathLinks, scope: pathLinkScope)
        var builder = InlineTextBuilder(size: size ?? style.size, dynamicTypeSize: dynamicTypeSize, weight: weight, color: (color ?? style.color).opacity(opacity),
                                        highlight: style.highlight, startOrdinal: startOrdinal)
        builder.oblique = style.oblique
        builder.opensPath = { links.target($0) != nil }
        builder.agent = { store.mentionedSession($0, in: references)?.agent }
        let hasMentions = runs.contains { if case .session = $0.content { return true } else { return false } }
        return builder.build(runs)
            .lineSpacing(style.lineSpacing(dynamicTypeSize))
            .fixedSize(horizontal: false, vertical: true)
            .modifier(SessionMentionTargets(hasMentions: hasMentions))
            .keepingReadersPlace(when: hasMentions)
    }
}
