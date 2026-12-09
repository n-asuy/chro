import Foundation
import Testing
@testable import ChroLink
@testable import ChroLinkTesting
@testable import ChroServices

/// The idle timeout of a replay measures silence, not how long the replay takes.
@Suite(.timeLimit(.minutes(1)))
struct SilenceDeadlineTests {
    private let clock = ManualClock()

    /// Reads until `signal` ends, calling `heard` or `disarm` for what it yields.
    private func reading(_ signal: AsyncStream<Bool>) -> Task<Bool, Never> {
        let clock = self.clock
        return Task {
            await SilenceDeadline.reading(within: .seconds(30), clock: clock) { silence in
                for await disarms in signal { disarms ? silence.disarm() : silence.heard() }
                return Task.isCancelled
            } == false
        }
    }

    @Test func silenceEndsTheReading() async throws {
        let (signal, continuation) = AsyncStream<Bool>.makeStream()
        let read = reading(signal)
        try await clock.waitForSleep(.seconds(30))
        clock.advance(by: .seconds(30))
        #expect(await read.value == false)
        continuation.finish()
    }

    @Test func whatIsHeardMovesTheDeadlineOn() async throws {
        let (signal, continuation) = AsyncStream<Bool>.makeStream(bufferingPolicy: .unbounded)
        let read = reading(signal)
        try await clock.waitForSleep(.seconds(30))
        clock.advance(by: .seconds(20))
        continuation.yield(false)
        // Heard 20 s in: what is left of the first wait ends 10 s later, and 20 s remain.
        try await Task.sleep(for: .milliseconds(200))
        clock.advance(by: .seconds(10))
        try await clock.waitForSleep(.seconds(20))
        continuation.finish()
        #expect(await read.value)
    }

    @Test func aDisarmedDeadlineNeverEndsTheReading() async throws {
        let (signal, continuation) = AsyncStream<Bool>.makeStream(bufferingPolicy: .unbounded)
        let read = reading(signal)
        try await clock.waitForSleep(.seconds(30))
        continuation.yield(true)
        try await Task.sleep(for: .milliseconds(200))
        clock.advance(by: .seconds(60))
        try await Task.sleep(for: .milliseconds(100))
        continuation.finish()
        #expect(await read.value)
    }
}
