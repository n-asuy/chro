//! Wire types of `agy --print --output-format stream-json`, the log format of
//! the Antigravity runs chro made before it drove the CLI over ACP.
//!
//! Every stdout line is one JSON object tagged by `event`:
//!
//! - `init`: the conversation id and the tool set, first line of every run;
//! - `step_update`: a step of the trajectory changed state. A step is a user
//!   input, an agent response (whose text arrives as `text_delta` chunks while
//!   the step is `ACTIVE`), a tool call (`ACTIVE` when it starts, a terminal
//!   state with `tool_info.output` when it ends) or a system message;
//! - `result`: the turn ended, with `status` `SUCCESS` or `ERROR`.
//!
//! Fields chro does not read are ignored, and unknown events or step types
//! deserialize into catch-all variants so a newer CLI never breaks a run.

use serde::Deserialize;
use serde_json::Value;

/// One stdout line.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AgyEvent {
    Init {
        #[serde(default)]
        conversation_id: String,
    },
    StepUpdate {
        step_update: StepUpdate,
    },
    Result {
        result: TurnResult,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StepUpdate {
    #[serde(default)]
    pub conversation_id: String,
    pub step_index: u64,
    pub state: StepState,
    pub step_type: StepType,
    #[serde(default)]
    pub text_delta: Option<String>,
    #[serde(default)]
    pub tool_name: Option<String>,
    #[serde(default)]
    pub tool_info: Option<ToolInfo>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StepState {
    Pending,
    Active,
    Done,
    Error,
    Failed,
    Canceled,
    Cancelled,
    Interrupted,
    #[serde(other)]
    Unknown,
}

impl StepState {
    /// The step ended without doing what it set out to do.
    pub fn is_failure(self) -> bool {
        matches!(
            self,
            Self::Error | Self::Failed | Self::Canceled | Self::Cancelled | Self::Interrupted
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepType {
    UserInput,
    AgentResponse,
    Tool,
    SystemMessage,
    ErrorMessage,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ToolInfo {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub parameters: Value,
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TurnResult {
    #[serde(default)]
    pub conversation_id: String,
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub denied_actions: Vec<Value>,
}

impl TurnResult {
    pub fn succeeded(&self) -> bool {
        self.status == "SUCCESS"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_events_and_step_types_are_tolerated() {
        let event: AgyEvent = serde_json::from_str(r#"{"event":"heartbeat"}"#).unwrap();
        assert!(matches!(event, AgyEvent::Other));

        let event: AgyEvent = serde_json::from_str(
            r#"{"event":"step_update","step_update":{"step_index":3,"state":"WAITING","step_type":"browser_frame"}}"#,
        )
        .unwrap();
        let AgyEvent::StepUpdate { step_update } = event else {
            panic!("expected step update");
        };
        assert_eq!(step_update.state, StepState::Unknown);
        assert_eq!(step_update.step_type, StepType::Other);
    }
}
