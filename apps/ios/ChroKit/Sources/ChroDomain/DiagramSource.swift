import Foundation

/// Where Mermaid diagrams are written: in the code blocks of a reply, and in the lines of a Markdown file.
public enum DiagramSource {
    /// markdown.tsx: `language-mermaid`, whatever its case, as a whole word.
    public static func isDiagram(language: String?) -> Bool {
        language?.prefixMatch(of: /mermaid(?!\w)/.ignoresCase()) != nil
    }

    /// A diagram of a file: its lines, fences included, and what is between them.
    public struct FileBlock: Equatable, Sendable {
        public var lines: ClosedRange<Int>
        public var source: String

        public init(lines: ClosedRange<Int>, source: String) {
            self.lines = lines
            self.source = source
        }
    }

    /// The diagrams of a Markdown file from line `start` on (mermaid-plugin.ts
    /// `findMermaidBlocks`): the info string is exactly the language. One
    /// without its closing fence is still being written.
    public static func blocks(in lines: [String], from start: Int = 0) -> [FileBlock] {
        var blocks: [FileBlock] = []
        var open: (fence: Fence, line: Int)?
        for index in lines.indices.dropFirst(start) {
            guard lines[index].utf8.contains(where: { $0 == UInt8(ascii: "`") || $0 == UInt8(ascii: "~") }) else { continue }
            if let (fence, line) = open {
                guard fence.isClosed(by: lines[index]) else { continue }
                open = nil
                let source = lines[(line + 1)..<index].joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
                if fence.info.lowercased() == "mermaid", !source.isEmpty { blocks.append(FileBlock(lines: line...index, source: source)) }
            } else if let fence = Fence(opening: lines[index]) {
                open = (fence, index)
            }
        }
        return blocks
    }
}

/// The opening line of a fenced code block.
private struct Fence {
    var marker: Character
    var length: Int
    var info: String

    /// CommonMark: three or more backticks or tildes, indented less than a code block;
    /// after backticks, no further backtick.
    init?(opening line: some StringProtocol) {
        let indented = line.drop { $0 == " " }
        guard line.count - indented.count < 4, let marker = indented.first, marker == "`" || marker == "~" else { return nil }
        let rest = indented.drop { $0 == marker }
        length = indented.count - rest.count
        info = rest.trimmingCharacters(in: .whitespaces)
        self.marker = marker
        guard length >= 3, marker == "~" || !info.contains("`") else { return nil }
    }

    /// The same marker, at least as long, with nothing after it.
    func isClosed(by line: some StringProtocol) -> Bool {
        guard let closing = Fence(opening: line) else { return false }
        return closing.marker == marker && closing.length >= length && closing.info.isEmpty
    }
}

extension MarkdownDocument {
    /// Whether `source` stops inside a fenced code block, in a list or a quote as well as
    /// at the top: while a reply streams, its last block is not whole yet.
    public static func endsInOpenFence(_ source: String) -> Bool {
        guard source.contains("```") || source.contains("~~~") else { return false }
        var open: Fence?
        for line in source.split(separator: "\n", omittingEmptySubsequences: false) {
            if let fence = open {
                if fence.isClosed(by: line.drop { " \t>".contains($0) }) { open = nil }
            } else {
                let containers = line.prefixMatch(of: /[ \t>]*(?:(?:[-*+]|\d{1,9}[.)])[ \t]+[ \t>]*)*/)
                open = Fence(opening: containers.map { line[$0.range.upperBound...] } ?? line)
            }
        }
        return open != nil
    }

    /// The index of the code text `source` is still writing; nil once every fence is closed.
    public func unfinishedCodeIndex(in source: String) -> Int? {
        guard Self.endsInOpenFence(source) else { return nil }
        func last(_ blocks: [Block]) -> Int? {
            switch blocks.last {
            case .code(_, let text)?: return text.index
            case .list(_, _, let items)?: return items.last.flatMap { last($0.blocks) }
            case .quote(let blocks)?: return last(blocks)
            default: return nil
            }
        }
        return last(blocks)
    }
}
