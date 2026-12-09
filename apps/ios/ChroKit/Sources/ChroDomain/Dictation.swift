import Foundation
import Observation

// Dictation into a composer (the desktop's dictation-store.ts). Recognition
// runs on the phone; `SpeechEngine` is the recognizer and its audio, so the
// rules here run the same against the real one, a file fed through it, or a
// test's.

/// Where a language's speech is turned into text.
public enum SpeechRecognitionPlace: Equatable, Sendable {
    case onDevice
    /// The system's recognition service: the audio leaves the phone.
    case server
}

/// The on-device speech model of a language.
public enum SpeechModel: Equatable, Sendable {
    case ready
    /// Not on the phone yet; it can be downloaded.
    case absent
    /// Downloading, `0...1` done.
    case downloading(Double)
    case failed(String)
}

/// How a language can be dictated on this phone.
public struct SpeechLanguageStatus: Equatable, Sendable {
    public var place: SpeechRecognitionPlace
    public var model: SpeechModel
    /// The model is one the app downloads (the system's recognizer on iOS 26);
    /// false where the system manages it.
    public var isDownloadable: Bool

    public init(place: SpeechRecognitionPlace, model: SpeechModel, isDownloadable: Bool = true) {
        self.place = place
        self.model = model
        self.isDownloadable = isDownloadable
    }
}

/// A permission dictation needs.
public enum DictationPermission: Equatable, Sendable {
    case microphone
    case speechRecognition
}

/// What came of asking the engine to listen.
public enum SpeechStart: Equatable, Sendable {
    case started(SpeechRecognitionPlace)
    case blocked(DictationPermission)
    /// The language's model went missing since its status was read.
    case modelMissing
    case unavailable(String)
}

/// What the engine reports while listening.
public enum SpeechEvent: Equatable, Sendable {
    /// Levels for the waveform, and whether speech was heard so far.
    case audio(levels: [Float], heardSpeech: Bool)
    /// The words so far: settled pieces, and the guess at what is being said.
    case words(final: [String], volatile: String)
    /// Listening had to stop (a call, another app took the audio, the app
    /// went to the background, the input device went away).
    case interrupted
}

/// What was said, once listening stopped.
public struct SpeechEnding: Equatable, Sendable {
    public var pieces: [String]
    /// Whether the audio had speech in it at all (`SpeechMeter`).
    public var heardSpeech: Bool
    /// Why recognition stopped early; the pieces read before it still count.
    public var error: String?

    public init(pieces: [String], heardSpeech: Bool, error: String? = nil) {
        self.pieces = pieces
        self.heardSpeech = heardSpeech
        self.error = error
    }
}

/// The recognizer with its audio input. There is one microphone, so at most
/// one recording at a time.
@MainActor public protocol SpeechEngine: AnyObject {
    /// The recognizer's identifiers (`en_US`) of the languages it reads; empty
    /// where the phone cannot dictate.
    func supportedLanguages() async -> [String]
    func status(of language: String) async -> SpeechLanguageStatus
    /// Downloads the language's model, reporting its progress; returns how it
    /// ended. Cancelling the task stops it.
    func download(_ language: String, progress: @escaping @MainActor (SpeechModel) -> Void) async -> SpeechModel
    /// Starts listening; `events` is called on the main actor until `finish`
    /// or `cancel`.
    func start(language: String, events: @escaping @MainActor (SpeechEvent) -> Void) async -> SpeechStart
    /// Stops listening and returns what was said.
    func finish() async -> SpeechEnding
    /// Stops listening and drops what was said.
    func cancel() async
}

public enum DictationPhase: Equatable, Sendable {
    case idle
    /// Asked the engine to listen (it may be showing a permission alert).
    case starting(target: String)
    case recording(target: String, startedAt: Date, place: SpeechRecognitionPlace)
    /// Stopped listening; the last words are being read.
    case finishing(target: String, startedAt: Date)

    /// The composer the dictation belongs to.
    public var target: String? {
        switch self {
        case .idle: nil
        case .starting(let target), .recording(let target, _, _), .finishing(let target, _): target
        }
    }

    public var isFinishing: Bool {
        if case .finishing = self { true } else { false }
    }
}

/// What a composer's microphone has to say, shown in that composer.
public enum DictationNotice: Equatable, Sendable {
    /// The language's model has to be downloaded first.
    case model
    case blocked(DictationPermission)
    /// Nothing was said, or only silence and noise were heard.
    case silent
    case failed(String)
    /// None of the phone's languages is one the recognizer reads.
    case noLanguage
}

