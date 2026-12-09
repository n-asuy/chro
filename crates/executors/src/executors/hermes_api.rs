//! Normalize a remote host's run log into chro conversation entries.
//!
//! A turn on a remote host runs through the Hermes agent's HTTP API. chro
//! stores each run event the host streams (`GET /v1/runs/{id}/events`) as one
//! stdout line, exactly as the host sent it, and adds lines of the same
//! vocabulary for what it learns another way: the terminal status found by
//! polling after the stream dropped, and failures chro itself raised. This
//! module turns those lines into `NormalizedEntry` patches, for the live
//! conversation and for the replay of a stored log alike.
//!
//! Mapping: `message.delta` texts accumulate into one assistant message until
//! a tool starts; `tool.started` opens a tool entry that `tool.completed`
//! settles as success or failure; `reasoning.available` is a thinking entry;
//! `run.failed` is an error entry; `run.completed` makes the last reply match
//! the run's final output. Approvals render through the approvals service,
//! not as entries.

use std::{collections::VecDeque, sync::Arc};

use events::MsgStore;
use futures::StreamExt;
use json_patch::Patch;
use log_types::{
    ActionType, ConversationPatch, EntryIndexProvider, LogEntry, NormalizedEntry,
    NormalizedEntryError, NormalizedEntryType, ToolStatus,
};
use serde::Deserialize;
use serde_json::{Value, json};

/// The event names of the runs API this module reads. A stored log is an API
/// log when one of its lines is one of these.
const EVENTS: &[&str] = &[
    "message.delta",
    "tool.started",
    "tool.completed",
    "reasoning.available",
    "approval.request",
    "approval.responded",
    "run.completed",
    "run.failed",
    "run.cancelled",
];

/// One event of a run, as the host streams it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "event")]
pub enum RunEvent {
    #[serde(rename = "message.delta")]
    MessageDelta {
        #[serde(default)]
        delta: String,
    },
    #[serde(rename = "tool.started")]
    ToolStarted {
        #[serde(default)]
        tool: Option<String>,
        #[serde(default)]
        preview: Option<String>,
    },
    #[serde(rename = "tool.completed")]
    ToolCompleted {
        #[serde(default)]
        tool: Option<String>,
        #[serde(default)]
        error: bool,
    },
    #[serde(rename = "reasoning.available")]
    ReasoningAvailable {
        #[serde(default)]
        text: String,
    },
    /// A request for a person's approval. Hermes 0.23's session authority
    /// names the request (`prompt_id`) and the execution it belongs to; an
    /// answer must carry both. Other approval surfaces name it `request_id`.
    #[serde(rename = "approval.request")]
    ApprovalRequest {
        #[serde(default)]
        command: Option<String>,
        #[serde(default)]
        description: Option<String>,
        #[serde(default)]
        prompt_id: Option<String>,
        #[serde(default)]
        request_id: Option<String>,
        #[serde(default)]
        execution_generation: Option<i64>,
    },
    #[serde(rename = "approval.responded")]
    ApprovalResponded,
    #[serde(rename = "run.completed")]
    RunCompleted {
        #[serde(default)]
        output: Option<String>,
    },
    #[serde(rename = "run.failed")]
    RunFailed {
        #[serde(default)]
        error: Option<String>,
    },
    #[serde(rename = "run.cancelled")]
    RunCancelled,
}

impl RunEvent {
    /// Parses one stored or streamed line; `None` for anything else.
    pub fn parse(line: &str) -> Option<Self> {
        serde_json::from_str(line).ok()
    }

    /// Whether the run ended with this event.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::RunCompleted { .. } | Self::RunFailed { .. } | Self::RunCancelled
        )
    }
}

/// The line for a failure chro raised around a remote run (the host was
/// unreachable, refused the key, or lost the run).
pub fn failure_line(message: &str) -> String {
    json!({"event": "run.failed", "error": message}).to_string()
}

/// The line for a terminal status found by polling `GET /v1/runs/{id}` after
/// the event stream ended. `None` while the run is still going.
pub fn terminal_line(status: &Value) -> Option<String> {
    let text = |key: &str| status.get(key).and_then(Value::as_str);
    let event = match text("status")? {
        "completed" => {
            json!({"event": "run.completed", "output": text("output").unwrap_or_default()})
        }
        "failed" => {
            json!({"event": "run.failed", "error": text("error").unwrap_or("The run failed")})
        }
        "cancelled" => json!({"event": "run.cancelled"}),
        _ => return None,
    };
    Some(event.to_string())
}

