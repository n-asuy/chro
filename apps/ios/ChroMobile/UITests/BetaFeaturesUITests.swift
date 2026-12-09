import XCTest

/// Settings > General > Beta features on the fixture services. The cloud is
/// never contacted: the fixture desktop answers the sign-in.
@MainActor
final class BetaFeaturesUITests: XCTestCase {
    private var app: XCUIApplication!

    override func setUp() async throws { continueAfterFailure = false }

    private func launch(cloud: String = "signed-out", dark: Bool = false, screen: [String] = ["settings", "-ChroSettingsPane", "general"]) {
        app = XCUIApplication()
        app.launchArguments = ["-ChroFixture", "standard", "-ChroCloud", cloud, "-chro.appearance.theme", dark ? "dark" : "light", "-ChroScreen"] + screen
        app.launch()
    }

    private func button(_ label: String) -> XCUIElement { SettledElement.wait(app.buttons[label].firstMatch) }
    private func toggle(_ label: String) -> XCUIElement { app.switches[label].firstMatch }

    private func text(_ part: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", part)).firstMatch
    }

    private func shoot(_ name: String) {
        Thread.sleep(forTimeInterval: 0.6)
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    private func waitForValue(_ element: XCUIElement, _ value: String) {
        let matches = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", value), object: element)
        XCTAssertEqual(XCTWaiter.wait(for: [matches], timeout: 5), .completed)
    }

    func testSigningInFromTheSwitchFollowsTheDesktopsBrowser() {
        launch()
        XCTAssertTrue(text("Beta features").waitForExistence(timeout: 5))
        XCTAssertTrue(text("Run agents in the cloud").exists)
        XCTAssertTrue(button("Sign in with browser").exists)
        waitForValue(toggle("Cloud sessions"), "0")
        toggle("Cloud sessions").tap()
        XCTAssertTrue(text("Continue signing in in your browser.").waitForExistence(timeout: 3))
        XCTAssertFalse(toggle("Cloud sessions").isEnabled)
        XCTAssertFalse(text("sign-in link").exists, "the link stays on the desktop")
        XCTAssertTrue(text("developer@example.test").waitForExistence(timeout: 8))
        waitForValue(toggle("Cloud sessions"), "1")
        button("Sign out").tap()
        XCTAssertTrue(button("Sign in with browser").waitForExistence(timeout: 3))
        waitForValue(toggle("Cloud sessions"), "0")
    }

    func testCancellingASignIn() {
        launch()
        button("Sign in with browser").tap()
        button("Cancel").tap()
        XCTAssertTrue(text("Sign-in cancelled. Sign in again when you’re ready.").waitForExistence(timeout: 3))
        XCTAssertTrue(button("Sign in with browser").exists)
    }

    func testSigningInOffersCloudInTheComposer() {
        launch()
        button("Sign in with browser").tap()
        XCTAssertTrue(text("developer@example.test").waitForExistence(timeout: 8))
        button("Done").tap()
        app.descendants(matching: .any).matching(NSPredicate(format: "label == %@", "inventory-service")).firstMatch.tap()
        XCTAssertTrue(button("This computer").waitForExistence(timeout: 3))
    }

    func testABuildWithoutCloudOffersNoSignIn() {
        launch(cloud: "unavailable")
        XCTAssertTrue(text("Cloud sessions are not available in this build.").waitForExistence(timeout: 5))
        XCTAssertFalse(toggle("Cloud sessions").exists)
        XCTAssertFalse(button("Sign in with browser").exists)
    }

    func testAnUnansweredDesktopOffersARetry() {
        launch(cloud: "unanswered")
        XCTAssertTrue(text("Cannot reach the cloud service. Check your connection and try again.").waitForExistence(timeout: 5))
        XCTAssertTrue(button("Retry connection").exists)
        XCTAssertFalse(toggle("Cloud sessions").exists)
    }

    /// The switch stays on this phone and hides the conversation's Refs button.
    func testTaskReferencesSwitchTheRefsButton() {
        let session = ["session", "-ChroFocus", "7a3f5d10-add"]
        launch(screen: session)
        XCTAssertTrue(button("Open references").waitForExistence(timeout: 5))
        app.terminate()

        launch()
        XCTAssertFalse(text("Edge toolbar").exists)
        waitForValue(toggle("Task references"), "1")
        toggle("Task references").tap()
        waitForValue(toggle("Task references"), "0")
        app.terminate()

        launch(screen: session)
        XCTAssertTrue(app.textFields["Message"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Open references"].waitForExistence(timeout: 2))
        app.terminate()

        launch()
        waitForValue(toggle("Task references"), "0")
        toggle("Task references").tap()
        waitForValue(toggle("Task references"), "1")
    }

    func testNestDelegatedSessionsNamesTheCurrentCommand() {
        launch(screen: ["settings", "-ChroSettingsPane", "workspace"])
        XCTAssertTrue(text("List sessions started with chro session delegate under").waitForExistence(timeout: 5))
    }

    /// Every state of the Cloud sessions row, light and dark.
    func testScreenshots() {
        for dark in [false, true] {
            for state in ["signed-out", "busy", "signed-in", "unavailable", "unanswered", "unreachable", "cancelled", "timed-out", "not-allowed", "failed"] {
                launch(cloud: state, dark: dark)
                XCTAssertTrue(text("Cloud sessions").waitForExistence(timeout: 5))
                shoot("cloud-row-\(state)-\(dark ? "dark" : "light")")
                app.terminate()
            }
        }
    }
}
