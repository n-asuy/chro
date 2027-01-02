//! A composer's dictation, independent of UI focus: which composer it
//! writes into, its phase, and the completion a final transcript makes.
//! Times are host clock ticks.

use std::time::Duration;

use ui_core::host::{SpeechModel, Tick};
use workspace::TabId;

pub fn shortcut(key: &str, command: bool, shift: bool, control: bool, alt: bool) -> bool {
    key.eq_ignore_ascii_case("d") && command && shift && !control && !alt
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Starting,
    Recording,
    Reading,
}

pub struct Flow {
    pub target: Option<TabId>,
    pub phase: Phase,
    pub generation: u64,
    pub since: Tick,
    pub captured: Duration,
    pub send: bool,
}

impl Default for Flow {
    fn default() -> Self {
        Self {
            target: None,
            phase: Phase::Idle,
            generation: 0,
            since: Tick(0),
            captured: Duration::ZERO,
            send: false,
        }
    }
}

pub struct Completion {
    pub target: TabId,
    pub text: String,
    pub error: Option<String>,
    pub send: bool,
}

impl Flow {
    pub fn begin(&mut self, target: TabId, now: Tick) -> u64 {
        self.generation += 1;
        self.target = Some(target);
        self.phase = Phase::Starting;
        self.since = now;
        self.captured = Duration::ZERO;
        self.send = false;
        self.generation
    }

    pub fn started(&mut self, generation: u64, now: Tick) -> bool {
        if self.generation != generation || self.phase != Phase::Starting {
            return false;
        }
        self.phase = Phase::Recording;
        self.since = now;
        true
    }

    pub fn finish(&mut self, send: bool, now: Tick) -> Option<(TabId, u64)> {
        self.send |= send;
        if self.phase != Phase::Recording {
            return None;
        }
        self.captured = now.saturating_duration_since(self.since);
        self.phase = Phase::Reading;
        Some((self.target?, self.generation))
    }

    pub fn cancel(&mut self) -> Option<TabId> {
        let target = self.target.take();
        self.generation += 1;
        self.phase = Phase::Idle;
        self.send = false;
        target
    }

    /// The final transcript of recording `generation`: its pieces and the
    /// error that cut it short, if any.
    pub fn complete(
        &mut self,
        generation: u64,
        pieces: &[String],
        error: Option<String>,
    ) -> Option<Completion> {
        if self.generation != generation || self.phase != Phase::Reading {
            return None;
        }
        let target = self.target.take()?;
        self.phase = Phase::Idle;
        let text = ui_core::speech_text::join_pieces(pieces);
        Some(Completion {
            target,
            send: self.send && error.is_none(),
            text,
            error,
        })
    }
}

/// What the host last reported about speech on this machine.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceStatus {
    /// Whether this machine can dictate at all.
    pub supported: bool,
    pub model: SpeechModel,
    pub total_bytes: u64,
    /// Language codes with their names.
    pub languages: Vec<(String, String)>,
}

#[derive(Default)]
pub struct State {
    pub(crate) connection: Option<crate::dictation_control::Form>,
    pub flow: Flow,
    pub voice: Option<VoiceStatus>,
    pub subscribed: bool,
    pub levels: std::collections::VecDeque<f32>,
    pub partial: String,
    pub notice: Option<(TabId, Notice)>,
}

impl State {
    pub fn model_installed(&self) -> bool {
        self.voice
            .as_ref()
            .is_some_and(|voice| voice.model == SpeechModel::Installed)
    }

    pub fn languages(&self) -> &[(String, String)] {
        self.voice
            .as_ref()
            .map_or(&[], |voice| voice.languages.as_slice())
    }
}

#[derive(Clone)]
pub enum Notice {
    Model,
    Blocked,
    Silent,
    Failed(String),
}

/// The composer the dictation shortcut writes into: the focused composer,
/// else the last used window composer, else the first window composer. A
/// card composer takes the shortcut only while focused.
pub fn shortcut_target(
    focused: Option<TabId>,
    last_window: Option<TabId>,
    windows: &[TabId],
    cards: &[TabId],
) -> Option<TabId> {
    if let Some(focused) = focused.filter(|tab| windows.contains(tab) || cards.contains(tab)) {
        return Some(focused);
    }
    last_window
        .filter(|tab| windows.contains(tab))
        .or_else(|| windows.first().copied())
}

