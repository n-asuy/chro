//! The virtual document a patch stream maintains.
//!
//! Each `/streams/*` socket describes a JSON document that the first frame
//! establishes and later frames mutate. The shape differs per stream: the task
//! stream keeps a map of tasks under `/tasks`, while log streams keep an array
//! under `/entries`. So the document is generic: it is seeded with the root the
//! stream expects (an RFC 6902 `replace /tasks` needs `/tasks` to already
//! exist), and a collection is read by key, tolerating both arrays and
//! id-keyed objects.
//!
//! Patch application matches the original shared stream registry's deliberately
//! forgiving policy. Operations are deduplicated by target path, an out-of-order
//! `replace` of a missing object member is retried as `add`, and an unapplicable
//! operation is dropped without preventing later operations from landing.
//!
//! A typed read skips a row that no longer decodes, so one bad row cannot
//! empty a whole list, but never silently: each distinct decode error is
//! logged once per stream document with the collection key, an example row
//! id, and how many rows share it.

use anyhow::{Context, Result};
use json_patch::{AddOperation, Patch, PatchOperation};
use serde::Deserialize as _;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

/// Accumulated state of one patch stream.
#[derive(Debug, Clone)]
pub struct PatchDocument {
    root: Value,
    /// Sparse server indexes for array collections such as `/entries/N`.
    /// Log history is bounded, so reconnect can begin with a replace whose
    /// original add was evicted. This map keeps that server index stable while
    /// the materialized JSON array remains dense for downstream consumers.
    indexed_arrays: HashMap<String, BTreeMap<usize, Value>>,
    /// Generic operations can change nested values independently from the
    /// sparse index. Keep their established fallback semantics thereafter.
    indexed_arrays_in_sync: bool,
    /// `(collection key, serde error)` pairs already logged. Shared by the
    /// clones a stream hands out per frame, so a row that stays malformed is
    /// reported once per connection rather than once per frame.
    reported_decode_errors: Arc<Mutex<HashSet<(String, String)>>>,
}

/// A typed read of one collection: the rows that decoded, and the ones that
/// did not.
#[derive(Debug)]
pub struct DecodedCollection<T> {
    pub key: String,
    pub rows: Vec<T>,
    pub rejected: Vec<RejectedRow>,
}

/// A row skipped by a typed read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedRow {
    /// The row's `id` field, when it has one.
    pub id: Option<String>,
    pub error: String,
}

/// Rejected rows of one collection that share a decode error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeErrorGroup {
    pub key: String,
    pub error: String,
    pub count: usize,
    pub example_id: Option<String>,
}

impl Default for PatchDocument {
    fn default() -> Self {
        PatchDocument {
            root: json!({}),
            indexed_arrays: HashMap::new(),
            indexed_arrays_in_sync: true,
            reported_decode_errors: Arc::default(),
        }
    }
}

impl PatchDocument {
    /// A document seeded with an empty object.
    pub fn new() -> PatchDocument {
        PatchDocument::default()
    }

    /// A document seeded with a specific root, so the stream's first
    /// `replace`/`add` against an existing container succeeds.
    pub fn with_root(root: Value) -> PatchDocument {
        let indexed_arrays = seed_indexed_arrays(&root);
        PatchDocument {
            root,
            indexed_arrays,
            indexed_arrays_in_sync: true,
            reported_decode_errors: Arc::default(),
        }
    }

