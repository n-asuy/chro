//! Settings projection for the per-agent launch configuration.

use backend_protocol::BaseCodingAgent;
use serde::Deserialize;
use ui_core::i18n::{Locale, TranslationKey as T};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(transparent)]
pub struct LaunchSettings(pub server_contract::AgentLaunchSettingsEnvelope);
impl From<server_contract::AgentLaunchSettingsEnvelope> for LaunchSettings {
    fn from(value: server_contract::AgentLaunchSettingsEnvelope) -> Self {
        Self(value)
    }
}
impl LaunchSettings {
    pub fn args(&self, agent: BaseCodingAgent) -> &str {
        self.0
            .launch_args
            .get(&agent.to_string())
            .map(String::as_str)
            .unwrap_or("")
    }
    pub fn question_tool(&self, agent: BaseCodingAgent) -> Option<bool> {
        let key = agent.to_string();
        self.0
            .question_tool
            .question_tool_agents
            .contains(&key)
            .then(|| !self.0.question_tool.question_tool_disabled.contains(&key))
    }
    /// Apply only the row a response belongs to. Concurrent row writes can
    /// return complete envelopes captured before another write finished.
    pub fn apply_agent(&mut self, agent: BaseCodingAgent, response: Self) {
        let key = agent.to_string();
        if let Some(args) = response.0.launch_args.get(&key) {
            self.0.launch_args.insert(key.clone(), args.clone());
        } else {
            self.0.launch_args.remove(&key);
        }
        self.0.question_tool.question_tool_agents = response.0.question_tool.question_tool_agents;
        self.0
            .question_tool
            .question_tool_disabled
            .retain(|value| value != &key);
        if response
            .0
            .question_tool
            .question_tool_disabled
            .contains(&key)
        {
            self.0.question_tool.question_tool_disabled.push(key);
        }
    }

