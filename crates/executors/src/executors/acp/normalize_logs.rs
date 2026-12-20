//! Normalize an ACP agent's run log into chro conversation entries.
//!
//! The client mirrors every protocol line into the message store, plus two
//! chro markers: the session id it established and errors it raised. This
//! module turns `session/update` notifications, those markers and the
//! failures an agent prints on stderr into `NormalizedEntry` patches. Message
//! and thought chunks stream into one entry each, replaced as they grow; a
//! tool call opens a new entry, so text after a tool renders below it. How a
//! tool call reads is the agent's ([`AcpProfile::render_tool`]).

use std::{collections::HashMap, sync::Arc};

use events::MsgStore;
use log_types::{
    ActionType, ConversationPatch, EntryIndexProvider, FileChange, LogEntry, NormalizedEntry,
    NormalizedEntryType, TodoItem, ToolStatus, create_unified_diff,
};
use serde_json::Value;

use crate::{
    executors::claude::control::QUESTIONS_SKIPPED,
    normalization::{self, Emit, Normalizer},
};

use super::{
    AcpError, AcpProfile, QUESTION_ANSWER_KEY,
    protocol::{Inbound, PlanEntry, SessionUpdate, ToolCallContent, ToolCallFields},
};

/// A streamed text entry (the reply or the reasoning).
#[derive(Default)]
struct StreamedText {
    idx: Option<usize>,
    text: String,
}

struct ToolState {
    idx: usize,
    fields: ToolCallFields,
    /// Diffs survive an update that replaces the content without them.
    diffs: Vec<FileChange>,
    /// Form elicitation outcome recorded by chro for this tool call.
    question_result: Option<Value>,
}

struct LogState {
    profile: &'static AcpProfile,
    reply: StreamedText,
    thought: StreamedText,
    tools: HashMap<String, ToolState>,
    question_results: HashMap<String, Value>,
    plan_idx: Option<usize>,
}

impl LogState {
    fn new(profile: &'static AcpProfile) -> Self {
        Self {
            profile,
            reply: StreamedText::default(),
            thought: StreamedText::default(),
            tools: HashMap::new(),
            question_results: HashMap::new(),
            plan_idx: None,
        }
    }

    /// Close the streamed entries so text after this point starts new ones.
    fn break_stream(&mut self) {
        self.reply = StreamedText::default();
        self.thought = StreamedText::default();
    }
}

struct AcpNormalizer {
    state: LogState,
    entry_index: EntryIndexProvider,
}

impl Normalizer for AcpNormalizer {
    fn process(&mut self, entry: &log_types::LogEntry) -> Vec<Emit> {
        process_entry(entry, &mut self.state, &self.entry_index)
    }
}

/// Stream-process the live message store into conversation patches.
pub fn normalize_logs(profile: &'static AcpProfile, msg_store: Arc<MsgStore>) {
    let normalizer = AcpNormalizer {
        state: LogState::new(profile),
        entry_index: EntryIndexProvider::start_from_history(&msg_store.history()),
    };
    drop(normalization::live(normalizer, msg_store));
}

/// Reconstruct conversation patches from persisted log entries.
pub fn replay_log_entries(profile: &'static AcpProfile, entries: &[LogEntry]) -> Vec<LogEntry> {
    normalization::replay(
        AcpNormalizer {
            state: LogState::new(profile),
            entry_index: EntryIndexProvider::new(),
        },
        entries,
    )
}

fn process_entry(entry: &LogEntry, state: &mut LogState, idx: &EntryIndexProvider) -> Vec<Emit> {
    match entry {
        LogEntry::Stdout(line) => process_line(line, state, idx),
        LogEntry::Stderr(line) => match (state.profile.stderr_error)(line) {
            Some(error) => vec![add(idx, error_entry(&error))],
            None => Vec::new(),
        },
        LogEntry::UserPrompt(prompt) => {
            state.break_stream();
            vec![add(
                idx,
                NormalizedEntry {
                    timestamp: None,
                    entry_type: NormalizedEntryType::UserMessage,
                    content: prompt.clone(),
                    metadata: None,
                },
            )]
        }
        _ => Vec::new(),
    }
}

