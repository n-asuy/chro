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

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::{Map, Value, json};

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

/// `elicitation/create` params (form mode).
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ElicitationRequest {
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub requested_schema: Option<Value>,
}

/// One choice offered by a form elicitation field.
#[derive(Debug, Clone, PartialEq)]
pub struct ElicitationChoice {
    pub value: String,
    pub label: String,
}

/// One question parsed from an `elicitation/create` JSON schema.
#[derive(Debug, Clone, PartialEq)]
pub struct ElicitationField {
    pub key: String,
    pub other_key: Option<String>,
    pub question: String,
    pub multi_select: bool,
    pub choices: Vec<ElicitationChoice>,
}

impl ElicitationRequest {
    /// Whether this request asks for a form (as opposed to a URL redirect).
    pub fn is_form(&self) -> bool {
        matches!(self.mode.as_deref(), None | Some("form"))
    }

    /// Ordered questions from `requestedSchema.properties`. Pairs `<key>` with
    /// `<key>_other` when present so free-text answers map back cleanly.
    pub fn fields(&self) -> Vec<ElicitationField> {
        let Some(props) = self
            .requested_schema
            .as_ref()
            .and_then(|s| s.get("properties"))
            .and_then(Value::as_object)
        else {
            return Vec::new();
        };
        let mut keys: Vec<&String> = props
            .keys()
            .filter(|k| {
                k.strip_suffix("_other")
                    .is_none_or(|base| !props.contains_key(base))
            })
            .collect();
        keys.sort_by_key(|k| property_sort_key(k));

        keys.into_iter()
            .filter_map(|key| {
                let schema = props.get(key)?;
                let schema_obj = schema.as_object()?;
                let other_key = format!("{key}_other");
                let other_key = props.contains_key(&other_key).then_some(other_key);
                let field_type = schema_obj.get("type").and_then(Value::as_str);
                let (multi_select, choices) = match field_type {
                    Some("array") => {
                        let items = schema_obj.get("items");
                        (true, parse_choices(items))
                    }
                    _ => (false, parse_choices(Some(schema))),
                };
                let question = schema_obj
                    .get("title")
                    .or_else(|| schema_obj.get("description"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| self.message.clone())
                    .unwrap_or_else(|| key.clone());
                Some(ElicitationField {
                    key: key.clone(),
                    other_key,
                    question,
                    multi_select,
                    choices,
                })
            })
            .collect()
    }

    /// The request projected into chro's `AskUserQuestion` input shape
    /// (`{ questions: [...] }`). Returns `None` when the schema has no fields.
    pub fn question_input(&self, header: &str) -> Option<Value> {
        let fields = self.fields();
        if fields.is_empty() {
            return None;
        }
        let questions: Vec<Value> = fields
            .into_iter()
            .map(|field| {
                let options: Vec<Value> = field
                    .choices
                    .into_iter()
                    .map(|choice| json!({ "label": choice.label, "description": "" }))
                    .collect();
                json!({
                    "question": field.question,
                    "header": header,
                    "options": options,
                    "multiSelect": field.multi_select,
                })
            })
            .collect();
        Some(json!({ "questions": questions }))
    }

    /// The `elicitation/create` result for chro's `answers` map
    /// (`question text -> chosen label(s) or free text`). Returns `decline`
    /// when every question was skipped or unanswered.
    pub fn response_for_answers(&self, answers: &HashMap<String, String>) -> Value {
        let mut content = Map::new();
        for field in self.fields() {
            let Some(raw_answer) = answers.get(&field.question).map(|s| s.trim()) else {
                continue;
            };
            if raw_answer.is_empty() {
                continue;
            }
            if field.choices.is_empty() {
                content.insert(field.key, Value::String(raw_answer.to_string()));
                continue;
            }
            if !field.multi_select {
                if let Some(choice) = field.choices.iter().find(|c| c.label == raw_answer) {
                    content.insert(field.key, Value::String(choice.value.clone()));
                } else if let Some(other_key) = field.other_key {
                    content.insert(other_key, Value::String(raw_answer.to_string()));
                } else {
                    content.insert(field.key, Value::String(raw_answer.to_string()));
                }
            } else {
                let (selected, other) = split_multi_answer(raw_answer, &field.choices);
                if !selected.is_empty() {
                    content.insert(
                        field.key,
                        Value::Array(selected.into_iter().map(Value::String).collect()),
                    );
                }
                if !other.is_empty()
                    && let Some(other_key) = field.other_key
                {
                    content.insert(other_key, Value::String(other));
                }
            }
        }
        if content.is_empty() {
            elicitation_declined()
        } else {
            json!({ "action": "accept", "content": content })
        }
    }
}

/// The `result` of an elicitation request the person declined or skipped.
pub fn elicitation_declined() -> Value {
    json!({ "action": "decline" })
}

/// The `result` of an elicitation request chro withdrew (the turn stopped).
pub fn elicitation_cancelled() -> Value {
    json!({ "action": "cancel" })
}

fn property_sort_key(key: &str) -> (&str, u64, &str) {
    let split = key
        .rfind(|c: char| !c.is_ascii_digit())
        .map_or(0, |i| i + 1);
    let prefix = &key[..split];
    let num = key[split..].parse::<u64>().unwrap_or(u64::MAX);
    (prefix, num, key)
}

fn parse_choices(schema: Option<&Value>) -> Vec<ElicitationChoice> {
    let Some(obj) = schema.and_then(Value::as_object) else {
        return Vec::new();
    };
    if let Some(items) = obj
        .get("oneOf")
        .or_else(|| obj.get("anyOf"))
        .and_then(Value::as_array)
    {
        return items
            .iter()
            .filter_map(|item| {
                let value = item.get("const")?.as_str()?.to_string();
                let label = item
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| value.clone());
                Some(ElicitationChoice { value, label })
            })
            .collect();
    }
    if let Some(values) = obj.get("enum").and_then(Value::as_array) {
        return values
            .iter()
            .filter_map(Value::as_str)
            .map(|v| ElicitationChoice {
                value: v.to_string(),
                label: v.to_string(),
            })
            .collect();
    }
    Vec::new()
}

