//! A collection snapshot sent in parts that each fit one stream message.
//!
//! A snapshot that fits in one part is the single `replace` of the
//! collection it always was. A larger one starts with that `replace` holding
//! the first members plus an `add` of [`SNAPSHOT_PENDING_PATH`], continues
//! with `add`s of the remaining members, and ends by removing the marker. A
//! subscriber holds the document while the marker is present, so it never
//! acts on a partial collection.

use json_patch::{AddOperation, Patch, PatchOperation, RemoveOperation, ReplaceOperation};
use serde_json::{Map, Value};

use crate::{LogEntry, escape_json_pointer_segment};

/// Present in a document while a snapshot of it is still arriving.
pub const SNAPSHOT_PENDING_PATH: &str = "/snapshot_pending";

/// Where a windowed run stream says whether the task has runs older than the
/// window its snapshot holds: `{"has_older": bool}`.
pub const RUN_WINDOW_PATH: &str = "/run_window";

/// The most serialized member bytes one snapshot part carries. Well under
/// the 16 MiB a WebSocket client accepts per message by default.
pub const SNAPSHOT_PART_BYTES: usize = 1 << 20;

/// The snapshot of `collection` as one or more patch entries; see the module
/// documentation. A member larger than `part_bytes` travels in a part of its
/// own, so callers bound their members to keep every part bounded.
pub fn collection_snapshot(
    collection: &str,
    members: impl IntoIterator<Item = (String, Value)>,
    part_bytes: usize,
) -> Vec<LogEntry> {
    let mut parts: Vec<Vec<(String, Value)>> = vec![Vec::new()];
    let mut part_size = 0;
    for (key, value) in members {
        let size = key.len() + value.to_string().len();
        let current = parts.last().expect("at least one part");
        if !current.is_empty() && part_size + size > part_bytes {
            parts.push(Vec::new());
            part_size = 0;
        }
        part_size += size;
        parts
            .last_mut()
            .expect("at least one part")
            .push((key, value));
    }

    let collection_path = format!("/{}", escape_json_pointer_segment(collection));
    let last = parts.len() - 1;
    parts
        .into_iter()
        .enumerate()
        .map(|(index, members)| {
            let mut operations = Vec::new();
            if index == 0 {
                operations.push(PatchOperation::Replace(ReplaceOperation {
                    path: collection_path.clone(),
                    value: Value::Object(members.into_iter().collect::<Map<_, _>>()),
                }));
                if last > 0 {
                    operations.push(PatchOperation::Add(AddOperation {
                        path: SNAPSHOT_PENDING_PATH.to_string(),
                        value: Value::Bool(true),
                    }));
                }
            } else {
                operations.extend(members.into_iter().map(|(key, value)| {
                    PatchOperation::Add(AddOperation {
                        path: format!("{collection_path}/{}", escape_json_pointer_segment(&key)),
                        value,
                    })
                }));
                if index == last {
                    operations.push(PatchOperation::Remove(RemoveOperation {
                        path: SNAPSHOT_PENDING_PATH.to_string(),
                    }));
                }
            }
            LogEntry::from(Patch(operations))
        })
        .collect()
}

/// [`collection_snapshot`] that also sets `meta_path` to `meta` in its first
/// part, so the value changes together with the collection it describes.
pub fn collection_snapshot_with_meta(
    collection: &str,
    members: impl IntoIterator<Item = (String, Value)>,
    part_bytes: usize,
    meta_path: &str,
    meta: Value,
) -> Vec<LogEntry> {
    let mut entries = collection_snapshot(collection, members, part_bytes);
    if let Some(LogEntry::JsonPatch(Value::Array(operations))) = entries.first_mut() {
        let meta = PatchOperation::Add(AddOperation {
            path: meta_path.to_string(),
            value: meta,
        });
        operations.insert(
            1,
            serde_json::to_value(meta).expect("a patch operation serializes"),
        );
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn members(count: usize, text: usize) -> Vec<(String, Value)> {
        (0..count)
            .map(|index| {
                (
                    format!("id/{index}"),
                    json!({ "index": index, "text": "x".repeat(text) }),
                )
            })
            .collect()
    }

    fn patch_of(entry: &LogEntry) -> &Value {
        match entry {
            LogEntry::JsonPatch(patch) => patch,
            other => panic!("expected a patch, got {other:?}"),
        }
    }

    fn fold(entries: &[LogEntry]) -> Value {
        let mut document = json!({ "tasks": {} });
        for entry in entries {
            let patch: Patch = serde_json::from_value(patch_of(entry).clone()).unwrap();
            json_patch::patch(&mut document, &patch).unwrap();
        }
        document
    }

    #[test]
    fn a_snapshot_that_fits_is_one_replace_without_the_marker() {
        let entries = collection_snapshot("tasks", members(3, 10), SNAPSHOT_PART_BYTES);
        assert_eq!(entries.len(), 1);
        assert_eq!(patch_of(&entries[0]).as_array().unwrap().len(), 1);
        assert_eq!(patch_of(&entries[0])[0]["op"], "replace");
        assert_eq!(fold(&entries)["tasks"].as_object().unwrap().len(), 3);
    }

    #[test]
    fn meta_lands_with_the_first_part() {
        let entries = collection_snapshot_with_meta(
            "tasks",
            members(100, 1_000),
            10_000,
            RUN_WINDOW_PATH,
            json!({ "has_older": true }),
        );
        assert!(entries.len() > 1);
        let mut document = json!({ "tasks": {} });
        let patch: Patch = serde_json::from_value(patch_of(&entries[0]).clone()).unwrap();
        json_patch::patch(&mut document, &patch).unwrap();
        assert_eq!(document["run_window"], json!({ "has_older": true }));
        assert_eq!(fold(&entries)["tasks"].as_object().unwrap().len(), 100);
    }

    #[test]
    fn an_empty_collection_is_one_empty_replace() {
        let entries = collection_snapshot("tasks", Vec::new(), SNAPSHOT_PART_BYTES);
        assert_eq!(fold(&entries), json!({ "tasks": {} }));
    }

    #[test]
    fn a_large_snapshot_arrives_in_bounded_parts_framed_by_the_marker() {
        let part_bytes = 10_000;
        let entries = collection_snapshot("tasks", members(100, 1_000), part_bytes);
        assert!(entries.len() > 1);
        for entry in &entries {
            // Every part stays near the bound: members plus patch framing.
            assert!(patch_of(entry).to_string().len() < part_bytes + 2_000);
        }
        let mut document = json!({ "tasks": {} });
        for (index, entry) in entries.iter().enumerate() {
            let patch: Patch = serde_json::from_value(patch_of(entry).clone()).unwrap();
            json_patch::patch(&mut document, &patch).unwrap();
            let pending = document.pointer(SNAPSHOT_PENDING_PATH).is_some();
            assert_eq!(pending, index + 1 < entries.len(), "after part {index}");
        }
        let tasks = document["tasks"].as_object().unwrap();
        assert_eq!(tasks.len(), 100);
        assert_eq!(
            tasks["id/42"]["index"], 42,
            "keys with '/' survive escaping"
        );
    }

    #[test]
    fn a_member_larger_than_a_part_travels_alone() {
        let mut members = members(2, 10);
        members.insert(1, ("big".into(), json!({ "text": "x".repeat(50_000) })));
        let entries = collection_snapshot("tasks", members, 10_000);
        assert_eq!(entries.len(), 3);
        assert_eq!(fold(&entries)["tasks"].as_object().unwrap().len(), 3);
    }
}