fn add(idx: &EntryIndexProvider, entry: NormalizedEntry) -> Emit {
    Emit::Patch(ConversationPatch::add_normalized_entry(idx.next(), entry))
}

/// Add `entry` at `slot`'s index, or replace it there when it already exists.
fn upsert(slot: &mut Option<usize>, idx: &EntryIndexProvider, entry: NormalizedEntry) -> Emit {
    match *slot {
        Some(at) => Emit::Patch(ConversationPatch::replace(at, entry)),
        None => {
            let at = idx.next();
            *slot = Some(at);
            Emit::Patch(ConversationPatch::add_normalized_entry(at, entry))
        }
    }
}

fn error_entry(error: &AcpError) -> NormalizedEntry {
    NormalizedEntry {
        timestamp: None,
        entry_type: NormalizedEntryType::ErrorMessage {
            error_type: error.kind.clone(),
        },
        content: error.message.clone(),
        metadata: None,
    }
}

fn process_line(line: &str, state: &mut LogState, idx: &EntryIndexProvider) -> Vec<Emit> {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    if let Some(id) = value
        .get(state.profile.session_id_key)
        .and_then(Value::as_str)
    {
        return vec![Emit::SessionId(id.to_string())];
    }
    if let Some(body) = value.get(state.profile.error_key) {
        return AcpError::from_body(body)
            .map(|error| vec![add(idx, error_entry(&error))])
            .unwrap_or_default();
    }
    if let Some(body) = value.get(QUESTION_ANSWER_KEY) {
        let Some(tool_call_id) = body.get("tool_call_id").and_then(Value::as_str) else {
            return Vec::new();
        };
        let Some(result) = body.get("result").cloned() else {
            return Vec::new();
        };
        state
            .question_results
            .insert(tool_call_id.to_string(), result.clone());
        return match state.tools.get_mut(tool_call_id) {
            Some(tool) => {
                tool.question_result = Some(result);
                vec![Emit::Patch(ConversationPatch::replace(
                    tool.idx,
                    tool.entry(state.profile),
                ))]
            }
            None => Vec::new(),
        };
    }
    let Some(Inbound::Notification { method, params }) = Inbound::parse(line) else {
        return Vec::new();
    };
    if method != "session/update" {
        return Vec::new();
    }
    match SessionUpdate::from_params(&params) {
        Some(update) => process_update(update, state, idx),
        None => Vec::new(),
    }
}

fn process_update(
    update: SessionUpdate,
    state: &mut LogState,
    idx: &EntryIndexProvider,
) -> Vec<Emit> {
    match update {
        SessionUpdate::AgentMessageChunk { content } => stream_text(
            &mut state.reply,
            content.text(),
            NormalizedEntryType::AssistantMessage,
            idx,
        ),
        SessionUpdate::AgentThoughtChunk { content } => stream_text(
            &mut state.thought,
            content.text(),
            NormalizedEntryType::Thinking,
            idx,
        ),
        SessionUpdate::ToolCall(fields) => {
            state.break_stream();
            let question_result = state.question_results.get(&fields.tool_call_id).cloned();
            let mut tool = ToolState {
                idx: idx.next(),
                fields: ToolCallFields::default(),
                diffs: Vec::new(),
                question_result,
            };
            tool.absorb(fields);
            let emit = Emit::Patch(ConversationPatch::add_normalized_entry(
                tool.idx,
                tool.entry(state.profile),
            ));
            state.tools.insert(tool.fields.tool_call_id.clone(), tool);
            vec![emit]
        }
        SessionUpdate::ToolCallUpdate(fields) => match state.tools.get_mut(&fields.tool_call_id) {
            Some(tool) => {
                tool.absorb(fields);
                vec![Emit::Patch(ConversationPatch::replace(
                    tool.idx,
                    tool.entry(state.profile),
                ))]
            }
            // An update for a call chro never saw opens it.
            None => process_update(SessionUpdate::ToolCall(fields), state, idx),
        },
        SessionUpdate::Plan { entries } => {
            state.break_stream();
            vec![upsert(&mut state.plan_idx, idx, plan_entry(&entries))]
        }
        SessionUpdate::Other => Vec::new(),
    }
}

