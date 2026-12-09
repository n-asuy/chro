import XCTest

/// The waiting cloud result of a session (cloud-result-notice.tsx) on the fixture
/// desktop: signed in to Cloud, the feature on, every session with a result waiting.
@MainActor
final class CloudResultUITests: XCTestCase {
    private var app: XCUIApplication!

    override func setUp() async throws {
        continueAfterFailure = false
    }

    private func open(_ results: String = "waiting") {
        app = XCUIApplication()
        app.launchArguments = ["-ChroFixture", "replies", "-ChroScreen", "session", "-ChroFocus", "bd50a1e2-img",
                               "-ChroCloud", "signed-in", "-ChroCloudResult", results, "-chro:beta-features-on", "(cloud_sessions)"]
        app.launch()
    }

    private func shot(_ name: String) {
        guard let dir = ProcessInfo.processInfo.environment["CHRO_SHOTS"] else { return }
        Thread.sleep(forTimeInterval: 0.6)
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
    }

    private var card: XCUIElement { app.descendants(matching: .any).matching(identifier: "cloud-result").firstMatch }
    private var conflicts: XCUIElement { app.descendants(matching: .any).matching(identifier: "cloud-result-conflicts").firstMatch }
    private func choice(_ label: String) -> XCUIElement { app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", label)).firstMatch }

    func testKeepingTheChangesHereEndsTheWait() {
        open()
        XCTAssertTrue(card.waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["Cloud result on hold"].exists)
        for label in ["Merge", "Use the result", "Keep the changes made here"] { XCTAssertTrue(choice(label).exists, label) }
        shot("cloud-result-waiting")
        choice("Keep the changes made here").tap()
        XCTAssertTrue(waitForNonExistence(card, timeout: 3))
        XCTAssertFalse(conflicts.exists)
    }

    func testAMergeListsItsConflictsUntilDismissed() {
        open()
        XCTAssertTrue(card.waitForExistence(timeout: 5))
        choice("Merge").tap()
        XCTAssertTrue(conflicts.waitForExistence(timeout: 3))
        XCTAssertTrue(app.staticTexts["Merged. 2 files have conflicts to resolve:"].exists)
        XCTAssertTrue(app.staticTexts["• src/stock.ts"].exists)
        shot("cloud-result-conflicts")
        app.buttons["Dismiss"].tap()
        XCTAssertTrue(waitForNonExistence(conflicts, timeout: 3))
    }

    func testARefusedChoiceKeepsTheCardWithItsReason() {
        open("refusing")
        XCTAssertTrue(card.waitForExistence(timeout: 5))
        choice("Use the result").tap()
        XCTAssertTrue(app.staticTexts["Could not exchange this session’s files with Cloud. Retry the turn."].waitForExistence(timeout: 3))
        XCTAssertTrue(card.exists)
        shot("cloud-result-refused")
    }

    private func waitForNonExistence(_ element: XCUIElement, timeout: TimeInterval) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while element.exists, Date() < deadline { Thread.sleep(forTimeInterval: 0.1) }
        return !element.exists
    }
}
