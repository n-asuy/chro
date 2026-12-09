import XCTest

/// The new-session tray's chips and pickers (execution-options-controls.tsx)
/// on the fixture services. Screenshots stay in the result bundle.
@MainActor
final class ComposerTrayUITests: XCTestCase {
    private var app: XCUIApplication!

    override func setUp() async throws { continueAfterFailure = false }

    private func launch(cloud: String = "signed-out", dark: Bool = false) {
        app = XCUIApplication()
        app.launchArguments = ["-ChroFixture", "standard", "-ChroScreen", "home", "-ChroCloud", cloud, "-chro.appearance.theme", dark ? "dark" : "light"]
        app.launch()
    }

    private func button(_ label: String) -> XCUIElement { SettledElement.wait(app.buttons[label].firstMatch) }

    private func text(_ label: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label == %@", label)).firstMatch
    }

    /// A picker row: under the sheet's search field, unlike a chip with the same label on the tray behind it.
    private func row(_ prefix: String) -> XCUIElement {
        let field = SettledElement.wait(app.textFields.matching(NSPredicate(format: "label != 'Message'")).firstMatch)
        let rows = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", prefix)).allElementsBoundByIndex
        return rows.first { $0.frame.minY >= field.frame.maxY } ?? app.buttons["No row \(prefix)"]
    }

    private func search(_ placeholder: String) -> XCUIElement { SettledElement.wait(app.textFields[placeholder].firstMatch) }

