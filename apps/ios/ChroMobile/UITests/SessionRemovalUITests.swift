import XCTest

/// Archive and delete on the fixture services: the confirmations, the row that
/// leaves at once, and what the toasts report.
///
/// `TEST_RUNNER_CHRO_REMOVAL_SHOTS=/path/to/dir` saves a screenshot per state,
/// in the simulator's appearance.
@MainActor
final class SessionRemovalUITests: XCTestCase {
    private var app: XCUIApplication!
    private let reworded = "Reword README summary"

    override func setUp() async throws {
        continueAfterFailure = false
    }

    private func launch(screen: String = "list", focus: String? = nil, _ arguments: [String] = []) {
        app = XCUIApplication()
        app.launchArguments = ["-ChroFixture", "standard", "-ChroScreen", screen, "-chro.appearance.theme", "system"]
            + (focus.map { ["-ChroFocus", $0] } ?? []) + arguments
        app.launch()
    }

    private func text(_ label: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label == %@", label)).firstMatch
    }

    private func containing(_ fragment: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", fragment)).firstMatch
    }

    private func button(_ label: String) -> XCUIElement { SettledElement.wait(app.buttons[label].firstMatch) }

    private var alert: XCUIElement { app.alerts.firstMatch }

    private func shot(_ name: String) {
        guard let dir = ProcessInfo.processInfo.environment["CHRO_REMOVAL_SHOTS"] else { return }
        Thread.sleep(forTimeInterval: 0.6)
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
    }

    /// Long-presses a row and chooses an item of its menu.
    private func choose(_ item: String, on title: String) {
        let row = text(title)
        XCTAssertTrue(row.waitForExistence(timeout: 5), title)
        row.press(forDuration: 0.8)
        XCTAssertTrue(button(item).waitForExistence(timeout: 2), item)
        if item == "Delete" { shot("row-menu") }
        button(item).tap()
    }

    private func expectDeleteDialog(_ title: String, _ description: String) {
        XCTAssertTrue(alert.waitForExistence(timeout: 3), "delete always confirms")
        XCTAssertTrue(alert.staticTexts["Delete \u{201C}\(title)\u{201D}?"].exists)
        XCTAssertTrue(alert.staticTexts[description].waitForExistence(timeout: 3), alert.debugDescription)
        XCTAssertTrue(alert.buttons["Cancel"].exists)
        XCTAssertTrue(alert.buttons["Delete"].isEnabled)
        XCTAssertEqual(alert.buttons.count, 2)
    }

    private let rewordedPlan = "This deletes the conversation and worktree. Uncommitted changes (1 files) are lost too. The branch stays. This cannot be undone."

    // MARK: Delete

    func testDeleteConfirmsThenTheRowLeavesAtOnceAndAToastReports() {
        launch()
        choose("Delete", on: reworded)
        expectDeleteDialog(reworded, rewordedPlan)
        shot("delete-confirm")
        alert.buttons["Delete"].tap()
        XCTAssertTrue(text(reworded).waitForNonExistence(timeout: 1.2), "the row leaves before the desktop answers (1.5 s)")
        XCTAssertTrue(text("Deleted \u{201C}\(reworded)\u{201D}").waitForExistence(timeout: 4))
        shot("delete-done")
        XCTAssertFalse(text(reworded).exists)
    }

    func testCancelKeepsTheSession() {
        launch()
        choose("Delete", on: reworded)
        expectDeleteDialog(reworded, rewordedPlan)
        alert.buttons["Cancel"].tap()
        XCTAssertTrue(alert.waitForNonExistence(timeout: 2))
        XCTAssertTrue(text(reworded).exists)
        XCTAssertFalse(containing("Deleted").waitForExistence(timeout: 2.5))
        XCTAssertTrue(text(reworded).exists)
    }

    func testAFailedDeleteReturnsTheRowAndSaysWhy() {
        launch(["-ChroRefuseDeletes", "run did not stop"])
        choose("Delete", on: reworded)
        expectDeleteDialog(reworded, rewordedPlan)
        alert.buttons["Delete"].tap()
        XCTAssertTrue(text(reworded).waitForNonExistence(timeout: 1.2))
        XCTAssertTrue(text("Could not delete \u{201C}\(reworded)\u{201D}").waitForExistence(timeout: 4))
        XCTAssertTrue(text("run did not stop").exists)
        XCTAssertTrue(text(reworded).waitForExistence(timeout: 2), "the row returns")
        shot("delete-failed")
    }

    func testADeleteWhoseAnswerWasLostIsReportedAsWhatHappened() {
        launch(["-ChroLoseAnswers"])
        choose("Delete", on: reworded)
        expectDeleteDialog(reworded, rewordedPlan)
        alert.buttons["Delete"].tap()
        XCTAssertTrue(text("Deleted \u{201C}\(reworded)\u{201D}").waitForExistence(timeout: 5))
        XCTAssertFalse(text(reworded).exists)
    }

    func testASharedWorktreeIsNotNamed() {
        launch()
        XCTAssertTrue(button("Show 2 more").waitForExistence(timeout: 5))
        button("Show 2 more").tap()
        choose("Delete", on: "Add removeStock to stock module")
        expectDeleteDialog("Add removeStock to stock module", "This deletes the conversation. The branch stays. This cannot be undone.")
        alert.buttons["Cancel"].tap()
    }

