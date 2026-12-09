//! The wire shapes the desktop's conversation reads, and how a session's
//! conversation is assembled from them (SwiftUI app:
//! ChroServices/ConversationLiveWire.swift; desktop: use-conversation-history.ts).
use super::model::*;
use chrono::{DateTime, Utc};
use log_types::{ActionType, NormalizedEntry, NormalizedEntryError, NormalizedEntryType};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};

/// The desktop loads the newest three finished runs (plus the running one) and three more per page.
pub const HISTORY_PAGE: usize = 3;

/// One task run (`/streams/tasks/:task_id/runs`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub id: String,
    pub status: String,
    pub created_at: Option<DateTime<Utc>>,
    pub target_branch: Option<String>,
    pub container_ref: Option<String>,
}

impl Run {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.to_owned(),
            status: value.get("status")?.as_str()?.to_owned(),
            created_at: value
                .get("created_at")
                .and_then(Value::as_str)
                .and_then(parse_time),
            target_branch: opt_str(value, "target_branch"),
            container_ref: opt_str(value, "container_ref"),
        })
    }

    pub fn is_active(&self) -> bool {
        self.status == "running" || self.status == "pending"
    }
}

/// One task session (`/streams/tasks/:task_id/sessions`): its prompt is the turn's user message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskSession {
    pub id: String,
    pub run_id: Option<String>,
    pub prompt: Option<String>,
}

impl TaskSession {
    pub fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            id: value.get("id")?.as_str()?.to_owned(),
            run_id: opt_str(value, "task_run_id"),
            prompt: opt_str(value, "prompt"),
        })
    }
}

fn opt_str(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// The collection under `key` of a snapshot stream's document, e.g. `{"task_runs": {id: row}}`.
fn collection<'a>(document: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    document
        .get(key)
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|rows| rows.values())
}

/// The runs, oldest first.
pub fn runs(document: &Value) -> Vec<Run> {
    let mut runs: Vec<Run> = collection(document, "task_runs")
        .filter_map(Run::parse)
        .collect();
    runs.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
    runs
}

pub fn sessions(document: &Value) -> Vec<TaskSession> {
    collection(document, "task_sessions")
        .filter_map(TaskSession::parse)
        .collect()
}

/// Queue order: `seq`, then arrival (orderSessionQueue).
pub fn queue(document: &Value) -> Vec<QueuedPrompt> {
    let mut rows: Vec<(f64, String, QueuedPrompt)> = collection(document, "session_queue")
        .filter_map(|row| {
            Some((
                row.get("seq").and_then(Value::as_f64).unwrap_or(0.),
                opt_str(row, "created_at").unwrap_or_default(),
                QueuedPrompt {
                    id: row.get("id")?.as_str()?.to_owned(),
                    prompt: row.get("prompt")?.as_str()?.to_owned(),
                },
            ))
        })
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    rows.into_iter().map(|(_, _, item)| item).collect()
}

/// A message of a `/streams/*` document stream (`{type, payload}`), or the
/// `{"error": ...}` a stream sends when it fails.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamMessage {
    Patch(Vec<Value>),
    Failure(String),
    Other,
}

impl StreamMessage {
    pub fn parse(value: &Value) -> Self {
        if let Some(error) = value.get("error").and_then(Value::as_str) {
            return Self::Failure(error.to_owned());
        }
        match (
            value.get("type").and_then(Value::as_str),
            value.get("payload"),
        ) {
            (Some("json_patch"), Some(Value::Array(operations))) => Self::Patch(operations.clone()),
            _ => Self::Other,
        }
    }
}

/// A message of `/streams/task-runs/:id/logs`.
#[derive(Clone, Debug, PartialEq)]
pub enum LogMessage {
    /// The replay is being built: a sign of life before its first patch.
    ReplayStarted,
    Patch(Vec<Value>),
    Finished,
    Failure(String),
    Ignored,
}