/// Whether a stored log was written by a remote host turn.
pub fn is_api_log(entries: &[LogEntry]) -> bool {
    entries.iter().any(|entry| match entry {
        LogEntry::Stdout(line) => serde_json::from_str::<Value>(line)
            .ok()
            .and_then(|value| value.get("event")?.as_str().map(|e| EVENTS.contains(&e)))
            .unwrap_or(false),
        _ => false,
    })
}

#[derive(Default)]
struct LogState {
    /// The reply being streamed: its entry index and text so far. A tool or
    /// reasoning ends it, so text after them starts a new message.
    reply: Option<(usize, String)>,
    /// The turn's latest assistant message, which the run's final output
    /// completes or replaces: the output is never a second copy of it.
    last_reply: Option<(usize, String)>,
    /// Tools started and not yet completed, oldest first. The API names a
    /// tool but gives no call id, so a completion settles the oldest open
    /// call of that tool.
    open_tools: VecDeque<OpenTool>,
}

struct OpenTool {
    idx: usize,
    entry: NormalizedEntry,
}

/// Stream-process the live message store into conversation patches.
pub fn normalize_logs(msg_store: Arc<MsgStore>) {
    let history = msg_store.history();
    let entry_index = EntryIndexProvider::start_from_history(&history);
    tokio::spawn(async move {
        let mut state = LogState::default();
        let mut stream = msg_store.history_plus_stream();
        while let Some(entry) = stream.next().await {
            for patch in process_entry(&entry, &mut state, &entry_index) {
                msg_store.push_patch(patch);
            }
        }
    });
}

/// Reconstruct conversation patches from a stored log.
pub fn replay_log_entries(entries: &[LogEntry]) -> Vec<LogEntry> {
    let entry_index = EntryIndexProvider::new();
    let mut state = LogState::default();
    let mut result = log_types::ReplayLog::new();
    for entry in entries {
        if matches!(entry, LogEntry::Finished) {
            result.push(LogEntry::Finished);
            break;
        }
        for patch in process_entry(entry, &mut state, &entry_index) {
            result.push(LogEntry::JsonPatch(
                serde_json::to_value(&patch).unwrap_or(Value::Null),
            ));
        }
    }
    result.into_entries()
}

fn process_entry(entry: &LogEntry, state: &mut LogState, idx: &EntryIndexProvider) -> Vec<Patch> {
    match entry {
        LogEntry::Stdout(line) => match RunEvent::parse(line) {
            Some(event) => process_event(event, state, idx),
            None => Vec::new(),
        },
        LogEntry::UserPrompt(prompt) => {
            state.reply = None;
            state.last_reply = None;
            vec![add(idx, entry_of(NormalizedEntryType::UserMessage, prompt))]
        }
        _ => Vec::new(),
    }
}

