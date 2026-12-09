import ChroDomain
import Foundation
import Testing

/// The desktop's level.rs (the meter) and segments.rs (what counts as speech).
@Suite struct SpeechMeterTests {
    private static let rate = 16_000.0

    /// `seconds` of a sine at `amplitude` (its RMS is amplitude / sqrt 2).
    private static func tone(_ amplitude: Float, seconds: Double) -> [Float] {
        let count = Int(rate * seconds)
        return (0..<count).map { amplitude * sin(Float($0) * 2 * .pi * 220 / Float(rate)) }
    }

    private static func silence(seconds: Double) -> [Float] { Array(repeating: 0, count: Int(rate * seconds)) }

    @Test func silenceAndRoomNoiseReadAsZero() {
        #expect(SpeechMeter.level(rms: 0) == 0)
        #expect(SpeechMeter.level(rms: 0.001) == 0) // -60 dBFS
        #expect(SpeechMeter.level(rms: .nan) == 0)
    }

    @Test func aRaisedVoiceFillsTheMeter() {
        #expect(SpeechMeter.level(rms: 0.5) == 1)
        let middle = Float(pow(10, (-55.0 + -12.0) / 2 / 20))
        #expect(abs(SpeechMeter.level(rms: middle) - 0.5) < 1e-4)
    }

    @Test func givesOneLevelPerFrameAcrossBuffers() {
        var meter = SpeechMeter()
        // 20 ms frames at 16 kHz are 320 samples: 500 samples finish one and start another.
        #expect(meter.feed(Self.silence(seconds: 500 / Self.rate), rate: Self.rate).count == 1)
        #expect(meter.feed(Self.silence(seconds: 140 / Self.rate), rate: Self.rate).count == 1)
    }

    @Test func theLevelRisesQuicklyAndFallsCalmly() {
        var meter = SpeechMeter()
        let loud = meter.feed(Self.tone(0.2, seconds: 0.2), rate: Self.rate)
        #expect(loud.first! > 0.4, "most of the way up in one frame")
        let quiet = meter.feed(Self.silence(seconds: 0.04), rate: Self.rate)
        #expect(quiet.first! > 0.5, "falls back over several frames")
        let settled = meter.feed(Self.silence(seconds: 1), rate: Self.rate)
        #expect(settled.last == 0, "long silence settles on a steady 0")
    }

    @Test func silenceIsNeverSpeech() {
        var meter = SpeechMeter()
        _ = meter.feed(Self.silence(seconds: 3), rate: Self.rate)
        #expect(!meter.heardSpeech)
    }

    @Test func roomNoiseIsNotSpeech() {
        var meter = SpeechMeter()
        // -64 dBFS, under the floor (-55 dBFS).
        _ = meter.feed(Self.tone(0.0006 * 2.0.squareRoot().float, seconds: 3), rate: Self.rate)
        #expect(!meter.heardSpeech)
    }

    @Test func aClickIsNotSpeech() {
        var meter = SpeechMeter()
        _ = meter.feed(Self.silence(seconds: 1) + Self.tone(0.3, seconds: 0.04) + Self.silence(seconds: 1), rate: Self.rate)
        #expect(!meter.heardSpeech)
    }

    @Test func aWordIsSpeech() {
        var meter = SpeechMeter()
        _ = meter.feed(Self.silence(seconds: 0.5), rate: Self.rate)
        #expect(!meter.heardSpeech)
        _ = meter.feed(Self.tone(0.05, seconds: 0.15), rate: Self.rate)
        #expect(meter.heardSpeech)
    }

    @Test func speechCountsAcrossBuffersAndPauses() {
        var meter = SpeechMeter()
        for _ in 0..<4 {
            _ = meter.feed(Self.tone(0.05, seconds: 0.03) + Self.silence(seconds: 0.2), rate: Self.rate)
        }
        #expect(meter.heardSpeech, "four short syllables make 0.12 s of speech")
    }

    @Test func readsTheRateOfEachBuffer() {
        var meter = SpeechMeter()
        // 48 kHz frames are 960 samples.
        #expect(meter.feed(Array(repeating: 0, count: 960), rate: 48_000).count == 1)
    }
}

private extension Double {
    var float: Float { Float(self) }
}
