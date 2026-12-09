//! UI-facing agent hook and run-state values. The hook listener and run
//! lifecycle tracking stay with the desktop host, which converts its events
//! into these at its boundary. Field names and serde forms match the hook
//! wire payload.

use serde::{Deserialize, Serialize};

/// One lifecycle event posted by a coding agent's hook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookEvent {
    pub session: String,
    pub kind: String,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRunState {
    Starting,
    Running,
    AwaitingApproval,
    Completed,
    Failed,
}

impl AgentRunState {
    /// Classifies a hook event kind, ignoring case and surrounding
    /// whitespace. Kinds that carry no run state return `None`.
    pub fn from_hook_kind(kind: &str) -> Option<Self> {
        match kind.trim().to_ascii_lowercase().as_str() {
            "starting" | "start" => Some(Self::Starting),
            "running" | "progress" => Some(Self::Running),
            "approval" | "awaiting_approval" | "permission" | "question" => {
                Some(Self::AwaitingApproval)
            }
            "completed" | "complete" | "success" | "stopped" => Some(Self::Completed),
            "failed" | "failure" | "error" => Some(Self::Failed),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_event_keeps_its_wire_form() {
        let event: HookEvent =
            serde_json::from_str(r#"{"session":"s1","kind":"running"}"#).unwrap();
        assert_eq!(
            event,
            HookEvent {
                session: "s1".into(),
                kind: "running".into(),
                message: None,
            }
        );
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            serde_json::json!({ "session": "s1", "kind": "running", "message": null })
        );
        let with_message: HookEvent =
            serde_json::from_str(r#"{"session":"s1","kind":"server_error","message":"stopped"}"#)
                .unwrap();
        assert_eq!(with_message.message.as_deref(), Some("stopped"));
    }

    #[test]
    fn hook_kinds_map_to_run_states() {
        for (kind, state) in [
            ("starting", AgentRunState::Starting),
            ("start", AgentRunState::Starting),
            ("running", AgentRunState::Running),
            ("progress", AgentRunState::Running),
            ("approval", AgentRunState::AwaitingApproval),
            ("awaiting_approval", AgentRunState::AwaitingApproval),
            ("permission", AgentRunState::AwaitingApproval),
            ("question", AgentRunState::AwaitingApproval),
            ("completed", AgentRunState::Completed),
            ("complete", AgentRunState::Completed),
            ("success", AgentRunState::Completed),
            ("stopped", AgentRunState::Completed),
            ("failed", AgentRunState::Failed),
            ("failure", AgentRunState::Failed),
            ("error", AgentRunState::Failed),
            ("  Running \n", AgentRunState::Running),
        ] {
            assert_eq!(AgentRunState::from_hook_kind(kind), Some(state), "{kind:?}");
        }
        assert_eq!(AgentRunState::from_hook_kind("server_error"), None);
        assert_eq!(AgentRunState::from_hook_kind(""), None);
    }
}
