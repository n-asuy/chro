import Foundation

/// An assistant message as blocks and inline runs, as the desktop's Markdown
/// component renders it: GFM, with remark-breaks (a single newline is a line
/// break), note links (`[[page]]`) and chapter lines read as headings. The
/// grammar is Foundation's CommonMark parser; this type is the tree of what it found.
public struct MarkdownDocument: Equatable, Sendable {
    public struct Style: OptionSet, Sendable, Hashable {
        public let rawValue: Int
        public init(rawValue: Int) { self.rawValue = rawValue }
        public static let strong = Style(rawValue: 1)
        public static let emphasis = Style(rawValue: 2)
        public static let strikethrough = Style(rawValue: 4)
    }

    /// A stretch of one kind and style: one text node of the rendered message.
    public struct Run: Equatable, Sendable, Hashable {
        public enum Content: Equatable, Sendable, Hashable {
            case text(String)
            case code(String)
            case lineBreak
            /// An image and the source it was written with (`MarkdownImageSource` reads it).
            case image(alt: String, source: String)
            /// `[[path#subpath|label]]`; opening it goes to the note.
            case wikilink(path: String, label: String)
            /// A session named by its slug, shown by its label (`namingSessions`).
            case session(slug: String, label: String)
        }

        public var content: Content
        public var style: Style
        /// The destination as written (`LinkDestination` reads it).
        public var link: String?

        public init(_ content: Content, style: Style = [], link: String? = nil) {
            self.content = content
            self.style = style
            self.link = link
        }

        /// The text node a reader sees; nil where there is none.
        public var node: String? {
            switch content {
            case .text(let text), .code(let text): return text
            case .wikilink(_, let label), .session(_, let label): return label
            case .lineBreak, .image: return nil
            }
        }

        public var plain: String { content == .lineBreak ? "\n" : node ?? "" }

        var isImage: Bool { if case .image = content { true } else { false } }

        /// Nil for a run that is not blank space to trim; `.some(nil)` for one that is nothing else.
        func trimmed(while trim: (String) -> Substring) -> Run?? {
            switch content {
            case .lineBreak: return .some(nil)
            case .text(let text):
                let kept = trim(text)
                return kept.isEmpty ? .some(nil) : Run(.text(String(kept)), style: style, link: link)
            default: return nil
            }
        }
    }

    /// A text of the document: its runs, numbered in render order.
    public struct Text: Equatable, Sendable, Hashable {
        public var index: Int
        public var runs: [Run]

        public var plain: String { runs.map(\.plain).joined() }
        public var nodes: [String] { runs.compactMap(\.node) }

        public enum Piece: Equatable, Sendable, Hashable {
            case text([Run])
            case image(alt: String, source: String)
        }

        /// The runs between images, and the images: an image stands on its own
        /// line, without the spaces and breaks around it.
        public var pieces: [Piece] {
            var pieces: [Piece] = []
            for part in runs.split(omittingEmptySubsequences: false, whereSeparator: \.isImage) {
                if part.startIndex > runs.startIndex, case .image(let alt, let source) = runs[part.startIndex - 1].content {
                    pieces.append(.image(alt: alt, source: source))
                }
                let text = Self.trimmed(Array(part), leading: part.startIndex > runs.startIndex, trailing: part.endIndex < runs.endIndex)
                if !text.isEmpty { pieces.append(.text(text)) }
            }
            return pieces
        }

        private static func trimmed(_ runs: [Run], leading: Bool, trailing: Bool) -> [Run] {
            var runs = runs
            while leading, let first = runs.first, let kept = first.trimmed(while: { $0.drop(while: \.isWhitespace) }) {
                if let kept { runs[0] = kept; break }
                runs.removeFirst()
            }
            while trailing, let last = runs.last, let kept = last.trimmed(while: { text in
                text[..<(text.lastIndex { !$0.isWhitespace }.map { text.index(after: $0) } ?? text.startIndex)]
            }) {
                if let kept { runs[runs.count - 1] = kept; break }
                runs.removeLast()
            }
            return runs
        }
    }

