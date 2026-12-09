//! JSON Patch helpers for conversation entries.
//!
use json_patch::Patch;
use serde::{Deserialize, Serialize};
use serde_json::{Value, from_value, json, to_value};

use crate::NormalizedEntry;

#[derive(Deserialize, Serialize, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum PatchOp {
    Add,
    Replace,
    Remove,
}

#[allow(clippy::large_enum_variant)]
#[derive(Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE", tag = "type", content = "content")]
pub enum PatchType {
    NormalizedEntry(NormalizedEntry),
}

#[derive(Serialize)]
struct PatchEntry {
    op: PatchOp,
    path: String,
    value: PatchType,
}

/// Escape a string for use in a JSON Pointer path segment.
pub fn escape_json_pointer_segment(s: &str) -> String {
    s.replace('~', "~0").replace('/', "~1")
}

/// Helper functions to create JSON patches for conversation entries.
pub struct ConversationPatch;

impl ConversationPatch {
    /// Create an ADD patch for a new normalized entry at the given index.
    pub fn add_normalized_entry(entry_index: usize, entry: NormalizedEntry) -> Patch {
        let patch_entry = PatchEntry {
            op: PatchOp::Add,
            path: format!("/entries/{entry_index}"),
            value: PatchType::NormalizedEntry(entry),
        };
        from_value(json!([patch_entry])).expect("valid patch")
    }

    /// Create a REPLACE patch for updating an existing entry.
    pub fn replace(entry_index: usize, entry: NormalizedEntry) -> Patch {
        let patch_entry = PatchEntry {
            op: PatchOp::Replace,
            path: format!("/entries/{entry_index}"),
            value: PatchType::NormalizedEntry(entry),
        };
        from_value(json!([patch_entry])).expect("valid patch")
    }

    /// Create a REMOVE patch for removing an entry.
    pub fn remove(entry_index: usize) -> Patch {
        from_value(json!([{
            "op": PatchOp::Remove,
            "path": format!("/entries/{entry_index}"),
        }]))
        .expect("valid patch")
    }

    /// Create a REMOVE patch for removing an entry by string index.
    pub fn remove_by_key(entry_index: String) -> Patch {
        from_value(json!([{
            "op": PatchOp::Remove,
            "path": format!("/entries/{entry_index}"),
        }]))
        .expect("valid patch")
    }
}

/// Extract the entry index and `NormalizedEntry` from a JsonPatch if it contains one.
pub fn extract_normalized_entry_from_patch(patch: &Patch) -> Option<(usize, NormalizedEntry)> {
    let value = to_value(patch).ok()?;
    let ops = value.as_array()?;
    ops.iter().rev().find_map(|op| {
        let path = op.get("path")?.as_str()?;
        let entry_index = path.strip_prefix("/entries/")?.parse::<usize>().ok()?;

        let value = op.get("value")?;
        (value.get("type")?.as_str()? == "NORMALIZED_ENTRY")
            .then(|| value.get("content"))
            .flatten()
            .and_then(|c| from_value::<NormalizedEntry>(c.clone()).ok())
            .map(|entry| (entry_index, entry))
    })
}

/// The conversation a run's patches build: apply conversation patches to an empty `/entries` array, with JSON Patch
/// array semantics (an add inserts, a remove shifts). Patches for anything
/// else (approvals, diffs) are ignored.
pub fn fold_conversation_patches<'a>(
    patches: impl IntoIterator<Item = &'a Value>,
) -> Vec<NormalizedEntry> {
    let mut entries: Vec<NormalizedEntry> = Vec::new();
    for patch in patches {
        let Some(ops) = patch.as_array() else {
            continue;
        };
        for op in ops {
            let Some(index) = op
                .get("path")
                .and_then(Value::as_str)
                .and_then(|path| path.strip_prefix("/entries/"))
                .and_then(|index| index.parse::<usize>().ok())
            else {
                continue;
            };
            let entry = || {
                let value = op.get("value")?;
                (value.get("type")?.as_str()? == "NORMALIZED_ENTRY")
                    .then(|| serde_json::from_value(value.get("content")?.clone()).ok())
                    .flatten()
            };
            match op.get("op").and_then(Value::as_str) {
                Some("add") => {
                    if let Some(entry) = entry() {
                        entries.insert(index.min(entries.len()), entry);
                    }
                }
                Some("replace") => {
                    if let (Some(entry), Some(slot)) = (entry(), entries.get_mut(index)) {
                        *slot = entry;
                    }
                }
                Some("remove") if index < entries.len() => {
                    entries.remove(index);
                }
                _ => {}
            }
        }
    }
    entries
}

/// The conversation entry for a turn chro ended itself, because the agent
/// never started or its process was lost: the agent's own log cannot say why.
pub fn run_failure_entry(reason: &str) -> NormalizedEntry {
    NormalizedEntry {
        timestamp: None,
        entry_type: crate::NormalizedEntryType::ErrorMessage {
            error_type: crate::NormalizedEntryError::Other,
        },
        content: reason.to_string(),
        metadata: None,
    }
}

/// The patch that adds `reason` after the last entry of the conversation
/// `log` builds.
pub fn run_failure_patch(log: &[crate::LogEntry], reason: &str) -> Patch {
    let patches = log.iter().filter_map(|entry| match entry {
        crate::LogEntry::JsonPatch(patch) => Some(patch),
        _ => None,
    });
    let next = fold_conversation_patches(patches).len();
    ConversationPatch::add_normalized_entry(next, run_failure_entry(reason))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NormalizedEntryType;

    #[test]
    fn a_run_failure_follows_the_last_entry() {
        let reply = NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::AssistantMessage,
            content: "working on it".to_string(),
            metadata: None,
        };
        let log = vec![
            crate::LogEntry::Stdout("raw protocol".to_string()),
            crate::LogEntry::JsonPatch(
                to_value(ConversationPatch::add_normalized_entry(0, reply.clone())).unwrap(),
            ),
        ];

        let failure = to_value(run_failure_patch(&log, "agent lost")).unwrap();
        let entries = fold_conversation_patches(
            log.iter()
                .filter_map(|entry| match entry {
                    crate::LogEntry::JsonPatch(patch) => Some(patch),
                    _ => None,
                })
                .chain([&failure]),
        );

        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0], reply);
        assert_eq!(entries[1], run_failure_entry("agent lost"));
        assert!(matches!(
            entries[1].entry_type,
            NormalizedEntryType::ErrorMessage { .. }
        ));
    }

    #[test]
    fn test_add_normalized_entry() {
        let entry = NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::SystemMessage,
            content: "Hello".to_string(),
            metadata: None,
        };
        let patch = ConversationPatch::add_normalized_entry(0, entry.clone());
        assert_eq!(patch.0.len(), 1);

        let extracted = extract_normalized_entry_from_patch(&patch);
        assert!(extracted.is_some());
        let (idx, extracted_entry) = extracted.unwrap();
        assert_eq!(idx, 0);
        assert_eq!(extracted_entry.content, "Hello");
    }

    #[test]
    fn test_replace() {
        let entry = NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::AssistantMessage,
            content: "Updated".to_string(),
            metadata: None,
        };
        let patch = ConversationPatch::replace(5, entry);
        assert_eq!(patch.0.len(), 1);
    }

    #[test]
    fn test_remove() {
        let patch = ConversationPatch::remove(3);
        assert_eq!(patch.0.len(), 1);
    }
}
