import Foundation

/// The microphone's level while listening, and whether anything in it was
/// speech (the desktop's level.rs and the speech test of segments.rs).
///
/// Samples are judged in frames of 20 ms, whatever length of buffer the
/// audio system delivers. A frame's level is its RMS on a decibel scale
/// mapped to 0...1 ([`floorDB`] and below is silence, [`ceilingDB`] and above
/// is full), smoothed so it rises quickly with the voice and falls back
/// calmly. A recording is speech once it has [`minimumSpeech`] of frames
/// above the floor: recognizers read room noise and silence as invented
/// words ("。", "Thank you."), so nothing is taken from audio without it.
public struct SpeechMeter: Sendable {
    public static let frameSeconds = 0.02
    /// RMS at or below this is silence (room noise).
    public static let floorDB: Float = -55
    /// RMS at or above this fills the meter (a raised voice).
    public static let ceilingDB: Float = -12
    /// Less speech than this is a keystroke or a cough.
    public static let minimumSpeech = 0.1

    /// Share of the way to a louder level taken per frame.
    private static let attack: Float = 0.7
    /// Share of the way to a quieter level taken per frame.
    private static let release: Float = 0.25
    private static let silenceRMS = Float(pow(10, Double(floorDB) / 20))

    private var sum = 0.0
    private var count = 0
    private var level: Float = 0
    private var spokenSeconds = 0.0

    public init() {}

    /// Whether the recording so far holds speech.
    public var heardSpeech: Bool { spokenSeconds >= Self.minimumSpeech - 1e-9 }

    /// A frame's RMS on the meter's scale.
    public static func level(rms: Float) -> Float {
        guard rms.isFinite, rms > 0 else { return 0 }
        let db = 20 * log10(rms)
        return min(max((db - floorDB) / (ceilingDB - floorDB), 0), 1)
    }

    /// Feeds one buffer of mono samples; returns the levels of the frames it
    /// completed (none when it only partly filled one).
    public mutating func feed(_ samples: [Float], rate: Double) -> [Float] {
        samples.withUnsafeBufferPointer { feed($0, rate: rate) }
    }

    /// `feed(_:rate:)` without copying the samples out of the audio buffer.
    public mutating func feed(_ samples: UnsafeBufferPointer<Float>, rate: Double) -> [Float] {
        let frame = max(1, Int((rate * Self.frameSeconds).rounded()))
        var levels: [Float] = []
        for sample in samples {
            sum += Double(sample) * Double(sample)
            count += 1
            guard count == frame else { continue }
            let rms = Float((sum / Double(count)).squareRoot())
            if rms > Self.silenceRMS { spokenSeconds += Double(frame) / rate }
            let target = Self.level(rms: rms)
            level += (target - level) * (target > level ? Self.attack : Self.release)
            // Silence settles on a steady 0 rather than a long tail.
            if level < 0.005 { level = 0 }
            levels.append(level)
            sum = 0
            count = 0
        }
        return levels
    }
}
