//! Projection for the task-run live diff JSON-Patch document.

use serde::Deserialize as _;
use server_contract::{Diff, WorkingDiffEntry};

use crate::PatchDocument;

/// Largest pair of file contents (old plus new, in bytes) a client diffs
/// line by line; past it the diff shows as too large to render.
pub const MAX_INLINE_DIFF_BYTES: usize = 512 * 1024;

/// The pinned server has emitted both `{type:"DIFF", content:{...}}` and a
/// legacy raw diff value. Retain both forms exactly like the original hook,
/// skip unrelated sentinels, and use the map key as the canonical path.
pub fn run_diffs_from_document(document: &PatchDocument) -> Vec<WorkingDiffEntry> {
    let Some(entries) = document
        .root()
        .get("diffs")
        .and_then(|value| value.as_object())
    else {
        return Vec::new();
    };
    let mut diffs = entries
        .iter()
        .filter_map(|(path, entry)| {
            let content = if entry.get("type").and_then(|value| value.as_str()) == Some("DIFF") {
                entry.get("content")?
            } else if entry.get("change").is_some() {
                entry
            } else {
                return None;
            };
            Some(WorkingDiffEntry {
                path: path.clone(),
                diff: Diff::deserialize(content).ok()?,
            })
        })
        .collect::<Vec<_>>();
    diffs.sort_by(|a, b| a.path.cmp(&b.path));
    diffs
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn diff(path: &str) -> serde_json::Value {
        json!({
            "change": "modified",
            "old_path": path,
            "new_path": path,
            "old_content": "old\n",
            "new_content": "new\n",
            "content_omitted": false,
            "additions": 1,
            "deletions": 1,
            "is_binary": false
        })
    }

    #[test]
    fn wrapper_and_legacy_values_project_and_sort_without_sentinels() {
        let document = PatchDocument::with_root(json!({
            "diffs": {
                "z.rs": diff("wrong-key.rs"),
                "a.rs": {"type": "DIFF", "content": diff("a.rs")},
                "ignored": {"type": "OTHER", "content": {}},
                "malformed": {"change": "future"}
            },
            "approvals": {}
        }));
        let projected = run_diffs_from_document(&document);
        assert_eq!(
            projected
                .iter()
                .map(|entry| entry.path.as_str())
                .collect::<Vec<_>>(),
            vec!["a.rs", "z.rs"]
        );
        assert_eq!(projected[1].diff.old_path.as_deref(), Some("wrong-key.rs"));
    }
}