public struct DictationNoticeState: Equatable, Sendable {
    public let target: String
    public let notice: DictationNotice

    public init(target: String, notice: DictationNotice) {
        self.target = target
        self.notice = notice
    }
}

/// The phone's dictation: which composer it belongs to, what is heard, and
/// what stands in the way.
@MainActor @Observable
public final class Dictation {
    /// Where the language chosen in Settings is kept, on this phone only.
    public static let languageKey = "chro:dictation-language"
    /// Levels the waveform keeps, newest last.
    public static let levelHistory = 160

    public private(set) var phase = DictationPhase.idle
    public private(set) var notice: DictationNoticeState?
    /// The words heard so far while recording; empty until speech is heard.
    public private(set) var liveText = ""
    /// Recent levels (0...1) for the waveform, newest last.
    public private(set) var levels = Array(repeating: Float(0), count: Dictation.levelHistory)
    /// The languages the recognizer reads; nil until loaded.
    public private(set) var languages: [String]?
    /// How the language to listen for can be dictated; nil until loaded.
    public private(set) var status: SpeechLanguageStatus?
    /// The language chosen in Settings; nil is automatic.
    public private(set) var chosenLanguage: String?

    @ObservationIgnored private let engine: SpeechEngine
    @ObservationIgnored private let defaults: UserDefaults
    @ObservationIgnored private let preferredLanguages: () -> [String]
    @ObservationIgnored private let now: () -> Date
    @ObservationIgnored private var deliver: (@MainActor (String) -> Void)?
    /// Counts recordings, so a late event of an earlier one is ignored.
    @ObservationIgnored private var recording = 0
    @ObservationIgnored private var heardSpeech = false
    @ObservationIgnored private var finishing: Task<Bool, Never>?
    @ObservationIgnored private var interruption: Task<Void, Never>?
    @ObservationIgnored private var downloading: Task<Void, Never>?
    @ObservationIgnored private var loading: Task<Void, Never>?
    @ObservationIgnored private var composers: [String: Int] = [:]

    public init(engine: SpeechEngine, defaults: UserDefaults = .standard,
                preferredLanguages: @escaping () -> [String] = { Locale.preferredLanguages }, now: @escaping () -> Date = Date.init) {
        self.engine = engine
        self.defaults = defaults
        self.preferredLanguages = preferredLanguages
        self.now = now
        chosenLanguage = defaults.string(forKey: Self.languageKey)
    }

    /// Whether this phone can dictate (known once loaded).
    public var isSupported: Bool { !(languages ?? []).isEmpty }

    /// The language a dictation listens for now.
    public var language: String? {
        languages.flatMap { DictationLanguage.resolve(chosen: chosenLanguage, preferred: preferredLanguages(), supported: $0) }
    }

    /// The language automatic picks, whatever is chosen.
    public var automaticLanguage: String? {
        languages.flatMap { DictationLanguage.resolve(chosen: nil, preferred: preferredLanguages(), supported: $0) }
    }

    /// Reads the languages and the status of the one to listen for.
    public func load() async {
        if let loading { return await loading.value }
        let task = Task {
            if languages == nil { languages = await engine.supportedLanguages() }
            await refreshStatus()
        }
        loading = task
        await task.value
        loading = nil
    }

    /// Chooses the language to listen for; nil is automatic.
    public func choose(language: String?) {
        chosenLanguage = language
        if let language { defaults.set(language, forKey: Self.languageKey) } else { defaults.removeObject(forKey: Self.languageKey) }
        downloading?.cancel()
        Task { await refreshStatus() }
    }

    /// Downloads the model of the language to listen for.
    public func downloadModel() async {
        guard let language, status?.isDownloadable ?? true else { return }
        downloading?.cancel()
        status?.model = .downloading(0)
        let task = Task {
            let ended = await engine.download(language) { [weak self] step in
                guard let self, self.language == language, !Task.isCancelled else { return }
                self.status?.model = step
            }
            guard self.language == language else { return }
            if Task.isCancelled { await refreshStatus() } else { status?.model = ended }
        }
        downloading = task
        await task.value
    }

    public func cancelDownload() {
        downloading?.cancel()
        downloading = nil
        Task { await refreshStatus() }
    }

    // MARK: Composers

    /// A composer is on screen; `composerLeft` when it goes.
    public func composerAppeared(_ target: String) { composers[target, default: 0] += 1 }

