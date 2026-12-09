@testable import ChroDiagrams
import CoreGraphics
import Foundation
import Network
import Testing
import WebKit

/// Drawing with the bundled library, in a real web view.
@MainActor @Suite(.serialized)
struct DiagramRendererTests {
    private static let font = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().appending(path: "../../../ChroMobile/Resources/Fonts/InterVariable.ttf").standardizedFileURL

    private let renderer = DiagramRenderer(font: Self.font)

    private func draw(_ source: String, _ appearance: DiagramAppearance = .light) async throws -> Diagram {
        try await renderer.diagram(DiagramRequest(source: source, appearance: appearance))
    }

    private func failure(_ source: String) async -> DiagramFailure? {
        do {
            _ = try await draw(source)
            return nil
        } catch {
            return error as? DiagramFailure
        }
    }

    /// Runs `script` in the page that draws, as code that got past the library would.
    private func inPage(_ script: String) async throws -> Any? {
        let view = try #require(renderer.page?.webView)
        return try await view.evaluateJavaScript(script)
    }

    // MARK: Drawing

    @Test func aDiagramIsAVectorPageOfItsOwnSize() async throws {
        let diagram = try await draw("graph TD\n  A[Start] --> B{Ready?}\n  B -->|yes| C[Ship it]")
        let document = try #require(diagram.document)
        #expect(document.numberOfPages == 1)
        let box = try #require(document.page(at: 1)).getBoxRect(.mediaBox)
        #expect(abs(box.width - diagram.size.width) <= 1 && abs(box.height - diagram.size.height) <= 1)
        #expect(diagram.size.height > diagram.size.width, "top to bottom")
        #expect(diagram.size.width > 100 && diagram.size.width < 400)
    }

    @Test func itsAccessibleTitleComesWithIt() async throws {
        #expect(try await draw("graph TD\n  accTitle: Order flow\n  A --> B").title == "Order flow")
        #expect(try await draw("graph TD\n  A --> B").title == nil)
    }

    @Test func labelsAreSetInTheAppsFont() async throws {
        let diagram = try await draw("sequenceDiagram\n  Alice->>Bob: 在庫を確認 Hello")
        #expect(String(decoding: diagram.pdf, as: Unicode.ASCII.self).contains("Inter"))
    }

    @Test func lightAndDarkAreDrawnApart() async throws {
        let source = "graph LR\n  A --> B"
        let light = try await draw(source), dark = try await draw(source, .dark)
        #expect(light.size == dark.size)
        #expect(try #require(light.pixels()) != (try #require(dark.pixels())))
        #expect(try await draw(source) == light, "and back")
    }

    @Test func theGroundIsTransparent() async throws {
        let pixels = try #require(try await draw("graph LR\n  A --> B").pixels())
        #expect(pixels[3] == 0, "the corner")
    }

    @Test func aVeryLargeDiagramStaysWithinAPage() async throws {
        let chain = (0..<160).map { "N\($0)[Step \($0)] --> N\($0 + 1)" }.joined(separator: "\n  ")
        let diagram = try await draw("graph TD\n  \(chain)")
        #expect(diagram.size.height <= DiagramRenderer.maximumSide + 1 && diagram.size.height > DiagramRenderer.maximumSide - 1)
        #expect(try #require(diagram.pixels()).contains { $0 != 0 })
    }

