//! The request "自動実行にする…" proposes to repeat.

use backend_protocol::{DisplayEntry, NormalizedEntryType};

use domain_rules::prompt_markup::parse_context_from_content;

/// The first request of a session, as the user wrote it (attached context
/// blocks stripped).
pub(crate) fn first_user_prompt(entries: &[DisplayEntry]) -> Option<String> {
    entries.iter().find_map(|entry| {
        let normalized = entry.normalized()?;
        if !matches!(normalized.entry_type, NormalizedEntryType::UserMessage) {
            return None;
        }
        let text = parse_context_from_content(&normalized.content).text;
        let text = text.trim();
        (!text.is_empty()).then(|| text.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(entry_type: NormalizedEntryType, content: &str) -> DisplayEntry {
        DisplayEntry {
            key: "entry".into(),
            run_id: backend_protocol::RunId::from_uuid(uuid::Uuid::nil()),
            source_index: 0,
            kind: backend_protocol::DisplayEntryKind::Normalized(Box::new(
                backend_protocol::NormalizedEntry {
                    timestamp: None,
                    entry_type,
                    content: content.into(),
                    metadata: None,
                },
            ))
            .into(),
            wire: serde_json::Value::Null.into(),
        }
    }

    #[test]
    fn the_first_written_request_is_proposed_without_its_context() {
        let entries = [
            entry(NormalizedEntryType::AssistantMessage, "hello"),
            entry(
                NormalizedEntryType::UserMessage,
                "<context>\nnotes\n</context>\n\n  ",
            ),
            entry(
                NormalizedEntryType::UserMessage,
                "<context>\nnotes\n</context>\n\nCheck the deps.",
            ),
            entry(NormalizedEntryType::UserMessage, "Later request"),
        ];
        assert_eq!(
            first_user_prompt(&entries).as_deref(),
            Some("Check the deps.")
        );
        assert_eq!(first_user_prompt(&entries[..1]), None);
    }
}
