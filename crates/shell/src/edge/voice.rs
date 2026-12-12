//! The edge's voice gesture over the host's dictation (`Media::voice`).
//! The host owns recognition, models and microphone permissions; the edge
//! owns gestures, target capture, presentation and sending. Every gesture
//! has its own owner and generation, so a late event of an earlier gesture
//! never reaches a newer one.

use std::collections::VecDeque;

use ui_core::host::VoiceEvent;

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Listening,
    Partial(String),
    Levels(Vec<f32>),
    /// The final text of a successful recognition.
    Stopped(String),
    Blocked,
    ModelMissing,
    Unavailable(String),
    /// Recognition failed; any partial text is not sent.
    Failed(String),
}

#[derive(Default)]
pub struct Session {
    owner: Option<String>,
    generation: u64,
    pub stopping: bool,
    events: VecDeque<Event>,
}

impl Session {
    /// Begins a gesture in `window_id`; the host's start carries the owner
    /// and generation returned.
    pub fn begin(&mut self, window_id: &str) -> (String, u64) {
        self.generation += 1;
        let owner = format!("{window_id}:edge:{}", self.generation);
        self.owner = Some(owner.clone());
        self.stopping = false;
        self.events.clear();
        (owner, self.generation)
    }

    /// The owner to stop, once per gesture.
    pub fn stop(&mut self) -> Option<String> {
        if self.stopping {
            return None;
        }
        let owner = self.owner.clone()?;
        self.stopping = true;
        Some(owner)
    }

    /// Ends the gesture; the owner to cancel, if one was live. Its later
    /// events are ignored.
    pub fn cancel(&mut self) -> Option<String> {
        self.stopping = false;
        self.events.clear();
        self.owner.take()
    }

    /// Takes `event` when it belongs to the live gesture; `false` leaves it
    /// to its owner.
    pub fn receive(&mut self, event: &VoiceEvent) -> bool {
        let owns = |owner: &str, generation: u64| {
            self.owner.as_deref() == Some(owner) && self.generation == generation
        };
        let mapped = match event {
            VoiceEvent::Started { owner, generation } if owns(owner, *generation) => {
                Some(Event::Listening)
            }
            VoiceEvent::Partial {
                owner,
                generation,
                pieces,
            } if owns(owner, *generation) => {
                Some(Event::Partial(ui_core::speech_text::join_pieces(pieces)))
            }
            VoiceEvent::Level {
                owner,
                generation,
                levels,
                ..
            } if owns(owner, *generation) => Some(Event::Levels(levels.clone())),
            VoiceEvent::Final {
                owner,
                generation,
                pieces,
                error,
            } if owns(owner, *generation) => Some(match error {
                None => Event::Stopped(ui_core::speech_text::join_pieces(pieces)),
                Some(error) => Event::Failed(error.clone()),
            }),
            VoiceEvent::Blocked {
                owner,
                generation,
                reason,
            } if owns(owner, *generation) => match reason.as_str() {
                crate::voice_reason::CANCELLED => None,
                crate::voice_reason::MODEL_MISSING => Some(Event::ModelMissing),
                crate::voice_reason::MICROPHONE
                | crate::voice_reason::SCREEN_RECORDING
                | crate::voice_reason::BUSY => Some(Event::Blocked),
                other => Some(Event::Unavailable(other.to_owned())),
            },
            VoiceEvent::Stopped { owner, generation } if owns(owner, *generation) => None,
            _ => return false,
        };
        self.events.extend(mapped);
        true
    }

    /// Events wait for the edge to take them.
    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }

    pub fn drain(&mut self) -> Vec<Event> {
        self.events.drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn final_event(owner: &str, generation: u64, error: Option<&str>) -> VoiceEvent {
        VoiceEvent::Final {
            owner: owner.into(),
            generation,
            pieces: vec!["final".into()],
            error: error.map(Into::into),
        }
    }

    #[test]
    fn every_owner_event_maps_once_without_turning_failures_into_text() {
        let mut session = Session::default();
        let (owner, generation) = session.begin("edge");
        let blocked = |reason: &str| VoiceEvent::Blocked {
            owner: owner.clone(),
            generation,
            reason: reason.into(),
        };
        for (event, expected) in [
            (
                VoiceEvent::Started {
                    owner: owner.clone(),
                    generation,
                },
                Some(Event::Listening),
            ),
            (
                VoiceEvent::Partial {
                    owner: owner.clone(),
                    generation,
                    pieces: vec!["replace".into()],
                },
                Some(Event::Partial("replace".into())),
            ),
            (
                VoiceEvent::Level {
                    owner: owner.clone(),
                    generation,
                    levels: vec![0.0, 0.5, 1.0],
                    interval_ms: 33.0,
                },
                Some(Event::Levels(vec![0.0, 0.5, 1.0])),
            ),
            (
                final_event(&owner, generation, None),
                Some(Event::Stopped("final".into())),
            ),
            (
                final_event(&owner, generation, Some("recognition timeout")),
                Some(Event::Failed("recognition timeout".into())),
            ),
            (
                blocked(crate::voice_reason::MICROPHONE),
                Some(Event::Blocked),
            ),
            (blocked(crate::voice_reason::BUSY), Some(Event::Blocked)),
            (
                blocked(crate::voice_reason::MODEL_MISSING),
                Some(Event::ModelMissing),
            ),
            (blocked("input"), Some(Event::Unavailable("input".into()))),
            (blocked(crate::voice_reason::CANCELLED), None),
        ] {
            assert!(session.receive(&event));
            assert_eq!(session.drain(), expected.into_iter().collect::<Vec<_>>());
        }
    }

    #[test]
    fn stale_generations_and_foreign_owners_cannot_reach_a_new_gesture() {
        let mut session = Session::default();
        let (old, old_generation) = session.begin("edge");
        let (new, generation) = session.begin("edge");
        assert!(!session.receive(&final_event(&old, old_generation, None)));
        assert!(!session.receive(&final_event("main:composer", generation, None)));
        assert!(!session.receive(&final_event(&new, old_generation, None)));
        assert!(session.receive(&final_event(&new, generation, None)));
        assert_eq!(session.drain(), [Event::Stopped("final".into())]);
    }

    #[test]
    fn a_cancelled_gesture_cannot_deliver_a_late_result_to_the_next() {
        let mut session = Session::default();
        let (owner, generation) = session.begin("edge");
        assert_eq!(session.cancel(), Some(owner.clone()));
        assert!(!session.receive(&final_event(&owner, generation, None)));
        assert!(session.drain().is_empty());
        assert_eq!(session.cancel(), None);
    }

    #[test]
    fn a_gesture_stops_once() {
        let mut session = Session::default();
        let (owner, _) = session.begin("edge");
        assert_eq!(session.stop(), Some(owner));
        assert_eq!(session.stop(), None);
    }
}