    private func shoot(_ name: String) {
        Thread.sleep(forTimeInterval: 0.6)
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    private func typeNoMatch(_ placeholder: String) {
        search(placeholder).tap()
        search(placeholder).typeText("no-match-123")
    }

    func testTheTrayOffersBranchThenWorktreeWithoutCloud() {
        launch()
        XCTAssertTrue(button("From: main").waitForExistence(timeout: 5))
        XCTAssertTrue(button("Worktree").exists)
        XCTAssertLessThan(button("From: main").frame.maxX, button("Worktree").frame.minX)
        XCTAssertLessThan(button("From: main").frame.maxY, app.textFields["Message"].frame.minY, "the tray is above the card")
        XCTAssertFalse(app.buttons["This computer"].exists)
        XCTAssertFalse(app.buttons["More options"].exists)
        XCTAssertLessThan(button("Worktree").frame.minX - button("From: main").frame.maxX, 20, "chips hug their labels, side by side")
        for chip in ["From: main", "Worktree"] { XCTAssertGreaterThanOrEqual(button(chip).frame.height, 44, chip) }
    }

    func testTheCheckoutPickerSearchesAndSwitches() {
        launch()
        button("Worktree").tap()
        XCTAssertTrue(search("Environment").waitForExistence(timeout: 3))
        XCTAssertTrue(row("Worktree").isSelected)
        XCTAssertFalse(row("Current checkout").isSelected)
        typeNoMatch("Environment")
        XCTAssertTrue(text("No results found").waitForExistence(timeout: 2))
        app.buttons["Close"].firstMatch.tap()
        XCTAssertTrue(search("Environment").waitForNonExistence(timeout: 3))

        button("Worktree").tap()
        search("Environment").tap()
        search("Environment").typeText("current")
        row("Current checkout").tap()
        XCTAssertTrue(button("Current checkout").waitForExistence(timeout: 3))
        XCTAssertFalse(app.buttons["Worktree"].exists)
    }

    func testTheBranchPickerSearchesAndSwitches() {
        launch()
        button("From: main").tap()
        XCTAssertTrue(search("Search branches...").waitForExistence(timeout: 3))
        XCTAssertTrue(row("main").isSelected)
        typeNoMatch("Search branches...")
        XCTAssertTrue(text("No branches found").waitForExistence(timeout: 2))
        app.buttons["Close"].firstMatch.tap()
        XCTAssertTrue(search("Search branches...").waitForNonExistence(timeout: 3))
        button("From: main").tap()
        row("ch/e7a6-add-removestock-to-stock").tap()
        XCTAssertTrue(button("From: ch/e7a6-add-removestock-to-stock").waitForExistence(timeout: 3))
    }

    func testSignedInTheTrayOffersTheLocationAndMoreOptions() {
        launch(cloud: "signed-in")
        XCTAssertTrue(button("This computer").waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["From: main"].exists, "the branch moves under More options")
        button("This computer").tap()
        XCTAssertTrue(search("Work in").waitForExistence(timeout: 3))
        XCTAssertTrue(row("This computer").isSelected)
        search("Work in").tap()
        search("Work in").typeText("default")
        XCTAssertTrue(row("Cloud").waitForExistence(timeout: 2), "the secondary text matches too")
        XCTAssertFalse(row("This computer").exists)
        row("Cloud").tap()
        XCTAssertTrue(button("Cloud").waitForExistence(timeout: 3))

        button("More options").tap()
        XCTAssertTrue(button("From: main").waitForExistence(timeout: 3))
        button("Worktree").tap()
        XCTAssertTrue(search("Environment").waitForExistence(timeout: 3))
        row("Current checkout").tap()
        XCTAssertTrue(button("Current checkout").waitForExistence(timeout: 3), "picking returns to More options")
        button("From: main").tap()
        row("ch/e7a6-add-removestock-to-stock").tap()
        XCTAssertTrue(button("From: ch/e7a6-add-removestock-to-stock").waitForExistence(timeout: 3))
        button("Done").tap()
        XCTAssertTrue(button("Cloud").waitForExistence(timeout: 3))
    }

    func testCloudIsRefusedWhenTheSignInIsGone() {
        launch(cloud: "expiring")
        button("This computer").tap()
        row("Cloud").tap()
        XCTAssertTrue(text("Sign in to Cloud first.").waitForExistence(timeout: 3))
        XCTAssertTrue(button("From: main").waitForExistence(timeout: 3), "Cloud is no longer offered")
        XCTAssertFalse(app.buttons["Cloud"].exists)
    }

    func testEveryNewSessionStartsOnThisComputer() {
        launch(cloud: "signed-in")
        button("This computer").tap()
        row("Cloud").tap()
        XCTAssertTrue(button("Cloud").waitForExistence(timeout: 3))
        button("Back").tap()
        text("inventory-service").tap()
        XCTAssertTrue(button("This computer").waitForExistence(timeout: 3))
    }

    /// Every picker, light and dark.
    func testScreenshots() {
        for dark in [false, true] {
            let theme = dark ? "dark" : "light"
            launch(dark: dark)
            XCTAssertTrue(button("From: main").waitForExistence(timeout: 5))
            shoot("tray-\(theme)")
            button("From: main").tap()
            shoot("picker-branch-\(theme)")
            typeNoMatch("Search branches...")
            shoot("picker-branch-empty-\(theme)")
            app.terminate()
            launch(dark: dark)
            button("Worktree").tap()
            shoot("picker-environment-\(theme)")
            typeNoMatch("Environment")
            shoot("picker-environment-empty-\(theme)")
            app.terminate()
            launch(dark: dark)
            button("Worktree").tap()
            row("Current checkout").tap()
            shoot("tray-current-checkout-\(theme)")
            button("From: main").tap()
            row("ch/6d40-long-stock-reconciliation-run").tap()
            XCTAssertTrue(button("From: ch/6d40-long-stock-reconciliation-run").waitForExistence(timeout: 3))
            shoot("tray-long-branch-\(theme)")
            app.terminate()

            launch(cloud: "signed-in", dark: dark)
            XCTAssertTrue(button("This computer").waitForExistence(timeout: 5))
            shoot("tray-cloud-available-\(theme)")
            button("This computer").tap()
            shoot("picker-location-\(theme)")
            row("Cloud").tap()
            XCTAssertTrue(button("Cloud").waitForExistence(timeout: 3))
            shoot("tray-cloud-chosen-\(theme)")
            button("Cloud").tap()
            shoot("picker-location-cloud-\(theme)")
            typeNoMatch("Work in")
            shoot("picker-location-empty-\(theme)")
            app.terminate()
            launch(cloud: "signed-in", dark: dark)
            button("More options").tap()
            shoot("more-options-\(theme)")
            button("From: main").tap()
            shoot("more-options-branch-\(theme)")
            button("More options").tap()
            button("Worktree").tap()
            shoot("more-options-environment-\(theme)")
            app.terminate()

            launch(cloud: "expiring", dark: dark)
            button("This computer").tap()
            row("Cloud").tap()
            XCTAssertTrue(text("Sign in to Cloud first.").waitForExistence(timeout: 3))
            shoot("tray-refused-\(theme)")
            app.terminate()
        }
    }
}
