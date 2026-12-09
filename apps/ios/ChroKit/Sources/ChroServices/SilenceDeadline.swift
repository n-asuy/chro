import ChroLink
import Foundation

/// Measures how long a stream has been silent: the deadline moves on with
/// everything that is heard, so it bounds silence and not how long reading takes.
final class SilenceDeadline: @unchecked Sendable {
    private let limit: Duration
    private let clock: any LinkClock
    private let lock = NSLock()
    /// Nil once disarmed.
    private var deadline: Duration?

    init(_ limit: Duration, clock: any LinkClock) {
        self.limit = limit
        self.clock = clock
        deadline = clock.now() + limit
    }

    /// Something arrived.
    func heard() { lock.withLock { if deadline != nil { deadline = clock.now() + limit } } }

    /// Silence no longer matters.
    func disarm() { lock.withLock { deadline = nil } }

    /// Reads with `body` until it returns, or cancels it and returns nil once the deadline passes.
    static func reading<T: Sendable>(within limit: Duration, clock: any LinkClock, _ body: @escaping @Sendable (SilenceDeadline) async -> T) async -> T? {
        let silence = SilenceDeadline(limit, clock: clock)
        return await withTaskGroup(of: T?.self) { group in
            group.addTask { await body(silence) }
            group.addTask {
                await silence.expire()
                return nil
            }
            defer { group.cancelAll() }
            return await group.next() ?? nil
        }
    }

    /// Returns once the deadline has passed or the task is cancelled; never after `disarm`.
    private func expire() async {
        while let remaining = lock.withLock({ deadline.map { $0 - clock.now() } }) {
            guard remaining > .zero, (try? await clock.sleep(for: remaining)) != nil else { return }
        }
        // Disarmed: the body decides when the reading ends.
        while (try? await Task.sleep(for: .seconds(3600))) != nil {}
    }
}
