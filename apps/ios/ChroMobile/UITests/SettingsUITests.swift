import XCTest

/// Settings on the fixture services (mock slot 17 and its panes).
@MainActor
final class SettingsUITests: XCTestCase {
    private var app: XCUIApplication!

    override func setUp() async throws {
        continueAfterFailure = false
        app = XCUIApplication()
        app.launchArguments = ["-ChroFixture", "standard", "-ChroScreen", "settings"]
        app.launch()
    }

    private func element(_ label: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label == %@", label)).firstMatch
    }

    private func button(_ label: String) -> XCUIElement { SettledElement.wait(app.buttons[label].firstMatch) }

    private func openPane(_ title: String) {
        XCTAssertTrue(button(title).waitForExistence(timeout: 5))
        button(title).tap()
    }

    func testPaneListOmitsDeveloperAndPushesPanes() {
        for title in ["General", "Appearance", "Workspace", "Editor", "Notifications", "MCP", "Agents"] {
            XCTAssertTrue(button(title).waitForExistence(timeout: 5), title)
        }
        XCTAssertFalse(app.buttons["Developer"].exists)
        openPane("Workspace")
        XCTAssertTrue(element("Hidden directories").waitForExistence(timeout: 3))
        button("Back").tap()
        XCTAssertTrue(button("Agents").waitForExistence(timeout: 3))
    }

    func testWorkspaceShowsOnlyCurrentPreferences() {
        openPane("Workspace")
        XCTAssertTrue(app.switches["Hidden directories"].firstMatch.waitForExistence(timeout: 5))
        XCTAssertTrue(app.switches["Nest delegated sessions"].firstMatch.exists)
        XCTAssertFalse(element("Usage Analytics").exists)
    }

    func testNotificationsDisableTheirChildren() {
        openPane("Notifications")
        let enable = app.switches["Enable Notifications"].firstMatch
        XCTAssertTrue(enable.waitForExistence(timeout: 3))
        XCTAssertEqual(enable.value as? String, "1")
        enable.tap()
        XCTAssertEqual(enable.value as? String, "0")
        XCTAssertFalse(app.switches["Agent Task Complete"].firstMatch.isEnabled)
        enable.tap()
        XCTAssertTrue(app.switches["Agent Task Complete"].firstMatch.isEnabled)
    }

    func testEditorFontSizeIsPickedFromTheList() {
        openPane("Editor")
        let size = button("Font Size")
        XCTAssertTrue(size.waitForExistence(timeout: 3))
        size.tap()
        XCTAssertTrue(button("18px").waitForExistence(timeout: 3))
        button("18px").tap()
        XCTAssertTrue(button("Font Size").waitForExistence(timeout: 3))
        XCTAssertEqual(button("Font Size").value as? String, "18px")
        button("Font Size").tap()
        button("15px").tap()
    }

    func testASaveWhoseAnswerWasLostShowsWhatTheComputerSaved() {
        // The computer saved the preference but its answer never arrived: the pane reads
        // the preference again instead of putting the old value back.
        app.terminate()
        app.launchArguments.append("-ChroLoseAnswers")
        app.launch()
        openPane("Workspace")
        let hidden = app.switches["Hidden directories"].firstMatch
        XCTAssertTrue(hidden.waitForExistence(timeout: 5))
        let before = hidden.value as? String
        let after = before == "1" ? "0" : "1"
        hidden.tap()
        // Still switched after the save settles (the old handling put the previous value back).
        Thread.sleep(forTimeInterval: 1.5)
        XCTAssertEqual(hidden.value as? String, after)
        XCTAssertFalse(element("The desktop did not answer in time.").exists)
    }

    func testThemeSwitchesToDark() {
        openPane("Appearance")
        button("Theme").tap()
        button("Dark").tap()
        XCTAssertEqual(button("Theme").value as? String, "Dark")
        button("Theme").tap()
        button("System").tap()
        XCTAssertEqual(button("Theme").value as? String, "System")
    }

    func testMcpEditorValidatesAndShowsStatus() {
        openPane("MCP")
        XCTAssertTrue(element("/Users/me/.claude.json").waitForExistence(timeout: 5))
        let save = app.buttons["Save"].firstMatch
        XCTAssertFalse(save.isEnabled)
        let editor = app.textViews["Server Configuration (JSON)"].firstMatch.exists
            ? app.textViews["Server Configuration (JSON)"].firstMatch
            : app.textFields["Server Configuration (JSON)"].firstMatch
        editor.tap()
        editor.typeText("x")
        XCTAssertTrue(element("The configuration JSON contains a syntax error.").waitForExistence(timeout: 3))
        XCTAssertFalse(save.isEnabled)
        button("Reload").tap()
        XCTAssertFalse(element("The configuration JSON contains a syntax error.").waitForExistence(timeout: 2))
        button("Check Connection").tap()
        XCTAssertTrue(element("freee").waitForExistence(timeout: 5))
        button("pi").tap()
        XCTAssertTrue(element("Connection checks are not available for pi.").waitForExistence(timeout: 3))
    }