fn stream_text(
    stream: &mut StreamedText,
    chunk: Option<&str>,
    entry_type: NormalizedEntryType,
    idx: &EntryIndexProvider,
) -> Vec<Emit> {
    let Some(chunk) = chunk else {
        return Vec::new();
    };
    stream.text.push_str(chunk);
    if stream.text.trim().is_empty() {
        return Vec::new();
    }
    let entry = NormalizedEntry {
        timestamp: None,
        entry_type,
        content: stream.text.trim_end().to_string(),
        metadata: None,
    };
    vec![upsert(&mut stream.idx, idx, entry)]
}

fn plan_entry(entries: &[PlanEntry]) -> NormalizedEntry {
    let todos = entries
        .iter()
        .map(|entry| TodoItem {
            content: entry.content.clone(),
            status: entry
                .status
                .clone()
                .unwrap_or_else(|| "pending".to_string()),
            priority: entry.priority.clone(),
        })
        .collect();
    NormalizedEntry {
        timestamp: None,
        entry_type: NormalizedEntryType::ToolUse {
            tool_name: "plan".to_string(),
            action_type: Box::new(ActionType::TodoManagement {
                todos,
                operation: "write".to_string(),
            }),
            status: ToolStatus::Success,
        },
        content: "Plan updated".to_string(),
        metadata: None,
    }
}

impl ToolState {
    fn absorb(&mut self, update: ToolCallFields) {
        // Content is replaced wholesale by the update that carries it, so
        // the latest diffs describe the call; an update without diffs keeps
        // the ones already shown.
        let diffs: Vec<FileChange> = update
            .content
            .iter()
            .flatten()
            .filter_map(|block| match block {
                ToolCallContent::Diff {
                    path,
                    old_text,
                    new_text,
                } => Some(match old_text {
                    Some(old) => FileChange::Edit {
                        unified_diff: create_unified_diff(path, old, new_text),
                        has_line_numbers: false,
                    },
                    None => FileChange::Write {
                        content: new_text.clone(),
                    },
                }),
                _ => None,
            })
            .collect();
        if !diffs.is_empty() {
            self.diffs = diffs;
        }
        if self.fields.tool_call_id.is_empty() {
            self.fields.tool_call_id = update.tool_call_id.clone();
        }
        self.fields.merge(update);
    }

    fn entry(&self, profile: &AcpProfile) -> NormalizedEntry {
        let mut status = match self.fields.status.as_deref() {
            Some("completed") => ToolStatus::Success,
            Some("failed") => ToolStatus::Failed,
            _ => ToolStatus::Created,
        };
        let render = if let Some(result) = self.question_result.as_ref() {
            let mut fields = self.fields.clone();
            fields.raw_output = Some(result.clone());
            if result.get("skipped").and_then(Value::as_bool) == Some(true) {
                status = ToolStatus::Denied {
                    reason: Some(QUESTIONS_SKIPPED.to_string()),
                };
            } else if result.get("timed_out").and_then(Value::as_bool) == Some(true) {
                status = ToolStatus::TimedOut;
            } else if result.get("answers").is_some() {
                status = ToolStatus::Success;
            }
            (profile.render_tool)(&fields, &self.diffs)
        } else {
            (profile.render_tool)(&self.fields, &self.diffs)
        };
        NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::ToolUse {
                tool_name: render.name,
                action_type: Box::new(render.action),
                status,
            },
            content: render.summary,
            metadata: self.fields.raw_input.clone(),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use log_types::{NormalizedEntryError, extract_normalized_entry_from_patch};

    use super::*;
    use crate::executors::acp::{ToolRender, session_id_line};

    #[tokio::test]
    async fn live_and_replay_share_entry_and_terminal_handling() {
        let entries = vec![
            LogEntry::UserPrompt("hello".into()),
            LogEntry::Stdout(crate::executors::acp::session_id_line(&PROFILE, "session")),
            LogEntry::Stdout(update(serde_json::json!({
                "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Hello"}
            }))),
            LogEntry::Stdout(update(serde_json::json!({
                "sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "!"}
            }))),
            LogEntry::Stdout("malformed".into()),
            LogEntry::Stderr("fatal: failed".into()),
            LogEntry::Finished,
            LogEntry::Stderr("fatal: must not render".into()),
        ];
        crate::normalization::tests::assert_live_replay(&entries, || AcpNormalizer {
            state: LogState::new(&PROFILE),
            entry_index: EntryIndexProvider::new(),
        })
        .await;
    }

