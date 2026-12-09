//! Coalesces frequent transcript mutations into bounded persistence requests,
//! so a fast token stream does not issue one DB write per token.

use std::time::Duration;

use crate::ids::ChatSessionId;

/// A pending save for one session, marked dirty as events arrive and flushed
/// when the debounce window elapses.
#[derive(Clone, Copy, Debug)]
pub struct PendingSave {
    pub session: ChatSessionId,
    /// Revision at the last mark; persistence skips when nothing advanced.
    pub revision: u64,
}

#[derive(Debug)]
pub struct SaveCoalescer {
    debounce: Duration,
    pending: Vec<PendingSave>,
}

impl SaveCoalescer {
    pub fn new(debounce: Duration) -> Self {
        Self {
            debounce,
            pending: Vec::new(),
        }
    }

    pub fn debounce(&self) -> Duration {
        self.debounce
    }

    /// Mark a session dirty at a revision. A later mark for the same session
    /// supersedes the earlier one.
    pub fn mark(&mut self, session: ChatSessionId, revision: u64) {
        if let Some(p) = self.pending.iter_mut().find(|p| p.session == session) {
            p.revision = revision;
        } else {
            self.pending.push(PendingSave { session, revision });
        }
    }

    /// Take everything currently pending; the caller persists each.
    pub fn drain(&mut self) -> Vec<PendingSave> {
        std::mem::take(&mut self.pending)
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}
