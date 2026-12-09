import ChroDomain
import ChroLink
import Foundation

/// An image a reply shows.
public struct ReplyImage: Equatable, Sendable {
    public var data: Data
    /// The file, where the phone can open it.
    public var target: PathLinkTarget?
    /// An attached image's name and format.
    public var fileName: String?
    public var format: String?

    public init(data: Data, target: PathLinkTarget? = nil, fileName: String? = nil, format: String? = nil) {
        self.data = data
        self.target = target
        self.fileName = fileName
        self.format = format
    }
}

/// The sessions and images one session's conversation names, with what is known
/// about each (session-directory-context.tsx, markdown.tsx `AgentImage`).
@MainActor
public final class ConversationReferences {
    /// Where an image's bytes come from, once that is known.
    private enum ImageOrigin: Hashable, Sendable {
        case web(URL)
        case attached(String, sessionID: String?)
        case absolute(String, PathLinkScope)
        case file(PathLinkTarget)
    }

    /// Most eight-letter words are no session, and stay none.
    nonisolated static let sessionMissLifetime: Duration = .seconds(300)
    nonisolated static let sessionCapacity = 1024
    /// Lookups of one text under way together; the desktop takes 8 requests of a connection at a time.
    nonisolated static let concurrentLookups = 3
    /// The bytes held at once; an image drawn again after it gave way is loaded again.
    nonisolated static let imageCapacity = 24

    private let sessions: ReferenceAnswers<String, SessionSummary>
    private let images: ReferenceAnswers<ImageOrigin, ReplyImage>
    private let paths: PathLinkResolver?

    /// - Parameters:
    ///   - paths: resolves the conversation's path references; nil where files cannot be opened.
    ///   - fetch: an image from the web; nil when the address gives none, throws when it could not be reached.
    public init(conversation: any ConversationService, paths: PathLinkResolver?, clock: any LinkClock = SystemLinkClock(),
                fetch: @escaping @Sendable (URL) async throws -> Data? = WebImage.fetch) {
        self.paths = paths
        sessions = ReferenceAnswers(missLifetime: Self.sessionMissLifetime, capacity: Self.sessionCapacity, clock: clock) { slugs in
            try await Self.lookUp(slugs, in: conversation)
        }
        images = ReferenceAnswers(missLifetime: PathLinkResolver.missLifetime, capacity: Self.imageCapacity, clock: clock) { origins in
            var found: [ImageOrigin: ReplyImage] = [:]
            for origin in origins {
                found[origin] = try await Self.load(origin, conversation: conversation, files: paths?.files, fetch: fetch)
            }
            return found
        }
    }

    // MARK: Sessions

    /// The session `slug` names, nil until (or unless) the host knows one.
    public func session(slug: String) -> SessionSummary? { sessions[slug].value }

    public func resolveSessions(_ slugs: [String]) async { await sessions.resolve(slugs) }

    private nonisolated static func lookUp(_ slugs: [String], in conversation: any ConversationService) async throws -> [String: SessionSummary] {
        try await withThrowingTaskGroup(of: (String, SessionSummary?).self) { group in
            var waiting = slugs[...]
            func start() {
                guard let slug = waiting.popFirst() else { return }
                group.addTask { (slug, try await conversation.session(slug: slug)) }
            }
            for _ in 0..<concurrentLookups { start() }
            var found: [String: SessionSummary] = [:]
            for try await (slug, session) in group {
                found[slug] = session
                start()
            }
            return found
        }
    }

    // MARK: Images

    /// What is known of an image: loading while unknown, missing only once known missing.
    public func image(_ source: MarkdownImageSource, in scope: PathLinkScope) -> ReferenceAnswer<ReplyImage> {
        if case .inline(let data) = source { return .found(ReplyImage(data: data)) }
        switch origin(of: source, in: scope) {
        case .unknown: return .unknown
        case .missing: return .missing
        case .found(let origin): return images[origin]
        }
    }

    /// Returns once the image is loaded or known missing, or the calling task is cancelled.
    public func resolveImage(_ source: MarkdownImageSource, in scope: PathLinkScope) async {
        if case .relative(let path) = source { await paths?.resolve([path], in: scope) }
        if case .found(let origin) = origin(of: source, in: scope) { await images.resolve([origin]) }
    }

    /// Only a relative path waits on resolution.
    private func origin(of source: MarkdownImageSource, in scope: PathLinkScope) -> ReferenceAnswer<ImageOrigin> {
        switch source {
        case .remote(let url): return .found(.web(url))
        case .attached(let path): return .found(.attached(path, sessionID: scope.sessionID))
        case .absolute(let path): return .found(.absolute(path, scope))
        case .inline, .unusable: return .missing
        case .relative(let path):
            switch paths?.resolution(of: path, in: scope) {
            case .unknown?: return .unknown
            case .found(let target)? where !target.isDirectory: return .found(.file(target))
            default: return .missing
            }
        }
    }

    private nonisolated static func load(_ origin: ImageOrigin, conversation: any ConversationService, files: (any FilesService)?,
                                         fetch: @Sendable (URL) async throws -> Data?) async throws -> ReplyImage? {
        switch origin {
        case .web(let url):
            return try await fetch(url).map { ReplyImage(data: $0) }
        case .attached(let path, let sessionID):
            return try await conversation.attachedImage(sessionID: sessionID, path: path)
        case .absolute(let path, let scope):
            // A file of a checkout the phone browses opens there; elsewhere the session serves what its replies name.
            if let files, let target = try await PathLinkResolver.target(ofAbsolutePath: path, in: scope, files: files) {
                return try await file(target, conversation: conversation)
            }
            guard let sessionID = scope.sessionID else { return nil }
            return try await conversation.replyImage(sessionID: sessionID, absolutePath: path)
        case .file(let target):
            return try await file(target, conversation: conversation)
        }
    }

    private nonisolated static func file(_ target: PathLinkTarget, conversation: any ConversationService) async throws -> ReplyImage? {
        try await conversation.replyFile(target.path, in: target.checkout).map { ReplyImage(data: $0, target: target) }
    }

    /// Leaving the conversation lets its image bytes go.
    public func releaseImages() { images.forgetAll() }
}

/// Images a reply links on the web.
public enum WebImage {
    /// Nil when the address gives no image; throws while the network cannot be reached.
    public static let fetch: @Sendable (URL) async throws -> Data? = { url in
        do {
            let (data, response) = try await URLSession.shared.data(from: url)
            return (response as? HTTPURLResponse).map { (200..<300).contains($0.statusCode) } ?? false ? data : nil
        } catch let error as URLError {
            switch error.code {
            case .notConnectedToInternet, .networkConnectionLost, .timedOut, .cancelled: throw error
            default: return nil
            }
        }
    }
}