/// Partition a comma-joined multi-select answer into matched choice `const`
/// values and any unmatched free-text remainder. Matches longest label first
/// so option labels containing commas survive intact.
fn split_multi_answer(answer: &str, choices: &[ElicitationChoice]) -> (Vec<String>, String) {
    let mut by_len: Vec<&ElicitationChoice> = choices.iter().collect();
    by_len.sort_by_key(|a| std::cmp::Reverse(a.label.len()));

    let mut selected = Vec::new();
    let mut other_parts = Vec::new();
    let mut rest = answer.trim();
    while !rest.is_empty() {
        let matched = by_len.iter().find_map(|choice| {
            if rest == choice.label {
                Some((*choice, ""))
            } else {
                rest.strip_prefix(choice.label.as_str())
                    .and_then(|tail| tail.strip_prefix(", "))
                    .map(|tail| (*choice, tail))
            }
        });
        if let Some((choice, tail)) = matched {
            selected.push(choice.value.clone());
            rest = tail.trim_start();
        } else if let Some((part, tail)) = rest.split_once(", ") {
            if !part.trim().is_empty() {
                other_parts.push(part.trim());
            }
            rest = tail.trim_start();
        } else {
            other_parts.push(rest);
            break;
        }
    }
    (selected, other_parts.join(", "))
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

    #[test]
    fn form_elicitation_maps_single_multi_and_other_answers() {
        let request: ElicitationRequest = serde_json::from_value(json!({
            "sessionId": "s1",
            "toolCallId": "call_1",
            "mode": "form",
            "message": "The agent has 2 questions.",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "q10": {
                        "type": "array",
                        "title": "Toppings?",
                        "items": {
                            "anyOf": [
                                {"const": "1", "title": "Cheese, extra"},
                                {"const": "2", "title": "Olives"},
                                {"const": "3", "title": "Mushrooms"}
                            ]
                        }
                    },
                    "q10_other": {"type": "string", "title": "Other"},
                    "q2": {
                        "type": "string",
                        "title": "Color?",
                        "oneOf": [
                            {"const": "1", "title": "(Recommended) Red"},
                            {"const": "2", "title": "Blue"}
                        ]
                    },
                    "q2_other": {"type": "string", "title": "Other"}
                }
            }
        }))
        .unwrap();
        assert!(request.is_form());
        let input = request.question_input("Antigravity").unwrap();
        let questions = input["questions"].as_array().unwrap();
        assert_eq!(questions.len(), 2);
        // Numeric sort places q2 before q10.
        assert_eq!(questions[0]["question"], "Color?");
        assert_eq!(questions[0]["header"], "Antigravity");
        assert_eq!(questions[0]["multiSelect"], false);
        assert_eq!(questions[1]["question"], "Toppings?");
        assert_eq!(questions[1]["multiSelect"], true);

        let answers = HashMap::from([
            ("Color?".to_string(), "Green".to_string()),
            (
                "Toppings?".to_string(),
                "Cheese, extra, Olives, Basil".to_string(),
            ),
        ]);
        assert_eq!(
            request.response_for_answers(&answers),
            json!({
                "action": "accept",
                "content": {
                    "q2_other": "Green",
                    "q10": ["1", "2"],
                    "q10_other": "Basil",
                }
            })
        );

        let single_choice = HashMap::from([("Color?".to_string(), "Blue".to_string())]);
        assert_eq!(
            request.response_for_answers(&single_choice),
            json!({ "action": "accept", "content": { "q2": "2" } })
        );

        assert_eq!(
            request.response_for_answers(&HashMap::new()),
            json!({ "action": "decline" })
        );
    }

    #[test]
    fn form_elicitation_supports_enum_free_text_and_rejects_url_mode() {
        let enum_req: ElicitationRequest = serde_json::from_value(json!({
            "mode": "form",
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "choice": { "type": "string", "title": "Env?", "enum": ["dev", "prod"] },
                    "note": { "type": "string", "title": "Note?" }
                }
            }
        }))
        .unwrap();
        let answers = HashMap::from([
            ("Env?".to_string(), "prod".to_string()),
            ("Note?".to_string(), "ship it".to_string()),
        ]);
        assert_eq!(
            enum_req.response_for_answers(&answers),
            json!({ "action": "accept", "content": { "choice": "prod", "note": "ship it" } })
        );

        let url_req: ElicitationRequest = serde_json::from_value(json!({
            "mode": "url",
            "url": "https://example.com"
        }))
        .unwrap();
        assert!(!url_req.is_form());
        assert_eq!(url_req.question_input("Antigravity"), None);
    }
}