    fn render(fields: &ToolCallFields, diffs: &[FileChange]) -> ToolRender {
        let name = fields.name.clone().unwrap_or_else(|| "tool".to_string());
        let action = match fields.locations.as_ref().and_then(|l| l.first()) {
            Some(location) => ActionType::FileEdit {
                path: location.path.clone(),
                changes: diffs.to_vec(),
            },
            None => ActionType::Tool {
                tool_name: name.clone(),
                arguments: None,
                result: None,
            },
        };
        ToolRender {
            summary: name.clone(),
            name,
            action,
        }
    }

    /// A profile with the simplest tool rendering, for the shared behaviour.
    pub(crate) static PROFILE: AcpProfile = AcpProfile {
        name: "Fake",
        session_id_key: "chro_fake_session_id",
        error_key: "chro_fake_error",
        launch_hint: "Check it.",
        update_hint: "Update it.",
        asks_person: |_| false,
        form_elicitation: false,
        render_tool: render,
        stderr_error: |line| line.strip_prefix("fatal: ").map(AcpError::other),
        classify_error: |_, _| None,
    };

    pub(crate) fn run_entries(
        profile: &'static AcpProfile,
        entries: &[LogEntry],
    ) -> Vec<(usize, NormalizedEntry)> {
        let mut state = LogState::new(profile);
        let idx = EntryIndexProvider::new();
        entries
            .iter()
            .flat_map(|entry| process_entry(entry, &mut state, &idx))
            .filter_map(|emit| match emit {
                Emit::Patch(patch) => extract_normalized_entry_from_patch(&patch),
                Emit::SessionId(_) => None,
            })
            .collect()
    }

    pub(crate) fn run_lines(
        profile: &'static AcpProfile,
        lines: &[&str],
    ) -> Vec<(usize, NormalizedEntry)> {
        let entries: Vec<LogEntry> = lines
            .iter()
            .map(|line| LogEntry::Stdout(line.to_string()))
            .collect();
        run_entries(profile, &entries)
    }

    fn run(lines: &[&str]) -> Vec<(usize, NormalizedEntry)> {
        run_lines(&PROFILE, lines)
    }

    /// A tool entry with its action unboxed, for matching in tests.
    #[derive(Debug)]
    pub(crate) struct UnboxedTool {
        pub tool_name: String,
        pub action_type: ActionType,
        pub status: ToolStatus,
    }

    pub(crate) fn unboxed(entry: &NormalizedEntryType) -> UnboxedTool {
        let NormalizedEntryType::ToolUse {
            tool_name,
            action_type,
            status,
        } = entry
        else {
            panic!("expected a tool entry: {entry:?}");
        };
        UnboxedTool {
            tool_name: tool_name.clone(),
            action_type: action_type.as_ref().clone(),
            status: status.clone(),
        }
    }

    /// The action of a tool entry.
    pub(crate) fn tool_action(entry: &NormalizedEntry) -> &ActionType {
        match &entry.entry_type {
            NormalizedEntryType::ToolUse { action_type, .. } => action_type,
            other => panic!("expected a tool entry: {other:?}"),
        }
    }

