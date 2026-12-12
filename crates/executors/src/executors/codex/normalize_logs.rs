//! Log normalization for Codex protocol events.
//!
//! This module converts Codex protocol events from the JSON-RPC stream into
//! normalized log entries that can be displayed in the UI.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use approvals::ApprovalStatus;
use codex_app_server_protocol::{JSONRPCNotification, JSONRPCResponse};
use codex_protocol::protocol::{
    AgentMessageDeltaEvent, AgentMessageEvent, AgentReasoningDeltaEvent, AgentReasoningEvent,
    AgentReasoningRawContentDeltaEvent, AgentReasoningRawContentEvent, BackgroundEventEvent,
    ErrorEvent, EventMsg, ExecCommandBeginEvent, ExecCommandEndEvent, ExecCommandOutputDeltaEvent,
    ExecOutputStream, FileChange as CoreFileChange, McpInvocation, McpToolCallBeginEvent,
    McpToolCallEndEvent, PatchApplyBeginEvent, PatchApplyEndEvent,
    PatchApplyStatus as CorePatchApplyStatus, PatchApplyUpdatedEvent, StreamErrorEvent,
    WarningEvent, WebSearchBeginEvent, WebSearchEndEvent,
};
use events::MsgStore;
use log_types::{
    ActionType, CommandExitStatus, CommandRunResult, ConversationPatch, EntryIndexProvider,
    FileChange as NormalizedFileChange, NormalizedEntry, NormalizedEntryError, NormalizedEntryType,
    OutputTail, ToolResult, ToolResultValueType, ToolStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::client::CompatibleThreadResponse;
use crate::normalization::{self, Emit, Normalizer};

trait ToNormalizedEntry {
    fn to_normalized_entry(&self) -> NormalizedEntry;
}

#[derive(Debug, Deserialize)]
struct CodexNotificationParams {
    #[serde(rename = "msg")]
    msg: EventMsg,
    #[serde(default, rename = "conversationId")]
    conversation_id: Option<String>,
}

#[derive(Default)]
struct StreamingText {
    content: String,
    /// Entry index for streaming updates (add on first, replace on subsequent)
    entry_index: Option<usize>,
}

struct CommandState {
    command: String,
    stdout: OutputTail,
    stderr: OutputTail,
    formatted_output: Option<String>,
    status: ToolStatus,
    exit_code: Option<i32>,
    /// Stable conversation entry updated throughout this command's lifetime.
    entry_index: usize,
}

impl ToNormalizedEntry for CommandState {
    fn to_normalized_entry(&self) -> NormalizedEntry {
        let content = format!("`{}`", self.command);

        NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::ToolUse {
                tool_name: "bash".to_string(),
                action_type: Box::new(ActionType::CommandRun {
                    command: self.command.clone(),
                    description: None,
                    result: Some(CommandRunResult::new(
                        self.exit_code
                            .map(|code| CommandExitStatus::ExitCode { code }),
                        if self.formatted_output.is_some() {
                            self.formatted_output.clone()
                        } else {
                            build_command_output(
                                Some(self.stdout.as_str()),
                                Some(self.stderr.as_str()),
                            )
                        },
                    )),
                }),
                status: self.status.clone(),
            },
            content,
            metadata: None,
        }
    }
}

struct McpToolState {
    invocation: McpInvocation,
    result: Option<ToolResult>,
    status: ToolStatus,
    entry_index: usize,
}

impl ToNormalizedEntry for McpToolState {
    fn to_normalized_entry(&self) -> NormalizedEntry {
        let tool_name = format!("mcp:{}:{}", self.invocation.server, self.invocation.tool);
        NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::ToolUse {
                tool_name: tool_name.clone(),
                action_type: Box::new(ActionType::Tool {
                    tool_name,
                    arguments: self.invocation.arguments.clone(),
                    result: self.result.clone(),
                }),
                status: self.status.clone(),
            },
            content: self.invocation.tool.clone(),
            metadata: None,
        }
    }
}

struct WebSearchState {
    query: Option<String>,
    status: ToolStatus,
    entry_index: usize,
}

impl WebSearchState {
    fn new(entry_index: usize) -> Self {
        Self {
            query: None,
            status: ToolStatus::Created,
            entry_index,
        }
    }
}

struct FileChangeEntryState {
    path: String,
    changes: Vec<NormalizedFileChange>,
    status: ToolStatus,
    entry_index: usize,
}

impl ToNormalizedEntry for FileChangeEntryState {
    fn to_normalized_entry(&self) -> NormalizedEntry {
        NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::ToolUse {
                tool_name: "edit".to_string(),
                action_type: Box::new(ActionType::FileEdit {
                    path: self.path.clone(),
                    changes: self.changes.clone(),
                }),
                status: self.status.clone(),
            },
            content: format!("`{}`", self.path),
            metadata: None,
        }
    }
}

struct PendingApprovalState {
    normalized_tool_name: String,
    display_tool_name: String,
    approval_id: String,
    requested_at: String,
    timeout_at: String,
    entry_index: usize,
}

impl PendingApprovalState {
    fn to_normalized_entry(&self, status: ToolStatus) -> NormalizedEntry {
        let pending = matches!(status, ToolStatus::PendingApproval { .. });
        NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::ToolUse {
                tool_name: self.normalized_tool_name.clone(),
                action_type: Box::new(ActionType::Tool {
                    tool_name: self.normalized_tool_name.clone(),
                    arguments: None,
                    result: None,
                }),
                status,
            },
            content: if pending {
                format!("{} (approval pending)", self.display_tool_name)
            } else {
                self.display_tool_name.clone()
            },
            metadata: None,
        }
    }

    fn pending_entry(&self) -> NormalizedEntry {
        self.to_normalized_entry(ToolStatus::PendingApproval {
            approval_id: self.approval_id.clone(),
            requested_at: self.requested_at.clone(),
            timeout_at: self.timeout_at.clone(),
        })
    }
}

impl ToNormalizedEntry for WebSearchState {
    fn to_normalized_entry(&self) -> NormalizedEntry {
        NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::ToolUse {
                tool_name: "web_search".to_string(),
                action_type: Box::new(ActionType::WebFetch {
                    url: self.query.clone().unwrap_or_else(|| "...".to_string()),
                }),
                status: self.status.clone(),
            },
            content: self
                .query
                .clone()
                .unwrap_or_else(|| "Web search".to_string()),
            metadata: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompatibleCollabAgentState {
    status: String,
    #[serde(default)]
    message: Option<String>,
}

struct CollabToolState {
    tool: String,
    prompt: Option<String>,
    model: Option<String>,
    reasoning_effort: Option<String>,
    receiver_thread_ids: Vec<String>,
    agents_states: BTreeMap<String, CompatibleCollabAgentState>,
    status: ToolStatus,
    entry_index: usize,
}

impl ToNormalizedEntry for CollabToolState {
    fn to_normalized_entry(&self) -> NormalizedEntry {
        if self.tool == "spawnAgent" {
            let description = self
                .prompt
                .as_deref()
                .map(str::trim)
                .filter(|prompt| !prompt.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| "spawnAgent".to_string());
            return NormalizedEntry {
                timestamp: None,
                entry_type: NormalizedEntryType::ToolUse {
                    tool_name: "spawn_agent".to_string(),
                    action_type: Box::new(ActionType::TaskCreate {
                        description: description.clone(),
                    }),
                    status: self.status.clone(),
                },
                content: format!("Task: `{description}`"),
                metadata: None,
            };
        }

        let tool_name = format!("subagent:{}", self.tool);
        let mut args = serde_json::Map::new();
        if let Some(prompt) = self.prompt.as_deref().filter(|s| !s.trim().is_empty()) {
            args.insert("prompt".to_string(), Value::String(prompt.to_string()));
        }
        if let Some(model) = self.model.as_deref().filter(|s| !s.trim().is_empty()) {
            args.insert("model".to_string(), Value::String(model.to_string()));
        }
        if let Some(effort) = self
            .reasoning_effort
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            args.insert(
                "reasoningEffort".to_string(),
                Value::String(effort.to_string()),
            );
        }
        if !self.receiver_thread_ids.is_empty() {
            args.insert(
                "agents".to_string(),
                Value::Array(
                    self.receiver_thread_ids
                        .iter()
                        .cloned()
                        .map(Value::String)
                        .collect(),
                ),
            );
        }
        let arguments = (!args.is_empty()).then_some(Value::Object(args));

        let result = if self.agents_states.is_empty() {
            None
        } else {
            let mut ordered_ids: Vec<&String> = self
                .receiver_thread_ids
                .iter()
                .filter(|id| self.agents_states.contains_key(*id))
                .collect();
            for id in self.agents_states.keys() {
                if !ordered_ids.contains(&id) {
                    ordered_ids.push(id);
                }
            }
            let has_messages = ordered_ids.iter().any(|id| {
                self.agents_states
                    .get(*id)
                    .and_then(|s| s.message.as_deref())
                    .is_some_and(|m| !m.trim().is_empty())
            });
            if has_messages {
                let multiple = ordered_ids.len() > 1;
                let sections: Vec<String> = ordered_ids
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, id)| {
                        let agent = self.agents_states.get(*id)?;
                        let body = agent
                            .message
                            .as_deref()
                            .map(str::trim)
                            .filter(|m| !m.is_empty())
                            .unwrap_or(agent.status.as_str());
                        if multiple {
                            Some(format!(
                                "### Agent {} ({})\n{}",
                                idx + 1,
                                agent.status,
                                body
                            ))
                        } else if agent.status == "completed" {
                            Some(body.to_string())
                        } else {
                            Some(format!("[{}] {}", agent.status, body))
                        }
                    })
                    .collect();
                Some(ToolResult::markdown(sections.join("\n\n")))
            } else {
                let mut summary = serde_json::Map::new();
                for id in ordered_ids {
                    if let Some(agent) = self.agents_states.get(id) {
                        summary.insert((*id).clone(), Value::String(agent.status.clone()));
                    }
                }
                Some(ToolResult::json(Value::Object(summary)))
            }
        };

        NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::ToolUse {
                tool_name: tool_name.clone(),
                action_type: Box::new(ActionType::Tool {
                    tool_name,
                    arguments,
                    result,
                }),
                status: self.status.clone(),
            },
            content: self.tool.clone(),
            metadata: None,
        }
    }
}

struct LogState {
    root_thread_id: Option<String>,
    subagent_threads: HashSet<String>,
    unflushed_output: Vec<String>,
    assistant: Option<StreamingText>,
    thinking: Option<StreamingText>,
    app_assistant: HashMap<String, StreamingText>,
    app_thinking: HashMap<String, StreamingText>,
    commands: HashMap<String, CommandState>,
    mcp_tools: HashMap<String, McpToolState>,
    web_searches: HashMap<String, WebSearchState>,
    collab_tools: HashMap<String, CollabToolState>,
    file_changes: HashMap<String, HashMap<String, FileChangeEntryState>>,
    pending_approvals: HashMap<String, PendingApprovalState>,
    finished_tools: HashMap<String, usize>,
}

#[derive(Clone, Copy)]
enum StreamingTextKind {
    Assistant,
    Thinking,
}

#[derive(Clone, Copy)]
enum UpdateMode {
    Append,
    Set,
}

impl LogState {
    /// Grow a known command's output, remembering that its entry is stale.
    fn apply_output_delta(&mut self, delta: OutputDelta) {
        let Some(command_state) = self.commands.get_mut(&delta.command_id) else {
            return;
        };
        if delta.text.is_empty() {
            return;
        }
        match delta.stream {
            ExecOutputStream::Stdout => command_state.stdout.push_str(&delta.text),
            ExecOutputStream::Stderr => command_state.stderr.push_str(&delta.text),
        }
        if !self.unflushed_output.contains(&delta.command_id) {
            self.unflushed_output.push(delta.command_id);
        }
    }

    fn new() -> Self {
        Self {
            root_thread_id: None,
            subagent_threads: HashSet::new(),
            unflushed_output: Vec::new(),
            assistant: None,
            thinking: None,
            app_assistant: HashMap::new(),
            app_thinking: HashMap::new(),
            commands: HashMap::new(),
            mcp_tools: HashMap::new(),
            web_searches: HashMap::new(),
            collab_tools: HashMap::new(),
            file_changes: HashMap::new(),
            pending_approvals: HashMap::new(),
            finished_tools: HashMap::new(),
        }
    }

    /// Returns true when `thread_id` belongs to the primary session thread, or
    /// adopts it when no primary thread has been seen yet and `thread_id` is
    /// not a known sub-agent thread.
    fn observe_thread_id(&mut self, thread_id: &str) -> bool {
        if thread_id.is_empty() {
            return true;
        }
        if self.subagent_threads.contains(thread_id) {
            return false;
        }
        match self.root_thread_id.as_deref() {
            Some(root) => root == thread_id,
            None => {
                self.root_thread_id = Some(thread_id.to_string());
                true
            }
        }
    }

