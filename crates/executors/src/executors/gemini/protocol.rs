//! Wire types for the Gemini CLI `--output-format stream-json` protocol.
//!
//! The CLI emits one JSON object per line on stdout while a headless
//! (`--prompt`) turn runs:
//!
//! - `init` opens the session and carries its id,
//! - `message` carries user and assistant text (assistant text arrives as
//!   incremental `delta` chunks),
//! - `tool_use` / `tool_result` pairs are keyed by `tool_id`,
//! - `error` reports out-of-band failures,
//! - `result` closes the turn with a status and usage stats.
//!
//! Only the subset chro consumes is modelled; unknown event types degrade to
//! `Other` so protocol additions never break decoding.

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type")]
pub enum GeminiEvent {
    #[serde(rename = "init")]
    Init {
        #[serde(default)]
        session_id: Option<String>,
        #[serde(default)]
        model: Option<String>,
    },
    #[serde(rename = "message")]
    Message {
        role: String,
        #[serde(default)]
        content: String,
        /// `true` when `content` is an incremental chunk to append to the
        /// current assistant message rather than the whole message.
        #[serde(default)]
        delta: bool,
    },
    #[serde(rename = "tool_use")]
    ToolUse {
        tool_name: String,
        tool_id: String,
        #[serde(default)]
        parameters: Value,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        tool_id: String,
        /// `success` or `error`.
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        output: Option<String>,
    },
    #[serde(rename = "error")]
    Error {
        #[serde(default)]
        severity: Option<String>,
        #[serde(default)]
        message: String,
    },
    #[serde(rename = "result")]
    Result {
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        error: Option<GeminiResultError>,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GeminiResultError {
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub message: String,
}

impl GeminiEvent {
    pub fn is_error_result(&self) -> bool {
        matches!(self, GeminiEvent::Result { status: Some(status), .. } if status == "error")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_init_with_session_id() {
        let raw = r#"{"type":"init","timestamp":"2026-09-14T04:26:41.909Z","session_id":"2edee550","model":"auto"}"#;
        match serde_json::from_str::<GeminiEvent>(raw).unwrap() {
            GeminiEvent::Init { session_id, model } => {
                assert_eq!(session_id.as_deref(), Some("2edee550"));
                assert_eq!(model.as_deref(), Some("auto"));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn decodes_assistant_delta_message() {
        let raw =
            r#"{"type":"message","timestamp":"t","role":"assistant","content":"OK","delta":true}"#;
        match serde_json::from_str::<GeminiEvent>(raw).unwrap() {
            GeminiEvent::Message {
                role,
                content,
                delta,
            } => {
                assert_eq!(role, "assistant");
                assert_eq!(content, "OK");
                assert!(delta);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn decodes_tool_use_and_result() {
        let use_raw = r#"{"type":"tool_use","timestamp":"t","tool_name":"read_file","tool_id":"read_file__call_1","parameters":{"file_path":"README.md"}}"#;
        match serde_json::from_str::<GeminiEvent>(use_raw).unwrap() {
            GeminiEvent::ToolUse {
                tool_name,
                tool_id,
                parameters,
            } => {
                assert_eq!(tool_name, "read_file");
                assert_eq!(tool_id, "read_file__call_1");
                assert_eq!(parameters["file_path"], "README.md");
            }
            other => panic!("unexpected: {other:?}"),
        }

        let result_raw = r#"{"type":"tool_result","timestamp":"t","tool_id":"read_file__call_1","status":"success"}"#;
        match serde_json::from_str::<GeminiEvent>(result_raw).unwrap() {
            GeminiEvent::ToolResult {
                tool_id,
                status,
                output,
            } => {
                assert_eq!(tool_id, "read_file__call_1");
                assert_eq!(status.as_deref(), Some("success"));
                assert!(output.is_none());
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn result_status_error_is_detected() {
        let raw =
            r#"{"type":"result","status":"error","error":{"type":"auth","message":"no key"}}"#;
        let event = serde_json::from_str::<GeminiEvent>(raw).unwrap();
        assert!(event.is_error_result());
        let ok = serde_json::from_str::<GeminiEvent>(
            r#"{"type":"result","status":"success","stats":{}}"#,
        )
        .unwrap();
        assert!(!ok.is_error_result());
    }

    #[test]
    fn unknown_event_degrades_to_other() {
        let raw = r#"{"type":"thought","content":"hmm"}"#;
        assert!(matches!(
            serde_json::from_str::<GeminiEvent>(raw).unwrap(),
            GeminiEvent::Other
        ));
    }
}
