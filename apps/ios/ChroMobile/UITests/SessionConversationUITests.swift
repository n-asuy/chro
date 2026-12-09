import XCTest

/// Drives the session screen on the fixture services (mock slots 5-7, 11, 20 and the conflict state).
@MainActor
final class SessionConversationUITests: XCTestCase {
    private var app: XCUIApplication!

    override func setUp() async throws {
        continueAfterFailure = false
    }

    private func open(_ sessionID: String, screen: String = "session", fixture: String = "standard", arguments: [String] = []) {
        app = XCUIApplication()
        app.launchArguments = ["-ChroFixture", fixture, "-ChroScreen", screen, "-ChroFocus", sessionID] + arguments
        app.launch()
    }

    /// Saves the screen as `<CHRO_SHOTS>/<name>.png` (`TEST_RUNNER_CHRO_SHOTS`).
    private func shot(_ name: String) {
        guard let dir = ProcessInfo.processInfo.environment["CHRO_SHOTS"] else { return }
        Thread.sleep(forTimeInterval: 0.6)
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
    }

    private func text(_ label: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label == %@", label)).firstMatch
    }

    private func containing(_ fragment: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", fragment)).firstMatch
    }

    private func button(_ label: String) -> XCUIElement { SettledElement.wait(app.buttons[label].firstMatch) }

    private func type(_ prompt: String) {
        let editor = app.textViews["Message"].exists ? app.textViews["Message"] : app.textFields["Message"]
        editor.tap()
        editor.typeText(prompt)
    }

    func testRunningSessionQueuesEditsAndRemovesAMessage() {
        open("9b07c2d1-rec")
        XCTAssertTrue(text("Long stock reconciliation run").waitForExistence(timeout: 5))
        XCTAssertTrue(button("Stop").exists)
        XCTAssertFalse(app.buttons["Add to queue"].exists, "nothing typed yet")
        type("Then summarize the batches")
        button("Add to queue").tap()
        XCTAssertTrue(text("1 in queue").waitForExistence(timeout: 3))
        XCTAssertTrue(text("Then summarize the batches").exists)
        button("Edit").tap()
        let field = app.textFields["Edit"].exists ? app.textFields["Edit"] : app.textViews["Edit"]
        XCTAssertTrue(field.waitForExistence(timeout: 2))
        field.typeText(" twice")
        button("Save").tap()
        XCTAssertTrue(text("Then summarize the batches twice").waitForExistence(timeout: 3))
        button("Remove").tap()
        XCTAssertFalse(text("1 in queue").waitForExistence(timeout: 1))
    }

    func testStopEndsTheTurn() {
        open("9b07c2d1-rec")
        XCTAssertTrue(button("Stop").waitForExistence(timeout: 5))
        button("Stop").tap()
        XCTAssertTrue(button("Cmd or Ctrl + Enter to send").waitForExistence(timeout: 4), "the composer is idle again")
    }

    func testQuestionIsAnsweredStepByStep() {
        open("5c1e0f6a-pol")
        XCTAssertTrue(text("Which restock policy should the reconciliation use?").waitForExistence(timeout: 5))
        XCTAssertTrue(text("Policy • Waiting for response...").exists || containing("Waiting for response...").exists)
        button("Weekly batch Restock every Monday from last week sales").tap()
        XCTAssertTrue(text("Which events should notify the store manager?").waitForExistence(timeout: 2))
        XCTAssertTrue(button("Back").exists)
        XCTAssertFalse(button("Finish").isEnabled)
        button("Stock reaches 0 One message per SKU").tap()
        XCTAssertTrue(button("Finish").isEnabled)
        button("Finish").tap()
        XCTAssertFalse(text("Which events should notify the store manager?").waitForExistence(timeout: 3))
        // The timeline closes once nothing waits on the user; opening it shows the answer card.
        let header = app.buttons["AskUserQuestion"].firstMatch
        let resolved = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == 'Collapsed'"), object: header)
        XCTAssertEqual(XCTWaiter.wait(for: [resolved], timeout: 4), .completed, "the approval resolved")
        header.tap()
        // The opened timeline grows below the fold of the lazily drawn conversation.
        app.scrollViews.firstMatch.swipeUp()
        XCTAssertTrue(text("Answers").waitForExistence(timeout: 3), "the transcript row shows the answers")
    }

    func testMcpApprovalDecision() {
        open("e4a2b9c0-aud")
        XCTAssertTrue(text("Allow the github MCP server to run create_pull_request?").waitForExistence(timeout: 5))
        XCTAssertTrue(text("Outside the sandbox").exists || containing("OUTSIDE").exists || text("Outside the sandbox".uppercased()).exists)
        XCTAssertTrue(text("inventory-service").exists)
        button("Deny").tap()
        XCTAssertFalse(text("Allow the github MCP server to run create_pull_request?").waitForExistence(timeout: 3))
    }

    func testFailedRunShowsTheErrorAndSendsANewTurn() {
        open("4a53c7f9-sum")
        XCTAssertTrue(containing("num_turns").waitForExistence(timeout: 5), "the error card")
        XCTAssertTrue(containing("<synthetic>").exists, "the Run with line")
        XCTAssertFalse(button("Cmd or Ctrl + Enter to send").isEnabled)
        type("Summarize it again")
        button("Cmd or Ctrl + Enter to send").tap()
        XCTAssertTrue(text("Summarize it again").waitForExistence(timeout: 3))
        XCTAssertTrue(button("Stop").waitForExistence(timeout: 3), "the session runs")
    }

    // MARK: A turn at work (thinking-steps.tsx, task-conversation.tsx)

    /// A long finished conversation, answered one step per `pace` ms by the fixture's agent.
    private func sendWorkingTurn(pace: Int = 900) -> XCUIElement {
        open("7a3f5d10-add", arguments: ["-ChroReplyPace", String(pace)])
        let send = button("Cmd or Ctrl + Enter to send")
        XCTAssertTrue(send.waitForExistence(timeout: 5))
        type("Reconcile every batch")
        send.tap()
        return app.scrollViews["conversation"]
    }

