@preconcurrency import AVFoundation
import ChroDomain
import Foundation
@preconcurrency import Speech

/// One recording's recognizer: audio goes in from the audio thread; words
/// come out through its handler (settled pieces, and the guess at what is
/// being said), and `.stopped` when it ends on its own (an error, the
/// service's time limit), so listening stops rather than goes on unheard.
protocol RecognitionSession: AnyObject, Sendable {
    func append(_ buffer: AVAudioPCMBuffer)
    /// Ends the audio and waits for the last words.
    func finish() async -> (pieces: [String], error: String?)
    func cancel()
}

enum RecognitionUpdate: Sendable {
    case words(final: [String], volatile: String)
    case stopped
}

typealias RecognitionHandler = @Sendable (RecognitionUpdate) -> Void

/// The system's recognizers: from iOS 26 `SpeechAnalyzer` with
/// `SpeechTranscriber` on the device (`AnalyzerModule`), where the device
/// has it; otherwise (iOS 17 to 25, devices and simulators without it)
/// `SFSpeechRecognizer`, on the device when it has the language's model and
/// otherwise through Apple's speech service (reported as `.server`, and shown
/// as such).
struct SystemRecognizer {
    /// Always the speech service (`-ChroRecognizeOnServer`): the simulator has
    /// no working on-device recognizer, so its checks hear through the service.
    var serviceOnly = false

    var usesAnalyzer: Bool {
        guard !serviceOnly else { return false }
        if #available(iOS 26, *) { return SpeechTranscriber.isAvailable }
        return false
    }

    func supportedLanguages() async -> [String] {
        if #available(iOS 26, *), usesAnalyzer { return await SpeechTranscriber.supportedLocales.map(\.identifier) }
        return SFSpeechRecognizer.supportedLocales().map(\.identifier)
    }

    func status(of language: String) async -> SpeechLanguageStatus {
        if #available(iOS 26, *), usesAnalyzer { return await AnalyzerModule.status(of: Locale(identifier: language)) }
        let onDevice = !serviceOnly && SFSpeechRecognizer(locale: Locale(identifier: language))?.supportsOnDeviceRecognition == true
        return SpeechLanguageStatus(place: onDevice ? .onDevice : .server, model: .ready, isDownloadable: false)
    }

    func download(_ language: String, progress: @escaping @MainActor (SpeechModel) -> Void) async -> SpeechModel {
        if #available(iOS 26, *), usesAnalyzer { return await AnalyzerModule.download(Locale(identifier: language), progress: progress) }
        return .ready
    }

    /// The older recognizer needs the speech recognition permission; the
    /// iOS 26 one, which never leaves the device, only the microphone.
    var needsSpeechPermission: Bool { !usesAnalyzer }

    func start(language: String, format: AVAudioFormat, update: @escaping RecognitionHandler) async throws -> (RecognitionSession, SpeechRecognitionPlace) {
        let locale = Locale(identifier: language)
        if #available(iOS 26, *), usesAnalyzer {
            return (try await AnalyzerRecognition.start(locale: locale, input: format, update: update), .onDevice)
        }
        return try LegacyRecognition.start(locale: locale, serviceOnly: serviceOnly, update: update)
    }
}

/// A recognizer that could not start, in words for the composer.
struct RecognizerUnavailable: LocalizedError {
    let reason: String
    var errorDescription: String? { reason }
}

/// The model of the language went away between its status and the start.
struct RecognizerModelMissing: Error {}

// MARK: - iOS 17 to 25

final class LegacyRecognition: RecognitionSession, @unchecked Sendable {
    /// How long to wait for the last words once the audio ended.
    private static let finalWait: Duration = .seconds(5)

    private let request = SFSpeechAudioBufferRecognitionRequest()
    private let lock = NSLock()
    private var task: SFSpeechRecognitionTask?
    private var transcript = ""
    private var failure: String?
    private var ended: CheckedContinuation<Void, Never>?
    private var isDone = false
    /// `finish` was asked: an end from here on is the one expected.
    private var finishing = false

    static func start(locale: Locale, serviceOnly: Bool, update: @escaping RecognitionHandler) throws -> (RecognitionSession, SpeechRecognitionPlace) {
        guard let recognizer = SFSpeechRecognizer(locale: locale), recognizer.isAvailable else {
            throw RecognizerUnavailable(reason: "Speech recognition is not available right now")
        }
        let session = LegacyRecognition()
        let onDevice = !serviceOnly && recognizer.supportsOnDeviceRecognition
        session.request.requiresOnDeviceRecognition = onDevice
        session.request.shouldReportPartialResults = true
        session.request.addsPunctuation = true
        session.request.taskHint = .dictation
        session.task = recognizer.recognitionTask(with: session.request) { [weak session] result, error in
            session?.receive(result, error, update: update)
        }
        return (session, onDevice ? .onDevice : .server)
    }

    private func receive(_ result: SFSpeechRecognitionResult?, _ error: Error?, update: RecognitionHandler) {
        if let result {
            let text = result.bestTranscription.formattedString
            lock.withLock { transcript = text }
            update(result.isFinal ? .words(final: [text], volatile: "") : .words(final: [], volatile: text))
        }
        guard result?.isFinal == true || error != nil else { return }
        if let error {
            let error = error as NSError
            DictationLog.log.notice("recognition ended: \(error.domain, privacy: .public) \(error.code) \(error.localizedDescription, privacy: .public)")
        }
        let (waiting, onItsOwn) = lock.withLock { () -> (CheckedContinuation<Void, Never>?, Bool) in
            if let error, !Self.isNoSpeech(error) { failure = error.localizedDescription }
            isDone = true
            defer { ended = nil }
            return (ended, !finishing)
        }
        waiting?.resume()
        if onItsOwn { update(.stopped) }
    }

    /// "No speech detected" ends a recording of silence; it is not a failure.
    private static func isNoSpeech(_ error: Error) -> Bool {
        let error = error as NSError
        return error.domain == "kAFAssistantErrorDomain" && [1110, 203].contains(error.code)
    }

    func append(_ buffer: AVAudioPCMBuffer) { request.append(buffer) }

    func finish() async -> (pieces: [String], error: String?) {
        lock.withLock { finishing = true }
        request.endAudio()
        await withTaskGroup(of: Void.self) { group in
            group.addTask {
                await withCheckedContinuation { continuation in
                    let done = self.lock.withLock {
                        if self.isDone { return true }
                        self.ended = continuation
                        return false
                    }
                    if done { continuation.resume() }
                }
            }
            group.addTask { try? await Task.sleep(for: Self.finalWait) }
            await group.next()
            // Waited long enough: what was heard so far is what was said.
            self.task?.finish()
            let waiting = self.lock.withLock { () -> CheckedContinuation<Void, Never>? in
                self.isDone = true
                defer { self.ended = nil }
                return self.ended
            }
            waiting?.resume()
            group.cancelAll()
        }
        return lock.withLock { (transcript.isEmpty ? [] : [transcript], failure) }
    }

    func cancel() {
        lock.withLock { finishing = true }
        task?.cancel()
        request.endAudio()
    }
}
