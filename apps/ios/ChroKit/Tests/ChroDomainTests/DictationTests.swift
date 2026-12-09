import ChroDomain
import Foundation
import Testing

/// dictation-store.ts on the phone: one microphone, one dictation, owned by
/// the composer it was started from.
@MainActor @Suite struct DictationTests {
    /// A draft the words go into, as a composer takes them.
    @MainActor final class Draft {
        var text = ""
        func insert(_ words: String) { text = TranscriptText.insert(words, into: text, replacing: nil).text }
    }

    private let engine = FakeSpeechEngine()
    private let defaults = UserDefaults(suiteName: "dictation-tests-\(UUID().uuidString)")!

    private func dictation(preferred: [String] = ["ja-JP", "en-US"]) -> Dictation {
        Dictation(engine: engine, defaults: defaults, preferredLanguages: { preferred }, now: { Date(timeIntervalSince1970: 100) })
    }

    /// Lets the tasks started by the test run until `condition` holds.
    private func until(_ condition: () -> Bool) async {
        for _ in 0..<1000 where !condition() { await Task.yield() }
    }

    @Test func putsWhatWasSaidIntoTheComposerItWasStartedFrom() async {
        let dictation = dictation()
        let draft = Draft()
        await dictation.toggle("a", deliver: draft.insert)
        #expect(dictation.phase == .recording(target: "a", startedAt: Date(timeIntervalSince1970: 100), place: .onDevice))
        #expect(engine.startedLanguages == ["ja_JP"])
        await dictation.toggle("a", deliver: draft.insert)
        #expect(dictation.phase == .idle)
        #expect(draft.text == "こんにちは。")
        #expect(dictation.notice == nil)
    }

    @Test func showsTheWordsWhileSpeaking() async {
        let dictation = dictation()
        await dictation.toggle("a", deliver: { _ in })
        engine.send(.audio(levels: [0.2, 0.6], heardSpeech: true))
        engine.send(.words(final: ["First part."], volatile: "and the"))
        #expect(dictation.liveText == "First part. and the")
        #expect(dictation.levels.suffix(2) == [0.2, 0.6])
        await dictation.cancel()
        #expect(dictation.liveText == "")
        #expect(dictation.levels.allSatisfy { $0 == 0 })
    }

    @Test func showsNoWordsBeforeSpeechIsHeard() async {
        let dictation = dictation()
        await dictation.toggle("a", deliver: { _ in })
        engine.send(.audio(levels: [0], heardSpeech: false))
        engine.send(.words(final: [], volatile: "。"))
        #expect(dictation.liveText == "")
    }

    @Test func insertsNothingRecognizedFromSilence() async {
        let dictation = dictation()
        let draft = Draft()
        engine.ending = SpeechEnding(pieces: ["。"], heardSpeech: false)
        await dictation.toggle("a", deliver: draft.insert)
        #expect(await dictation.finish())
        #expect(draft.text == "")
        #expect(dictation.notice == DictationNoticeState(target: "a", notice: .silent))
    }

    @Test func saysSoWhenNothingWasHeard() async {
        let dictation = dictation()
        let draft = Draft()
        engine.ending = SpeechEnding(pieces: [], heardSpeech: true)
        await dictation.toggle("a", deliver: draft.insert)
        await dictation.finish()
        #expect(dictation.notice?.notice == .silent)
        #expect(draft.text == "")
    }

    @Test func keepsWhatCouldBeReadWhenAPartCouldNot() async {
        let dictation = dictation()
        let draft = Draft()
        engine.ending = SpeechEnding(pieces: ["読めた。"], heardSpeech: true, error: "The recognizer stopped")
        await dictation.toggle("a", deliver: draft.insert)
        #expect(await dictation.finish() == false)
        #expect(draft.text == "読めた。")
        #expect(dictation.notice?.notice == .failed("The recognizer stopped"))
    }

    @Test func namesThePermissionThatIsOff() async {
        let dictation = dictation()
        engine.startOutcome = .blocked(.speechRecognition)
        await dictation.toggle("a", deliver: { _ in })
        #expect(dictation.phase == .idle)
        #expect(dictation.notice == DictationNoticeState(target: "a", notice: .blocked(.speechRecognition)))
    }

    @Test func offersTheModelInsteadOfListeningWhenItIsNotThere() async {
        let dictation = dictation()
        engine.statuses["ja_JP"] = SpeechLanguageStatus(place: .onDevice, model: .absent)
        await dictation.toggle("a", deliver: { _ in })
        #expect(engine.startedLanguages.isEmpty)
        #expect(dictation.notice?.notice == .model)
        #expect(dictation.phase == .idle)
    }

    @Test func downloadsTheModelWithItsProgress() async {
        let dictation = dictation()
        engine.statuses["ja_JP"] = SpeechLanguageStatus(place: .onDevice, model: .absent)
        await dictation.load()
        engine.downloadSteps = [.downloading(0.5), .ready]
        await dictation.downloadModel()
        #expect(engine.downloadSeen == [.downloading(0.5), .ready])
        #expect(dictation.status?.model == .ready)
    }