    /// True if a tool call already owns a visible entry (for example because it
    /// requested explicit user approval) and therefore must receive lifecycle
    /// updates even when executed by a child sub-agent thread.
    fn has_tracked_tool(&self, item_id: &str) -> bool {
        self.pending_approvals.contains_key(item_id)
            || self.commands.contains_key(item_id)
            || self.mcp_tools.contains_key(item_id)
            || self.file_changes.contains_key(item_id)
    }

    fn tool_entry_index(
        &mut self,
        call_id: &str,
        entry_index_provider: &EntryIndexProvider,
    ) -> (usize, bool) {
        let active_entry_index = self
            .commands
            .get(call_id)
            .map(|tool| tool.entry_index)
            .or_else(|| self.mcp_tools.get(call_id).map(|tool| tool.entry_index))
            .or_else(|| self.web_searches.get(call_id).map(|tool| tool.entry_index))
            .or_else(|| self.collab_tools.get(call_id).map(|tool| tool.entry_index))
            .or_else(|| self.finished_tools.get(call_id).copied());
        if let Some(entry_index) = active_entry_index {
            return (entry_index, false);
        }
        match self.pending_approvals.remove(call_id) {
            Some(pending) => (pending.entry_index, false),
            None => (entry_index_provider.next(), true),
        }
    }

    /// Returns (entry, is_new) where is_new indicates if this is a new entry (use add) or existing (use replace)
    fn streaming_text_update(
        &mut self,
        content: String,
        type_: StreamingTextKind,
        mode: UpdateMode,
        entry_index_provider: &EntryIndexProvider,
    ) -> (NormalizedEntry, bool) {
        let entry = match type_ {
            StreamingTextKind::Assistant => &mut self.assistant,
            StreamingTextKind::Thinking => &mut self.thinking,
        };

        let is_new = entry.is_none();
        let content_str = if is_new {
            let idx = entry_index_provider.next();
            *entry = Some(StreamingText {
                content,
                entry_index: Some(idx),
            });
            &entry.as_ref().unwrap().content
        } else {
            let streaming_state = entry.as_mut().unwrap();
            match mode {
                UpdateMode::Append => streaming_state.content.push_str(&content),
                UpdateMode::Set => streaming_state.content = content,
            }
            if streaming_state.entry_index.is_none() {
                streaming_state.entry_index = Some(entry_index_provider.next());
            }
            &streaming_state.content
        };

        let normalized = NormalizedEntry {
            timestamp: None,
            entry_type: match type_ {
                StreamingTextKind::Assistant => NormalizedEntryType::AssistantMessage,
                StreamingTextKind::Thinking => NormalizedEntryType::Thinking,
            },
            content: content_str.clone(),
            metadata: None,
        };

        (normalized, is_new)
    }

    /// Get the current entry index for assistant streaming text
    fn assistant_entry_index(&self) -> Option<usize> {
        self.assistant.as_ref().and_then(|s| s.entry_index)
    }

    /// Get the current entry index for thinking streaming text
    fn thinking_entry_index(&self) -> Option<usize> {
        self.thinking.as_ref().and_then(|s| s.entry_index)
    }

    fn assistant_message_append(
        &mut self,
        content: String,
        entry_index_provider: &EntryIndexProvider,
    ) -> (NormalizedEntry, bool) {
        self.streaming_text_update(
            content,
            StreamingTextKind::Assistant,
            UpdateMode::Append,
            entry_index_provider,
        )
    }

    fn thinking_append(
        &mut self,
        content: String,
        entry_index_provider: &EntryIndexProvider,
    ) -> (NormalizedEntry, bool) {
        self.streaming_text_update(
            content,
            StreamingTextKind::Thinking,
            UpdateMode::Append,
            entry_index_provider,
        )
    }

    fn assistant_message(
        &mut self,
        content: String,
        entry_index_provider: &EntryIndexProvider,
    ) -> (NormalizedEntry, bool) {
        self.streaming_text_update(
            content,
            StreamingTextKind::Assistant,
            UpdateMode::Set,
            entry_index_provider,
        )
    }

    fn thinking(
        &mut self,
        content: String,
        entry_index_provider: &EntryIndexProvider,
    ) -> (NormalizedEntry, bool) {
        self.streaming_text_update(
            content,
            StreamingTextKind::Thinking,
            UpdateMode::Set,
            entry_index_provider,
        )
    }
}

struct CodexNormalizer {
    state: LogState,
    entry_index: EntryIndexProvider,
}

impl Normalizer for CodexNormalizer {
    fn process(&mut self, entry: &log_types::LogEntry) -> Vec<Emit> {
        process_entry(entry, &mut self.state, &self.entry_index)
    }

    fn flush(&mut self) -> Vec<Emit> {
        flush_command_output(&mut self.state)
    }
}

/// Reconstruct persisted logs without requiring a runtime or message store.
pub fn replay_log_entries(
    entries: &[log_types::LogEntry],
    _worktree_path: &Path,
) -> Vec<log_types::LogEntry> {
    normalization::replay(
        CodexNormalizer {
            state: LogState::new(),
            entry_index: EntryIndexProvider::new(),
        },
        entries,
    )
}

pub fn normalize_logs(msg_store: Arc<MsgStore>, _worktree_path: &Path) {
    let normalizer = CodexNormalizer {
        state: LogState::new(),
        entry_index: EntryIndexProvider::start_from_history(&msg_store.history()),
    };
    drop(normalization::live(normalizer, msg_store));
}

fn process_entry(
    entry: &log_types::LogEntry,
    state: &mut LogState,
    entry_index: &EntryIndexProvider,
) -> Vec<Emit> {
    let mut result = Vec::new();
    let method = match entry {
        log_types::LogEntry::Stdout(line) => line_method(line),
        _ => None,
    };
    if let (log_types::LogEntry::Stdout(line), Some(method)) = (entry, method.as_deref())
        && let Some(delta) = parse_output_delta(method, line)
    {
        state.apply_output_delta(delta);
        return result;
    }
    result.extend(flush_command_output(state));

    let line = match entry {
        log_types::LogEntry::Stdout(s) => s.as_str(),
        log_types::LogEntry::UserPrompt(prompt) => {
            let idx = entry_index.next();
            let normalized = NormalizedEntry {
                timestamp: None,
                entry_type: NormalizedEntryType::UserMessage,
                content: prompt.clone(),
                metadata: None,
            };
            let patch = ConversationPatch::add_normalized_entry(idx, normalized);
            result.push(Emit::Patch(patch));
            return result;
        }
        log_types::LogEntry::Finished => {
            return result;
        }
        _ => return result,
    };

    // Errors, approvals and responses carry no `method`. Notification lines
    // skip those typed parses, which would each scan the entire line.
    if method.is_none() {
        if let Ok(error) = serde_json::from_str::<Error>(line) {
            let idx = entry_index.next();
            let patch = ConversationPatch::add_normalized_entry(idx, error.to_normalized_entry());
            result.push(Emit::Patch(patch));
            return result;
        }

        if let Ok(approval) = serde_json::from_str::<Approval>(line) {
            for patch in approval_patches(approval, state, entry_index) {
                result.push(Emit::Patch(patch));
            }
            return result;
        }

        if let Ok(response) = serde_json::from_str::<JSONRPCResponse>(line) {
            if let Ok(response) =
                serde_json::from_value::<CompatibleThreadResponse>(response.result)
            {
                state.root_thread_id = Some(response.thread.id.clone());
                result.push(Emit::SessionId(response.thread.id));
                result.push(Emit::Patch(ConversationPatch::add_normalized_entry(
                    entry_index.next(),
                    model_entry(response.model, response.reasoning_effort),
                )));
            }
            return result;
        }
    }

    if let Some(method) = method.as_deref() {
        if method == "sessionConfigured" {
            if let Ok(value) = serde_json::from_str::<Value>(line)
                && let Some(id) = value.pointer("/params/sessionId").and_then(Value::as_str)
                && state.observe_thread_id(id)
            {
                result.push(Emit::SessionId(id.to_string()));
            }
            return result;
        }

        if !method.starts_with("codex/event") {
            result.extend(app_server_notification_emits(
                method,
                line,
                state,
                entry_index,
            ));
            return result;
        }
    }

    let notification: JSONRPCNotification = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(_) => return result,
    };

    if !notification.method.starts_with("codex/event") {
        return result;
    }

    let Some(params) = notification
        .params
        .and_then(|p| serde_json::from_value::<CodexNotificationParams>(p).ok())
    else {
        return result;
    };

    if let Some(conv_id) = params.conversation_id.as_deref()
        && !state.observe_thread_id(conv_id)
    {
        return result;
    }

    let event = params.msg;
    let maybe_entry: Option<NormalizedEntry> = match event {
        EventMsg::SessionConfigured(payload) => {
            let session_id = payload.session_id.to_string();
            if !state.observe_thread_id(&session_id) {
                return result;
            }
            result.push(Emit::SessionId(session_id));
            Some(model_entry(
                payload.model,
                payload.reasoning_effort.map(|effort| effort.to_string()),
            ))
        }
        EventMsg::AgentMessageDelta(AgentMessageDeltaEvent { delta }) => {
            state.thinking = None;
            let (entry, is_new) = state.assistant_message_append(delta, entry_index);
            let idx = state.assistant_entry_index().unwrap_or(0);
            let patch = streaming_entry_patch(entry, idx, is_new);
            result.push(Emit::Patch(patch));
            None
        }
        EventMsg::AgentReasoningDelta(AgentReasoningDeltaEvent { delta }) => {
            state.assistant = None;
            let (entry, is_new) = state.thinking_append(delta, entry_index);
            let idx = state.thinking_entry_index().unwrap_or(0);
            let patch = streaming_entry_patch(entry, idx, is_new);
            result.push(Emit::Patch(patch));
            None
        }
        EventMsg::AgentMessage(AgentMessageEvent { message, .. }) => {
            state.thinking = None;
            let (entry, is_new) = state.assistant_message(message, entry_index);
            let idx = state.assistant_entry_index().unwrap_or(0);
            let patch = streaming_entry_patch(entry, idx, is_new);
            result.push(Emit::Patch(patch));
            state.assistant = None;
            None
        }
        EventMsg::AgentReasoning(AgentReasoningEvent { text }) => {
            state.assistant = None;
            let (entry, is_new) = state.thinking(text, entry_index);
            let idx = state.thinking_entry_index().unwrap_or(0);
            let patch = streaming_entry_patch(entry, idx, is_new);
            result.push(Emit::Patch(patch));
            state.thinking = None;
            None
        }
        EventMsg::AgentReasoningRawContent(AgentReasoningRawContentEvent { text }) => {
            state.assistant = None;
            let (entry, is_new) = state.thinking(text, entry_index);
            let idx = state.thinking_entry_index().unwrap_or(0);
            let patch = streaming_entry_patch(entry, idx, is_new);
            result.push(Emit::Patch(patch));
            state.thinking = None;
            None
        }
        EventMsg::AgentReasoningSectionBreak(_) => {
            state.assistant = None;
            state.thinking = None;
            None
        }
        EventMsg::AgentMessageContentDelta(event) => {
            state.thinking = None;
            let (entry, is_new) = state.assistant_message_append(event.delta, entry_index);
            let idx = state.assistant_entry_index().unwrap_or(0);
            let patch = streaming_entry_patch(entry, idx, is_new);
            result.push(Emit::Patch(patch));
            None
        }
        EventMsg::ReasoningContentDelta(event) => {
            state.assistant = None;
            let (entry, is_new) = state.thinking_append(event.delta, entry_index);
            let idx = state.thinking_entry_index().unwrap_or(0);
            let patch = streaming_entry_patch(entry, idx, is_new);
            result.push(Emit::Patch(patch));
            None
        }
        EventMsg::AgentReasoningRawContentDelta(AgentReasoningRawContentDeltaEvent { delta }) => {
            state.assistant = None;
            let (entry, is_new) = state.thinking_append(delta, entry_index);
            let idx = state.thinking_entry_index().unwrap_or(0);
            let patch = streaming_entry_patch(entry, idx, is_new);
            result.push(Emit::Patch(patch));
            None
        }
        EventMsg::ReasoningRawContentDelta(event) => {
            state.assistant = None;
            let (entry, is_new) = state.thinking_append(event.delta, entry_index);
            let idx = state.thinking_entry_index().unwrap_or(0);
            let patch = streaming_entry_patch(entry, idx, is_new);
            result.push(Emit::Patch(patch));
            None
        }
        EventMsg::ExecCommandBegin(ExecCommandBeginEvent {
            call_id, command, ..
        }) => {
            state.assistant = None;
            state.thinking = None;
            let command_text = command.join(" ");
            if command_text.is_empty() {
                return result;
            }
            let (command_entry_index, is_new) = state.tool_entry_index(&call_id, entry_index);
            state.commands.insert(
                call_id.clone(),
                CommandState {
                    command: command_text,
                    stdout: OutputTail::default(),
                    stderr: OutputTail::default(),
                    formatted_output: None,
                    status: ToolStatus::Created,
                    exit_code: None,
                    entry_index: command_entry_index,
                },
            );
            let command_state = state.commands.get(&call_id).unwrap();
            let patch = command_entry_patch(command_state, is_new);
            result.push(Emit::Patch(patch));
            None
        }
        EventMsg::ExecCommandOutputDelta(event) => {
            state.apply_output_delta(event.into());
            None
        }
        EventMsg::ExecCommandEnd(ExecCommandEndEvent {
            call_id,
            exit_code,
            formatted_output,
            ..
        }) => {
            if let Some(mut command_state) = state.commands.remove(&call_id) {
                command_state.formatted_output = Some(formatted_output);
                command_state.exit_code = Some(exit_code);
                command_state.status = if exit_code == 0 {
                    ToolStatus::Success
                } else {
                    ToolStatus::Failed
                };
                let patch = command_entry_patch(&command_state, false);
                state
                    .finished_tools
                    .insert(call_id, command_state.entry_index);
                result.push(Emit::Patch(patch));
                None
            } else {
                None
            }
        }
        EventMsg::PatchApplyBegin(PatchApplyBeginEvent {
            call_id, changes, ..
        })
        | EventMsg::PatchApplyUpdated(PatchApplyUpdatedEvent { call_id, changes }) => {
            state.assistant = None;
            state.thinking = None;
            for patch in file_change_patches(
                call_id,
                app_file_updates_from_core(changes),
                ToolStatus::Created,
                false,
                state,
                entry_index,
            ) {
                result.push(Emit::Patch(patch));
            }
            None
        }
        EventMsg::PatchApplyEnd(PatchApplyEndEvent {
            call_id,
            changes,
            status,
            ..
        }) => {
            for patch in file_change_patches(
                call_id,
                app_file_updates_from_core(changes),
                core_patch_status_to_tool_status(status),
                true,
                state,
                entry_index,
            ) {
                result.push(Emit::Patch(patch));
            }
            None
        }
        EventMsg::BackgroundEvent(BackgroundEventEvent { message }) => Some(NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::SystemMessage,
            content: format!("Background event: {message}"),
            metadata: None,
        }),
        EventMsg::StreamError(StreamErrorEvent { message, .. }) => Some(NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::ErrorMessage {
                error_type: NormalizedEntryError::Other,
            },
            content: format!("Stream error: {message}"),
            metadata: None,
        }),
        EventMsg::McpToolCallBegin(McpToolCallBeginEvent {
            call_id,
            invocation,
            ..
        }) => {
            state.assistant = None;
            state.thinking = None;
            let (tool_entry_index, is_new) = state.tool_entry_index(&call_id, entry_index);
            state.mcp_tools.insert(
                call_id.clone(),
                McpToolState {
                    invocation,
                    result: None,
                    status: ToolStatus::Created,
                    entry_index: tool_entry_index,
                },
            );
            let tool_state = state.mcp_tools.get(&call_id).unwrap();
            let patch = streaming_entry_patch(
                tool_state.to_normalized_entry(),
                tool_state.entry_index,
                is_new,
            );
            result.push(Emit::Patch(patch));
            None
        }
        EventMsg::McpToolCallEnd(McpToolCallEndEvent {
            call_id,
            result: mcp_result,
            ..
        }) => {
            if let Some(mut mcp_tool_state) = state.mcp_tools.remove(&call_id) {
                match mcp_result {
                    Ok(value) => {
                        mcp_tool_state.status = if value.is_error.unwrap_or(false) {
                            ToolStatus::Failed
                        } else {
                            ToolStatus::Success
                        };
                        let all_text = value.content.iter().all(|block| {
                            block.get("type").and_then(|t| t.as_str()) == Some("text")
                        });
                        if all_text {
                            mcp_tool_state.result = Some(ToolResult {
                                result_type: ToolResultValueType::Markdown,
                                value: serde_json::Value::String(
                                    value
                                        .content
                                        .iter()
                                        .filter_map(|block| {
                                            block
                                                .get("text")
                                                .and_then(|t| t.as_str())
                                                .map(String::from)
                                        })
                                        .collect::<Vec<String>>()
                                        .join("\n"),
                                ),
                            });
                        } else {
                            mcp_tool_state.result = Some(ToolResult {
                                result_type: ToolResultValueType::Json,
                                value: value
                                    .structured_content
                                    .unwrap_or(serde_json::Value::Array(value.content)),
                            });
                        }
                    }
                    Err(err) => {
                        mcp_tool_state.status = ToolStatus::Failed;
                        mcp_tool_state.result = Some(ToolResult {
                            result_type: ToolResultValueType::Markdown,
                            value: serde_json::Value::String(err),
                        });
                    }
                }
                let patch = ConversationPatch::replace(
                    mcp_tool_state.entry_index,
                    mcp_tool_state.to_normalized_entry(),
                );
                state
                    .finished_tools
                    .insert(call_id, mcp_tool_state.entry_index);
                result.push(Emit::Patch(patch));
                None
            } else {
                None
            }
        }
        EventMsg::WebSearchBegin(WebSearchBeginEvent { call_id }) => {
            state.assistant = None;
            state.thinking = None;
            let (tool_entry_index, is_new) = state.tool_entry_index(&call_id, entry_index);
            state
                .web_searches
                .insert(call_id.clone(), WebSearchState::new(tool_entry_index));
            let tool_state = state.web_searches.get(&call_id).unwrap();
            let patch = streaming_entry_patch(
                tool_state.to_normalized_entry(),
                tool_state.entry_index,
                is_new,
            );
            result.push(Emit::Patch(patch));
            None
        }
        EventMsg::WebSearchEnd(WebSearchEndEvent { call_id, query, .. }) => {
            state.assistant = None;
            state.thinking = None;
            if let Some(mut entry) = state.web_searches.remove(&call_id) {
                entry.status = ToolStatus::Success;
                entry.query = Some(query);
                let patch =
                    ConversationPatch::replace(entry.entry_index, entry.to_normalized_entry());
                state.finished_tools.insert(call_id, entry.entry_index);
                result.push(Emit::Patch(patch));
                None
            } else {
                None
            }
        }
        EventMsg::Error(ErrorEvent { message, .. }) => Some(NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::ErrorMessage {
                error_type: NormalizedEntryError::Other,
            },
            content: message,
            metadata: None,
        }),
        EventMsg::Warning(WarningEvent { message }) => Some(NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::ErrorMessage {
                error_type: NormalizedEntryError::Other,
            },
            content: message,
            metadata: None,
        }),
        EventMsg::ContextCompacted(..) => Some(NormalizedEntry {
            timestamp: None,
            entry_type: NormalizedEntryType::SystemMessage,
            content: "Context compacted".to_string(),
            metadata: None,
        }),
        _ => None,
    };

    if let Some(normalized) = maybe_entry {
        let idx = entry_index.next();
        let patch = ConversationPatch::add_normalized_entry(idx, normalized);
        result.push(Emit::Patch(patch));
    }
    result
}

