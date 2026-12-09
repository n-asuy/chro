import ChroAPI
import ChroDomain
import Foundation

/// A hand-made conversation with every element a reply can hold: the standard
/// capture's agents wrote none of most of them.
enum ReplyElements {
    /// "Add stock report images": its checkout has the images.
    static let sessionID = DockFixtureCheckouts.Run.images
    static let worktree = "/private/tmp/mm/iso/worktrees/ch/bd50-add-stock-report-images"

    /// The slugs the fixture's host knows.
    static let slugs: [String: String] = ["20CFfEXi": "7a3f5d10-add", "Rv8kT2qZ": "b41c8e33-rev", "Zx90LmQp": archived.id]

    /// Outside the list: the host knows it, the phone does not hold it.
    static let archived = SessionSummary(
        id: "0a1b2c3d-arc", shortID: "0a1b", projectID: "inv", title: "Draft the restock policy", status: "cancelled", agent: .codex, model: "GPT-6 Sol",
        branch: "ch/0a1b-draft-the-restock-policy", targetBranch: "main", updatedAt: Date(timeIntervalSince1970: 1_763_000_000))

    /// The image the fixture's host never gets to answer for.
    static let unansweredPath = "docs/images/warehouse-scan.png"
    static let attachedPath = ".chro-context/shelf-photo.png"
    /// An image outside every checkout that the reply names.
    static let outsidePath = "/tmp/compare.png"

    static let reply = """
    ## Report

    I continued 20CFfEXi (Add removeStock), reviewed in `Rv8kT2qZ`, and left Zx90LmQp archived. The word function and the slug AbCd1234 name no session.

    ```
    chro session read 20CFfEXi
    ```

    - Files
      - `docs/images/stock-trend.svg` and [the heatmap](docs/images/sku-heatmap.png)
      - [a note that is gone](docs/none.md)
    - [x] ~~Draft~~ final text, see [[README|the readme]]
    - Published at `chro-ai.com`, https://example.com/report and [the site](chro-ai.com/download)

    > Counts are *estimates*.
    > - checked twice

    | SKU | Qty | Session |
    |:----|----:|:-------:|
    | A1 | 12 | 20CFfEXi |
    | B2 | | none |
    """

    static let images = """
    The heatmap, by its absolute path:

    ![SKU heatmap](\(worktree)/docs/images/sku-heatmap.png)

    By a relative path, between two sentences: ![badge](docs/images/warehouse-badge.svg) and the text goes on.

    Outside the checkouts ![before / after](\(outsidePath)), never written ![](docs/images/forecast.png), attached ![](\(attachedPath)), and one the host has not answered for yet:

    ![](\(worktree)/\(unansweredPath))

    End of the images.
    """

    static var conversation: SessionConversation {
        var t = ConversationCapture.Transcript(sessionID)
        t.turn("""
        <context>
        <past_session task_id="b41c8e33-rev">
        Referenced session. A summary is injected at execution time; run `chro session read b41c8e33-rev --format markdown` for the full transcript.
        </past_session>
        <page_annotations path="docs/report/index.html" viewport="390x844">
        Comments the user pinned on elements of the rendered page.
        <annotation n="1" selector="main &gt; h1" rect="0,0,10,10">
        <element>h1</element>
        <comment>Name the warehouse</comment>
        </annotation>
        <annotation n="2" selector="table tr:nth-child(2)" rect="0,20,10,10">
        <element>tr</element>
        <comment>Show the unit</comment>
        </annotation>
        </page_annotations>
        </context>
        <skills_context>
        <skill id="chro" name="chro" />
        </skills_context>
        Summarize the stock report and link what you used.
        """, runWith: "Haiku 5.5")
        t.add(.toolUse(ToolUse(toolName: "ExitPlanMode", action: .planPresentation(plan: "1. Read `src/stock.ts`\n2. Write the **report**"), status: .success)))
        t.add(.toolUse(ToolUse(toolName: "mcp__inventory__count", action: .tool(
            name: "mcp__inventory__count", arguments: .object(["sku": .string("A1"), "note": .string("")]),
            result: .string("Status: 200\n{\"qty\": 12, \"bins\": [\"N1\", \"N2\"]}")), status: .success)))
        t.add(.assistantMessage(reply))
        t.turn("Show the images.")
        t.add(.assistantMessage(images))
        t.turn("And the forecast?")
        t.add(.errorMessage("Forecast run failed\n\n- **exit code** 1\n- `forecast.py` line 12", .other))
        t.add(.errorMessage("API Error: 529 Overloaded. The model is busy, try again shortly.", .apiError))
        var entries = t.entries
        for index in entries.indices where entries[index].kind.userContent != nil {
            entries[index].timestamp = Date(timeIntervalSince1970: 1_763_110_000 + Double(index) * 60)
        }
        return SessionConversation(sessionID: sessionID, entries: entries, branchStatus: SessionBranchStatus(targetBranch: "main"),
                                   runtime: RuntimeChoice(agent: .claudeCode, model: "Haiku 5.5"), hasRun: true)
    }
}

