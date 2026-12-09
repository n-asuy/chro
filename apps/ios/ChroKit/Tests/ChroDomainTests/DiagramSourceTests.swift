import ChroDomain
import Testing

/// Which blocks are diagrams, when a streamed one is complete, and where a file's are.
struct DiagramSourceTests {
    // MARK: A reply's code blocks (markdown.tsx preRenderer)

    @Test(arguments: ["mermaid", "Mermaid", "MERMAID", "mermaid-js", "mermaid{theme}"])
    func aBlockWithTheLanguageIsADiagram(language: String) { #expect(DiagramSource.isDiagram(language: language)) }

    @Test(arguments: ["", "mermaids", "xmermaid", "ts", "text"])
    func otherLanguagesAreCode(language: String) { #expect(!DiagramSource.isDiagram(language: language)) }

    @Test func aBlockWithoutALanguageIsCode() { #expect(!DiagramSource.isDiagram(language: nil)) }

    // MARK: A reply being written

    @Test(arguments: [
        "Text\n\n```mermaid\ngraph TD\n  A --> B",
        "```mermaid\ngraph TD\n``",
        "```mermaid\n",
        "```mermaid",
        "~~~mermaid\ngraph TD\n```",
        "````mermaid\ngraph TD\n```",
        "- item\n\n  ```mermaid\n  graph TD",
        "> ```mermaid\n> graph TD",
        "1. ```mermaid\n   graph TD",
        "```ts\nlet a\n```\n\n```mermaid\ngraph",
    ])
    func theLastFenceIsOpen(source: String) { #expect(MarkdownDocument.endsInOpenFence(source)) }

    @Test(arguments: [
        "", "Text", "`inline` and ``two``",
        "```mermaid\ngraph TD\n```",
        "```mermaid\ngraph TD\n```  \n\nAnd then",
        "~~~mermaid\ngraph TD\n~~~~",
        "- item\n\n  ```mermaid\n  graph TD\n  ```",
        "> ```mermaid\n> graph TD\n> ```",
        // A backtick fence's info cannot hold a backtick: this is a code span.
        "```a``` b",
    ])
    func everyFenceIsClosed(source: String) { #expect(!MarkdownDocument.endsInOpenFence(source)) }

    @Test func onlyTheBlockBeingWrittenIsUnfinished() {
        let source = "```mermaid\ngraph TD\n```\n\nText\n\n- item\n\n  ```mermaid\n  graph LR"
        let document = MarkdownDocument.parse(source)
        let codes = document.texts.filter { $0.plain.hasPrefix("graph") }
        #expect(codes.map(\.plain) == ["graph TD", "graph LR"])
        #expect(document.unfinishedCodeIndex(in: source) == codes[1].index)
        #expect(document.unfinishedCodeIndex(in: source + "\n  ```") != codes[1].index)
        #expect(MarkdownDocument.parse("```mermaid\ngraph TD\n```").unfinishedCodeIndex(in: "```mermaid\ngraph TD\n```") == nil)
    }

    // MARK: A file's blocks (mermaid-plugin.ts findMermaidBlocks)

    private func blocks(_ text: String, from start: Int = 0) -> [DiagramSource.FileBlock] {
        DiagramSource.blocks(in: text.components(separatedBy: "\n"), from: start)
    }

    @Test func aFilesBlocksAreFoundWithTheirLines() {
        let text = "# A\n```mermaid\ngraph TD\n  A --> B\n```\ntext\n~~~ Mermaid \npie\n~~~"
        #expect(blocks(text) == [
            DiagramSource.FileBlock(lines: 1...4, source: "graph TD\n  A --> B"),
            DiagramSource.FileBlock(lines: 6...8, source: "pie"),
        ])
        #expect(blocks(text, from: 5).map(\.lines) == [6...8], "past the frontmatter")
    }

    @Test func otherFencesAreNotDiagrams() {
        #expect(blocks("```ts\nlet a\n```").isEmpty)
        #expect(blocks("```mermaid theme=dark\npie\n```").isEmpty, "the editor matches the whole info string")
        #expect(blocks("````md\n```mermaid\npie\n```\n````").isEmpty, "written about, not drawn")
        #expect(blocks("```mermaid\n\n  \n```").isEmpty, "nothing to draw")
        #expect(blocks("    ```mermaid\n    pie\n    ```").isEmpty, "an indented code block")
        #expect(blocks("```mermaid\ngraph TD\n").isEmpty, "still being written")
    }
}
