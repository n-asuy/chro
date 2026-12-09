@preconcurrency import AVFoundation
import Foundation

/// Where a dictation's audio comes from: the microphone, or (for simulator
/// checks and UI tests, `-ChroAudioInput <path>`) a file played through the
/// same pipeline. Buffers arrive on an audio thread.
protocol AudioInput: AnyObject, Sendable {
    /// The format of the buffers handed over.
    var format: AVAudioFormat { get }
    func start(_ receive: @escaping @Sendable (AVAudioPCMBuffer) -> Void) throws
    func stop()
}

/// The microphone through `AVAudioEngine`'s input node. The audio session is
/// the engine's (`SystemSpeechEngine`); this only taps the input.
final class MicrophoneInput: AudioInput, @unchecked Sendable {
    private let engine = AVAudioEngine()

    var format: AVAudioFormat { engine.inputNode.outputFormat(forBus: 0) }

    /// The input exists and delivers audio (no input device has a 0 Hz format).
    var isAvailable: Bool { format.sampleRate > 0 && format.channelCount > 0 }

    func start(_ receive: @escaping @Sendable (AVAudioPCMBuffer) -> Void) throws {
        let input = engine.inputNode
        input.removeTap(onBus: 0)
        input.installTap(onBus: 0, bufferSize: 1024, format: input.outputFormat(forBus: 0)) { buffer, _ in receive(buffer) }
        engine.prepare()
        do {
            try engine.start()
        } catch {
            input.removeTap(onBus: 0)
            throw error
        }
    }

    func stop() {
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
    }
}

/// A file played at the pace it was recorded, then the silence of a quiet
/// room until stopped (the desktop's `CHRO_AUDIO_INPUT_FILE`).
final class AudioFileInput: AudioInput, @unchecked Sendable {
    /// Length of one buffer handed over.
    private static let chunkSeconds = 0.1

    private let file: AVAudioFile
    private let queue = DispatchQueue(label: "chro.dictation.file-input")
    private let lock = NSLock()
    private var timer: DispatchSourceTimer?

    init(url: URL) throws {
        file = try AVAudioFile(forReading: url, commonFormat: .pcmFormatFloat32, interleaved: false)
    }

    var format: AVAudioFormat { file.processingFormat }

    func start(_ receive: @escaping @Sendable (AVAudioPCMBuffer) -> Void) throws {
        file.framePosition = 0
        let frames = AVAudioFrameCount(format.sampleRate * Self.chunkSeconds)
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now(), repeating: Self.chunkSeconds)
        timer.setEventHandler { [file, format] in
            guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames) else { return }
            if file.framePosition < file.length {
                try? file.read(into: buffer, frameCount: frames)
            }
            if buffer.frameLength < frames {
                // Past the end: silence, as a microphone in a quiet room would give.
                let start = Int(buffer.frameLength)
                for channel in 0..<Int(format.channelCount) {
                    buffer.floatChannelData?[channel].advanced(by: start).update(repeating: 0, count: Int(frames) - start)
                }
                buffer.frameLength = frames
            }
            receive(buffer)
        }
        lock.withLock { self.timer = timer }
        timer.resume()
    }

    func stop() {
        lock.withLock {
            timer?.cancel()
            timer = nil
        }
        // A buffer being handed over finishes before stop returns.
        queue.sync {}
    }
}
