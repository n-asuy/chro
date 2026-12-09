//! Projects an append-only transcript into the compact, view-ready shape the
//! chat view renders. Keeping projection separate from persistence means the
//! stored form can evolve without touching rendering.

/// A rendered transcript line, already resolved to display text and role.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectedTurn {
    pub role: TurnRole,
    pub text: String,
    /// True while the model is still streaming this turn.
    pub streaming: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnRole {
    User,
    Assistant,
    Tool,
    System,
}

/// The projection of one session's transcript.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TranscriptProjection {
    pub turns: Vec<ProjectedTurn>,
    pub revision: u64,
}

impl TranscriptProjection {
    /// Append a turn and advance the revision.
    pub fn push(&mut self, turn: ProjectedTurn) {
        self.turns.push(turn);
        self.revision += 1;
    }

    /// Mark the last turn as no longer streaming (the model finished).
    pub fn finish_last(&mut self) {
        if let Some(last) = self.turns.last_mut() {
            last.streaming = false;
            self.revision += 1;
        }
    }
}
