//! Exact wire contract used when a sidebar session is dragged into a prompt
//! editor. GPUI carries the typed payload in-process; this JSON form keeps the
//! same boundary available for native clipboard/data-transfer integrations.

use serde::{Deserialize, Serialize};

pub const SESSION_DRAG_DATA_TYPE: &str = "application/x-chro-session-reference";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDragPayload {
    pub task_id: String,
    pub branch: Option<String>,
    #[serde(default)]
    pub title: String,
}

pub fn serialize_session_drag_payload(payload: &SessionDragPayload) -> String {
    serde_json::to_string(payload).expect("session drag payload is serializable")
}

pub fn parse_session_drag_payload(value: Option<&str>) -> Option<SessionDragPayload> {
    let parsed: serde_json::Value = serde_json::from_str(value?).ok()?;
    let task_id = parsed.get("taskId")?.as_str()?;
    if task_id.is_empty() {
        return None;
    }
    Some(SessionDragPayload {
        task_id: task_id.to_string(),
        title: parsed
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string(),
        // The pinned renderer normalizes every non-string branch to null.
        branch: parsed
            .get("branch")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_and_json_match_the_pinned_renderer() {
        assert_eq!(
            SESSION_DRAG_DATA_TYPE,
            "application/x-chro-session-reference"
        );
        let payload = SessionDragPayload {
            task_id: "bd7a332a-897c-4f4c-9f4b-b477c9bcf808".into(),
            branch: Some("feature/x".into()),
            title: "Session title".into(),
        };
        let encoded = serialize_session_drag_payload(&payload);
        assert_eq!(
            encoded,
            r#"{"taskId":"bd7a332a-897c-4f4c-9f4b-b477c9bcf808","branch":"feature/x","title":"Session title"}"#
        );
        assert_eq!(parse_session_drag_payload(Some(&encoded)), Some(payload));
    }

    #[test]
    fn parser_rejects_missing_ids_and_normalizes_non_string_branches() {
        assert_eq!(parse_session_drag_payload(None), None);
        assert_eq!(parse_session_drag_payload(Some("not json")), None);
        assert_eq!(
            parse_session_drag_payload(Some(r#"{"taskId":"","branch":"main"}"#)),
            None
        );
        assert_eq!(
            parse_session_drag_payload(Some(r#"{"taskId":"task-1","branch":42}"#)),
            Some(SessionDragPayload {
                task_id: "task-1".into(),
                branch: None,
                title: String::new(),
            })
        );
    }
}