extension FixtureWorkspace {
    public func session(slug: String) async throws -> SessionSummary? {
        guard let id = ReplyElements.slugs[slug] else { return nil }
        return try await session(id: id)
    }

    public func session(id: String) async throws -> SessionSummary? {
        sessionList.value.first { $0.id == id } ?? (id == ReplyElements.archived.id ? ReplyElements.archived : nil)
    }

    public func replyFile(_ path: String, in checkout: CheckoutScope) async throws -> Data? {
        if path == ReplyElements.unansweredPath { throw ServiceError.unavailable("The desktop has not answered.") }
        switch conversationState.checkouts.checkout(checkout)?.nodes[path] {
        case .binary(let data, _)?: return data
        case .text(let text)?: return Data(text.utf8)
        case .directory?, nil: return nil
        }
    }

    public func attachedImage(sessionID: String?, path: String) async throws -> ReplyImage? {
        path == ReplyElements.attachedPath ? ReplyImage(data: ConversationCapture.shelfPhoto, fileName: "shelf-photo.png", format: "png") : nil
    }

    /// The images reply names outside the checkouts: the fixture's reply names `/tmp/compare.png`.
    public func replyImage(sessionID: String, absolutePath: String) async throws -> ReplyImage? {
        absolutePath == ReplyElements.outsidePath ? ReplyImage(data: ConversationCapture.shelfPhoto) : nil
    }

    /// A session's turns as its conversation holds them.
    private func exchanges(_ sessionID: String) -> [(turn: ExchangeTurn, exchange: SessionExchange)] {
        let turns = ConversationLayout.turns(conversationBroadcast(sessionID).value.entries).filter { $0.prompt != nil }
        return turns.enumerated().reversed().map { offset, turn in
            let prompt = turn.prompt?.kind.userContent ?? ""
            let replies = turn.segments.compactMap { if case .entry(let entry) = $0 { entry.kind.assistantContent } else { nil } }
            let line = PromptContent.copyText(prompt).split(whereSeparator: \.isNewline).joined(separator: " ")
            return (ExchangeTurn(id: turn.id, prompt: line, createdAt: turn.prompt?.timestamp ?? now().addingTimeInterval(-Double(turns.count - offset) * 600)),
                    SessionExchange(user: prompt, assistant: replies.last))
        }
    }

    public func exchangeTurns(sessionID: String) async throws -> [ExchangeTurn] { exchanges(sessionID).map(\.turn) }

    public func lastExchange(sessionID: String) async throws -> SessionExchange {
        exchanges(sessionID).first?.exchange ?? SessionExchange(user: nil, assistant: nil)
    }

    public func exchange(sessionID: String, turnID: String) async throws -> SessionExchange {
        guard let found = exchanges(sessionID).first(where: { $0.turn.id == turnID }) else { throw ServiceError.notFound("Turn") }
        return found.exchange
    }

    public func pendingQuestion(sessionID: String) async throws -> String? {
        guard case .question(_, let questions)? = conversationBroadcast(sessionID).value.pendingApproval else { return nil }
        return questions.first?.question
    }
}
