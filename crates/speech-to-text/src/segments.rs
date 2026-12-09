//! Cutting a recording into the pieces the recognizer reads, and shaping a
//! piece the way it hears best.
//!
//! A short dictation is one piece, read once when it ends. A long one is cut
//! at the speaker's own pauses while it is still running, so each piece is
//! already read by the time the next one is spoken and finishing never waits
//! for more than the last of them. Pure bookkeeping over samples.

use super::languages::RECOGNIZER_RATE;

/// Samples are judged in frames of this length.
const FRAME_SECONDS: f64 = 0.02;

/// From this long on, a piece ends at the next pause.
const CUT_AFTER_SECONDS: f64 = 14.0;

/// Nobody pauses: a piece this long is cut at its quietest point.
const CUT_AT_SECONDS: f64 = 28.0;

/// Quiet this long is a pause rather than a gap between words.
const PAUSE_SECONDS: f64 = 0.4;

/// RMS below this is never speech (the level meter's floor, -55 dBFS).
const SILENCE_RMS: f32 = 0.0018;

/// A frame this much quieter than the piece's loud frames is quiet.
const QUIET_SHARE: f32 = 0.12;

/// Less speech than this is a keystroke or a cough.
const MIN_SPEECH_SECONDS: f64 = 0.1;

/// Silence added on each side: a word flush against the start reads wrong.
const PAD_SECONDS: f64 = 1.0;

/// The peak a piece is brought to, since the recognizer does not normalize.
const PEAK: f32 = 0.7;

/// Collects samples and hands back pieces that are ready to be read.
#[derive(Debug)]
pub struct Segmenter {
    rate: f64,
    frame: usize,
    samples: Vec<f32>,
    /// RMS of each complete frame of `samples`.
    frames: Vec<f32>,
}

