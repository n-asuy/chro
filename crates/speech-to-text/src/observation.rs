//! A shell-independent, coalescing view of the current dictation gesture.
use serde::Serialize;
use tokio::sync::watch;

/// Lifecycle of a dictation gesture, including permission and final recognition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionStatus {
    #[default]
    Idle,
    Starting,
    Listening,
    Finalizing,
    Error,
}

/// Latest gesture state. Owners and generations prevent routing into a new target.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionSnapshot {
    pub owner: Option<String>,
    pub generation: u64,
    pub status: SessionStatus,
    /// Most recent normalized input level (0..=1); zero outside capture.
    pub level: f32,
    /// Complete current partial, replacing the previous partial each time.
    pub partial_text: String,
    pub error: Option<String>,
}

#[derive(Clone)]
pub(crate) struct Observation(watch::Sender<SessionSnapshot>);

impl Default for Observation {
    fn default() -> Self {
        Self(watch::channel(SessionSnapshot::default()).0)
    }
}

impl Observation {
    pub fn snapshot(&self) -> SessionSnapshot {
        self.0.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<SessionSnapshot> {
        self.0.subscribe()
    }

    pub fn begin(&self, owner: &str, generation: u64) {
        self.0.send_replace(SessionSnapshot {
            owner: Some(owner.into()),
            generation,
            status: SessionStatus::Starting,
            ..Default::default()
        });
    }

    pub fn update(&self, owner: &str, generation: u64, update: impl FnOnce(&mut SessionSnapshot)) {
        self.0.send_if_modified(|state| {
            if state.owner.as_deref() != Some(owner)
                || state.generation != generation
                || matches!(state.status, SessionStatus::Idle | SessionStatus::Error)
            {
                return false;
            }
            update(state);
            true
        });
    }

    pub fn capture_levels(
        &self,
        owner: &str,
        generation: u64,
        levels: &[f32],
        publish: impl FnOnce(&[f32]),
    ) {
        let levels: Vec<_> = levels
            .iter()
            .map(|level| {
                if level.is_finite() {
                    level.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            })
            .collect();
        self.update(owner, generation, |state| {
            if matches!(
                state.status,
                SessionStatus::Starting | SessionStatus::Listening
            ) {
                state.level = levels.last().copied().unwrap_or(0.0);
                publish(&levels);
            }
        });
    }

    pub fn partial(
        &self,
        owner: &str,
        generation: u64,
        pieces: &[String],
        publish: impl FnOnce(&str),
    ) {
        self.update(owner, generation, |state| {
            state.partial_text = crate::transcript::join_pieces(pieces);
            publish(&state.partial_text);
        });
    }

    pub fn complete(
        &self,
        owner: &str,
        generation: u64,
        text: String,
        error: Option<String>,
    ) -> bool {
        let mut completed = false;
        self.update(owner, generation, |state| {
            completed = state.status == SessionStatus::Finalizing;
            if completed {
                state.status = if error.is_some() {
                    SessionStatus::Error
                } else {
                    SessionStatus::Idle
                };
                state.level = 0.0;
                state.partial_text = text;
                state.error = error;
            }
        });
        completed
    }

    pub fn cancel(&self, owner: &str) {
        self.0.send_if_modified(|state| {
            if state.owner.as_deref() != Some(owner) {
                return false;
            }
            state.status = SessionStatus::Idle;
            state.level = 0.0;
            state.partial_text.clear();
            state.error = None;
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn subscriptions_keep_latest_state_without_a_receiver_and_coalesce_levels() {
        let observation = Observation::default();
        observation.begin("edge", 1);
        let mut subscription = observation.subscribe();
        assert_eq!(subscription.borrow().status, SessionStatus::Starting);
        observation.update("edge", 1, |state| state.status = SessionStatus::Listening);
        observation.capture_levels("edge", 1, &[0.2, 0.8], |_| {});
        subscription.changed().await.unwrap();
        assert_eq!(subscription.borrow_and_update().level, 0.8);
        assert!(!subscription.has_changed().unwrap());
    }

    #[test]
    fn cancelled_and_superseded_callbacks_cannot_publish_words_or_completion() {
        let observation = Observation::default();
        observation.begin("edge", 1);
        observation.update("edge", 1, |state| state.status = SessionStatus::Finalizing);
        observation.cancel("other");
        assert_eq!(observation.snapshot().status, SessionStatus::Finalizing);
        observation.cancel("edge");
        assert!(!observation.complete("edge", 1, "late".into(), None));
        observation.partial("edge", 1, &["late".into()], |_| panic!("cancelled words"));
        assert_eq!(observation.snapshot().partial_text, "");
        observation.begin("edge", 2);
        assert!(!observation.complete("edge", 1, "old".into(), None));
        observation.capture_levels("edge", 1, &[1.0], |_| panic!("stale levels"));
        assert_eq!(observation.snapshot().level, 0.0);
        assert_eq!(observation.snapshot().generation, 2);
    }

    #[test]
    fn levels_are_normalized_and_stop_publishing_after_capture() {
        let observation = Observation::default();
        observation.begin("edge", 1);
        observation.capture_levels("edge", 1, &[f32::NAN, -0.3, 2.0], |levels| {
            assert_eq!(levels, &[0.0, 0.0, 1.0]);
        });
        assert_eq!(observation.snapshot().level, 1.0);
        observation.update("edge", 1, |state| {
            state.status = SessionStatus::Finalizing;
            state.level = 0.0;
        });
        observation.capture_levels("edge", 1, &[1.0], |_| panic!("capture already ended"));
        observation.cancel("edge");
        observation.capture_levels("edge", 1, &[1.0], |_| panic!("cancelled capture"));
        assert_eq!(observation.snapshot().level, 0.0);
    }

    #[test]
    fn partials_replace_and_final_errors_preserve_readable_text() {
        let observation = Observation::default();
        observation.begin("edge", 1);
        observation.partial("edge", 1, &["first".into()], |_| {});
        observation.partial("edge", 1, &["revised".into(), "words".into()], |text| {
            assert_eq!(text, "revised words")
        });
        assert_eq!(observation.snapshot().partial_text, "revised words");
        observation.update("edge", 1, |state| state.status = SessionStatus::Finalizing);
        assert!(observation.complete("edge", 1, "readable words".into(), Some("failed".into())));
        let snapshot = observation.snapshot();
        assert_eq!(snapshot.status, SessionStatus::Error);
        assert_eq!(snapshot.partial_text, "readable words");
        assert_eq!(snapshot.error.as_deref(), Some("failed"));
        assert_eq!(snapshot.level, 0.0);
    }
}