/// The speech model's state in a few words, for a settings row's value.
pub fn model_summary(model: &SpeechModel, total_bytes: u64, ja: bool) -> String {
    match model {
        SpeechModel::Absent => format!("{:.2} GB", total_bytes as f64 / 1e9),
        SpeechModel::Downloading { received_bytes } => {
            let percent = received_bytes
                .saturating_mul(100)
                .checked_div(total_bytes)
                .unwrap_or(0);
            format!("{}%", percent.min(100))
        }
        SpeechModel::Failed(_) => if ja {
            "ダウンロード失敗"
        } else {
            "Failed"
        }
        .into(),
        SpeechModel::Installed => if ja { "準備完了" } else { "Ready" }.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_model_summary_fits_one_settings_row_in_each_state() {
        let total = 2_520_000_000;
        let summary = |model, ja| model_summary(&model, total, ja);
        assert_eq!(summary(SpeechModel::Absent, false), "2.52 GB");
        assert_eq!(
            summary(
                SpeechModel::Downloading {
                    received_bytes: 1_084_000_000
                },
                false
            ),
            "43%"
        );
        assert_eq!(
            summary(SpeechModel::Downloading { received_bytes: 0 }, false),
            "0%"
        );
        assert_eq!(
            summary(SpeechModel::Failed("network".into()), false),
            "Failed"
        );
        assert_eq!(summary(SpeechModel::Installed, false), "Ready");
        assert_eq!(
            summary(SpeechModel::Failed(String::new()), true),
            "ダウンロード失敗"
        );
        assert_eq!(summary(SpeechModel::Installed, true), "準備完了");
        assert_eq!(
            model_summary(&SpeechModel::Downloading { received_bytes: 5 }, 0, false),
            "0%"
        );
    }

    #[test]
    fn card_shortcuts_require_focus_and_keep_the_window_fallback() {
        let window = TabId::new();
        let card = TabId::new();
        assert_eq!(
            shortcut_target(Some(card), Some(window), &[window], &[card]),
            Some(card)
        );
        assert_eq!(
            shortcut_target(None, Some(card), &[window], &[card]),
            Some(window)
        );
        assert_eq!(shortcut_target(None, None, &[], &[card]), None);
        assert_eq!(shortcut_target(Some(card), None, &[], &[card]), Some(card));
    }

    fn tab() -> TabId {
        TabId::new()
    }

    fn words(text: &str) -> Vec<String> {
        vec![text.into()]
    }

    fn at(seconds: u64) -> Tick {
        Tick(seconds * 1_000_000)
    }

    #[test]
    fn only_the_dictation_chord_is_reserved() {
        assert!(shortcut("D", true, true, false, false));
        for (command, shift, control, alt) in [
            (false, true, false, false),
            (true, false, false, false),
            (true, true, true, false),
            (true, true, false, true),
        ] {
            assert!(!shortcut("d", command, shift, control, alt));
        }
        assert!(!shortcut("a", true, true, false, false));
    }

    #[test]
    fn the_clock_starts_with_capture_and_freezes_before_transcription() {
        let mut f = Flow::default();
        let g = f.begin(tab(), at(0));
        f.started(g, at(20));
        assert_eq!(f.since, at(20));
        f.finish(false, at(23));
        assert_eq!(f.captured.as_secs(), 3);
    }

    #[test]
    fn a_recording_keeps_its_original_target_and_finishes_only_once() {
        let mut f = Flow::default();
        let a = tab();
        let other = tab();
        let g = f.begin(a, at(0));
        assert!(f.started(g, at(0)));
        assert_ne!(f.target, Some(other));
        assert_eq!(f.finish(false, at(1)), Some((a, g)));
        assert_eq!(f.finish(false, at(1)), None);
        let c = f.complete(g, &words("こんにちは。"), None).unwrap();
        assert_eq!(c.target, a);
        assert_eq!(c.text, "こんにちは。");
        assert!(f.complete(g, &words("late"), None).is_none());
    }

    #[test]
    fn cancelled_start_and_late_final_cannot_reach_a_new_draft() {
        let mut f = Flow::default();
        let g = f.begin(tab(), at(0));
        f.cancel();
        assert!(!f.started(g, at(0)));
        let next = f.begin(tab(), at(0));
        f.started(next, at(0));
        f.finish(false, at(1));
        f.cancel();
        assert!(f.complete(next, &words("late"), None).is_none());
    }

    #[test]
    fn sending_waits_for_words_and_partial_failures_preserve_text_but_hold_submission() {
        let mut f = Flow::default();
        let a = tab();
        let g = f.begin(a, at(0));
        f.started(g, at(0));
        f.finish(true, at(1));
        let c = f
            .complete(g, &["読めた。".into()], Some("out of memory".into()))
            .unwrap();
        assert_eq!(c.text, "読めた。");
        assert!(!c.send);
        assert_eq!(c.error.as_deref(), Some("out of memory"));
        let g = f.begin(a, at(2));
        f.started(g, at(2));
        f.finish(true, at(3));
        assert!(f.complete(g, &words("send"), None).unwrap().send);
    }

    #[test]
    fn a_known_installed_model_is_needed_to_dictate() {
        let mut state = State::default();
        assert!(!state.model_installed());
        state.voice = Some(VoiceStatus {
            supported: true,
            model: SpeechModel::Installed,
            total_bytes: 0,
            languages: vec![("ja".into(), "日本語".into())],
        });
        assert!(state.model_installed());
        assert_eq!(state.languages()[0].0, "ja");
    }
}
