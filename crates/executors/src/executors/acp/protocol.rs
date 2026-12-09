//! Wire types for the Agent Client Protocol (ACP).
//!
//! ACP is JSON-RPC 2.0 over newline-delimited stdin/stdout. chro is the
//! client: it sends `initialize`, `session/new|resume|fork`, session settings
//! and `session/prompt` requests and the `session/cancel` notification; the
//! agent streams `session/update` notifications and asks chro to decide
//! permission requests (`session/request_permission`).
//!
//! Only the subset chro consumes is modelled. Unknown update and content kinds
//! degrade to `Other`, so protocol additions never break decoding.

use serde::Deserialize;
use serde_json::Value;

/// The ACP protocol version chro speaks.
pub const PROTOCOL_VERSION: u64 = 1;

/// A JSON-RPC error object.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct RpcError {
    #[serde(default)]
    pub code: i64,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub data: Option<Value>,
}

impl RpcError {
    /// The message, with the error data appended when the agent put its
    /// reason there (Hermes' gateway errors carry the useful text in `data`).
    pub fn describe(&self) -> String {
        match self.data.as_ref().and_then(Value::as_str) {
            Some(data) if !data.is_empty() && data != self.message => {
                format!("{}: {data}", self.message)
            }
            _ => self.message.clone(),
        }
    }
}

/// One inbound JSON-RPC message, classified by shape.
#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    /// The answer to a request chro sent.
    Response {
        id: u64,
        outcome: Result<Value, RpcError>,
    },
    /// A request the agent sends chro; it must be answered with the same `id`.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// A notification (no `id`).
    Notification { method: String, params: Value },
}

impl Inbound {
    /// Classify one line. `None` for anything that is not a JSON-RPC message
    /// chro can act on (non-JSON output, a response to an id chro never
    /// issued in its numeric form).
    pub fn parse(line: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(line).ok()?;
        let object = value.as_object()?;
        let method = object.get("method").and_then(Value::as_str);
        let params = object.get("params").cloned().unwrap_or(Value::Null);
        match (object.get("id"), method) {
            (Some(id), Some(method)) => Some(Self::Request {
                id: id.clone(),
                method: method.to_string(),
                params,
            }),
            (None, Some(method)) => Some(Self::Notification {
                method: method.to_string(),
                params,
            }),
            (Some(id), None) => {
                let id = id.as_u64()?;
                let outcome = match object.get("error") {
                    Some(error) => Err(serde_json::from_value(error.clone()).unwrap_or(RpcError {
                        code: 0,
                        message: error.to_string(),
                        data: None,
                    })),
                    None => Ok(object.get("result").cloned().unwrap_or(Value::Null)),
                };
                Some(Self::Response { id, outcome })
            }
            (None, None) => None,
        }
    }
}

/// A content block. Only text is rendered; images and resources collapse.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    #[serde(other)]
    Other,
}

impl ContentBlock {
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text),
            Self::Other => None,
        }
    }
}

/// What a tool call carries for display.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolCallContent {
    Content {
        content: ContentBlock,
    },
    Diff {
        path: String,
        #[serde(rename = "oldText", default)]
        old_text: Option<String>,
        #[serde(rename = "newText")]
        new_text: String,
    },
    #[serde(other)]
    Other,
}