impl LogMessage {
    pub fn parse(value: &Value) -> Self {
        let Some(object) = value.as_object() else {
            return Self::Ignored;
        };
        if let Some(Value::Array(operations)) = object.get("JsonPatch") {
            Self::Patch(operations.clone())
        } else if object.get("finished").and_then(Value::as_bool) == Some(true) {
            Self::Finished
        } else if object.get("replayStarted").and_then(Value::as_bool) == Some(true) {
            Self::ReplayStarted
        } else if let Some(error) = object.get("error").and_then(Value::as_str) {
            Self::Failure(error.to_owned())
        } else {
            Self::Ignored
        }
    }
}

/// One run's log document as its patches built it: entries by index, approvals by id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunLog {
    pub entries: BTreeMap<usize, Value>,
    pub approvals: BTreeMap<String, Value>,
    /// `{"finished":true}` arrived: the history is complete.
    finished: bool,
    /// What an earlier subscription read and the current replay has not replaced yet.
    stale_entries: HashSet<usize>,
    stale_approvals: HashSet<String>,
}

impl RunLog {
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// A new subscription replays the log from its beginning. What was read stays
    /// in place until the replay replaces it, so a log that is shown never shrinks.
    pub fn replay_starts(&mut self) {
        self.stale_entries = self.entries.keys().copied().collect();
        self.stale_approvals = self.approvals.keys().cloned().collect();
        self.finished = false;
    }

    /// The log ended. What the replay did not hold is not part of it, unless the
    /// replay held nothing: that erases no turn (shouldReplaceLiveEntriesWithReplay).
    pub fn finish(&mut self) {
        if self.stale_entries.len() < self.entries.len() {
            let stale = std::mem::take(&mut self.stale_entries);
            self.entries.retain(|k, _| !stale.contains(k));
        }
        let stale = std::mem::take(&mut self.stale_approvals);
        self.approvals.retain(|k, _| !stale.contains(k));
        self.stale_entries.clear();
        self.finished = true;
    }

    /// Applies `{"JsonPatch": [ops]}`; the last op on a path wins.
    pub fn apply(&mut self, operations: &[Value]) {
        for operation in operations {
            let (Some(path), Some(op)) = (
                operation.get("path").and_then(Value::as_str),
                operation.get("op").and_then(Value::as_str),
            ) else {
                continue;
            };
            let tokens = pointer(path);
            let value = operation.get("value");
            match (tokens.first().map(String::as_str), tokens.len()) {
                (Some("entries"), 1) => {
                    self.entries.clear();
                    self.stale_entries.clear();
                    if op != "remove" {
                        if let Some(Value::Array(items)) = value {
                            self.entries.extend(items.iter().cloned().enumerate());
                        }
                    }
                }
                (Some("entries"), 2) => {
                    let Ok(index) = tokens[1].parse::<usize>() else {
                        continue;
                    };
                    self.stale_entries.remove(&index);
                    if op == "remove" {
                        self.entries.remove(&index);
                    } else if let Some(value) = value {
                        self.entries.insert(index, value.clone());
                    }
                }
                (Some("approvals"), 1) => {
                    self.stale_approvals.clear();
                    self.approvals = match (op, value) {
                        ("remove", _) => BTreeMap::new(),
                        (_, Some(Value::Object(map))) => {
                            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
                        }
                        _ => BTreeMap::new(),
                    };
                }
                (Some("approvals"), 2) => {
                    let key = &tokens[1];
                    self.stale_approvals.remove(key);
                    if op == "remove" {
                        self.approvals.remove(key);
                    } else if let Some(value) = value {
                        self.approvals.insert(key.clone(), value.clone());
                    }
                }
                _ => {}
            }
        }
    }

    /// The JSON size of the log, near enough to bound what the phone keeps.
    pub fn approximate_bytes(&self) -> usize {
        self.entries
            .values()
            .chain(self.approvals.values())
            .map(|v| v.to_string().len())
            .sum()
    }
}

/// RFC 6901: `~1` is `/` and `~0` is `~`.
fn pointer(path: &str) -> Vec<String> {
    path.strip_prefix('/')
        .map(|rest| {
            rest.split('/')
                .map(|t| t.replace("~1", "/").replace("~0", "~"))
                .collect()
        })
        .unwrap_or_default()
}