    @Test func aFailedDownloadSaysWhy() async {
        let dictation = dictation()
        engine.statuses["ja_JP"] = SpeechLanguageStatus(place: .onDevice, model: .absent)
        await dictation.load()
        engine.downloadSteps = [.downloading(0.1), .failed("No network")]
        await dictation.downloadModel()
        #expect(dictation.status?.model == .failed("No network"))
    }

    @Test func aModelMissingAtStartIsOffered() async {
        let dictation = dictation()
        engine.startOutcome = .modelMissing
        await dictation.toggle("a", deliver: { _ in })
        #expect(dictation.notice?.notice == .model)
        #expect(dictation.status?.model == .absent)
    }

    @Test func reportsAStartThatFailed() async {
        let dictation = dictation()
        engine.startOutcome = .unavailable("The microphone is in use")
        await dictation.toggle("a", deliver: { _ in })
        #expect(dictation.phase == .idle)
        #expect(dictation.notice?.notice == .failed("The microphone is in use"))
    }

    @Test func doesNothingWhereDictationIsNotSupported() async {
        let dictation = dictation()
        engine.languages = []
        await dictation.load()
        #expect(!dictation.isSupported)
        await dictation.toggle("a", deliver: { _ in })
        #expect(dictation.phase == .idle)
        #expect(dictation.notice == nil)
        #expect(engine.startedLanguages.isEmpty)
    }

    @Test func asksForALanguageWhenNoneOfThePhonesIsRead() async {
        let dictation = dictation(preferred: ["de-DE"])
        await dictation.toggle("a", deliver: { _ in })
        #expect(dictation.notice?.notice == .noLanguage)
        #expect(engine.startedLanguages.isEmpty)
    }

    @Test func listensForTheChosenLanguageAndRemembersIt() async {
        let first = dictation()
        await first.load()
        first.choose(language: "en_US")
        #expect(first.chosenLanguage == "en_US")
        #expect(first.language == "en_US")
        let again = dictation()
        await again.toggle("a", deliver: { _ in })
        #expect(engine.startedLanguages == ["en_US"])
        again.choose(language: nil)
        #expect(again.language == "ja_JP")
    }

    @Test func dropsTheWordsWhenCancelledWhileTheyAreBeingRead() async {
        let dictation = dictation()
        let draft = Draft()
        engine.holdsFinish = true
        await dictation.toggle("a", deliver: draft.insert)
        async let finished = dictation.finish()
        await until { engine.finishes == 1 }
        #expect(dictation.phase == .finishing(target: "a", startedAt: Date(timeIntervalSince1970: 100)))
        await dictation.cancel()
        engine.releaseFinish()
        #expect(await finished == false)
        #expect(draft.text == "")
    }

    @Test func stopsTheMicrophoneWhenCancelledBeforeItStarted() async {
        let dictation = dictation()
        await dictation.load()
        engine.holdsStart = true
        async let started: Void = dictation.toggle("a", deliver: { _ in })
        await until { engine.startsAsked == 1 }
        #expect(dictation.phase == .starting(target: "a"))
        await dictation.cancel()
        engine.releaseStart()
        await started
        #expect(dictation.phase == .idle)
        #expect(engine.cancels == 2)
    }

    @Test func finishesOnceHoweverOftenItIsAsked() async {
        let dictation = dictation()
        let draft = Draft()
        await dictation.toggle("a", deliver: draft.insert)
        async let one = dictation.finish()
        async let two = dictation.finish()
        _ = await (one, two)
        #expect(engine.finishes == 1)
        #expect(draft.text == "こんにちは。")
    }

    @Test func anInterruptionKeepsWhatWasSaid() async {
        let dictation = dictation()
        let draft = Draft()
        await dictation.toggle("a", deliver: draft.insert)
        engine.send(.interrupted)
        await dictation.settled()
        #expect(dictation.phase == .idle)
        #expect(draft.text == "こんにちは。")
    }

    @Test func aSecondComposerFinishesTheFirstsDictation() async {
        let dictation = dictation()
        let first = Draft(), second = Draft()
        await dictation.toggle("a", deliver: first.insert)
        await dictation.toggle("b", deliver: second.insert)
        #expect(dictation.phase == .idle)
        #expect(first.text == "こんにちは。")
        #expect(second.text == "")
    }

    @Test func sendingWaitsForTheWordsOfThatComposerOnly() async {
        let dictation = dictation()
        let draft = Draft()
        await dictation.toggle("a", deliver: draft.insert)
        #expect(await dictation.settle("b"))
        #expect(dictation.phase.target == "a")
        #expect(await dictation.settle("a"))
        #expect(draft.text == "こんにちは。")
    }

