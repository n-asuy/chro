//! Instance lifecycle acknowledgements shared by the runtime and its operator.
use serde::{Deserialize, Serialize};

/// A closed admission generation. Zero running runs acknowledges settlement.
/// `running_runs` retains the original field read by older instance operators.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuiesceAcknowledgement {
    pub running_runs: u32,
    pub generation: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResumeAcknowledgement {
    pub accepting_turns: bool,
    pub generation: u64,
}

/// The observed quiesce state. Only a decoded server acknowledgement may
/// establish Settled; a request or an unreachable server is not evidence.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuiesceState {
    #[default]
    Running,
    Requested,
    Busy {
        running_runs: u32,
    },
    Settled,
    Unknown,
}
