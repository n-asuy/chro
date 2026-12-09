//! Tracks the lifecycle of agent runs as hook events arrive.

use std::collections::HashMap;

use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRunState {
    Starting,
    Running,
    AwaitingApproval,
    Completed,
    Failed,
}

#[derive(Default)]
pub struct AgentLifecycle {
    runs: HashMap<Uuid, AgentRunState>,
}

impl AgentLifecycle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, run: Uuid, state: AgentRunState) {
        self.runs.insert(run, state);
    }

    pub fn state(&self, run: Uuid) -> Option<AgentRunState> {
        self.runs.get(&run).copied()
    }

    pub fn active(&self) -> usize {
        self.runs
            .values()
            .filter(|s| matches!(s, AgentRunState::Starting | AgentRunState::Running))
            .count()
    }
}