    /// A plan that cannot be read shows why, and Delete is not offered.
    func testAnUnreadablePlanCannotBeConfirmed() {
        launch(["-ChroUnreadablePlans", "this endpoint is not available to paired devices"])
        choose("Delete", on: reworded)
        XCTAssertTrue(alert.waitForExistence(timeout: 3))
        XCTAssertTrue(alert.staticTexts["this endpoint is not available to paired devices"].waitForExistence(timeout: 3))
        XCTAssertFalse(alert.buttons["Delete"].isEnabled)
        shot("delete-plan-unreadable")
        alert.buttons["Cancel"].tap()
        XCTAssertTrue(text(reworded).exists)
    }

    func testAnOpenScreenOfTheSessionCloses() {
        launch(screen: "delete-session", focus: "c4534455-rw")
        expectDeleteDialog(reworded, rewordedPlan)
        shot("delete-open-session")
        alert.buttons["Delete"].tap()
        XCTAssertTrue(text("Projects").waitForExistence(timeout: 3), "the list is back")
        XCTAssertTrue(button("Back").waitForNonExistence(timeout: 2))
        XCTAssertFalse(text(reworded).exists)
        XCTAssertTrue(text("Deleted \u{201C}\(reworded)\u{201D}").waitForExistence(timeout: 4))
    }

    func testADeletedSessionLeavesSearchAtOnce() {
        launch()
        choose("Delete", on: reworded)
        expectDeleteDialog(reworded, rewordedPlan)
        alert.buttons["Delete"].tap()
        button("Search").tap()
        let field = app.textFields.firstMatch
        XCTAssertTrue(field.waitForExistence(timeout: 2))
        field.tap()
        field.typeText("reword")
        XCTAssertTrue(text("No matching destinations").waitForExistence(timeout: 3))
    }

    // MARK: Archive

    private func openArchive() {
        let archive = app.buttons.matching(identifier: "Archive").firstMatch
        XCTAssertTrue(archive.waitForExistence(timeout: 3), "the project offers its archive")
        SettledElement.wait(archive).tap()
    }

    func testAnIdleSessionArchivesAtOnceAndUndoRestoresIt() {
        launch()
        choose("Archive", on: reworded)
        XCTAssertFalse(alert.waitForExistence(timeout: 0.5), "an idle session does not ask")
        XCTAssertTrue(text("Archived").waitForExistence(timeout: 2))
        XCTAssertTrue(text(reworded).waitForNonExistence(timeout: 2))
        shot("archive-undo")
        button("Undo").tap()
        XCTAssertTrue(text(reworded).waitForExistence(timeout: 3))
        XCTAssertFalse(text("Archived").exists, "using the action closes the toast")
        XCTAssertTrue((text(reworded).value as? String)?.contains("Completed (unread)") == true, "restored with the status it had")
    }

    func testARunningSessionAsksBeforeArchivingStopsIt() {
        launch()
        let running = "Long stock reconciliation run"
        choose("Archive", on: running)
        XCTAssertTrue(alert.waitForExistence(timeout: 3))
        XCTAssertTrue(alert.staticTexts["Archive a running session?"].exists)
        XCTAssertTrue(alert.staticTexts["\u{201C}\(running)\u{201D} will be stopped, then archived."].exists)
        shot("archive-running")
        alert.buttons["Cancel"].tap()
        XCTAssertTrue(alert.waitForNonExistence(timeout: 2))
        XCTAssertTrue(text(running).exists)

        choose("Archive", on: running)
        XCTAssertTrue(alert.waitForExistence(timeout: 3))
        alert.buttons["Stop and archive"].tap()
        XCTAssertTrue(text("Archived").waitForExistence(timeout: 2))
        XCTAssertTrue(text(running).waitForNonExistence(timeout: 2))
    }

    func testAnArchiveWhoseAnswerWasLostStillOffersUndo() {
        launch(["-ChroLoseAnswers"])
        choose("Archive", on: reworded)
        XCTAssertTrue(text("Archived").waitForExistence(timeout: 3))
        button("Undo").tap()
        XCTAssertTrue(text(reworded).waitForExistence(timeout: 3))
        XCTAssertFalse(text("Failed to restore session").exists)
    }

    func testTheArchiveSheetDeletesAndItsButtonGoesWithTheLastRow() {
        launch()
        choose("Archive", on: reworded)
        openArchive()
        let delete = button("Delete")
        XCTAssertTrue(delete.waitForExistence(timeout: 3))
        for name in ["Restore", "Delete"] {
            XCTAssertGreaterThanOrEqual(button(name).frame.width, 44, name)
            XCTAssertGreaterThanOrEqual(button(name).frame.height, 44, name)
        }
        shot("archive-sheet")
        delete.tap()
        expectDeleteDialog(reworded, rewordedPlan)
        XCTAssertTrue(button("Restore").waitForNonExistence(timeout: 2), "the sheet closes before the confirmation")
        shot("archive-sheet-delete-confirm")
        alert.buttons["Delete"].tap()
        XCTAssertTrue(app.buttons.matching(identifier: "Archive").firstMatch.waitForNonExistence(timeout: 1.2), "the only archived session is leaving")
        XCTAssertTrue(text("Deleted \u{201C}\(reworded)\u{201D}").waitForExistence(timeout: 4))
        XCTAssertFalse(app.buttons.matching(identifier: "Archive").firstMatch.exists)
    }

    func testAFailedDeleteFromTheArchiveReturnsTheRowThere() {
        launch(["-ChroRefuseDeletes", "run did not stop"])
        choose("Archive", on: reworded)
        openArchive()
        button("Delete").tap()
        expectDeleteDialog(reworded, rewordedPlan)
        alert.buttons["Delete"].tap()
        XCTAssertTrue(text("Could not delete \u{201C}\(reworded)\u{201D}").waitForExistence(timeout: 4))
        openArchive()
        XCTAssertTrue(text(reworded).waitForExistence(timeout: 3))
    }
}
