import Foundation
import Testing
@testable import ChroLink
@testable import ChroLinkTesting
@testable import ChroServices

/// What a conversation knows about the references it names (path-link.ts,
/// use-path-link.tsx): hits stay, misses are asked again after a while, and a
/// request that could not be made is no answer.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct ReferenceAnswersTests {
    /// The desktop's side: what exists, whether it can be asked, and every question it got.
    final class Desktop: @unchecked Sendable {
        private let lock = NSLock()
        private var _known: [String: Int] = [:]
        private var _reachable = true
        private var _asked: [[String]] = []
        private var gate: [CheckedContinuation<Void, Never>]?

        var known: [String: Int] { get { lock.withLock { _known } } set { lock.withLock { _known = newValue } } }
        var reachable: Bool { get { lock.withLock { _reachable } } set { lock.withLock { _reachable = newValue } } }
        var asked: [[String]] { lock.withLock { _asked } }

        /// Holds every question until `release`.
        func hold() { lock.withLock { gate = [] } }
        func release() {
            let waiting = lock.withLock { () -> [CheckedContinuation<Void, Never>] in
                defer { gate = nil }
                return gate ?? []
            }
            waiting.forEach { $0.resume() }
        }

        func ask(_ keys: [String]) async throws -> [String: Int] {
            await withCheckedContinuation { continuation in
                let passes = lock.withLock { () -> Bool in
                    _asked.append(keys)
                    guard gate != nil else { return true }
                    gate?.append(continuation)
                    return false
                }
                if passes { continuation.resume() }
            }
            guard reachable else { throw ServiceError.unavailable("offline") }
            return known.filter { keys.contains($0.key) }
        }
    }

    let desktop = Desktop()
    let clock = ManualClock()

    private func answers(capacity: Int = 100) -> ReferenceAnswers<String, Int> {
        ReferenceAnswers(missLifetime: .seconds(30), capacity: capacity, clock: clock) { [desktop] in try await desktop.ask($0) }
    }

    @Test func aHitStaysAndAMissIsAskedAgainLater() async {
        desktop.known = ["a": 1]
        let answers = answers()
        #expect(answers["a"] == .unknown)
        await answers.resolve(["a", "b"])
        #expect(answers["a"] == .found(1))
        #expect(answers["b"] == .missing)
        await answers.resolve(["a", "b"])
        #expect(desktop.asked == [["a", "b"]], "both are known for now")

        clock.advance(by: .seconds(30))
        #expect(answers["b"] == .missing, "still shown as missing while it is asked again")
        desktop.known = ["a": 1, "b": 2]
        await answers.resolve(["a", "b"])
        #expect(answers["b"] == .found(2))
        #expect(desktop.asked == [["a", "b"], ["b"]], "the hit is not asked again")
    }

    @Test func aFailedRequestIsNeitherAMissNorRememberedAndIsRetriedWithBackoff() async throws {
        desktop.known = ["a": 1]
        desktop.reachable = false
        let answers = answers()
        let resolving = Task { await answers.resolve(["a", "b"]) }
        for (attempt, seconds) in [1, 2, 4].enumerated() {
            try await clock.waitForSleep(.seconds(seconds))
            #expect(answers["a"] == .unknown)
            #expect(answers["b"] == .unknown, "not missing")
            #expect(desktop.asked.count == attempt + 1)
            if seconds == 4 { desktop.reachable = true }
            clock.advance(by: .seconds(seconds))
        }
        await resolving.value
        #expect(answers["a"] == .found(1))
        #expect(answers["b"] == .missing)
        #expect(desktop.asked.count == 4)
    }

    @Test func leavingTheScreenStopsTheRetries() async throws {
        desktop.reachable = false
        let answers = answers()
        let resolving = Task { await answers.resolve(["a"]) }
        try await clock.waitForSleep(.seconds(1))
        resolving.cancel()
        await resolving.value
        #expect(clock.pending.isEmpty)
        #expect(desktop.asked.count == 1)
        #expect(answers["a"] == .unknown)
    }

    @Test func aQuestionUnderWayIsShared() async throws {
        desktop.known = ["a": 1]
        desktop.hold()
        let answers = answers()
        let first = Task { await answers.resolve(["a"]) }
        try await eventually("asked") { [desktop] in desktop.asked.count == 1 }
        let second = Task { await answers.resolve(["a", "b"]) }
        try await eventually("the other key asked") { [desktop] in desktop.asked.count == 2 }
        #expect(desktop.asked == [["a"], ["b"]])
        // The first reader leaves: the second still gets the answer.
        first.cancel()
        desktop.release()
        await second.value
        #expect(answers["a"] == .found(1))
        #expect(answers["b"] == .missing)
    }

    @Test func theOldestAnswersGiveWay() async {
        desktop.known = ["a": 1, "b": 2, "c": 3]
        let answers = answers(capacity: 2)
        await answers.resolve(["a"])
        await answers.resolve(["b"])
        await answers.resolve(["c"])
        #expect(answers["a"] == .unknown)
        #expect(answers["b"] == .found(2))
        #expect(answers["c"] == .found(3))
        answers.forgetAll()
        #expect(answers["c"] == .unknown)
    }
}
