import XCTest

/// Dictation into both composers on the fixture services. The simulator has
/// no microphone to script, so `-ChroAudioInput` plays a recording (made with
/// `say`) through the same recognizer pipeline. It has no working on-device
/// recognizer either (no `SpeechTranscriber`; the older recognizer's
/// on-device model fails to load), so these runs hear through Apple's speech
/// service (`-ChroRecognizeOnServer`) and need the network. Screenshots go
/// to `TEST_RUNNER_CHRO_SHOTS` when set.
@MainActor
final class DictationUITests: XCTestCase {
    private var app: XCUIApplication!

    override func setUp() async throws { continueAfterFailure = false }

    private static func audio(_ name: String) -> String {
        let bundle = Bundle(for: DictationUITests.self)
        let url = ["aiff", "wav"].lazy.compactMap { bundle.url(forResource: name, withExtension: $0) }.first
        return url?.path ?? "missing-\(name)"
    }

    private func launch(_ screen: [String], audio: String, language: String, _ extra: [String] = []) {
        app = XCUIApplication()
        app.launchArguments = ["-ChroFixture", "standard", "-ChroAudioInput", Self.audio(audio), "-ChroRecognizeOnServer",
                               "-chro:dictation-language", language, "-chro.appearance.theme", "light"] + screen + extra
        app.launch()
    }

    private func shot(_ name: String) {
        guard let dir = ProcessInfo.processInfo.environment["CHRO_SHOTS"] else { return }
        Thread.sleep(forTimeInterval: 0.4)
        try? XCUIScreen.main.screenshot().pngRepresentation.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
    }

    private func button(_ label: String) -> XCUIElement { SettledElement.wait(app.buttons[label].firstMatch) }

    private var message: XCUIElement { app.textViews["Message"].exists ? app.textViews["Message"] : app.textFields["Message"] }

    /// The composer's microphone (the keyboard has a "Dictate" key too).
    private var microphone: XCUIElement { SettledElement.wait(app.buttons["composer-dictate"].firstMatch) }

    private var liveWords: XCUIElement { app.descendants(matching: .any)["dictation-live-words"].firstMatch }

    private var notice: XCUIElement { app.descendants(matching: .any)["dictation-notice"].firstMatch }

    private func containing(_ fragment: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", fragment)).firstMatch
    }

    /// Answers the system's permission alert, if one is up.
    private func allowSystemAlert() {
        let springboard = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        for label in ["Allow", "OK"] where springboard.buttons[label].waitForExistence(timeout: 2) {
            springboard.buttons[label].tap()
            return
        }
    }

    /// Starts dictating; downloads the language's speech model first if the phone has none.
    private func startDictating() throws {
        XCTAssertTrue(microphone.waitForExistence(timeout: 10), "the microphone is offered")
        microphone.tap()
        allowSystemAlert()
        if app.buttons["Download"].waitForExistence(timeout: 2) {
            app.buttons["Download"].tap()
            XCTAssertTrue(containing("Ready to dictate").waitForExistence(timeout: 600), "the speech model downloads")
            microphone.tap()
        }
        let recorder = app.buttons["Cancel dictation"].firstMatch
        if !recorder.waitForExistence(timeout: 10) { try skipWithoutRecognizer() }
        XCTAssertTrue(recorder.exists, "the recorder replaces the controls")
    }

    private func waitForValue(_ element: XCUIElement, containing fragment: String, timeout: TimeInterval) -> Bool {
        let predicate = NSPredicate(format: "value CONTAINS[c] %@", fragment)
        return XCTWaiter().wait(for: [expectation(for: predicate, evaluatedWith: element)], timeout: timeout) == .completed
    }

    /// Where the simulator has no recognizer that runs (the iOS 26 simulator: no
    /// `SpeechTranscriber`, and the older recognizer fails to load its model),
    /// listening stops at once with the reason; the test cannot go further there.
    private func skipWithoutRecognizer() throws {
        let stopped = containing("Dictation stopped:")
        guard stopped.exists else { return }
        shot("recognizer-unavailable")
        throw XCTSkip("No recognizer runs here: \(stopped.label)")
    }

    /// Waits for the words heard so far to show `fragment`.
    private func waitForWords(_ fragment: String) throws {
        let deadline = Date().addingTimeInterval(30)
        while Date() < deadline {
            if let value = liveWords.value as? String, value.localizedCaseInsensitiveContains(fragment) { return }
            try skipWithoutRecognizer()
            Thread.sleep(forTimeInterval: 0.25)
        }
        XCTFail("the words show while speaking: \(fragment)")
    }