    public struct ListItem: Equatable, Sendable, Hashable {
        /// A task list item: checked or not; nil for a plain item.
        public var checked: Bool?
        public var blocks: [Block]
    }

    public enum Alignment: Equatable, Sendable, Hashable { case leading, center, trailing }

    public indirect enum Block: Equatable, Sendable, Hashable {
        case paragraph(Text)
        case heading(level: Int, Text)
        case list(ordered: Bool, start: Int, items: [ListItem])
        case quote([Block])
        case code(language: String?, Text)
        case table(alignments: [Alignment], header: [Text], rows: [[Text]])
        case rule
    }

    public var blocks: [Block]

    public init(blocks: [Block]) { self.blocks = blocks }

    // MARK: Parsing

    private final class Parsed { let document: MarkdownDocument; init(_ document: MarkdownDocument) { self.document = document } }
    nonisolated(unsafe) private static let cache: NSCache<NSString, Parsed> = {
        let cache = NSCache<NSString, Parsed>()
        cache.countLimit = 512
        return cache
    }()

    /// `parse`, remembering recent messages: a message is drawn many times between changes.
    public static func parsed(_ source: String) -> MarkdownDocument {
        if let known = cache.object(forKey: source as NSString) { return known.document }
        let document = parse(source)
        cache.setObject(Parsed(document), forKey: source as NSString)
        return document
    }

    public static func parse(_ source: String) -> MarkdownDocument {
        var options = AttributedString.MarkdownParsingOptions()
        options.interpretedSyntax = .full
        options.failurePolicy = .returnPartiallyParsedIfPossible
        guard let parsed = try? AttributedString(markdown: chapterHeadings(source), options: options) else {
            return MarkdownDocument(blocks: source.isEmpty ? [] : [.paragraph(Text(index: 0, runs: [Run(.text(source))]))])
        }
        var builder = Builder()
        return MarkdownDocument(blocks: builder.blocks(parsed.runs.map { run in
            Builder.Leaf(path: Array((run.presentationIntent?.components ?? []).reversed()), runs: inlineRuns(run, text: String(parsed[run.range].characters)))
        }))
    }