/// RFC 6902 `add`, `replace` and `remove` (the operations the desktop's streams
/// emit). A `replace` of a missing object member sets it: every stream opens
/// with `replace /<collection>` on an empty document.
pub fn apply_patch(document: &mut Value, operations: &[Value]) -> Result<(), String> {
    let mut patched = document.clone();
    for operation in operations {
        let op = operation
            .get("op")
            .and_then(Value::as_str)
            .ok_or("patch operation without op")?;
        let path = operation
            .get("path")
            .and_then(Value::as_str)
            .ok_or("patch operation without path")?;
        let tokens = pointer(path);
        let edit = match op {
            "add" | "replace" => Edit::Set(
                operation
                    .get("value")
                    .cloned()
                    .ok_or_else(|| format!("{op} without value"))?,
                op == "add",
            ),
            "remove" => Edit::Remove,
            other => return Err(format!("unsupported patch op {other}")),
        };
        update(&mut patched, &tokens, edit)?;
    }
    *document = patched;
    Ok(())
}

enum Edit {
    /// The value, and whether it is an `add` (which inserts into arrays).
    Set(Value, bool),
    Remove,
}

fn update(node: &mut Value, tokens: &[String], edit: Edit) -> Result<(), String> {
    let Some((token, rest)) = tokens.split_first() else {
        return match edit {
            Edit::Set(value, _) => {
                *node = value;
                Ok(())
            }
            Edit::Remove => Err("cannot remove the whole document".into()),
        };
    };
    match node {
        Value::Object(object) => {
            if rest.is_empty() {
                match edit {
                    Edit::Set(value, _) => {
                        object.insert(token.clone(), value);
                    }
                    Edit::Remove => {
                        object
                            .remove(token)
                            .ok_or_else(|| format!("remove of missing {token}"))?;
                    }
                }
                Ok(())
            } else {
                let child = object
                    .get_mut(token)
                    .ok_or_else(|| format!("missing {token}"))?;
                update(child, rest, edit)
            }
        }
        Value::Array(array) => {
            if rest.is_empty() {
                if let Edit::Set(value, true) = edit {
                    if token == "-" {
                        array.push(value);
                    } else {
                        let index: usize = token.parse().map_err(|_| format!("index {token}"))?;
                        if index > array.len() {
                            return Err(format!("index {token}"));
                        }
                        array.insert(index, value);
                    }
                    return Ok(());
                }
            }
            let index: usize = token.parse().map_err(|_| format!("index {token}"))?;
            let len = array.len();
            let slot = array
                .get_mut(index)
                .ok_or_else(|| format!("index {token} of {len}"))?;
            if rest.is_empty() {
                match edit {
                    Edit::Set(value, _) => *slot = value,
                    Edit::Remove => {
                        array.remove(index);
                    }
                }
                Ok(())
            } else {
                update(slot, rest, edit)
            }
        }
        _ => Err(format!("path through a scalar at {token}")),
    }
}

/// An empty stream document.
pub fn empty_document() -> Value {
    Value::Object(Map::new())
}

// Entries

/// One `{"type":"NORMALIZED_ENTRY","content":{…}}` value as a conversation entry.
pub fn entry(value: &Value, run_id: &str, index: usize) -> Option<Entry> {
    let content = if value.get("type").and_then(Value::as_str) == Some("NORMALIZED_ENTRY") {
        value.get("content")?
    } else {
        value
    };
    let kind = match serde_json::from_value::<NormalizedEntry>(content.clone()) {
        Ok(normalized) => kind_of(normalized)?,
        // A tool call whose action this phone does not know is still a tool call.
        Err(_) => unknown_tool(content)?,
    };
    Some(Entry {
        id: format!("{run_id}:stream-entry:{index}"),
        run_id: run_id.to_owned(),
        timestamp: content
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_time),
        kind,
    })
}