    /// A composer went off screen. Its recording ends and the words still go
    /// into its draft, unless it came straight back (a re-mount).
    public func composerLeft(_ target: String) async {
        let left = (composers[target] ?? 1) - 1
        composers[target] = left > 0 ? left : nil
        await Task.yield()
        guard composers[target] == nil, phase.target == target else { return }
        if case .starting = phase { await cancel() } else { await finish() }
    }

    public func dismissNotice(_ target: String) {
        if notice?.target == target { notice = nil }
    }

    // MARK: Recording

    /// The microphone button: start in this composer, or finish the dictation
    /// that is running (wherever it was started).
    public func toggle(_ target: String, deliver: @escaping @MainActor (String) -> Void) async {
        if phase == .idle { await start(target, deliver: deliver) } else { await finish() }
    }

    /// Before a composer sends: finish its dictation so the message has what
    /// was said. False when it should not be sent (the words could not be read).
    public func settle(_ target: String) async -> Bool {
        guard phase.target == target else { return true }
        return await finish()
    }

    /// Stops and puts what was said into the composer. False when that failed.
    @discardableResult
    public func finish() async -> Bool {
        if let finishing { return await finishing.value }
        switch phase {
        case .idle:
            return true
        case .starting:
            await cancel()
            return true
        case .finishing:
            return false
        case .recording(let target, let startedAt, _):
            let reading = DictationPhase.finishing(target: target, startedAt: startedAt)
            phase = reading
            let task = Task { () -> Bool in
                let ending = await engine.finish()
                // Cancelled while it was being read.
                guard phase == reading else { return false }
                let text = ending.heardSpeech ? TranscriptText.join(ending.pieces) : ""
                let deliver = self.deliver
                end()
                if !text.isEmpty { deliver?(text) }
                if let error = ending.error { notify(target, .failed(error)) } else if text.isEmpty { notify(target, .silent) }
                return ending.error == nil
            }
            finishing = task
            let finished = await task.value
            finishing = nil
            return finished
        }
    }

    /// Stops and throws away what was said.
    public func cancel() async {
        guard phase != .idle else { return }
        end()
        await engine.cancel()
    }

    /// Waits for a finish an interruption started.
    public func settled() async {
        await interruption?.value
        _ = await finishing?.value
    }

    private func start(_ target: String, deliver: @escaping @MainActor (String) -> Void) async {
        notice = nil
        phase = .starting(target: target)
        await load()
        guard phase == .starting(target: target) else { return }
        guard isSupported else { return end() }
        guard let language else { return fail(target, .noLanguage) }
        if let status, status.model != .ready { return fail(target, .model) }
        recording += 1
        let current = recording
        heardSpeech = false
        let outcome = await engine.start(language: language) { [weak self] event in
            guard let self, self.recording == current else { return }
            self.handle(event)
        }
        guard phase == .starting(target: target) else {
            // Cancelled while the engine was starting.
            if case .started = outcome { await engine.cancel() }
            return
        }
        switch outcome {
        case .started(let place):
            self.deliver = deliver
            status?.place = place
            phase = .recording(target: target, startedAt: now(), place: place)
        case .blocked(let permission):
            fail(target, .blocked(permission))
        case .modelMissing:
            status?.model = .absent
            fail(target, .model)
        case .unavailable(let reason):
            fail(target, .failed(reason))
        }
    }

    private func handle(_ event: SpeechEvent) {
        guard case .recording = phase else { return }
        switch event {
        case .audio(let new, let heard):
            heardSpeech = heard
            levels = Array((levels + new).suffix(Self.levelHistory))
        case .words(let final, let volatile):
            liveText = heardSpeech ? TranscriptText.join(final + [volatile]) : ""
        case .interrupted:
            interruption = Task { await finish() }
        }
    }

    private func fail(_ target: String, _ notice: DictationNotice) {
        end()
        notify(target, notice)
    }

    private func notify(_ target: String, _ notice: DictationNotice) {
        self.notice = DictationNoticeState(target: target, notice: notice)
    }

    /// Back to idle, forgetting the recording.
    private func end() {
        recording += 1
        phase = .idle
        deliver = nil
        liveText = ""
        heardSpeech = false
        levels = Array(repeating: 0, count: Self.levelHistory)
    }

    private func refreshStatus() async {
        guard let language else {
            status = nil
            return
        }
        let read = await engine.status(of: language)
        if self.language == language { status = read }
    }
}
