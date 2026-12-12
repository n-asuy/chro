//! One id-keyed collection of a patch stream, read row by row.
//!
//! A client that keeps a stream's whole document and decodes a collection
//! from it again after each change pays for every member per change. A
//! collection whose rows change one at a time (a session's runs, its
//! sessions) is read here instead: the reader turns each frame into the rows
//! it touched, so a change costs the changed row whatever the collection's
//! size.
//!
//! A snapshot is the `replace` of the whole collection, possibly sent in parts
//! framed by [`crate::SNAPSHOT_PENDING_PATH`]; it is reported once complete.
//! Every other operation must name one member (`/<collection>/<key>`). An
//! optional meta path carries a value describing the collection, set together
//! with its snapshot.

use serde_json::{Map, Value};

/// A change to the collection, in stream order.
#[derive(Debug, Clone, PartialEq)]
pub enum KeyedEvent {
    /// The whole collection as a (re)connection's snapshot holds it, and the
    /// meta value sent with it.
    Snapshot {
        rows: Vec<Value>,
        meta: Option<Value>,
    },
    /// A member was added or replaced.
    Upsert(Value),
    /// The member with this key was removed.
    Remove(String),
    /// The meta value changed outside a snapshot.
    Meta(Value),
}

/// Reads one collection out of a stream's patch frames.
#[derive(Debug)]
pub struct KeyedPatchReader {
    collection: String,
    meta: Option<String>,
    assembling: Option<Assembly>,
}

#[derive(Debug)]
struct Assembly {
    rows: Map<String, Value>,
    meta: Option<Value>,
    pending: bool,
}

impl KeyedPatchReader {
    /// A reader of `/<collection>`, and of `meta_path` when given.
    pub fn new(collection: &str, meta_path: Option<&str>) -> Self {
        Self {
            collection: format!("/{}", escape(collection)),
            meta: meta_path.map(str::to_owned),
            assembling: None,
        }
    }

    /// The changes one `json_patch` frame payload (an RFC 6902 operation
    /// array) makes, in order. Operations this reader does not follow are
    /// skipped: other paths, nested member paths, malformed operations.
    pub fn read(&mut self, patch: Value) -> Vec<KeyedEvent> {
        let Value::Array(operations) = patch else {
            return Vec::new();
        };
        let mut events = Vec::new();
        for operation in operations {
            if let Some(operation) = Operation::parse(operation) {
                self.apply(operation, &mut events);
            }
        }
        if self
            .assembling
            .as_ref()
            .is_some_and(|assembly| !assembly.pending)
        {
            let assembly = self.assembling.take().expect("checked above");
            events.push(KeyedEvent::Snapshot {
                rows: assembly.rows.into_iter().map(|(_, row)| row).collect(),
                meta: assembly.meta,
            });
        }
        events
    }