fn process_event(event: RunEvent, state: &mut LogState, idx: &EntryIndexProvider) -> Vec<Patch> {
    match event {
        RunEvent::MessageDelta { delta } if delta.is_empty() => Vec::new(),
        RunEvent::MessageDelta { delta } => {
            let (at, text) = state
                .reply
                .get_or_insert_with(|| (usize::MAX, String::new()));
            text.push_str(&delta);
            let entry = entry_of(NormalizedEntryType::AssistantMessage, text);
            let patch = if *at == usize::MAX {
                *at = idx.next();
                ConversationPatch::add_normalized_entry(*at, entry)
            } else {
                ConversationPatch::replace(*at, entry)
            };
            state.last_reply.clone_from(&state.reply);
            vec![patch]
        }
        RunEvent::ReasoningAvailable { text } if text.trim().is_empty() => Vec::new(),
        RunEvent::ReasoningAvailable { text } => {
            state.reply = None;
            vec![add(idx, entry_of(NormalizedEntryType::Thinking, &text))]
        }
        RunEvent::ToolStarted { tool, preview } => {
            state.reply = None;
            let name = tool.unwrap_or_else(|| "tool".to_string());
            let entry = NormalizedEntry {
                timestamp: None,
                entry_type: NormalizedEntryType::ToolUse {
                    tool_name: name.clone(),
                    action_type: Box::new(action_of(&name, preview.as_deref())),
                    status: ToolStatus::Created,
                },
                content: preview
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| name.clone()),
                metadata: None,
            };
            let at = idx.next();
            state.open_tools.push_back(OpenTool {
                idx: at,
                entry: entry.clone(),
            });
            vec![ConversationPatch::add_normalized_entry(at, entry)]
        }
        RunEvent::ToolCompleted { tool, error } => {
            let position = state.open_tools.iter().position(|open| match &tool {
                Some(name) => matches!(
                    &open.entry.entry_type,
                    NormalizedEntryType::ToolUse { tool_name, .. } if tool_name == name
                ),
                None => true,
            });
            let Some(OpenTool { idx: at, mut entry }) =
                position.and_then(|position| state.open_tools.remove(position))
            else {
                return Vec::new();
            };
            if let NormalizedEntryType::ToolUse { status, .. } = &mut entry.entry_type {
                *status = if error {
                    ToolStatus::Failed
                } else {
                    ToolStatus::Success
                };
            }
            vec![ConversationPatch::replace(at, entry)]
        }
        RunEvent::RunCompleted { output } => {
            let output = output.unwrap_or_default();
            if output.trim().is_empty() {
                return Vec::new();
            }
            let entry = entry_of(NormalizedEntryType::AssistantMessage, &output);
            let (at, patch) = match &state.last_reply {
                Some((_, text)) if *text == output => return Vec::new(),
                Some((at, _)) => (*at, ConversationPatch::replace(*at, entry)),
                // Nothing was streamed (the stream dropped first): the output
                // is the reply.
                None => {
                    let at = idx.next();
                    (at, ConversationPatch::add_normalized_entry(at, entry))
                }
            };
            state.reply = Some((at, output.clone()));
            state.last_reply = state.reply.clone();
            vec![patch]
        }
        RunEvent::RunFailed { error } => {
            state.reply = None;
            let message = error
                .filter(|e| !e.trim().is_empty())
                .unwrap_or_else(|| "The run failed on the remote host".to_string());
            vec![add(
                idx,
                entry_of(
                    NormalizedEntryType::ErrorMessage {
                        error_type: NormalizedEntryError::Other,
                    },
                    &message,
                ),
            )]
        }
        RunEvent::ApprovalRequest { .. } | RunEvent::ApprovalResponded | RunEvent::RunCancelled => {
            Vec::new()
        }
    }
}

/// What a tool call does, from the tool's name and the host's one-line
/// preview of its input.
fn action_of(tool: &str, preview: Option<&str>) -> ActionType {
    let target = preview.unwrap_or_default().to_string();
    match tool {
        "terminal" | "process" => ActionType::CommandRun {
            command: target,
            description: None,
            result: None,
        },
        "read_file" if !target.is_empty() => ActionType::FileRead { path: target },
        "write_file" | "patch" if !target.is_empty() => ActionType::FileEdit {
            path: target,
            changes: Vec::new(),
        },
        "search_files" | "web_search" => ActionType::Search { query: target },
        "web_extract" | "browser_navigate" => ActionType::WebFetch { url: target },
        _ => ActionType::Tool {
            tool_name: tool.to_string(),
            arguments: preview.map(|p| Value::String(p.to_string())),
            result: None,
        },
    }
}

fn entry_of(entry_type: NormalizedEntryType, content: &str) -> NormalizedEntry {
    NormalizedEntry {
        timestamp: None,
        entry_type,
        content: content.to_string(),
        metadata: None,
    }
}