fn kind_of(entry: NormalizedEntry) -> Option<EntryKind> {
    let text = entry.content;
    Some(match entry.entry_type {
        NormalizedEntryType::UserMessage => EntryKind::User(text),
        NormalizedEntryType::AssistantMessage => EntryKind::Assistant(text),
        NormalizedEntryType::Thinking => EntryKind::Thinking(text),
        NormalizedEntryType::Loading => EntryKind::Loading(text),
        NormalizedEntryType::SystemMessage | NormalizedEntryType::UserFeedback { .. } => {
            EntryKind::System(text)
        }
        NormalizedEntryType::ErrorMessage { error_type } => EntryKind::Error {
            text,
            kind: match error_type {
                NormalizedEntryError::SetupRequired => ErrorKind::SetupRequired,
                NormalizedEntryError::MalformedToolCall => ErrorKind::MalformedToolCall,
                NormalizedEntryError::ApiError => ErrorKind::ApiError,
                NormalizedEntryError::Other => ErrorKind::Other,
            },
        },
        NormalizedEntryType::ToolUse {
            tool_name,
            action_type,
            status,
        } => EntryKind::Tool(Box::new(ToolUse {
            name: tool_name,
            action: *action_type,
            status,
            content: text,
        })),
        NormalizedEntryType::NextAction { .. } if !text.is_empty() => EntryKind::System(text),
        NormalizedEntryType::NextAction { .. } => return None,
    })
}

