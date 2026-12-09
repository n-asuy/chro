@preconcurrency import AVFoundation
import ChroDomain
import Foundation
import UIKit

/// `SpeechEngine` on the phone's own recognizer (`SystemRecognizer`), fed by
/// the microphone or, with `-ChroAudioInput <path>`, by a file.
///
/// The audio session is taken only while listening (record category,
/// measurement mode, other audio ducked) and handed back after. A call, an
/// app taking the audio, the input device going away or the app going to the
/// background stops listening; what was recognized until then is kept.
@MainActor
final class SystemSpeechEngine: SpeechEngine {
    private let inputFile: URL?
    private let permissions: DictationPermissionSource
    private let recognizer: SystemRecognizer
    private var recording: Recording?

    init(inputFile: URL?, permissions: DictationPermissionSource, recognizer: SystemRecognizer) {
        self.inputFile = inputFile
        self.permissions = permissions
        self.recognizer = recognizer
    }

    func supportedLanguages() async -> [String] { await recognizer.supportedLanguages() }

    func status(of language: String) async -> SpeechLanguageStatus { await recognizer.status(of: language) }

    func download(_ language: String, progress: @escaping @MainActor (SpeechModel) -> Void) async -> SpeechModel {
        await recognizer.download(language, progress: progress)
    }

    func start(language: String, events: @escaping @MainActor (SpeechEvent) -> Void) async -> SpeechStart {
        if let recording { await stop(recording) }
        if let denied = await permissions.request(microphone: inputFile == nil, speechRecognition: recognizer.needsSpeechPermission) {
            return .blocked(denied)
        }
        let input: AudioInput
        do {
            input = try openInput()
        } catch {
            Self.releaseAudioSession()
            return .unavailable(error.localizedDescription)
        }
        let meter = LevelReporter(events: events)
        let started: (RecognitionSession, SpeechRecognitionPlace)
        do {
            started = try await recognizer.start(language: language, format: input.format) { update in
                switch update {
                case .words(let final, let volatile): meter.report(.words(final: final, volatile: volatile))
                // Stop listening and show why, keeping what was read.
                case .stopped: meter.report(.interrupted)
                }
            }
        } catch is RecognizerModelMissing {
            Self.releaseAudioSession()
            return .modelMissing
        } catch {
            Self.releaseAudioSession()
            return .unavailable(error.localizedDescription)
        }
        let (recognition, place) = started
        do {
            try input.start { buffer in
                recognition.append(buffer)
                meter.measure(buffer)
            }
        } catch {
            recognition.cancel()
            Self.releaseAudioSession()
            return .unavailable(error.localizedDescription)
        }
        recording = Recording(input: input, recognition: recognition, meter: meter,
                              observers: observeInterruptions { meter.report(.interrupted) })
        DictationLog.log.notice("listening: \(language, privacy: .public) \(place == .onDevice ? "on device" : "server", privacy: .public) \(self.recognizer.usesAnalyzer ? "analyzer" : "speech recognizer", privacy: .public)")
        return .started(place)
    }

    func finish() async -> SpeechEnding {
        guard let recording else { return SpeechEnding(pieces: [], heardSpeech: false) }
        await stop(recording)
        let (pieces, error) = await recording.recognition.finish()
        DictationLog.log.notice("finished: \(pieces.count) pieces, speech \(recording.meter.heardSpeech), error \(error ?? "none", privacy: .public)")
        return SpeechEnding(pieces: pieces, heardSpeech: recording.meter.heardSpeech, error: error)
    }

    func cancel() async {
        guard let recording else { return }
        await stop(recording)
        recording.recognition.cancel()
    }

    // MARK: Audio

    private struct Recording {
        let input: AudioInput
        let recognition: RecognitionSession
        let meter: LevelReporter
        let observers: [NSObjectProtocol]
    }

    private func stop(_ recording: Recording) async {
        if self.recording?.input === recording.input { self.recording = nil }
        recording.observers.forEach(NotificationCenter.default.removeObserver)
        recording.meter.close()
        recording.input.stop()
        Self.releaseAudioSession()
    }

    private func openInput() throws -> AudioInput {
        if let inputFile { return try AudioFileInput(url: inputFile) }
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.record, mode: .measurement, options: [.duckOthers])
        try session.setActive(true)
        let microphone = MicrophoneInput()
        guard microphone.isAvailable else { throw RecognizerUnavailable(reason: "No microphone is available") }
        return microphone
    }

    private static func releaseAudioSession() {
        try? AVAudioSession.sharedInstance().setActive(false, options: [.notifyOthersOnDeactivation])
    }

    /// What ends listening from outside the app.
    private func observeInterruptions(_ interrupted: @escaping @Sendable () -> Void) -> [NSObjectProtocol] {
        let center = NotificationCenter.default
        let session = AVAudioSession.sharedInstance()
        return [
            center.addObserver(forName: AVAudioSession.interruptionNotification, object: session, queue: .main) { note in
                let type = (note.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt).flatMap(AVAudioSession.InterruptionType.init)
                if type == .began { interrupted() }
            },
            center.addObserver(forName: AVAudioSession.routeChangeNotification, object: session, queue: .main) { note in
                let reason = (note.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt).flatMap(AVAudioSession.RouteChangeReason.init)
                if reason == .oldDeviceUnavailable { interrupted() }
            },
            center.addObserver(forName: AVAudioSession.mediaServicesWereResetNotification, object: session, queue: .main) { _ in interrupted() },
            center.addObserver(forName: .AVAudioEngineConfigurationChange, object: nil, queue: .main) { _ in interrupted() },
            center.addObserver(forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main) { _ in interrupted() },
        ]
    }
}

/// Measures the audio on the audio thread (`SpeechMeter`) and reports it,
/// with the words, on the main actor in the order it happened.
private final class LevelReporter: @unchecked Sendable {
    private let lock = NSLock()
    private var meter = SpeechMeter()
    private var events: (@MainActor (SpeechEvent) -> Void)?

    init(events: @escaping @MainActor (SpeechEvent) -> Void) {
        self.events = events
    }

    var heardSpeech: Bool { lock.withLock { meter.heardSpeech } }

    func measure(_ buffer: AVAudioPCMBuffer) {
        guard let channel = buffer.floatChannelData?[0] else { return }
        let samples = UnsafeBufferPointer(start: channel, count: Int(buffer.frameLength))
        let rate = buffer.format.sampleRate
        let (levels, heard) = lock.withLock { (meter.feed(samples, rate: rate), meter.heardSpeech) }
        if !levels.isEmpty { report(.audio(levels: levels, heardSpeech: heard)) }
    }

    func report(_ event: SpeechEvent) {
        DispatchQueue.main.async { [weak self] in
            MainActor.assumeIsolated {
                guard let self, let events = self.lock.withLock({ self.events }) else { return }
                events(event)
            }
        }
    }

    /// No more events, also of buffers still on their way.
    func close() { lock.withLock { events = nil } }
}
