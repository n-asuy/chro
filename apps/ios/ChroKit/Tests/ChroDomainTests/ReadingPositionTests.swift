import ChroDomain
import Testing

/// Where a reader left a conversation (task-conversation.tsx
/// `conversationScrollPositionCache`): the end reopens at the end, any other
/// place is found again by the rows that were in view.
struct ReadingPositionTests {
    private typealias Row = ReadingPosition.Row

    /// Three rows of 100, 400 and 300pt in a 200pt viewport: the end shows at 600.
    private let rows = [Row(id: "a", top: 0, bottom: 100), Row(id: "b", top: 100, bottom: 500), Row(id: "c", top: 500, bottom: 800)]

    private func left(at offset: Double, following: Bool = false, rows: [ReadingPosition.Row]? = nil) -> ReadingPosition {
        ReadingPosition(geometry: ConversationFollow.Geometry(offset: offset, bottomOffset: 600), isFollowing: following, rows: rows ?? self.rows)
    }

    @Test func aReaderWhoFollowsTheEndReturnsToTheEnd() {
        #expect(left(at: 600, following: true) == .end)
        #expect(left(at: 560) == .end, "wasAtBottom: within 50pt of the end")
        #expect(left(at: 540) != .end)
    }

    @Test func theSameRowsPutTheReaderAtTheSameOffset() {
        #expect(left(at: 250).offset(in: rows) == 250)
        #expect(left(at: 0).offset(in: rows) == 0)
    }

    @Test func newOutputBelowDoesNotMoveTheReader() {
        let more = rows + [Row(id: "d", top: 800, bottom: 2000)]
        #expect(left(at: 250).offset(in: more) == 250)
    }

    @Test func contentAboveThatChangedHeightMovesWithTheReader() {
        let earlier = [Row(id: "z", top: 0, bottom: 1000)] + rows.map { Row(id: $0.id, top: $0.top + 1000, bottom: $0.bottom + 1000) }
        #expect(left(at: 250).offset(in: earlier) == 1250)
        let shorter = [Row(id: "b", top: 0, bottom: 400), Row(id: "c", top: 400, bottom: 700)]
        #expect(left(at: 250).offset(in: shorter) == 150)
    }

    @Test func aRowThatIsGoneYieldsToTheNextOneThatIsThere() {
        // "b" was at the top; the top of "c" was 250 below it.
        #expect(left(at: 250).offset(in: [Row(id: "c", top: 400, bottom: 700)]) == 150)
    }

    @Test func noRowOfThePlaceIsThere() {
        #expect(left(at: 250).offset(in: [Row(id: "x", top: 0, bottom: 10)]) == nil)
        #expect(left(at: 250).offset(in: []) == nil)
    }

    @Test func theLoaderAboveTheFirstRowKeepsItsDistance() {
        let below = rows.map { Row(id: $0.id, top: $0.top + 64, bottom: $0.bottom + 64) }
        let position = left(at: 0, rows: below)
        #expect(position.offset(in: below) == 0)
    }

    @Test func aPlaceKeptAtTheEndIsStillItsRows() {
        let place = ReadingPosition.place(at: ConversationFollow.Geometry(offset: 600, bottomOffset: 600), rows: rows)
        #expect(place.offset(in: rows.map { Row(id: $0.id, top: $0.top + 50, bottom: $0.bottom + 50) }) == 650)
    }

    @Test func aPlaceOfAnEmptyConversationIsItsEnd() {
        #expect(left(at: 0, rows: []) == .end)
    }
}
