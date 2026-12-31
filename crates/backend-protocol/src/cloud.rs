//! Moving a started session between this computer and Cloud, and the choice
//! about a cloud turn's result that was kept aside because the session's files
//! changed while the turn ran.
use crate::{RunId, TaskId};
use serde::{Deserialize, Serialize};

/// Where a session runs its next turn: this computer, Cloud, or a remote host.
pub use server_contract::{
    CloudVmMonthlyUsage, CloudVmResizeRequest, CloudVmRevisionRequest, CloudVmSessionActivity,
    CloudVmSessionSummary, CloudVmSize, CloudVmState, CloudVmView, ExecutionLocation,
};

/// What to do with a cloud result that waits for a choice.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum CloudResultChoice {
    /// Merge the result into the changes made on this computer.
    Merge,
    /// Take the result; the changes made here are set aside under a Git ref.
    Replace,
    /// Keep the changes made here; the result stays under its Git ref.
    Keep,
}

impl CloudResultChoice {
    /// The choices in the order the notice offers them.
    pub const ALL: [Self; 3] = [Self::Merge, Self::Replace, Self::Keep];
}

/// A cloud turn whose result waits for a choice. The server sends the whole
/// turn record; only the fields the desktop acts on are typed, and `outcome`
/// stays a string so values added later still decode.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CloudWaitingResult {
    pub task_run_id: RunId,
    pub task_id: TaskId,
    #[serde(default)]
    pub outcome: String,
}

/// What came of a choice about a waiting result.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct CloudResolution {
    pub outcome: String,
    /// Paths a merge left with conflict markers.
    #[serde(default)]
    pub conflicts: Vec<String>,
}