    /// Apply one `json_patch` frame payload.
    pub fn apply(&mut self, patch: &Value) -> Result<()> {
        let patch = Patch::deserialize(patch).context("decode RFC 6902 patch")?;
        if self.apply_indexed_operations(&patch) {
            return Ok(());
        }
        // Updates to unrelated collections (for example approvals) leave the
        // indexed payloads aligned. Mixed/nested array operations retain the
        // conservative legacy path for the rest of this document's lifetime.
        self.indexed_arrays_in_sync &= !patch.0.iter().any(|operation| {
            let path = operation.path().to_string();
            self.indexed_arrays.keys().any(|collection| {
                let touches = |path: &str| path == collection || path.starts_with(&format!("{collection}/"));
                touches(&path) || matches!(operation, PatchOperation::Move(moved) if touches(moved.from.as_ref()))
            })
        });
        // Each operation lands or is dropped on its own (a failed one leaves
        // the document as it was), so operations apply in place: copying the
        // whole document per frame made a burst of frames quadratic.
        let root = &mut self.root;
        let indexed_arrays = &mut self.indexed_arrays;

        // The browser registry batches frames for one event-loop turn and
        // retains only the last operation for each path. Preserve that rule
        // within every received payload; sequential payloads still converge to
        // the same final document before the app's coalesced UI feed is read.
        let mut last_index_by_path = HashMap::new();
        for (index, operation) in patch.0.iter().enumerate() {
            last_index_by_path.insert(operation.path().to_string(), index);
        }

        for (index, operation) in patch.0.into_iter().enumerate() {
            let path = operation.path().to_string();
            if last_index_by_path.get(&path).copied() != Some(index) {
                continue;
            }

            if let Some((collection_path, server_index)) =
                indexed_array_target(indexed_arrays, &path)
            {
                let next_value = match &operation {
                    PatchOperation::Add(add) => Some(add.value.clone()),
                    PatchOperation::Replace(replace) => Some(replace.value.clone()),
                    PatchOperation::Remove(_) => None,
                    _ => {
                        tracing::warn!(target: "backend", %path, "dropped unsupported indexed-array JSON patch operation");
                        continue;
                    }
                };
                let entries = indexed_arrays
                    .get_mut(&collection_path)
                    .expect("indexed collection was checked above");
                if let Some(value) = next_value {
                    entries.insert(server_index, value);
                } else {
                    entries.remove(&server_index);
                }
                if !materialize_indexed_array(root, &collection_path, entries) {
                    tracing::warn!(target: "backend", %path, "dropped JSON patch for missing indexed array");
                }
                continue;
            }

            if json_patch::patch(root, std::slice::from_ref(&operation)).is_ok() {
                refresh_indexed_array(root, &path, indexed_arrays);
                continue;
            }

            let PatchOperation::Replace(replace) = operation else {
                tracing::warn!(target: "backend", %path, "dropped unapplicable JSON patch operation");
                continue;
            };
            if !pointer_parent_is_object(root, &path) {
                tracing::warn!(target: "backend", %path, "dropped unapplicable array or scalar replace operation");
                continue;
            }

            let upsert = Patch(vec![PatchOperation::Add(AddOperation {
                path: replace.path,
                value: replace.value,
            })]);
            if json_patch::patch(root, &upsert).is_err() {
                tracing::warn!(target: "backend", %path, "dropped unapplicable JSON patch replace upsert");
            }
        }
        Ok(())
    }

    /// The common log protocol only upserts/removes whole indexed entries.
    /// Update their dense array positions without cloning or rematerializing
    /// every retained payload. Mixed/generic frames use the original path.
    fn apply_indexed_operations(&mut self, patch: &Patch) -> bool {
        if !self.indexed_arrays_in_sync {
            return false;
        }
        for operation in &patch.0 {
            if !matches!(
                operation,
                PatchOperation::Add(_) | PatchOperation::Replace(_) | PatchOperation::Remove(_)
            ) {
                return false;
            }
            let Some((collection, _)) =
                indexed_array_target(&self.indexed_arrays, operation.path().as_ref())
            else {
                return false;
            };
            if self
                .root
                .pointer(&collection)
                .and_then(Value::as_array)
                .map(Vec::len)
                != self.indexed_arrays.get(&collection).map(BTreeMap::len)
            {
                return false;
            }
        }
        let mut last_by_path = HashMap::new();
        for (index, operation) in patch.0.iter().enumerate() {
            last_by_path.insert(operation.path().to_string(), index);
        }
        for (index, operation) in patch.0.iter().enumerate() {
            let path = operation.path().to_string();
            if last_by_path.get(&path) != Some(&index) {
                continue;
            }
            let (collection, server_index) = indexed_array_target(&self.indexed_arrays, &path)
                .expect("validated indexed operation");
            let entries = self
                .indexed_arrays
                .get_mut(&collection)
                .expect("validated indexed collection");
            let position = if entries
                .last_key_value()
                .is_none_or(|(last, _)| *last < server_index)
            {
                entries.len()
            } else {
                entries.range(..server_index).count()
            };
            let array = self
                .root
                .pointer_mut(&collection)
                .and_then(Value::as_array_mut)
                .expect("validated dense collection");
            let value = match operation {
                PatchOperation::Add(add) => Some(&add.value),
                PatchOperation::Replace(replace) => Some(&replace.value),
                PatchOperation::Remove(_) => None,
                _ => unreachable!("validated indexed operation"),
            };
            if let Some(value) = value {
                if entries.insert(server_index, value.clone()).is_some() {
                    array[position] = value.clone();
                } else {
                    array.insert(position, value.clone());
                }
            } else if entries.remove(&server_index).is_some() {
                array.remove(position);
            }
        }
        true
    }

