import ChroDomain
import XCTest

final class MarkdownTableColumnsTests: XCTestCase {
    private func widths(_ columns: [(minimum: Double, ideal: Double)], available: Double?) -> [Double] {
        MarkdownTableColumns.widths(columns.map { .init(minimum: $0.minimum, ideal: $0.ideal) }, available: available)
    }

    func testAShortColumnKeepsItsContentWidthAndTheLongOneWrapsIntoTheRest() {
        XCTAssertEqual(widths([(90, 140), (90, 600)], available: 320), [140, 180])
    }

    func testLongColumnsShareTheRoomEqually() {
        XCTAssertEqual(widths([(60, 60), (90, 600), (90, 300)], available: 320), [60, 130, 130])
    }

    func testAColumnNeverShrinksBelowItsMinimum() {
        XCTAssertEqual(widths([(200, 400), (80, 400)], available: 320), [200, 120])
    }

    func testRoomTheShortColumnsLeaveGoesToAColumnAboveItsMinimum() {
        XCTAssertEqual(widths([(100, 400), (10, 10), (10, 10)], available: 200), [180, 10, 10])
        XCTAssertEqual(widths([(100, 400), (10, 300), (10, 10)], available: 300), [145, 145, 10])
    }

    func testMinimumsWiderThanTheScreenKeepTheirWidthSoTheTableScrolls() {
        XCTAssertEqual(widths([(200, 400), (200, 400)], available: 320), [200, 200])
    }

    func testANarrowTableStretchesToTheAvailableWidth() {
        XCTAssertEqual(widths([(50, 50), (50, 150)], available: 300), [75, 225])
    }

    func testWithoutAnAvailableWidthTheColumnsTakeTheirMinimum() {
        XCTAssertEqual(widths([(50, 80), (120, 600)], available: nil), [50, 120])
    }

    func testWidthsAreWholePointsThatFillTheAvailableWidth() {
        let result = widths([(40, 500), (40, 500), (40, 500)], available: 320.5)
        XCTAssertEqual(result.map { $0.rounded() }, result)
        XCTAssertEqual(result.reduce(0, +), 320)
    }

    func testRoundingNeverCutsIntoAMinimum() {
        XCTAssertEqual(widths([(60.2, 60.2), (80, 400)], available: 320), [61, 259])
    }

    func testAnEmptyTableHasNoColumns() {
        XCTAssertEqual(widths([], available: 320), [])
    }

    func testALongWordDoesNotBreakAndCJKTextBreaksAnywhere() {
        XCTAssertEqual(MarkdownTableColumns.unbreakableRuns(of: "Session list の移行"), ["Session", "list", "の", "移", "行"])
        XCTAssertEqual(MarkdownTableColumns.unbreakableRuns(of: firstText("**Auth**entication ok")), ["Authentication", "ok"])
        XCTAssertEqual(MarkdownTableColumns.unbreakableRuns(of: firstText("a\n`b.ts`")), ["a", "b.ts"])
    }

    private func firstText(_ source: String) -> String { MarkdownDocument.parse(source).texts[0].plain }
}