impl Segmenter {
    pub fn new(rate: f64) -> Self {
        Self {
            rate,
            frame: ((rate * FRAME_SECONDS).round() as usize).max(1),
            samples: Vec::new(),
            frames: Vec::new(),
        }
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// Add samples; returns a piece when one was completed.
    pub fn feed(&mut self, samples: &[f32]) -> Option<Vec<f32>> {
        self.samples.extend_from_slice(samples);
        while (self.frames.len() + 1) * self.frame <= self.samples.len() {
            let start = self.frames.len() * self.frame;
            self.frames
                .push(rms(&self.samples[start..start + self.frame]));
        }
        let at = self.cut_point()?;
        let rest = self.samples.split_off(at * self.frame);
        let piece = std::mem::replace(&mut self.samples, rest);
        let spoken = self.frames.drain(..at).collect::<Vec<_>>();
        has_speech(&spoken).then_some(piece)
    }

    /// The rest of the recording, unless nothing was said in it.
    pub fn finish(&mut self) -> Option<Vec<f32>> {
        let piece = std::mem::take(&mut self.samples);
        let frames = std::mem::take(&mut self.frames);
        has_speech(&frames).then_some(piece)
    }

    /// What has been said since the last piece, and how much of it is speech
    /// (in frames). `None` while nothing was said.
    pub fn unfinished(&self) -> Option<(Vec<f32>, usize)> {
        let spoken = spoken_frames(&self.frames);
        (spoken >= frames_in(MIN_SPEECH_SECONDS)).then(|| (self.samples.clone(), spoken))
    }

    /// The frame to cut before, when it is time to.
    fn cut_point(&self) -> Option<usize> {
        let total = self.frames.len();
        if total < frames_in(CUT_AFTER_SECONDS) {
            return None;
        }
        let pause = frames_in(PAUSE_SECONDS);
        let quiet = quiet_below(&self.frames);
        if self.frames[total - pause..].iter().all(|&rms| rms < quiet) {
            return Some(total - pause / 2);
        }
        if total < frames_in(CUT_AT_SECONDS) {
            return None;
        }
        let from = frames_in(CUT_AFTER_SECONDS);
        let window = pause / 2;
        (from..total - window)
            .min_by(|&a, &b| {
                loudness(&self.frames[a..a + window])
                    .total_cmp(&loudness(&self.frames[b..b + window]))
            })
            .map(|start| start + window / 2)
    }
}

fn frames_in(seconds: f64) -> usize {
    (seconds / FRAME_SECONDS).round() as usize
}

fn rms(samples: &[f32]) -> f32 {
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    (sum / samples.len() as f64).sqrt() as f32
}

fn loudness(frames: &[f32]) -> f32 {
    frames.iter().sum()
}

/// The level that counts as quiet in these frames: a share of their loud
/// ones, so it follows the speaker and the room.
fn quiet_below(frames: &[f32]) -> f32 {
    let mut sorted = frames.to_vec();
    sorted.sort_unstable_by(f32::total_cmp);
    let loud = sorted[sorted.len() * 9 / 10];
    (loud * QUIET_SHARE).max(SILENCE_RMS)
}

fn has_speech(frames: &[f32]) -> bool {
    spoken_frames(frames) >= frames_in(MIN_SPEECH_SECONDS)
}

fn spoken_frames(frames: &[f32]) -> usize {
    frames.iter().filter(|&&rms| rms > SILENCE_RMS).count()
}

/// A piece as the recognizer hears best: at its rate, brought to an even
/// peak, seated between silence.
pub fn conditioned(piece: &[f32], rate: f64) -> Vec<f32> {
    let heard = resample(piece, rate, RECOGNIZER_RATE);
    let peak = heard.iter().fold(0.0f32, |max, s| max.max(s.abs()));
    let gain = if peak > 0.0 { PEAK / peak } else { 1.0 };
    let pad = (RECOGNIZER_RATE * PAD_SECONDS) as usize;
    let mut out = vec![0.0; heard.len() + 2 * pad];
    for (seat, sample) in out[pad..].iter_mut().zip(&heard) {
        *seat = sample * gain;
    }
    out
}

/// Windowed-sinc resampling, band-limited to the lower of the two rates.
fn resample(input: &[f32], from: f64, to: f64) -> Vec<f32> {
    /// Zero crossings of the kernel on each side.
    const LOBES: f64 = 16.0;
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = to / from;
    let cutoff = ratio.min(1.0);
    let reach = LOBES / cutoff;
    let length = (input.len() as f64 * ratio).round() as usize;
    (0..length)
        .map(|i| {
            let center = i as f64 / ratio;
            let first = (center - reach).ceil().max(0.0) as usize;
            let last = ((center + reach).floor() as usize).min(input.len() - 1);
            let mut sum = 0.0;
            for (j, &sample) in input.iter().enumerate().take(last + 1).skip(first) {
                let x = j as f64 - center;
                sum += f64::from(sample) * cutoff * sinc(cutoff * x) * hann(x / reach);
            }
            sum as f32
        })
        .collect()
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-9 {
        return 1.0;
    }
    let angle = std::f64::consts::PI * x;
    angle.sin() / angle
}

fn hann(x: f64) -> f64 {
    0.5 * (1.0 + (std::f64::consts::PI * x).cos())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 16_000.0;

    fn tone(seconds: f64, amplitude: f32) -> Vec<f32> {
        (0..(seconds * RATE) as usize)
            .map(|i| amplitude * (i as f32 * 0.2).sin())
            .collect()
    }

    /// Feed in 100 ms buffers, as the microphone does; returns the pieces.
    fn feed(segmenter: &mut Segmenter, samples: &[f32]) -> Vec<Vec<f32>> {
        samples
            .chunks(1600)
            .filter_map(|chunk| segmenter.feed(chunk))
            .collect()
    }

    #[test]
    fn a_short_dictation_is_one_piece_whatever_its_pauses() {
        let mut segmenter = Segmenter::new(RATE);
        let mut audio = tone(3.0, 0.2);
        audio.extend(tone(1.0, 0.0));
        audio.extend(tone(3.0, 0.2));
        assert!(feed(&mut segmenter, &audio).is_empty());
        assert_eq!(segmenter.finish().unwrap().len(), audio.len());
    }

    #[test]
    fn a_long_one_is_cut_in_the_first_pause_after_it_is_long_enough() {
        let mut segmenter = Segmenter::new(RATE);
        let mut audio = tone(16.0, 0.2);
        audio.extend(tone(0.6, 0.0));
        audio.extend(tone(4.0, 0.2));
        let pieces = feed(&mut segmenter, &audio);
        assert_eq!(pieces.len(), 1);
        let seconds = pieces[0].len() as f64 / RATE;
        assert!(
            (16.0..16.6).contains(&seconds),
            "cut inside the pause, at {seconds}"
        );
        let rest = segmenter.finish().unwrap();
        assert_eq!(
            pieces[0].len() + rest.len(),
            audio.len(),
            "no sample is lost"
        );
    }

    #[test]
    fn room_noise_under_the_voice_still_counts_as_a_pause() {
        let mut segmenter = Segmenter::new(RATE);
        let mut audio = tone(15.0, 0.3);
        audio.extend(tone(0.8, 0.01));
        assert_eq!(feed(&mut segmenter, &audio).len(), 1);
    }

    #[test]
    fn unbroken_speech_is_cut_at_its_quietest_point() {
        let mut segmenter = Segmenter::new(RATE);
        let mut audio = tone(20.0, 0.2);
        audio.extend(tone(0.2, 0.06));
        audio.extend(tone(9.0, 0.2));
        let pieces = feed(&mut segmenter, &audio);
        assert_eq!(pieces.len(), 1);
        let seconds = pieces[0].len() as f64 / RATE;
        assert!((20.0..20.2).contains(&seconds), "cut at {seconds}");
    }

    #[test]
    fn silence_is_never_handed_over() {
        let mut segmenter = Segmenter::new(RATE);
        assert!(feed(&mut segmenter, &tone(40.0, 0.0005)).is_empty());
        assert!(segmenter.finish().is_none());
        // A single click is not speech either.
        feed(&mut segmenter, &tone(0.04, 0.5));
        assert!(segmenter.finish().is_none());
    }

    #[test]
    fn what_is_unfinished_grows_with_speech_only() {
        let mut segmenter = Segmenter::new(RATE);
        assert!(segmenter.unfinished().is_none());
        feed(&mut segmenter, &tone(1.0, 0.2));
        let (samples, spoken) = segmenter.unfinished().unwrap();
        assert_eq!(samples.len(), RATE as usize);
        feed(&mut segmenter, &tone(1.0, 0.0));
        assert_eq!(segmenter.unfinished().unwrap().1, spoken);
        feed(&mut segmenter, &tone(1.0, 0.2));
        assert!(segmenter.unfinished().unwrap().1 > spoken);
    }

    #[test]
    fn finishing_leaves_nothing_for_the_next_recording() {
        let mut segmenter = Segmenter::new(RATE);
        feed(&mut segmenter, &tone(1.0, 0.2));
        assert!(segmenter.finish().is_some());
        assert!(segmenter.finish().is_none());
    }

    #[test]
    fn a_piece_is_padded_and_brought_to_an_even_peak() {
        let out = conditioned(&tone(1.0, 0.01), RATE);
        assert_eq!(out.len(), 3 * RATE as usize);
        assert!(out[..RATE as usize].iter().all(|&s| s == 0.0));
        let peak = out.iter().fold(0.0f32, |max, s| max.max(s.abs()));
        assert!((peak - PEAK).abs() < 0.01, "{peak}");
    }

    #[test]
    fn resampling_keeps_the_voice_and_drops_what_the_lower_rate_cannot_hold() {
        let sine = |hz: f64, rate: f64| -> Vec<f32> {
            (0..rate as usize)
                .map(|i| (std::f64::consts::TAU * hz * i as f64 / rate).sin() as f32)
                .collect()
        };
        for rate in [48_000.0, 44_100.0, 24_000.0] {
            let kept = resample(&sine(440.0, rate), rate, RECOGNIZER_RATE);
            assert_eq!(kept.len(), RECOGNIZER_RATE as usize);
            let expected = sine(440.0, RECOGNIZER_RATE);
            let worst = kept[1000..15_000]
                .iter()
                .zip(&expected[1000..15_000])
                .fold(0.0f32, |max, (a, b)| max.max((a - b).abs()));
            assert!(worst < 0.01, "{rate}: off by {worst}");
        }
        let aliased = resample(&sine(11_000.0, 48_000.0), 48_000.0, RECOGNIZER_RATE);
        assert!(rms(&aliased[1000..15_000]) < 0.01);
    }
}
