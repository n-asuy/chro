//! The microphone's level while listening, and whether anything in it was
//! speech.
//!
//! Samples are judged in frames of [`FRAME_SECONDS`] whatever length of
//! buffer the audio system delivers. 20 ms is the frame voice detection
//! works in: long enough to hold a pitch period of any voice, short enough
//! that a level follows syllables (50 levels a second for the meters). The
//! recording's segmenter cuts and tests speech on the same frames.
//!
//! A frame's level is its RMS on a decibel scale mapped to 0..1
//! ([`FLOOR_DB`] and below is silence, [`CEILING_DB`] and above is full),
//! smoothed so it rises quickly with the voice and falls back calmly. A
//! recording is speech once it has [`MINIMUM_SPEECH_SECONDS`] of frames above
//! the floor: recognizers read room noise and silence as invented words
//! ("。", "Thank you."), so nothing is taken from audio without it.

/// Length of one frame.
pub const FRAME_SECONDS: f64 = 0.02;

/// RMS at or below this is silence (room noise).
pub const FLOOR_DB: f32 = -55.0;

/// RMS at or above this fills the meter (a raised voice).
pub const CEILING_DB: f32 = -12.0;

/// [`FLOOR_DB`] as an RMS: a frame above it may be speech.
pub const SILENCE_RMS: f32 = 0.001_778_28;

/// Less speech than this is a keystroke or a cough.
pub const MINIMUM_SPEECH_SECONDS: f64 = 0.1;

/// Share of the way to a louder level taken per frame.
const ATTACK: f32 = 0.7;

/// Share of the way to a quieter level taken per frame.
const RELEASE: f32 = 0.25;

/// A smoothed level below this reads as a steady 0 rather than a long tail.
const SETTLED: f32 = 0.005;

/// Samples in one frame at `rate` Hz.
pub fn frame_samples(rate: f64) -> usize {
    ((rate * FRAME_SECONDS).round() as usize).max(1)
}

/// A frame's RMS on the meter's scale.
pub fn level_from_rms(rms: f32) -> f32 {
    if !rms.is_finite() || rms <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    ((db - FLOOR_DB) / (CEILING_DB - FLOOR_DB)).clamp(0.0, 1.0)
}

/// Turns sample buffers into smoothed levels, one per frame, and keeps count
/// of the speech it heard.
#[derive(Clone, Debug, Default)]
pub struct LevelMeter {
    /// Sum of squares and count of the frame being filled.
    sum: f64,
    count: usize,
    /// The smoothed level of the last frame.
    level: f32,
    /// Frames above the floor, in seconds.
    spoken_seconds: f64,
}

impl LevelMeter {
    /// Whether the recording so far holds speech.
    pub fn heard_speech(&self) -> bool {
        self.spoken_seconds >= MINIMUM_SPEECH_SECONDS - 1e-9
    }

    /// Feeds one buffer of mono samples at `rate` Hz; returns the levels of
    /// the frames it completed (none when it only partly filled one).
    pub fn feed(&mut self, samples: &[f32], rate: f64) -> Vec<f32> {
        let frame = frame_samples(rate);
        let mut levels = Vec::new();
        for &sample in samples {
            let sample = f64::from(sample);
            self.sum += sample * sample;
            self.count += 1;
            if self.count != frame {
                continue;
            }
            let rms = (self.sum / self.count as f64).sqrt() as f32;
            if rms > SILENCE_RMS {
                self.spoken_seconds += frame as f64 / rate;
            }
            let target = level_from_rms(rms);
            let share = if target > self.level { ATTACK } else { RELEASE };
            self.level += (target - self.level) * share;
            if self.level < SETTLED {
                self.level = 0.0;
            }
            levels.push(self.level);
            self.sum = 0.0;
            self.count = 0;
        }
        levels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 16_000.0;

    /// `seconds` of a sine at `amplitude` (its RMS is amplitude / sqrt 2).
    fn tone(amplitude: f32, seconds: f64) -> Vec<f32> {
        let count = (RATE * seconds) as usize;
        (0..count)
            .map(|i| {
                amplitude * (i as f32 * 2.0 * std::f32::consts::PI * 220.0 / RATE as f32).sin()
            })
            .collect()
    }

    fn silence(seconds: f64) -> Vec<f32> {
        vec![0.0; (RATE * seconds) as usize]
    }

    #[test]
    fn the_silence_rms_is_the_floor() {
        assert!((SILENCE_RMS - 10f32.powf(FLOOR_DB / 20.0)).abs() < 1e-8);
    }

    #[test]
    fn silence_and_room_noise_read_as_zero() {
        assert_eq!(level_from_rms(0.0), 0.0);
        assert_eq!(level_from_rms(0.001), 0.0); // -60 dBFS
        assert_eq!(level_from_rms(f32::NAN), 0.0);
    }

    #[test]
    fn a_raised_voice_fills_the_meter_and_levels_between_are_on_a_decibel_scale() {
        assert_eq!(level_from_rms(0.5), 1.0);
        let middle = 10f32.powf((FLOOR_DB + CEILING_DB) / 2.0 / 20.0);
        assert!((level_from_rms(middle) - 0.5).abs() < 1e-4);
    }

    #[test]
    fn one_level_per_frame_whatever_the_buffer_length() {
        let mut meter = LevelMeter::default();
        // 20 ms frames at 16 kHz are 320 samples: 500 finish one and start another.
        assert_eq!(meter.feed(&[0.0; 500], RATE).len(), 1);
        assert_eq!(meter.feed(&[0.0; 140], RATE).len(), 1);
        // 48 kHz frames are 960 samples.
        assert_eq!(LevelMeter::default().feed(&[0.0; 960], 48_000.0).len(), 1);
    }

    #[test]
    fn the_level_rises_quickly_and_falls_calmly() {
        let mut meter = LevelMeter::default();
        let loud = meter.feed(&tone(0.2, 0.2), RATE);
        assert!(loud[0] > 0.4, "most of the way up in one frame");
        let quiet = meter.feed(&silence(0.04), RATE);
        assert!(quiet[0] > 0.5, "falls back over several frames");
        let settled = meter.feed(&silence(1.0), RATE);
        assert_eq!(settled.last(), Some(&0.0), "long silence settles on 0");
    }

    #[test]
    fn silence_room_noise_and_a_click_are_not_speech() {
        let mut meter = LevelMeter::default();
        meter.feed(&silence(3.0), RATE);
        assert!(!meter.heard_speech());
        // -64 dBFS, under the floor.
        meter.feed(&tone(0.0006 * 2f32.sqrt(), 3.0), RATE);
        assert!(!meter.heard_speech());
        meter.feed(&tone(0.3, 0.04), RATE);
        meter.feed(&silence(1.0), RATE);
        assert!(!meter.heard_speech());
    }

    #[test]
    fn a_word_is_speech_and_syllables_add_up_across_pauses() {
        let mut meter = LevelMeter::default();
        meter.feed(&silence(0.5), RATE);
        meter.feed(&tone(0.05, 0.15), RATE);
        assert!(meter.heard_speech());

        let mut syllables = LevelMeter::default();
        for _ in 0..4 {
            let mut samples = tone(0.05, 0.03);
            samples.extend(silence(0.2));
            syllables.feed(&samples, RATE);
        }
        assert!(syllables.heard_speech(), "four short syllables make 0.12 s");
    }
}