impl ToolCallContent {
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Content { content } => content.text(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ToolCallLocation {
    pub path: String,
}

/// The fields of a tool call. A `tool_call` update carries all of them; a
/// `tool_call_update` carries only what changed, so every field but the id is
/// optional and merged onto what chro already holds.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallFields {
    pub tool_call_id: String,
    /// The tool's own name. Not part of ACP: Antigravity adds it, Hermes
    /// folds it into the title instead.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub content: Option<Vec<ToolCallContent>>,
    #[serde(default)]
    pub locations: Option<Vec<ToolCallLocation>>,
    #[serde(default)]
    pub raw_input: Option<Value>,
    #[serde(default)]
    pub raw_output: Option<Value>,
}

impl ToolCallFields {
    /// Overlay `update`'s present fields onto `self`.
    pub fn merge(&mut self, update: ToolCallFields) {
        macro_rules! take {
            ($($field:ident),*) => {
                $(if update.$field.is_some() { self.$field = update.$field; })*
            };
        }
        take!(
            name, title, kind, status, content, locations, raw_input, raw_output
        );
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct PlanEntry {
    pub content: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub priority: Option<String>,
}

/// The `update` of a `session/update` notification.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
pub enum SessionUpdate {
    AgentMessageChunk {
        content: ContentBlock,
    },
    AgentThoughtChunk {
        content: ContentBlock,
    },
    ToolCall(ToolCallFields),
    ToolCallUpdate(ToolCallFields),
    Plan {
        #[serde(default)]
        entries: Vec<PlanEntry>,
    },
    #[serde(other)]
    Other,
}

impl SessionUpdate {
    /// The update carried by `session/update` notification params.
    pub fn from_params(params: &Value) -> Option<Self> {
        serde_json::from_value(params.get("update")?.clone()).ok()
    }
}

/// A choice the agent offers in a permission request.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub option_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
}

impl PermissionOption {
    pub fn allows(&self) -> bool {
        self.kind.starts_with("allow")
    }
}

/// `session/request_permission` params.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequest {
    pub tool_call: ToolCallFields,
    #[serde(default)]
    pub options: Vec<PermissionOption>,
}

impl PermissionRequest {
    /// The first option that allows the request once, else any that allows.
    pub fn allow_option(&self) -> Option<&PermissionOption> {
        self.options
            .iter()
            .find(|option| option.kind == "allow_once")
            .or_else(|| self.options.iter().find(|option| option.allows()))
    }

    /// The first option that rejects the request (a question's Skip).
    pub fn reject_option(&self) -> Option<&PermissionOption> {
        self.options.iter().find(|option| !option.allows())
    }

    /// The question text: the call's title, else its first text content.
    pub fn question(&self) -> String {
        self.tool_call
            .title
            .clone()
            .or_else(|| {
                self.tool_call
                    .content
                    .as_ref()?
                    .iter()
                    .find_map(|block| block.text().map(str::to_string))
            })
            .unwrap_or_default()
    }

    /// The request as chro's question input (`{ questions: [...] }`): one
    /// question, headed `header`, whose options are the allowing choices.
    /// Rejecting is the question panel's own Skip, so it is not offered twice.
    pub fn question_input(&self, header: &str) -> Value {
        let options: Vec<Value> = self
            .options
            .iter()
            .filter(|option| option.allows())
            .map(|option| serde_json::json!({ "label": option.name, "description": "" }))
            .collect();
        serde_json::json!({
            "questions": [{
                "question": self.question(),
                "header": header,
                "options": options,
                "multiSelect": false,
            }]
        })
    }