fn unknown_tool(content: &Value) -> Option<EntryKind> {
    let kind = content.get("type")?;
    if kind.get("type").and_then(Value::as_str) != Some("tool_use") {
        return None;
    }
    let action = kind.get("action_type");
    Some(EntryKind::Tool(Box::new(ToolUse {
        name: kind.get("tool_name")?.as_str()?.to_owned(),
        action: ActionType::Other {
            description: action
                .and_then(|a| a.get("description"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        },
        status: kind
            .get("status")
            .and_then(|s| serde_json::from_value(s.clone()).ok())
            .unwrap_or_default(),
        content: content
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    })))
}

/// One run's turn: its task session's prompt, its log in index order, and while
/// the run is live the working sentinel the desktop appends (the server never
/// sends one). A run with a session prompt hides the log's own user messages;
/// the prompt is timed by its run's start.
pub fn run_entries(
    run: &Run,
    log: Option<&RunLog>,
    prompt: Option<&TaskSession>,
    is_live: bool,
) -> Vec<Entry> {
    let mut result = Vec::new();
    if let Some(session) = prompt {
        if let Some(text) = session.prompt.as_deref().filter(|t| !t.is_empty()) {
            result.push(Entry {
                id: format!("{}:synthetic-user-{}", run.id, session.id),
                run_id: run.id.clone(),
                timestamp: run.created_at,
                kind: EntryKind::User(text.to_owned()),
            });
        }
    }
    if let Some(log) = log {
        for (index, value) in &log.entries {
            let Some(entry) = entry(value, &run.id, *index) else {
                continue;
            };
            if !result.is_empty() && matches!(entry.kind, EntryKind::User(_)) {
                continue;
            }
            result.push(entry);
        }
    }
    if is_live {
        result.push(Entry {
            id: format!("{}:loading", run.id),
            run_id: run.id.clone(),
            timestamp: None,
            kind: EntryKind::Loading(String::new()),
        });
    }
    result
}

/// The run whose log streams live: the running run, which stays live until its
/// log's `finished` even after the runs stream turns it terminal (a cleanup race
/// can publish the status first). A finished log is not live again.
pub fn live_run(
    runs: &[Run],
    logs: &std::collections::HashMap<String, RunLog>,
    current: Option<&str>,
) -> Option<String> {
    let is_open = |id: &str| !logs.get(id).is_some_and(RunLog::is_finished);
    if let Some(running) = runs
        .iter()
        .find(|r| r.status == "running" && is_open(&r.id))
    {
        return Some(running.id.clone());
    }
    let current = current?;
    (is_open(current) && runs.iter().any(|r| r.id == current)).then(|| current.to_owned())
}

/// The selected run: the running one, else the active one, else the newest (task-run-selection.ts).
pub fn selected(runs: &[Run]) -> Option<&Run> {
    runs.iter()
        .rev()
        .find(|r| r.status == "running")
        .or_else(|| runs.iter().rev().find(|r| r.is_active()))
        .or_else(|| runs.last())
}

/// The pending AskUserQuestion, MCP approval or command approval of `run_id`, in that order.
pub fn pending_approval(log: Option<&RunLog>, run_id: &str) -> Option<PendingApproval> {
    let log = log?;
    let pending: Vec<(&String, &Value)> = log
        .approvals
        .iter()
        .filter(|(_, approval)| {
            approval
                .get("task_run_id")
                .and_then(Value::as_str)
                .is_none_or(|id| id == run_id)
                && approval.pointer("/status/status").and_then(Value::as_str) == Some("pending")
        })
        .collect();
    let id_of = |key: &String, approval: &Value| {
        approval
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| key.clone())
    };
    let tool_of = |approval: &Value| {
        approval
            .get("tool_name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    pending
        .iter()
        .find_map(|(key, approval)| {
            (tool_of(approval) == question::TOOL_NAME).then_some(())?;
            let questions = Question::parse_all(approval.get("tool_input"));
            (!questions.is_empty()).then(|| PendingApproval::Question {
                approval_id: id_of(key, approval),
                questions,
            })
        })
        .or_else(|| {
            pending.iter().find_map(|(key, approval)| {
                (tool_of(approval) == McpPrompt::TOOL_NAME).then_some(())?;
                McpPrompt::parse(approval.get("tool_input")).map(|prompt| PendingApproval::Mcp {
                    approval_id: id_of(key, approval),
                    prompt,
                })
            })
        })
        .or_else(|| {
            pending.iter().find_map(|(key, approval)| {
                let tool = tool_of(approval);
                (!tool.is_empty() && tool != question::TOOL_NAME && tool != McpPrompt::TOOL_NAME)
                    .then(|| PendingApproval::Mcp {
                        approval_id: id_of(key, approval),
                        prompt: McpPrompt::tool(&tool, approval.get("tool_input")),
                    })
            })
        })
}

/// `POST /v1/approvals/:id/respond` (single-agent-session.tsx, mcp-approval-mapping.ts).
pub fn respond_body(response: &ApprovalResponse) -> server_contract::operator::api::Respond {
    use server_contract::operator::api::{Decision, Respond};
    match response {
        ApprovalResponse::Answered(pairs) => {
            let mut answers = BTreeMap::new();
            for pair in pairs {
                answers
                    .entry(pair.question.clone())
                    .or_insert_with(|| pair.answer.clone());
            }
            Respond {
                decision: Decision::Approve,
                reason: None,
                answers,
            }
        }
        ApprovalResponse::Skipped => Respond {
            decision: Decision::Deny,
            reason: Some(question::SKIPPED_MESSAGE.to_owned()),
            answers: BTreeMap::new(),
        },
        ApprovalResponse::Mcp(decision) => Respond {
            decision: if decision.approves() {
                Decision::Approve
            } else {
                Decision::Deny
            },
            reason: None,
            answers: BTreeMap::from([("decision".to_owned(), decision.wire().to_owned())]),
        },
    }
}

/// One `RefView` of `GET /v1/sessions/:id/refs` as the relation it gives.
pub fn relation(kind: &str, inbound: bool) -> Relation {
    match (kind, inbound) {
        ("delegate", false) | ("handoff", true) => Relation::DelegatedFrom,
        ("handoff", false) | ("delegate", true) => Relation::DelegatedTo,
        ("fork", false) => Relation::ContinuedFrom,
        ("fork", true) => Relation::ContinuedIn,
        (_, false) => Relation::Uses,
        (_, true) => Relation::ReferencedBy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log_types::ToolStatus;
    use serde_json::json;

    fn normalized(kind: Value, content: &str) -> Value {
        json!({"type": "NORMALIZED_ENTRY", "content": {"type": kind, "content": content, "timestamp": "2026-12-04T10:00:00Z"}})
    }

    #[test]
    fn patches_set_missing_members_and_insert_into_arrays() {
        let mut document = empty_document();
        apply_patch(
            &mut document,
            &[
                json!({"op": "replace", "path": "/task_runs", "value": {}}),
                json!({"op": "add", "path": "/task_runs/r~11", "value": {"id": "r/1", "status": "running"}}),
                json!({"op": "replace", "path": "/task_runs/r~11/status", "value": "completed"}),
                json!({"op": "add", "path": "/list", "value": [1, 3]}),
                json!({"op": "add", "path": "/list/1", "value": 2}),
                json!({"op": "add", "path": "/list/-", "value": 4}),
                json!({"op": "remove", "path": "/list/0"}),
            ],
        )
        .unwrap();
        assert_eq!(document["task_runs"]["r/1"]["status"], "completed");
        assert_eq!(document["list"], json!([2, 3, 4]));
        // A patch that does not apply leaves the document as it was.
        let before = document.clone();
        assert!(apply_patch(
            &mut document,
            &[
                json!({"op": "remove", "path": "/list/0"}),
                json!({"op": "remove", "path": "/nope/x"})
            ]
        )
        .is_err());
        assert_eq!(document, before);
    }

    #[test]
    fn runs_sort_by_start_and_the_queue_by_seq() {
        let document = json!({"task_runs": {
            "b": {"id": "b", "status": "completed", "created_at": "2026-12-04T10:00:02Z"},
            "a": {"id": "a", "status": "running", "created_at": "2026-12-04T10:00:01Z", "container_ref": "/w"},
            "bad": {"status": "x"}
        }});
        let runs = runs(&document);
        assert_eq!(
            runs.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert!(runs[0].is_active());
        assert_eq!(selected(&runs).unwrap().id, "a");
        let queue = queue(&json!({"session_queue": {
            "2": {"id": "2", "prompt": "two", "seq": 2},
            "1": {"id": "1", "prompt": "one", "seq": 1}
        }}));
        assert_eq!(queue[0].prompt, "one");
    }

    #[test]
    fn a_replay_keeps_what_was_shown_until_it_replaces_it() {
        let mut log = RunLog::default();
        log.apply(&[
            json!({"op": "add", "path": "/entries/0", "value": "a"}),
            json!({"op": "add", "path": "/entries/1", "value": "b"}),
            json!({"op": "add", "path": "/approvals/x", "value": {"id": "x"}}),
        ]);
        log.replay_starts();
        log.apply(&[json!({"op": "replace", "path": "/entries/0", "value": "A"})]);
        assert_eq!(
            log.entries.len(),
            2,
            "nothing shrinks while the replay runs"
        );
        log.finish();
        assert_eq!(
            log.entries.into_iter().collect::<Vec<_>>(),
            [(0, json!("A"))]
        );
        assert!(log.approvals.is_empty());

        // An empty replay erases no turn.
        let mut log = RunLog::default();
        log.apply(&[json!({"op": "add", "path": "/entries/0", "value": "a"})]);
        log.replay_starts();
        log.finish();
        assert_eq!(log.entries.len(), 1);
        assert!(log.is_finished());
    }

    #[test]
    fn entries_decode_every_kind_and_unknown_tool_actions() {
        let run = Run {
            id: "r".into(),
            status: "running".into(),
            created_at: parse_time("2026-12-04T09:59:00Z"),
            target_branch: None,
            container_ref: None,
        };
        let mut log = RunLog::default();
        log.apply(&[json!({"op": "replace", "path": "/entries", "value": [
            normalized(json!({"type": "user_message"}), "hidden by the session prompt"),
            normalized(json!({"type": "thinking"}), "**Plan** the work"),
            normalized(json!({"type": "tool_use", "tool_name": "Bash",
                "action_type": {"action": "command_run", "command": "ls", "result": {"exit_status": {"type": "exit_code", "code": 1}, "output": "x"}},
                "status": {"status": "failed"}}), "ls"),
            normalized(json!({"type": "tool_use", "tool_name": "Teleport",
                "action_type": {"action": "teleport", "description": "beam"},
                "status": {"status": "success"}}), "beam"),
            normalized(json!({"type": "error_message", "error_type": {"type": "api_error"}}), "rate limited"),
            normalized(json!({"type": "next_action", "failed": false, "execution_processes": 1, "needs_setup": false}), ""),
            normalized(json!({"type": "assistant_message"}), "Done."),
            json!({"type": "STDOUT", "content": "noise"}),
        ]})]);
        let session = TaskSession {
            id: "ts".into(),
            run_id: Some("r".into()),
            prompt: Some("Do it".into()),
        };
        let entries = run_entries(&run, Some(&log), Some(&session), true);
        let kinds: Vec<_> = entries.iter().map(|e| e.kind.clone()).collect();
        assert_eq!(kinds[0], EntryKind::User("Do it".into()));
        assert_eq!(entries[0].timestamp, run.created_at);
        assert_eq!(kinds[1], EntryKind::Thinking("**Plan** the work".into()));
        let EntryKind::Tool(bash) = &kinds[2] else {
            panic!("{:?}", kinds[2])
        };
        assert_eq!(bash.status, ToolStatus::Failed);
        let EntryKind::Tool(other) = &kinds[3] else {
            panic!()
        };
        assert_eq!(
            other.action,
            ActionType::Other {
                description: "beam".into()
            }
        );
        assert_eq!(
            kinds[4],
            EntryKind::Error {
                text: "rate limited".into(),
                kind: ErrorKind::ApiError
            }
        );
        assert_eq!(kinds[5], EntryKind::Assistant("Done.".into()));
        assert_eq!(kinds[6], EntryKind::Loading(String::new()));
        assert_eq!(entries.len(), 7);
        assert_eq!(entries[1].id, "r:stream-entry:1");
    }

    #[test]
    fn a_running_run_stays_live_until_its_log_finishes() {
        let run = |id: &str, status: &str| Run {
            id: id.into(),
            status: status.into(),
            created_at: None,
            target_branch: None,
            container_ref: None,
        };
        let mut logs = std::collections::HashMap::new();
        assert_eq!(
            live_run(&[run("a", "running")], &logs, None).as_deref(),
            Some("a")
        );
        // The runs stream turned it terminal before its log said so.
        assert_eq!(
            live_run(&[run("a", "completed")], &logs, Some("a")).as_deref(),
            Some("a")
        );
        let mut log = RunLog::default();
        log.finish();
        logs.insert("a".to_owned(), log);
        assert_eq!(live_run(&[run("a", "completed")], &logs, Some("a")), None);
    }

    #[test]
    fn approvals_prefer_questions_then_mcp_then_tools() {
        let mut log = RunLog::default();
        log.apply(&[json!({"op": "replace", "path": "/approvals", "value": {
            "a": {"id": "a", "status": {"status": "pending"}, "tool_name": "Bash", "tool_input": {"command": "rm"}},
            "b": {"id": "b", "status": {"status": "pending"}, "tool_name": "AskUserQuestion",
                  "tool_input": {"questions": [{"question": "Which?", "header": "Pick", "options": [{"label": "A"}], "multiSelect": false}]}},
            "c": {"id": "c", "status": {"status": "approved"}, "tool_name": "AskUserQuestion"},
            "d": {"id": "d", "task_run_id": "other", "status": {"status": "pending"}, "tool_name": "Edit"}
        }})]);
        let Some(PendingApproval::Question {
            approval_id,
            questions,
        }) = pending_approval(Some(&log), "r")
        else {
            panic!()
        };
        assert_eq!(approval_id, "b");
        assert_eq!(questions[0].name(), "Pick");
        log.apply(&[json!({"op": "remove", "path": "/approvals/b"})]);
        let Some(PendingApproval::Mcp {
            approval_id,
            prompt,
        }) = pending_approval(Some(&log), "r")
        else {
            panic!()
        };
        assert_eq!(
            (approval_id.as_str(), prompt.message.as_str()),
            ("a", "Allow Bash?")
        );
    }

    #[test]
    fn responses_map_to_the_operator_body() {
        use server_contract::operator::api::Decision;
        let skipped = respond_body(&ApprovalResponse::Skipped);
        assert_eq!(skipped.decision, Decision::Deny);
        assert_eq!(skipped.reason.as_deref(), Some(question::SKIPPED_MESSAGE));
        let mcp = respond_body(&ApprovalResponse::Mcp(McpDecision::AllowSession));
        assert_eq!(mcp.decision, Decision::Approve);
        assert_eq!(mcp.answers["decision"], "allow_session");
        let answered = respond_body(&ApprovalResponse::Answered(vec![AnswerPair {
            question: "Which?".into(),
            answer: "A, B".into(),
        }]));
        assert_eq!(answered.answers["Which?"], "A, B");
        assert_eq!(relation("fork", true), Relation::ContinuedIn);
        assert_eq!(relation("delegate", false), Relation::DelegatedFrom);
        assert_eq!(relation("file", false), Relation::Uses);
    }
}
