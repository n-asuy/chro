import ChroDomain
import XCTest

/// The block and inline structure components/markdown.tsx renders (GFM with remark-breaks).
final class MarkdownDocumentTests: XCTestCase {
    private typealias Run = MarkdownDocument.Run

    private func runs(_ source: String, file: StaticString = #filePath, line: UInt = #line) -> [Run] {
        guard case .paragraph(let text)? = MarkdownDocument.parse(source).blocks.first else {
            XCTFail("not a paragraph", file: file, line: line)
            return []
        }
        return text.runs
    }

    private func plain(_ block: MarkdownDocument.Block?) -> String? {
        if case .paragraph(let text)? = block { return text.runs.map(\.plain).joined() }
        return nil
    }

    func testParagraphsSplitOnBlankLinesAndKeepSingleBreaks() {
        let doc = MarkdownDocument.parse("Done.\nNext line\n\nSecond")
        XCTAssertEqual(doc.texts.map(\.runs), [[Run(.text("Done.")), Run(.lineBreak), Run(.text("Next line"))], [Run(.text("Second"))]])
        XCTAssertEqual(doc.texts.map(\.index), [0, 1], "texts number themselves in render order")
    }

    func testInlineMarkup() {
        XCTAssertEqual(runs("The **loop** printed `sku 1`, *more*, ~~gone~~, see [docs](https://example.com)."), [
            Run(.text("The ")), Run(.text("loop"), style: .strong), Run(.text(" printed ")), Run(.code("sku 1")), Run(.text(", ")),
            Run(.text("more"), style: .emphasis), Run(.text(", ")), Run(.text("gone"), style: .strikethrough), Run(.text(", see ")),
            Run(.text("docs"), link: "https://example.com"), Run(.text(".")),
        ])
        XCTAssertEqual(runs("**bold *both***"), [Run(.text("bold "), style: .strong), Run(.text("both"), style: [.strong, .emphasis])])
    }

    func testBareAddressesAreLinks() {
        XCTAssertEqual(runs("see https://example.com/a_b and www.foo.com or me@x.com"), [
            Run(.text("see ")), Run(.text("https://example.com/a_b"), link: "https://example.com/a_b"), Run(.text(" and ")),
            Run(.text("www.foo.com"), link: "http://www.foo.com"), Run(.text(" or ")), Run(.text("me@x.com"), link: "mailto:me@x.com"),
        ])
    }

