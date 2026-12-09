//! The microphone's level while listening, and whether anything in it was
//! speech (the desktop's level.rs and the speech test of segments.rs).
//!
//! Samples are judged in frames of 20 ms, whatever length of buffer the
//! audio system delivers. A frame's level is its RMS on a decibel scale
//! mapped to 0...1 ([`FLOOR_DB`] and below is silence, [`CEILING_DB`] and
//! above is full), smoothed so it rises quickly with the voice and falls back
//! calmly. A recording is speech once it has [`MINIMUM_SPEECH`] seconds of
//! frames above the floor: recognizers read room noise and silence as
//! invented words ("。", "Thank you."), so nothing is taken from audio
//! without it.

pub const FRAME_SECONDS: f64 = 0.02;
/// RMS at or below this is silence (room noise).
pub const FLOOR_DB: f32 = -55.;
/// RMS at or above this fills the meter (a raised voice).
pub const CEILING_DB: f32 = -12.;
/// Less speech than this is a keystroke or a cough.
pub const MINIMUM_SPEECH: f64 = 0.1;

/// Share of the way to a louder level taken per frame.
const ATTACK: f32 = 0.7;
/// Share of the way to a quieter level taken per frame.
const RELEASE: f32 = 0.25;

#[derive(Clone, Debug, Default)]
pub struct SpeechMeter {
    sum: f64,
    count: usize,
    level: f32,
    spoken_seconds: f64,
}

impl SpeechMeter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the recording so far holds speech.
    pub fn heard_speech(&self) -> bool {
        self.spoken_seconds >= MINIMUM_SPEECH - 1e-9
    }

    /// A frame's RMS on the meter's scale.
    pub fn level(rms: f32) -> f32 {
        if !rms.is_finite() || rms <= 0. {
            return 0.;
        }
        let db = 20. * rms.log10();
        ((db - FLOOR_DB) / (CEILING_DB - FLOOR_DB)).clamp(0., 1.)
    }

    /// Feeds one buffer of mono samples at `rate` Hz; returns the levels of
    /// the frames it completed (none when it only partly filled one).
    pub fn feed(&mut self, samples: &[f32], rate: f64) -> Vec<f32> {
        let frame = ((rate * FRAME_SECONDS).round() as usize).max(1);
        let silence_rms = 10f32.powf(FLOOR_DB / 20.);
        let mut levels = Vec::new();
        for &sample in samples {
            self.sum += f64::from(sample) * f64::from(sample);
            self.count += 1;
            if self.count != frame {
                continue;
            }
            let rms = (self.sum / self.count as f64).sqrt() as f32;
            if rms > silence_rms {
                self.spoken_seconds += frame as f64 / rate;
            }
            let target = Self::level(rms);
            let share = if target > self.level { ATTACK } else { RELEASE };
            self.level += (target - self.level) * share;
            // Silence settles on a steady 0 rather than a long tail.
            if self.level < 0.005 {
                self.level = 0.;
            }
            levels.push(self.level);
            self.sum = 0.;
            self.count = 0;
        }
        levels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 16_000.;

    /// `seconds` of a sine at `amplitude` (its RMS is amplitude / sqrt 2).
    fn tone(amplitude: f32, seconds: f64) -> Vec<f32> {
        let count = (RATE * seconds) as usize;
        (0..count)
            .map(|i| amplitude * (i as f32 * 2. * std::f32::consts::PI * 220. / RATE as f32).sin())
            .collect()
    }

    fn silence(seconds: f64) -> Vec<f32> {
        vec![0.; (RATE * seconds) as usize]
    }

    #[test]
    fn silence_and_room_noise_read_as_zero() {
        assert_eq!(SpeechMeter::level(0.), 0.);
        assert_eq!(SpeechMeter::level(0.001), 0.); // -60 dBFS
        assert_eq!(SpeechMeter::level(f32::NAN), 0.);
    }

    #[test]
    fn a_raised_voice_fills_the_meter() {
        assert_eq!(SpeechMeter::level(0.5), 1.);
        let middle = 10f32.powf((-55. + -12.) / 2. / 20.);
        assert!((SpeechMeter::level(middle) - 0.5).abs() < 1e-4);
    }

    #[test]
    fn gives_one_level_per_frame_across_buffers() {
        let mut meter = SpeechMeter::new();
        // 20 ms frames at 16 kHz are 320 samples: 500 samples finish one and start another.
        assert_eq!(meter.feed(&vec![0.; 500], RATE).len(), 1);
        assert_eq!(meter.feed(&vec![0.; 140], RATE).len(), 1);
    }

    #[test]
    fn the_level_rises_quickly_and_falls_calmly() {
        let mut meter = SpeechMeter::new();
        let loud = meter.feed(&tone(0.2, 0.2), RATE);
        assert!(loud[0] > 0.4, "most of the way up in one frame");
        let quiet = meter.feed(&silence(0.04), RATE);
        assert!(quiet[0] > 0.5, "falls back over several frames");
        let settled = meter.feed(&silence(1.), RATE);
        assert_eq!(
            settled.last(),
            Some(&0.),
            "long silence settles on a steady 0"
        );
    }

    #[test]
    fn silence_is_never_speech() {
        let mut meter = SpeechMeter::new();
        meter.feed(&silence(3.), RATE);
        assert!(!meter.heard_speech());
    }

    #[test]
    fn room_noise_is_not_speech() {
        let mut meter = SpeechMeter::new();
        // -64 dBFS, under the floor (-55 dBFS).
        meter.feed(&tone(0.0006 * 2f32.sqrt(), 3.), RATE);
        assert!(!meter.heard_speech());
    }

    #[test]
    fn a_click_is_not_speech() {
        let mut meter = SpeechMeter::new();
        let mut samples = silence(1.);
        samples.extend(tone(0.3, 0.04));
        samples.extend(silence(1.));
        meter.feed(&samples, RATE);
        assert!(!meter.heard_speech());
    }

    #[test]
    fn a_word_is_speech() {
        let mut meter = SpeechMeter::new();
        meter.feed(&silence(0.5), RATE);
        assert!(!meter.heard_speech());
        meter.feed(&tone(0.05, 0.15), RATE);
        assert!(meter.heard_speech());
    }

    #[test]
    fn speech_counts_across_buffers_and_pauses() {
        let mut meter = SpeechMeter::new();
        for _ in 0..4 {
            let mut samples = tone(0.05, 0.03);
            samples.extend(silence(0.2));
            meter.feed(&samples, RATE);
        }
        assert!(
            meter.heard_speech(),
            "four short syllables make 0.12 s of speech"
        );
    }

    #[test]
    fn reads_the_rate_of_each_buffer() {
        let mut meter = SpeechMeter::new();
        // 48 kHz frames are 960 samples.
        assert_eq!(meter.feed(&[0.; 960], 48_000.).len(), 1);
    }
}