    func testDictatesIntoTheNewSessionComposer() throws {
        launch(["-ChroScreen", "home"], audio: "dictation-english", language: "en_US")
        message.tap()
        message.typeText("Then")
        try startDictating()
        try waitForWords("dark mode")
        shot("home-dictating")
        XCTAssertFalse(app.buttons["Add context"].exists, "the recorder takes the controls' place")
        button("Insert text").tap()
        XCTAssertTrue(waitForValue(message, containing: "Then open the settings page", timeout: 15) ||
                      waitForValue(message, containing: "Then Open the settings page", timeout: 1), "inserted after a space")
        XCTAssertTrue(microphone.waitForExistence(timeout: 3), "the controls come back")
        XCTAssertTrue(button("Add context").exists)
        XCTAssertFalse(liveWords.exists)
        shot("home-inserted")
    }

    func testDictatesJapaneseIntoTheSessionComposerAndSends() throws {
        launch(["-ChroScreen", "session", "-ChroFocus", "4a53c7f9-sum"], audio: "dictation-japanese", language: "ja_JP")
        XCTAssertTrue(containing("num_turns").waitForExistence(timeout: 10))
        XCTAssertFalse(button("Cmd or Ctrl + Enter to send").isEnabled, "nothing to send yet")
        try startDictating()
        try waitForWords("ダークモード")
        shot("session-dictating")
        XCTAssertTrue(button("Cmd or Ctrl + Enter to send").isEnabled, "what is being said can be sent")
        button("Cmd or Ctrl + Enter to send").tap()
        XCTAssertTrue(containing("ダークモードの切り替え").waitForExistence(timeout: 15), "the words were sent")
        XCTAssertTrue(button("Stop").waitForExistence(timeout: 5), "the session runs")
        XCTAssertFalse(button("Cancel dictation").exists, "sending finished the dictation")
        shot("session-sent")
    }

    func testInsertsNothingHeardFromSilence() throws {
        launch(["-ChroScreen", "home"], audio: "dictation-room-noise", language: "ja_JP")
        try startDictating()
        // The room noise plays for 3 s; recognizers read it as "。" or "Thank you.".
        Thread.sleep(forTimeInterval: 4)
        try skipWithoutRecognizer()
        XCTAssertFalse(liveWords.exists, "noise shows no words")
        button("Insert text").tap()
        XCTAssertTrue(containing("No speech was heard").waitForExistence(timeout: 15))
        XCTAssertEqual((message.value as? String) ?? "", "", "nothing was inserted")
        shot("home-silence")
        button("Dismiss").tap()
        XCTAssertFalse(notice.waitForExistence(timeout: 1))
    }

    func testCancellingDropsTheWords() throws {
        launch(["-ChroScreen", "home"], audio: "dictation-english", language: "en_US")
        try startDictating()
        try waitForWords("settings")
        button("Cancel dictation").tap()
        XCTAssertTrue(microphone.waitForExistence(timeout: 3))
        XCTAssertEqual((message.value as? String) ?? "", "")
    }

    func testMicrophoneOffLeadsToSettings() {
        launch(["-ChroScreen", "home"], audio: "dictation-english", language: "en_US", ["-ChroDictationPermission", "microphone"])
        XCTAssertTrue(microphone.waitForExistence(timeout: 10))
        microphone.tap()
        XCTAssertTrue(containing("Microphone access is off for Chro").waitForExistence(timeout: 5))
        XCTAssertTrue(button("Open Settings").exists)
        XCTAssertFalse(app.buttons["Cancel dictation"].exists, "nothing is recording")
        shot("home-microphone-off")
    }

    func testSettingsChoosesTheSpokenLanguage() {
        app = XCUIApplication()
        app.launchArguments = ["-ChroFixture", "standard", "-ChroScreen", "settings", "-ChroSettingsPane", "general", "-chro.appearance.theme", "light"]
        app.launch()
        XCTAssertTrue(containing("Dictation").waitForExistence(timeout: 10))
        let select = button("Spoken language")
        XCTAssertTrue(select.waitForExistence(timeout: 5))
        shot("settings-dictation")
        select.tap()
        XCTAssertTrue(containing("Automatic (").waitForExistence(timeout: 5), "automatic names the language it picks")
        shot("settings-dictation-languages")
        let japanese = app.buttons["Japanese (Japan)"].firstMatch
        for _ in 0..<12 where !(japanese.exists && japanese.isHittable) {
            app.scrollViews.firstMatch.swipeUp(velocity: .slow)
        }
        japanese.tap()
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "label == %@ AND value == %@", "Spoken language", "Japanese (Japan)")).firstMatch.waitForExistence(timeout: 5), "the chosen language shows")
        shot("settings-dictation-japanese")
    }
}