    fn apply(&mut self, operation: Operation, events: &mut Vec<KeyedEvent>) {
        let Operation { kind, path, value } = operation;
        if path == self.collection {
            if kind == Kind::Remove {
                return;
            }
            let rows = match value {
                Value::Object(rows) => rows,
                Value::Array(rows) => rows
                    .into_iter()
                    .enumerate()
                    .map(|(index, row)| (index.to_string(), row))
                    .collect(),
                _ => Map::new(),
            };
            self.assembling = Some(Assembly {
                rows,
                meta: None,
                pending: false,
            });
            return;
        }
        if path == crate::SNAPSHOT_PENDING_PATH {
            if let Some(assembly) = &mut self.assembling {
                assembly.pending = kind != Kind::Remove;
            }
            return;
        }
        if self.meta.as_deref() == Some(path.as_str()) {
            let value = if kind == Kind::Remove {
                Value::Null
            } else {
                value
            };
            match &mut self.assembling {
                Some(assembly) => assembly.meta = Some(value),
                None => events.push(KeyedEvent::Meta(value)),
            }
            return;
        }
        let Some(member) = path
            .strip_prefix(self.collection.as_str())
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|member| !member.contains('/'))
        else {
            return;
        };
        let key = unescape(member);
        match (kind, &mut self.assembling) {
            (Kind::Upsert, Some(assembly)) => {
                assembly.rows.insert(key, value);
            }
            (Kind::Remove, Some(assembly)) => {
                assembly.rows.remove(&key);
            }
            (Kind::Upsert, None) => events.push(KeyedEvent::Upsert(value)),
            (Kind::Remove, None) => events.push(KeyedEvent::Remove(key)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// `add` or `replace`: whole-value writes.
    Upsert,
    Remove,
}

/// One whole-value RFC 6902 operation.
struct Operation {
    kind: Kind,
    path: String,
    value: Value,
}

impl Operation {
    fn parse(operation: Value) -> Option<Self> {
        let Value::Object(mut operation) = operation else {
            return None;
        };
        let kind = match operation.get("op")?.as_str()? {
            "add" | "replace" => Kind::Upsert,
            "remove" => Kind::Remove,
            _ => return None,
        };
        let Value::String(path) = operation.remove("path")? else {
            return None;
        };
        let value = operation.remove("value").unwrap_or(Value::Null);
        Some(Self { kind, path, value })
    }
}

fn escape(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn unescape(segment: &str) -> String {
    segment.replace("~1", "/").replace("~0", "~")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn reader() -> KeyedPatchReader {
        KeyedPatchReader::new("task_runs", Some("/run_window"))
    }

    fn ids(rows: &[Value]) -> Vec<&str> {
        let mut ids = rows
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn a_snapshot_and_its_meta_arrive_as_one_event() {
        let events = reader().read(json!([
            {"op": "replace", "path": "/task_runs", "value": {"a": {"id": "a"}, "b": {"id": "b"}}},
            {"op": "add", "path": "/run_window", "value": {"has_older": true}},
        ]));
        let [KeyedEvent::Snapshot { rows, meta }] = events.as_slice() else {
            panic!("expected one snapshot, got {events:?}");
        };
        assert_eq!(ids(rows), ["a", "b"]);
        assert_eq!(meta, &Some(json!({"has_older": true})));
    }

    #[test]
    fn a_snapshot_in_parts_is_reported_once_complete() {
        let mut reader = reader();
        let first = reader.read(json!([
            {"op": "replace", "path": "/task_runs", "value": {"a": {"id": "a"}}},
            {"op": "add", "path": "/run_window", "value": {"has_older": false}},
            {"op": "add", "path": "/snapshot_pending", "value": true},
        ]));
        assert!(first.is_empty());
        let last = reader.read(json!([
            {"op": "add", "path": "/task_runs/b", "value": {"id": "b"}},
            {"op": "remove", "path": "/snapshot_pending"},
        ]));
        let [KeyedEvent::Snapshot { rows, meta }] = last.as_slice() else {
            panic!("expected one snapshot, got {last:?}");
        };
        assert_eq!(ids(rows), ["a", "b"]);
        assert_eq!(meta, &Some(json!({"has_older": false})));
    }

    #[test]
    fn member_changes_carry_only_the_changed_row() {
        let mut reader = reader();
        reader.read(json!([{"op": "replace", "path": "/task_runs", "value": {}}]));
        let events = reader.read(json!([
            {"op": "add", "path": "/task_runs/a", "value": {"id": "a"}},
            {"op": "replace", "path": "/task_runs/a", "value": {"id": "a", "status": "running"}},
            {"op": "remove", "path": "/task_runs/b~1c"},
            {"op": "replace", "path": "/task_runs/a/status", "value": "completed"},
            {"op": "add", "path": "/approvals/x", "value": {}},
        ]));
        assert_eq!(
            events,
            [
                KeyedEvent::Upsert(json!({"id": "a"})),
                KeyedEvent::Upsert(json!({"id": "a", "status": "running"})),
                KeyedEvent::Remove("b/c".into()),
            ]
        );
    }

    #[test]
    fn a_resync_replaces_the_collection_again() {
        let mut reader = reader();
        reader.read(json!([{"op": "replace", "path": "/task_runs", "value": {"a": {"id": "a"}}}]));
        let events = reader
            .read(json!([{"op": "replace", "path": "/task_runs", "value": {"z": {"id": "z"}}}]));
        assert!(matches!(
            events.as_slice(),
            [KeyedEvent::Snapshot { rows, meta: None }] if ids(rows) == ["z"]
        ));
    }
}