    func testCodeSpansKeepTheirMarkersLiteral() {
        XCTAssertEqual(runs("`a**b**` **`c`**"), [Run(.code("a**b**")), Run(.text(" ")), Run(.code("c"), style: .strong)])
        XCTAssertEqual(runs("``a`b``"), [Run(.code("a`b"))])
        XCTAssertEqual(runs("2 * 3 and a ` lone tick"), [Run(.text("2 * 3 and a ` lone tick"))])
        XCTAssertEqual(runs(#"\*not bold\*"#), [Run(.text("*not bold*"))])
    }

    func testTableRowsMatchTheHeadersColumns() {
        XCTAssertEqual(cells("| A | B |\n|---|---|\n| 1 |\n| 1 | 2 | 3 |"), [["A", "B"], ["1", ""], ["1", "2"]])
    }

    func testAnEscapedPipeStaysInItsCell() {
        let doc = MarkdownDocument.parse("| A | B |\n|---|---|\n| `x \\| y` | a \\| b |")
        guard case .table(_, _, let rows)? = doc.blocks.first else { return XCTFail("a table") }
        XCTAssertEqual(rows.map { $0.map(\.runs) }, [[[Run(.code("x | y"))], [Run(.text("a | b"))]]])
    }

    /// The header row and then the body rows, as plain text.
    private func cells(_ source: String) -> [[String]] {
        guard case .table(_, let header, let rows)? = MarkdownDocument.parse(source).blocks.first else { return [] }
        return ([header] + rows).map { $0.map(\.plain) }
    }

    func testImages() {
        XCTAssertEqual(runs("before ![a chart](/tmp/chart.png) after"),
                       [Run(.text("before ")), Run(.image(alt: "a chart", source: "/tmp/chart.png")), Run(.text(" after"))])
        XCTAssertEqual(runs("![](docs/%E5%9B%B3.png)"), [Run(.image(alt: "", source: "docs/%E5%9B%B3.png"))], "an image without a caption is still an image")
        XCTAssertEqual(runs("![x](data:image/png;base64,AAAA)"), [Run(.image(alt: "x", source: "data:image/png;base64,AAAA"))])
    }

    func testWikilinks() {
        XCTAssertEqual(runs("see [[notes/Plan#Risks|the plan]] and [[Home]] and [[A#b]]"), [
            Run(.text("see ")), Run(.wikilink(path: "notes/Plan", label: "the plan")), Run(.text(" and ")),
            Run(.wikilink(path: "Home", label: "Home")), Run(.text(" and ")), Run(.wikilink(path: "A", label: "A#b")),
        ])
        XCTAssertEqual(runs("`[[code]]`"), [Run(.code("[[code]]"))])
    }

    func testListsHoldBlocksAndNest() {
        let doc = MarkdownDocument.parse("- a\n  - nested\n    1. deep\n\n       more\n  ```swift\n  let x = 1\n  ```\n- [ ] todo\n- [x] done")
        guard case .list(false, 1, let items)? = doc.blocks.first else { return XCTFail("a bulleted list") }
        XCTAssertEqual(items.map(\.checked), [nil, false, true])
        XCTAssertEqual(plain(items[0].blocks.first), "a")
        XCTAssertEqual(plain(items[1].blocks.first), "todo")
        XCTAssertEqual(plain(items[2].blocks.first), "done")
        guard items[0].blocks.count == 3, case .list(false, 1, let nested) = items[0].blocks[1], case .code(let language, let code) = items[0].blocks[2] else {
            return XCTFail("the first item holds its text, a list and a code block")
        }
        XCTAssertEqual(language, "swift")
        XCTAssertEqual(code.runs, [Run(.text("let x = 1"))])
        guard case .list(true, 1, let deep)? = nested.first?.blocks.last else { return XCTFail("a third level") }
        XCTAssertEqual(deep.first?.blocks.map(plain), ["deep", "more"])
    }

    func testOrderedListsKeepTheirStart() {
        guard case .list(true, 7, let items)? = MarkdownDocument.parse("7. seven\n8. eight").blocks.first else { return XCTFail() }
        XCTAssertEqual(items.map { plain($0.blocks.first) }, ["seven", "eight"])
    }

    func testHeadingsQuotesRulesAndCode() {
        let doc = MarkdownDocument.parse("# Title\n\n> quoted\n> - in quote\n\n---\n\n```ts\nconst a = 1\n```\n\n    indented")
        XCTAssertEqual(doc.blocks.count, 5)
        guard case .heading(1, let title) = doc.blocks[0], case .quote(let quoted) = doc.blocks[1], case .rule = doc.blocks[2],
              case .code("ts", let code) = doc.blocks[3], case .code(nil, let indented) = doc.blocks[4] else { return XCTFail("\(doc.blocks)") }
        XCTAssertEqual(title.runs, [Run(.text("Title"))])
        XCTAssertEqual(plain(quoted.first), "quoted")
        guard case .list(false, _, _)? = quoted.last else { return XCTFail("a list inside the quote") }
        XCTAssertEqual(code.runs, [Run(.text("const a = 1"))])
        XCTAssertEqual(indented.runs, [Run(.text("indented"))])
    }

    func testAChapterLineIsAHeading() {
        guard case .heading(3, let text)? = MarkdownDocument.parse("第3章 在庫の調整").blocks.first else { return XCTFail() }
        XCTAssertEqual(text.runs, [Run(.text("第3章 在庫の調整"))])
    }

    func testTablesKeepEmptyCellsAndAlignment() {
        let doc = MarkdownDocument.parse("| SKU | Qty |\n|---|---:|\n| A1 | |\n| B2 | 1 |")
        guard case .table(let alignments, let header, let rows)? = doc.blocks.first else { return XCTFail() }
        XCTAssertEqual(alignments, [.leading, .trailing])
        XCTAssertEqual(header.map(\.plain), ["SKU", "Qty"])
        XCTAssertEqual(rows.map { $0.map(\.plain) }, [["A1", ""], ["B2", "1"]])
    }

    func testRawHtmlStaysAsWritten() {
        XCTAssertEqual(MarkdownDocument.parse("inline <b>x</b>").texts.map(\.plain), ["inline <b>x</b>"])
        XCTAssertEqual(MarkdownDocument.parse("<div>html</div>").texts.map(\.plain), ["<div>html</div>"])
    }

    func testAStreamedPrefixStillParses() {
        let whole = "# T\n\n- a `co\n\n| x | y |\n|--"
        for end in whole.indices { _ = MarkdownDocument.parse(String(whole[..<end])) }
        XCTAssertEqual(MarkdownDocument.parse("").blocks, [])
    }

    func testPiecesSplitAtImages() {
        let doc = MarkdownDocument.parse("before ![a](x.png) after")
        XCTAssertEqual(doc.texts[0].pieces, [
            .text([Run(.text("before"))]), .image(alt: "a", source: "x.png"), .text([Run(.text("after"))]),
        ], "without the spaces and breaks that set the image apart in the sentence")
        XCTAssertEqual(MarkdownDocument.parse("a\n![](x.png) \n**b**").texts[0].pieces, [
            .text([Run(.text("a"))]), .image(alt: "", source: "x.png"), .text([Run(.text("b"), style: .strong)]),
        ])
    }
}
