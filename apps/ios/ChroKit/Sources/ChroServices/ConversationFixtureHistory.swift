import Foundation

/// How the fixture's conversations load (`-ChroHistory`); without one they are there at once.
public enum FixtureHistory: String, Sendable {
    /// The history cannot be loaded, nor by the first Retry; the second one loads it.
    case unreadable
    /// The history is loaded and holds nothing.
    case empty
    /// Only the newest turn's run is loaded; "Load earlier history" loads the rest.
    case paged
    /// Every subscription starts over from nothing before the history is there
    /// again, and the link drops once while it is open.
    case unsteady
}

/// The history the fixture still withholds, by session.
final class FixtureHistoryState: @unchecked Sendable {
    let mode: FixtureHistory?
    private let lock = NSLock()
    private var withheld: [String: SessionConversation] = [:]
    private var retries: [String: Int] = [:]

    init(_ mode: FixtureHistory?) { self.mode = mode }

    /// What a session's conversation starts as.
    func opened(_ conversation: SessionConversation) -> SessionConversation {
        var shown = conversation
        switch mode {
        case nil, .unsteady: return conversation
        case .empty: shown.entries = []
        case .unreadable:
            withhold(conversation)
            shown.entries = []
            shown.history = .loading
        case .paged:
            withhold(conversation)
            shown.entries = conversation.entries.filter { $0.runID == conversation.entries.last?.runID }
            shown.hasEarlierHistory = true
        }
        return shown
    }

    private func withhold(_ conversation: SessionConversation) {
        lock.withLock { withheld[conversation.sessionID] = conversation }
    }

    /// The withheld history; nil when there is none or it cannot be loaded yet.
    func load(_ sessionID: String) -> SessionConversation? {
        lock.withLock {
            retries[sessionID, default: 0] += 1
            if mode == .unreadable, retries[sessionID] == 1 { return nil }
            return withheld.removeValue(forKey: sessionID)
        }
    }

    func isWithheld(_ sessionID: String) -> Bool { lock.withLock { withheld[sessionID] != nil } }
}

extension FixtureWorkspace {
    /// How long the fixture's history takes to load or to fail.
    private static let historyLatency: Duration = .milliseconds(900)

    /// The conversation as its history loads.
    func historyStream(_ sessionID: String) -> AsyncStream<SessionConversation> {
        let broadcast = conversationBroadcast(sessionID)
        switch conversationHistory.mode {
        case .unsteady: return Self.unsteady(broadcast)
        case .unreadable where conversationHistory.isWithheld(sessionID):
            Task {
                try? await Task.sleep(for: Self.historyLatency)
                guard conversationHistory.isWithheld(sessionID) else { return }
                broadcast.update {
                    $0.history = .failed(LiveConversationFeed.loadFailed)
                    $0.hasEarlierHistory = true
                }
            }
        default: break
        }
        return broadcast.stream()
    }

    func loadWithheldHistory(_ sessionID: String) async {
        guard conversationHistory.isWithheld(sessionID) else { return }
        try? await Task.sleep(for: Self.historyLatency)
        guard let loaded = conversationHistory.load(sessionID) else { return }
        let known = Set(loaded.entries.map(\.id))
        conversationBroadcast(sessionID).update { conversation in
            conversation.entries = loaded.entries + conversation.entries.filter { !known.contains($0.id) }
            conversation.history = .loaded
            conversation.hasEarlierHistory = false
        }
    }

    /// A feed that is built anew: nothing, then the conversation, and once more when the link drops.
    private static func unsteady(_ broadcast: ServiceBroadcast<SessionConversation>) -> AsyncStream<SessionConversation> {
        AsyncStream(bufferingPolicy: .bufferingNewest(1)) { continuation in
            let link = Link()
            @Sendable func show(_ value: SessionConversation) {
                var shown = value
                if !link.isUp {
                    shown.entries = []
                    shown.isLoaded = false
                    shown.history = .loading
                }
                continuation.yield(shown)
            }
            let relay = Task { for await value in broadcast.stream() { show(value) } }
            let phases = Task {
                for (isUp, duration) in [(false, 700), (true, 4000), (false, 1000)] {
                    link.set(isUp)
                    show(broadcast.value)
                    guard (try? await Task.sleep(for: .milliseconds(duration))) != nil else { return }
                }
                link.set(true)
                show(broadcast.value)
            }
            continuation.onTermination = { _ in
                relay.cancel()
                phases.cancel()
            }
        }
    }

    private final class Link: @unchecked Sendable {
        private let lock = NSLock()
        private var up = false
        var isUp: Bool { lock.withLock { up } }
        func set(_ value: Bool) { lock.withLock { up = value } }
    }
}
