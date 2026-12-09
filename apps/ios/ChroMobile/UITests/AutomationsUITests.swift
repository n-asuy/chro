import XCTest

/// Scheduled automations on the `automations` fixture (architecture doc §31):
/// the session list's markers, the conversation's run dividers and folded
/// runs, and the header chip's Run now and Pause / Resume.
@MainActor
final class AutomationsUITests: XCTestCase {
    private var app: XCUIApplication!
    private let dependency = "d3e9a0b1-dep"
    private let sweep = "f1c27b44-swp"

    override func setUp() async throws {
        continueAfterFailure = false
    }

    private func launch(screen: String, focus: String? = nil, arguments: [String] = []) {
        app = XCUIApplication()
        app.launchArguments = ["-ChroFixture", "automations", "-ChroScreen", screen] + (focus.map { ["-ChroFocus", $0] } ?? []) + arguments
        app.launch()
    }

    /// Saves the screen as `<CHRO_SHOTS>/<name>.png` (`TEST_RUNNER_CHRO_SHOTS`).
    private func shot(_ name: String) {
        guard let dir = ProcessInfo.processInfo.environment["CHRO_SHOTS"] else { return }
        Thread.sleep(forTimeInterval: 0.6)
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
    }

    private func element(_ identifier: String) -> XCUIElement { app.descendants(matching: .any)[identifier].firstMatch }
    private func elements(_ identifier: String) -> XCUIElementQuery { app.descendants(matching: .any).matching(identifier: identifier) }
    private func row(_ title: String) -> XCUIElement { app.buttons.matching(NSPredicate(format: "label == %@", title)).firstMatch }
    private func labelled(_ fragment: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", fragment)).firstMatch
    }

    private func waitUntil(_ seconds: TimeInterval, _ condition: () -> Bool) -> Bool {
        let end = Date().addingTimeInterval(seconds)
        while Date() < end {
            if condition() { return true }
            RunLoop.current.run(until: Date().addingTimeInterval(0.1))
        }
        return condition()
    }

    func testScheduledSessionsLeadWithTheClockAndAQuietOneIsNotUnread() {
        launch(screen: "list")
        let checked = row("Dependency check")
        XCTAssertTrue(checked.waitForExistence(timeout: 5))
        // Its last run had nothing to report: the clock carries no unread badge, though the session was never opened.
        XCTAssertEqual(checked.identifier, "session-row-clock")
        XCTAssertFalse((checked.value as? String ?? "").contains("unread"), checked.value as? String ?? "")
        XCTAssertTrue((checked.value as? String ?? "").hasPrefix("Automation"))
        // The paused automation's report is unread: the badge sits on the clock's corner.
        XCTAssertEqual(row("Nightly test sweep").identifier, "session-row-clock-completed")
        // An ordinary session leads with its icon (the default one before it has its own), badge and all.
        XCTAssertEqual(row("Reword README summary").identifier, "session-row-icon-chat-completed")
        XCTAssertEqual(row("Choose restock policy").identifier, "session-row-icon-chat")
        shot("list-rows")
    }

    func testTheConversationIsDividedByItsRunsAndQuietRunsFold() {
        launch(screen: "session", focus: dependency)
        let conversation = app.scrollViews["conversation"]
        XCTAssertTrue(conversation.waitForExistence(timeout: 5))
        XCTAssertTrue(labelled("ran at 9:42").waitForExistence(timeout: 5), "a late run says when it ran")
        XCTAssertTrue(element("failed-run").exists || waitUntil(1) { self.element("failed-run").exists })
        XCTAssertTrue(labelled("1 with nothing to report").exists, "the last run is folded")
        shot("conversation-end")

        conversation.swipeDown(velocity: .fast)
        conversation.swipeDown(velocity: .fast)
        let folded = labelled("1 skipped by the check")
        XCTAssertTrue(folded.waitForExistence(timeout: 3), "a run with nothing to say and a skipped one share a row")
        XCTAssertEqual(elements("quiet-runs").count, 2)
        XCTAssertFalse(element("skipped-run").exists)
        XCTAssertEqual(folded.value as? String, "Collapsed")
        shot("conversation-folded")

        folded.tap()
        XCTAssertTrue(element("skipped-run").waitForExistence(timeout: 2), "unfolded, the skipped run says why")
        XCTAssertTrue(labelled("no lockfile changed").exists)
        XCTAssertEqual(folded.value as? String, "Expanded")
        shot("conversation-unfolded")
        folded.tap()
        XCTAssertFalse(element("skipped-run").waitForExistence(timeout: 1))
    }

    func testRunNowAndPauseResumeFromTheScheduleChip() {
        launch(screen: "session", focus: dependency)
        let chip = element("schedule-chip")
        XCTAssertTrue(chip.waitForExistence(timeout: 5))
        XCTAssertTrue((chip.value as? String ?? "").hasPrefix("Weekdays 9:00 · Next"), chip.value as? String ?? "")

        chip.tap()
        XCTAssertTrue(app.buttons["Run now"].waitForExistence(timeout: 2))
        XCTAssertTrue(labelled("Its own worktree").exists, "the menu shows the automation's settings")
        shot("chip-menu")
        app.buttons["Pause"].tap()
        XCTAssertTrue(waitUntil(3) { (chip.value as? String ?? "").hasSuffix("· Paused") }, chip.value as? String ?? "")

        chip.tap()
        XCTAssertTrue(app.buttons["Resume"].waitForExistence(timeout: 2))
        app.buttons["Resume"].tap()
        XCTAssertTrue(waitUntil(3) { (chip.value as? String ?? "").contains("· Next") }, chip.value as? String ?? "")

        chip.tap()
        app.buttons["Run now"].tap()
        XCTAssertTrue(labelled("Started a run of “Dependency check”.").waitForExistence(timeout: 3))
        XCTAssertTrue(labelled("manual · Running").waitForExistence(timeout: 5), "the run's divider appears above its turn")
        shot("run-now")
    }

    func testAPausedAutomationOffersResume() {
        launch(screen: "session", focus: sweep)
        let chip = element("schedule-chip")
        XCTAssertTrue(chip.waitForExistence(timeout: 5))
        XCTAssertEqual(chip.value as? String, "Daily 2:00 · Paused")
        chip.tap()
        XCTAssertTrue(app.buttons["Resume"].waitForExistence(timeout: 2))
        XCTAssertFalse(app.buttons["Pause"].exists)
    }

    /// §20.4: the desktop paused it but the answer was lost; the phone reads it again and shows no failure.
    func testAPauseWhoseAnswerWasLostShowsWhatTheDesktopHolds() {
        launch(screen: "session", focus: dependency, arguments: ["-ChroLoseAnswers"])
        let chip = element("schedule-chip")
        XCTAssertTrue(chip.waitForExistence(timeout: 5))
        chip.tap()
        app.buttons["Pause"].tap()
        XCTAssertTrue(waitUntil(3) { (chip.value as? String ?? "").hasSuffix("· Paused") })
        XCTAssertFalse(labelled("Could not update the automation.").waitForExistence(timeout: 2))
    }

    func testAnOrdinarySessionHasNoAutomationUI() {
        launch(screen: "session", focus: "c4534455-rw")
        XCTAssertTrue(app.scrollViews["conversation"].waitForExistence(timeout: 5))
        XCTAssertFalse(element("schedule-chip").exists)
        XCTAssertFalse(element("run-divider").exists)
    }
}