/// One chunk of a running command's output, from either protocol.
struct OutputDelta {
    command_id: String,
    stream: ExecOutputStream,
    text: String,
}

impl From<ExecCommandOutputDeltaEvent> for OutputDelta {
    fn from(event: ExecCommandOutputDeltaEvent) -> Self {
        Self {
            command_id: event.call_id,
            stream: event.stream,
            text: String::from_utf8_lossy(&event.chunk).into_owned(),
        }
    }
}

/// The top-level `method` of a protocol line. Reading it skips the rest of
/// the line without building anything, far cheaper than a failed typed parse.
fn line_method(line: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct MethodOnly {
        method: Option<String>,
    }
    serde_json::from_str::<MethodOnly>(line).ok()?.method
}

/// Recognize a command-output delta line, given its `method`.
///
/// Both drivers accumulate command deltas within a ready batch. Building and
/// serializing the whole command entry for each delta would be quadratic in
/// the amount of output before it reaches the retained-tail limit.
fn parse_output_delta(method: &str, line: &str) -> Option<OutputDelta> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CommandOutputDeltaParams {
        item_id: String,
        delta: String,
    }

    match method {
        "item/commandExecution/outputDelta" => {
            let envelope: NotificationEnvelope<CommandOutputDeltaParams> =
                serde_json::from_str(line).ok()?;
            Some(OutputDelta {
                command_id: envelope.params.item_id,
                stream: ExecOutputStream::Stdout,
                text: envelope.params.delta,
            })
        }
        "codex/event/exec_command_output_delta" => {
            let notification: JSONRPCNotification = serde_json::from_str(line).ok()?;
            let params =
                serde_json::from_value::<CodexNotificationParams>(notification.params?).ok()?;
            match params.msg {
                EventMsg::ExecCommandOutputDelta(event) => Some(event.into()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Emit the entry of every command whose output grew during the ready batch.
fn flush_command_output(state: &mut LogState) -> Vec<Emit> {
    state
        .unflushed_output
        .drain(..)
        .filter_map(|command_id| {
            state
                .commands
                .get(&command_id)
                .map(|command| Emit::Patch(command_entry_patch(command, false)))
        })
        .collect()
}

fn streaming_entry_patch(
    entry: NormalizedEntry,
    entry_idx: usize,
    is_new: bool,
) -> json_patch::Patch {
    if is_new {
        ConversationPatch::add_normalized_entry(entry_idx, entry)
    } else {
        ConversationPatch::replace(entry_idx, entry)
    }
}

fn streaming_item_patch(
    items: &mut HashMap<String, StreamingText>,
    item_id: String,
    content: String,
    kind: StreamingTextKind,
    mode: UpdateMode,
    entry_index: &EntryIndexProvider,
) -> json_patch::Patch {
    let is_new = !items.contains_key(&item_id);
    let item = items.entry(item_id).or_insert_with(|| StreamingText {
        content: String::new(),
        entry_index: Some(entry_index.next()),
    });
    match mode {
        UpdateMode::Append => item.content.push_str(&content),
        UpdateMode::Set => item.content = content,
    }
    let entry = NormalizedEntry {
        timestamp: None,
        entry_type: match kind {
            StreamingTextKind::Assistant => NormalizedEntryType::AssistantMessage,
            StreamingTextKind::Thinking => NormalizedEntryType::Thinking,
        },
        content: item.content.clone(),
        metadata: None,
    };
    streaming_entry_patch(entry, item.entry_index.unwrap_or(0), is_new)
}

fn command_entry_patch(command_state: &CommandState, is_new: bool) -> json_patch::Patch {
    streaming_entry_patch(
        command_state.to_normalized_entry(),
        command_state.entry_index,
        is_new,
    )
}

#[derive(Debug, Deserialize)]
struct NotificationEnvelope<P> {
    params: P,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompatibleMcpToolCallResult {
    #[serde(default)]
    content: Vec<Value>,
    #[serde(default)]
    structured_content: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct CompatibleMcpToolCallError {
    message: String,
}

#[derive(Debug, Deserialize)]
struct CompatibleFileUpdateChange {
    path: String,
    kind: CompatiblePatchChangeKind,
    #[serde(default)]
    diff: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
enum CompatiblePatchChangeKind {
    Add,
    Delete,
    Update {
        #[serde(default, alias = "movePath")]
        move_path: Option<PathBuf>,
    },
    #[serde(other)]
    Unknown,
}

fn app_mcp_tool_state(
    server: String,
    tool: String,
    arguments: Value,
    status: ToolStatus,
    result: Option<CompatibleMcpToolCallResult>,
    error: Option<CompatibleMcpToolCallError>,
    entry_index: usize,
) -> McpToolState {
    let result = if let Some(error) = error {
        Some(ToolResult {
            result_type: ToolResultValueType::Markdown,
            value: Value::String(error.message),
        })
    } else {
        result.map(app_mcp_result_to_tool_result)
    };

    McpToolState {
        invocation: McpInvocation {
            server,
            tool,
            arguments: Some(arguments),
        },
        result,
        status,
        entry_index,
    }
}

fn normalized_app_file_changes(update: &CompatibleFileUpdateChange) -> Vec<NormalizedFileChange> {
    match &update.kind {
        CompatiblePatchChangeKind::Add => vec![NormalizedFileChange::Write {
            content: update.diff.clone(),
        }],
        CompatiblePatchChangeKind::Delete => vec![NormalizedFileChange::Delete],
        CompatiblePatchChangeKind::Update { move_path } => {
            let mut changes = Vec::new();
            if !update.diff.trim().is_empty() {
                changes.push(NormalizedFileChange::Edit {
                    unified_diff: update.diff.clone(),
                    has_line_numbers: true,
                });
            }
            if let Some(move_path) = move_path {
                changes.push(NormalizedFileChange::Rename {
                    new_path: move_path.to_string_lossy().into_owned(),
                });
            }
            changes
        }
        CompatiblePatchChangeKind::Unknown => Vec::new(),
    }
}

fn app_file_updates_from_core(
    changes: HashMap<PathBuf, CoreFileChange>,
) -> Vec<CompatibleFileUpdateChange> {
    changes
        .into_iter()
        .map(|(path, change)| {
            let path = path.to_string_lossy().into_owned();
            match change {
                CoreFileChange::Add { content } => CompatibleFileUpdateChange {
                    path,
                    kind: CompatiblePatchChangeKind::Add,
                    diff: content,
                },
                CoreFileChange::Delete { content } => CompatibleFileUpdateChange {
                    path,
                    kind: CompatiblePatchChangeKind::Delete,
                    diff: content,
                },
                CoreFileChange::Update {
                    unified_diff,
                    move_path,
                } => CompatibleFileUpdateChange {
                    path,
                    kind: CompatiblePatchChangeKind::Update { move_path },
                    diff: unified_diff,
                },
            }
        })
        .collect()
}

fn file_change_patches(
    item_id: String,
    mut updates: Vec<CompatibleFileUpdateChange>,
    status: ToolStatus,
    completed: bool,
    state: &mut LogState,
    entry_index: &EntryIndexProvider,
) -> Vec<json_patch::Patch> {
    updates.sort_by(|a, b| a.path.cmp(&b.path));
    let mut files = state.file_changes.remove(&item_id).unwrap_or_default();
    let mut patches = Vec::new();
    let mut updated_paths = HashSet::new();
    let mut pending = if updates.is_empty() {
        None
    } else {
        state.pending_approvals.remove(&item_id)
    };

    for update in updates {
        updated_paths.insert(update.path.clone());
        if let Some(mut file) = files.remove(&update.path) {
            file.changes = normalized_app_file_changes(&update);
            file.status = status.clone();
            patches.push(ConversationPatch::replace(
                file.entry_index,
                file.to_normalized_entry(),
            ));
            files.insert(update.path, file);
            continue;
        }

        let (file_entry_index, is_new) = pending
            .take()
            .map(|pending| (pending.entry_index, false))
            .unwrap_or_else(|| (entry_index.next(), true));
        let file = FileChangeEntryState {
            path: update.path.clone(),
            changes: normalized_app_file_changes(&update),
            status: status.clone(),
            entry_index: file_entry_index,
        };
        patches.push(streaming_entry_patch(
            file.to_normalized_entry(),
            file.entry_index,
            is_new,
        ));
        files.insert(update.path, file);
    }

    if completed {
        for (path, file) in &mut files {
            if updated_paths.contains(path) {
                continue;
            }
            file.status = status.clone();
            patches.push(ConversationPatch::replace(
                file.entry_index,
                file.to_normalized_entry(),
            ));
        }
    }
    state.file_changes.insert(item_id, files);

    patches
}

/// Narrow, forward-compatible app-server notification normalizer.
///
/// Decoding the full `codex_app_server_protocol::ServerNotification` rejects
/// entire notifications when a newer `codex app-server` adds an enum variant
/// (e.g. `reasoningEffort: "persistent"`, `phase: "partial_answer"`,
/// `codexErrorInfo: "rateLimitExceeded"`, new `CollabAgentTool` variants) or
/// emits relative paths inside `commandActions`. Decoding only the fields Chro
/// consumes per method preserves forward compatibility and filters child
/// sub-agent threads out of the primary conversation transcript.
fn app_server_notification_emits(
    method: &str,
    line: &str,
    state: &mut LogState,
    entry_index: &EntryIndexProvider,
) -> Vec<Emit> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ThreadStartedParams {
        thread: StartedThreadMetadata,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct StartedThreadMetadata {
        id: String,
        #[serde(default)]
        parent_thread_id: Option<String>,
        #[serde(default)]
        source: Option<Value>,
    }

    if method == "thread/started" {
        let Ok(envelope) = serde_json::from_str::<NotificationEnvelope<ThreadStartedParams>>(line)
        else {
            return Vec::new();
        };
        let thread = envelope.params.thread;
        let is_subagent_source = thread
            .source
            .as_ref()
            .and_then(Value::as_object)
            .is_some_and(|source| source.contains_key("subAgent"));
        let is_subagent = thread.parent_thread_id.is_some()
            || is_subagent_source
            || state.subagent_threads.contains(&thread.id)
            || state
                .root_thread_id
                .as_deref()
                .is_some_and(|root| root != thread.id);
        return if is_subagent {
            if state.root_thread_id.is_none()
                && let Some(parent_id) = thread.parent_thread_id
                && !state.subagent_threads.contains(&parent_id)
            {
                state.root_thread_id = Some(parent_id);
            }
            state.subagent_threads.insert(thread.id);
            Vec::new()
        } else {
            state.root_thread_id = Some(thread.id.clone());
            vec![Emit::SessionId(thread.id)]
        };
    }

    direct_server_notification_patches(method, line, state, entry_index)
        .into_iter()
        .map(Emit::Patch)
        .collect()
}

fn record_subagent_item_threads(item: &Value, state: &mut LogState) {
    match item.get("type").and_then(Value::as_str) {
        Some("collabAgentToolCall") => {
            if let Some(ids) = item.get("receiverThreadIds").and_then(Value::as_array) {
                for id in ids.iter().filter_map(Value::as_str) {
                    if !id.is_empty() {
                        state.subagent_threads.insert(id.to_string());
                    }
                }
            }
            if let Some(agents) = item.get("agentsStates").and_then(Value::as_object) {
                for id in agents.keys() {
                    if !id.is_empty() {
                        state.subagent_threads.insert(id.clone());
                    }
                }
            }
        }
        Some("subAgentActivity") => {
            if let Some(id) = item.get("agentThreadId").and_then(Value::as_str)
                && !id.is_empty()
            {
                state.subagent_threads.insert(id.to_string());
            }
        }
        _ => {}
    }
}

fn direct_server_notification_patches(
    method: &str,
    line: &str,
    state: &mut LogState,
    entry_index: &EntryIndexProvider,
) -> Vec<json_patch::Patch> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct TextDeltaParams {
        #[serde(default)]
        thread_id: String,
        item_id: String,
        delta: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ItemRefParams {
        #[serde(default)]
        thread_id: String,
        item_id: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FileChangePatchUpdatedParams {
        #[serde(default)]
        thread_id: String,
        item_id: String,
        #[serde(default)]
        changes: Vec<CompatibleFileUpdateChange>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ThreadItemParams {
        #[serde(default)]
        thread_id: String,
        item: Value,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ErrorNotificationParams {
        #[serde(default)]
        thread_id: String,
        error: CompatibleErrorPayload,
    }

    #[derive(Deserialize)]
    struct CompatibleErrorPayload {
        message: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ThreadScopedParams {
        #[serde(default)]
        thread_id: String,
    }

    match method {
        "item/agentMessage/delta" => {
            let Ok(envelope) = serde_json::from_str::<NotificationEnvelope<TextDeltaParams>>(line)
            else {
                return Vec::new();
            };
            if !state.observe_thread_id(&envelope.params.thread_id) {
                return Vec::new();
            }
            vec![streaming_item_patch(
                &mut state.app_assistant,
                envelope.params.item_id,
                envelope.params.delta,
                StreamingTextKind::Assistant,
                UpdateMode::Append,
                entry_index,
            )]
        }
        "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
            let Ok(envelope) = serde_json::from_str::<NotificationEnvelope<TextDeltaParams>>(line)
            else {
                return Vec::new();
            };
            if !state.observe_thread_id(&envelope.params.thread_id) {
                return Vec::new();
            }
            vec![streaming_item_patch(
                &mut state.app_thinking,
                envelope.params.item_id,
                envelope.params.delta,
                StreamingTextKind::Thinking,
                UpdateMode::Append,
                entry_index,
            )]
        }
        "item/reasoning/summaryPartAdded" => {
            let Ok(envelope) = serde_json::from_str::<NotificationEnvelope<ItemRefParams>>(line)
            else {
                return Vec::new();
            };
            if state.observe_thread_id(&envelope.params.thread_id) {
                state.app_thinking.remove(&envelope.params.item_id);
            }
            Vec::new()
        }
        "item/fileChange/patchUpdated" => {
            let Ok(envelope) =
                serde_json::from_str::<NotificationEnvelope<FileChangePatchUpdatedParams>>(line)
            else {
                return Vec::new();
            };
            let is_root = state.observe_thread_id(&envelope.params.thread_id);
            if !is_root && !state.has_tracked_tool(&envelope.params.item_id) {
                return Vec::new();
            }
            file_change_patches(
                envelope.params.item_id,
                envelope.params.changes,
                ToolStatus::Created,
                false,
                state,
                entry_index,
            )
        }
        "item/started" => {
            let Ok(envelope) = serde_json::from_str::<NotificationEnvelope<ThreadItemParams>>(line)
            else {
                return Vec::new();
            };
            record_subagent_item_threads(&envelope.params.item, state);
            let is_root = state.observe_thread_id(&envelope.params.thread_id);
            item_lifecycle_patches(envelope.params.item, false, is_root, state, entry_index)
        }
        "item/completed" => {
            let Ok(envelope) = serde_json::from_str::<NotificationEnvelope<ThreadItemParams>>(line)
            else {
                return Vec::new();
            };
            record_subagent_item_threads(&envelope.params.item, state);
            let is_root = state.observe_thread_id(&envelope.params.thread_id);
            item_lifecycle_patches(envelope.params.item, true, is_root, state, entry_index)
        }
        "error" => {
            let Ok(envelope) =
                serde_json::from_str::<NotificationEnvelope<ErrorNotificationParams>>(line)
            else {
                return Vec::new();
            };
            if !state.observe_thread_id(&envelope.params.thread_id) {
                return Vec::new();
            }
            vec![ConversationPatch::add_normalized_entry(
                entry_index.next(),
                NormalizedEntry {
                    timestamp: None,
                    entry_type: NormalizedEntryType::ErrorMessage {
                        error_type: NormalizedEntryError::Other,
                    },
                    content: format!("Error: {}", envelope.params.error.message),
                    metadata: None,
                },
            )]
        }
        "thread/compacted" => {
            let Ok(envelope) =
                serde_json::from_str::<NotificationEnvelope<ThreadScopedParams>>(line)
            else {
                return Vec::new();
            };
            if !state.observe_thread_id(&envelope.params.thread_id) {
                return Vec::new();
            }
            vec![ConversationPatch::add_normalized_entry(
                entry_index.next(),
                NormalizedEntry {
                    timestamp: None,
                    entry_type: NormalizedEntryType::SystemMessage,
                    content: "Context compacted".to_string(),
                    metadata: None,
                },
            )]
        }
        _ => Vec::new(),
    }
}

fn item_lifecycle_patches(
    item: Value,
    completed: bool,
    is_root: bool,
    state: &mut LogState,
    entry_index: &EntryIndexProvider,
) -> Vec<json_patch::Patch> {
    #[derive(Deserialize)]
    struct AgentMessageItem {
        id: String,
        #[serde(default)]
        text: String,
    }

    #[derive(Deserialize)]
    struct ReasoningItem {
        id: String,
        #[serde(default)]
        summary: Vec<String>,
        #[serde(default)]
        content: Vec<String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CommandExecutionItem {
        id: String,
        #[serde(default)]
        command: String,
        #[serde(default)]
        aggregated_output: Option<String>,
        #[serde(default)]
        exit_code: Option<i32>,
        #[serde(default)]
        status: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct McpToolCallItem {
        id: String,
        server: String,
        tool: String,
        #[serde(default)]
        arguments: Value,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        result: Option<CompatibleMcpToolCallResult>,
        #[serde(default)]
        error: Option<CompatibleMcpToolCallError>,
    }

    #[derive(Deserialize)]
    struct WebSearchItem {
        id: String,
        #[serde(default)]
        query: String,
    }

    #[derive(Deserialize)]
    struct FileChangeItem {
        id: String,
        #[serde(default)]
        changes: Vec<CompatibleFileUpdateChange>,
        #[serde(default)]
        status: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CollabAgentToolCallItem {
        id: String,
        tool: String,
        #[serde(default)]
        status: Option<String>,
        #[serde(default)]
        receiver_thread_ids: Vec<String>,
        #[serde(default)]
        prompt: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        reasoning_effort: Option<String>,
        #[serde(default)]
        agents_states: BTreeMap<String, CompatibleCollabAgentState>,
    }

    let Some(item_type) = item.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };

    if !is_root {
        let tracked = matches!(item_type, "commandExecution" | "mcpToolCall" | "fileChange")
            && item
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| state.has_tracked_tool(id));
        if !tracked {
            return Vec::new();
        }
    }

    match (completed, item_type) {
        (true, "agentMessage") => {
            let Ok(msg) = serde_json::from_value::<AgentMessageItem>(item) else {
                return Vec::new();
            };
            let patch = streaming_item_patch(
                &mut state.app_assistant,
                msg.id.clone(),
                msg.text,
                StreamingTextKind::Assistant,
                UpdateMode::Set,
                entry_index,
            );
            state.app_assistant.remove(&msg.id);
            vec![patch]
        }
        (true, "reasoning") => {
            let Ok(reasoning) = serde_json::from_value::<ReasoningItem>(item) else {
                return Vec::new();
            };
            let text = if reasoning.summary.is_empty() {
                reasoning.content.join("\n")
            } else {
                reasoning.summary.join("\n")
            };
            if text.is_empty() {
                Vec::new()
            } else {
                let patch = streaming_item_patch(
                    &mut state.app_thinking,
                    reasoning.id.clone(),
                    text,
                    StreamingTextKind::Thinking,
                    UpdateMode::Set,
                    entry_index,
                );
                state.app_thinking.remove(&reasoning.id);
                vec![patch]
            }
        }
        (false, "commandExecution") => {
            let Ok(cmd) = serde_json::from_value::<CommandExecutionItem>(item) else {
                return Vec::new();
            };
            state.assistant = None;
            state.thinking = None;
            if cmd.command.is_empty() {
                Vec::new()
            } else {
                let (command_entry_index, is_new) = state.tool_entry_index(&cmd.id, entry_index);
                state.commands.insert(
                    cmd.id.clone(),
                    CommandState {
                        command: cmd.command,
                        stdout: OutputTail::default(),
                        stderr: OutputTail::default(),
                        formatted_output: None,
                        status: ToolStatus::Created,
                        exit_code: None,
                        entry_index: command_entry_index,
                    },
                );
                vec![command_entry_patch(
                    state.commands.get(&cmd.id).unwrap(),
                    is_new,
                )]
            }
        }
        (true, "commandExecution") => {
            let Ok(cmd) = serde_json::from_value::<CommandExecutionItem>(item) else {
                return Vec::new();
            };
            let (mut command_state, is_new) = match state.commands.remove(&cmd.id) {
                Some(command_state) => (command_state, false),
                None => {
                    let (command_entry_index, is_new) =
                        state.tool_entry_index(&cmd.id, entry_index);
                    (
                        CommandState {
                            command: cmd.command,
                            stdout: OutputTail::default(),
                            stderr: OutputTail::default(),
                            formatted_output: None,
                            status: ToolStatus::Created,
                            exit_code: None,
                            entry_index: command_entry_index,
                        },
                        is_new,
                    )
                }
            };
            command_state.formatted_output = cmd.aggregated_output;
            command_state.exit_code = cmd.exit_code;
            command_state.status = app_command_status_to_tool_status(cmd.status.as_deref());
            state
                .finished_tools
                .insert(cmd.id, command_state.entry_index);
            vec![command_entry_patch(&command_state, is_new)]
        }
        (false, "mcpToolCall") => {
            let Ok(mcp) = serde_json::from_value::<McpToolCallItem>(item) else {
                return Vec::new();
            };
            state.assistant = None;
            state.thinking = None;
            let (tool_entry_index, is_new) = state.tool_entry_index(&mcp.id, entry_index);
            let tool_state = app_mcp_tool_state(
                mcp.server,
                mcp.tool,
                mcp.arguments,
                ToolStatus::Created,
                None,
                None,
                tool_entry_index,
            );
            let patch = streaming_entry_patch(
                tool_state.to_normalized_entry(),
                tool_state.entry_index,
                is_new,
            );
            state.mcp_tools.insert(mcp.id, tool_state);
            vec![patch]
        }
        (true, "mcpToolCall") => {
            let Ok(mcp) = serde_json::from_value::<McpToolCallItem>(item) else {
                return Vec::new();
            };
            let (tool_entry_index, is_new) = match state.mcp_tools.remove(&mcp.id) {
                Some(tool_state) => (tool_state.entry_index, false),
                None => state.tool_entry_index(&mcp.id, entry_index),
            };
            let tool_state = app_mcp_tool_state(
                mcp.server,
                mcp.tool,
                mcp.arguments,
                app_mcp_status_to_tool_status(mcp.status.as_deref()),
                mcp.result,
                mcp.error,
                tool_entry_index,
            );
            state.finished_tools.insert(mcp.id, tool_state.entry_index);
            vec![streaming_entry_patch(
                tool_state.to_normalized_entry(),
                tool_state.entry_index,
                is_new,
            )]
        }
        (false, "webSearch") => {
            let Ok(web) = serde_json::from_value::<WebSearchItem>(item) else {
                return Vec::new();
            };
            state.assistant = None;
            state.thinking = None;
            let (tool_entry_index, is_new) = state.tool_entry_index(&web.id, entry_index);
            let tool_state = WebSearchState::new(tool_entry_index);
            let patch = streaming_entry_patch(
                tool_state.to_normalized_entry(),
                tool_state.entry_index,
                is_new,
            );
            state.web_searches.insert(web.id, tool_state);
            vec![patch]
        }
        (true, "webSearch") => {
            let Ok(web) = serde_json::from_value::<WebSearchItem>(item) else {
                return Vec::new();
            };
            let (mut tool_state, is_new) = match state.web_searches.remove(&web.id) {
                Some(tool_state) => (tool_state, false),
                None => {
                    let (tool_entry_index, is_new) = state.tool_entry_index(&web.id, entry_index);
                    (WebSearchState::new(tool_entry_index), is_new)
                }
            };
            tool_state.status = ToolStatus::Success;
            tool_state.query = Some(web.query);
            state.finished_tools.insert(web.id, tool_state.entry_index);
            vec![streaming_entry_patch(
                tool_state.to_normalized_entry(),
                tool_state.entry_index,
                is_new,
            )]
        }
        (false, "fileChange") => {
            let Ok(fc) = serde_json::from_value::<FileChangeItem>(item) else {
                return Vec::new();
            };
            state.assistant = None;
            state.thinking = None;
            file_change_patches(
                fc.id,
                fc.changes,
                app_patch_status_to_tool_status(fc.status.as_deref()),
                false,
                state,
                entry_index,
            )
        }
        (true, "fileChange") => {
            let Ok(fc) = serde_json::from_value::<FileChangeItem>(item) else {
                return Vec::new();
            };
            file_change_patches(
                fc.id,
                fc.changes,
                app_patch_status_to_tool_status(fc.status.as_deref()),
                true,
                state,
                entry_index,
            )
        }
        (false, "collabAgentToolCall") => {
            let Ok(collab) = serde_json::from_value::<CollabAgentToolCallItem>(item) else {
                return Vec::new();
            };
            state.assistant = None;
            state.thinking = None;
            let (tool_entry_index, is_new) = state.tool_entry_index(&collab.id, entry_index);
            let tool_state = CollabToolState {
                tool: collab.tool,
                prompt: collab.prompt,
                model: collab.model,
                reasoning_effort: collab.reasoning_effort,
                receiver_thread_ids: collab.receiver_thread_ids,
                agents_states: collab.agents_states,
                status: app_collab_status_to_tool_status(collab.status.as_deref()),
                entry_index: tool_entry_index,
            };
            let patch = streaming_entry_patch(
                tool_state.to_normalized_entry(),
                tool_state.entry_index,
                is_new,
            );
            state.collab_tools.insert(collab.id, tool_state);
            vec![patch]
        }
        (true, "collabAgentToolCall") => {
            let Ok(collab) = serde_json::from_value::<CollabAgentToolCallItem>(item) else {
                return Vec::new();
            };
            let (tool_entry_index, is_new) = match state.collab_tools.remove(&collab.id) {
                Some(existing) => (existing.entry_index, false),
                None => state.tool_entry_index(&collab.id, entry_index),
            };
            let tool_state = CollabToolState {
                tool: collab.tool,
                prompt: collab.prompt,
                model: collab.model,
                reasoning_effort: collab.reasoning_effort,
                receiver_thread_ids: collab.receiver_thread_ids,
                agents_states: collab.agents_states,
                status: app_collab_status_to_tool_status(collab.status.as_deref()),
                entry_index: tool_entry_index,
            };
            state
                .finished_tools
                .insert(collab.id, tool_state.entry_index);
            vec![streaming_entry_patch(
                tool_state.to_normalized_entry(),
                tool_state.entry_index,
                is_new,
            )]
        }
        (true, "contextCompaction") => vec![ConversationPatch::add_normalized_entry(
            entry_index.next(),
            NormalizedEntry {
                timestamp: None,
                entry_type: NormalizedEntryType::SystemMessage,
                content: "Context compacted".to_string(),
                metadata: None,
            },
        )],
        _ => Vec::new(),
    }
}

fn app_command_status_to_tool_status(status: Option<&str>) -> ToolStatus {
    match status {
        Some("inProgress") | None => ToolStatus::Created,
        Some("completed") => ToolStatus::Success,
        Some("declined") => ToolStatus::Denied { reason: None },
        Some(_) => ToolStatus::Failed,
    }
}

fn app_mcp_status_to_tool_status(status: Option<&str>) -> ToolStatus {
    match status {
        Some("inProgress") | None => ToolStatus::Created,
        Some("completed") => ToolStatus::Success,
        Some(_) => ToolStatus::Failed,
    }
}

fn app_patch_status_to_tool_status(status: Option<&str>) -> ToolStatus {
    match status {
        Some("inProgress") | None => ToolStatus::Created,
        Some("completed") => ToolStatus::Success,
        Some("declined") => ToolStatus::Denied { reason: None },
        Some(_) => ToolStatus::Failed,
    }
}

fn app_collab_status_to_tool_status(status: Option<&str>) -> ToolStatus {
    match status {
        Some("inProgress") | None => ToolStatus::Created,
        Some("completed") => ToolStatus::Success,
        Some(_) => ToolStatus::Failed,
    }
}

fn core_patch_status_to_tool_status(status: CorePatchApplyStatus) -> ToolStatus {
    match status {
        CorePatchApplyStatus::Completed => ToolStatus::Success,
        CorePatchApplyStatus::Failed => ToolStatus::Failed,
        CorePatchApplyStatus::Declined => ToolStatus::Denied { reason: None },
    }
}

fn app_mcp_result_to_tool_result(result: CompatibleMcpToolCallResult) -> ToolResult {
    let all_text = result
        .content
        .iter()
        .all(|block| block.get("type").and_then(|t| t.as_str()) == Some("text"));
    if all_text {
        ToolResult {
            result_type: ToolResultValueType::Markdown,
            value: Value::String(
                result
                    .content
                    .iter()
                    .filter_map(|block| {
                        block.get("text").and_then(|t| t.as_str()).map(String::from)
                    })
                    .collect::<Vec<String>>()
                    .join("\n"),
            ),
        }
    } else {
        ToolResult {
            result_type: ToolResultValueType::Json,
            value: result
                .structured_content
                .unwrap_or(Value::Array(result.content)),
        }
    }
}

fn model_entry(model: String, reasoning_effort: Option<String>) -> NormalizedEntry {
    let content = if let Some(effort) = reasoning_effort {
        format!("Run with {model} reasoning effort: {effort}")
    } else {
        format!("Run with {model}")
    };
    NormalizedEntry {
        timestamp: None,
        entry_type: NormalizedEntryType::SystemMessage,
        content,
        metadata: None,
    }
}

fn build_command_output(stdout: Option<&str>, stderr: Option<&str>) -> Option<String> {
    let mut sections = Vec::new();
    if let Some(out) = stdout {
        let cleaned = out.trim();
        if !cleaned.is_empty() {
            sections.push(format!("stdout:\n{cleaned}"));
        }
    }
    if let Some(err) = stderr {
        let cleaned = err.trim();
        if !cleaned.is_empty() {
            sections.push(format!("stderr:\n{cleaned}"));
        }
    }

    if sections.is_empty() {
        None
    } else {
        Some(sections.join("\n\n"))
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub enum Error {
    LaunchError { error: String },
    AuthRequired { error: String },
}

impl Error {
    pub fn launch_error(error: String) -> Self {
        Self::LaunchError { error }
    }
    pub fn auth_required(error: String) -> Self {
        Self::AuthRequired { error }
    }

    pub fn raw(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

impl ToNormalizedEntry for Error {
    fn to_normalized_entry(&self) -> NormalizedEntry {
        match self {
            Error::LaunchError { error } => NormalizedEntry {
                timestamp: None,
                entry_type: NormalizedEntryType::ErrorMessage {
                    error_type: NormalizedEntryError::Other,
                },
                content: error.clone(),
                metadata: None,
            },
            Error::AuthRequired { error } => NormalizedEntry {
                timestamp: None,
                entry_type: NormalizedEntryType::ErrorMessage {
                    error_type: NormalizedEntryError::SetupRequired,
                },
                content: error.clone(),
                metadata: None,
            },
        }
    }
}

#[derive(Serialize, Deserialize, Debug)]
pub enum Approval {
    ApprovalRequested {
        call_id: String,
        tool_name: String,
        approval_id: String,
        requested_at: String,
        timeout_at: String,
    },
    ApprovalResponse {
        call_id: String,
        tool_name: String,
        approval_status: ApprovalStatus,
    },
}

impl Approval {
    pub fn approval_requested(
        call_id: String,
        tool_name: String,
        approval_id: String,
        requested_at: String,
        timeout_at: String,
    ) -> Self {
        Self::ApprovalRequested {
            call_id,
            tool_name,
            approval_id,
            requested_at,
            timeout_at,
        }
    }

    pub fn approval_response(
        call_id: String,
        tool_name: String,
        approval_status: ApprovalStatus,
    ) -> Self {
        Self::ApprovalResponse {
            call_id,
            tool_name,
            approval_status,
        }
    }

    pub fn raw(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn display_tool_name(&self) -> String {
        let tool_name = match self {
            Self::ApprovalRequested { tool_name, .. }
            | Self::ApprovalResponse { tool_name, .. } => tool_name,
        };
        match tool_name.as_str() {
            "codex.exec_command" => "Exec Command".to_string(),
            "codex.apply_patch" => "Edit".to_string(),
            other => other.to_string(),
        }
    }

    fn normalized_tool_name(&self) -> String {
        let tool_name = match self {
            Self::ApprovalRequested { tool_name, .. }
            | Self::ApprovalResponse { tool_name, .. } => tool_name,
        };
        match tool_name.as_str() {
            "codex.exec_command" => "bash".to_string(),
            "codex.apply_patch" => "edit".to_string(),
            other => other.to_string(),
        }
    }
}

fn approval_patches(
    approval: Approval,
    state: &mut LogState,
    entry_index: &EntryIndexProvider,
) -> Vec<json_patch::Patch> {
    let normalized_tool_name = approval.normalized_tool_name();
    let display_tool_name = approval.display_tool_name();

    match approval {
        Approval::ApprovalRequested {
            call_id,
            approval_id,
            requested_at,
            timeout_at,
            ..
        } => {
            let (approval_entry_index, is_new) = state
                .pending_approvals
                .remove(&call_id)
                .map(|pending| (pending.entry_index, false))
                .unwrap_or_else(|| (entry_index.next(), true));
            let pending = PendingApprovalState {
                normalized_tool_name,
                display_tool_name,
                approval_id,
                requested_at,
                timeout_at,
                entry_index: approval_entry_index,
            };
            let patch = streaming_entry_patch(pending.pending_entry(), pending.entry_index, is_new);
            state.pending_approvals.insert(call_id, pending);
            vec![patch]
        }
        Approval::ApprovalResponse {
            call_id,
            approval_status,
            ..
        } => match approval_status {
            ApprovalStatus::Pending | ApprovalStatus::Approved => Vec::new(),
            ApprovalStatus::Denied { reason } => {
                if let Some(pending) = state.pending_approvals.remove(&call_id) {
                    vec![ConversationPatch::replace(
                        pending.entry_index,
                        pending.to_normalized_entry(ToolStatus::Denied { reason }),
                    )]
                } else {
                    let entry = NormalizedEntry {
                        timestamp: None,
                        entry_type: NormalizedEntryType::UserFeedback {
                            denied_tool: display_tool_name,
                        },
                        content: reason
                            .unwrap_or_else(|| "User denied this tool use request".to_string())
                            .trim()
                            .to_string(),
                        metadata: None,
                    };
                    vec![ConversationPatch::add_normalized_entry(
                        entry_index.next(),
                        entry,
                    )]
                }
            }
            ApprovalStatus::TimedOut => {
                if let Some(pending) = state.pending_approvals.remove(&call_id) {
                    vec![ConversationPatch::replace(
                        pending.entry_index,
                        pending.to_normalized_entry(ToolStatus::TimedOut),
                    )]
                } else {
                    let entry = NormalizedEntry {
                        timestamp: None,
                        entry_type: NormalizedEntryType::ErrorMessage {
                            error_type: NormalizedEntryError::Other,
                        },
                        content: format!("Approval timed out for tool {display_tool_name}"),
                        metadata: None,
                    };
                    vec![ConversationPatch::add_normalized_entry(
                        entry_index.next(),
                        entry,
                    )]
                }
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[tokio::test]
    async fn live_and_replay_flush_command_bursts_before_finished() {
        use log_types::LogEntry;
        let mut entries = vec![
            LogEntry::UserPrompt("run tests".into()),
            LogEntry::Stdout(r#"{"id":1,"result":{"thread":{"id":"thread"},"model":"gpt-test","reasoningEffort":"ultra"}}"#.into()),
            LogEntry::Stdout(r#"{"method":"item/started","params":{"item":{"type":"commandExecution","id":"cmd","command":"cargo test","cwd":"/tmp","processId":null,"status":"inProgress","commandActions":[],"aggregatedOutput":null,"exitCode":null,"durationMs":null},"threadId":"thread","turnId":"turn"}}"#.into()),
        ];
        entries.extend((0..300).map(|_| LogEntry::Stdout(
            r#"{"method":"item/commandExecution/outputDelta","params":{"threadId":"thread","turnId":"turn","itemId":"cmd","delta":"output\n"}}"#.into(),
        )));
        entries.push(LogEntry::Finished);
        entries.push(LogEntry::Stdout(
            Error::launch_error("must not render".into()).raw(),
        ));
        let replay =
            crate::normalization::tests::assert_live_replay(&entries, || CodexNormalizer {
                state: LogState::new(),
                entry_index: EntryIndexProvider::new(),
            })
            .await;
        let conversation = conversation(&replay);
        assert_eq!(conversation.len(), 3);
        let output = conversation[2]
            .pointer("/content/type/action_type/result/output")
            .and_then(Value::as_str)
            .unwrap();
        assert_eq!(output.matches("output").count(), 300);
        assert!(matches!(replay.last(), Some(LogEntry::Finished)));
    }

    #[tokio::test]
    async fn partial_command_output_is_published_without_a_later_protocol_event() {
        use futures::StreamExt;
        use log_types::LogEntry;
        let store = Arc::new(MsgStore::new());
        let mut subscription = store.follow();
        let handle = normalization::live(
            CodexNormalizer {
                state: LogState::new(),
                entry_index: EntryIndexProvider::new(),
            },
            store.clone(),
        );
        store.push(LogEntry::Stdout(
            r#"{"method":"item/started","params":{"item":{"type":"commandExecution","id":"cmd","command":"cargo test","cwd":"/tmp","processId":null,"status":"inProgress","commandActions":[],"aggregatedOutput":null,"exitCode":null,"durationMs":null},"threadId":"thread","turnId":"turn"}}"#.into(),
        ));
        store.push(LogEntry::Stdout(
            r#"{"method":"item/commandExecution/outputDelta","params":{"threadId":"thread","turnId":"turn","itemId":"cmd","delta":"partial output"}}"#.into(),
        ));
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if let LogEntry::JsonPatch(patch) = subscription.next().await.unwrap()
                    && patch
                        .pointer("/0/value/content/type/action_type/result/output")
                        .and_then(Value::as_str)
                        .is_some_and(|output| output.contains("partial output"))
                {
                    break;
                }
            }
        })
        .await
        .expect("output was buffered while the agent was idle");
        store.push(LogEntry::Finished);
        handle.await.unwrap();
    }

    fn replay_stdout(line: &str) -> Vec<log_types::LogEntry> {
        replay_log_entries(
            &[log_types::LogEntry::Stdout(line.to_string())],
            Path::new("."),
        )
    }

    fn first_patch_value(entries: &[log_types::LogEntry]) -> &serde_json::Value {
        entries
            .iter()
            .find_map(|entry| match entry {
                log_types::LogEntry::JsonPatch(value) => Some(value),
                _ => None,
            })
            .expect("expected a json patch")
    }

    /// The conversation a client ends up with: replay patches folded with
    /// JSON Patch array semantics. Tests assert this, not the patch sequence,
    /// because a replay is free to fold superseded updates.
    fn conversation(entries: &[log_types::LogEntry]) -> Vec<serde_json::Value> {
        let mut doc = serde_json::json!({ "entries": [] });
        for patch in patch_values(entries) {
            let patch: json_patch::Patch = serde_json::from_value(patch.clone()).unwrap();
            json_patch::patch(&mut doc, &patch).unwrap();
        }
        match doc["entries"].take() {
            serde_json::Value::Array(entries) => entries,
            other => panic!("entries is not an array: {other}"),
        }
    }

    fn patch_values(entries: &[log_types::LogEntry]) -> Vec<&serde_json::Value> {
        entries
            .iter()
            .filter_map(|entry| match entry {
                log_types::LogEntry::JsonPatch(value) => Some(value),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn live_and_replay_keep_the_same_thread_response_metadata() {
        let entries = vec![log_types::LogEntry::Stdout(
            r#"{"id":1,"result":{"thread":{"id":"thread-1"},"model":"gpt-test","reasoningEffort":"ultra"}}"#.to_string(),
        )];
        let store = Arc::new(MsgStore::new());
        for entry in &entries {
            store.push(entry.clone());
        }
        normalize_logs(store.clone(), Path::new("."));
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if !patch_values(&store.history()).is_empty() {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("live normalizer did not emit thread metadata");
        let live = store.history();
        let replay = replay_log_entries(&entries, Path::new("."));
        assert_eq!(conversation(&live), conversation(&replay));
        let session_ids = |entries: &[log_types::LogEntry]| {
            entries
                .iter()
                .filter_map(|entry| match entry {
                    log_types::LogEntry::SessionId(id) => Some(id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(session_ids(&live), session_ids(&replay));
    }

    #[test]
    fn codex_reasoning_text_delta_replays_as_thinking_entry() {
        let entries = replay_stdout(
            r#"{"method":"item/reasoning/textDelta","params":{"threadId":"thread","turnId":"turn","itemId":"rs1","delta":"raw thinking","contentIndex":0}}"#,
        );
        let patch = first_patch_value(&entries);

        assert_eq!(
            patch.pointer("/0/value/content/type/type"),
            Some(&serde_json::Value::String("thinking".to_string()))
        );
        assert_eq!(
            patch.pointer("/0/value/content/content"),
            Some(&serde_json::Value::String("raw thinking".to_string()))
        );
    }

    #[test]
    fn codex_raw_reasoning_event_replays_as_thinking_entry() {
        let entries = replay_stdout(
            r#"{"method":"codex/event/agent_reasoning_raw_content_delta","params":{"id":"0","msg":{"type":"agent_reasoning_raw_content_delta","delta":"raw event"},"conversationId":"thread"}}"#,
        );
        let patch = first_patch_value(&entries);

        assert_eq!(
            patch.pointer("/0/value/content/type/type"),
            Some(&serde_json::Value::String("thinking".to_string()))
        );
        assert_eq!(
            patch.pointer("/0/value/content/content"),
            Some(&serde_json::Value::String("raw event".to_string()))
        );
    }

    #[tokio::test]
    async fn generic_legacy_event_envelopes_keep_command_output() {
        use log_types::LogEntry;
        let entries = vec![
            LogEntry::Stdout(r#"{"method":"codex/event","params":{"msg":{"type":"exec_command_begin","call_id":"call","turn_id":"turn","command":["cargo","test"],"cwd":"/tmp","parsed_cmd":[]}}}"#.into()),
            LogEntry::Stdout(r#"{"method":"codex/event","params":{"msg":{"type":"exec_command_output_delta","call_id":"call","stream":"stdout","chunk":"b3V0cHV0"}}}"#.into()),
            LogEntry::Finished,
        ];
        let replay =
            crate::normalization::tests::assert_live_replay(&entries, || CodexNormalizer {
                state: LogState::new(),
                entry_index: EntryIndexProvider::new(),
            })
            .await;
        let conversation = conversation(&replay);
        assert_eq!(conversation.len(), 1);
        assert_eq!(
            conversation[0]
                .pointer("/content/type/action_type/result/output")
                .and_then(Value::as_str),
            Some("stdout:\noutput"),
        );
    }

    #[test]
    fn legacy_command_output_deltas_replace_the_started_entry() {
        let entries = replay_log_entries(
            &[
                log_types::LogEntry::Stdout(
                    r#"{"method":"codex/event/exec_command_begin","params":{"id":"0","msg":{"type":"exec_command_begin","call_id":"call-1","turn_id":"turn","command":["cargo","test"],"cwd":"/tmp","parsed_cmd":[]},"conversationId":"thread"}}"#.to_string(),
                ),
                log_types::LogEntry::Stdout(
                    r#"{"method":"codex/event/exec_command_output_delta","params":{"id":"1","msg":{"type":"exec_command_output_delta","call_id":"call-1","stream":"stdout","chunk":"Zmlyc3QK"},"conversationId":"thread"}}"#.to_string(),
                ),
                log_types::LogEntry::Stdout(
                    r#"{"method":"codex/event/exec_command_output_delta","params":{"id":"2","msg":{"type":"exec_command_output_delta","call_id":"call-1","stream":"stdout","chunk":"c2Vjb25kCg=="},"conversationId":"thread"}}"#.to_string(),
                ),
            ],
            Path::new("."),
        );
        let conversation = conversation(&entries);

        assert_eq!(conversation.len(), 1, "deltas update the started entry");
        assert_eq!(
            conversation[0]
                .pointer("/content/type/action_type/result/output")
                .and_then(|v| v.as_str()),
            Some("stdout:\nfirst\nsecond")
        );
    }

    #[test]
    fn app_server_command_output_deltas_fold_into_one_bounded_entry() {
        // A measured run streamed 10 000 deltas into one command. Each delta
        // re-sends the whole entry, so an unfolded replay holds O(n²) bytes
        // (17.7 GB for 3.8 MB of output). Scaled down to keep the test fast.
        const DELTAS: usize = 1_000;
        let delta = "x".repeat(100) + "\n";
        let mut log = vec![log_types::LogEntry::Stdout(
            r#"{"method":"item/started","params":{"item":{"type":"commandExecution","id":"cmd-1","command":"cargo test","cwd":"/tmp","processId":null,"status":"inProgress","commandActions":[],"aggregatedOutput":null,"exitCode":null,"durationMs":null},"threadId":"thread","turnId":"turn"}}"#.to_string(),
        )];
        let delta_line = serde_json::json!({
            "method": "item/commandExecution/outputDelta",
            "params": {"threadId": "thread", "turnId": "turn", "itemId": "cmd-1", "delta": delta},
        })
        .to_string();
        log.extend((0..DELTAS).map(|_| log_types::LogEntry::Stdout(delta_line.clone())));
        log.push(log_types::LogEntry::Stdout(
            r#"{"method":"item/completed","params":{"item":{"type":"commandExecution","id":"cmd-1","command":"cargo test","cwd":"/tmp","processId":null,"status":"completed","commandActions":[],"aggregatedOutput":"done\n","exitCode":0,"durationMs":5},"threadId":"thread","turnId":"turn"}}"#.to_string(),
        ));

        let entries = replay_log_entries(&log, Path::new("."));
        let patches = patch_values(&entries);

        assert_eq!(patches.len(), 1, "every update folds into the entry's add");
        assert_eq!(
            patches[0].pointer("/0/op").and_then(|v| v.as_str()),
            Some("add")
        );
        assert_eq!(
            patches[0].pointer("/0/path").and_then(|v| v.as_str()),
            Some("/entries/0")
        );
        assert_eq!(
            patches[0]
                .pointer("/0/value/content/type/status/status")
                .and_then(|v| v.as_str()),
            Some("success")
        );
        let replay_bytes: usize = entries.iter().map(log_types::LogEntry::approx_bytes).sum();
        let output_bytes = DELTAS * delta.len();
        assert!(
            replay_bytes < 2 * output_bytes,
            "replay holds {replay_bytes} bytes for {output_bytes} bytes of output"
        );
    }

    #[test]
    fn deferred_command_output_reaches_the_final_conversation() {
        let started = |id: &str| {
            log_types::LogEntry::Stdout(format!(
                r#"{{"method":"item/started","params":{{"item":{{"type":"commandExecution","id":"{id}","command":"cargo test","cwd":"/tmp","processId":null,"status":"inProgress","commandActions":[],"aggregatedOutput":null,"exitCode":null,"durationMs":null}},"threadId":"thread","turnId":"turn"}}}}"#
            ))
        };
        let output = |id: &str, delta: &str| {
            log_types::LogEntry::Stdout(format!(
                r#"{{"method":"item/commandExecution/outputDelta","params":{{"threadId":"thread","turnId":"turn","itemId":"{id}","delta":"{delta}"}}}}"#
            ))
        };
        let message = log_types::LogEntry::Stdout(
            r#"{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"turn","itemId":"message-a","delta":"hi"}}"#.to_string(),
        );

        let entries = replay_log_entries(
            &[
                started("cmd-1"),
                output("cmd-1", "a"),
                message,
                output("cmd-1", "b"),
                started("cmd-2"),
                output("cmd-2", "c"),
                output("unknown", "ignored"),
            ],
            Path::new("."),
        );
        let conversation = conversation(&entries);
        let output_of = |index: usize| {
            conversation[index]
                .pointer("/content/type/action_type/result/output")
                .and_then(Value::as_str)
                .map(str::to_owned)
        };

        assert_eq!(conversation.len(), 3);
        assert_eq!(output_of(0).as_deref(), Some("stdout:\nab"));
        assert_eq!(
            conversation[1]
                .pointer("/content/content")
                .and_then(Value::as_str),
            Some("hi")
        );
        assert_eq!(
            output_of(2).as_deref(),
            Some("stdout:\nc"),
            "output still pending when the log ends is flushed"
        );
    }

    #[test]
    fn running_command_entry_carries_a_bounded_tail_of_its_output() {
        let mut log = vec![log_types::LogEntry::Stdout(
            r#"{"method":"item/started","params":{"item":{"type":"commandExecution","id":"cmd-1","command":"tail -f log","cwd":"/tmp","processId":null,"status":"inProgress","commandActions":[],"aggregatedOutput":null,"exitCode":null,"durationMs":null},"threadId":"thread","turnId":"turn"}}"#.to_string(),
        )];
        for line in 0..20_000 {
            log.push(log_types::LogEntry::Stdout(
                serde_json::json!({
                    "method": "item/commandExecution/outputDelta",
                    "params": {"threadId": "thread", "turnId": "turn", "itemId": "cmd-1", "delta": format!("line {line}\n")},
                })
                .to_string(),
            ));
        }

        let entries = replay_log_entries(&log, Path::new("."));
        let conversation = conversation(&entries);
        let output = conversation[0]
            .pointer("/content/type/action_type/result/output")
            .and_then(Value::as_str)
            .unwrap();

        assert!(output.starts_with(log_types::TRUNCATED_OUTPUT_MARKER));
        assert!(output.ends_with("line 19999"));
        assert!(output.len() <= log_types::COMMAND_OUTPUT_LIMIT + 64);
    }

    #[test]
    fn method_less_lines_still_replay_as_errors_approvals_and_responses() {
        let error = Error::launch_error("codex not found".to_string()).raw();
        let approval = serde_json::to_string(&Approval::ApprovalRequested {
            call_id: "call-1".into(),
            tool_name: "bash".into(),
            approval_id: "approval-1".into(),
            requested_at: "2026-11-10T00:00:00Z".into(),
            timeout_at: "2026-11-10T00:05:00Z".into(),
        })
        .unwrap();

        let entries = replay_log_entries(
            &[
                log_types::LogEntry::Stdout(r#"{"id":1,"result":{"userAgent":"x"}}"#.into()),
                log_types::LogEntry::Stdout(error),
                log_types::LogEntry::Stdout(approval),
            ],
            Path::new("."),
        );
        let conversation = conversation(&entries);

        assert_eq!(conversation.len(), 2, "the response adds nothing");
        assert!(
            conversation[0]
                .pointer("/content/content")
                .and_then(Value::as_str)
                .is_some_and(|content| content.contains("codex not found"))
        );
    }

    #[test]
    fn app_server_mcp_completion_replaces_the_started_entry() {
        let entries = replay_log_entries(
            &[
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/started","params":{"item":{"type":"mcpToolCall","id":"mcp-1","server":"docs","tool":"search","status":"inProgress","arguments":{"query":"rust"},"result":null,"error":null,"durationMs":null},"threadId":"thread","turnId":"turn"}}"#.to_string(),
                ),
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/completed","params":{"item":{"type":"mcpToolCall","id":"mcp-1","server":"docs","tool":"search","status":"completed","arguments":{"query":"rust"},"result":null,"error":null,"durationMs":5},"threadId":"thread","turnId":"turn"}}"#.to_string(),
                ),
            ],
            Path::new("."),
        );
        let conversation = conversation(&entries);

        assert_eq!(
            conversation.len(),
            1,
            "completion updates the started entry"
        );
        assert_eq!(
            conversation[0]
                .pointer("/content/type/status/status")
                .and_then(Value::as_str),
            Some("success")
        );
    }

    #[test]
    fn app_server_web_search_completion_replaces_the_started_entry() {
        let entries = replay_log_entries(
            &[
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/started","params":{"item":{"type":"webSearch","id":"web-1","query":"","action":null},"threadId":"thread","turnId":"turn"}}"#.to_string(),
                ),
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/completed","params":{"item":{"type":"webSearch","id":"web-1","query":"Rust release notes","action":null},"threadId":"thread","turnId":"turn"}}"#.to_string(),
                ),
            ],
            Path::new("."),
        );
        let conversation = conversation(&entries);

        assert_eq!(
            conversation.len(),
            1,
            "completion updates the started entry"
        );
        assert_eq!(
            conversation[0]
                .pointer("/content/content")
                .and_then(Value::as_str),
            Some("Rust release notes")
        );
    }

    #[test]
    fn app_server_file_change_completion_replaces_each_file_entry() {
        let entries = replay_log_entries(
            &[
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/started","params":{"item":{"type":"fileChange","id":"patch-1","changes":[{"path":"src/lib.rs","kind":{"type":"add"},"diff":"fn added() {}\n"}],"status":"inProgress"},"threadId":"thread","turnId":"turn"}}"#.to_string(),
                ),
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/completed","params":{"item":{"type":"fileChange","id":"patch-1","changes":[{"path":"src/lib.rs","kind":{"type":"add"},"diff":"fn added() {}\n"}],"status":"completed"},"threadId":"thread","turnId":"turn"}}"#.to_string(),
                ),
            ],
            Path::new("."),
        );
        let conversation = conversation(&entries);

        assert_eq!(conversation.len(), 1, "completion updates the file's entry");
        assert_eq!(
            conversation[0]
                .pointer("/content/type/action_type/path")
                .and_then(Value::as_str),
            Some("src/lib.rs")
        );
        assert_eq!(
            conversation[0]
                .pointer("/content/type/status/status")
                .and_then(Value::as_str),
            Some("success")
        );
    }

    #[test]
    fn approved_command_reuses_the_pending_approval_entry() {
        let mut state = LogState::new();
        let entry_index = EntryIndexProvider::new();
        let approval = Approval::approval_requested(
            "cmd-1".to_string(),
            "codex.exec_command".to_string(),
            "approval-1".to_string(),
            "2026-07-11T00:00:00Z".to_string(),
            "2026-07-11T00:10:00Z".to_string(),
        );
        let approval_patch = approval_patches(approval, &mut state, &entry_index);
        let approved = Approval::approval_response(
            "cmd-1".to_string(),
            "codex.exec_command".to_string(),
            ApprovalStatus::Approved,
        );
        assert!(approval_patches(approved, &mut state, &entry_index).is_empty());

        let line = r#"{"method":"item/started","params":{"item":{"type":"commandExecution","id":"cmd-1","command":"cargo test","cwd":"/tmp","processId":null,"status":"inProgress","commandActions":[],"aggregatedOutput":null,"exitCode":null,"durationMs":null},"threadId":"thread","turnId":"turn"}}"#;
        let command_patch =
            direct_server_notification_patches("item/started", line, &mut state, &entry_index);
        let approval_value = serde_json::to_value(&approval_patch[0]).unwrap();
        let command_value = serde_json::to_value(&command_patch[0]).unwrap();

        assert_eq!(
            approval_value.pointer("/0/op").and_then(Value::as_str),
            Some("add")
        );
        assert_eq!(
            command_value.pointer("/0/op").and_then(Value::as_str),
            Some("replace")
        );
        assert_eq!(
            command_value.pointer("/0/path").and_then(Value::as_str),
            Some("/entries/0")
        );
    }

    #[test]
    fn denied_approval_replaces_the_pending_entry_with_the_reason() {
        let mut state = LogState::new();
        let entry_index = EntryIndexProvider::new();
        let requested = Approval::approval_requested(
            "cmd-1".to_string(),
            "codex.exec_command".to_string(),
            "approval-1".to_string(),
            "2026-07-11T00:00:00Z".to_string(),
            "2026-07-11T00:10:00Z".to_string(),
        );
        let requested_patch = approval_patches(requested, &mut state, &entry_index);
        let denied = Approval::approval_response(
            "cmd-1".to_string(),
            "codex.exec_command".to_string(),
            ApprovalStatus::Denied {
                reason: Some("not now".to_string()),
            },
        );
        let denied_patch = approval_patches(denied, &mut state, &entry_index);
        let requested_value = serde_json::to_value(&requested_patch[0]).unwrap();
        let denied_value = serde_json::to_value(&denied_patch[0]).unwrap();

        assert_eq!(
            requested_value.pointer("/0/op").and_then(Value::as_str),
            Some("add")
        );
        assert_eq!(
            denied_value.pointer("/0/op").and_then(Value::as_str),
            Some("replace")
        );
        assert_eq!(
            denied_value.pointer("/0/path").and_then(Value::as_str),
            Some("/entries/0")
        );
        assert_eq!(
            denied_value
                .pointer("/0/value/content/type/status/reason")
                .and_then(Value::as_str),
            Some("not now")
        );
    }

    #[test]
    fn app_server_streams_interleaved_message_items_independently() {
        let entries = replay_log_entries(
            &[
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"turn","itemId":"message-a","delta":"A1"}}"#.to_string(),
                ),
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"turn","itemId":"message-b","delta":"B1"}}"#.to_string(),
                ),
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/agentMessage/delta","params":{"threadId":"thread","turnId":"turn","itemId":"message-a","delta":"A2"}}"#.to_string(),
                ),
            ],
            Path::new("."),
        );
        let conversation = conversation(&entries);

        assert_eq!(conversation.len(), 2, "each message item owns one entry");
        assert_eq!(
            conversation[0]
                .pointer("/content/content")
                .and_then(Value::as_str),
            Some("A1A2")
        );
        assert_eq!(
            conversation[1]
                .pointer("/content/content")
                .and_then(Value::as_str),
            Some("B1")
        );
    }

    #[test]
    fn compatible_command_start_events_share_one_entry() {
        let entries = replay_log_entries(
            &[
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/started","params":{"item":{"type":"commandExecution","id":"cmd-1","command":"cargo test","cwd":"/tmp","processId":null,"status":"inProgress","commandActions":[],"aggregatedOutput":null,"exitCode":null,"durationMs":null},"threadId":"thread","turnId":"turn"}}"#.to_string(),
                ),
                log_types::LogEntry::Stdout(
                    r#"{"method":"codex/event/exec_command_begin","params":{"id":"0","msg":{"type":"exec_command_begin","call_id":"cmd-1","turn_id":"turn","command":["cargo","test"],"cwd":"/tmp","parsed_cmd":[]},"conversationId":"thread"}}"#.to_string(),
                ),
            ],
            Path::new("."),
        );
        let conversation = conversation(&entries);

        assert_eq!(conversation.len(), 1, "both start events share one entry");
    }

    #[test]
    fn subagent_threads_do_not_leak_messages_or_commands_or_hijack_session_id() {
        let log = vec![
            log_types::LogEntry::Stdout(
                r#"{"id":1,"result":{"thread":{"id":"root-thread"},"model":"gpt-6.3-astra","reasoningEffort":"persistent"}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"item/agentMessage/delta","params":{"threadId":"root-thread","turnId":"turn-1","itemId":"msg-root-1","delta":"2人の講評サブエージェントに確認させます。"}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"item/completed","params":{"threadId":"root-thread","turnId":"turn-1","item":{"type":"agentMessage","id":"msg-root-1","text":"2人の講評サブエージェントに確認させます。","phase":"commentary","memoryCitation":null}}}"#.to_string(),
            ),
            // Spawn sub-agent 1 and sub-agent 2 with Astra's `persistent` reasoning effort.
            log_types::LogEntry::Stdout(
                r#"{"method":"item/started","params":{"threadId":"root-thread","turnId":"turn-1","item":{"type":"collabAgentToolCall","id":"spawn-1","tool":"spawnAgent","status":"inProgress","senderThreadId":"root-thread","receiverThreadIds":[],"prompt":"3フレームを講評して","model":"gpt-6.3-astra","reasoningEffort":"persistent","agentsStates":{}}}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"thread/started","params":{"thread":{"id":"sub-1","parentThreadId":"root-thread","reasoningEffort":"persistent","source":{"subAgent":{"thread_spawn":{"parent_thread_id":"root-thread","depth":1}}}}}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"item/completed","params":{"threadId":"root-thread","turnId":"turn-1","item":{"type":"collabAgentToolCall","id":"spawn-1","tool":"spawnAgent","status":"completed","senderThreadId":"root-thread","receiverThreadIds":["sub-1"],"prompt":"3フレームを講評して","model":"gpt-6.3-astra","reasoningEffort":"persistent","agentsStates":{"sub-1":{"status":"running","message":null}}}}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"item/started","params":{"threadId":"root-thread","turnId":"turn-1","item":{"type":"collabAgentToolCall","id":"spawn-2","tool":"spawnAgent","status":"inProgress","senderThreadId":"root-thread","receiverThreadIds":[],"prompt":"4フレームを講評して","model":"gpt-6.3-astra","reasoningEffort":"persistent","agentsStates":{}}}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"thread/started","params":{"thread":{"id":"sub-2","parentThreadId":"root-thread","reasoningEffort":"persistent","source":{"subAgent":{"thread_spawn":{"parent_thread_id":"root-thread","depth":1}}}}}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"item/completed","params":{"threadId":"root-thread","turnId":"turn-1","item":{"type":"collabAgentToolCall","id":"spawn-2","tool":"spawnAgent","status":"completed","senderThreadId":"root-thread","receiverThreadIds":["sub-2"],"prompt":"4フレームを講評して","model":"gpt-6.3-astra","reasoningEffort":"persistent","agentsStates":{"sub-2":{"status":"running","message":null}}}}}"#.to_string(),
            ),
            // Root waits on both sub-agents while they stream their own messages and commands.
            log_types::LogEntry::Stdout(
                r#"{"method":"item/started","params":{"threadId":"root-thread","turnId":"turn-1","item":{"type":"collabAgentToolCall","id":"wait-1","tool":"wait","status":"inProgress","senderThreadId":"root-thread","receiverThreadIds":["sub-1","sub-2"],"prompt":null,"model":null,"reasoningEffort":null,"agentsStates":{}}}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"item/agentMessage/delta","params":{"threadId":"sub-1","turnId":"sub-turn-1","itemId":"msg-sub-1","delta":"写実感は総合5.5"}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"item/started","params":{"threadId":"sub-2","turnId":"sub-turn-2","item":{"type":"commandExecution","id":"cmd-sub-2","command":"sips -Z 640 goal.png","status":"inProgress"}}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"item/commandExecution/outputDelta","params":{"threadId":"sub-2","turnId":"sub-turn-2","itemId":"cmd-sub-2","delta":"resized\n"}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"item/completed","params":{"threadId":"sub-2","turnId":"sub-turn-2","item":{"type":"commandExecution","id":"cmd-sub-2","command":"sips -Z 640 goal.png","status":"completed","aggregatedOutput":"resized\n","exitCode":0}}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"item/agentMessage/delta","params":{"threadId":"sub-2","turnId":"sub-turn-2","itemId":"msg-sub-2","delta":"目標の写実感を100とすると、現状は60"}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"item/completed","params":{"threadId":"sub-1","turnId":"sub-turn-1","item":{"type":"agentMessage","id":"msg-sub-1","text":"写実感は総合5.5"}}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"item/completed","params":{"threadId":"sub-2","turnId":"sub-turn-2","item":{"type":"agentMessage","id":"msg-sub-2","text":"目標の写実感を100とすると、現状は60"}}}"#.to_string(),
            ),
            // Wait completes on root thread with both critiques, then root sends final answer.
            log_types::LogEntry::Stdout(
                r#"{"method":"item/completed","params":{"threadId":"root-thread","turnId":"turn-1","item":{"type":"collabAgentToolCall","id":"wait-1","tool":"wait","status":"completed","senderThreadId":"root-thread","receiverThreadIds":["sub-1","sub-2"],"prompt":null,"model":null,"reasoningEffort":null,"agentsStates":{"sub-1":{"status":"completed","message":"写実感は総合5.5"},"sub-2":{"status":"completed","message":"目標の写実感を100とすると、現状は60"}}}}}"#.to_string(),
            ),
            log_types::LogEntry::Stdout(
                r#"{"method":"item/completed","params":{"threadId":"root-thread","turnId":"turn-1","item":{"type":"agentMessage","id":"msg-root-2","text":"講評を反映してMP4を完成させました。","phase":"final_answer"}}}"#.to_string(),
            ),
        ];

        let entries = replay_log_entries(&log, Path::new("."));
        let session_ids: Vec<&str> = entries
            .iter()
            .filter_map(|entry| match entry {
                log_types::LogEntry::SessionId(id) => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            session_ids,
            vec!["root-thread"],
            "sub-agent thread/started must never overwrite the session id"
        );

        let conversation = conversation(&entries);
        // 0: system model entry, 1: root commentary, 2: spawn-1, 3: spawn-2, 4: wait-1, 5: root final answer
        assert_eq!(conversation.len(), 6);
        assert_eq!(
            conversation[1]
                .pointer("/content/content")
                .and_then(Value::as_str),
            Some("2人の講評サブエージェントに確認させます。")
        );
        assert_eq!(
            conversation[2]
                .pointer("/content/type/action_type/description")
                .and_then(Value::as_str),
            Some("3フレームを講評して")
        );
        assert_eq!(
            conversation[3]
                .pointer("/content/type/action_type/description")
                .and_then(Value::as_str),
            Some("4フレームを講評して")
        );
        let wait_result = conversation[4]
            .pointer("/content/type/action_type/result/value")
            .and_then(Value::as_str)
            .expect("wait tool call carries sub-agent results");
        assert!(wait_result.contains("写実感は総合5.5"));
        assert!(wait_result.contains("目標の写実感を100とすると、現状は60"));
        assert_eq!(
            conversation[5]
                .pointer("/content/content")
                .and_then(Value::as_str),
            Some("講評を反映してMP4を完成させました。")
        );
    }

    #[test]
    fn approved_subagent_command_transitions_out_of_pending_approval() {
        let approval = Approval::approval_requested(
            "sub-cmd-1".to_string(),
            "codex.exec_command".to_string(),
            "approval-1".to_string(),
            "2026-12-13T00:00:00Z".to_string(),
            "2026-12-13T00:10:00Z".to_string(),
        )
        .raw();
        let approved = Approval::approval_response(
            "sub-cmd-1".to_string(),
            "codex.exec_command".to_string(),
            ApprovalStatus::Approved,
        )
        .raw();

        let entries = replay_log_entries(
            &[
                log_types::LogEntry::Stdout(
                    r#"{"id":1,"result":{"thread":{"id":"root-thread"},"model":"gpt-6.3-astra"}}"#
                        .to_string(),
                ),
                log_types::LogEntry::Stdout(approval),
                log_types::LogEntry::Stdout(approved),
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/started","params":{"threadId":"sub-1","turnId":"sub-turn","item":{"type":"commandExecution","id":"sub-cmd-1","command":"rm /tmp/review.png","status":"inProgress"}}}"#.to_string(),
                ),
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/completed","params":{"threadId":"sub-1","turnId":"sub-turn","item":{"type":"commandExecution","id":"sub-cmd-1","command":"rm /tmp/review.png","status":"completed","aggregatedOutput":"","exitCode":0}}}"#.to_string(),
                ),
            ],
            Path::new("."),
        );
        let conversation = conversation(&entries);
        assert_eq!(conversation.len(), 2);
        assert_eq!(
            conversation[1]
                .pointer("/content/type/status/status")
                .and_then(Value::as_str),
            Some("success")
        );
    }

    #[test]
    fn newer_protocol_variants_do_not_drop_messages_commands_or_errors() {
        let entries = replay_log_entries(
            &[
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/completed","params":{"threadId":"thread","turnId":"turn","item":{"type":"agentMessage","id":"msg-1","text":"partial progress","phase":"partial_answer","moderation":null,"delivery":null,"questions":null}}}"#.to_string(),
                ),
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/completed","params":{"threadId":"thread","turnId":"turn","item":{"type":"commandExecution","id":"cmd-rel","command":"cat world.rs","cwd":"experiments/dusk","processId":null,"source":"agent","status":"completed","commandActions":[{"type":"read","command":"cat world.rs","name":"world.rs","path":"world.rs"}],"aggregatedOutput":"fn main() {}\n","exitCode":0,"durationMs":4}}}"#.to_string(),
                ),
                log_types::LogEntry::Stdout(
                    r#"{"method":"item/completed","params":{"threadId":"thread","turnId":"turn","item":{"type":"collabAgentToolCall","id":"collab-1","tool":"sendMessage","status":"interrupted","senderThreadId":"thread","receiverThreadIds":["sub-1"],"prompt":"check frame","model":"gpt-6.3-astra","reasoningEffort":"persistent","agentsStates":{}}}}"#.to_string(),
                ),
                log_types::LogEntry::Stdout(
                    r#"{"method":"error","params":{"threadId":"thread","turnId":"turn","willRetry":false,"error":{"message":"rate limited","codexErrorInfo":"rateLimitExceeded","additionalDetails":null,"misalignment":null}}}"#.to_string(),
                ),
            ],
            Path::new("."),
        );
        let conversation = conversation(&entries);
        assert_eq!(conversation.len(), 4);
        assert_eq!(
            conversation[0]
                .pointer("/content/content")
                .and_then(Value::as_str),
            Some("partial progress")
        );
        assert_eq!(
            conversation[1]
                .pointer("/content/type/status/status")
                .and_then(Value::as_str),
            Some("success")
        );
        assert_eq!(
            conversation[2]
                .pointer("/content/type/status/status")
                .and_then(Value::as_str),
            Some("failed")
        );
        assert_eq!(
            conversation[3]
                .pointer("/content/content")
                .and_then(Value::as_str),
            Some("Error: rate limited")
        );
    }
}
