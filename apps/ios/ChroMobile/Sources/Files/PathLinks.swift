import ChroDomain
import ChroServices
import SwiftUI

/// Path and note links in a conversation: what `PathLinkResolver` knows of a
/// path-like string, and opening it.
///
/// The conversation reads the shared instance from `ExternalScreens.pathLinks`
/// (nil without the right-dock module): `target(_:in:)` while drawing,
/// `resolve(_:in:)` from a task, `open(_:…)` on tap.
@MainActor
final class PathLinks: Sendable {
    typealias Scope = PathLinkScope
    typealias Target = PathLinkTarget

    let resolver: PathLinkResolver
    private let editor: any EditorService

    nonisolated init(files: any FilesService, editor: any EditorService) {
        resolver = PathLinkResolver(files: files)
        self.editor = editor
    }

    /// The resolved target of `text`, nil until (or unless) the probe found it.
    func target(_ text: String, in scope: Scope) -> Target? { resolver.resolution(of: text, in: scope).value }

    /// Returns once every candidate is answered, or the calling task is cancelled.
    func resolve(_ texts: [String], in scope: Scope) async { await resolver.resolve(texts, in: scope) }

    /// The file a note link names, in the session's worktree, else the project (files-store.ts navigateToWikilink).
    func note(_ reference: String, in scope: Scope) async -> Target? {
        var checkouts: [(CheckoutScope, String?)] = [(.project(id: scope.projectID), nil)]
        if let sessionID = scope.sessionID { checkouts.insert((.run(sessionID: sessionID), sessionID), at: 0) }
        for (checkout, sessionID) in checkouts {
            if let path = try? await editor.resolve(reference, in: checkout) {
                return Target(projectID: scope.projectID, sessionID: sessionID, path: path, line: nil, isDirectory: false)
            }
        }
        return nil
    }

    /// The links attributed text carries; `OpenURLAction` hands them back to `link(of:)`.
    enum Link: Equatable {
        case path(String)
        case note(String)
    }

    private nonisolated static let pathScheme = "chro-path"
    private nonisolated static let noteScheme = "chro-note"

    nonisolated static func url(for link: Link) -> URL? {
        var components = URLComponents()
        switch link {
        case .path(let text): (components.scheme, components.path) = (pathScheme, text)
        case .note(let text): (components.scheme, components.path) = (noteScheme, text)
        }
        return components.url
    }

    nonisolated static func link(of url: URL) -> Link? {
        guard let text = URLComponents(url: url, resolvingAgainstBaseURL: false)?.path else { return nil }
        switch url.scheme {
        case pathScheme: return .path(text)
        case noteScheme: return .note(text)
        default: return nil
        }
    }

    /// Files open in the file screen at their line; folders open the dock's Files at that folder.
    static func open(_ target: Target, router: Router, sheets: SheetPresenter, external: ExternalScreens) {
        if target.isDirectory {
            guard let dock = external.dock else { return }
            let context = DockContext(projectID: target.projectID, sessionID: target.sessionID, panel: .files, revealPath: target.path)
            sheets.present(tall: true) { dock(context) }
        } else {
            sheets.dismiss()
            router.push(.panel(.file(FileLocation(projectID: target.projectID, sessionID: target.sessionID, path: target.path, line: target.line))))
        }
    }
}

extension EnvironmentValues {
    /// The scope path links below resolve against; set by the conversation for its session.
    @Entry var pathLinkScope: PathLinks.Scope?
}

/// Resolves the path-like spans of a view, opens them on tap: the conversation's
/// glue to `ExternalScreens.pathLinks`. Views read `target(_:)` while drawing and
/// call `resolve(_:)` from a task.
@MainActor
struct PathLinkContext {
    let links: PathLinks?
    let scope: PathLinks.Scope?

    func target(_ text: String) -> PathLinks.Target? {
        guard let links, let scope else { return nil }
        return links.target(text, in: scope)
    }

    func resolve(_ texts: [String]) async {
        guard let links, let scope, !texts.isEmpty else { return }
        await links.resolve(texts, in: scope)
    }
}

extension View {
    /// Handles taps on path and note links in this view's attributed text; other URLs go to the system.
    func openingPathLinks(_ context: PathLinkContext, router: Router, sheets: SheetPresenter, external: ExternalScreens) -> some View {
        environment(\.openURL, OpenURLAction { url in
            switch PathLinks.link(of: url) {
            case nil:
                return .systemAction
            case .path(let text):
                if let target = context.target(text) { PathLinks.open(target, router: router, sheets: sheets, external: external) }
            case .note(let reference):
                guard let links = context.links, let scope = context.scope else { break }
                Task {
                    if let target = await links.note(reference, in: scope) { PathLinks.open(target, router: router, sheets: sheets, external: external) }
                }
            }
            return .handled
        })
    }
}