    @Test func holdsTheMessageBackWhenTheWordsCouldNotBeRead() async {
        let dictation = dictation()
        engine.ending = SpeechEnding(pieces: [], heardSpeech: true, error: "failed")
        await dictation.toggle("a", deliver: { _ in })
        #expect(await dictation.settle("a") == false)
    }

    @Test func aComposerThatGoesAwayEndsItsRecordingIntoItsDraft() async {
        let dictation = dictation()
        let draft = Draft()
        dictation.composerAppeared("a")
        await dictation.toggle("a", deliver: draft.insert)
        await dictation.composerLeft("a")
        #expect(dictation.phase == .idle)
        #expect(draft.text == "こんにちは。")
    }

    @Test func goesOnRecordingWhenTheComposerReappearsAtOnce() async {
        let dictation = dictation()
        dictation.composerAppeared("a")
        await dictation.toggle("a", deliver: { _ in })
        dictation.composerAppeared("a")
        await dictation.composerLeft("a")
        #expect(dictation.phase.target == "a")
    }

    @Test func aNoticeBelongsToItsComposerAndCanBeDismissed() async {
        let dictation = dictation()
        engine.startOutcome = .blocked(.microphone)
        await dictation.toggle("a", deliver: { _ in })
        dictation.dismissNotice("b")
        #expect(dictation.notice != nil)
        dictation.dismissNotice("a")
        #expect(dictation.notice == nil)
    }

    @Test func aNewStartClearsTheLastNotice() async {
        let dictation = dictation()
        engine.ending = SpeechEnding(pieces: [], heardSpeech: false)
        await dictation.toggle("a", deliver: { _ in })
        await dictation.finish()
        #expect(dictation.notice?.notice == .silent)
        await dictation.toggle("a", deliver: { _ in })
        #expect(dictation.notice == nil)
    }

    @Test func eventsAfterTheEndAreIgnored() async {
        let dictation = dictation()
        await dictation.toggle("a", deliver: { _ in })
        await dictation.finish()
        engine.send(.words(final: ["late"], volatile: ""))
        #expect(dictation.liveText == "")
    }

    @Test func reportsWhereSpeechIsRecognized() async {
        let dictation = dictation()
        engine.statuses["ja_JP"] = SpeechLanguageStatus(place: .server, model: .ready)
        engine.startPlace = .server
        await dictation.toggle("a", deliver: { _ in })
        #expect(dictation.phase == .recording(target: "a", startedAt: Date(timeIntervalSince1970: 100), place: .server))
        #expect(dictation.status?.place == .server)
    }
}

/// The recognizer, answering as told.
@MainActor final class FakeSpeechEngine: SpeechEngine {
    var languages = ["en_US", "ja_JP", "fr_FR"]
    var statuses: [String: SpeechLanguageStatus] = [:]
    var startOutcome = SpeechStart.started(.onDevice)
    var startPlace = SpeechRecognitionPlace.onDevice
    var ending = SpeechEnding(pieces: ["こんにちは。"], heardSpeech: true)
    var downloadSteps: [SpeechModel] = [.ready]
    private(set) var downloadSeen: [SpeechModel] = []
    private(set) var startedLanguages: [String] = []
    private(set) var finishes = 0
    private(set) var startsAsked = 0
    private(set) var cancels = 0
    var holdsStart = false
    var holdsFinish = false
    private var startReleased = false
    private var finishReleased = false
    private var startGate: CheckedContinuation<Void, Never>?
    private var finishGate: CheckedContinuation<Void, Never>?
    private var events: (@MainActor (SpeechEvent) -> Void)?

    func supportedLanguages() async -> [String] { languages }

    func status(of language: String) async -> SpeechLanguageStatus {
        statuses[language] ?? SpeechLanguageStatus(place: startPlace, model: .ready)
    }

    func download(_ language: String, progress: @escaping @MainActor (SpeechModel) -> Void) async -> SpeechModel {
        for step in downloadSteps {
            downloadSeen.append(step)
            progress(step)
        }
        if downloadSteps.last == .ready { statuses[language] = SpeechLanguageStatus(place: .onDevice, model: .ready) }
        return downloadSteps.last ?? .absent
    }

    func start(language: String, events: @escaping @MainActor (SpeechEvent) -> Void) async -> SpeechStart {
        startsAsked += 1
        if holdsStart, !startReleased { await withCheckedContinuation { startGate = $0 } }
        if case .started = startOutcome {
            startedLanguages.append(language)
            self.events = events
            return .started(startPlace)
        }
        return startOutcome
    }

    func finish() async -> SpeechEnding {
        finishes += 1
        if holdsFinish, !finishReleased { await withCheckedContinuation { finishGate = $0 } }
        return ending
    }

    func cancel() async {
        cancels += 1
    }

    func send(_ event: SpeechEvent) { events?(event) }

    func releaseStart() {
        startReleased = true
        startGate?.resume()
        startGate = nil
    }

    func releaseFinish() {
        finishReleased = true
        finishGate?.resume()
        finishGate = nil
    }
}