    pub fn starts_open(&self, agent: BaseCodingAgent) -> bool {
        !self.args(agent).is_empty() || self.question_tool(agent) == Some(false)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchError {
    ReservedFlag(String),
    QuestionToolFlag,
    Unparseable,
    Save,
}
impl LaunchError {
    pub fn from_body(body: &str) -> Self {
        let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
        match value["error"]["code"].as_str() {
            Some("reserved_flag") => value["error"]["flag"]
                .as_str()
                .map(|flag| Self::ReservedFlag(flag.into()))
                .unwrap_or(Self::Save),
            Some("question_tool_flag") => Self::QuestionToolFlag,
            Some("unparseable") => Self::Unparseable,
            _ => Self::Save,
        }
    }
    pub fn message(&self, locale: Locale) -> String {
        let key = match self {
            Self::ReservedFlag(_) => T::AgentsLaunchArgsReservedFlag,
            Self::QuestionToolFlag => T::AgentsLaunchArgsQuestionToolFlag,
            Self::Unparseable => T::AgentsLaunchArgsUnparseable,
            Self::Save => T::AgentsLaunchArgsSaveError,
        };
        let text = locale.original_text(key);
        match self {
            Self::ReservedFlag(flag) => text.replace("{flag}", flag),
            _ => text.into(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct LaunchDraft {
    pub value: String,
    pub error: Option<LaunchError>,
}
impl LaunchDraft {
    pub fn new(saved: &str) -> Self {
        Self {
            value: saved.into(),
            error: None,
        }
    }
    pub fn change(&self, saved: &str) -> Option<String> {
        let next = self.value.trim();
        (next != saved).then(|| next.into())
    }
    pub fn revert(&mut self, saved: &str) {
        self.value = saved.into();
        self.error = None;
    }
}

/// Keep independent fields in separate writes so an invalid argument cannot
/// prevent a queued question switch from being saved. Repeated edits to one
/// field replace its queued value with the latest explicit user intent.
pub fn queue_change(queue: &mut Vec<serde_json::Value>, change: serde_json::Value) {
    let args = change.get("args").is_some();
    let question = change.get("question_tool").is_some();
    if let Some(queued) = queue.iter_mut().find(|queued| {
        queued.get("args").is_some() == args && queued.get("question_tool").is_some() == question
    }) {
        *queued = change;
    } else {
        queue.push(change);
    }
}

#[derive(Clone)]
pub struct LaunchRequest {
    pub generation: u64,
    pub body: Option<serde_json::Value>,
}
#[derive(Clone)]
pub struct LaunchResult {
    pub generation: u64,
    pub body: Option<serde_json::Value>,
    pub result: Result<LaunchSettings, String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend_protocol::BaseCodingAgent as A;

    #[test]
    fn question_support_is_server_owned_and_overrides_start_open() {
        let settings: LaunchSettings = serde_json::from_value(serde_json::json!({
            "launch_args": {"GEMINI":"--sandbox", "FUTURE_AGENT":"--future"},
            "question_tool_agents":["CLAUDE_CODE", "FUTURE_AGENT"],
            "question_tool_disabled":["CLAUDE_CODE"]
        }))
        .unwrap();
        assert_eq!(settings.args(A::Gemini), "--sandbox");
        assert_eq!(settings.question_tool(A::ClaudeCode), Some(false));
        assert_eq!(settings.question_tool(A::Grok), None);
        assert!(settings.starts_open(A::Gemini));
        assert!(settings.starts_open(A::ClaudeCode));
        assert!(!settings.starts_open(A::Codex));
        assert_eq!(settings.0.launch_args["FUTURE_AGENT"], "--future");
    }

    #[test]
    fn refused_arguments_keep_the_draft_and_escape_restores_saved_value() {
        let mut draft = LaunchDraft::new("--verbose");
        draft.value = " --model opus ".into();
        assert_eq!(draft.change("--verbose"), Some("--model opus".into()));
        draft.error = Some(LaunchError::ReservedFlag("--model".into()));
        assert_eq!(draft.value, " --model opus ");
        draft.revert("--verbose");
        assert_eq!(draft.value, "--verbose");
        assert!(draft.error.is_none());
        assert_eq!(draft.change("--verbose"), None);
        draft.value = "  ".into();
        assert_eq!(draft.change("--verbose"), Some(String::new()));
    }

    #[test]
    fn concurrent_row_responses_do_not_restore_stale_sibling_settings() {
        let mut settings: LaunchSettings = serde_json::from_value(serde_json::json!({
            "launch_args":{"CODEX":"--old", "FUTURE_AGENT":"--future"},
            "question_tool_agents":["CLAUDE_CODE"],"question_tool_disabled":[]
        }))
        .unwrap();
        let codex: LaunchSettings = serde_json::from_value(serde_json::json!({
            "launch_args":{"CODEX":"--new"}, "question_tool_agents":["CLAUDE_CODE"]
        }))
        .unwrap();
        let claude: LaunchSettings = serde_json::from_value(serde_json::json!({
            "launch_args":{"CODEX":"--old"}, "question_tool_agents":["CLAUDE_CODE"],
            "question_tool_disabled":["CLAUDE_CODE"]
        }))
        .unwrap();
        settings.apply_agent(A::Codex, codex);
        settings.apply_agent(A::ClaudeCode, claude);
        assert_eq!(settings.args(A::Codex), "--new");
        assert_eq!(settings.question_tool(A::ClaudeCode), Some(false));
        assert_eq!(settings.0.launch_args["FUTURE_AGENT"], "--future");
    }

    #[test]
    fn blur_and_toggle_changes_are_queued_without_dropping_either_field() {
        let mut queued = Vec::new();
        queue_change(
            &mut queued,
            serde_json::json!({"executor":"CLAUDE_CODE","args":"--verbose"}),
        );
        queue_change(
            &mut queued,
            serde_json::json!({"executor":"CLAUDE_CODE","question_tool":false}),
        );
        queue_change(
            &mut queued,
            serde_json::json!({"executor":"CLAUDE_CODE","args":""}),
        );
        assert_eq!(
            queued,
            vec![
                serde_json::json!({"executor":"CLAUDE_CODE","args":""}),
                serde_json::json!({"executor":"CLAUDE_CODE","question_tool":false}),
            ]
        );
    }

    #[test]
    fn parses_only_known_structured_refusals() {
        assert_eq!(
            LaunchError::from_body(r#"{"error":{"code":"reserved_flag","flag":"--model"}}"#),
            LaunchError::ReservedFlag("--model".into())
        );
        assert_eq!(
            LaunchError::from_body(r#"{"error":{"code":"question_tool_flag"}}"#),
            LaunchError::QuestionToolFlag
        );
        assert_eq!(
            LaunchError::from_body(r#"{"error":{"code":"unparseable"}}"#),
            LaunchError::Unparseable
        );
        for body in [
            "broken",
            "{}",
            r#"{"error":{"code":"reserved_flag"}}"#,
            r#"{"error":{"code":"future"}}"#,
        ] {
            assert_eq!(LaunchError::from_body(body), LaunchError::Save);
        }
    }
}
