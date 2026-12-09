import ChroAPI
import ChroDomain
import ChroLink
import Foundation

/// What a conversation names, and a session's preview, over the link.
extension LiveWorkspace {
    // MARK: References

    /// The selector also takes the start of an id, which a word in prose does not mean.
    public func session(slug: String) async throws -> SessionSummary? {
        guard let view = try await sessionView(slug), view.slug == slug else { return nil }
        return summary(view)
    }

    public func session(id: String) async throws -> SessionSummary? { try await sessionView(id).map(summary) }

    /// `GET /v1/sessions/:session`; nil when it names no session.
    private func sessionView(_ selector: String) async throws -> SessionView? {
        do {
            return try await link().call(Routes.session(session: selector))
        } catch let error as APIError {
            if [ErrorCode.notFound, .ambiguous, .invalidSelector].contains(error.code) { return nil }
            throw ServiceError.unavailable(error.message)
        }
    }

    private func summary(_ view: SessionView) -> SessionSummary {
        let id = view.id.uuidString.lowercased()
        return SessionSummary(
            id: id,
            shortID: String(id.replacingOccurrences(of: "-", with: "").prefix(4)),
            projectID: view.project.id.uuidString.lowercased(),
            title: view.title.isEmpty ? nil : view.title,
            status: view.status,
            isRunning: view.state != .idle,
            awaitingInput: view.state == .awaitingInput,
            delegatedFromID: view.parent?.id.uuidString.lowercased(),
            note: view.note,
            summary: view.summary,
            agent: view.agent.flatMap(AgentKind.init(rawValue:)) ?? locked { profileAgent },
            branch: view.branch,
            createdAt: view.createdAt,
            updatedAt: view.updatedAt
        )
    }

    /// Errors of the device dispatcher that say nothing about the file (architecture doc §4.1).
    private static let unansweredCodes: Set<String> = unknownOutcomeCodes.union(["runtime_busy", "incompatible_api", "unauthorized", "internal"])

    /// `GET …/binary-file?relative_path=` of the project or the session's run.
    public func replyFile(_ path: String, in checkout: CheckoutScope) async throws -> Data? {
        let base: [String]
        do {
            base = try await PanelLiveCalls(workspace: self).base(checkout)
        } catch ServiceError.notFound {
            return nil
        }
        return try await bytes(RawRequest(path: RawRequest.path(base + ["binary-file"]), query: ["relative_path": path]))
    }

    public func attachedImage(sessionID: String?, path: String) async throws -> ReplyImage? {
        let metadata = try await imageMetadata(path)
        guard metadata.exists, let proxy = metadata.proxyUrl, let data = try await bytes(RawRequest(path: proxy)) else { return nil }
        return ReplyImage(data: data, fileName: metadata.fileName, format: metadata.format)
    }

    /// `GET /rpc/tasks/:id/reply-image?path=`.
    public func replyImage(sessionID: String, absolutePath: String) async throws -> ReplyImage? {
        try await bytes(RawRequest(path: RawRequest.path("rpc", "tasks", sessionID, "reply-image"), query: ["path": absolutePath]))
            .map { ReplyImage(data: $0) }
    }

    /// The bytes of a 2xx answer; nil when the host refused them, throws when it could not answer.
    private func bytes(_ request: RawRequest) async throws -> Data? {
        let response: RawResponse
        do {
            response = try await link().send(request)
        } catch let error as APIError {
            if Self.unansweredCodes.contains(error.code.rawValue) { throw ServiceError.unavailable(error.message) }
            return nil
        }
        switch response {
        case _ where response.status >= 500: throw ServiceError.unavailable(PanelLiveCalls.errorText(response))
        case _ where !response.isSuccess: return nil
        case .binary(_, _, let data), .json(_, let data): return data
        case .text(_, _, let text): return Data(text.utf8)
        }
    }

    // MARK: Preview

    private struct Turns: Decodable {
        struct Turn: Decodable {
            let sessionId: String
            let user: String
            let createdAt: Date
        }
        let turns: [Turn]
    }

    private struct Exchange: Decodable {
        let user: String?
        let assistant: String?
        var exchange: SessionExchange { SessionExchange(user: user, assistant: assistant) }
    }

    private struct PendingApprovalReply: Decodable { let approval: JSONValue? }

    public func exchangeTurns(sessionID: String) async throws -> [ExchangeTurn] {
        try await json(Turns.self, RawRequest(path: RawRequest.path("rpc", "tasks", sessionID, "exchanges"))).turns
            .map { ExchangeTurn(id: $0.sessionId, prompt: $0.user, createdAt: $0.createdAt) }
    }

    public func lastExchange(sessionID: String) async throws -> SessionExchange {
        try await json(Exchange.self, RawRequest(path: RawRequest.path("rpc", "tasks", sessionID, "last-message"))).exchange
    }

    public func exchange(sessionID: String, turnID: String) async throws -> SessionExchange {
        try await json(Exchange.self, RawRequest(path: RawRequest.path("rpc", "tasks", sessionID, "exchanges", turnID))).exchange
    }

    /// The approval's payload is kept as the desktop wrote it, so it is read with its own keys.
    public func pendingQuestion(sessionID: String) async throws -> String? {
        let body = try Self.successBody(try await send(RawRequest(path: RawRequest.path("rpc", "tasks", sessionID, "pending-question"))))
        let approval = try JSONDecoder().decode(PendingApprovalReply.self, from: body).approval
        return SessionHoverPreview.pendingQuestion(toolName: approval?["tool_name"]?.stringValue, input: approval?["tool_input"])
    }
}
