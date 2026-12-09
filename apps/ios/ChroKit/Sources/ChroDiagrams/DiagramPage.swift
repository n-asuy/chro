import Foundation
import WebKit

/// The files of the page that draws, and nothing else of the app.
enum DiagramResources {
    static let scheme = "chro-diagram"
    static let page = URL(string: "chro-diagram://app/")!
    static let library = resource("mermaid.min.js")
    static let licences = resource("mermaid-licenses.txt")

    private static func resource(_ name: String) -> URL { Bundle.module.resourceURL!.appending(path: name) }

    /// The file behind an address of the page; nil for any other address.
    static func file(for url: URL, font: URL?) -> (url: URL, contentType: String)? {
        guard url.scheme == scheme, url.host() == page.host() else { return nil }
        switch url.path(percentEncoded: true) {
        case "/": return (resource("diagram-page.html"), "text/html; charset=utf-8")
        case "/page.js": return (resource("diagram-page.js"), "text/javascript; charset=utf-8")
        case "/library.js": return (library, "text/javascript; charset=utf-8")
        case "/font": return font.map { ($0, "font/ttf") }
        default: return nil
        }
    }
}

/// The web page diagrams are drawn in: the app's own files under a content
/// policy that lets it load nothing else, in a data store that keeps nothing,
/// with no way to the app's data and no way off the page. Agents write what it
/// draws, so its answers are read as untrusted.
@MainActor
final class DiagramPage {
    let webView: WKWebView
    private let host: Host

    /// The viewport charts that fill their container are laid out in, as wide as a phone.
    private static let viewport = CGRect(x: 0, y: 0, width: 600, height: 800)

    init(font: URL?) {
        host = Host(font: font)
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        configuration.setURLSchemeHandler(host, forURLScheme: DiagramResources.scheme)
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        webView = WKWebView(frame: Self.viewport, configuration: configuration)
        webView.navigationDelegate = host
        webView.uiDelegate = host
        #if os(iOS)
        webView.isOpaque = false
        webView.backgroundColor = .clear
        webView.scrollView.backgroundColor = .clear
        #endif
    }

    /// Returns once the library is there to call.
    func load(within timeout: Duration) async throws {
        try await answer(within: timeout) { done in
            self.host.loaded = { done($0) }
            self.webView.load(URLRequest(url: DiagramResources.page))
        }
    }

    func draw(_ request: DiagramRequest, maximumSide: CGFloat, within timeout: Duration) async throws -> Diagram {
        let deadline = ContinuousClock.now + timeout
        // The Objective-C forms (`__`) of these three calls: built with the iOS 26
        // SDK, their Swift forms link libswiftWebKit.dylib, which iOS 17 and 18
        // do not have, and the app stops at launch there.
        let drawn: Drawn = try await answer(within: timeout) { done in
            self.webView.__callAsyncJavaScript(
                "return await renderDiagram(source, theme, maximumSide)",
                arguments: ["source": request.source, "theme": request.appearance.rawValue, "maximumSide": Double(maximumSide)],
                inFrame: nil, in: .page
            ) { value, error in
                if let error { return done(.failure(error)) }
                done(value.map { Drawn.read($0, maximumSide: maximumSide) } ?? .failure(DiagramPageError.unreadable))
            }
        }
        defer { webView.evaluateJavaScript("clearDiagram()") { _, _ in } }
        let configuration = WKPDFConfiguration()
        configuration.__rect = CGRect(origin: .zero, size: drawn.size)
        configuration.allowTransparentBackground = true
        let pdf: Data = try await answer(within: deadline - .now) { done in
            self.webView.__createPDF(with: configuration) { data, error in
                done(data.map { .success($0) } ?? .failure(error ?? DiagramPageError.unreadable))
            }
        }
        return Diagram(pdf: pdf, size: drawn.size, title: drawn.title)
    }

    /// What the page says of a drawn diagram.
    private struct Drawn: Sendable {
        var size: CGSize
        var title: String?

        static func read(_ answer: Any, maximumSide: CGFloat) -> Result<Drawn, any Error> {
            guard let fields = answer as? [String: Any] else { return .failure(DiagramPageError.unreadable) }
            if let message = fields["invalid"] as? String {
                return .failure(DiagramFailure.invalid(message.isEmpty ? nil : String(message.prefix(500))))
            }
            guard let width = fields["width"] as? Double, let height = fields["height"] as? Double,
                  width >= 1, height >= 1, width <= maximumSide + 1, height <= maximumSide + 1 else { return .failure(DiagramPageError.unreadable) }
            let title = (fields["title"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            return .success(Drawn(size: CGSize(width: width, height: height), title: title.isEmpty ? nil : String(title.prefix(200))))
        }
    }

    /// The answer `start` brings, or a failure at the deadline. Nothing but the
    /// caller holds the page while it waits: dropping it ends a process that hangs.
    private func answer<Value: Sendable>(within timeout: Duration, _ start: (@escaping @MainActor (Result<Value, any Error>) -> Void) -> Void) async throws -> Value {
        try await withCheckedThrowingContinuation { continuation in
            let waiting = Waiting(continuation)
            waiting.timer = Task {
                guard (try? await Task.sleep(for: max(timeout, .zero))) != nil else { return }
                waiting.settle(.failure(DiagramPageError.silent))
            }
            start { waiting.settle($0) }
        }
    }

    @MainActor
    private final class Waiting<Value: Sendable> {
        private var continuation: CheckedContinuation<Value, any Error>?
        var timer: Task<Void, Never>?

        init(_ continuation: CheckedContinuation<Value, any Error>) { self.continuation = continuation }

        func settle(_ result: Result<Value, any Error>) {
            continuation?.resume(with: result)
            continuation = nil
            timer?.cancel()
        }
    }

    /// Serves the page its files and keeps it where it is.
    private final class Host: NSObject, WKURLSchemeHandler, WKNavigationDelegate, WKUIDelegate {
        let font: URL?
        var loaded: ((Result<Void, any Error>) -> Void)?

        init(font: URL?) { self.font = font }

        func webView(_ webView: WKWebView, start task: any WKURLSchemeTask) {
            guard let url = task.request.url, let file = DiagramResources.file(for: url, font: font), let data = try? Data(contentsOf: file.url),
                  let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: "HTTP/1.1",
                                                 headerFields: ["Content-Type": file.contentType, "Content-Length": String(data.count)])
            else {
                task.didFailWithError(URLError(.fileDoesNotExist))
                return
            }
            task.didReceive(response)
            task.didReceive(data)
            task.didFinish()
        }

        func webView(_ webView: WKWebView, stop task: any WKURLSchemeTask) {}

        /// The page itself is the only document, in any frame.
        func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
            action.request.url == DiagramResources.page && action.targetFrame?.isMainFrame == true ? .allow : .cancel
        }

        func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration, for action: WKNavigationAction,
                     windowFeatures: WKWindowFeatures) -> WKWebView? { nil }

        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) { report(.success(())) }
        func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: any Error) { report(.failure(error)) }
        func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: any Error) { report(.failure(error)) }

        private func report(_ result: Result<Void, any Error>) {
            loaded?(result)
            loaded = nil
        }
    }
}

enum DiagramPageError: Error {
    /// No answer by the deadline.
    case silent
    /// An answer that is none.
    case unreadable
}