    /// Replaces the editor's whole text.
    private func replaceEditorText(_ editor: XCUIElement, with text: String) {
        editor.tap()
        editor.typeKey("a", modifierFlags: .command)
        editor.typeText(text)
    }

    /// Claude Code's fixture file with `token` as the hidden credential's string (compact JSON).
    private static func claudeConfig(token: String) -> String {
        #"{"mcpServers":{"actors-mcp-server":{"args":["-y","@apify/actors-mcp-server"],"command":"npx","env":{"APIFY_TOKEN":"\#(token)"}},"#
            + #""freee":{"type":"http","url":"https://mcp.freee.co.jp/mcp"},"open-pencil":{"command":"openpencil-mcp"}}}"#
    }

    func testMcpRefusesEditingAroundAHiddenCredential() {
        openPane("MCP")
        XCTAssertTrue(element("/Users/me/.claude.json").waitForExistence(timeout: 5))
        let editor = app.textViews["Server Configuration (JSON)"].firstMatch.exists
            ? app.textViews["Server Configuration (JSON)"].firstMatch
            : app.textFields["Server Configuration (JSON)"].firstMatch
        XCTAssertTrue((editor.value as? String)?.contains(#""APIFY_TOKEN": "__chro_hidden__""#) == true)
        let save = app.buttons["Save"].firstMatch
        replaceEditorText(editor, with: Self.claudeConfig(token: "prefix-__chro_hidden__"))
        let refusal = #"MCP server "actors-mcp-server" holds a hidden value that no longer matches the computer's configuration; edit hidden values on the computer, or replace the whole value"#
        XCTAssertTrue(element(refusal).waitForExistence(timeout: 3))
        XCTAssertFalse(save.isEnabled)
        // Reloading brings the hidden value back as the computer sent it.
        button("Reload").tap()
        XCTAssertFalse(element(refusal).waitForExistence(timeout: 2))
        XCTAssertTrue((editor.value as? String)?.contains(#""APIFY_TOKEN": "__chro_hidden__""#) == true)
    }

    // MARK: - Agents

    private func openAgents(_ arguments: [String] = []) {
        app.terminate()
        app.launchArguments += arguments
        app.launch()
        openPane("Agents")
    }

    private func row(_ agent: String) -> XCUIElement { app.otherElements["agent:\(agent)"].firstMatch }

    private func rowButton(_ agent: String, _ label: String) -> XCUIElement { SettledElement.wait(row(agent).buttons[label].firstMatch) }

    private var questions: XCUIElement { row("CLAUDE_CODE").switches["Ask questions"].firstMatch }

    /// Waits for `element` to report `value`.
    private func expect(_ element: XCUIElement, value: String, _ message: String = "", line: UInt = #line) {
        let matched = expectation(for: NSPredicate(format: "value == %@", value), evaluatedWith: element)
        XCTAssertEqual(XCTWaiter.wait(for: [matched], timeout: 5), .completed, message, line: line)
    }

    func testAgentsListsInstalledAgents() {
        openPane("Agents")
        XCTAssertTrue(row("CLAUDE_CODE").waitForExistence(timeout: 5))
        XCTAssertTrue(element("3 detected").exists)
        XCTAssertTrue(row("CODEX").exists)
        XCTAssertTrue(row("PI").exists)
        XCTAssertFalse(element("Not detected").exists)
        // The separate picker, the launch arguments and the pi credentials are not on the phone.
        XCTAssertFalse(app.buttons["Default Agent"].exists)
        rowButton("CODEX", "Show launch settings").tap()
        XCTAssertTrue(element("Executable").waitForExistence(timeout: 3))
        XCTAssertFalse(element("Arguments").exists)
        XCTAssertFalse(row("CODEX").switches["Ask questions"].exists)
        app.swipeUp()
        XCTAssertTrue(element("Shell command").waitForExistence(timeout: 3))
        XCTAssertFalse(element("pi Credentials").exists)
    }

    func testAgentsDisclosureShowsTheExecutable() {
        openPane("Agents")
        XCTAssertFalse(element("Executable").exists)
        rowButton("CLAUDE_CODE", "Show launch settings").tap()
        XCTAssertTrue(element("/Users/me/.local/bin/claude").waitForExistence(timeout: 3))
        XCTAssertTrue(element("2.1.323 (Claude Code)").exists)
        XCTAssertTrue(element("Claude confirms with multiple-choice questions. The run waits until you answer.").exists)
        rowButton("CLAUDE_CODE", "Hide launch settings").tap()
        XCTAssertFalse(element("Executable").waitForExistence(timeout: 1))
    }

    func testAgentsDefaultIsSetOnItsRow() {
        openPane("Agents")
        XCTAssertTrue(rowButton("CLAUDE_CODE", "Default").waitForExistence(timeout: 5))
        rowButton("CODEX", "Set default").tap()
        XCTAssertTrue(rowButton("CODEX", "Default").waitForExistence(timeout: 3))
        XCTAssertTrue(rowButton("CLAUDE_CODE", "Set default").exists)
    }

    func testAgentsRefusedDefaultKeepsTheOldOne() {
        openAgents(["-ChroAgents", "refusing"])
        XCTAssertTrue(rowButton("CLAUDE_CODE", "Default").waitForExistence(timeout: 5))
        rowButton("CODEX", "Set default").tap()
        XCTAssertTrue(element("Unable to load the agent profile.").waitForExistence(timeout: 3))
        XCTAssertTrue(element("Failed to update the agent profile.").exists)
        XCTAssertTrue(rowButton("CLAUDE_CODE", "Default").exists)
        XCTAssertTrue(rowButton("CODEX", "Set default").isEnabled)
    }

    func testAgentsQuestionSwitchIsKeptAndOpensItsRow() {
        openPane("Agents")
        rowButton("CLAUDE_CODE", "Show launch settings").tap()
        XCTAssertTrue(questions.waitForExistence(timeout: 3))
        expect(questions, value: "1")
        questions.tap()
        expect(questions, value: "0")
        Thread.sleep(forTimeInterval: 0.6)
        XCTAssertEqual(questions.value as? String, "0")
        // A row that differs from the defaults starts open.
        button("Back").tap()
        openPane("Agents")
        XCTAssertTrue(questions.waitForExistence(timeout: 5))
        expect(questions, value: "0")
        // Turning it back on leaves the row open.
        questions.tap()
        expect(questions, value: "1")
        XCTAssertTrue(rowButton("CLAUDE_CODE", "Hide launch settings").exists)
    }

    func testAgentsRefusedQuestionSwitchIsReverted() {
        openAgents(["-ChroAgents", "refusing"])
        rowButton("CLAUDE_CODE", "Show launch settings").tap()
        XCTAssertTrue(questions.waitForExistence(timeout: 3))
        questions.tap()
        XCTAssertTrue(element("Turn questions on or off with the Ask questions switch above.").waitForExistence(timeout: 3))
        expect(questions, value: "1")
    }

    func testAgentsLostAnswersShowWhatTheComputerSaved() {
        openAgents(["-ChroLoseAnswers"])
        XCTAssertTrue(rowButton("CLAUDE_CODE", "Default").waitForExistence(timeout: 5))
        rowButton("CODEX", "Set default").tap()
        XCTAssertTrue(rowButton("CODEX", "Default").waitForExistence(timeout: 3))
        XCTAssertFalse(element("Unable to load the agent profile.").exists)
        rowButton("CLAUDE_CODE", "Show launch settings").tap()
        XCTAssertTrue(questions.waitForExistence(timeout: 3))
        questions.tap()
        Thread.sleep(forTimeInterval: 1.5)
        XCTAssertEqual(questions.value as? String, "0")
        XCTAssertFalse(element("Could not save the arguments.").exists)
    }

    func testAgentsOnAnOlderServerHaveNoQuestionSwitch() {
        openAgents(["-ChroAgents", "older-host"])
        rowButton("CLAUDE_CODE", "Show launch settings").tap()
        XCTAssertTrue(element("Executable").waitForExistence(timeout: 3))
        XCTAssertFalse(questions.exists)
        rowButton("CODEX", "Set default").tap()
        XCTAssertTrue(rowButton("CODEX", "Default").waitForExistence(timeout: 3))
    }

    func testAgentsNotDetectedAreListedApart() {
        openAgents(["-ChroAgents", "missing"])
        XCTAssertTrue(element("Not detected").waitForExistence(timeout: 5))
        XCTAssertTrue(element("2 detected").exists)
        XCTAssertTrue(row("PI").buttons["Install guide"].exists)
        XCTAssertFalse(row("PI").buttons["Set default"].exists)
        XCTAssertFalse(row("PI").buttons["Show launch settings"].exists)
        XCTAssertTrue(row("CODEX").buttons["Docs"].exists)
    }

    func testAgentsThatCannotBeReadSayWhy() {
        openAgents(["-ChroAgents", "unreadable"])
        XCTAssertTrue(element("Unable to read agent CLI status.").waitForExistence(timeout: 5))
        XCTAssertTrue(element("Unable to load the agent profile.").exists)
        XCTAssertTrue(element("Could not load launch arguments. Saved values may be missing below.").exists)
        XCTAssertTrue(button("Refresh").isEnabled)
        XCTAssertTrue(element("Shell command").exists)
    }

    func testAgentsShowTheProbeRunning() {
        openAgents(["-ChroAgents", "probing"])
        XCTAssertTrue(element("Probing agent CLIs...").waitForExistence(timeout: 5))
        XCTAssertFalse(button("Refresh").isEnabled)
        XCTAssertFalse(element("0 detected").exists)
    }

    /// Every control of a row keeps a 44pt hit area.
    func testAgentsControlsKeepTheirHitArea() {
        openPane("Agents")
        for label in ["Default", "Docs", "Show launch settings"] {
            let frame = rowButton("CLAUDE_CODE", label).frame
            XCTAssertGreaterThanOrEqual(frame.height, 44, label)
            XCTAssertGreaterThanOrEqual(frame.width, 44, label)
        }
    }
}