    pub(crate) fn update(update: Value) -> String {
        serde_json::json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":update}}).to_string()
    }

    pub(crate) fn chunk(kind: &str, text: &str) -> String {
        update(serde_json::json!({"sessionUpdate": kind, "content": {"type":"text","text": text}}))
    }

    #[test]
    fn message_chunks_stream_into_one_entry() {
        let a = chunk("agent_message_chunk", "Hel");
        let b = chunk("agent_message_chunk", "lo\n\n");
        let entries = run(&[&a, &b]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].0, entries[1].0, "replaced in place");
        assert_eq!(entries[1].1.content, "Hello");
        assert_eq!(
            entries[1].1.entry_type,
            NormalizedEntryType::AssistantMessage
        );
    }

    #[test]
    fn thought_chunks_stream_apart_from_the_reply() {
        let thought = chunk("agent_thought_chunk", "Planning.");
        let reply = chunk("agent_message_chunk", "Done.");
        let entries = run(&[&thought, &reply]);
        assert_eq!(entries[0].1.entry_type, NormalizedEntryType::Thinking);
        assert_ne!(entries[0].0, entries[1].0);
    }

    #[test]
    fn a_tool_call_starts_a_new_reply_entry_after_it() {
        let before = chunk("agent_message_chunk", "Looking.");
        let tool = update(
            serde_json::json!({"sessionUpdate":"tool_call","toolCallId":"t1","title":"todo","kind":"other","status":"pending"}),
        );
        let after = chunk("agent_message_chunk", "Done.");
        let entries = run(&[&before, &tool, &after]);
        let indexes: Vec<usize> = entries.iter().map(|(i, _)| *i).collect();
        assert_eq!(indexes, vec![0, 1, 2]);
        assert_eq!(entries[2].1.content, "Done.");
    }

    #[test]
    fn a_tool_update_merges_onto_its_call_and_sets_the_status() {
        let start = update(serde_json::json!({
            "sessionUpdate":"tool_call","toolCallId":"t1","name":"run","status":"in_progress"
        }));
        let failed = update(serde_json::json!({
            "sessionUpdate":"tool_call_update","toolCallId":"t1","status":"failed"
        }));
        let entries = run(&[&start, &failed]);
        assert_eq!(entries[0].0, entries[1].0);
        assert!(matches!(
            &entries[1].1.entry_type,
            NormalizedEntryType::ToolUse { tool_name, status: ToolStatus::Failed, .. } if tool_name == "run"
        ));
    }

    #[test]
    fn edit_diff_survives_an_update_without_one() {
        let start = update(serde_json::json!({
            "sessionUpdate":"tool_call","toolCallId":"e1","kind":"edit","status":"pending",
            "locations":[{"path":"/w/src/a.rs"}],
            "content":[{"type":"diff","path":"/w/src/a.rs","oldText":"foo","newText":"bar"}]
        }));
        let done = update(serde_json::json!({
            "sessionUpdate":"tool_call_update","toolCallId":"e1","status":"completed",
            "content":[{"type":"content","content":{"type":"text","text":"Patched 1 file"}}]
        }));
        let entries = run(&[&start, &done]);
        assert!(matches!(
            entries[1].1.entry_type,
            NormalizedEntryType::ToolUse {
                status: ToolStatus::Success,
                ..
            }
        ));
        match tool_action(&entries[1].1) {
            ActionType::FileEdit { changes, .. } => assert!(
                matches!(&changes[..], [FileChange::Edit { unified_diff, .. }] if unified_diff.contains("+bar"))
            ),
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn a_later_diff_replaces_the_earlier_one() {
        let start = update(serde_json::json!({
            "sessionUpdate":"tool_call","toolCallId":"e1","kind":"edit","status":"pending",
            "locations":[{"path":"/w/a.txt"}],
            "content":[{"type":"diff","path":"/w/a.txt","oldText":"two","newText":"2"}]
        }));
        let done = update(serde_json::json!({
            "sessionUpdate":"tool_call_update","toolCallId":"e1","status":"completed",
            "content":[{"type":"diff","path":"/w/a.txt","oldText":"one\ntwo\n","newText":"one\n2\n"}]
        }));
        let entries = run(&[&start, &done]);
        assert!(matches!(
            tool_action(&entries[1].1),
            ActionType::FileEdit { changes, .. }
                if matches!(&changes[..], [FileChange::Edit { unified_diff, .. }] if unified_diff.contains(" one"))
        ));
    }

    #[test]
    fn a_new_file_diff_is_a_write() {
        let start = update(serde_json::json!({
            "sessionUpdate":"tool_call","toolCallId":"w1","kind":"edit","status":"pending",
            "locations":[{"path":"/w/b.txt"}],
            "content":[{"type":"diff","path":"/w/b.txt","newText":"hello"}]
        }));
        let entries = run(&[&start]);
        assert!(matches!(
            tool_action(&entries[0].1),
            ActionType::FileEdit { changes, .. }
                if matches!(&changes[..], [FileChange::Write { content }] if content == "hello")
        ));
    }

    #[test]
    fn plan_updates_replace_one_todo_entry() {
        let first = update(
            serde_json::json!({"sessionUpdate":"plan","entries":[{"content":"a","status":"pending","priority":"high"}]}),
        );
        let second = update(
            serde_json::json!({"sessionUpdate":"plan","entries":[{"content":"a","status":"completed","priority":"high"}]}),
        );
        let entries = run(&[&first, &second]);
        assert_eq!(entries[0].0, entries[1].0);
        assert!(matches!(
            tool_action(&entries[1].1),
            ActionType::TodoManagement { todos, .. }
                if todos[0].status == "completed"
        ));
    }

    #[test]
    fn markers_surface_session_id_and_errors() {
        let mut state = LogState::new(&PROFILE);
        let idx = EntryIndexProvider::new();
        let emits = process_line(&session_id_line(&PROFILE, "sess-1"), &mut state, &idx);
        assert!(matches!(emits.as_slice(), [Emit::SessionId(id)] if id == "sess-1"));

        let error = AcpError::setup_required("Run `fake login`").line(&PROFILE);
        let entries = run(&[&error]);
        assert!(matches!(
            entries[0].1.entry_type,
            NormalizedEntryType::ErrorMessage {
                error_type: NormalizedEntryError::SetupRequired
            }
        ));
    }

    #[test]
    fn another_agents_markers_are_not_read() {
        let mut state = LogState::new(&PROFILE);
        let idx = EntryIndexProvider::new();
        let foreign = serde_json::json!({ "chro_other_session_id": "x" }).to_string();
        assert!(process_line(&foreign, &mut state, &idx).is_empty());
    }

    #[test]
    fn stderr_failures_render_through_the_profile() {
        let entries = run_entries(
            &PROFILE,
            &[
                LogEntry::Stderr("loading config".to_string()),
                LogEntry::Stderr("fatal: bad flag".to_string()),
            ],
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].1.content, "bad flag");
    }

    #[test]
    fn replay_matches_the_live_stream() {
        let lines = [
            session_id_line(&PROFILE, "s1"),
            chunk("agent_message_chunk", "hi"),
        ];
        let entries: Vec<LogEntry> = std::iter::once(LogEntry::UserPrompt("go".to_string()))
            .chain(lines.iter().cloned().map(LogEntry::Stdout))
            .collect();
        let replayed = replay_log_entries(&PROFILE, &entries);
        assert!(
            replayed
                .iter()
                .any(|e| matches!(e, LogEntry::SessionId(id) if id == "s1"))
        );
        assert_eq!(
            replayed
                .iter()
                .filter(|e| matches!(e, LogEntry::JsonPatch(_)))
                .count(),
            2
        );
    }
}
