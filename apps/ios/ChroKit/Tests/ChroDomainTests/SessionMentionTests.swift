import ChroDomain
import XCTest

/// remark-session-mention.ts, session-mention.tsx and lib/session-label.ts.
final class SessionMentionTests: XCTestCase {
    private typealias Run = MarkdownDocument.Run

    private func candidates(_ markdown: String) -> [String] { MarkdownDocument.parse(markdown).sessionSlugCandidates }

    private func runs(_ markdown: String, known: [String: String]) -> [Run] {
        MarkdownDocument.parse(markdown).namingSessions { known[$0] }.texts.flatMap(\.runs)
    }

    func testASlugStandsOnItsOwn() {
        XCTAssertEqual(candidates("Delegated to 20CFfEXi."), ["20CFfEXi"], "a sentence-ending period is allowed")
        XCTAssertEqual(candidates("(20CFfEXi) and abcdefgh, 12345678"), ["20CFfEXi", "abcdefgh", "12345678"])
        XCTAssertEqual(candidates("src/20CFfEXi 20CFfEXi/a 20CFfEXi-x x-20CFfEXi 20CFfEXi.md a.20CFfEXi 20CFfEXi_ 20CFfEXi9"), [],
                       "not part of a longer word, a path segment, a hyphenated name or a file name")
        XCTAssertEqual(candidates("20CFfEX"), [])
        XCTAssertEqual(candidates("セッション20CFfEXiを参照"), ["20CFfEXi"], "only an ASCII word continues a slug")
        XCTAssertEqual(candidates("**20CFfEXi** twice 20CFfEXi"), ["20CFfEXi"], "asked once")
    }

    func testCodeSpansNameSessionsButCodeBlocksAndLinksDoNot() {
        XCTAssertEqual(candidates("`20CFfEXi`"), ["20CFfEXi"])
        XCTAssertEqual(candidates("`chro session read 20CFfEXi`"), [], "a code span names a session only as a whole")
        XCTAssertEqual(candidates("```\n20CFfEXi\n```"), [])
        XCTAssertEqual(candidates("[20CFfEXi](https://example.com) [[20CFfEXi]]"), [])
        XCTAssertEqual(candidates("[`20CFfEXi`](https://example.com)"), [])
    }

    func testAKnownSlugReadsAsItsSession() {
        XCTAssertEqual(runs("see 20CFfEXi now", known: ["20CFfEXi": "Fix stock"]),
                       [Run(.text("see ")), Run(.session(slug: "20CFfEXi", label: "Fix stock")), Run(.text(" now"))])
        XCTAssertEqual(runs("`20CFfEXi`", known: ["20CFfEXi": "Fix stock"]), [Run(.session(slug: "20CFfEXi", label: "Fix stock"))])
    }

    func testAnUnknownSlugStaysTheTextItWas() {
        let markdown = "the function `useState` and 20CFfEXi"
        XCTAssertEqual(runs(markdown, known: [:]), MarkdownDocument.parse(markdown).texts.flatMap(\.runs))
        XCTAssertEqual(runs("function 20CFfEXi", known: ["20CFfEXi": "A"]), [Run(.text("function ")), Run(.session(slug: "20CFfEXi", label: "A"))])
    }

    func testTheLabelIsTheTitlesOpening() {
        XCTAssertEqual(SessionMention.label(title: "  Fix stock ", fallback: "20CFfEXi"), "Fix stock")
        XCTAssertEqual(SessionMention.label(title: " ", fallback: "20CFfEXi"), "20CFfEXi")
        XCTAssertEqual(SessionMention.label(title: nil, fallback: "20CFfEXi"), "20CFfEXi")
        XCTAssertEqual(SessionMention.label(title: String(repeating: "a", count: 24), fallback: ""), String(repeating: "a", count: 24))
        XCTAssertEqual(SessionMention.label(title: "Review removeStock in src/stock.ts", fallback: ""), "Review removeStock in sr…")
        XCTAssertEqual(SessionMention.label(title: "Review the whole module X later", fallback: ""), "Review the whole module…", "no space before the ellipsis")
    }
}