    /// Read a named collection as raw values. The container may be an array
    /// (order preserved) or an id-keyed object (values only).
    pub fn collection(&self, key: &str) -> Vec<Value> {
        self.collection_values(key).cloned().collect()
    }

    fn collection_values(&self, key: &str) -> impl Iterator<Item = &Value> {
        let (items, values) = match self.root.get(key) {
            Some(Value::Array(items)) => (Some(items.iter()), None),
            Some(Value::Object(map)) => (None, Some(map.values())),
            _ => (None, None),
        };
        items
            .into_iter()
            .flatten()
            .chain(values.into_iter().flatten())
    }

    /// Deserialize a named collection into `T`. A row that does not decode
    /// is skipped so the rest of the list still shows, and its error is
    /// logged once per stream document (see [`Self::unreported_decode_errors`]).
    pub fn collection_as<T: serde::de::DeserializeOwned>(&self, key: &str) -> Vec<T> {
        let decoded = self.decode_collection(key);
        for group in self.unreported_decode_errors(&decoded) {
            tracing::warn!(
                target: "backend",
                collection = %group.key,
                example_id = group.example_id.as_deref().unwrap_or("<none>"),
                rows = group.count,
                error = %group.error,
                "skipped stream rows that do not decode"
            );
        }
        decoded.rows
    }

    /// Deserialize a named collection into `T`, keeping every row that does
    /// not decode alongside the ones that do.
    pub fn decode_collection<T: serde::de::DeserializeOwned>(
        &self,
        key: &str,
    ) -> DecodedCollection<T> {
        let mut decoded = DecodedCollection {
            key: key.to_string(),
            rows: Vec::new(),
            rejected: Vec::new(),
        };
        for value in self.collection_values(key) {
            match T::deserialize(value) {
                Ok(row) => decoded.rows.push(row),
                Err(error) => decoded.rejected.push(RejectedRow {
                    id: value.get("id").map(|id| match id {
                        Value::String(id) => id.clone(),
                        other => other.to_string(),
                    }),
                    error: error.to_string(),
                }),
            }
        }
        decoded
    }

    /// Group a typed read's rejected rows by error, returning only the
    /// groups this stream document has not reported yet and marking them
    /// reported. A snapshot of thousands of rows broken the same way yields
    /// one group.
    pub fn unreported_decode_errors<T>(
        &self,
        decoded: &DecodedCollection<T>,
    ) -> Vec<DecodeErrorGroup> {
        let mut groups: Vec<DecodeErrorGroup> = Vec::new();
        let mut group_by_error: HashMap<&str, usize> = HashMap::new();
        for rejected in &decoded.rejected {
            match group_by_error.get(rejected.error.as_str()) {
                Some(&index) => groups[index].count += 1,
                None => {
                    group_by_error.insert(&rejected.error, groups.len());
                    groups.push(DecodeErrorGroup {
                        key: decoded.key.clone(),
                        error: rejected.error.clone(),
                        count: 1,
                        example_id: rejected.id.clone(),
                    });
                }
            }
        }
        let mut reported = self
            .reported_decode_errors
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        groups.retain(|group| reported.insert((group.key.clone(), group.error.clone())));
        groups
    }

    pub fn root(&self) -> &Value {
        &self.root
    }
}

fn seed_indexed_arrays(root: &Value) -> HashMap<String, BTreeMap<usize, Value>> {
    let Some(object) = root.as_object() else {
        return HashMap::new();
    };
    object
        .iter()
        .filter_map(|(key, value)| {
            let array = value.as_array()?;
            let path = format!("/{}", key.replace('~', "~0").replace('/', "~1"));
            Some((path, array.iter().cloned().enumerate().collect()))
        })
        .collect()
}

fn indexed_array_target(
    indexed_arrays: &HashMap<String, BTreeMap<usize, Value>>,
    path: &str,
) -> Option<(String, usize)> {
    let (collection_path, index) = path.rsplit_once('/')?;
    if !indexed_arrays.contains_key(collection_path) {
        return None;
    }
    Some((collection_path.to_string(), index.parse().ok()?))
}

