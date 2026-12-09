//! Owner-scoped events for native microphone clients, independent of any UI.

/// One-to-one event contract for a talk gesture or composer recording.
#[derive(Clone, Debug, PartialEq)]
pub enum SessionEvent {
    Listening,
    /// Replaces the previous partial in full.
    Partial(String),
    /// Chronological normalized input levels, each in 0..=1.
    Levels(Vec<f32>),
    /// Final joined text, emitted only after recognition completes.
    Stopped(String),
    /// Microphone permission is denied or another gesture owns the microphone.
    Blocked,
    ModelMissing,
    Unavailable(String),
    Failed(String),
}

/// Filter both identity fields when routing events to a reused owner string.
#[derive(Clone, Debug, PartialEq)]
pub struct OwnerEvent {
    pub owner: String,
    pub generation: u64,
    pub event: SessionEvent,
}

impl From<&crate::Transcript> for SessionEvent {
    fn from(transcript: &crate::Transcript) -> Self {
        match &transcript.error {
            Some(reason) => Self::Failed(reason.clone()),
            None => Self::Stopped(crate::transcript::join_pieces(&transcript.pieces)),
        }
    }
}
