import ChroDomain
import ChroLink
import Foundation

/// Where a conversation's references resolve: its task's roots, else the project.
public struct PathLinkScope: Hashable, Sendable {
    public var projectID: String
    public var sessionID: String?

    public init(projectID: String, sessionID: String? = nil) {
        self.projectID = projectID
        self.sessionID = sessionID
    }
}

/// A reference that names something the phone can open.
public struct PathLinkTarget: Hashable, Sendable {
    public var projectID: String
    /// The session whose worktree holds it; nil in the project's checkout.
    public var sessionID: String?
    /// Relative to that checkout.
    public var path: String
    public var line: Int?
    public var isDirectory: Bool

    public init(projectID: String, sessionID: String?, path: String, line: Int?, isDirectory: Bool) {
        self.projectID = projectID
        self.sessionID = sessionID
        self.path = path
        self.line = line
        self.isDirectory = isDirectory
    }

    public var checkout: CheckoutScope { sessionID.map { .run(sessionID: $0) } ?? .project(id: projectID) }
}

/// Path links in a conversation (session/components/path-link.ts): a path-like
/// string becomes a link only once the desktop confirms it names something that
/// exists, so a shown link always opens. Candidates pass the shape test
/// (`PathLinkShape`) first; those of one text are probed together.
@MainActor
public final class PathLinkResolver: Sendable {
    private struct Key: Hashable, Sendable {
        var scope: PathLinkScope
        var text: String
    }

    nonisolated static let missLifetime: Duration = .seconds(30)
    /// Conversations can name unbounded distinct paths; keep the recent ones.
    nonisolated static let capacity = 2048
    /// The server's `MAX_PROBE_PATHS`.
    nonisolated static let batchLimit = 256

    nonisolated let files: any FilesService
    private let answers: ReferenceAnswers<Key, PathLinkTarget>

    nonisolated public init(files: any FilesService, clock: any LinkClock = SystemLinkClock()) {
        self.files = files
        answers = ReferenceAnswers(missLifetime: Self.missLifetime, capacity: Self.capacity, clock: clock) { keys in
            var found: [Key: PathLinkTarget] = [:]
            for (scope, keys) in Dictionary(grouping: keys, by: \.scope) {
                var start = 0
                while start < keys.count {
                    let batch = Array(keys[start..<min(start + Self.batchLimit, keys.count)])
                    found.merge(try await Self.probe(batch, in: scope, files: files)) { first, _ in first }
                    start += batch.count
                }
            }
            return found
        }
    }

    /// What `text` names; text that cannot be a path is missing without being asked about.
    public func resolution(of text: String, in scope: PathLinkScope) -> ReferenceAnswer<PathLinkTarget> {
        let trimmed = text.trimmingCharacters(in: .whitespaces)
        return PathLinkShape.looksLikeFilePath(trimmed) ? answers[Key(scope: scope, text: trimmed)] : .missing
    }

    public func resolve(_ texts: [String], in scope: PathLinkScope) async {
        await answers.resolve(texts.map { $0.trimmingCharacters(in: .whitespaces) }.filter(PathLinkShape.looksLikeFilePath).map { Key(scope: scope, text: $0) })
    }

    private nonisolated static func probe(_ keys: [Key], in scope: PathLinkScope, files: any FilesService) async throws -> [Key: PathLinkTarget] {
        let checkout: CheckoutScope = scope.sessionID.map { .run(sessionID: $0) } ?? .project(id: scope.projectID)
        let results = try await files.probePaths(keys.map(\.text), in: checkout)
        guard results.count == keys.count else { throw ServiceError.unavailable("Unexpected response from the desktop.") }
        guard results.contains(where: \.exists) else { return [:] }
        let roots = try await roots(of: scope, files: files)
        var found: [Key: PathLinkTarget] = [:]
        for (key, result) in zip(keys, results) { found[key] = target(of: result, in: roots, projectID: scope.projectID) }
        return found
    }

    /// The file an absolute path names outright, in the checkouts the phone may
    /// read; nil elsewhere on the desktop.
    nonisolated static func target(ofAbsolutePath path: String, in scope: PathLinkScope, files: any FilesService) async throws -> PathLinkTarget? {
        target(of: PathProbeResult(exists: true, kind: .file, absolutePath: path), in: try await roots(of: scope, files: files), projectID: scope.projectID)
    }

    private nonisolated static func target(of result: PathProbeResult, in roots: [Root], projectID: String) -> PathLinkTarget? {
        guard let relative = result.relative(toAnyOf: roots.map(\.path)), !relative.path.isEmpty else { return nil }
        return PathLinkTarget(projectID: projectID, sessionID: roots[relative.rootIndex].sessionID, path: relative.path, line: result.line,
                              isDirectory: result.kind == .directory)
    }

    private struct Root: Sendable {
        var path: String
        var sessionID: String?
    }

    /// The session's worktree (when it has one), then the project. A checkout
    /// whose place could not be read throws: what lies in it is not known to be missing.
    private nonisolated static func roots(of scope: PathLinkScope, files: any FilesService) async throws -> [Root] {
        func root(_ checkout: CheckoutScope, sessionID: String?) async throws -> [Root] {
            do {
                return [Root(path: try await files.checkoutRoot(checkout), sessionID: sessionID)]
            } catch ServiceError.notFound {
                return []
            }
        }
        let worktree = if let sessionID = scope.sessionID { try await root(.run(sessionID: sessionID), sessionID: sessionID) } else { [Root]() }
        return worktree + (try await root(.project(id: scope.projectID), sessionID: nil))
    }
}