fn add(idx: &EntryIndexProvider, entry: NormalizedEntry) -> Patch {
    ConversationPatch::add_normalized_entry(idx.next(), entry)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use log_types::fold_conversation_patches;

    use super::*;

    fn line(value: Value) -> LogEntry {
        LogEntry::Stdout(value.to_string())
    }

    fn conversation(entries: &[LogEntry]) -> Vec<NormalizedEntry> {
        let replay = replay_log_entries(entries);
        let patches: Vec<&Value> = replay
            .iter()
            .filter_map(|entry| match entry {
                LogEntry::JsonPatch(patch) => Some(patch),
                _ => None,
            })
            .collect();
        fold_conversation_patches(patches)
    }

    fn tool_status(entry: &NormalizedEntry) -> &ToolStatus {
        match &entry.entry_type {
            NormalizedEntryType::ToolUse { status, .. } => status,
            other => panic!("not a tool: {other:?}"),
        }
    }

    /// A realistic run: a reply in pieces, a command, a failing read, more
    /// reply, then the run's end.
    fn run_log() -> Vec<LogEntry> {
        vec![
            LogEntry::UserPrompt("check the disk".into()),
            line(json!({"event": "message.delta", "run_id": "run_1", "delta": "Let me "})),
            line(json!({"event": "message.delta", "run_id": "run_1", "delta": "look."})),
            line(
                json!({"event": "tool.started", "run_id": "run_1", "tool": "terminal", "preview": "df -h"}),
            ),
            line(
                json!({"event": "approval.request", "run_id": "run_1", "command": "df -h", "description": "disk", "choices": ["once", "session", "always", "deny"]}),
            ),
            line(json!({"event": "approval.responded", "run_id": "run_1", "choice": "once"})),
            line(
                json!({"event": "tool.completed", "run_id": "run_1", "tool": "terminal", "duration": 0.2, "error": false}),
            ),
            line(
                json!({"event": "tool.started", "run_id": "run_1", "tool": "read_file", "preview": "/etc/fstab"}),
            ),
            line(
                json!({"event": "tool.completed", "run_id": "run_1", "tool": "read_file", "duration": 0.1, "error": true}),
            ),
            line(
                json!({"event": "reasoning.available", "run_id": "run_1", "text": "The root volume is fine."}),
            ),
            line(json!({"event": "message.delta", "run_id": "run_1", "delta": "Disk is "})),
            line(json!({"event": "message.delta", "run_id": "run_1", "delta": "at 40%."})),
            line(
                json!({"event": "run.completed", "run_id": "run_1", "output": "Disk is at 40%.", "usage": {"total_tokens": 9}}),
            ),
        ]
    }

    #[test]
    fn deltas_accumulate_and_tools_settle() {
        let entries = conversation(&run_log());
        let kinds: Vec<_> = entries.iter().map(|e| &e.entry_type).collect();
        assert_eq!(entries.len(), 6, "{kinds:?}");
        assert_eq!(entries[0].entry_type, NormalizedEntryType::UserMessage);
        assert_eq!(entries[1].entry_type, NormalizedEntryType::AssistantMessage);
        assert_eq!(entries[1].content, "Let me look.");
        assert_eq!(tool_status(&entries[2]), &ToolStatus::Success);
        assert_eq!(entries[2].content, "df -h");
        assert!(matches!(
            &entries[2].entry_type,
            NormalizedEntryType::ToolUse { action_type, .. }
                if matches!(action_type.as_ref(), ActionType::CommandRun { command, .. } if command == "df -h")
        ));
        assert_eq!(tool_status(&entries[3]), &ToolStatus::Failed);
        assert_eq!(entries[4].entry_type, NormalizedEntryType::Thinking);
        assert_eq!(entries[5].content, "Disk is at 40%.");
    }

    #[test]
    fn a_failed_run_ends_with_an_error_entry() {
        let entries = conversation(&[
            LogEntry::UserPrompt("go".into()),
            line(
                json!({"event": "run.failed", "run_id": "run_2", "error": "HTTP 401: invalid x-api-key"}),
            ),
        ]);
        assert_eq!(
            entries[1].entry_type,
            NormalizedEntryType::ErrorMessage {
                error_type: NormalizedEntryError::Other
            }
        );
        assert_eq!(entries[1].content, "HTTP 401: invalid x-api-key");
        let raised = conversation(&[LogEntry::Stdout(failure_line("再接続できません"))]);
        assert_eq!(raised[0].content, "再接続できません");
    }

    #[test]
    fn the_final_output_completes_a_reply_cut_off_by_a_dropped_stream() {
        let status = json!({"status": "completed", "output": "All three checks passed.", "last_event": "run.completed"});
        let entries = conversation(&[
            line(json!({"event": "message.delta", "delta": "All three"})),
            LogEntry::Stdout(terminal_line(&status).unwrap()),
        ]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].content, "All three checks passed.");
        // A run that streamed nothing still shows its answer.
        let entries = conversation(&[LogEntry::Stdout(terminal_line(&status).unwrap())]);
        assert_eq!(entries[0].content, "All three checks passed.");
        assert_eq!(terminal_line(&json!({"status": "running"})), None);
        assert_eq!(
            RunEvent::parse(&terminal_line(&json!({"status": "failed", "error": "boom"})).unwrap()),
            Some(RunEvent::RunFailed {
                error: Some("boom".into())
            })
        );
    }

    #[test]
    fn an_approval_request_keeps_what_its_answer_must_name() {
        let authority = r#"{"event": "approval.request", "kind": "approval", "prompt_id": "p1",
            "execution_generation": 2, "command": "rm -rf build", "description": "recursive delete", "seq": 4}"#;
        assert_eq!(
            RunEvent::parse(authority),
            Some(RunEvent::ApprovalRequest {
                command: Some("rm -rf build".into()),
                description: Some("recursive delete".into()),
                prompt_id: Some("p1".into()),
                request_id: None,
                execution_generation: Some(2),
            })
        );
        let legacy = r#"{"event": "approval.request", "request_id": "r1", "prompt_id": "p9", "command": "x"}"#;
        assert!(matches!(
            RunEvent::parse(legacy),
            Some(RunEvent::ApprovalRequest { request_id: Some(r), prompt_id: Some(p), .. })
                if r == "r1" && p == "p9"
        ));
    }

    #[test]
    fn only_api_logs_are_recognized() {
        assert!(is_api_log(&run_log()));
        let acp = LogEntry::Stdout(
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {}}).to_string(),
        );
        assert!(!is_api_log(&[LogEntry::UserPrompt("x".into()), acp]));
    }

    /// The conversation the live normalizer builds from `entries`, once it
    /// has processed all of them.
    async fn live_conversation(entries: &[LogEntry]) -> Vec<NormalizedEntry> {
        let store = Arc::new(MsgStore::new());
        normalize_logs(store.clone());
        for entry in entries {
            store.push(entry.clone());
        }
        store.push(LogEntry::Finished);
        let fold = || {
            let history = store.history();
            let patches: Vec<&Value> = history
                .iter()
                .filter_map(|entry| match entry {
                    LogEntry::JsonPatch(patch) => Some(patch),
                    _ => None,
                })
                .collect();
            fold_conversation_patches(patches)
        };
        let (mut last, mut steady) = (fold(), 0);
        while steady < 5 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            let next = fold();
            steady = if next == last { steady + 1 } else { 0 };
            last = next;
        }
        last
    }

    fn assistant_messages(entries: &[NormalizedEntry]) -> Vec<&str> {
        entries
            .iter()
            .filter(|e| e.entry_type == NormalizedEntryType::AssistantMessage)
            .map(|e| e.content.as_str())
            .collect()
    }

    /// A streamed reply is not repeated when the run's end carries the same
    /// text, even when another event (reasoning, a tool) came in between.
    #[tokio::test]
    async fn the_final_output_never_repeats_a_streamed_reply() {
        let after_reasoning = vec![
            LogEntry::UserPrompt("check".into()),
            line(json!({"event": "message.delta", "delta": "The disk "})),
            line(json!({"event": "message.delta", "delta": "is at 40%."})),
            line(json!({"event": "reasoning.available", "text": "Checked df."})),
            line(json!({"event": "run.completed", "output": "The disk is at 40%."})),
        ];
        // The stream dropped after a tool: the answer after it never arrived
        // as deltas, so the output replaces the streamed message.
        let after_tool = vec![
            LogEntry::UserPrompt("check".into()),
            line(json!({"event": "message.delta", "delta": "Let me look."})),
            line(json!({"event": "tool.started", "tool": "terminal", "preview": "df -h"})),
            line(json!({"event": "tool.completed", "tool": "terminal", "error": false})),
            line(json!({"event": "run.completed", "output": "The disk is at 40%."})),
        ];
        for log in [after_reasoning, after_tool] {
            let replayed = conversation(&log);
            assert_eq!(assistant_messages(&replayed), ["The disk is at 40%."]);
            let live = live_conversation(&log).await;
            assert_eq!(assistant_messages(&live), ["The disk is at 40%."]);
            assert_eq!(live, replayed);
        }
    }

    #[tokio::test]
    async fn live_normalization_matches_the_replay() {
        let store = Arc::new(MsgStore::new());
        normalize_logs(store.clone());
        for entry in run_log() {
            store.push(entry);
        }
        store.push(LogEntry::Finished);
        let expected = conversation(&run_log());
        let mut live = Vec::new();
        for _ in 0..100 {
            let history = store.history();
            let patches: Vec<&Value> = history
                .iter()
                .filter_map(|entry| match entry {
                    LogEntry::JsonPatch(patch) => Some(patch),
                    _ => None,
                })
                .collect();
            live = fold_conversation_patches(patches);
            if live == expected {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(live, expected);
    }
}
