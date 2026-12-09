import ChroAPI
import ChroDomain
import XCTest

/// session-preview.tsx
final class SessionHoverPreviewTests: XCTestCase {
    private let newest = ExchangeTurn(id: "s2", prompt: "second", createdAt: Date(timeIntervalSince1970: 2))
    private let oldest = ExchangeTurn(id: "s1", prompt: "first", createdAt: Date(timeIntervalSince1970: 1))

    func testTheHistoryShowsFromTheSecondTurn() {
        XCTAssertEqual(SessionHoverPreview.history([newest, oldest]), [newest, oldest])
        XCTAssertNil(SessionHoverPreview.history([newest]))
        XCTAssertNil(SessionHoverPreview.history([]))
    }

    func testTheReplyIsCut() {
        XCTAssertEqual(SessionHoverPreview.reply("short"), "short")
        XCTAssertEqual(SessionHoverPreview.reply(String(repeating: "a", count: 4_000)).count, 4_000)
        XCTAssertEqual(SessionHoverPreview.reply(String(repeating: "a", count: 3_999) + "  b"), String(repeating: "a", count: 3_999) + "…")
    }

    func testProvenance() {
        XCTAssertEqual(SessionHoverPreview.provenance(forkedFrom: "A", delegatedFrom: "B"), "Continued from A")
        XCTAssertEqual(SessionHoverPreview.provenance(forkedFrom: nil, delegatedFrom: "B"), "Delegated from B")
        XCTAssertNil(SessionHoverPreview.provenance(forkedFrom: nil, delegatedFrom: nil))
    }

    func testOnlyAQuestionIsShownAsPending() {
        let questions = JSONValue.object(["questions": .array([.object(["question": .string("  ")]), .object(["question": .string(" Which policy? ")])])])
        XCTAssertEqual(SessionHoverPreview.pendingQuestion(toolName: "AskUserQuestion", input: questions), "Which policy?")
        XCTAssertNil(SessionHoverPreview.pendingQuestion(toolName: "Bash", input: questions), "a permission prompt is not a question")
        XCTAssertNil(SessionHoverPreview.pendingQuestion(toolName: "AskUserQuestion", input: .object([:])))
    }

    /// The blocked question belongs to the newest turn only.
    func testDetailOfATurn() {
        let exchange = SessionExchange(user: "u", assistant: nil)
        XCTAssertEqual(SessionHoverPreview.Detail(exchange: exchange, pendingQuestion: "q", isNewest: true), .shown(exchange, pendingQuestion: "q"))
        XCTAssertEqual(SessionHoverPreview.Detail(exchange: exchange, pendingQuestion: "q", isNewest: false), .shown(exchange, pendingQuestion: nil))
        XCTAssertEqual(SessionHoverPreview.Detail(exchange: .init(user: nil, assistant: ""), pendingQuestion: nil, isNewest: true), .empty)
    }
}
