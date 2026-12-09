//! Lossless conversation model shared by the backend bridge and the native UI.
//!
//! The wire shapes mirror `chro-orig/crates/log-types/src/normalized.rs`.  A
//! display row always retains its original JSON value, including unknown entry
//! or action variants, so a newer backend cannot make transcript data vanish.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use server_contract::{Run, RunId, RunStatus, TaskSession};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolResultValueType {
    Markdown,
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResult {
    #[serde(rename = "type")]
    pub result_type: ToolResultValueType,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CommandExitStatus {
    ExitCode { code: i32 },
    Success { success: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CommandRunResult {
    #[serde(default)]
    pub exit_status: Option<CommandExitStatus>,
    #[serde(default)]
    pub output: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NormalizedEntryError {
    SetupRequired,
    MalformedToolCall,
    ApiError,
    Other,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolStatus {
    #[default]
    Created,
    Success,
    Failed,
    Denied {
        #[serde(default)]
        reason: Option<String>,
    },
    PendingApproval {
        approval_id: String,
        requested_at: String,
        timeout_at: String,
    },
    TimedOut,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub content: String,
    pub status: String,
    #[serde(default)]
    pub priority: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum FileChange {
    Write {
        content: String,
    },
    Delete,
    Rename {
        new_path: String,
    },
    Edit {
        unified_diff: String,
        has_line_numbers: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ActionType {
    FileRead {
        path: String,
    },
    FileEdit {
        path: String,
        #[serde(default)]
        changes: Vec<FileChange>,
    },
    CommandRun {
        command: String,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        result: Option<CommandRunResult>,
    },
    Search {
        query: String,
    },
    WebFetch {
        url: String,
    },
    Tool {
        tool_name: String,
        #[serde(default)]
        arguments: Option<Value>,
        #[serde(default)]
        result: Option<ToolResult>,
    },
    TaskCreate {
        description: String,
    },
    PlanPresentation {
        plan: String,
    },
    TodoManagement {
        todos: Vec<TodoItem>,
        operation: String,
    },
    Other {
        description: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NormalizedEntryType {
    UserMessage,
    UserFeedback {
        denied_tool: String,
    },
    AssistantMessage,
    ToolUse {
        tool_name: String,
        action_type: Box<ActionType>,
        status: ToolStatus,
    },
    SystemMessage,
    ErrorMessage {
        #[serde(default)]
        error_type: Option<NormalizedEntryError>,
    },
    Thinking,
    Loading,
    NextAction {
        failed: bool,
        execution_processes: usize,
        needs_setup: bool,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedEntry {
    #[serde(default)]
    pub timestamp: Option<String>,
    #[serde(rename = "type")]
    pub entry_type: NormalizedEntryType,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub metadata: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayEntryKind {
    Normalized(Box<NormalizedEntry>),
    Stdout(String),
    Stderr(String),
    Diagnostic { label: String, detail: String },
}

/// A display row with deterministic identity and its unmodified wire value.
/// The decoded kind and the wire value are immutable and shared: a transcript
/// is copied whenever any of its runs changes, and those copies must not
/// duplicate every earlier entry's text and JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayEntry {
    pub key: String,
    pub run_id: RunId,
    pub source_index: usize,
    pub kind: Arc<DisplayEntryKind>,
    pub wire: Arc<Value>,
}

impl DisplayEntry {
    pub fn normalized(&self) -> Option<&NormalizedEntry> {
        match self.kind.as_ref() {
            DisplayEntryKind::Normalized(entry) => Some(entry.as_ref()),
            _ => None,
        }
    }

    pub fn is_user_message(&self) -> bool {
        self.normalized()
            .is_some_and(|entry| matches!(entry.entry_type, NormalizedEntryType::UserMessage))
    }

    pub fn is_loading(&self) -> bool {
        self.normalized()
            .is_some_and(|entry| matches!(entry.entry_type, NormalizedEntryType::Loading))
    }
}

/// Decode the patched `/entries` document without dropping malformed or newer
/// variants. Keys are stable for replacements at a given run-local index.
pub fn display_entries_from_log_document(run_id: RunId, values: &[Value]) -> Vec<DisplayEntry> {
    values
        .iter()
        .enumerate()
        .map(|(source_index, wire)| {
            let key = format!("{run_id}:entry-{source_index}");
            let kind = match wire.get("type").and_then(Value::as_str) {
                Some("NORMALIZED_ENTRY") => match wire
                    .get("content")
                    .cloned()
                    .and_then(|content| serde_json::from_value(content).ok())
                {
                    Some(entry) => DisplayEntryKind::Normalized(Box::new(entry)),
                    None => DisplayEntryKind::Diagnostic {
                        label: "Malformed normalized entry".into(),
                        detail: wire.to_string(),
                    },
                },
                Some("STDOUT") => DisplayEntryKind::Stdout(
                    wire.get("content")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| wire.get("content").unwrap_or(&Value::Null).to_string()),
                ),
                Some("STDERR") => DisplayEntryKind::Stderr(
                    wire.get("content")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| wire.get("content").unwrap_or(&Value::Null).to_string()),
                ),
                Some(tag) => DisplayEntryKind::Diagnostic {
                    label: format!("Unknown log entry: {tag}"),
                    detail: wire.to_string(),
                },
                None => DisplayEntryKind::Diagnostic {
                    label: "Malformed log entry".into(),
                    detail: wire.to_string(),
                },
            };
            DisplayEntry {
                key,
                run_id,
                source_index,
                kind: Arc::new(kind),
                wire: Arc::new(wire.clone()),
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunConversationState {
    pub run_id: RunId,
    pub created_at: DateTime<Utc>,
    pub entries: Vec<DisplayEntry>,
    pub loading: bool,
}

/// Select one original-style page of completed conversation history: newest
/// first, excluding the actively streamed run and every run already replayed.
/// Keeping this policy next to the lossless run model lets both the initial
/// load and later `Load earlier messages` requests share one ordering rule.
pub fn unloaded_historic_runs(
    runs: &[Run],
    active_run_id: Option<RunId>,
    loaded_run_ids: &HashSet<RunId>,
    count: usize,
) -> Vec<Run> {
    let mut historic = runs
        .iter()
        .filter(|run| !matches!(run.status, RunStatus::Pending | RunStatus::Running))
        .filter(|run| Some(run.id) != active_run_id)
        .filter(|run| !loaded_run_ids.contains(&run.id))
        .collect::<Vec<_>>();
    // Newest first by server time. Ids break ties by their bytes, which is
    // the order of their hex text.
    historic.sort_unstable_by_key(|run| std::cmp::Reverse((run.created_at, run.id)));
    historic.into_iter().take(count).cloned().collect()
}

fn synthetic_user_message(
    run: &RunConversationState,
    prompt: &str,
    session: Option<&TaskSession>,
) -> DisplayEntry {
    let identity = session
        .map(|session| session.id.to_string())
        .unwrap_or_else(|| run.run_id.to_string());
    let entry = NormalizedEntry {
        timestamp: Some(run.created_at.to_rfc3339()),
        entry_type: NormalizedEntryType::UserMessage,
        content: prompt.to_string(),
        metadata: None,
    };
    DisplayEntry {
        key: format!("{}:synthetic-user-{identity}", run.run_id),
        run_id: run.run_id,
        source_index: 0,
        wire: Arc::new(serde_json::json!({
            "type": "NORMALIZED_ENTRY",
            "content": {
                "timestamp": entry.timestamp,
                "type": {"type": "user_message"},
                "content": entry.content,
            }
        })),
        kind: Arc::new(DisplayEntryKind::Normalized(Box::new(entry))),
    }
}

fn loading_entry(run: &RunConversationState) -> DisplayEntry {
    let entry = NormalizedEntry {
        timestamp: None,
        entry_type: NormalizedEntryType::Loading,
        content: String::new(),
        metadata: None,
    };
    DisplayEntry {
        key: format!("{}:loading", run.run_id),
        run_id: run.run_id,
        source_index: run.entries.len(),
        wire: Arc::new(serde_json::json!({
            "type": "NORMALIZED_ENTRY",
            "content": {"type": {"type": "loading"}, "content": ""}
        })),
        kind: Arc::new(DisplayEntryKind::Normalized(Box::new(entry))),
    }
}

/// Flatten every run in authoritative server order, synthesize the persisted
/// prompt when available, suppress duplicate wire user messages for that run,
/// and append one stable loading sentinel to live runs.
pub fn flatten_conversation_entries<'a>(
    runs: impl IntoIterator<Item = &'a RunConversationState>,
    sessions: &[TaskSession],
) -> Vec<DisplayEntry> {
    let sessions_by_run = sessions
        .iter()
        .filter_map(|session| session.task_run_id.map(|run_id| (run_id, session)))
        .collect::<HashMap<_, _>>();
    let mut ordered = runs.into_iter().collect::<Vec<_>>();
    ordered.sort_unstable_by_key(|run| (run.created_at, run.run_id));

    let mut flat = Vec::with_capacity(ordered.iter().map(|run| run.entries.len() + 1).sum());
    for run in ordered {
        let session = sessions_by_run.get(&run.run_id).copied();
        let prompt = session
            .and_then(|session| session.prompt.as_deref())
            .filter(|prompt| !prompt.trim().is_empty());
        if let Some(prompt) = prompt {
            flat.push(synthetic_user_message(run, prompt, session));
        }
        flat.extend(
            run.entries
                .iter()
                .filter(|entry| prompt.is_none() || !entry.is_user_message())
                .cloned(),
        );
        if run.loading && !run.entries.last().is_some_and(DisplayEntry::is_loading) {
            flat.push(loading_entry(run));
        }
    }
    flat
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConversationSegment {
    Entry(Box<DisplayEntry>),
    ThinkingSteps {
        key: String,
        entries: Vec<DisplayEntry>,
        live: bool,
        awaiting_approval: bool,
        label: Option<String>,
    },
}

fn is_step(entry: &DisplayEntry) -> bool {
    entry.normalized().is_some_and(|entry| {
        matches!(
            entry.entry_type,
            NormalizedEntryType::Thinking
                | NormalizedEntryType::ToolUse { .. }
                | NormalizedEntryType::Loading
        )
    })
}

fn is_empty_thinking(entry: &DisplayEntry) -> bool {
    entry.normalized().is_some_and(|entry| {
        matches!(entry.entry_type, NormalizedEntryType::Thinking) && entry.content.trim().is_empty()
    })
}

fn is_pending_approval(entry: &DisplayEntry) -> bool {
    entry.normalized().is_some_and(|entry| {
        matches!(
            entry.entry_type,
            NormalizedEntryType::ToolUse {
                status: ToolStatus::PendingApproval { .. },
                ..
            }
        )
    })
}

fn first_nonempty_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

fn strip_markdown_markers(line: &str) -> String {
    line.trim_start_matches(|character: char| {
        matches!(character, '#' | '>' | '-' | '*' | ' ' | '\t')
    })
    .replace(['*', '_', '~'], "")
    .replace('`', "")
    .trim()
    .to_string()
}

pub fn step_entry_summary(entry: &NormalizedEntry) -> Option<String> {
    if let NormalizedEntryType::ToolUse {
        tool_name,
        action_type,
        ..
    } = &entry.entry_type
    {
        let candidate = match action_type.as_ref() {
            ActionType::CommandRun { command, .. } => {
                return first_nonempty_line(command)
                    .map(|line| format!("$ {line}"))
                    .or_else(|| (!tool_name.is_empty()).then(|| tool_name.clone()));
            }
            ActionType::FileRead { path } | ActionType::FileEdit { path, .. } => path,
            ActionType::Search { query } => query,
            ActionType::WebFetch { url } => url,
            _ => tool_name,
        };
        return (!candidate.is_empty()).then(|| candidate.clone());
    }

    let line = first_nonempty_line(&entry.content)?;
    if matches!(entry.entry_type, NormalizedEntryType::Thinking) {
        let stripped = strip_markdown_markers(line);
        return (!stripped.is_empty()).then_some(stripped);
    }
    Some(line.to_string())
}

/// Port of the original segmenter. Non-working rows are hard boundaries;
/// pending approvals keep their thinking group open and live. A run is titled
/// only by its own steps: nothing crosses a boundary, because anything before
/// it is older than the row that separates them.
pub fn segment_conversation_entries(entries: &[DisplayEntry]) -> Vec<ConversationSegment> {
    fn flush(run: &mut Vec<DisplayEntry>, segments: &mut Vec<ConversationSegment>) {
        if run.is_empty() {
            return;
        }
        let awaiting_approval = run.iter().any(is_pending_approval);
        let live = run.last().is_some_and(DisplayEntry::is_loading) || awaiting_approval;
        let mut thinking_summary = None;
        let mut tool_summary = None;
        for display in run.iter().rev() {
            let Some(entry) = display.normalized() else {
                continue;
            };
            let Some(summary) = step_entry_summary(entry) else {
                continue;
            };
            if matches!(entry.entry_type, NormalizedEntryType::Thinking) {
                thinking_summary = Some(summary);
                break;
            }
            tool_summary.get_or_insert(summary);
        }
        let label = thinking_summary.or(tool_summary);
        let key = format!("steps:{}", run[0].key);
        // The loading sentinel is the run's liveness, not a step of its own:
        // `live` carries it and the section heading renders it. Leaving it
        // among the steps prints a second placeholder row right under the
        // heading that already says the same thing.
        let mut steps = std::mem::take(run);
        steps.retain(|entry| !entry.is_loading());
        segments.push(ConversationSegment::ThinkingSteps {
            key,
            entries: steps,
            live,
            awaiting_approval,
            label,
        });
    }

    let mut segments = Vec::new();
    let mut run = Vec::new();
    for entry in entries {
        if is_step(entry) {
            if !is_empty_thinking(entry) {
                run.push(entry.clone());
            }
        } else {
            flush(&mut run, &mut segments);
            segments.push(ConversationSegment::Entry(Box::new(entry.clone())));
        }
    }
    flush(&mut run, &mut segments);
    segments
}

/// Group a flattened transcript into user turns while retaining preamble rows.
#[derive(Debug, Clone, PartialEq)]
pub struct ConversationGroup {
    pub key: String,
    pub user_entry: Option<DisplayEntry>,
    pub following_entries: Vec<DisplayEntry>,
}

pub fn group_conversation_entries(entries: &[DisplayEntry]) -> Vec<ConversationGroup> {
    let mut groups = Vec::new();
    let mut current: Option<ConversationGroup> = None;
    for entry in entries {
        if entry.is_user_message() {
            if let Some(group) = current.take() {
                groups.push(group);
            }
            current = Some(ConversationGroup {
                key: entry.key.clone(),
                user_entry: Some(entry.clone()),
                following_entries: Vec::new(),
            });
        } else if let Some(group) = current.as_mut() {
            group.following_entries.push(entry.clone());
        } else {
            groups.push(ConversationGroup {
                key: entry.key.clone(),
                user_entry: None,
                following_entries: vec![entry.clone()],
            });
        }
    }
    if let Some(group) = current {
        groups.push(group);
    }
    groups
}

pub fn pending_approval_ids(entries: &[DisplayEntry]) -> HashSet<&str> {
    entries
        .iter()
        .filter_map(|entry| match &entry.normalized()?.entry_type {
            NormalizedEntryType::ToolUse {
                status: ToolStatus::PendingApproval { approval_id, .. },
                ..
            } => Some(approval_id.as_str()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;
    use uuid::Uuid;

    fn run_id(value: u128) -> RunId {
        RunId::from_uuid(Uuid::from_u128(value))
    }

    fn rows(run_id: RunId, values: Vec<Value>) -> Vec<DisplayEntry> {
        display_entries_from_log_document(run_id, &values)
    }

    fn run(value: u128, status: RunStatus, created_at: i64) -> Run {
        let created_at = Utc.timestamp_opt(created_at, 0).unwrap();
        Run {
            id: run_id(value),
            slug: None,
            task_id: server_contract::TaskId::from_uuid(Uuid::from_u128(99)),
            execution_mode: server_contract::ExecutionMode::Local,
            status,
            run_reason: None,
            executor_action: None,
            executor_action_type: None,
            exit_code: None,
            dropped: false,
            before_head_commit: None,
            after_head_commit: None,
            branch_name: None,
            target_branch: None,
            container_ref: None,
            workspace_path: None,
            executor_label: None,
            resume_session_id: None,
            worktree_deleted: false,
            executor_job_id: None,
            s3_prefix: None,
            logs_uri: None,
            summary_uri: None,
            diffs_prefix: None,
            logs_retrieval_failed: false,
            started_at: None,
            completed_at: None,
            created_at,
            updated_at: created_at,
            failure: None,
        }
    }

    #[test]
    fn historic_run_pages_are_newest_first_and_skip_active_or_loaded_runs() {
        let runs = vec![
            run(1, RunStatus::Completed, 1),
            run(2, RunStatus::Completed, 2),
            run(3, RunStatus::Completed, 3),
            run(4, RunStatus::Completed, 4),
            run(5, RunStatus::Completed, 5),
            run(6, RunStatus::Running, 6),
        ];
        let loaded = HashSet::from([run_id(5)]);
        let page = unloaded_historic_runs(&runs, Some(run_id(6)), &loaded, 3)
            .into_iter()
            .map(|run| run.id)
            .collect::<Vec<_>>();
        assert_eq!(page, vec![run_id(4), run_id(3), run_id(2)]);
    }

    #[test]
    fn every_canonical_entry_action_status_and_result_shape_decodes() {
        let values = vec![
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"user_message"},"content":"u"}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"user_feedback","denied_tool":"rm"},"content":"no"}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"assistant_message"},"content":"a"}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"tool_use","tool_name":"Read","action_type":{"action":"file_read","path":"a.rs"},"status":{"status":"success"}},"content":""}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"tool_use","tool_name":"Edit","action_type":{"action":"file_edit","path":"a.rs","changes":[{"action":"write","content":"x"},{"action":"delete"},{"action":"rename","new_path":"b.rs"},{"action":"edit","unified_diff":"@@","has_line_numbers":true}]},"status":{"status":"failed"}},"content":""}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"tool_use","tool_name":"Bash","action_type":{"action":"command_run","command":"pwd","result":{"exit_status":{"type":"exit_code","code":1},"output":"x"}},"status":{"status":"denied","reason":"no"}},"content":""}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"tool_use","tool_name":"MCP","action_type":{"action":"tool","tool_name":"mcp","arguments":{"x":1},"result":{"type":"json","value":{"ok":true}}},"status":{"status":"pending_approval","approval_id":"apr","requested_at":"a","timeout_at":"b"}},"content":""}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"tool_use","tool_name":"Todos","action_type":{"action":"todo_management","todos":[{"content":"x","status":"pending","priority":"high"}],"operation":"write"},"status":{"status":"timed_out"}},"content":""}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"error_message","error_type":{"type":"api_error"}},"content":"rate"}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"next_action","failed":false,"execution_processes":2,"needs_setup":false},"content":""}}),
        ];
        let decoded = rows(run_id(1), values);
        assert_eq!(decoded.len(), 10);
        assert!(decoded.iter().all(|entry| entry.normalized().is_some()));
        assert!(pending_approval_ids(&decoded).contains("apr"));
    }

    #[test]
    fn stdout_stderr_unknown_and_malformed_rows_survive_losslessly() {
        let values = vec![
            json!({"type":"STDOUT","content":"out"}),
            json!({"type":"STDERR","content":"err"}),
            json!({"type":"FUTURE","content":{"x":1}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"bad":true}}),
        ];
        let decoded = rows(run_id(2), values.clone());
        assert_eq!(decoded.len(), values.len());
        assert_eq!(*decoded[2].wire, values[2]);
        assert!(matches!(
            *decoded[2].kind,
            DisplayEntryKind::Diagnostic { .. }
        ));
        assert!(matches!(
            *decoded[3].kind,
            DisplayEntryKind::Diagnostic { .. }
        ));
    }

    #[test]
    fn flatten_orders_runs_synthesizes_prompt_dedupes_user_and_keeps_loading_stable() {
        let newer = RunConversationState {
            run_id: run_id(2),
            created_at: Utc.timestamp_opt(20, 0).unwrap(),
            entries: rows(
                run_id(2),
                vec![
                    json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"assistant_message"},"content":"second"}}),
                ],
            ),
            loading: true,
        };
        let older = RunConversationState {
            run_id: run_id(1),
            created_at: Utc.timestamp_opt(10, 0).unwrap(),
            entries: rows(
                run_id(1),
                vec![
                    json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"user_message"},"content":"wire duplicate"}}),
                    json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"assistant_message"},"content":"first"}}),
                ],
            ),
            loading: false,
        };
        let session: TaskSession = serde_json::from_value(json!({
            "id": Uuid::from_u128(9),
            "task_id": Uuid::from_u128(8),
            "task_run_id": Uuid::from_u128(1),
            "agent_profile_id": Uuid::from_u128(7),
            "external_session_id": null,
            "prompt": "persisted prompt",
            "summary": null,
            "handoff_from_session_id": null,
            "worktree_commit": null,
            "state_snapshot": null,
            "created_at": "1970-01-01T00:00:10Z",
            "updated_at": "1970-01-01T00:00:10Z"
        }))
        .unwrap();
        let flat = flatten_conversation_entries(&[newer, older], &[session]);
        let text = flat
            .iter()
            .filter_map(DisplayEntry::normalized)
            .map(|entry| entry.content.as_str())
            .collect::<Vec<_>>();
        assert_eq!(text, vec!["persisted prompt", "first", "second", ""]);
        assert!(flat.last().unwrap().is_loading());
    }

    #[test]
    fn segmenter_preserves_boundaries_summary_and_pending_approval_liveness() {
        let entries = rows(
            run_id(3),
            vec![
                json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"thinking"},"content":"**Inspecting** files"}}),
                json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"tool_use","tool_name":"Read","action_type":{"action":"file_read","path":"src/main.rs"},"status":{"status":"pending_approval","approval_id":"a","requested_at":"r","timeout_at":"t"}},"content":""}}),
                json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"assistant_message"},"content":"done"}}),
            ],
        );
        let segments = segment_conversation_entries(&entries);
        assert_eq!(segments.len(), 2);
        match &segments[0] {
            ConversationSegment::ThinkingSteps {
                live,
                awaiting_approval,
                label,
                ..
            } => {
                assert!(*live);
                assert!(*awaiting_approval);
                assert_eq!(label.as_deref(), Some("Inspecting files"));
            }
            _ => panic!("expected thinking segment"),
        }
        assert!(matches!(segments[1], ConversationSegment::Entry(_)));
    }

    #[test]
    fn segmenter_reports_the_loading_sentinel_as_liveness_not_as_a_step() {
        let entries = rows(
            run_id(4),
            vec![
                json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"thinking"},"content":"Reading"}}),
                json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"loading"},"content":""}}),
            ],
        );
        let segments = segment_conversation_entries(&entries);
        assert_eq!(segments.len(), 1);
        match &segments[0] {
            ConversationSegment::ThinkingSteps { entries, live, .. } => {
                assert!(*live);
                assert_eq!(entries.len(), 1);
                assert!(!entries[0].is_loading());
            }
            _ => panic!("expected thinking segment"),
        }

        let alone = rows(
            run_id(5),
            vec![
                json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"loading"},"content":""}}),
            ],
        );
        match &segment_conversation_entries(&alone)[0] {
            ConversationSegment::ThinkingSteps { entries, live, .. } => {
                assert!(*live);
                assert!(entries.is_empty());
            }
            _ => panic!("expected thinking segment"),
        }
    }

    fn segment_labels(values: Vec<Value>) -> Vec<Option<String>> {
        segment_conversation_entries(&rows(run_id(6), values))
            .into_iter()
            .filter_map(|segment| match segment {
                ConversationSegment::ThinkingSteps { label, .. } => Some(label),
                ConversationSegment::Entry(_) => None,
            })
            .collect()
    }

    #[test]
    fn segmenter_does_not_repeat_the_reasoning_on_the_loading_run_after_a_streaming_answer() {
        let labels = segment_labels(vec![
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"thinking"},"content":"Summarizing the findings"}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"assistant_message"},"content":"Here is what I"}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"loading"},"content":""}}),
        ]);
        assert_eq!(
            labels,
            vec![Some("Summarizing the findings".to_string()), None]
        );
    }

    #[test]
    fn segmenter_never_titles_a_run_with_reasoning_from_before_an_answer() {
        // The reasoning above an answer is older than the answer. Titling the
        // steps that follow the answer with it reads as the transcript running
        // backwards, so a run is titled only by its own steps.
        let labels = segment_labels(vec![
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"thinking"},"content":"Verifying the dev server"}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"assistant_message"},"content":"Let me check."}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"tool_use","tool_name":"Bash","action_type":{"action":"command_run","command":"curl localhost"},"status":{"status":"created"}},"content":""}}),
            json!({"type":"NORMALIZED_ENTRY","content":{"type":{"type":"loading"},"content":""}}),
        ]);
        assert_eq!(
            labels,
            vec![
                Some("Verifying the dev server".to_string()),
                Some("$ curl localhost".to_string()),
            ]
        );
    }

    #[test]
    fn ses_38_live_labels_strip_emphasis_and_strike_markers() {
        assert_eq!(
            strip_markdown_markers("**Read** *the* _next_ ~~step~~"),
            "Read the next step"
        );
    }
}
