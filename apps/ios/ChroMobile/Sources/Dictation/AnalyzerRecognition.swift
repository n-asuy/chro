@preconcurrency import AVFoundation
import ChroDomain
import Foundation
@preconcurrency import Speech

/// The iOS 26 recognizer: `SpeechAnalyzer` with `SpeechTranscriber`, on the
/// device, each language's model through `AssetInventory`. Used where the
/// device has `SpeechTranscriber` (`SystemRecognizer`); the simulator does
/// not.
@available(iOS 26, macOS 26, *)
enum AnalyzerModule {
    static func transcriber(_ locale: Locale) -> SpeechTranscriber {
        SpeechTranscriber(locale: locale, transcriptionOptions: [], reportingOptions: [.volatileResults], attributeOptions: [])
    }

    /// The model is on the phone. A model the system already has (shared with
    /// other apps) reads as `.supported` until the app asks for it; that
    /// request finishes without a download.
    static func isInstalled(_ locale: Locale) async -> Bool {
        switch await AssetInventory.status(forModules: [transcriber(locale)]) {
        case .installed: return true
        case .supported: return await SpeechTranscriber.installedLocales.contains { $0.identifier(.bcp47) == locale.identifier(.bcp47) }
        default: return false
        }
    }

    static func status(of locale: Locale) async -> SpeechLanguageStatus {
        if await isInstalled(locale) { return SpeechLanguageStatus(place: .onDevice, model: .ready) }
        let model: SpeechModel = switch await AssetInventory.status(forModules: [transcriber(locale)]) {
        case .downloading: .downloading(0)
        default: .absent
        }
        return SpeechLanguageStatus(place: .onDevice, model: model)
    }

    static func download(_ locale: Locale, progress: (@MainActor (SpeechModel) -> Void)?) async -> SpeechModel {
        do {
            guard let request = try await AssetInventory.assetInstallationRequest(supporting: [transcriber(locale)]) else { return .ready }
            let watch = request.progress.observe(\.fractionCompleted, options: [.initial, .new]) { observed, _ in
                let fraction = observed.fractionCompleted
                Task { @MainActor in progress?(.downloading(fraction)) }
            }
            defer { watch.invalidate() }
            try await withTaskCancellationHandler {
                try await request.downloadAndInstall()
            } onCancel: {
                request.progress.cancel()
            }
            return .ready
        } catch {
            return Task.isCancelled || error is CancellationError ? .absent : .failed(error.localizedDescription)
        }
    }
}

@available(iOS 26, macOS 26, *)
final class AnalyzerRecognition: RecognitionSession, @unchecked Sendable {
    private let analyzer: SpeechAnalyzer
    private let input: AsyncStream<AnalyzerInput>.Continuation
    private let converter: AVAudioConverter?
    private let format: AVAudioFormat
    private let lock = NSLock()
    private var reading: Task<String?, Never>?
    private var pieces: [String] = []
    private var volatile = ""

    static func start(locale: Locale, input format: AVAudioFormat, update: @escaping RecognitionHandler) async throws -> AnalyzerRecognition {
        guard await AnalyzerModule.isInstalled(locale) else { throw RecognizerModelMissing() }
        let transcriber = AnalyzerModule.transcriber(locale)
        if await AssetInventory.status(forModules: [transcriber]) != .installed {
            // A model the system already had is claimed for the app (no download).
            if case .failed(let reason) = await AnalyzerModule.download(locale, progress: nil) { throw RecognizerUnavailable(reason: reason) }
        }
        guard let analyzed = await SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith: [transcriber], considering: format) else {
            throw RecognizerUnavailable(reason: "The recognizer cannot read this audio")
        }
        let analyzer = SpeechAnalyzer(modules: [transcriber])
        try await analyzer.prepareToAnalyze(in: analyzed)
        let (stream, input) = AsyncStream<AnalyzerInput>.makeStream()
        let session = AnalyzerRecognition(analyzer: analyzer, input: input, from: format, to: analyzed)
        session.read(transcriber, update: update)
        try await analyzer.start(inputSequence: stream)
        return session
    }

    private init(analyzer: SpeechAnalyzer, input: AsyncStream<AnalyzerInput>.Continuation, from: AVAudioFormat, to: AVAudioFormat) {
        self.analyzer = analyzer
        self.input = input
        format = to
        converter = from == to ? nil : AVAudioConverter(from: from, to: to)
    }

    private func read(_ transcriber: SpeechTranscriber, update: @escaping RecognitionHandler) {
        reading = Task { [weak self] in
            do {
                for try await result in transcriber.results {
                    guard let self else { return nil }
                    let text = String(result.text.characters)
                    let (pieces, volatile) = self.lock.withLock {
                        if result.isFinal {
                            self.pieces.append(text)
                            self.volatile = ""
                        } else {
                            self.volatile = text
                        }
                        return (self.pieces, self.volatile)
                    }
                    update(.words(final: pieces, volatile: volatile))
                }
                return nil
            } catch is CancellationError {
                return nil
            } catch {
                update(.stopped)
                return error.localizedDescription
            }
        }
    }

    func append(_ buffer: AVAudioPCMBuffer) {
        guard let converted = convert(buffer) else { return }
        input.yield(AnalyzerInput(buffer: converted))
    }

    private func convert(_ buffer: AVAudioPCMBuffer) -> AVAudioPCMBuffer? {
        guard let converter else { return buffer }
        let ratio = format.sampleRate / buffer.format.sampleRate
        let capacity = AVAudioFrameCount((Double(buffer.frameLength) * ratio).rounded(.up)) + 16
        guard let output = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: capacity) else { return nil }
        nonisolated(unsafe) var handed = false
        var error: NSError?
        let status = converter.convert(to: output, error: &error) { _, outStatus in
            if handed {
                outStatus.pointee = .noDataNow
                return nil
            }
            handed = true
            outStatus.pointee = .haveData
            return buffer
        }
        return status == .error ? nil : output
    }

    func finish() async -> (pieces: [String], error: String?) {
        input.finish()
        var failure: String?
        do {
            try await analyzer.finalizeAndFinishThroughEndOfInput()
        } catch {
            failure = error.localizedDescription
        }
        let readError = await reading?.value
        let (pieces, volatile) = lock.withLock { (self.pieces, self.volatile) }
        return (volatile.isEmpty ? pieces : pieces + [volatile], failure ?? readError)
    }

    func cancel() {
        input.finish()
        reading?.cancel()
        let analyzer = analyzer
        Task { await analyzer.cancelAndFinishNow() }
    }
}
