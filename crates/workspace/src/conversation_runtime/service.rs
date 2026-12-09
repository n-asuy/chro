//! The workspace-side conversation coordinator: tracks each bound session's
//! projection and routes save marks through the coalescer.

use std::collections::HashMap;
use std::time::Duration;

use crate::ids::ChatSessionId;

use super::projector::{ProjectedTurn, TranscriptProjection};
use super::save_coalescer::SaveCoalescer;

pub struct ConversationRuntime {
    projections: HashMap<ChatSessionId, TranscriptProjection>,
    coalescer: SaveCoalescer,
}

impl ConversationRuntime {
    pub fn new() -> Self {
        Self {
            projections: HashMap::new(),
            coalescer: SaveCoalescer::new(Duration::from_millis(250)),
        }
    }

    pub fn projection(&self, session: ChatSessionId) -> Option<&TranscriptProjection> {
        self.projections.get(&session)
    }

    /// Apply a projected turn to a session and mark it for a coalesced save.
    pub fn apply_turn(&mut self, session: ChatSessionId, turn: ProjectedTurn) {
        let proj = self.projections.entry(session).or_default();
        proj.push(turn);
        let revision = proj.revision;
        self.coalescer.mark(session, revision);
    }

    pub fn coalescer_mut(&mut self) -> &mut SaveCoalescer {
        &mut self.coalescer
    }
}

impl Default for ConversationRuntime {
    fn default() -> Self {
        Self::new()
    }
}
