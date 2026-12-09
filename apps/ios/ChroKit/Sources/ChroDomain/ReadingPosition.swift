/// Where a reader left a conversation, to return them there (task-conversation.tsx
/// `conversationScrollPositionCache`). The desktop measures the place from the end;
/// here it is measured from the rows in view, so output that arrived while the
/// reader was away does not move it.
public enum ReadingPosition: Equatable, Sendable {
    /// The reader was at the end: reopening shows the end, whatever arrived.
    case end
    /// The rows from the topmost in view down, each with how far its top is above the viewport's.
    case rows([Anchor])

    public struct Anchor: Equatable, Sendable {
        public var id: String
        public var scrolledPast: Double
    }

    /// A row of the conversation, in the coordinates of its content.
    public struct Row: Equatable, Sendable {
        public var id: String
        public var top: Double
        public var bottom: Double

        public init(id: String, top: Double, bottom: Double) {
            self.id = id
            self.top = top
            self.bottom = bottom
        }
    }

    public init(geometry: ConversationFollow.Geometry, isFollowing: Bool, rows: [Row]) {
        let place = Self.place(at: geometry, rows: rows)
        self = isFollowing || geometry.isAtBottom || place == .rows([]) ? .end : place
    }

    /// The rows in view, even at the end: what must not move while content arrives above them.
    public static func place(at geometry: ConversationFollow.Geometry, rows: [Row]) -> ReadingPosition {
        let offset = geometry.clampedOffset
        return .rows(rows.filter { $0.bottom > offset }.map { Anchor(id: $0.id, scrolledPast: offset - $0.top) })
    }

    /// The offset that shows this place among `rows`: by the first of its rows that is
    /// still there. Nil at the end, and when none of them is there.
    public func offset(in rows: [Row]) -> Double? {
        guard case .rows(let anchors) = self else { return nil }
        let tops = Dictionary(rows.map { ($0.id, $0.top) }, uniquingKeysWith: { first, _ in first })
        for anchor in anchors {
            if let top = tops[anchor.id] { return top + anchor.scrolledPast }
        }
        return nil
    }
}