    /// The option a question answer names. An answer that names none (free
    /// text, a skip) rejects.
    pub fn option_for_answer(&self, answer: Option<&str>) -> Option<&PermissionOption> {
        answer
            .and_then(|label| {
                self.options
                    .iter()
                    .find(|option| option.allows() && option.name == label)
            })
            .or_else(|| self.reject_option())
    }
}

/// The `result` of a `session/request_permission` request.
pub fn permission_selected(option_id: &str) -> Value {
    serde_json::json!({ "outcome": { "outcome": "selected", "optionId": option_id } })
}

/// The `result` of a permission request chro withdrew (the turn was
/// cancelled, or there was nothing to choose).
pub fn permission_cancelled() -> Value {
    serde_json::json!({ "outcome": { "outcome": "cancelled" } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_responses_requests_and_notifications() {
        assert_eq!(
            Inbound::parse(r#"{"jsonrpc":"2.0","id":3,"result":{"sessionId":"s"}}"#),
            Some(Inbound::Response {
                id: 3,
                outcome: Ok(serde_json::json!({"sessionId":"s"})),
            })
        );
        assert!(matches!(
            Inbound::parse(r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32603,"message":"Internal error","data":"admitted_turn_failed"}}"#),
            Some(Inbound::Response { id: 4, outcome: Err(error) }) if error.describe() == "Internal error: admitted_turn_failed"
        ));
        assert!(matches!(
            Inbound::parse(r#"{"jsonrpc":"2.0","id":0,"method":"session/request_permission","params":{}}"#),
            Some(Inbound::Request { method, .. }) if method == "session/request_permission"
        ));
        assert!(matches!(
            Inbound::parse(r#"{"jsonrpc":"2.0","method":"session/update","params":{}}"#),
            Some(Inbound::Notification { method, .. }) if method == "session/update"
        ));
        assert_eq!(Inbound::parse("not json"), None);
    }

    #[test]
    fn decodes_session_updates_and_degrades_unknown_kinds() {
        let chunk = serde_json::json!({"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}});
        assert_eq!(
            SessionUpdate::from_params(&chunk),
            Some(SessionUpdate::AgentMessageChunk {
                content: ContentBlock::Text {
                    text: "hi".to_string()
                }
            })
        );
        let unknown = serde_json::json!({"update":{"sessionUpdate":"usage_update","used":1}});
        assert_eq!(
            SessionUpdate::from_params(&unknown),
            Some(SessionUpdate::Other)
        );
    }

    #[test]
    fn tool_call_update_merges_only_present_fields() {
        let mut call: ToolCallFields = serde_json::from_value(serde_json::json!({
            "toolCallId": "t1", "title": "terminal: ls", "kind": "execute", "status": "pending"
        }))
        .unwrap();
        call.merge(
            serde_json::from_value(serde_json::json!({"toolCallId": "t1", "status": "completed"}))
                .unwrap(),
        );
        assert_eq!(call.title.as_deref(), Some("terminal: ls"));
        assert_eq!(call.status.as_deref(), Some("completed"));
    }

    #[test]
    fn a_clarify_request_becomes_one_question_without_skip() {
        let request: PermissionRequest = serde_json::from_value(serde_json::json!({
            "toolCall": {"toolCallId": "clarify-p1", "title": "Which database?"},
            "options": [
                {"optionId": "choice-0", "kind": "allow_once", "name": "Postgres"},
                {"optionId": "choice-1", "kind": "allow_once", "name": "SQLite"},
                {"optionId": "skip", "kind": "reject_once", "name": "Skip"}
            ]
        }))
        .unwrap();
        let input = request.question_input("Hermes");
        assert_eq!(input["questions"][0]["header"], "Hermes");
        let question = &input["questions"][0];
        assert_eq!(question["question"], "Which database?");
        let labels: Vec<&str> = question["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels, vec!["Postgres", "SQLite"]);
        assert_eq!(
            request.option_for_answer(Some("SQLite")).unwrap().option_id,
            "choice-1"
        );
        assert_eq!(
            request.option_for_answer(Some("MySQL")).unwrap().option_id,
            "skip"
        );
        assert_eq!(request.option_for_answer(None).unwrap().option_id, "skip");
    }

    #[test]
    fn picks_allow_once_before_broader_allows() {
        let request: PermissionRequest = serde_json::from_value(serde_json::json!({
            "toolCall": {"toolCallId": "perm-check-1"},
            "options": [
                {"optionId": "allow_session", "kind": "allow_always", "name": "Allow for session"},
                {"optionId": "allow_once", "kind": "allow_once", "name": "Allow once"},
                {"optionId": "deny", "kind": "reject_once", "name": "Deny"}
            ]
        }))
        .unwrap();
        assert_eq!(request.allow_option().unwrap().option_id, "allow_once");
        assert_eq!(request.reject_option().unwrap().option_id, "deny");
    }
}
