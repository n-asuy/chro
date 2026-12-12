use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum StreamFrame {
    Stdout(String),
    Stderr(String),
    JsonPatch(Value),
    SessionId(String),
    UiEvent(Value),
    UserPrompt(String),
    Finished,
    Error(String),
    Unknown(Value),
}

#[derive(Debug, Deserialize, Serialize)]
struct TaggedFrame {
    #[serde(rename = "type")]
    tag: String,
    #[serde(default)]
    payload: Value,
}

impl StreamFrame {
    pub fn decode(text: &str) -> Option<Self> {
        Some(Self::from_value(serde_json::from_str(text).ok()?))
    }

    /// A frame already parsed as JSON (the phone's link hands messages over
    /// parsed).
    pub fn from_value(value: Value) -> Self {
        if let Some(error) = value.get("error").and_then(Value::as_str) {
            return Self::Error(error.to_string());
        }
        if value.get("finished").and_then(Value::as_bool) == Some(true) {
            return Self::Finished;
        }
        if let Ok(tagged) = serde_json::from_value::<TaggedFrame>(value.clone()) {
            return Self::from_variant(&tagged.tag, tagged.payload, value);
        }
        if let Some(object) = value.as_object() {
            if object.len() == 1 {
                let (name, payload) = object.iter().next().expect("single entry");
                return Self::from_variant(name, payload.clone(), value.clone());
            }
        }
        Self::Unknown(value)
    }

    fn from_variant(name: &str, payload: Value, original: Value) -> Self {
        match name {
            "stdout" | "Stdout" => Self::Stdout(as_string(payload)),
            "stderr" | "Stderr" => Self::Stderr(as_string(payload)),
            "json_patch" | "JsonPatch" => Self::JsonPatch(payload),
            "session_id" | "SessionId" => Self::SessionId(as_string(payload)),
            "ui_event" | "UiEvent" => Self::UiEvent(payload),
            "user_prompt" | "UserPrompt" => Self::UserPrompt(as_string(payload)),
            "finished" | "Finished" => Self::Finished,
            _ => Self::Unknown(original),
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Finished)
    }
}

fn as_string(payload: Value) -> String {
    match payload {
        Value::String(value) => value,
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_baseline_tag_formats_decode_and_unknown_frames_survive() {
        assert_eq!(
            StreamFrame::decode(r#"{"type":"stdout","payload":"hi"}"#),
            Some(StreamFrame::Stdout("hi".into()))
        );
        assert!(matches!(
            StreamFrame::decode(r#"{"JsonPatch":[{"op":"add","path":"/entries/0","value":1}]}"#),
            Some(StreamFrame::JsonPatch(_))
        ));
        assert!(matches!(
            StreamFrame::decode(r#"{"type":"future","payload":{"raw":true}}"#),
            Some(StreamFrame::Unknown(_))
        ));
    }
}