    /// Every kind the library draws, so its lazily built parts all run under the page's policy.
    @Test(arguments: [
        "graph TD\n  A --> B", "flowchart LR\n  subgraph S\n  A@{ shape: cyl, label: \"db\" } --> B\n  end",
        "sequenceDiagram\n  A->>B: hi", "classDiagram\n  A <|-- B\n  A : +int x", "stateDiagram-v2\n  [*] --> S", "erDiagram\n  A ||--o{ B : has",
        "gantt\n  title G\n  dateFormat YYYY-MM-DD\n  section S\n  T :a1, 2024-01-01, 30d", "pie title P\n  \"a\" : 1\n  \"b\" : 2",
        "journey\n  title J\n  section S\n    Go: 5: Me", "gitGraph\n  commit\n  branch b\n  commit", "mindmap\n  root((r))\n    A", "timeline\n  2024 : x",
        "quadrantChart\n  x-axis a --> b\n  y-axis c --> d\n  P: [0.3, 0.6]", "xychart-beta\n  x-axis [a, b]\n  bar [1, 2]",
        "requirementDiagram\n  requirement r {\n  id: 1\n  text: t\n  }", "C4Context\n  Person(a, \"A\")\n  System(b, \"B\")\n  Rel(a, b, \"uses\")",
        "sankey-beta\n\nA,B,10", "block-beta\n  columns 1\n  a", "packet-beta\n  0-15: \"x\"", "kanban\n  Todo\n    t[Task]",
        "architecture-beta\n  service db(database)[DB]", "radar-beta\n  axis a, b, c\n  curve x{1, 2, 3}", "treemap-beta\n\"A\"\n    \"B\": 1",
        "graph TD\n  A[\"$$x^2$$\"] --> B",
    ])
    func everyKindIsDrawn(source: String) async throws {
        let diagram = try await draw(source)
        #expect(diagram.size.width > 1 && diagram.size.height > 1)
        #expect(try #require(diagram.pixels()).contains { $0 != 0 })
    }

    @Test func theLibraryIsTheOneTheDesktopResolves() throws {
        let lock = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appending(path: "../../../../../bun.lock").standardizedFileURL
        let found = try #require(try String(contentsOf: lock, encoding: .utf8).firstMatch(of: /"mermaid": \["mermaid@([^"]+)"/))
        let library = try String(contentsOf: DiagramResources.library, encoding: .utf8)
        #expect(library.contains("version:\"\(found.1)\""))
        #expect(try String(contentsOf: DiagramResources.licences, encoding: .utf8).contains("mermaid \(found.1)\n"))
    }

    // MARK: Errors

    @Test func textThatIsNoDiagramFails() async {
        #expect(await failure("graph TD\n  A --> --> B") == .invalid(nil))
        #expect(await failure("not a diagram") == .invalid(nil))
        #expect(renderer.known(DiagramRequest(source: "not a diagram", appearance: .light)) == .failure(.invalid(nil)), "asked once")
    }

    @Test func aFailureLeavesNothingBehind() async throws {
        _ = await failure("graph TD\n  A --> --> B")
        let elements = try #require(try await inPage("document.body.children.length") as? Int)
        _ = await failure("sequenceDiagram\n  A->>")
        _ = try await draw("graph TD\n  A --> B")
        #expect(try await inPage("document.body.children.length") as? Int == elements)
        #expect(try await inPage("document.getElementById('stage').children.length") as? Int == 0)
    }

    // MARK: Containment

    @Test(arguments: [
        "graph TD\n  A[\"<img src=x onerror='window.reached=1'>\"] --> B",
        "graph TD\n  A[\"<script>window.reached=1</script>\"] --> B",
        "graph TD\n  A --> B\n  click A call reach()\n  click B href \"javascript:window.reached=1\"",
        "%%{init: {\"securityLevel\": \"loose\", \"startOnLoad\": true}}%%\ngraph TD\n  A[\"<svg onload='window.reached=1'></svg>\"] --> B",
        "---\nconfig:\n  securityLevel: loose\n  htmlLabels: true\n---\ngraph TD\n  A[\"<iframe srcdoc='<script>parent.reached=1</script>'></iframe>\"] --> B",
    ])
    func aDiagramRunsNothing(source: String) async throws {
        _ = try await draw("graph TD\n  X --> Y")
        _ = try await inPage("window.reached = 0; window.reach = () => { window.reached = 1 }; 0")
        _ = await failure(source)
        try await Task.sleep(for: .milliseconds(100))
        #expect(try await inPage("window.reached") as? Int == 0)
        #expect(try await inPage("mermaid.mermaidAPI.getSiteConfig().securityLevel") as? String == "strict")
    }

