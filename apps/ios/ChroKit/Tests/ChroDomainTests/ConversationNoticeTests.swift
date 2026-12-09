import ChroAPI
import ChroDomain
import XCTest

/// Error and system entries, retries, approvals and times of the conversation (conversation-view.tsx).
final class ConversationNoticeTests: XCTestCase {
    /// CollapsibleEntry
    func testAMultilineNoticeCollapsesToItsFirstLine() {
        XCTAssertEqual(CollapsibleNotice("one line"), CollapsibleNotice(text: "one line", firstLine: "one line", isCollapsible: false))
        XCTAssertEqual(CollapsibleNotice("first\nsecond"), CollapsibleNotice(text: "first\nsecond", firstLine: "first", isCollapsible: true))
        XCTAssertEqual(CollapsibleNotice("first\nsecond").shown(isOpen: false), "first")
        XCTAssertEqual(CollapsibleNotice("first\nsecond").shown(isOpen: true), "first\nsecond")
    }

    /// MalformedToolCallEntry, ApiErrorEntry (single-agent-session.tsx retryTurnWith)
    func testRetryPrompts() {
        XCTAssertEqual(ConversationErrorKind.malformedToolCall.retryPrompt,
                       "Your previous tool call was malformed and did not run, so the turn stopped. Re-issue that tool call as a proper tool call and continue from where you left off.")
        XCTAssertEqual(ConversationErrorKind.apiError.retryPrompt,
                       "The previous turn stopped on a server-side API error before doing any work. Continue from where you left off.")
        XCTAssertNil(ConversationErrorKind.other.retryPrompt)
        XCTAssertNil(ConversationErrorKind.setupRequired.retryPrompt)
    }

    /// findPendingToolApproval (mcp-approval-mapping.ts)
    func testACommandApprovalIsAskedOnTheSameCard() {
        let prompt = McpApprovalPrompt.tool("Bash", input: .object(["command": .string("rm -rf build"), "timeout": .number(5), "args": .array([.string("a")])]))
        XCTAssertEqual(prompt.server, "Bash")
        XCTAssertNil(prompt.title)
        XCTAssertEqual(prompt.message, "Allow Bash?")
        XCTAssertEqual(prompt.options, [.allow, .deny])
        XCTAssertFalse(prompt.isOutsideSandbox)
        XCTAssertEqual(prompt.params, [.init(label: "args", value: #"["a"]"#), .init(label: "command", value: "rm -rf build"), .init(label: "timeout", value: "5")])
        XCTAssertEqual(McpApprovalPrompt.tool("Edit", input: .array([])).params, [])
        XCTAssertEqual(McpApprovalPrompt.tool("Edit", input: nil).params, [])
    }

    /// The server stamps no time on single entries: a reply shows its own, else its turn's.
    func testATurnsTimes() {
        let sent = Date(timeIntervalSince1970: 1_000), answered = Date(timeIntervalSince1970: 2_000)
        func turn(_ replyTime: Date?) -> ConversationTurn? {
            ConversationLayout.turns([
                ConversationEntry(id: "r:0", runID: "r", timestamp: sent, kind: .userMessage("hi")),
                ConversationEntry(id: "r:1", runID: "r", timestamp: replyTime, kind: .assistantMessage("hello")),
            ]).first
        }
        XCTAssertEqual(turn(nil)?.replyTime, sent)
        XCTAssertEqual(turn(answered)?.replyTime, answered)
        XCTAssertNil(ConversationLayout.turns([ConversationEntry(id: "r:1", runID: "r", kind: .assistantMessage("hello"))]).first?.replyTime)
    }
}
