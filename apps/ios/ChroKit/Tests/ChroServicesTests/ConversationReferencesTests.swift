import ChroAPI
import ChroDomain
import Foundation
import Testing
@testable import ChroLink
@testable import ChroLinkTesting
@testable import ChroServices

/// The sessions and images a conversation names, over the link.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct ConversationReferencesTests {
    nonisolated static let session = FakeDesktop.panelSession
    static let project = FakeDesktop.panelProject
    static let scope = PathLinkScope(projectID: project, sessionID: session)
    static let other = "bbbb0000-0000-4000-8000-0000000000bb"
    static let png = Data([0x89, 0x50, 0x4E, 0x47])
    let desktop = FakeDesktop()
    let clock = ManualClock()

    private func references() async throws -> ConversationReferences {
        let (phone, calls) = try await desktop.panelPhone()
        desktop.runs(Self.session, [FakeDesktop.run("run-1", createdAt: FakeDesktop.createdAt, container: "/wt/aaaa")])
        return ConversationReferences(conversation: phone.workspace, paths: PathLinkResolver(files: FilesLiveService(calls: calls), clock: clock), clock: clock)
    }

    // MARK: Sessions

    private static func view(slug: Any, title: String = "Fix stock", status: String = "completed") -> [String: Any] {
        ["id": other, "slug": slug, "title": title,
         "project": ["id": project, "slug": NSNull(), "name": "inventory-service", "path": "/Users/me/inventory-service"],
         "state": "running", "status": status, "agent": "CODEX", "branch": "ch/bbbb", "worktree": NSNull(), "note": NSNull(), "summary": NSNull(),
         "turn": NSNull(), "queue": [], "parent": ["id": session, "slug": NSNull(), "title": "Add removeStock"], "children": [],
         "created_at": FakeDesktop.createdAt, "updated_at": FakeDesktop.createdAt]
    }

    private func answer(_ slug: String, _ session: [String: Any]) {
        desktop.reply("GET /v1/sessions/\(slug)", ["ok": true, "result": session, "meta": ["runtime_id": "rt-1", "contract_rev": "0.1.0"]])
    }

    private func refuse(_ slug: String, code: String, status: Int) {
        desktop.reply("GET /v1/sessions/\(slug)", ["ok": false, "error": ["code": code, "message": "no", "next": [], "candidates": []],
                                                   "meta": ["runtime_id": "rt-1", "contract_rev": "0.1.0"]], status: status)
    }

    @Test func aSlugIsLookedUpOnTheHost() async throws {
        let references = try await references()
        answer("20CFfEXi", Self.view(slug: "20CFfEXi"))
        refuse("function", code: "not_found", status: 404)
        await references.resolveSessions(["20CFfEXi", "function"])
        let found = try #require(references.session(slug: "20CFfEXi"))
        #expect(found.id == Self.other)
        #expect(found.title == "Fix stock")
        #expect(found.agent == .codex)
        #expect(found.projectID == Self.project)
        #expect(found.isRunning)
        #expect(found.branch == "ch/bbbb")
        #expect(found.delegatedFromID == Self.session)
        #expect(references.session(slug: "function") == nil)
        await references.resolveSessions(["20CFfEXi", "function"])
        #expect(desktop.requests.filter { $0.path.hasPrefix("/v1/sessions/") }.count == 2, "both are known")
    }

    /// The host's selector also takes the start of an id; a word is a mention only as a session's slug.
    @Test func onlyTheSlugItselfNamesASession() async throws {
        let references = try await references()
        answer("bbbb0000", Self.view(slug: "20CFfEXi"))
        await references.resolveSessions(["bbbb0000"])
        #expect(references.session(slug: "bbbb0000") == nil)
    }

    @Test func aLookupThatCouldNotBeMadeIsRetried() async throws {
        let references = try await references()
        desktop.edit { $0.rpcErrors["GET /v1/sessions/20CFfEXi"] = (code: "runtime_busy", message: "busy") }
        let resolving = Task { await references.resolveSessions(["20CFfEXi"]) }
        try await clock.waitForSleep(.seconds(1))
        #expect(references.session(slug: "20CFfEXi") == nil)
        desktop.edit { $0.rpcErrors = [:] }
        answer("20CFfEXi", Self.view(slug: "20CFfEXi"))
        clock.advance(by: .seconds(1))
        await resolving.value
        #expect(references.session(slug: "20CFfEXi")?.id == Self.other)
    }

    // MARK: Images

    private func file(_ relativePath: String, scope: String = "task-runs/run-1", _ reply: FakeResponder.HTTPReply) {
        desktop.edit { $0.replies["GET /rpc/\(scope)/binary-file"] = reply }
    }

    private var probes: [FakeResponder.HTTPRequest] { desktop.requests("POST", "/rpc/tasks/\(Self.session)/probe-paths") }

    @Test func anAbsolutePathLoadsWithoutAProbe() async throws {
        let references = try await references()
        file("docs/a.png", .binary(status: 200, contentType: "image/png", Self.png))
        let source = MarkdownImageSource("/wt/aaaa/docs/a.png")
        #expect(references.image(source, in: Self.scope) == .unknown)
        await references.resolveImage(source, in: Self.scope)
        #expect(references.image(source, in: Self.scope)
            == .found(ReplyImage(data: Self.png, target: PathLinkTarget(projectID: Self.project, sessionID: Self.session, path: "docs/a.png", line: nil, isDirectory: false))))
        #expect(probes.isEmpty)
        #expect(desktop.requests("GET", "/rpc/task-runs/run-1/binary-file").map { $0.query["relative_path"] } == ["docs/a.png"])
    }

    @Test func anAbsolutePathInTheProjectLoadsFromTheProject() async throws {
        let references = try await references()
        file("a.png", scope: "projects/\(Self.project)", .binary(status: 200, contentType: "image/png", Self.png))
        let source = MarkdownImageSource("/Users/me/inventory-service/a.png")
        await references.resolveImage(source, in: Self.scope)
        guard case .found(let image) = references.image(source, in: Self.scope) else { Issue.record("not loaded"); return }
        #expect(image.target?.sessionID == nil)
    }

    private var replyImageRoute: String { "GET /rpc/tasks/\(Self.session)/reply-image" }

    /// Outside every checkout, the session's own route serves the images its replies name.
    @Test func anAbsolutePathOutsideTheCheckoutsLoadsThroughTheSession() async throws {
        let references = try await references()
        desktop.edit { $0.replies[replyImageRoute] = .binary(status: 200, contentType: "image/png", Self.png) }
        let source = MarkdownImageSource("/tmp/compare%20shot.png")
        await references.resolveImage(source, in: Self.scope)
        guard case .found(let image) = references.image(source, in: Self.scope) else { Issue.record("not loaded"); return }
        #expect(image.data == Self.png)
        // Not a file of a checkout: nothing to open it in.
        #expect(image.target == nil)
        #expect(desktop.requests("GET", "/rpc/tasks/\(Self.session)/reply-image").first?.query["path"] == "/tmp/compare shot.png")
        #expect(desktop.requests.filter { $0.path.hasSuffix("/binary-file") }.isEmpty)
    }

    /// The host answers "not found" for a path no reply names, and an older host refuses the route.
    @Test(arguments: [404, 403])
    func anImageTheHostDoesNotServeIsMissing(status: Int) async throws {
        let references = try await references()
        desktop.edit { $0.replies[replyImageRoute] = .json(status: status, "{}") }
        let source = MarkdownImageSource("/tmp/compare.png")
        await references.resolveImage(source, in: Self.scope)
        #expect(references.image(source, in: Self.scope) == .missing)
    }

    @Test func aRelativePathIsResolvedFirst() async throws {
        let references = try await references()
        desktop.reply("POST /rpc/tasks/\(Self.session)/probe-paths", ["results": [["exists": true, "kind": "file", "absolute_path": "/wt/aaaa/docs/a.png"]]])
        file("docs/a.png", .binary(status: 200, contentType: "image/png", Self.png))
        let source = MarkdownImageSource("docs/a.png")
        await references.resolveImage(source, in: Self.scope)
        guard case .found(let image) = references.image(source, in: Self.scope) else { Issue.record("not loaded"); return }
        #expect(image.data == Self.png)
        #expect(probes.count == 1)
    }

    @Test func aRelativePathThatNamesNothingOrAFolderIsMissing() async throws {
        let references = try await references()
        desktop.reply("POST /rpc/tasks/\(Self.session)/probe-paths", ["results": [["exists": false]]])
        let source = MarkdownImageSource("docs/none.png")
        await references.resolveImage(source, in: Self.scope)
        #expect(references.image(source, in: Self.scope) == .missing)
        desktop.reply("POST /rpc/tasks/\(Self.session)/probe-paths", ["results": [["exists": true, "kind": "directory", "absolute_path": "/wt/aaaa/docs/x.d"]]])
        let folder = MarkdownImageSource("docs/x.d")
        await references.resolveImage(folder, in: Self.scope)
        #expect(references.image(folder, in: Self.scope) == .missing)
    }

    @Test func aFileTheHostWillNotGiveIsMissing() async throws {
        for (reply, rpc) in [(FakeResponder.HTTPReply.text(status: 404, contentType: "text/plain", "path does not exist"), nil),
                             (.text(status: 400, contentType: "text/plain", "not a file"), nil),
                             (.binary(status: 200, contentType: "image/png", Data()), (code: "reply_too_large", message: "too large"))] as [(FakeResponder.HTTPReply, (code: String, message: String)?)] {
            let references = try await ConversationReferencesTests().resolved("/wt/aaaa/a.png", reply: reply, rpcError: rpc)
            #expect(references == .missing)
        }
    }

    private func resolved(_ path: String, reply: FakeResponder.HTTPReply, rpcError: (code: String, message: String)?) async throws -> ReferenceAnswer<ReplyImage> {
        let references = try await references()
        file("a.png", reply)
        if let rpcError { desktop.edit { $0.rpcErrors["GET /rpc/task-runs/run-1/binary-file"] = rpcError } }
        let source = MarkdownImageSource(path)
        await references.resolveImage(source, in: Self.scope)
        return references.image(source, in: Self.scope)
    }

    @Test func aLoadThatCouldNotBeMadeStaysLoadingAndIsRetried() async throws {
        let references = try await references()
        file("a.png", .text(status: 503, contentType: "text/plain", "restarting"))
        let source = MarkdownImageSource("/wt/aaaa/a.png")
        let resolving = Task { await references.resolveImage(source, in: Self.scope) }
        try await clock.waitForSleep(.seconds(1))
        #expect(references.image(source, in: Self.scope) == .unknown)
        file("a.png", .binary(status: 200, contentType: "image/png", Self.png))
        clock.advance(by: .seconds(1))
        await resolving.value
        guard case .found = references.image(source, in: Self.scope) else { Issue.record("not loaded"); return }
    }

    @Test func anAttachedImageLoadsThroughItsMetadata() async throws {
        let references = try await references()
        desktop.reply("GET /rpc/images/metadata", ["exists": true, "proxy_url": "/rpc/images/img-1/file", "file_name": "shelf.png", "format": "png"])
        desktop.edit { $0.replies["GET /rpc/images/img-1/file"] = .binary(status: 200, contentType: "image/png", Self.png) }
        let source = MarkdownImageSource("/wt/aaaa/.chro-context/ab.png")
        await references.resolveImage(source, in: Self.scope)
        #expect(references.image(source, in: Self.scope) == .found(ReplyImage(data: Self.png, fileName: "shelf.png", format: "png")))
        #expect(desktop.requests("GET", "/rpc/images/metadata").map { $0.query["path"] } == [".chro-context/ab.png"])

        desktop.reply("GET /rpc/images/metadata", ["exists": false])
        let gone = MarkdownImageSource(".chro-context/gone.png")
        await references.resolveImage(gone, in: Self.scope)
        #expect(references.image(gone, in: Self.scope) == .missing)
    }

    @Test func inlineAndUnusableImagesNeedNoRequest() async throws {
        let references = try await references()
        #expect(references.image(.inline(Self.png), in: Self.scope) == .found(ReplyImage(data: Self.png)))
        #expect(references.image(.unusable, in: Self.scope) == .missing)
    }

    // MARK: Preview

    @Test func aSessionsPreviewReadsItsExchangesAndQuestion() async throws {
        let (phone, _) = try await desktop.panelPhone()
        desktop.reply("GET /rpc/tasks/\(Self.other)/exchanges", ["turns": [
            ["session_id": "s2", "user": "second", "created_at": "2026-11-14T09:02:00.000Z"], ["session_id": "s1", "user": "first", "created_at": "2026-11-14T09:01:00.000Z"],
        ]])
        desktop.reply("GET /rpc/tasks/\(Self.other)/last-message", ["user": "second", "assistant": NSNull()])
        desktop.reply("GET /rpc/tasks/\(Self.other)/exchanges/s1", ["user": "first", "assistant": "done"])
        desktop.reply("GET /rpc/tasks/\(Self.other)/pending-question", ["approval": ["tool_name": "AskUserQuestion", "tool_input": ["questions": [["question": "Which?"]]]]])
        let workspace = phone.workspace
        #expect(try await workspace.exchangeTurns(sessionID: Self.other).map(\.id) == ["s2", "s1"])
        #expect(try await workspace.lastExchange(sessionID: Self.other) == SessionExchange(user: "second", assistant: nil))
        #expect(try await workspace.exchange(sessionID: Self.other, turnID: "s1") == SessionExchange(user: "first", assistant: "done"))
        #expect(try await workspace.pendingQuestion(sessionID: Self.other) == "Which?")
        desktop.reply("GET /rpc/tasks/\(Self.other)/pending-question", ["approval": NSNull()])
        #expect(try await workspace.pendingQuestion(sessionID: Self.other) == nil)
    }
}