fn materialize_indexed_array(
    document: &mut Value,
    collection_path: &str,
    entries: &BTreeMap<usize, Value>,
) -> bool {
    let Some(collection) = document.pointer_mut(collection_path) else {
        return false;
    };
    *collection = Value::Array(entries.values().cloned().collect());
    true
}

fn refresh_indexed_array(
    document: &Value,
    path: &str,
    indexed_arrays: &mut HashMap<String, BTreeMap<usize, Value>>,
) {
    if !indexed_arrays.contains_key(path) {
        return;
    }
    let Some(array) = document.pointer(path).and_then(Value::as_array) else {
        indexed_arrays.remove(path);
        return;
    };
    indexed_arrays.insert(
        path.to_string(),
        array.iter().cloned().enumerate().collect(),
    );
}

fn pointer_parent_is_object(document: &Value, path: &str) -> bool {
    let mut parent = document;
    let mut segments = path.split('/').skip(1).collect::<Vec<_>>();
    segments.pop();
    for segment in segments {
        let segment = segment.replace("~1", "/").replace("~0", "~");
        parent = match parent {
            Value::Object(object) => match object.get(&segment) {
                Some(value) => value,
                None => return false,
            },
            Value::Array(array) => match segment.parse::<usize>().ok().and_then(|i| array.get(i)) {
                Some(value) => value,
                None => return false,
            },
            _ => return false,
        };
    }
    parent.is_object()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_appends_preserve_existing_payload_storage() {
        let mut doc = PatchDocument::with_root(json!({"entries": []}));
        doc.apply(&json!([{"op":"add", "path":"/entries/0", "value":{"content":"large output ".repeat(4096)}}])).unwrap();
        let original = doc.root()["entries"][0]["content"]
            .as_str()
            .unwrap()
            .as_ptr();
        for index in 1..100 {
            doc.apply(
                &json!([{"op":"add", "path":format!("/entries/{index}"), "value":{"index":index}}]),
            )
            .unwrap();
            assert_eq!(
                doc.root()["entries"][0]["content"]
                    .as_str()
                    .unwrap()
                    .as_ptr(),
                original,
                "an unrelated entry append must not copy retained payload bytes"
            );
        }
        assert_eq!(doc.collection("entries").len(), 100);
    }

    #[test]
    fn indexed_updates_match_legacy_sparse_and_generic_semantics() {
        let root = json!({"entries":[], "approvals":{}, "future_metadata":{"retained":true}});
        let mut optimized = PatchDocument::with_root(root.clone());
        let mut reference = PatchDocument::with_root(root);
        reference.indexed_arrays_in_sync = false;
        for index in 0..200 {
            let server_index = (index * 17) % 31;
            let patch = if index % 7 == 0 {
                json!([{"op":"remove", "path":format!("/entries/{server_index}")}])
            } else {
                json!([
                    {"op":"add", "path":format!("/entries/{server_index}"), "value":{"revision":"superseded"}},
                    {"op":"replace", "path":format!("/entries/{server_index}"), "value":{"revision":index,"future_metadata":{"retained":true}}}
                ])
            };
            optimized.apply(&patch).unwrap();
            reference.apply(&patch).unwrap();
            assert_eq!(optimized.root(), reference.root());
        }
        for patch in [
            json!([{"op":"add","path":"/approvals/pending","value":{"status":"created"}}]),
            json!([{"op":"replace","path":"/entries/99","value":{"content":"preserved storage"}}]),
            json!([{"op":"replace","path":"/entries/0/revision","value":"nested"}]),
            json!([{"op":"replace","path":"/entries/101","value":{"revision":"after nested operation"}}]),
            json!([{"op":"replace","path":"/entries","value":[{"revision":"whole array"}]}]),
            json!([{"op":"add","path":"/entries/8","value":{"revision":"after array reset"}}]),
        ] {
            optimized.apply(&patch).unwrap();
            reference.apply(&patch).unwrap();
            assert_eq!(optimized.root(), reference.root());
        }
    }

    #[test]
    fn unrelated_approval_updates_keep_following_entry_updates_in_place() {
        let mut doc = PatchDocument::with_root(json!({"entries":[],"approvals":{}}));
        doc.apply(&json!([{"op":"add","path":"/entries/0","value":{"content":"large output".repeat(4096)}}])).unwrap();
        doc.apply(&json!([{"op":"add","path":"/approvals/pending","value":{"status":"created"}}]))
            .unwrap();
        let payload = doc.root()["entries"][0]["content"]
            .as_str()
            .unwrap()
            .as_ptr();
        doc.apply(&json!([{"op":"replace","path":"/entries/9","value":{"content":"later"}}]))
            .unwrap();
        assert_eq!(
            doc.root()["entries"][0]["content"]
                .as_str()
                .unwrap()
                .as_ptr(),
            payload
        );
    }

    #[test]
    fn task_stream_shape_replace_then_mutate_a_keyed_map() {
        // Mirrors the real tasks stream: seed `{"tasks":{}}`, first frame is a
        // whole-map replace, later frames touch individual ids.
        let mut doc = PatchDocument::with_root(json!({ "tasks": {} }));

        doc.apply(&json!([{
            "op": "replace",
            "path": "/tasks",
            "value": {
                "a": { "id": "a", "title": "first", "status": "pending" },
                "b": { "id": "b", "title": "second", "status": "pending" }
            }
        }]))
        .unwrap();
        assert_eq!(doc.collection("tasks").len(), 2);

        // A live update to one task.
        doc.apply(&json!([{"op": "replace", "path": "/tasks/a/status", "value": "in_progress"}]))
            .unwrap();
        // A new task added.
        doc.apply(
            &json!([{"op": "add", "path": "/tasks/c", "value": {"id": "c", "title": "third"}}]),
        )
        .unwrap();
        // A task removed.
        doc.apply(&json!([{"op": "remove", "path": "/tasks/b"}]))
            .unwrap();

        let ids: Vec<String> = doc
            .collection("tasks")
            .iter()
            .filter_map(|t| t.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        assert!(ids.contains(&"a".to_string()));
        assert!(ids.contains(&"c".to_string()));
        assert!(!ids.contains(&"b".to_string()));
    }

    #[test]
    fn log_stream_shape_array_under_entries() {
        let mut doc = PatchDocument::with_root(json!({ "entries": [] }));
        doc.apply(&json!([{"op": "add", "path": "/entries/0", "value": {"id": "a"}}]))
            .unwrap();
        doc.apply(&json!([{"op": "add", "path": "/entries/1", "value": {"id": "b"}}]))
            .unwrap();
        let coll = doc.collection("entries");
        assert_eq!(coll.len(), 2);
        assert_eq!(coll[1]["id"], "b");
    }

    #[test]
    fn an_unapplicable_operation_is_dropped_but_later_operations_still_land() {
        let mut doc = PatchDocument::with_root(json!({ "tasks": {} }));
        doc.apply(&json!([
            {"op": "remove", "path": "/tasks/ghost"},
            {"op": "add", "path": "/tasks/a", "value": {"id": "a"}}
        ]))
        .unwrap();
        assert_eq!(doc.collection("tasks"), vec![json!({"id": "a"})]);
    }

    #[test]
    fn a_missing_object_member_replace_is_upserted_like_the_original_registry() {
        let mut doc = PatchDocument::with_root(json!({ "tasks": {} }));
        doc.apply(&json!([{
            "op": "replace",
            "path": "/tasks/t9",
            "value": {"id": "t9", "revision": 1}
        }]))
        .unwrap();
        assert_eq!(
            doc.root()["tasks"]["t9"],
            json!({"id": "t9", "revision": 1})
        );
    }

    #[test]
    fn same_path_operations_keep_only_the_last_operation() {
        let mut doc = PatchDocument::with_root(json!({ "tasks": {} }));
        doc.apply(&json!([
            {"op": "add", "path": "/tasks/t9", "value": {"revision": 1}},
            {"op": "replace", "path": "/tasks/t9", "value": {"revision": 2}},
            {"op": "add", "path": "/tasks/t1", "value": {"revision": 1}}
        ]))
        .unwrap();
        assert_eq!(doc.root()["tasks"]["t9"], json!({"revision": 2}));
        assert_eq!(doc.root()["tasks"]["t1"], json!({"revision": 1}));
    }

    #[test]
    fn missing_array_index_replace_upserts_by_stable_server_index() {
        let mut doc = PatchDocument::with_root(json!({ "entries": [] }));
        doc.apply(&json!([{
            "op": "replace",
            "path": "/entries/41",
            "value": {"revision": 1}
        }]))
        .unwrap();
        doc.apply(&json!([{
            "op": "replace",
            "path": "/entries/41",
            "value": {"revision": 2}
        }]))
        .unwrap();
        assert_eq!(doc.root(), &json!({"entries": [{"revision": 2}]}));
    }

    #[test]
    fn sparse_log_entries_keep_server_order_without_dense_placeholders() {
        let mut doc = PatchDocument::with_root(json!({ "entries": [] }));
        doc.apply(&json!([
            {"op": "replace", "path": "/entries/9", "value": {"id": "late"}},
            {"op": "replace", "path": "/entries/5", "value": {"id": "early"}}
        ]))
        .unwrap();
        assert_eq!(
            doc.collection("entries"),
            vec![json!({"id": "early"}), json!({"id": "late"})]
        );
    }

    #[test]
    fn typed_projection_skips_rows_that_do_not_match() {
        #[derive(serde::Deserialize)]
        struct Row {
            id: String,
        }

        let mut doc = PatchDocument::with_root(json!({ "entries": [] }));
        doc.apply(&json!([{"op": "add", "path": "/entries/0", "value": {"id": "a"}}]))
            .unwrap();
        doc.apply(&json!([{"op": "add", "path": "/entries/1", "value": {"unrelated": true}}]))
            .unwrap();

        let rows: Vec<Row> = doc.collection_as("entries");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "a");
    }

    #[derive(Debug, serde::Deserialize)]
    struct TaskRow {
        id: String,
        title: String,
    }

    #[test]
    fn decoding_a_collection_keeps_good_rows_and_reports_the_malformed_one() {
        let doc = PatchDocument::with_root(json!({ "tasks": {
            "a": {"id": "a", "title": "first"},
            "b": {"id": "b", "title": 7},
            "c": {"id": "c", "title": "third"},
        }}));

        let decoded = doc.decode_collection::<TaskRow>("tasks");

        let ids: Vec<&str> = decoded.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["a", "c"]);
        assert_eq!(decoded.rows[1].title, "third");
        assert_eq!(decoded.rejected.len(), 1);
        assert_eq!(decoded.rejected[0].id.as_deref(), Some("b"));
        assert!(
            decoded.rejected[0].error.contains("invalid type"),
            "the serde error is kept: {}",
            decoded.rejected[0].error
        );
    }

    #[test]
    fn a_rejected_row_without_an_id_is_still_reported() {
        let doc = PatchDocument::with_root(json!({ "tasks": [{"title": "orphan"}] }));

        let decoded = doc.decode_collection::<TaskRow>("tasks");

        assert!(decoded.rows.is_empty());
        assert_eq!(decoded.rejected.len(), 1);
        assert_eq!(decoded.rejected[0].id, None);
        assert!(decoded.rejected[0].error.contains("missing field `id`"));
    }

    #[test]
    fn each_distinct_decode_error_is_reported_once_per_stream_document() {
        let rows: Vec<Value> = (0..1000)
            .map(|index| json!({"id": format!("bad-{index}")}))
            .chain([
                json!({"id": "odd", "title": false}),
                json!({"id": "ok", "title": "t"}),
            ])
            .collect();
        let doc = PatchDocument::with_root(json!({ "tasks": rows }));

        let first = doc.unreported_decode_errors(&doc.decode_collection::<TaskRow>("tasks"));
        assert_eq!(first.len(), 2, "one report per distinct error: {first:?}");
        let missing = first
            .iter()
            .find(|group| group.error.contains("missing field `title`"))
            .expect("missing-field group");
        assert_eq!(missing.count, 1000);
        assert_eq!(missing.example_id.as_deref(), Some("bad-0"));

        // Later frames of the same stream carry clones of its document.
        let later_frame = doc.clone();
        assert!(later_frame
            .unreported_decode_errors(&later_frame.decode_collection::<TaskRow>("tasks"))
            .is_empty());

        // A new connection starts a new document and reports again.
        let reconnected = PatchDocument::with_root(doc.root().clone());
        assert_eq!(
            reconnected
                .unreported_decode_errors(&reconnected.decode_collection::<TaskRow>("tasks"))
                .len(),
            2
        );
    }

    #[test]
    fn a_replace_of_the_whole_container_resets_it() {
        let mut doc = PatchDocument::with_root(json!({ "tasks": { "a": {"id": "a"} } }));
        doc.apply(&json!([{"op": "replace", "path": "/tasks", "value": {}}]))
            .unwrap();
        assert!(doc.collection("tasks").is_empty());
    }
}
