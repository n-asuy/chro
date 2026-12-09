import CoreGraphics
import Foundation

/// Draws diagrams, all in one web page, one at a time, the nearest to the reader
/// first. The page exists while there is something to draw; what it drew is kept
/// as vector pages, which the app draws without it.
@MainActor
public final class DiagramRenderer {
    /// The longest side of a diagram's page; a larger diagram is scaled down to it.
    static let maximumSide: CGFloat = 8_000

    /// Set, each diagram waits this long first (`-ChroDiagramPace`), so UI tests can watch them arrive.
    public var pace: Duration = .zero
    /// How long a diagram may take.
    var timeout: Duration = .seconds(10)
    /// How long the page outlives its last diagram.
    var idleLifetime: Duration = .seconds(20)

    private let font: URL?
    private(set) var page: DiagramPage?
    /// How many times a diagram was drawn.
    private(set) var drawn = 0

    private typealias Outcome = Result<Diagram, DiagramFailure>
    /// Someone who waits for a diagram, and how far from the reader it stands.
    private struct Waiter {
        var continuation: CheckedContinuation<Diagram, any Error>
        var distance: @MainActor () -> CGFloat
    }
    private var waiters: [DiagramRequest: [UUID: Waiter]] = [:]
    /// What is yet to draw, in the order it was asked for.
    private var pending: [DiagramRequest] = []
    private var worker: Task<Void, Never>?
    private var running: DiagramRequest?
    private var release: Task<Void, Never>?

    private final class Key: NSObject {
        let request: DiagramRequest
        init(_ request: DiagramRequest) { self.request = request }
        override var hash: Int { request.hashValue }
        override func isEqual(_ object: Any?) -> Bool { (object as? Key)?.request == request }
    }
    private final class Kept { let outcome: Outcome; init(_ outcome: Outcome) { self.outcome = outcome } }
    private let kept: NSCache<Key, Kept> = {
        let cache = NSCache<Key, Kept>()
        cache.totalCostLimit = 16 << 20
        return cache
    }()

    /// - Parameter font: the face labels are set in; the system's without one.
    public init(font: URL?) { self.font = font }

    /// What is already known of a diagram.
    public func known(_ request: DiagramRequest) -> Result<Diagram, DiagramFailure>? { kept.object(forKey: Key(request))?.outcome }

    /// Draws a diagram, or answers with the one drawn before. `distance` is how far
    /// from the reader it stands, asked whenever the next one to draw is chosen.
    /// Throws `DiagramFailure`, or `CancellationError` when the caller no longer waits.
    public func diagram(_ request: DiagramRequest, distance: @escaping @MainActor () -> CGFloat = { 0 }) async throws -> Diagram {
        if let known = known(request) { return try known.get() }
        let id = UUID()
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                // Cancelled before it waited: the handler below ran already.
                guard !Task.isCancelled else { return continuation.resume(throwing: CancellationError()) }
                waiters[request, default: [:]][id] = Waiter(continuation: continuation, distance: distance)
                if running != request, !pending.contains(request) { pending.append(request) }
                if worker == nil { worker = Task { await work() } }
            }
        } onCancel: {
            Task { @MainActor in self.abandon(request, id) }
        }
    }

    private func abandon(_ request: DiagramRequest, _ id: UUID) {
        guard let waiter = waiters[request]?.removeValue(forKey: id) else { return }
        waiter.continuation.resume(throwing: CancellationError())
        guard waiters[request]?.isEmpty == true else { return }
        waiters[request] = nil
        pending.removeAll { $0 == request }
    }

    private func work() async {
        release?.cancel()
        while !pending.isEmpty {
            // The page opens before anything is chosen: the screen settles meanwhile.
            _ = try? await openedPage()
            if pace > .zero { try? await Task.sleep(for: pace) }
            guard let request = nearest() else { break }
            pending.removeAll { $0 == request }
            running = request
            let outcome = await draw(request)
            // A page that did not answer says nothing about the diagram.
            if outcome != .failure(.unresponsive) {
                kept.setObject(Kept(outcome), forKey: Key(request), cost: (try? outcome.get().pdf.count) ?? 0)
            }
            running = nil
            for waiter in (waiters.removeValue(forKey: request) ?? [:]).values { waiter.continuation.resume(with: outcome.mapError { $0 }) }
        }
        worker = nil
        releaseWhenIdle()
    }

    private func nearest() -> DiagramRequest? {
        let distances = pending.map { request in waiters[request]?.values.map { $0.distance() }.min() ?? .infinity }
        return zip(pending, distances).min { $0.1 < $1.1 }?.0
    }

    private func openedPage() async throws -> DiagramPage {
        if let page { return page }
        let opened = DiagramPage(font: font)
        try await opened.load(within: timeout)
        page = opened
        return opened
    }

    /// Tried again in a new page when this one does not answer: the system may have
    /// ended its process, or suspended it with the app.
    private func draw(_ request: DiagramRequest) async -> Outcome {
        for _ in 0..<2 {
            do {
                let page = try await openedPage()
                drawn += 1
                return .success(try await page.draw(request, maximumSide: Self.maximumSide, within: timeout))
            } catch let failure as DiagramFailure {
                return .failure(failure)
            } catch {
                page = nil
            }
        }
        return .failure(.unresponsive)
    }

    private func releaseWhenIdle() {
        release?.cancel()
        release = Task { [weak self, idleLifetime] in
            guard (try? await Task.sleep(for: idleLifetime)) != nil else { return }
            self?.page = nil
        }
    }
}
