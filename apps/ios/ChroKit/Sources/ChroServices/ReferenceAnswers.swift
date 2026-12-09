import ChroDomain
import ChroLink
import Foundation
import Observation

/// What is known about one reference.
public enum ReferenceAnswer<Value: Equatable & Sendable>: Equatable, Sendable {
    /// Not asked yet, or the request could not be made: not the same as missing.
    case unknown
    case missing
    case found(Value)

    public var value: Value? { if case .found(let value) = self { value } else { nil } }
}

/// Answers about the references a conversation names (path-link.ts,
/// use-path-link.tsx), read while drawing and filled from a view's task.
///
/// A found reference stays found. A missing one is asked about again after
/// `missLifetime`, as an agent often writes a file moments after naming it. A
/// request that fails is no answer: it is neither remembered nor shown as
/// missing, and is made again with backoff while the view that asked is on screen.
@MainActor @Observable
public final class ReferenceAnswers<Key: Hashable & Sendable, Value: Equatable & Sendable> {
    private struct Entry {
        var value: Value?
        var answeredAt: Duration
    }

    private var entries: [Key: Entry] = [:]
    @ObservationIgnored private var order: [Key] = []
    @ObservationIgnored private var inFlight: [Key: Task<Void, any Error>] = [:]
    @ObservationIgnored private let missLifetime: Duration
    @ObservationIgnored private let capacity: Int
    @ObservationIgnored private let clock: any LinkClock
    @ObservationIgnored private let ask: @Sendable ([Key]) async throws -> [Key: Value]

    /// - Parameter ask: the found ones of the keys; throws when they could not be asked about.
    nonisolated init(missLifetime: Duration, capacity: Int, clock: any LinkClock, ask: @escaping @Sendable ([Key]) async throws -> [Key: Value]) {
        self.missLifetime = missLifetime
        self.capacity = capacity
        self.clock = clock
        self.ask = ask
    }

    public subscript(key: Key) -> ReferenceAnswer<Value> {
        guard let entry = entries[key] else { return .unknown }
        return entry.value.map(ReferenceAnswer.found) ?? .missing
    }

    /// Returns once every key has an answer, or the calling task is cancelled.
    func resolve(_ keys: [Key]) async {
        var failures = 0
        while !Task.isCancelled {
            let open = unanswered(keys)
            guard !open.isEmpty else { return }
            request(open.filter { inFlight[$0] == nil })
            var failed = false
            for task in Set(open.compactMap { inFlight[$0] }) {
                do { try await task.value } catch { failed = true }
            }
            guard failed else { continue }
            failures += 1
            guard (try? await clock.sleep(for: RetryBackoff.delay(afterFailures: failures))) != nil else { return }
        }
    }

    func forgetAll() {
        entries = [:]
        order = []
    }

    private func unanswered(_ keys: [Key]) -> [Key] {
        var seen: Set<Key> = []
        let now = clock.now()
        return keys.filter { key in
            guard seen.insert(key).inserted else { return false }
            guard let entry = entries[key] else { return true }
            return entry.value == nil && now - entry.answeredAt >= missLifetime
        }
    }

    /// One request for `keys`, in a task of its own: a reader who leaves does not
    /// take the answer from the others waiting for it.
    private func request(_ keys: [Key]) {
        guard !keys.isEmpty else { return }
        let task = Task { [ask] in
            defer { for key in keys { inFlight[key] = nil } }
            let found = try await ask(keys)
            record(keys, found: found)
        }
        for key in keys { inFlight[key] = task }
    }

    private func record(_ keys: [Key], found: [Key: Value]) {
        let now = clock.now()
        var entries = entries
        for key in keys {
            if entries.updateValue(Entry(value: found[key], answeredAt: now), forKey: key) != nil { order.removeAll { $0 == key } }
            order.append(key)
        }
        while order.count > capacity { entries[order.removeFirst()] = nil }
        self.entries = entries
    }
}