    @Test func nothingReachesTheNetwork() async throws {
        let server = try await LoopbackServer()
        let address = "http://127.0.0.1:\(server.port)"
        _ = try? await URLSession.shared.data(from: URL(string: "\(address)/control")!)
        #expect(server.connections == 1, "the server is there to be reached")

        for source in [
            "flowchart TD\n  A@{ img: \"\(address)/node.png\", label: \"x\", w: 60, h: 60 } --> B",
            "flowchart TD\n  A[\"<img src='\(address)/label.png'>\"] --> B",
            "%%{init: {\"themeCSS\": \"@import url(\(address)/a.css); .node rect { background: url(\(address)/b.png); fill: url(\(address)/c.svg#x) }\"}}%%\ngraph TD\n  A --> B",
            "graph TD\n  A --> B\n  style A fill:url(\(address)/d.svg#x)",
        ] { _ = await failure(source) }
        // What code in the page could try, had it run.
        for script in [
            "fetch('\(address)/fetch').catch(() => 0); 0",
            "new Image().src = '\(address)/image'; 0",
            "{ const s = document.createElement('script'); s.src = '\(address)/script'; document.body.append(s); } 0",
            "{ const l = document.createElement('link'); l.rel = 'stylesheet'; l.href = '\(address)/style'; document.head.append(l); } 0",
            "{ const f = document.createElement('iframe'); f.src = '\(address)/frame'; document.body.append(f); } 0",
            "{ const f = document.createElement('form'); f.action = '\(address)/form'; document.body.append(f); f.submit(); } 0",
            "try { new WebSocket('ws://127.0.0.1:\(server.port)/socket') } catch {} 0",
            "try { navigator.sendBeacon('\(address)/beacon') } catch {} 0",
            "window.open('\(address)/window'); 0",
            "location.href = '\(address)/navigation'; 0",
        ] { _ = try? await inPage(script) }
        try await Task.sleep(for: .milliseconds(600))
        #expect(server.connections == 1)
        #expect(renderer.page?.webView.url == DiagramResources.page)
        #expect(try await draw("graph LR\n  P --> Q").size.width > 1, "and it still draws")
    }

    @Test func thePageAnswersOnlyForItsOwnFiles() {
        for path in ["/", "/page.js", "/library.js", "/font"] {
            #expect(DiagramResources.file(for: URL(string: "chro-diagram://app\(path)")!, font: Self.font) != nil, "\(path)")
        }
        for address in ["chro-diagram://app/..", "chro-diagram://app/../Info.plist", "chro-diagram://app/Resources/mermaid-licenses.txt", "chro-diagram://other/",
                        "file:///etc/hosts", "chro-diagram://app/%2e%2e/Info.plist"] {
            #expect(DiagramResources.file(for: URL(string: address)!, font: Self.font) == nil, "\(address)")
        }
        #expect(DiagramResources.file(for: URL(string: "chro-diagram://app/font")!, font: nil) == nil)
    }

    // MARK: Many diagrams, one page