    /// A line reading 第N章 is a heading (markdown.tsx `toChapterHeading`).
    private static func chapterHeadings(_ source: String) -> String {
        guard source.contains("第") else { return source }
        return source.components(separatedBy: "\n").map { line in
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            return trimmed.range(of: #"^第[0-9０-９]+章([^\S\r\n].*)?$"#, options: .regularExpression) != nil ? "### \(trimmed)" : line
        }
        .joined(separator: "\n")
    }

    private static func inlineRuns(_ run: AttributedString.Runs.Run, text: String) -> [Run] {
        let intent = run.inlinePresentationIntent ?? []
        var style: Style = []
        if intent.contains(.stronglyEmphasized) { style.insert(.strong) }
        if intent.contains(.emphasized) { style.insert(.emphasis) }
        if intent.contains(.strikethrough) { style.insert(.strikethrough) }
        let link = run.link?.absoluteString
        if let image = run.imageURL {
            // An image without a caption is the object replacement character.
            return [Run(.image(alt: text == "\u{FFFC}" ? "" : text, source: image.absoluteString), style: style, link: link)]
        }
        if intent.contains(.softBreak) || intent.contains(.lineBreak) { return [Run(.lineBreak)] }
        if intent.contains(.code) { return [Run(.code(text), style: style, link: link)] }
        return link == nil ? wikilinks(text).map { Run($0, style: style) } : [Run(.text(text), style: style, link: link)]
    }

    private static let wikilinkPattern = try! NSRegularExpression(pattern: #"\[\[([^\]|#]+)(?:#([^\]|]+))?(?:\|([^\]]+))?\]\]"#)

    /// remark-wikilink.ts
    private static func wikilinks(_ text: String) -> [Run.Content] {
        guard text.contains("[[") else { return [.text(text)] }
        return split(text, by: wikilinkPattern, text: Run.Content.text) { match, ns in
            func group(_ index: Int) -> String? {
                let range = match.range(at: index)
                return range.location == NSNotFound ? nil : ns.substring(with: range).trimmingCharacters(in: .whitespaces)
            }
            let path = group(1) ?? ""
            return .wikilink(path: path, label: group(3) ?? group(2).map { "\(path)#\($0)" } ?? path)
        }
    }

    /// `text` cut at every match of `pattern`.
    static func split<Part>(_ text: String, by pattern: NSRegularExpression, text plain: (String) -> Part,
                            match: (NSTextCheckingResult, NSString) -> Part) -> [Part] {
        let ns = text as NSString
        var parts: [Part] = []
        var cursor = 0
        for found in pattern.matches(in: text, range: NSRange(location: 0, length: ns.length)) {
            if found.range.location > cursor { parts.append(plain(ns.substring(with: NSRange(location: cursor, length: found.range.location - cursor)))) }
            parts.append(match(found, ns))
            cursor = found.range.location + found.range.length
        }
        if cursor < ns.length { parts.append(plain(ns.substring(from: cursor))) }
        return parts
    }

    /// Rebuilds the block tree from each run's nested presentation intents.
    private struct Builder {
        struct Leaf {
            /// The blocks around the runs, outermost first.
            var path: [PresentationIntent.IntentType]
            var runs: [Run]
        }

        private var nextIndex = 0

        private mutating func text(_ leaves: [Leaf]) -> Text {
            defer { nextIndex += 1 }
            var runs: [Run] = []
            for run in leaves.flatMap(\.runs) {
                // A caption with markup of its own arrives in parts.
                if case .image(let alt, let source) = run.content, case .image(let previous, source)? = runs.last?.content {
                    runs[runs.count - 1].content = .image(alt: previous + alt, source: source)
                } else {
                    runs.append(run)
                }
            }
            return Text(index: nextIndex, runs: runs)
        }

        mutating func blocks(_ leaves: [Leaf], depth: Int = 0) -> [Block] {
            groups(leaves, depth: depth).compactMap { kind, leaves in block(kind, leaves, depth: depth) }
        }

        /// Consecutive leaves under one block at `depth`; raw HTML has no block of its own.
        private func groups(_ leaves: [Leaf], depth: Int) -> [(PresentationIntent.Kind?, [Leaf])] {
            var groups: [(identity: Int?, kind: PresentationIntent.Kind?, leaves: [Leaf])] = []
            for leaf in leaves {
                let intent = leaf.path.indices.contains(depth) ? leaf.path[depth] : nil
                if let last = groups.last, last.identity == intent?.identity {
                    groups[groups.count - 1].leaves.append(leaf)
                } else {
                    groups.append((intent?.identity, intent?.kind, [leaf]))
                }
            }
            return groups.map { ($0.kind, $0.leaves) }
        }

        private mutating func block(_ kind: PresentationIntent.Kind?, _ leaves: [Leaf], depth: Int) -> Block? {
            switch kind {
            case .header(let level)?:
                return .heading(level: level, text(leaves))
            case .codeBlock(let hint)?:
                var code = text(leaves)
                var body = code.plain
                if body.hasSuffix("\n") { body.removeLast() }
                code.runs = [Run(.text(body))]
                return .code(language: hint?.split(separator: " ").first.map(String.init), code)
            case .thematicBreak?:
                return .rule
            case .blockQuote?:
                return .quote(blocks(leaves, depth: depth + 1))
            case .unorderedList?, .orderedList?:
                let ordered = kind == .orderedList
                let items = groups(leaves, depth: depth + 1)
                guard case .listItem(let start)?? = items.first?.0 else { return nil }
                return .list(ordered: ordered, start: start, items: items.map { item($0.1, depth: depth + 2) })
            case .table(let columns)?:
                return table(columns, leaves, depth: depth + 1)
            case .paragraph?, nil:
                var paragraph = text(leaves)
                if kind == nil { paragraph.runs = Self.rawHTML(paragraph.plain) }
                return .paragraph(paragraph)
            default:
                return .paragraph(text(leaves))
            }
        }

        /// The renderer shows raw HTML as its source.
        private static func rawHTML(_ source: String) -> [Run] {
            let lines = source.trimmingCharacters(in: .newlines).components(separatedBy: "\n")
            return lines.enumerated().flatMap { offset, line in (offset > 0 ? [Run(.lineBreak)] : []) + [Run(.text(line))] }
        }

        private mutating func item(_ leaves: [Leaf], depth: Int) -> ListItem {
            var content = blocks(leaves, depth: depth)
            guard case .paragraph(var text)? = content.first, case .text(let first)? = text.runs.first?.content else { return ListItem(blocks: content) }
            for (marker, checked) in [("[ ] ", false), ("[x] ", true), ("[X] ", true)] where first.hasPrefix(marker) {
                text.runs[0].content = .text(String(first.dropFirst(marker.count)))
                content[0] = .paragraph(text)
                return ListItem(checked: checked, blocks: content)
            }
            return ListItem(blocks: content)
        }

        /// Empty cells have no runs, so cells are placed by their column.
        private mutating func table(_ columns: [PresentationIntent.TableColumn], _ leaves: [Leaf], depth: Int) -> Block {
            var header: [Text] = []
            var rows: [[Text]] = []
            for (kind, leaves) in groups(leaves, depth: depth) {
                let cells = groups(leaves, depth: depth + 1)
                let row = columns.indices.map { column in
                    text(cells.first { if case .tableCell(column)? = $0.0 { return true } else { return false } }?.1 ?? [])
                }
                if case .tableHeaderRow? = kind { header = row } else { rows.append(row) }
            }
            return .table(alignments: columns.map { $0.alignment == .right ? .trailing : $0.alignment == .center ? .center : .leading },
                          header: header, rows: rows)
        }
    }

    // MARK: Texts

    /// Every text of the document, in render order.
    public var texts: [Text] { Self.texts(of: blocks) }

    static func texts(of blocks: [Block]) -> [Text] {
        blocks.flatMap { block -> [Text] in
            switch block {
            case .paragraph(let text), .heading(_, let text), .code(_, let text): return [text]
            case .list(_, _, let items): return items.flatMap { texts(of: $0.blocks) }
            case .quote(let blocks): return texts(of: blocks)
            case .table(_, let header, let rows): return header + rows.flatMap { $0 }
            case .rule: return []
            }
        }
    }

    /// The texts whose code spans and words may link somewhere: all but code blocks.
    public var proseTexts: [Text] {
        func prose(_ blocks: [Block]) -> [Text] {
            blocks.flatMap { block -> [Text] in
                switch block {
                case .code, .rule: return []
                case .list(_, _, let items): return items.flatMap { prose($0.blocks) }
                case .quote(let blocks): return prose(blocks)
                default: return Self.texts(of: [block])
                }
            }
        }
        return prose(blocks)
    }

    /// The document with every prose text rewritten.
    func mappingProse(_ transform: (Text) -> Text) -> MarkdownDocument {
        func map(_ blocks: [Block]) -> [Block] {
            blocks.map { block in
                switch block {
                case .paragraph(let text): return .paragraph(transform(text))
                case .heading(let level, let text): return .heading(level: level, transform(text))
                case .list(let ordered, let start, let items):
                    return .list(ordered: ordered, start: start, items: items.map { ListItem(checked: $0.checked, blocks: map($0.blocks)) })
                case .quote(let blocks): return .quote(map(blocks))
                case .table(let alignments, let header, let rows):
                    return .table(alignments: alignments, header: header.map(transform), rows: rows.map { $0.map(transform) })
                case .code, .rule: return block
                }
            }
        }
        return MarkdownDocument(blocks: map(blocks))
    }
}