    private func batch(_ number: Int) -> XCUIElement { containing("Batch \(number) matched all five SKUs") }

    private var newestBatch: Int { (1...12).last { batch($0).exists } ?? 0 }

    /// Wholly inside the conversation's viewport.
    private func isShown(_ element: XCUIElement, in scroll: XCUIElement) -> Bool {
        element.exists && !element.frame.isEmpty && scroll.frame.insetBy(dx: 0, dy: -1).contains(element.frame)
    }

    private func waitUntil(_ timeout: TimeInterval, _ condition: @escaping () -> Bool) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if condition() { return true }
            Thread.sleep(forTimeInterval: 0.1)
        }
        return condition()
    }

    func testAWorkingTurnShimmersUntilItEnds() {
        _ = sendWorkingTurn()
        let live = app.buttons["steps-live"].firstMatch
        XCTAssertTrue(live.waitForExistence(timeout: 3), "the working sentinel shimmers from the send")
        XCTAssertEqual(live.label, "Thinking", "nothing to summarize yet: the desktop's static label")
        XCTAssertTrue(batch(2).waitForExistence(timeout: 6))
        XCTAssertTrue(app.buttons["steps-live"].firstMatch.exists, "still at work between steps")
        XCTAssertTrue(containing("All 12 batches are reconciled.").waitForExistence(timeout: 20))
        XCTAssertFalse(app.buttons["steps-live"].firstMatch.exists, "the shimmer ends with the turn")
    }

    /// The keyboard covers the conversation's end; dragging onto it puts it away.
    private func putKeyboardAway(_ scroll: XCUIElement) {
        let screen = app.windows.firstMatch
        scroll.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            .press(forDuration: 0.05, thenDragTo: screen.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.98)))
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 3))
    }

    func testATableWrapsIntoTheScreenAndOnlyATooWideOneScrollsSideways() {
        let scroll = sendWorkingTurn(pace: 20)
        let long = containing("スマホに許可するAPIの追加")
        XCTAssertTrue(long.waitForExistence(timeout: 10))
        let short = text("A サーバー")
        putKeyboardAway(scroll)
        scroll.swipeUp(velocity: .fast)
        XCTAssertTrue(waitUntil(5) { self.isShown(short, in: scroll) && self.isShown(long, in: scroll) })
        XCTAssertGreaterThan(long.frame.height, short.frame.height * 1.5, "the long cell wraps")
        XCTAssertLessThanOrEqual(text("B 新規セッション").frame.height, short.frame.height * 1.5, "the short column keeps its line")
        let lastColumn = text("Reconciliation agent")
        XCTAssertGreaterThan(lastColumn.frame.minX, scroll.frame.maxX, "five columns are wider than the screen")
        attach("table")
        text("Yokohama").swipeLeft()
        XCTAssertTrue(waitUntil(3) { lastColumn.frame.maxX <= scroll.frame.maxX }, "the wide table scrolls sideways")
        attach("table-scrolled")
    }

    private func attach(_ name: String) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    func testTheConversationFollowsNewStepsWhileTheReaderIsAtTheEnd() {
        let scroll = sendWorkingTurn()
        for number in [2, 4, 6] {
            XCTAssertTrue(waitUntil(8) { self.isShown(self.batch(number), in: scroll) }, "batch \(number) comes into view by itself")
        }
    }

    func testScrollingUpStopsFollowingAndReturningToTheEndResumesIt() {
        let scroll = sendWorkingTurn()
        XCTAssertTrue(waitUntil(8) { self.isShown(self.batch(2), in: scroll) })
        scroll.swipeDown()
        Thread.sleep(forTimeInterval: 1)
        let anchor = app.staticTexts.allElementsBoundByIndex.first { $0.exists && scroll.frame.contains($0.frame) && !$0.label.isEmpty }
        let resting = anchor?.frame
        XCTAssertNotNil(resting)
        // Three more batches land below the reader.
        Thread.sleep(forTimeInterval: 3)
        XCTAssertEqual(anchor?.frame, resting, "the view did not move")
        XCTAssertFalse(isShown(batch(5), in: scroll), "new steps stay below the reader")
        // Back at the end, the conversation follows again.
        scroll.swipeUp(velocity: .fast)
        scroll.swipeUp(velocity: .fast)
        XCTAssertTrue(waitUntil(10) { self.isShown(self.batch(9), in: scroll) || self.isShown(self.batch(10), in: scroll) }, "following resumed")
    }

    // MARK: History (task-conversation.tsx, use-conversation-history.ts)

    private let long = "7a3f5d10-add"

    /// The session's first and last texts: a conversation that is there.
    private var firstTurn: XCUIElement { containing("I did not check how the project runs tests") }

    private func openHistory(_ history: String) -> XCUIElement {
        open(long, arguments: ["-ChroHistory", history])
        return app.scrollViews["conversation"]
    }

    func testAHistoryThatCannotBeLoadedSaysSoAndLoadsWithRetry() {
        let scroll = openHistory("unreadable")
        XCTAssertTrue(app.activityIndicators.firstMatch.exists || !scroll.exists, "loading first")
        let message = text("Couldn't load conversation history")
        XCTAssertTrue(message.waitForExistence(timeout: 5))
        XCTAssertFalse(scroll.exists)
        XCTAssertTrue(app.buttons["Cmd or Ctrl + Enter to send"].exists, "the composer does not wait for the history")
        shot("history-failed")
        let retry = button("Retry")
        XCTAssertTrue(retry.isEnabled)
        retry.tap()
        XCTAssertTrue(waitUntil(2) { !retry.isEnabled }, "disabled while it runs")
        XCTAssertTrue(message.exists, "the message stays meanwhile")
        XCTAssertTrue(waitUntil(5) { retry.isEnabled }, "this Retry fails too")
        XCTAssertTrue(message.exists)
        retry.tap()
        XCTAssertTrue(scroll.waitForExistence(timeout: 5))
        XCTAssertTrue(message.waitForNonExistence(timeout: 2))
        XCTAssertTrue(waitUntil(5) { self.isAtEnd(scroll) }, "it opens at its end")
        shot("history-retried")
    }

    func testAnEmptyHistoryIsNotAFailure() {
        let scroll = openHistory("empty")
        XCTAssertTrue(scroll.waitForExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 1.5)
        XCTAssertFalse(text("Couldn't load conversation history").exists)
        XCTAssertFalse(app.buttons["Retry"].exists)
        XCTAssertFalse(app.buttons["Load earlier history"].exists)
        shot("history-empty")
    }

    func testALinkDropKeepsTheConversation() {
        let scroll = openHistory("unsteady")
        XCTAssertTrue(scroll.waitForExistence(timeout: 5))
        scroll.swipeDown(velocity: .slow)
        Thread.sleep(forTimeInterval: 1)
        let (anchor, resting) = anchored(in: scroll)
        // The drop is 4.7 s in and lasts a second.
        for _ in 0..<60 {
            XCTAssertTrue(scroll.exists, "the conversation is never taken away")
            XCTAssertEqual(anchor.frame, resting, "nor moved")
            Thread.sleep(forTimeInterval: 0.1)
        }
    }

    func testEarlierHistoryArrivesAboveWhatTheReaderLooksAt() {
        let scroll = openHistory("paged")
        XCTAssertTrue(scroll.waitForExistence(timeout: 5))
        let load = app.buttons["Load earlier history"]
        for _ in 0..<6 where !(load.exists && isShown(load, in: scroll)) { scroll.swipeDown() }
        XCTAssertTrue(isShown(load, in: scroll))
        Thread.sleep(forTimeInterval: 1)
        let (anchor, resting) = anchored(in: scroll)
        load.tap()
        XCTAssertTrue(load.waitForNonExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 0.6)
        XCTAssertEqual(anchor.frame.minY, resting.minY, accuracy: 1, "the turn the reader looks at did not move")
        scroll.swipeDown(velocity: .fast)
        XCTAssertTrue(firstTurn.exists)
    }

    // MARK: The place a reader left (conversationScrollPositionCache)

    /// A text well inside the conversation and where it is.
    private func anchored(in scroll: XCUIElement, file: StaticString = #filePath, line: UInt = #line) -> (XCUIElement, CGRect) {
        let inside = scroll.frame.inset(by: UIEdgeInsets(top: 130, left: 0, bottom: 20, right: 0))
        let label = app.staticTexts.allElementsBoundByIndex.first { $0.exists && $0.label.count > 12 && inside.contains($0.frame) }?.label
        XCTAssertNotNil(label, "a text to watch", file: file, line: line)
        let element = app.staticTexts.matching(NSPredicate(format: "label == %@", label ?? "")).firstMatch
        return (element, atRest(element))
    }

    /// The element's frame once it has not moved for a second: a swipe coasts longer on a busy machine.
    private func atRest(_ element: XCUIElement) -> CGRect {
        var last = element.frame
        var since = Date()
        _ = waitUntil(15) {
            let now = element.frame
            if now != last { (last, since) = (now, Date()) }
            return Date().timeIntervalSince(since) > 1
        }
        return last
    }

    private func isAtEnd(_ scroll: XCUIElement) -> Bool {
        let last = app.buttons.matching(identifier: "Copy").allElementsBoundByIndex.last
        return last.map { $0.exists && abs(scroll.frame.maxY - $0.frame.maxY) < 80 } ?? false
    }

    private func leave() {
        button("Back").tap()
        XCTAssertTrue(text("inventory-service").waitForExistence(timeout: 5), "the list")
    }

    private func reopen(_ title: String) -> XCUIElement {
        let row = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", title)).firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 3))
        row.tap()
        let scroll = app.scrollViews["conversation"]
        XCTAssertTrue(scroll.waitForExistence(timeout: 5))
        // The push, and the end that a conversation opened at its end settles on.
        Thread.sleep(forTimeInterval: 1.2)
        return scroll
    }

    private func readInTheMiddle(_ scroll: XCUIElement) -> (XCUIElement, CGRect) {
        scroll.swipeDown(velocity: .slow)
        Thread.sleep(forTimeInterval: 1.2)
        return anchored(in: scroll)
    }

    func testReopeningReturnsToTheMiddle() {
        open(long)
        let scroll = app.scrollViews["conversation"]
        XCTAssertTrue(scroll.waitForExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 0.6)
        let (anchor, resting) = readInTheMiddle(scroll)
        shot("position-left")
        leave()
        let reopened = reopen("Add removeStock to stock module")
        XCTAssertEqual(anchor.frame.minY, resting.minY, accuracy: 1)
        shot("position-restored")
        // And again, without having touched it.
        leave()
        _ = reopen("Add removeStock to stock module")
        XCTAssertEqual(anchor.frame.minY, resting.minY, accuracy: 1)
        // The end is still reached and followed from here.
        reopened.swipeUp(velocity: .fast)
        XCTAssertTrue(waitUntil(5) { self.isAtEnd(reopened) })
    }

    /// The images above the reader are asked for again when the conversation reopens.
    func testReopeningReturnsToTheMiddleAsImagesArriveAboveIt() {
        let scroll = openReplies()
        let heatmap = identified("reply-image:docs/images/sku-heatmap.png")
        reveal(heatmap, in: scroll)
        let (anchor, resting) = anchored(in: scroll)
        leave()
        let reopened = reopen("Add stock report images")
        XCTAssertTrue(heatmap.waitForExistence(timeout: 10), "the images are back")
        XCTAssertTrue(waitUntil(10) { abs(anchor.frame.minY - resting.minY) <= 1 }, "\(anchor.label): \(anchor.frame) was \(resting)")
        Thread.sleep(forTimeInterval: 1.5)
        XCTAssertEqual(anchor.frame.minY, resting.minY, accuracy: 1)
        // It was the middle: within 50pt of the end a conversation reopens at its end.
        reopened.swipeUp(velocity: .fast)
        XCTAssertTrue(waitUntil(5) { !anchor.exists || anchor.frame.minY < resting.minY - 51 })
    }

    func testReopeningReturnsToTheEnd() {
        open(long)
        let scroll = app.scrollViews["conversation"]
        XCTAssertTrue(waitUntil(8) { scroll.exists && self.isAtEnd(scroll) })
        leave()
        let reopened = reopen("Add removeStock to stock module")
        XCTAssertTrue(isAtEnd(reopened))
    }

    /// The feed of the session was released meanwhile: it starts over from nothing.
    func testReopeningReturnsToTheMiddleWhileTheHistoryIsLoadedAgain() {
        let scroll = openHistory("unsteady")
        XCTAssertTrue(scroll.waitForExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 0.6)
        let (anchor, resting) = readInTheMiddle(scroll)
        leave()
        let row = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "Add removeStock to stock module")).firstMatch
        row.tap()
        XCTAssertTrue(scroll.waitForExistence(timeout: 2), "shown before the history is there again")
        Thread.sleep(forTimeInterval: 0.6)
        for _ in 0..<20 {
            XCTAssertEqual(anchor.frame.minY, resting.minY, accuracy: 1)
            Thread.sleep(forTimeInterval: 0.1)
        }
    }

    func testOutputThatArrivedWhileAwayDoesNotMoveTheReader() {
        let scroll = sendWorkingTurn(pace: 1800)
        putKeyboardAway(scroll)
        XCTAssertTrue(batch(1).waitForExistence(timeout: 8))
        let (anchor, resting) = readInTheMiddle(scroll)
        let before = newestBatch
        leave()
        Thread.sleep(forTimeInterval: 2)
        let reopened = reopen("Add removeStock to stock module")
        XCTAssertEqual(anchor.frame.minY, resting.minY, accuracy: 1)
        let arrived = newestBatch
        XCTAssertGreaterThan(arrived, before, "output arrived")
        XCTAssertFalse(isShown(batch(arrived), in: reopened), "below the reader")
        shot("position-after-output")
        // More arrives while the reader is back: still there.
        XCTAssertTrue(waitUntil(15) { self.newestBatch > arrived })
        XCTAssertEqual(anchor.frame.minY, resting.minY, accuracy: 1)
    }

    func testAReaderAtTheEndReturnsToWhatArrivedWhileAway() {
        let scroll = sendWorkingTurn(pace: 1800)
        XCTAssertTrue(batch(1).waitForExistence(timeout: 8))
        XCTAssertTrue(waitUntil(5) { self.isShown(self.batch(1), in: scroll) })
        leave()
        let reopened = reopen("Add removeStock to stock module")
        var newest = 0
        let shownAgain = waitUntil(5) {
            newest = self.newestBatch
            return newest > 1 && self.isShown(self.batch(newest), in: reopened)
        }
        XCTAssertTrue(shownAgain, "the newest output, batch \(newest), is in view")
        guard newest < 11 else { return }
        XCTAssertTrue(waitUntil(8) { self.isShown(self.batch(newest + 1), in: reopened) }, "and following goes on")
    }

    /// Another screen over the conversation: coming back changes nothing.
    func testAScreenOpenedOverTheConversationLeavesItWhereItWas() {
        open(long)
        let scroll = app.scrollViews["conversation"]
        XCTAssertTrue(scroll.waitForExistence(timeout: 5))
        Thread.sleep(forTimeInterval: 0.6)
        let (anchor, resting) = readInTheMiddle(scroll)
        button("Open references").tap()
        XCTAssertTrue(text("References").waitForExistence(timeout: 2))
        containing("Delegated to").tap()
        XCTAssertTrue(text("Review removeStock in src/stock.ts for edge cases").waitForExistence(timeout: 3))
        Thread.sleep(forTimeInterval: 0.8)
        button("Back").tap()
        XCTAssertTrue(app.buttons["Add removeStock to stock module"].waitForExistence(timeout: 3))
        Thread.sleep(forTimeInterval: 1.2)
        XCTAssertEqual(anchor.frame.minY, resting.minY, accuracy: 1)
    }

    // MARK: Elements of a reply (markdown.tsx, session-mention.tsx, conversation-view.tsx)

    private func openReplies() -> XCUIElement {
        open("bd50a1e2-img", fixture: "replies")
        let scroll = app.scrollViews["conversation"]
        XCTAssertTrue(scroll.waitForExistence(timeout: 5))
        return scroll
    }

    private func identified(_ id: String) -> XCUIElement { app.descendants(matching: .any).matching(identifier: id).firstMatch }

    /// Scrolls up the conversation until `element` is wholly in view, below the pinned prompt.
    private func reveal(_ element: XCUIElement, in scroll: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        let visible = { scroll.frame.inset(by: UIEdgeInsets(top: 150, left: 0, bottom: 0, right: 0)) }
        for _ in 0..<14 where !(element.exists && visible().contains(element.frame)) {
            if element.exists, element.frame.minY > visible().minY { scroll.swipeUp(velocity: .slow) } else { scroll.swipeDown(velocity: .slow) }
        }
        XCTAssertTrue(element.exists, "in the conversation", file: file, line: line)
        // A touch while the scroll comes to rest stops it instead of reaching the element.
        var last = CGRect.null
        _ = waitUntil(3) { defer { last = element.frame }; return element.frame == last }
    }

    func testASessionSlugReadsAsItsTitleAndOpensTheSession() {
        let scroll = openReplies()
        let mention = identified("session-mention:20CFfEXi")
        reveal(mention, in: scroll)
        XCTAssertEqual(mention.label, "Add removeStock to stock module")
        XCTAssertTrue(containing("Add removeStock to stock…").exists, "the opening of the title stands in the sentence")
        XCTAssertTrue(containing("The word function and the slug AbCd1234 name no session.").exists, "an unknown slug stays plain text")
        XCTAssertTrue(text("chro session read 20CFfEXi").exists, "a code block is left alone")
        shot("session-link")
        mention.tap()
        XCTAssertTrue(app.buttons["Add removeStock to stock module"].waitForExistence(timeout: 3), "the session opens")
    }

    func testALongPressOnASessionShowsItsPreview() {
        let scroll = openReplies()
        let mention = identified("session-mention:20CFfEXi")
        reveal(mention, in: scroll)
        mention.press(forDuration: 0.8)
        XCTAssertTrue(app.staticTexts["Add removeStock to stock module"].waitForExistence(timeout: 3))
        XCTAssertTrue(containing("I applied two of the review").waitForExistence(timeout: 3), "the newest reply")
        shot("session-preview")
        // An earlier turn from the rail.
        let first = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'In src/stock.ts add an exported'")).firstMatch
        XCTAssertTrue(first.exists)
        first.tap()
        XCTAssertTrue(containing("I did not check how the project runs tests").waitForExistence(timeout: 3))
        button("Done").tap()
        XCTAssertFalse(containing("I did not check how the project runs tests").waitForExistence(timeout: 2))
    }

    func testAnArchivedSessionOpensFromItsSlug() {
        let scroll = openReplies()
        let mention = identified("session-mention:Zx90LmQp")
        reveal(mention, in: scroll)
        mention.tap()
        XCTAssertTrue(app.buttons["Draft the restock policy"].waitForExistence(timeout: 3), "a session the list does not hold")
        XCTAssertTrue(app.buttons["Open Source Control"].exists)
    }

    func testImagesOfAReply() {
        let scroll = openReplies()
        XCTAssertTrue(identified("image-loading").waitForExistence(timeout: 3), "the host has not answered for it")
        XCTAssertEqual(identified("image-loading").label, "warehouse-scan.png")
        XCTAssertTrue(identified("image-attached").exists)
        shot("images-chips")
        let missing = app.descendants(matching: .any).matching(identifier: "image-missing")
        reveal(missing.firstMatch, in: scroll)
        XCTAssertEqual(Set(missing.allElementsBoundByIndex.map(\.label)), ["forecast.png"])
        shot("images-missing")
        // Outside every checkout: the session serves the image its reply names.
        let outside = identified("reply-image:/tmp/compare.png")
        reveal(outside, in: scroll)
        XCTAssertEqual(outside.label, "before / after")
        shot("images-outside-checkouts")
        let badge = identified("reply-image:docs/images/warehouse-badge.svg")
        reveal(badge, in: scroll)
        let heatmap = identified("reply-image:docs/images/sku-heatmap.png")
        reveal(heatmap, in: scroll)
        shot("images-loaded")
        XCTAssertEqual(heatmap.label, "SKU heatmap")
        heatmap.tap()
        XCTAssertTrue(containing("64 × 64").waitForExistence(timeout: 5), "the file screen shows the image")
    }

    func testLinksOfAReply() {
        let scroll = openReplies()
        let path = app.links["the heatmap"].firstMatch
        reveal(path, in: scroll)
        for label in ["chro-ai.com", "https://example.com/report", "the site", "the readme"] { XCTAssertTrue(app.links[label].exists, label) }
        XCTAssertFalse(app.links["a note that is gone"].exists, "a path that names nothing stays text")
        shot("links-and-lists")
        app.links["the readme"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["README.md"].waitForExistence(timeout: 5), "a note link opens the note")
    }

    func testAnErrorFoldsAndRetriesTheTurn() {
        let scroll = openReplies()
        XCTAssertTrue(text("Forecast run failed").waitForExistence(timeout: 5))
        XCTAssertFalse(containing("exit code").exists)
        // The first one folds the pinned prompt's comments.
        app.buttons.matching(identifier: "Expand message").element(boundBy: 1).tap()
        XCTAssertTrue(containing("exit code").waitForExistence(timeout: 2))
        shot("error-expanded")
        XCTAssertEqual(app.buttons.matching(identifier: "Retry").count, 1, "only where the turn can be taken up again")
        reveal(button("Retry"), in: scroll)
        button("Retry").tap()
        XCTAssertTrue(containing("Continue from where you left off.").waitForExistence(timeout: 3))
        XCTAssertTrue(app.buttons["steps-live"].firstMatch.waitForExistence(timeout: 3), "the turn is at work at once")
    }

    func testAPromptShowsItsCommentsAndItsTime() {
        let scroll = openReplies()
        let heading = text("2 notes on index.html")
        reveal(text("#chro"), in: scroll)
        XCTAssertFalse(heading.exists, "behind the fold of the pinned prompt")
        button("Expand message").tap()
        XCTAssertTrue(heading.waitForExistence(timeout: 2))
        XCTAssertTrue(containing("Name the warehouse").exists)
        XCTAssertTrue(text("#chro").exists)
        XCTAssertTrue(identified("session-reference:b41c8e33-rev").exists)
        shot("prompt-card")
        identified("session-reference:b41c8e33-rev").press(forDuration: 0.8)
        XCTAssertTrue(containing("Negative amount silently restocks").waitForExistence(timeout: 3), "the referenced session's preview")
        button("Done").tap()
        text("Summarize the stock report and link what you used.").press(forDuration: 1)
        XCTAssertTrue(app.buttons["Copy"].firstMatch.waitForExistence(timeout: 2))
        shot("prompt-menu")
    }

    func testAPlanAndAToolsValues() {
        let scroll = openReplies()
        let steps = app.buttons.matching(identifier: "steps").firstMatch
        reveal(steps, in: scroll)
        steps.tap()
        let plan = button("Plan")
        XCTAssertTrue(plan.waitForExistence(timeout: 2))
        plan.tap()
        XCTAssertTrue(containing("Write the report").waitForExistence(timeout: 2))
        let row = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'mcp__inventory__count' AND identifier != 'steps'")).firstMatch
        reveal(row, in: scroll)
        row.tap()
        XCTAssertTrue(text("Status: 200").waitForExistence(timeout: 2))
        shot("plan-and-values")
    }

    /// A short last turn under tall ones: at every offset on the way up the screen still answers.
    func testScrollingUpFromTheEndNeverFreezes() {
        let scroll = openReplies()
        for _ in 0..<24 {
            let start = scroll.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            start.press(forDuration: 0.02, thenDragTo: start.withOffset(CGVector(dx: 0, dy: 37)), withVelocity: .slow, thenHoldForDuration: 0.1)
        }
        XCTAssertTrue(button("Find in conversation").isHittable)
    }

    /// Images arriving above the reader do not move what they read.
    func testWhatTheReaderLooksAtStaysPutWhileReferencesArrive() {
        let scroll = openReplies()
        scroll.swipeDown(velocity: .slow)
        Thread.sleep(forTimeInterval: 0.3)
        let anchor = app.staticTexts.allElementsBoundByIndex.first { $0.exists && scroll.frame.insetBy(dx: 0, dy: 80).contains($0.frame) && !$0.label.isEmpty }
        let resting = anchor?.frame
        XCTAssertNotNil(resting)
        Thread.sleep(forTimeInterval: 2)
        XCTAssertEqual(anchor?.frame, resting)
    }

    // MARK: Diagrams (markdown.tsx MermaidCodeBlock)

    private var diagrams: XCUIElementQuery { app.buttons.matching(identifier: "diagram") }
    private func diagram(_ label: String) -> XCUIElement { diagrams.matching(NSPredicate(format: "label == %@", label)).firstMatch }

    private func openDiagrams(theme: String = "light", pace: Int? = nil) -> XCUIElement {
        open("bd50a1e2-img", fixture: "diagrams",
             arguments: ["-chro.appearance.theme", theme] + (pace.map { ["-ChroReplyPace", String($0)] } ?? []))
        let scroll = app.scrollViews["conversation"]
        XCTAssertTrue(scroll.waitForExistence(timeout: 5))
        XCTAssertTrue(diagram("Restock flow").waitForExistence(timeout: 8), "the last diagram is drawn")
        return scroll
    }

    /// Drags the conversation until `element` stands between the pinned prompt and the composer.
    private func bring(_ element: XCUIElement, into scroll: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        let visible = scroll.frame.inset(by: UIEdgeInsets(top: 60, left: 0, bottom: 10, right: 0))
        for _ in 0..<40 where !visible.contains(element.frame) {
            let distance = visible.midY - element.frame.midY
            let start = scroll.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: distance > 0 ? 0.3 : 0.8))
            // The scroll view carries a drag on, up to as far again.
            let drag = max(-300, min(300, distance / 2))
            start.press(forDuration: 0.01, thenDragTo: start.withOffset(CGVector(dx: 0, dy: drag)), withVelocity: 400, thenHoldForDuration: 0.2)
            var last = CGRect.null
            _ = waitUntil(3) { defer { last = element.frame }; return element.frame == last }
        }
        // A diagram arriving above moves the offset and the content in one frame; a frame read between the two is neither.
        XCTAssertTrue(waitUntil(2) { visible.contains(element.frame) }, "in view: \(element.frame) in \(visible)", file: file, line: line)
    }

    func testDiagramsAreDrawnInTheThemeOnScreen() {
        for theme in ["light", "dark"] {
            let scroll = openDiagrams(theme: theme)
            let last = diagram("Restock flow")
            XCTAssertGreaterThan(last.frame.width, scroll.frame.width * 0.75, "as wide as the text")
            XCTAssertTrue(waitUntil(3) { self.isShown(last, in: scroll) }, "the conversation opens at its end")
            let ink = drawnInk(of: last)
            XCTAssertGreaterThan(ink.share, 0.02, "something is drawn")
            XCTAssertEqual(ink.groundIsDark, theme == "dark")
            shot("diagram-\(theme)")
            bring(diagram("Counting a shelf"), into: scroll)
            shot("diagram-sequence-\(theme)")
            app.terminate()
        }
    }

    /// The share of the element's pixels unlike its corner, and whether that corner is dark.
    private func drawnInk(of element: XCUIElement) -> (share: Double, groundIsDark: Bool) {
        guard let image = element.screenshot().image.cgImage else { return (0, false) }
        let width = 120, height = 120
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        let context = CGContext(data: &pixels, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width * 4, space: CGColorSpaceCreateDeviceRGB(),
                                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
        context?.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
        let corner = Array(pixels[0..<3]).map(Int.init)
        let inked = stride(from: 0, to: pixels.count, by: 4).filter { at in (0..<3).contains { abs(Int(pixels[at + $0]) - corner[$0]) > 24 } }.count
        return (Double(inked) / Double(width * height), corner.reduce(0, +) < 384)
    }

    func testADiagramShowsItsSourceAndOpensOnTheWholeScreen() {
        _ = openDiagrams()
        let block = app.descendants(matching: .any).matching(identifier: "diagram-block").allElementsBoundByIndex.last!
        XCTAssertTrue(block.buttons["Rendered"].isSelected)
        block.buttons["Raw"].tap()
        XCTAssertTrue(containing("accTitle: Restock flow").waitForExistence(timeout: 2))
        XCTAssertFalse(diagram("Restock flow").exists)
        shot("diagram-raw")
        block.buttons["Rendered"].tap()
        XCTAssertTrue(diagram("Restock flow").waitForExistence(timeout: 2))

        diagram("Restock flow").tap()
        let expanded = app.descendants(matching: .any).matching(identifier: "expanded-diagram").firstMatch
        XCTAssertTrue(expanded.waitForExistence(timeout: 3))
        XCTAssertEqual(expanded.value as? String, "100%")
        button("Zoom in").tap()
        button("Zoom in").tap()
        XCTAssertTrue(waitUntil(2) { expanded.value as? String == "150%" })
        shot("diagram-expanded-zoomed")
        button("Reset zoom").tap()
        XCTAssertTrue(waitUntil(2) { expanded.value as? String == "100%" })
        button("Zoom out").tap()
        XCTAssertTrue(waitUntil(2) { expanded.value as? String == "75%" })
        expanded.pinch(withScale: 3, velocity: 3)
        XCTAssertTrue(waitUntil(2) { expanded.value as? String != "75%" }, "a pinch zooms")
        button("Close expanded view").tap()
        XCTAssertTrue(expanded.waitForNonExistence(timeout: 3))
        app.buttons.matching(identifier: "Expand diagram").allElementsBoundByIndex.last!.tap()
        XCTAssertTrue(expanded.waitForExistence(timeout: 3), "the button opens it too")
    }

    func testADiagramThatDoesNotParseShowsItsSourceAndWhy() {
        let scroll = openDiagrams()
        let failure = app.staticTexts["Unable to render Mermaid diagram. Switch to Raw to inspect the source."].firstMatch
        bring(failure, into: scroll)
        XCTAssertTrue(containing("A --> --> B").exists)
        XCTAssertTrue(containing("const diagram").exists, "other code stays code")
        shot("diagram-error")
    }

    func testADiagramBeingWrittenIsCodeUntilItIsWhole() {
        let scroll = openDiagrams(pace: 700)
        let blocks = app.buttons.matching(identifier: "Raw").count
        type("Show the flow")
        button("Cmd or Ctrl + Enter to send").tap()
        XCTAssertTrue(containing("accTitle: Streamed flow").waitForExistence(timeout: 8), "its lines stream in as code")
        XCTAssertFalse(diagram("Streamed flow").exists)
        XCTAssertEqual(app.buttons.matching(identifier: "Raw").count, blocks, "no switch, and no error, for half a diagram")
        shot("diagram-streaming")
        XCTAssertTrue(diagram("Streamed flow").waitForExistence(timeout: 8), "drawn at its closing fence")
        XCTAssertFalse(text("Nothing else changed.").exists, "while the reply goes on")
        XCTAssertTrue(text("Nothing else changed.").waitForExistence(timeout: 8))
        XCTAssertTrue(waitUntil(3) { self.isShown(self.text("Nothing else changed."), in: scroll) }, "the end stays in view")
        shot("diagram-streamed")
    }

    /// Twenty diagrams above the reader are drawn without moving what they read.
    func testTwentyDiagramsDrawnAboveTheReaderDoNotMoveTheirPlace() {
        open("bd50a1e2-img", fixture: "diagrams", arguments: ["-chro.appearance.theme", "light"])
        let scroll = app.scrollViews["conversation"]
        XCTAssertTrue(scroll.waitForExistence(timeout: 5))
        XCTAssertTrue(waitUntil(20) { self.diagrams.count >= 24 }, "\(diagrams.count) drawn")
        XCTAssertTrue(isShown(diagram("Restock flow"), in: scroll), "still at the end")
        let resting = diagram("Restock flow").frame
        Thread.sleep(forTimeInterval: 1)
        XCTAssertEqual(diagram("Restock flow").frame, resting)
        XCTAssertTrue(button("Find in conversation").isHittable)
    }

    /// A reader who scrolled up keeps their line while diagrams arrive above it.
    func testDiagramsArrivingAboveAReaderWhoScrolledUpDoNotMoveTheirPlace() {
        open("bd50a1e2-img", fixture: "diagrams", arguments: ["-chro.appearance.theme", "light", "-ChroDiagramPace", "1500"])
        let scroll = app.scrollViews["conversation"]
        XCTAssertTrue(scroll.waitForExistence(timeout: 5))
        // Away from the end, which would otherwise stay in view.
        let anchor = text("How does a count reach the ledger?")
        let start = scroll.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.3))
        start.press(forDuration: 0.01, thenDragTo: start.withOffset(CGVector(dx: 0, dy: 300)), withVelocity: .fast, thenHoldForDuration: 0.1)
        // The last asked is drawn first: the ones below come, and then those above.
        XCTAssertTrue(diagram("Counting a shelf").waitForExistence(timeout: 20))
        bring(anchor, into: scroll)
        let drawn = diagrams.count
        var resting = anchor.frame
        XCTAssertTrue(waitUntil(3) { defer { resting = anchor.frame }; return anchor.frame == resting })
        XCTAssertTrue(waitUntil(40) { self.diagrams.count >= drawn + 6 }, "diagrams arrive above: \(drawn) to \(diagrams.count)")
        XCTAssertTrue(waitUntil(2) { abs(anchor.frame.minY - resting.minY) <= 1 }, "at \(anchor.frame.minY), was at \(resting.minY)")
        shot("diagram-place-kept")
    }

    func testScrollingThroughManyDiagramsStaysResponsive() {
        let scroll = openDiagrams()
        for _ in 0..<12 { scroll.swipeDown(velocity: .fast) }
        XCTAssertTrue(text("Step 1").waitForExistence(timeout: 3))
        shot("diagram-many")
        XCTAssertTrue(button("Find in conversation").isHittable)
    }

    func testFindShowsTheSourceOfADiagramItMatches() {
        let scroll = openDiagrams()
        button("Find in conversation").tap()
        let field = app.textFields["Find in conversation"]
        XCTAssertTrue(field.waitForExistence(timeout: 2))
        field.typeText("Below minimum")
        XCTAssertTrue(text("1/1").waitForExistence(timeout: 2))
        XCTAssertTrue(waitUntil(3) { self.containing("Below minimum?").exists && self.isShown(self.containing("flowchart LR"), in: scroll) })
        XCTAssertFalse(diagram("Restock flow").exists)
        button("Close find bar").tap()
        XCTAssertTrue(diagram("Restock flow").waitForExistence(timeout: 3))
    }

    func testDiagramsOfAMarkdownFile() {
        let scroll = openDiagrams()
        let link = app.links["the note"].firstMatch
        bring(link, into: scroll)
        link.tap()
        XCTAssertTrue(diagram("Restock note").waitForExistence(timeout: 8))
        XCTAssertTrue(text("Mermaid Error: Invalid mermaid syntax").exists)
        XCTAssertFalse(containing("```").exists, "its lines stand as one diagram")
        shot("diagram-file")
        diagram("Restock note").tap()
        let expanded = app.descendants(matching: .any).matching(identifier: "expanded-diagram").firstMatch
        XCTAssertTrue(expanded.waitForExistence(timeout: 3))
        button("Close expanded view").tap()
        XCTAssertTrue(expanded.waitForNonExistence(timeout: 3))
        app.buttons.matching(identifier: "Edit source").firstMatch.tap()
        XCTAssertTrue(containing("accTitle: Restock note").waitForExistence(timeout: 2), "its lines, to edit")
        XCTAssertFalse(diagram("Restock note").exists)
        shot("diagram-file-editing")
        text("End of the note.").tap()
        XCTAssertTrue(diagram("Restock note").waitForExistence(timeout: 3), "drawn again once the caret leaves")
    }

    func testFindCountsMatchesAcrossTheConversation() {
        open("9b07c2d1-rec")
        button("Find in conversation").tap()
        let field = app.textFields["Find in conversation"]
        XCTAssertTrue(field.waitForExistence(timeout: 2))
        field.typeText("batch")
        XCTAssertTrue(text("1/5").waitForExistence(timeout: 2))
        button("Next match").tap()
        XCTAssertTrue(text("2/5").exists)
        button("Previous match").tap()
        button("Previous match").tap()
        XCTAssertTrue(text("5/5").exists, "wraps around")
        button("Close find bar").tap()
        XCTAssertFalse(field.exists)
    }

    func testReferencesOpenTheDelegatedSession() {
        open("7a3f5d10-add")
        button("Open references").tap()
        XCTAssertTrue(text("References").waitForExistence(timeout: 2))
        let row = containing("Delegated to")
        XCTAssertTrue(row.exists)
        row.tap()
        XCTAssertTrue(text("Review removeStock in src/stock.ts for edge cases").waitForExistence(timeout: 3))
    }

    func testContinueInANewSessionFromATurn() {
        open("7a3f5d10-add")
        let continueButtons = app.buttons.matching(identifier: "Continue in a new session from here")
        XCTAssertTrue(continueButtons.firstMatch.waitForExistence(timeout: 5))
        continueButtons.element(boundBy: continueButtons.count - 1).tap()
        XCTAssertTrue(text("Add removeStock to stock module (2)").waitForExistence(timeout: 3))
        XCTAssertTrue(button("Continued from task").waitForExistence(timeout: 3))
    }

    func testContinuedSessionLinksBackToItsSource() {
        open("bd50a1e2-img", screen: "continue-in")
        XCTAssertTrue(text("Add stock report images (2)").waitForExistence(timeout: 5))
        button("Continued from task").tap()
        XCTAssertTrue(text("Add stock report images").waitForExistence(timeout: 3))
    }

    func testConflictBannerAbortsAfterConfirmation() {
        open("c4534455-rw", screen: "session-conflict")
        XCTAssertTrue(containing("Rebase in progress: 'ch/c453-reword-readme-summary'").waitForExistence(timeout: 5))
        XCTAssertTrue(text("Conflicted files (1):").exists)
        XCTAssertFalse(app.buttons["Open in Editor"].exists, "the desktop editor is not reachable from the phone")
        button("Abort Rebase").tap()
        let confirm = app.buttons.matching(identifier: "Abort Rebase")
        XCTAssertTrue(confirm.element(boundBy: 1).waitForExistence(timeout: 2) || app.sheets.buttons["Abort Rebase"].exists)
        (app.sheets.buttons["Abort Rebase"].exists ? app.sheets.buttons["Abort Rebase"] : confirm.element(boundBy: confirm.count - 1)).tap()
        XCTAssertFalse(containing("Rebase in progress").waitForExistence(timeout: 3))
    }

    func testTitleRenameAndMessageNavigator() {
        open("7a3f5d10-add")
        let title = app.buttons["Add removeStock to stock module"]
        XCTAssertTrue(title.waitForExistence(timeout: 5))
        title.tap()
        let field = app.textFields["Edit title"]
        XCTAssertTrue(field.waitForExistence(timeout: 2))
        field.clearAndType("Stock guards")
        field.typeText("\n")
        XCTAssertTrue(app.buttons["Stock guards"].waitForExistence(timeout: 3))
        button("Jump to a past message").tap()
        XCTAssertTrue(text("Jump to a past message").waitForExistence(timeout: 2))
        XCTAssertTrue(containing("In src/stock.ts add an exported function").exists)
    }

    func testBranchChipFacts() {
        open("7a3f5d10-add")
        let chip = app.buttons["Open Source Control"]
        XCTAssertTrue(chip.waitForExistence(timeout: 5))
        chip.press(forDuration: 0.8)
        XCTAssertTrue(text("Execution").waitForExistence(timeout: 2) || containing("Worktree").exists)
        XCTAssertTrue(text("7a3f5d10").exists || containing("7a3f5d10").exists, "the id at the length the desktop shows it")
    }
}

extension XCUIElement {
    func clearAndType(_ value: String) {
        if let current = self.value as? String, !current.isEmpty {
            typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: current.count))
        }
        typeText(value)
    }
}