    @Test func manyDiagramsShareOnePage() async throws {
        let clock = ContinuousClock()
        let started = clock.now
        let page = Task { try await draw("graph TD\n  First --> Diagram") }
        _ = try await page.value
        let first = clock.now - started
        let view = renderer.page?.webView
        let rest = try await clock.measure {
            try await withThrowingTaskGroup(of: Diagram.self) { group in
                for index in 0..<20 {
                    group.addTask { try await draw("graph TD\n  A\(index)[Receive order \(index)] --> B{In stock?}\n  B -->|yes| C[Ship]\n  B -->|no| D[Restock]\n  D --> B") }
                }
                for try await diagram in group { #expect(diagram.size.width > 1) }
            }
        }
        #expect(renderer.page?.webView === view)
        print("first diagram, page included: \(first); 20 more: \(rest)")
        #expect(rest < .seconds(5))
    }

    @Test func aRequestIsDrawnOnceForEveryoneWhoWaits() async throws {
        let request = DiagramRequest(source: "graph TD\n  Same --> Diagram", appearance: .light)
        async let one = renderer.diagram(request)
        async let two = renderer.diagram(request)
        #expect(try await one == two)
        #expect(renderer.drawn == 1)
        #expect(try await renderer.diagram(request) == one)
        #expect(renderer.drawn == 1, "remembered")
        #expect(renderer.known(request) == .success(try await one))
    }

    @Test func whatIsNearestTheReaderIsDrawnFirst() async throws {
        var order: [String] = []
        // The reader moves while the page opens: where they are then is what counts.
        var reader = 0
        let tasks = ["a", "b", "c", "d"].enumerated().map { index, name in
            Task { @MainActor in
                _ = try? await renderer.diagram(DiagramRequest(source: "graph TD\n  \(name) --> z", appearance: .light)) { CGFloat(abs(index - reader)) }
                order.append(name)
            }
        }
        await Task.yield()
        reader = 2
        for task in tasks { await task.value }
        #expect(order == ["c", "b", "d", "a"], "as near: the one asked for first")
    }

    @Test func whatNobodyWaitsForIsNotDrawn() async throws {
        let first = Task { try await draw("graph TD\n  kept --> z") }
        let second = Task { try await draw("graph TD\n  dropped --> z") }
        await Task.yield()
        second.cancel()
        _ = try await first.value
        await #expect(throws: CancellationError.self) { try await second.value }
        _ = try await draw("graph TD\n  after --> z")
        #expect(renderer.drawn == 2)
    }

    // MARK: A page that stops answering

    @Test func aDiagramThatTakesTooLongFailsAndTheNextIsDrawn() async throws {
        _ = try await draw("graph TD\n  A --> B")
        let stuck = renderer.page
        // As a diagram the library never finishes would.
        _ = try await inPage("window.renderDiagram = () => new Promise(() => {}); 0")
        renderer.timeout = .milliseconds(400)
        let retried = try await draw("graph TD\n  B --> C")
        #expect(retried.size.width > 1, "tried again in a new page")
        #expect(renderer.page !== stuck)

        renderer.timeout = .zero
        #expect(await failure("graph TD\n  C --> D") == .unresponsive)
        #expect(renderer.known(DiagramRequest(source: "graph TD\n  C --> D", appearance: .light)) == nil, "not held against it")
        renderer.timeout = .seconds(10)
        #expect(try await draw("graph TD\n  C --> D").size.width > 1)
    }

    /// A script that never yields holds the page's process, not the app.
    @Test func aPageInALoopIsGivenUp() async throws {
        _ = try await draw("graph TD\n  A --> B")
        _ = try await inPage("window.renderDiagram = () => { for (;;) {} }; 0")
        renderer.timeout = .seconds(1)
        let ticks = Task { @MainActor in
            var longest = Duration.zero
            let clock = ContinuousClock()
            var last = clock.now
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(10))
                longest = max(longest, clock.now - last)
                last = clock.now
            }
            return longest
        }
        #expect(try await draw("graph TD\n  B --> C").size.width > 1)
        ticks.cancel()
        #expect(await ticks.value < .milliseconds(500), "the app kept running")
    }

    @Test func anIdlePageIsReleased() async throws {
        renderer.idleLifetime = .milliseconds(100)
        _ = try await draw("graph TD\n  A --> B")
        #expect(renderer.page != nil)
        for _ in 0..<40 where renderer.page != nil { try await Task.sleep(for: .milliseconds(50)) }
        #expect(renderer.page == nil)
        #expect(try await draw("graph TD\n  B --> C").size.width > 1)
    }
}

extension Diagram {
    /// The page drawn small, as premultiplied RGBA; nil for a page that is none.
    fileprivate func pixels(side: Int = 64) -> [UInt8]? {
        guard let document, let page = document.page(at: 1),
              let context = CGContext(data: nil, width: side, height: side, bitsPerComponent: 8, bytesPerRow: side * 4, space: CGColorSpaceCreateDeviceRGB(),
                                      bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
        context.scaleBy(x: CGFloat(side) / size.width, y: CGFloat(side) / size.height)
        context.drawPDFPage(page)
        guard let data = context.data else { return nil }
        return Array(UnsafeRawBufferPointer(start: data, count: side * side * 4))
    }
}

/// Counts who connects.
private final class LoopbackServer: @unchecked Sendable {
    private let listener: NWListener
    private let lock = NSLock()
    private var count = 0

    var connections: Int { lock.withLock { count } }
    var port: UInt16 { listener.port?.rawValue ?? 0 }

    init() async throws {
        listener = try NWListener(using: .tcp, on: .any)
        listener.newConnectionHandler = { [weak self] connection in
            self?.lock.withLock { self?.count += 1 }
            connection.start(queue: .global())
            connection.send(content: Data("HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n".utf8), completion: .contentProcessed { _ in connection.cancel() })
        }
        await withCheckedContinuation { (ready: CheckedContinuation<Void, Never>) in
            listener.stateUpdateHandler = { if case .ready = $0 { ready.resume() } }
            listener.start(queue: .global())
        }
        listener.stateUpdateHandler = nil
    }

    deinit { listener.cancel() }
}
