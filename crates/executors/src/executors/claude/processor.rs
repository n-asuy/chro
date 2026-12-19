//! Claude stream-json log processor.
//!
//! Converts raw Claude CLI stream-json output into normalized log entries
//! with JSON Patch operations for efficient UI updates.
//!
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use events::MsgStore;
use futures::StreamExt;
use json_patch::Patch;
use log_types::{
    ActionType, CommandExitStatus, CommandRunResult, ConversationPatch, EntryIndexProvider,
    FileChange, LogEntry, NormalizedEntry, NormalizedEntryError, NormalizedEntryType, TodoItem,
    ToolResult, ToolResultValueType, ToolStatus, create_unified_diff,
    should_suppress_system_message,
};
use serde_json::Value;
use tracing::{debug, warn};

use super::types::{
    API_ERROR_MESSAGE, API_ERROR_SUBTYPE, AmpBashResult, ApprovalStatus, ClaudeContentBlockDelta,
    ClaudeContentItem, ClaudeJson, ClaudeStreamEvent, ClaudeToolData, ClaudeToolResultTextItem,
    ClaudeToolWithInput, GrokShellResult, MALFORMED_TOOL_CALL_MESSAGE, MALFORMED_TOOL_CALL_SUBTYPE,
};

/// Strategy for handling history and user messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryStrategy {
    /// Claude-code default format
    Default,
    /// Amp threads format which includes logs from previous executions
    AmpResume,
}

/// Information about a tool call for result matching.
#[derive(Debug, Clone)]
struct ClaudeToolCallInfo {
    entry_index: usize,
    tool_name: String,
    tool_data: ClaudeToolData,
    content: String,
}

/// Handles log processing and interpretation for Claude executor.
pub struct ClaudeLogProcessor {
    model_name: Option<String>,
    /// Map tool_use_id -> structured info for follow-up ToolResult replacement
    tool_map: HashMap<String, ClaudeToolCallInfo>,
    /// Strategy controlling how to handle history and user messages
    strategy: HistoryStrategy,
    /// Streaming messages keyed by message_id
    streaming_messages: HashMap<String, StreamingMessageState>,
    /// Current streaming message id
    streaming_message_id: Option<String>,
}

impl Default for ClaudeLogProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl ClaudeLogProcessor {
    pub fn new() -> Self {
        Self::new_with_strategy(HistoryStrategy::Default)
    }

    pub fn new_with_strategy(strategy: HistoryStrategy) -> Self {
        Self {
            model_name: None,
            tool_map: HashMap::new(),
            strategy,
            streaming_messages: HashMap::new(),
            streaming_message_id: None,
        }
    }

    /// Process raw logs from MsgStore and convert them to normalized entries with patches.
    /// Spawns a tokio task that subscribes to the msg_store stream.
    pub fn process_logs(
        msg_store: Arc<MsgStore>,
        current_dir: &Path,
        entry_index_provider: EntryIndexProvider,
        strategy: HistoryStrategy,
    ) {
        let current_dir_clone = current_dir.to_owned();
        tokio::spawn(async move {
            let mut stream = msg_store.follow();
            let mut buffer = String::new();
            let worktree_path = current_dir_clone.to_string_lossy().to_string();
            let mut session_id_extracted = false;
            let mut processor = Self::new_with_strategy(strategy);

            while let Some(msg) = stream.next().await {
                let chunk = match msg {
                    LogEntry::Stdout(x) => x,
                    LogEntry::UserPrompt(prompt) => {
                        let entry = NormalizedEntry {
                            timestamp: None,
                            entry_type: NormalizedEntryType::UserMessage,
                            content: prompt,
                            metadata: None,
                        };
                        let patch_id = entry_index_provider.next();
                        let patch = ConversationPatch::add_normalized_entry(patch_id, entry);
                        msg_store.push_patch(patch);
                        continue;
                    }
                    LogEntry::JsonPatch(_) | LogEntry::SessionId(_) | LogEntry::Stderr(_) => {
                        continue;
                    }
                    LogEntry::UiEvent(_) => continue,
                    LogEntry::Finished => break,
                };

                buffer.push_str(&chunk);
                if !chunk.ends_with('\n') {
                    buffer.push('\n');
                }

                let lines_to_process: Vec<_> = buffer
                    .split_inclusive('\n')
                    .filter(|l| l.ends_with('\n'))
                    .map(str::to_owned)
                    .collect();
                for line in lines_to_process {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }

                    if trimmed.starts_with("Service not running, starting service")
                        || trimmed
                            .contains("claude code router service has been successfully stopped")
                    {
                        continue;
                    }

                    match serde_json::from_str::<ClaudeJson>(trimmed) {
                        Ok(claude_json) => {
                            if !session_id_extracted
                                && let Some(session_id) = claude_json.session_id()
                            {
                                msg_store.push_session_id(session_id);
                                session_id_extracted = true;
                            }
                            if claude_json.is_synthetic_no_response() {
                                continue;
                            }

                            let patches = processor.normalize_entries(
                                &claude_json,
                                &worktree_path,
                                &entry_index_provider,
                            );
                            for patch in patches {
                                msg_store.push_patch(patch);
                            }
                        }
                        Err(_) => {
                            if !trimmed.is_empty() && !should_suppress_system_message(trimmed) {
                                let entry = NormalizedEntry {
                                    timestamp: None,
                                    entry_type: NormalizedEntryType::SystemMessage,
                                    content: trimmed.to_string(),
                                    metadata: None,
                                };
                                let patch_id = entry_index_provider.next();
                                let patch =
                                    ConversationPatch::add_normalized_entry(patch_id, entry);
                                msg_store.push_patch(patch);
                            }
                        }
                    }
                }

                buffer = buffer.rsplit('\n').next().unwrap_or("").to_owned();
            }

            let trailing = buffer.trim();
            if !trailing.is_empty() && !should_suppress_system_message(trailing) {
                let entry = NormalizedEntry {
                    timestamp: None,
                    entry_type: NormalizedEntryType::SystemMessage,
                    content: trailing.to_string(),
                    metadata: None,
                };
                let patch_id = entry_index_provider.next();
                let patch = ConversationPatch::add_normalized_entry(patch_id, entry);
                msg_store.push_patch(patch);
            }
        });
    }

    /// Synchronously normalize persisted raw log entries (from DB) into the same
    /// WebSocket stream shape used by the UI (`LogEntry::JsonPatch` etc.).
    pub fn normalize_log_entries(entries: &[LogEntry], worktree_path: &str) -> Vec<LogEntry> {
        let entry_index_provider = EntryIndexProvider::new();
        let mut processor = Self::new();
        let mut result = log_types::ReplayLog::new();
        let mut buffer = String::new();
        let mut session_id_emitted = false;

        for entry in entries {
            match entry {
                LogEntry::Stdout(chunk) => {
                    buffer.push_str(chunk);
                    if !chunk.ends_with('\n') {
                        buffer.push('\n');
                    }

                    let lines_to_process: Vec<_> = buffer
                        .split_inclusive('\n')
                        .filter(|l| l.ends_with('\n'))
                        .map(str::to_owned)
                        .collect();

                    for line in lines_to_process {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }

                        if trimmed.starts_with("Service not running, starting service")
                            || trimmed.contains(
                                "claude code router service has been successfully stopped",
                            )
                        {
                            continue;
                        }

                        match serde_json::from_str::<ClaudeJson>(trimmed) {
                            Ok(claude_json) => {
                                if !session_id_emitted
                                    && let Some(session_id) = claude_json.session_id()
                                {
                                    result.push(LogEntry::SessionId(session_id.to_string()));
                                    session_id_emitted = true;
                                }
                                if claude_json.is_synthetic_no_response() {
                                    continue;
                                }

                                let patches = processor.normalize_entries(
                                    &claude_json,
                                    worktree_path,
                                    &entry_index_provider,
                                );
                                for patch in patches {
                                    let json_value =
                                        serde_json::to_value(&patch).unwrap_or(Value::Null);
                                    result.push(LogEntry::JsonPatch(json_value));
                                }
                            }
                            Err(_) => {
                                if !trimmed.is_empty() && !should_suppress_system_message(trimmed) {
                                    let entry = NormalizedEntry {
                                        timestamp: None,
                                        entry_type: NormalizedEntryType::SystemMessage,
                                        content: trimmed.to_string(),
                                        metadata: None,
                                    };
                                    let patch_id = entry_index_provider.next();
                                    let patch =
                                        ConversationPatch::add_normalized_entry(patch_id, entry);
                                    let json_value =
                                        serde_json::to_value(&patch).unwrap_or(Value::Null);
                                    result.push(LogEntry::JsonPatch(json_value));
                                }
                            }
                        }
                    }

                    buffer = buffer.rsplit('\n').next().unwrap_or("").to_owned();
                }
                LogEntry::UserPrompt(prompt) => {
                    let entry = NormalizedEntry {
                        timestamp: None,
                        entry_type: NormalizedEntryType::UserMessage,
                        content: prompt.clone(),
                        metadata: None,
                    };
                    let patch_id = entry_index_provider.next();
                    let patch = ConversationPatch::add_normalized_entry(patch_id, entry);
                    let json_value = serde_json::to_value(&patch).unwrap_or(Value::Null);
                    result.push(LogEntry::JsonPatch(json_value));
                }
                LogEntry::SessionId(id) => {
                    if !session_id_emitted {
                        session_id_emitted = true;
                    }
                    result.push(LogEntry::SessionId(id.clone()));
                }
                LogEntry::Finished => {
                    result.push(LogEntry::Finished);
                    break;
                }
                LogEntry::Stderr(_) | LogEntry::JsonPatch(_) | LogEntry::UiEvent(_) => {}
            }
        }

        let trailing = buffer.trim();
        if !trailing.is_empty() && !should_suppress_system_message(trailing) {
            let entry = NormalizedEntry {
                timestamp: None,
                entry_type: NormalizedEntryType::SystemMessage,
                content: trailing.to_string(),
                metadata: None,
            };
            let patch_id = entry_index_provider.next();
            let patch = ConversationPatch::add_normalized_entry(patch_id, entry);
            let json_value = serde_json::to_value(&patch).unwrap_or(Value::Null);
            result.push(LogEntry::JsonPatch(json_value));
        }

        result.into_entries()
    }

    /// Normalize Claude tool_result content to either Markdown string or parsed JSON.
    fn normalize_claude_tool_result_value(content: &Value) -> (ToolResultValueType, Value) {
        if let Some(s) = content.as_str() {
            if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                return (ToolResultValueType::Json, parsed);
            }
            return (ToolResultValueType::Markdown, Value::String(s.to_string()));
        }

        if let Ok(items) = serde_json::from_value::<Vec<ClaudeToolResultTextItem>>(content.clone())
            && !items.is_empty()
        {
            let joined = items
                .into_iter()
                .map(|i| i.text)
                .collect::<Vec<_>>()
                .join("\n\n");
            if let Ok(parsed) = serde_json::from_str::<Value>(&joined) {
                return (ToolResultValueType::Json, parsed);
            }
            return (ToolResultValueType::Markdown, Value::String(joined));
        }

        (ToolResultValueType::Json, content.clone())
    }

    /// Convert Claude content item to normalized entry.
    fn content_item_to_normalized_entry(
        content_item: &ClaudeContentItem,
        role: &str,
        worktree_path: &str,
    ) -> Option<NormalizedEntry> {
        match content_item {
            ClaudeContentItem::Text { text } => {
                let entry_type = match role {
                    "assistant" => NormalizedEntryType::AssistantMessage,
                    _ => return None,
                };
                Some(NormalizedEntry {
                    timestamp: None,
                    entry_type,
                    content: text.clone(),
                    metadata: Some(serde_json::to_value(content_item).unwrap_or(Value::Null)),
                })
            }
            ClaudeContentItem::Thinking { thinking } => Some(NormalizedEntry {
                timestamp: None,
                entry_type: NormalizedEntryType::Thinking,
                content: thinking.clone(),
                metadata: Some(serde_json::to_value(content_item).unwrap_or(Value::Null)),
            }),
            ClaudeContentItem::ToolUse { tool_data, id } => {
                let name = tool_data.name();
                let action_type = Self::extract_action_type(tool_data, worktree_path);
                let content =
                    Self::generate_concise_content(tool_data, &action_type, worktree_path);

                let mut metadata = serde_json::to_value(content_item).unwrap_or(Value::Null);
                if let Some(obj) = metadata.as_object_mut() {
                    obj.insert("tool_call_id".to_string(), Value::String(id.clone()));
                }

                Some(NormalizedEntry {
                    timestamp: None,
                    entry_type: NormalizedEntryType::ToolUse {
                        tool_name: name.to_string(),
                        action_type: Box::new(action_type),
                        status: ToolStatus::Created,
                    },
                    content,
                    metadata: Some(metadata),
                })
            }
            ClaudeContentItem::ToolResult { .. } => None,
            ClaudeContentItem::Unknown { data } => {
                let block_type = data
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let _ = role;
                let _ = worktree_path;
                Some(NormalizedEntry {
                    timestamp: None,
                    entry_type: NormalizedEntryType::SystemMessage,
                    content: format!("Unsupported Claude content block: {block_type}"),
                    metadata: Some(serde_json::to_value(content_item).unwrap_or(Value::Null)),
                })
            }
        }
    }

    /// Extract action type from structured tool data.
    fn extract_action_type(tool_data: &ClaudeToolData, worktree_path: &str) -> ActionType {
        match tool_data {
            ClaudeToolData::Read { file_path } => ActionType::FileRead {
                path: make_path_relative(file_path, worktree_path),
            },
            ClaudeToolData::Edit {
                file_path,
                old_string,
                new_string,
            } => {
                let changes = if old_string.is_some() || new_string.is_some() {
                    vec![FileChange::Edit {
                        unified_diff: create_unified_diff(
                            file_path,
                            old_string.as_deref().unwrap_or(""),
                            new_string.as_deref().unwrap_or(""),
                        ),
                        has_line_numbers: false,
                    }]
                } else {
                    vec![]
                };
                ActionType::FileEdit {
                    path: make_path_relative(file_path, worktree_path),
                    changes,
                }
            }
            ClaudeToolData::MultiEdit { file_path, edits } => {
                let changes: Vec<FileChange> = edits
                    .iter()
                    .filter(|edit| edit.old_string.is_some() || edit.new_string.is_some())
                    .map(|edit| FileChange::Edit {
                        unified_diff: create_unified_diff(
                            file_path,
                            edit.old_string.as_deref().unwrap_or(""),
                            edit.new_string.as_deref().unwrap_or(""),
                        ),
                        has_line_numbers: false,
                    })
                    .collect();
                ActionType::FileEdit {
                    path: make_path_relative(file_path, worktree_path),
                    changes,
                }
            }
            ClaudeToolData::Write { file_path, content } => ActionType::FileEdit {
                path: make_path_relative(file_path, worktree_path),
                changes: vec![FileChange::Write {
                    content: content.clone(),
                }],
            },
            ClaudeToolData::Bash {
                command,
                description,
            } => ActionType::CommandRun {
                command: command.clone(),
                description: description.clone(),
                result: None,
            },
            ClaudeToolData::Grep { pattern, .. } => ActionType::Search {
                query: pattern.clone(),
            },
            ClaudeToolData::Glob { pattern, .. } => ActionType::Search {
                query: pattern.clone(),
            },
            ClaudeToolData::LS { path } => ActionType::Other {
                description: format!(
                    "List directory: {}",
                    make_path_relative(path, worktree_path)
                ),
            },
            ClaudeToolData::WebFetch { url, .. } => ActionType::WebFetch { url: url.clone() },
            ClaudeToolData::WebSearch { query, .. } => ActionType::Search {
                query: query.clone(),
            },
            ClaudeToolData::Task {
                description,
                prompt,
                ..
            } => {
                let task_description = description
                    .clone()
                    .or_else(|| prompt.clone())
                    .unwrap_or_default();
                ActionType::TaskCreate {
                    description: task_description,
                }
            }
            ClaudeToolData::ExitPlanMode { plan } => {
                ActionType::PlanPresentation { plan: plan.clone() }
            }
            ClaudeToolData::TodoWrite { todos } => ActionType::TodoManagement {
                todos: todos
                    .iter()
                    .map(|t| TodoItem {
                        content: t.content.clone(),
                        status: t.status.clone(),
                        priority: t.priority.clone(),
                    })
                    .collect(),
                operation: "write".to_string(),
            },
            ClaudeToolData::TodoRead {} => ActionType::TodoManagement {
                todos: vec![],
                operation: "read".to_string(),
            },
            ClaudeToolData::NotebookEdit { .. } => ActionType::Tool {
                tool_name: "NotebookEdit".to_string(),
                arguments: Some(serde_json::to_value(tool_data).unwrap_or(Value::Null)),
                result: None,
            },
            ClaudeToolData::AskUserQuestion { questions } => {
                let questions_json = questions
                    .iter()
                    .map(|q| {
                        serde_json::json!({
                            "question": q.question,
                            "header": q.header,
                            "options": q.options.iter().map(|o| {
                                serde_json::json!({
                                    "label": o.label,
                                    "description": o.description
                                })
                            }).collect::<Vec<_>>(),
                            "multiSelect": q.multi_select
                        })
                    })
                    .collect::<Vec<_>>();

                ActionType::Tool {
                    tool_name: "AskUserQuestion".to_string(),
                    arguments: Some(serde_json::json!({ "questions": questions_json })),
                    result: None,
                }
            }
            ClaudeToolData::Unknown { .. } => {
                let name = tool_data.name();
                if name.starts_with("mcp__") {
                    let parts: Vec<&str> = name.split("__").collect();
                    let label = if parts.len() >= 3 {
                        format!("mcp:{}:{}", parts[1], parts[2])
                    } else {
                        name.to_string()
                    };
                    let args = serde_json::to_value(tool_data)
                        .ok()
                        .and_then(|v| serde_json::from_value::<ClaudeToolWithInput>(v).ok())
                        .map(|w| w.input)
                        .unwrap_or(Value::Null);
                    ActionType::Tool {
                        tool_name: label,
                        arguments: Some(args),
                        result: None,
                    }
                } else {
                    ActionType::Other {
                        description: format!("Tool: {}", name),
                    }
                }
            }
        }
    }

    /// Generate concise, readable content for tool usage.
    fn generate_concise_content(
        tool_data: &ClaudeToolData,
        action_type: &ActionType,
        worktree_path: &str,
    ) -> String {
        match action_type {
            ActionType::FileRead { path } => format!("`{path}`"),
            ActionType::FileEdit { path, .. } => format!("`{path}`"),
            ActionType::CommandRun { command, .. } => format!("`{command}`"),
            ActionType::Search { query } => format!("`{query}`"),
            ActionType::WebFetch { url } => format!("`{url}`"),
            ActionType::TaskCreate { description } => {
                if description.is_empty() {
                    "Task".to_string()
                } else {
                    format!("Task: `{description}`")
                }
            }
            ActionType::Tool { .. } => match tool_data {
                ClaudeToolData::NotebookEdit { notebook_path, .. } => {
                    format!("`{}`", make_path_relative(notebook_path, worktree_path))
                }
                ClaudeToolData::AskUserQuestion { questions } => questions
                    .first()
                    .map(|q| q.header.clone())
                    .unwrap_or_else(|| "Question".to_string()),
                ClaudeToolData::Unknown { .. } => {
                    let name = tool_data.name();
                    if name.starts_with("mcp__") {
                        let parts: Vec<&str> = name.split("__").collect();
                        if parts.len() >= 3 {
                            return format!("mcp:{}:{}", parts[1], parts[2]);
                        }
                    }
                    name.to_string()
                }
                _ => tool_data.name().to_string(),
            },
            ActionType::PlanPresentation { plan } => plan.clone(),
            ActionType::TodoManagement { .. } => "TODO list updated".to_string(),
            ActionType::Other { description: _ } | ActionType::Unknown => match tool_data {
                ClaudeToolData::LS { path } => {
                    let relative_path = make_path_relative(path, worktree_path);
                    if relative_path.is_empty() {
                        "List directory".to_string()
                    } else {
                        format!("List directory: `{relative_path}`")
                    }
                }
                ClaudeToolData::Glob { pattern, path, .. } => {
                    if let Some(search_path) = path {
                        format!(
                            "Find files: `{}` in `{}`",
                            pattern,
                            make_path_relative(search_path, worktree_path)
                        )
                    } else {
                        format!("Find files: `{pattern}`")
                    }
                }
                _ => tool_data.name().to_string(),
            },
        }
    }

    /// Convert Claude JSON to normalized patches.
    fn normalize_entries(
        &mut self,
        claude_json: &ClaudeJson,
        worktree_path: &str,
        entry_index_provider: &EntryIndexProvider,
    ) -> Vec<Patch> {
        let mut patches = Vec::new();

        match claude_json {
            ClaudeJson::System {
                subtype,
                model,
                api_key_source,
                ..
            } => {
                // Init resolves CLI aliases. Display the actual model even if
                // the run fails before the first assistant message arrives.
                if subtype.as_deref() == Some("init")
                    && let Some(patch) =
                        self.extract_model_name(model.as_deref(), entry_index_provider)
                {
                    patches.push(patch);
                }
                // System events (`init`, `status`, `thinking_tokens`, …) are
                // Claude Code protocol/status signals, not user-facing
                // conversation content. We suppress their raw status text:
                // surfacing it leaks every new subtype Claude Code adds
                // into the UI as a bare "System: <subtype>" line.
                //
                // Resolved model metadata above and the billing warning below
                // are explicit annotations, rather than raw status text. An
                // ANTHROPIC_API_KEY on the init event means usage is billed
                // pay-as-you-go instead of via the Claude subscription, which
                // the user must see.
                if let Some("ANTHROPIC_API_KEY") = api_key_source.as_deref() {
                    warn!("ANTHROPIC_API_KEY env variable detected");
                    let warning = NormalizedEntry {
                        timestamp: None,
                        entry_type: NormalizedEntryType::ErrorMessage {
                            error_type: NormalizedEntryError::Other,
                        },
                        content: "Claude Code + ANTHROPIC_API_KEY detected. Usage will be billed via Anthropic pay-as-you-go instead of your Claude subscription.".to_string(),
                        metadata: None,
                    };
                    let idx = entry_index_provider.next();
                    patches.push(ConversationPatch::add_normalized_entry(idx, warning));
                }
            }
            ClaudeJson::Assistant { message, .. } => {
                if let Some(patch) =
                    self.extract_model_name(message.model.as_deref(), entry_index_provider)
                {
                    patches.push(patch);
                }

                let mut streaming_message_state = message
                    .id
                    .as_ref()
                    .and_then(|id| self.streaming_messages.remove(id));

                for (content_index, item) in message.content.iter().enumerate() {
                    let entry_index = streaming_message_state
                        .as_mut()
                        .and_then(|state| state.content_entry_index(content_index));

                    match item {
                        ClaudeContentItem::ToolUse { id, tool_data } => {
                            let tool_name = tool_data.name().to_string();
                            let action_type = Self::extract_action_type(tool_data, worktree_path);
                            let content_text = Self::generate_concise_content(
                                tool_data,
                                &action_type,
                                worktree_path,
                            );

                            let mut metadata = serde_json::to_value(item).unwrap_or(Value::Null);
                            if let Some(obj) = metadata.as_object_mut() {
                                obj.insert("tool_call_id".to_string(), Value::String(id.clone()));
                            }

                            let entry = NormalizedEntry {
                                timestamp: None,
                                entry_type: NormalizedEntryType::ToolUse {
                                    tool_name: tool_name.clone(),
                                    action_type: Box::new(action_type),
                                    status: ToolStatus::Created,
                                },
                                content: content_text.clone(),
                                metadata: Some(metadata),
                            };

                            let is_new = entry_index.is_none();
                            let id_num = entry_index.unwrap_or_else(|| entry_index_provider.next());

                            self.tool_map.insert(
                                id.clone(),
                                ClaudeToolCallInfo {
                                    entry_index: id_num,
                                    tool_name: tool_name.clone(),
                                    tool_data: tool_data.clone(),
                                    content: content_text,
                                },
                            );

                            let patch = if is_new {
                                ConversationPatch::add_normalized_entry(id_num, entry)
                            } else {
                                ConversationPatch::replace(id_num, entry)
                            };
                            patches.push(patch);
                        }
                        ClaudeContentItem::Text { .. }
                        | ClaudeContentItem::Thinking { .. }
                        | ClaudeContentItem::Unknown { .. } => {
                            if let Some(entry) = Self::content_item_to_normalized_entry(
                                item,
                                &message.role,
                                worktree_path,
                            ) {
                                let is_new = entry_index.is_none();
                                let idx =
                                    entry_index.unwrap_or_else(|| entry_index_provider.next());
                                let patch = if is_new {
                                    ConversationPatch::add_normalized_entry(idx, entry)
                                } else {
                                    ConversationPatch::replace(idx, entry)
                                };
                                patches.push(patch);
                            }
                        }
                        ClaudeContentItem::ToolResult { .. } => {}
                    }
                }
            }
            ClaudeJson::User {
                message,
                tool_use_result,
                ..
            } => {
                if matches!(self.strategy, HistoryStrategy::AmpResume)
                    && message
                        .content
                        .iter()
                        .any(|c| matches!(c, ClaudeContentItem::Text { .. }))
                {
                    let cur = entry_index_provider.current();
                    if cur > 0 {
                        for _ in 0..cur {
                            patches.push(ConversationPatch::remove_by_key(0.to_string()));
                        }
                        entry_index_provider.reset();
                        self.tool_map.clear();
                    }

                    for item in &message.content {
                        if let ClaudeContentItem::Text { text } = item {
                            let entry = NormalizedEntry {
                                timestamp: None,
                                entry_type: NormalizedEntryType::UserMessage,
                                content: text.clone(),
                                metadata: Some(serde_json::to_value(item).unwrap_or(Value::Null)),
                            };
                            let id = entry_index_provider.next();
                            patches.push(ConversationPatch::add_normalized_entry(id, entry));
                        }
                    }
                }

                for item in &message.content {
                    if let ClaudeContentItem::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } = item
                        && let Some(info) = self.tool_map.get(tool_use_id).cloned()
                    {
                        // The concise content is display markup (the command
                        // wrapped in backticks). Re-read the invocation from
                        // the recorded tool input so the replacement entry
                        // still carries a runnable command line.
                        let command_invocation = match &info.tool_data {
                            ClaudeToolData::Bash {
                                command,
                                description,
                            } => Some((command.clone(), description.clone())),
                            _ => None,
                        };

                        if let Some((command, description)) = command_invocation {
                            let content_str = if let Some(s) = content.as_str() {
                                s.to_string()
                            } else {
                                content.to_string()
                            };

                            let result = if let Ok(result) =
                                serde_json::from_str::<AmpBashResult>(&content_str)
                            {
                                Some(CommandRunResult::new(
                                    Some(CommandExitStatus::ExitCode {
                                        code: result.exit_code,
                                    }),
                                    Some(result.output),
                                ))
                            } else if let Ok(result) =
                                serde_json::from_str::<GrokShellResult>(&content_str)
                            {
                                Some(CommandRunResult::new(
                                    Some(CommandExitStatus::ExitCode {
                                        code: result.exit_code,
                                    }),
                                    Some(result.output()),
                                ))
                            } else {
                                Some(CommandRunResult::new(
                                    is_error.map(|is_err| CommandExitStatus::Success {
                                        success: !is_err,
                                    }),
                                    Some(content_str),
                                ))
                            };

                            let status = if is_error.unwrap_or(false) {
                                ToolStatus::Failed
                            } else {
                                ToolStatus::Success
                            };

                            let entry = NormalizedEntry {
                                timestamp: None,
                                entry_type: NormalizedEntryType::ToolUse {
                                    tool_name: info.tool_name.clone(),
                                    action_type: Box::new(ActionType::CommandRun {
                                        command,
                                        description,
                                        result,
                                    }),
                                    status,
                                },
                                content: info.content.clone(),
                                metadata: None,
                            };
                            patches.push(ConversationPatch::replace(info.entry_index, entry));
                        } else if matches!(
                            info.tool_data,
                            ClaudeToolData::Read { .. }
                                | ClaudeToolData::Edit { .. }
                                | ClaudeToolData::MultiEdit { .. }
                                | ClaudeToolData::Write { .. }
                        ) {
                            let status = if is_error.unwrap_or(false) {
                                ToolStatus::Failed
                            } else {
                                ToolStatus::Success
                            };

                            let entry = NormalizedEntry {
                                timestamp: None,
                                entry_type: NormalizedEntryType::ToolUse {
                                    tool_name: info.tool_name.clone(),
                                    action_type: Box::new(Self::extract_action_type(
                                        &info.tool_data,
                                        worktree_path,
                                    )),
                                    status,
                                },
                                content: info.content.clone(),
                                metadata: None,
                            };
                            patches.push(ConversationPatch::replace(info.entry_index, entry));
                        } else if matches!(info.tool_data, ClaudeToolData::AskUserQuestion { .. }) {
                            // Structured answers are kept for question history cards.
                            let failed = is_error.unwrap_or(false);
                            let result = match tool_use_result {
                                Some(structured) if !failed => ToolResult {
                                    result_type: ToolResultValueType::Json,
                                    value: structured.clone(),
                                },
                                _ => {
                                    let (result_type, value) =
                                        Self::normalize_claude_tool_result_value(content);
                                    ToolResult { result_type, value }
                                }
                            };
                            let mut action_type =
                                Self::extract_action_type(&info.tool_data, worktree_path);
                            if let ActionType::Tool { result: slot, .. } = &mut action_type {
                                *slot = Some(result);
                            }
                            let entry = NormalizedEntry {
                                timestamp: None,
                                entry_type: NormalizedEntryType::ToolUse {
                                    tool_name: info.tool_name.clone(),
                                    action_type: Box::new(action_type),
                                    status: if failed {
                                        ToolStatus::Failed
                                    } else {
                                        ToolStatus::Success
                                    },
                                },
                                content: info.content.clone(),
                                metadata: None,
                            };
                            patches.push(ConversationPatch::replace(info.entry_index, entry));
                        } else if matches!(
                            info.tool_data,
                            ClaudeToolData::Unknown { .. } | ClaudeToolData::NotebookEdit { .. }
                        ) {
                            let (res_type, res_value) =
                                Self::normalize_claude_tool_result_value(content);

                            let args_to_show = serde_json::to_value(&info.tool_data)
                                .ok()
                                .and_then(|v| serde_json::from_value::<ClaudeToolWithInput>(v).ok())
                                .map(|w| w.input)
                                .unwrap_or(Value::Null);

                            let tool_name = info.tool_data.name().to_string();
                            let label = if tool_name.starts_with("mcp__") {
                                let parts: Vec<&str> = tool_name.split("__").collect();
                                if parts.len() >= 3 {
                                    format!("mcp:{}:{}", parts[1], parts[2])
                                } else {
                                    tool_name.clone()
                                }
                            } else {
                                tool_name.clone()
                            };

                            let status = if is_error.unwrap_or(false) {
                                ToolStatus::Failed
                            } else {
                                ToolStatus::Success
                            };

                            let entry = NormalizedEntry {
                                timestamp: None,
                                entry_type: NormalizedEntryType::ToolUse {
                                    tool_name: label.clone(),
                                    action_type: Box::new(ActionType::Tool {
                                        tool_name: label,
                                        arguments: Some(args_to_show),
                                        result: Some(ToolResult {
                                            result_type: res_type,
                                            value: res_value,
                                        }),
                                    }),
                                    status,
                                },
                                content: info.content.clone(),
                                metadata: None,
                            };
                            patches.push(ConversationPatch::replace(info.entry_index, entry));
                        }
                    }
                }
            }
            ClaudeJson::ToolUse { tool_data, .. } => {
                let tool_name = tool_data.name();
                let action_type = Self::extract_action_type(tool_data, worktree_path);
                let content =
                    Self::generate_concise_content(tool_data, &action_type, worktree_path);

                let entry = NormalizedEntry {
                    timestamp: None,
                    entry_type: NormalizedEntryType::ToolUse {
                        tool_name: tool_name.to_string(),
                        action_type: Box::new(action_type),
                        status: ToolStatus::Created,
                    },
                    content,
                    metadata: Some(serde_json::to_value(claude_json).unwrap_or(Value::Null)),
                };
                let idx = entry_index_provider.next();
                patches.push(ConversationPatch::add_normalized_entry(idx, entry));
            }
            ClaudeJson::ToolResult { .. } => {}
            ClaudeJson::StreamEvent { event, .. } => match event {
                ClaudeStreamEvent::MessageStart { message } => {
                    if message.role == "assistant" {
                        if let Some(patch) =
                            self.extract_model_name(message.model.as_deref(), entry_index_provider)
                        {
                            patches.push(patch);
                        }

                        if let Some(message_id) = message.id.clone() {
                            self.streaming_messages.insert(
                                message_id.clone(),
                                StreamingMessageState::new(message.role.clone()),
                            );
                            self.streaming_message_id = Some(message_id);
                        } else {
                            self.streaming_message_id = None;
                        }
                    } else {
                        self.streaming_message_id = None;
                    }
                }
                ClaudeStreamEvent::ContentBlockStart {
                    index,
                    content_block,
                } => {
                    if let Some(state) = self
                        .streaming_message_id
                        .as_ref()
                        .and_then(|id| self.streaming_messages.get_mut(id))
                    {
                        state.content_block_start(*index, content_block.clone());
                    }
                }
                ClaudeStreamEvent::ContentBlockDelta { index, delta } => {
                    if let Some(state) = self
                        .streaming_message_id
                        .as_ref()
                        .and_then(|id| self.streaming_messages.get_mut(id))
                        && let Some(patch) = state.apply_content_block_delta(
                            *index,
                            delta,
                            worktree_path,
                            entry_index_provider,
                        )
                    {
                        patches.push(patch);
                    }
                }
                ClaudeStreamEvent::ContentBlockStop { .. } => {}
                ClaudeStreamEvent::MessageDelta { .. } => {}
                // The streamed entry indices stay until the complete
                // `assistant` message claims them: Claude Code sends it before
                // `message_stop`, Grok after.
                ClaudeStreamEvent::MessageStop => self.streaming_message_id = None,
                ClaudeStreamEvent::Unknown => {}
            },
            ClaudeJson::Result {
                is_error,
                subtype,
                error,
                errors,
                ..
            } => {
                // The turn is over: a message interrupted before its complete
                // line will never get one.
                self.streaming_messages.clear();
                self.streaming_message_id = None;
                if is_error.unwrap_or(false) {
                    // A malformed-tool-call abort or a server-side API-error
                    // abort each carry a clean, user-facing explanation and a
                    // dedicated error type the UI renders with a retry button;
                    // every other error shows the CLI's own explanation, or
                    // the raw result JSON so nothing is silently swallowed.
                    let (error_type, content) =
                        if subtype.as_deref() == Some(MALFORMED_TOOL_CALL_SUBTYPE) {
                            (
                                NormalizedEntryError::MalformedToolCall,
                                error
                                    .clone()
                                    .unwrap_or_else(|| MALFORMED_TOOL_CALL_MESSAGE.to_string()),
                            )
                        } else if subtype.as_deref() == Some(API_ERROR_SUBTYPE) {
                            (
                                NormalizedEntryError::ApiError,
                                error
                                    .clone()
                                    .unwrap_or_else(|| API_ERROR_MESSAGE.to_string()),
                            )
                        } else if let Some(message) = error
                            .clone()
                            .or_else(|| (!errors.is_empty()).then(|| errors.join("\n")))
                        {
                            (NormalizedEntryError::Other, message)
                        } else {
                            (
                                NormalizedEntryError::Other,
                                serde_json::to_string(claude_json)
                                    .unwrap_or_else(|_| "error".to_string()),
                            )
                        };
                    let entry = NormalizedEntry {
                        timestamp: None,
                        entry_type: NormalizedEntryType::ErrorMessage { error_type },
                        content,
                        metadata: Some(serde_json::to_value(claude_json).unwrap_or(Value::Null)),
                    };
                    let idx = entry_index_provider.next();
                    patches.push(ConversationPatch::add_normalized_entry(idx, entry));
                }
            }
            ClaudeJson::RateLimitEvent { .. } => {}
            // Heartbeats for an in-flight tool call: the tool entry is already
            // rendered, so they add nothing to the conversation.
            ClaudeJson::ToolProgress { .. } => {}
            ClaudeJson::ApprovalResponse {
                tool_name,
                approval_status,
                ..
            } => {
                let entry_opt = match approval_status {
                    ApprovalStatus::Pending | ApprovalStatus::Approved => None,
                    ApprovalStatus::Denied { reason } => Some(NormalizedEntry {
                        timestamp: None,
                        entry_type: NormalizedEntryType::UserFeedback {
                            denied_tool: tool_name.clone(),
                        },
                        content: reason
                            .as_ref()
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "User denied this tool use request".to_string()),
                        metadata: None,
                    }),
                    ApprovalStatus::TimedOut => Some(NormalizedEntry {
                        timestamp: None,
                        entry_type: NormalizedEntryType::ErrorMessage {
                            error_type: NormalizedEntryError::Other,
                        },
                        content: format!("Approval timed out for tool {tool_name}"),
                        metadata: None,
                    }),
                };

                if let Some(entry) = entry_opt {
                    let idx = entry_index_provider.next();
                    patches.push(ConversationPatch::add_normalized_entry(idx, entry));
                }
            }
            // Claude Code keeps adding out-of-band protocol messages
            // (`command_lifecycle`, …). Like system subtypes they are not
            // conversation content, so they go to the log, never the UI.
            ClaudeJson::Unknown { data } => {
                debug!(
                    "Ignoring unrecognized Claude message: {}",
                    serde_json::to_value(data).unwrap_or_default()
                );
            }
        }

        patches
    }

    fn extract_model_name(
        &mut self,
        model: Option<&str>,
        entry_index_provider: &EntryIndexProvider,
    ) -> Option<Patch> {
        if self.model_name.is_none()
            && let Some(model) = model.filter(|model| !model.trim().is_empty())
        {
            self.model_name = Some(model.to_owned());
            let display_name = format_model_display_name(model);
            let entry = NormalizedEntry {
                timestamp: None,
                entry_type: NormalizedEntryType::SystemMessage,
                content: format!("Run with {display_name}"),
                metadata: None,
            };
            let id = entry_index_provider.next();
            return Some(ConversationPatch::add_normalized_entry(id, entry));
        }
        None
    }
}

/// Formats a raw model ID into a human-readable display name.
/// Examples:
///   "claude-fable-5-1" -> "Fable 5.1"
///   "claude-opus-4-8" -> "Opus 4.8"
///   "claude-sonnet-5" -> "Sonnet 5"
///   "claude-3-5-sonnet-20241022" -> "Sonnet 3.5"
///   "claude-3-opus-20240229" -> "Opus 3"
fn format_model_display_name(model_id: &str) -> String {
    let lower = model_id.to_lowercase();

    let family = if lower.contains("opus") {
        "Opus"
    } else if lower.contains("sonnet") {
        "Sonnet"
    } else if lower.contains("haiku") {
        "Haiku"
    } else if lower.contains("fable") {
        "Fable"
    } else {
        return model_id.to_string();
    };

    let version = extract_version_from_model_id(&lower);

    match version {
        Some(v) => format!("{family} {v}"),
        None => family.to_string(),
    }
}

fn extract_version_from_model_id(model_id: &str) -> Option<String> {
    let base = model_id.split(['[', ':']).next().unwrap_or(model_id);
    let base = base.rsplit('/').next().unwrap_or(base);
    let cleaned = base
        .replace("claude-", "")
        .replace("-opus", " ")
        .replace("-sonnet", " ")
        .replace("-haiku", " ")
        .replace("-fable", " ")
        .replace("opus-", " ")
        .replace("sonnet-", " ")
        .replace("haiku-", " ")
        .replace("fable-", " ");

    let parts: Vec<&str> = cleaned
        .split_whitespace()
        .next()?
        .split(['-', '.'])
        .collect();

    for (i, part) in parts.iter().enumerate() {
        if let Ok(major) = part.parse::<u32>() {
            // Treat the next segment as a minor version only when it looks like
            // one (1-2 digits, e.g. "4-8" -> "4.8"), not a YYYYMMDD date
            // snapshot on a single-major id (e.g. "opus-5-20260724" -> "5").
            if let Some(next) = parts.get(i + 1)
                && next.len() <= 2
                && let Ok(minor) = next.parse::<u32>()
            {
                return Some(format!("{major}.{minor}"));
            }
            return Some(format!("{major}"));
        }
    }
    None
}

struct StreamingMessageState {
    role: String,
    contents: HashMap<usize, StreamingContentState>,
}

impl StreamingMessageState {
    fn new(role: String) -> Self {
        Self {
            role,
            contents: HashMap::new(),
        }
    }

    fn content_block_start(&mut self, index: usize, content_block: ClaudeContentItem) {
        if let Some(state) = StreamingContentState::from_content_block(content_block) {
            self.contents.insert(index, state);
        }
    }

    fn apply_content_block_delta(
        &mut self,
        index: usize,
        delta: &ClaudeContentBlockDelta,
        worktree_path: &str,
        entry_index_provider: &EntryIndexProvider,
    ) -> Option<Patch> {
        if let std::collections::hash_map::Entry::Vacant(e) = self.contents.entry(index) {
            let new_state = StreamingContentState::from_delta(delta)?;
            e.insert(new_state);
        }

        let entry_state = self.contents.get_mut(&index)?;
        entry_state.apply_content_delta(delta);

        let content_item = entry_state.to_content_item();
        let entry = ClaudeLogProcessor::content_item_to_normalized_entry(
            &content_item,
            &self.role,
            worktree_path,
        )?;

        if let Some(existing_index) = entry_state.entry_index {
            Some(ConversationPatch::replace(existing_index, entry))
        } else {
            let entry_index = entry_index_provider.next();
            entry_state.entry_index = Some(entry_index);
            Some(ConversationPatch::add_normalized_entry(entry_index, entry))
        }
    }

    fn content_entry_index(&self, content_index: usize) -> Option<usize> {
        self.contents
            .get(&content_index)
            .and_then(|s| s.entry_index)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamingContentKind {
    Text,
    Thinking,
}

struct StreamingContentState {
    kind: StreamingContentKind,
    buffer: String,
    entry_index: Option<usize>,
}

impl StreamingContentState {
    fn from_content_block(content_block: ClaudeContentItem) -> Option<Self> {
        match content_block {
            ClaudeContentItem::Text { text } => Some(Self {
                kind: StreamingContentKind::Text,
                buffer: text,
                entry_index: None,
            }),
            ClaudeContentItem::Thinking { thinking } => Some(Self {
                kind: StreamingContentKind::Thinking,
                buffer: thinking,
                entry_index: None,
            }),
            _ => None,
        }
    }

    fn from_delta(delta: &ClaudeContentBlockDelta) -> Option<Self> {
        match delta {
            ClaudeContentBlockDelta::TextDelta { .. } => Some(Self {
                kind: StreamingContentKind::Text,
                buffer: String::new(),
                entry_index: None,
            }),
            ClaudeContentBlockDelta::ThinkingDelta { .. } => Some(Self {
                kind: StreamingContentKind::Thinking,
                buffer: String::new(),
                entry_index: None,
            }),
            _ => None,
        }
    }

    fn apply_content_delta(&mut self, delta: &ClaudeContentBlockDelta) {
        match (self.kind, delta) {
            (StreamingContentKind::Text, ClaudeContentBlockDelta::TextDelta { text }) => {
                self.buffer.push_str(text);
            }
            (
                StreamingContentKind::Thinking,
                ClaudeContentBlockDelta::ThinkingDelta { thinking },
            ) => {
                self.buffer.push_str(thinking);
            }
            _ => {
                warn!(
                    "Mismatched content types: delta {:?}, kind {:?}",
                    delta, self.kind
                );
            }
        }
    }

    fn to_content_item(&self) -> ClaudeContentItem {
        match self.kind {
            StreamingContentKind::Text => ClaudeContentItem::Text {
                text: self.buffer.clone(),
            },
            StreamingContentKind::Thinking => ClaudeContentItem::Thinking {
                thinking: self.buffer.clone(),
            },
        }
    }
}

fn make_path_relative(path: &str, worktree_path: &str) -> String {
    let path_obj = normalize_macos_private_alias(Path::new(path));
    let worktree_obj = normalize_macos_private_alias(Path::new(worktree_path));

    if path_obj.is_relative() {
        return path.to_string();
    }

    if let Ok(relative_path) = path_obj.strip_prefix(&worktree_obj) {
        let result = relative_path.to_string_lossy().to_string();
        return if result.is_empty() {
            ".".to_string()
        } else {
            result
        };
    }

    if !path_obj.exists() || !worktree_obj.exists() {
        return path.to_string();
    }

    let canonical_path = std::fs::canonicalize(&path_obj);
    let canonical_worktree = std::fs::canonicalize(&worktree_obj);

    match (canonical_path, canonical_worktree) {
        (Ok(canon_path), Ok(canon_worktree)) => {
            if let Ok(relative_path) = canon_path.strip_prefix(&canon_worktree) {
                let result = relative_path.to_string_lossy().to_string();
                if result.is_empty() {
                    ".".to_string()
                } else {
                    result
                }
            } else {
                path.to_string()
            }
        }
        _ => path.to_string(),
    }
}

fn normalize_macos_private_alias<P: AsRef<Path>>(p: P) -> PathBuf {
    let path = p.as_ref();
    if cfg!(target_os = "macos")
        && let Some(s) = path.to_str()
    {
        if s == "/private/var" {
            return PathBuf::from("/var");
        }
        if let Some(rest) = s.strip_prefix("/private/var/") {
            return PathBuf::from(format!("/var/{rest}"));
        }
        if s == "/private/tmp" {
            return PathBuf::from("/tmp");
        }
        if let Some(rest) = s.strip_prefix("/private/tmp/") {
            return PathBuf::from(format!("/tmp/{rest}"));
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use log_types::extract_normalized_entry_from_patch;

    fn patches_to_entries(patches: &[Patch]) -> Vec<NormalizedEntry> {
        patches
            .iter()
            .filter_map(extract_normalized_entry_from_patch)
            .map(|(_, e)| e)
            .collect()
    }

    #[test]
    fn alias_resolution_uses_init_before_any_assistant_output_and_deduplicates() {
        for (id, name) in [
            ("claude-fable-5-1", "Fable 5.1"),
            ("claude-fable-5-2", "Fable 5.2"),
        ] {
            let mut processor = ClaudeLogProcessor::new();
            let provider = EntryIndexProvider::new();
            let init: ClaudeJson = serde_json::from_value(serde_json::json!({
                "type":"system", "subtype":"init", "session_id":"s", "model":id
            }))
            .unwrap();
            let entries =
                patches_to_entries(&processor.normalize_entries(&init, "/tmp", &provider));
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].entry_type, NormalizedEntryType::SystemMessage);
            assert_eq!(entries[0].content, format!("Run with {name}"));
            assert!(
                processor
                    .normalize_entries(&init, "/tmp", &provider)
                    .is_empty()
            );
            let assistant: ClaudeJson = serde_json::from_value(serde_json::json!({
                "type":"assistant", "message":{"role":"assistant","model":id,"content":[]}
            }))
            .unwrap();
            assert!(
                processor
                    .normalize_entries(&assistant, "/tmp", &provider)
                    .is_empty()
            );
        }
    }

    #[test]
    fn alias_resolution_replay_displays_the_init_model_without_assistant_output() {
        let logs = vec![LogEntry::Stdout(
            r#"{"type":"system","subtype":"init","session_id":"s","model":"claude-fable-5-2"}"#
                .into(),
        )];
        let replay = ClaudeLogProcessor::normalize_log_entries(&logs, "/tmp");
        let entries: Vec<_> = replay
            .iter()
            .filter_map(|entry| match entry {
                LogEntry::JsonPatch(patch) => {
                    let patch: Patch = serde_json::from_value(patch.clone()).unwrap();
                    log_types::extract_normalized_entry_from_patch(&patch).map(|(_, e)| e)
                }
                _ => None,
            })
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].content, "Run with Fable 5.2");
    }

    fn ask_user_question_entries(result_line: &str) -> Vec<NormalizedEntry> {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let call: ClaudeJson = serde_json::from_str(
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"toolu_q","name":"AskUserQuestion","input":{"questions":[{"question":"Which name?","header":"Name","options":[{"label":"todo.md","description":""},{"label":"notes.md","description":""}],"multiSelect":false}]}}]}}"#,
        )
        .unwrap();
        let mut patches = processor.normalize_entries(&call, "/tmp", &provider);
        let answer: ClaudeJson = serde_json::from_str(result_line).unwrap();
        patches.extend(processor.normalize_entries(&answer, "/tmp", &provider));
        patches_to_entries(&patches)
    }

    fn tool_entry(entries: &[NormalizedEntry]) -> (&ActionType, &ToolStatus) {
        match &entries.last().expect("an entry").entry_type {
            NormalizedEntryType::ToolUse {
                action_type,
                status,
                ..
            } => (action_type, status),
            other => panic!("not a tool entry: {other:?}"),
        }
    }

    #[test]
    fn answered_question_carries_the_structured_answers() {
        let entries = ask_user_question_entries(
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_q","content":"Your questions have been answered"}]},"tool_use_result":{"questions":[],"answers":{"Which name?":"todo.md"}}}"#,
        );
        let (action, status) = tool_entry(&entries);
        assert_eq!(*status, ToolStatus::Success);
        let ActionType::Tool {
            tool_name,
            result: Some(result),
            ..
        } = action
        else {
            panic!("question entry without a result: {action:?}")
        };
        assert_eq!(tool_name, "AskUserQuestion");
        assert_eq!(result.result_type, ToolResultValueType::Json);
        assert_eq!(result.value["answers"]["Which name?"], "todo.md");
    }

    #[test]
    fn refused_question_is_a_failed_entry_with_the_message() {
        let entries = ask_user_question_entries(
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_q","content":"User skipped questions - proceed with defaults","is_error":true}]}}"#,
        );
        let (action, status) = tool_entry(&entries);
        assert_eq!(*status, ToolStatus::Failed);
        let ActionType::Tool {
            result: Some(result),
            ..
        } = action
        else {
            panic!("question entry without a result: {action:?}")
        };
        assert_eq!(
            result.value,
            Value::String("User skipped questions - proceed with defaults".to_string())
        );
    }

    #[test]
    fn test_normalize_system_init() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson =
            serde_json::from_str(r#"{"type":"system","subtype":"init","session_id":"abc123"}"#)
                .unwrap();
        let patches = processor.normalize_entries(&json, "/tmp", &provider);
        assert!(patches.is_empty());
    }

    #[test]
    fn malformed_tool_call_result_renders_retryable_error() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"type":"result","subtype":"malformed_tool_call","is_error":true,"error":"boom"}"#,
        )
        .unwrap();
        let entries = patches_to_entries(&processor.normalize_entries(&json, "/tmp", &provider));
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].entry_type,
            NormalizedEntryType::ErrorMessage {
                error_type: NormalizedEntryError::MalformedToolCall,
            }
        );
        assert_eq!(entries[0].content, "boom");
    }

    /// A CLI that stops before its first turn (Grok when signed out) puts the
    /// reason in `errors`; that text is what the person needs to read.
    #[test]
    fn failed_result_shows_the_cli_reported_errors() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"duration_ms":0,"result":null,"num_turns":0,"session_id":"","errors":["Not signed in. To authenticate without a browser, run:\n  grok login --device-code"]}"#,
        )
        .unwrap();
        let entries = patches_to_entries(&processor.normalize_entries(&json, "/tmp", &provider));
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].entry_type,
            NormalizedEntryType::ErrorMessage {
                error_type: NormalizedEntryError::Other,
            }
        );
        assert_eq!(
            entries[0].content,
            "Not signed in. To authenticate without a browser, run:\n  grok login --device-code"
        );
    }

    #[test]
    fn malformed_tool_call_result_falls_back_to_default_message() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"type":"result","subtype":"malformed_tool_call","is_error":true}"#,
        )
        .unwrap();
        let entries = patches_to_entries(&processor.normalize_entries(&json, "/tmp", &provider));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].content, MALFORMED_TOOL_CALL_MESSAGE);
    }

    #[test]
    fn api_error_result_renders_retryable_error() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"type":"result","subtype":"api_error","is_error":true,"error":"API Error: Server is temporarily limiting requests (not your usage limit) · Rate limited"}"#,
        )
        .unwrap();
        let entries = patches_to_entries(&processor.normalize_entries(&json, "/tmp", &provider));
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].entry_type,
            NormalizedEntryType::ErrorMessage {
                error_type: NormalizedEntryError::ApiError,
            }
        );
        assert_eq!(
            entries[0].content,
            "API Error: Server is temporarily limiting requests (not your usage limit) · Rate limited"
        );
    }

    #[test]
    fn api_error_result_falls_back_to_default_message() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson =
            serde_json::from_str(r#"{"type":"result","subtype":"api_error","is_error":true}"#)
                .unwrap();
        let entries = patches_to_entries(&processor.normalize_entries(&json, "/tmp", &provider));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].content, API_ERROR_MESSAGE);
    }

    #[test]
    fn generic_error_result_uses_other_error_type() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"error":"died"}"#,
        )
        .unwrap();
        let entries = patches_to_entries(&processor.normalize_entries(&json, "/tmp", &provider));
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].entry_type,
            NormalizedEntryType::ErrorMessage {
                error_type: NormalizedEntryError::Other,
            }
        );
        assert_eq!(entries[0].content, "died");
    }

    #[test]
    fn unexplained_error_result_keeps_the_raw_result() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"type":"result","subtype":"error_during_execution","is_error":true}"#,
        )
        .unwrap();
        let entries = patches_to_entries(&processor.normalize_entries(&json, "/tmp", &provider));
        assert_eq!(entries.len(), 1);
        assert!(
            entries[0].content.contains("error_during_execution"),
            "{}",
            entries[0].content
        );
    }

    #[test]
    fn test_normalize_system_status_is_suppressed() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson =
            serde_json::from_str(r#"{"type":"system","subtype":"status","session_id":"abc123"}"#)
                .unwrap();
        let patches = processor.normalize_entries(&json, "/tmp", &provider);
        assert!(
            patches.is_empty(),
            "System: status should be suppressed, got {patches:?}"
        );
    }

    #[test]
    fn test_normalize_system_unknown_subtype_is_suppressed() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"type":"system","subtype":"permissions","session_id":"abc123"}"#,
        )
        .unwrap();
        let patches = processor.normalize_entries(&json, "/tmp", &provider);
        assert!(
            patches.is_empty(),
            "system subtypes carry no user-facing content, got {patches:?}"
        );
    }

    #[test]
    fn test_normalize_system_thinking_tokens_is_suppressed() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"type":"system","subtype":"thinking_tokens","session_id":"abc123"}"#,
        )
        .unwrap();
        let patches = processor.normalize_entries(&json, "/tmp", &provider);
        assert!(
            patches.is_empty(),
            "System: thinking_tokens must never reach the UI, got {patches:?}"
        );
    }

    #[test]
    fn test_normalize_system_api_key_source_emits_billing_warning() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"type":"system","subtype":"init","session_id":"abc123","apiKeySource":"ANTHROPIC_API_KEY"}"#,
        )
        .unwrap();
        let patches = processor.normalize_entries(&json, "/tmp", &provider);
        let entries = patches_to_entries(&patches);
        assert_eq!(entries.len(), 1);
        assert!(matches!(
            entries[0].entry_type,
            NormalizedEntryType::ErrorMessage { .. }
        ));
        assert!(entries[0].content.contains("ANTHROPIC_API_KEY"));
    }

    #[test]
    fn test_normalize_log_entries_suppresses_system_status_stderr() {
        let logs = vec![LogEntry::Stdout("System: status\n".to_string())];
        let out = ClaudeLogProcessor::normalize_log_entries(&logs, "/tmp");
        let json_patches: Vec<_> = out
            .iter()
            .filter(|e| matches!(e, LogEntry::JsonPatch(_)))
            .collect();
        assert!(
            json_patches.is_empty(),
            "non-JSON 'System: status' stderr must not emit a SystemMessage patch"
        );
    }

    #[test]
    fn test_normalize_log_entries_suppresses_synthetic_no_response() {
        let logs = vec![LogEntry::Stdout(
            r#"{"type":"assistant","session_id":"s-1","message":{"role":"assistant","model":"<synthetic>","content":[{"type":"text","text":"No response requested."}]}}"#
                .to_string()
                + "\n",
        )];
        let out = ClaudeLogProcessor::normalize_log_entries(&logs, "/tmp");
        assert!(
            out.iter()
                .any(|entry| matches!(entry, LogEntry::SessionId(id) if id == "s-1")),
            "session id should still be retained for follow-up"
        );
        assert!(
            !out.iter()
                .any(|entry| matches!(entry, LogEntry::JsonPatch(_))),
            "synthetic sentinel must not render as assistant output"
        );
    }

    #[test]
    fn test_normalize_assistant_text() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Hello!"}]}}"#,
        )
        .unwrap();
        let patches = processor.normalize_entries(&json, "/tmp", &provider);
        let entries = patches_to_entries(&patches);
        assert_eq!(entries.len(), 1);
        assert!(matches!(
            entries[0].entry_type,
            NormalizedEntryType::AssistantMessage
        ));
        assert_eq!(entries[0].content, "Hello!");
    }

    #[test]
    fn test_normalize_rate_limit_event_is_silent() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed"},"session_id":"abc123","uuid":"u1"}"#,
        )
        .unwrap();
        let patches = processor.normalize_entries(&json, "/tmp", &provider);
        assert!(patches.is_empty());
    }

    #[test]
    fn test_normalize_tool_progress_heartbeat_is_silent() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"elapsed_time_seconds":390,"heartbeat":true,"parent_tool_use_id":"toolu_01P2","session_id":"fb365ed8","tool_name":"Bash","tool_use_id":"toolu_01P2-heartbeat-12","type":"tool_progress","uuid":"b5215571"}"#,
        )
        .unwrap();
        assert!(matches!(json, ClaudeJson::ToolProgress { .. }));
        assert_eq!(json.session_id(), Some("fb365ed8"));
        let patches = processor.normalize_entries(&json, "/tmp", &provider);
        assert!(patches.is_empty());
    }

    #[test]
    fn test_normalize_unrecognized_message_type_is_silent() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"command_uuid":"c79a7fb2","session_id":"420cb3d7","state":"completed","type":"command_lifecycle","uuid":"4e8745ee"}"#,
        )
        .unwrap();
        assert!(matches!(json, ClaudeJson::Unknown { .. }));
        let patches = processor.normalize_entries(&json, "/tmp", &provider);
        assert!(
            patches.is_empty(),
            "unrecognized protocol messages must never reach the UI, got {patches:?}"
        );
    }

    #[test]
    fn test_normalize_tool_use() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls -la"}}]}}"#,
        )
        .unwrap();
        let patches = processor.normalize_entries(&json, "/tmp", &provider);
        let entries = patches_to_entries(&patches);
        assert_eq!(entries.len(), 1);
        if let NormalizedEntryType::ToolUse {
            tool_name, status, ..
        } = &entries[0].entry_type
        {
            assert_eq!(tool_name, "Bash");
            assert!(matches!(status, ToolStatus::Created));
        } else {
            panic!("Expected ToolUse entry type");
        }
    }

    #[test]
    fn grok_shell_tool_result_renders_exit_code_and_output() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let call: ClaudeJson = serde_json::from_str(
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"c1","name":"run_terminal_command","input":{"command":"ls","description":"List files"}}]}}"#,
        )
        .unwrap();
        let _ = processor.normalize_entries(&call, "/tmp", &provider);

        let content = r#"{\"type\":\"Bash\",\"output\":[104,10],\"output_for_prompt\":\"exit: 0\\nhello.txt\\n\",\"exit_code\":0,\"command\":\"ls\"}"#;
        let result: ClaudeJson = serde_json::from_str(&format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"c1","content":"{content}","is_error":false}}]}}}}"#
        ))
        .unwrap();
        let patches = processor.normalize_entries(&result, "/tmp", &provider);
        let entries = patches_to_entries(&patches);
        assert_eq!(entries.len(), 1);
        match &entries[0].entry_type {
            NormalizedEntryType::ToolUse {
                tool_name,
                action_type,
                status,
            } => {
                assert_eq!(tool_name, "Bash");
                assert_eq!(status, &ToolStatus::Success);
                let ActionType::CommandRun {
                    command,
                    result: Some(run),
                    ..
                } = action_type.as_ref()
                else {
                    panic!("expected a command run with a result: {action_type:?}");
                };
                assert_eq!(command, "ls");
                assert_eq!(
                    run.exit_status,
                    Some(CommandExitStatus::ExitCode { code: 0 })
                );
                assert_eq!(run.output.as_deref(), Some("hello.txt\n"));
            }
            other => panic!("unexpected entry: {other:?}"),
        }
    }

    #[test]
    fn grok_shell_result_keeps_a_bounded_marked_tail() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let call = serde_json::from_value(serde_json::json!({
            "type": "assistant", "message": {"role": "assistant", "content": [{
                "type": "tool_use", "id": "c1", "name": "run_terminal_command",
                "input": {"command": "ls"}
            }]}
        }))
        .unwrap();
        processor.normalize_entries(&call, "/tmp", &provider);
        let output = "x".repeat(log_types::COMMAND_OUTPUT_LIMIT * 3) + "tail";
        let content = serde_json::json!({
            "type": "Bash", "output": [], "output_for_prompt": format!("exit: 0\n{output}"),
            "exit_code": 0, "command": "ls"
        })
        .to_string();
        let result = serde_json::from_value(serde_json::json!({
            "type": "user", "message": {"role": "user", "content": [{
                "type": "tool_result", "tool_use_id": "c1", "content": content, "is_error": false
            }]}
        }))
        .unwrap();
        let entries = patches_to_entries(&processor.normalize_entries(&result, "/tmp", &provider));
        let NormalizedEntryType::ToolUse { action_type, .. } = &entries[0].entry_type else {
            panic!("expected tool use")
        };
        let ActionType::CommandRun {
            result: Some(result),
            ..
        } = action_type.as_ref()
        else {
            panic!("expected command result")
        };
        let output = result.output.as_deref().unwrap();
        assert!(output.starts_with(log_types::TRUNCATED_OUTPUT_MARKER));
        assert!(output.ends_with("tail"));
        assert!(
            output.len()
                <= log_types::COMMAND_OUTPUT_LIMIT + log_types::TRUNCATED_OUTPUT_MARKER.len() + 1
        );
    }

    #[test]
    fn smoke_edit_and_write_results_settle_the_original_diff_entry() {
        for (name, input) in [
            (
                "Edit",
                serde_json::json!({"file_path":"/tmp/project/main.rs","old_string":"old","new_string":"new"}),
            ),
            (
                "MultiEdit",
                serde_json::json!({"file_path":"/tmp/project/main.rs","edits":[{"old_string":"old","new_string":"new"}]}),
            ),
            (
                "Write",
                serde_json::json!({"file_path":"/tmp/project/main.rs","content":"new"}),
            ),
        ] {
            for is_error in [false, true] {
                let mut processor = ClaudeLogProcessor::new();
                let provider = EntryIndexProvider::new();
                let call: ClaudeJson = serde_json::from_value(serde_json::json!({
                    "type":"assistant", "message":{"role":"assistant","content":[{
                        "type":"tool_use","id":"edit-1","name":name,"input":input
                    }]}
                }))
                .unwrap();
                let initial = patches_to_entries(&processor.normalize_entries(
                    &call,
                    "/tmp/project",
                    &provider,
                ));
                assert!(
                    matches!(&initial[0].entry_type, NormalizedEntryType::ToolUse {
                    action_type, status: ToolStatus::Created, ..
                } if matches!(action_type.as_ref(), ActionType::FileEdit { .. }))
                );
                let result: ClaudeJson = serde_json::from_value(serde_json::json!({
                    "type":"user","message":{"role":"user","content":[{
                        "type":"tool_result","tool_use_id":"edit-1","content":"done","is_error":is_error
                    }]}
                })).unwrap();
                let patches = processor.normalize_entries(&result, "/tmp/project", &provider);
                let settled = patches_to_entries(&patches);
                assert_eq!(
                    settled.len(),
                    1,
                    "{name} result must replace the pending entry"
                );
                assert_eq!(settled[0].content, initial[0].content);
                let NormalizedEntryType::ToolUse {
                    action_type,
                    status,
                    ..
                } = &settled[0].entry_type
                else {
                    panic!("expected tool")
                };
                let NormalizedEntryType::ToolUse {
                    action_type: original,
                    ..
                } = &initial[0].entry_type
                else {
                    unreachable!()
                };
                assert_eq!(
                    serde_json::to_value(action_type).unwrap(),
                    serde_json::to_value(original).unwrap()
                );
                assert_eq!(
                    *status,
                    if is_error {
                        ToolStatus::Failed
                    } else {
                        ToolStatus::Success
                    }
                );
            }
        }
    }

    #[test]
    fn test_read_tool_result_keeps_concise_path() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let assistant_json: ClaudeJson = serde_json::from_str(
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"read-1","name":"Read","input":{"file_path":"/tmp/project/huge.pdf"}}]}}"#,
        )
        .unwrap();

        let initial_patches =
            processor.normalize_entries(&assistant_json, "/tmp/project", &provider);
        let initial_entries = patches_to_entries(&initial_patches);
        assert_eq!(initial_entries.len(), 1);
        assert_eq!(initial_entries[0].content, "`huge.pdf`");

        let tool_result_json: ClaudeJson = serde_json::from_str(
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"read-1","content":"very large pdf contents","is_error":false}]}}"#,
        )
        .unwrap();

        let result_patches =
            processor.normalize_entries(&tool_result_json, "/tmp/project", &provider);
        let result_entries = patches_to_entries(&result_patches);
        assert_eq!(result_entries.len(), 1);
        assert_eq!(result_entries[0].content, "`huge.pdf`");
        assert!(
            !result_entries[0]
                .content
                .contains("very large pdf contents")
        );
        assert!(matches!(
            result_entries[0].entry_type,
            NormalizedEntryType::ToolUse {
                status: ToolStatus::Success,
                ..
            }
        ));
    }

    #[test]
    fn test_normalize_thinking() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let json: ClaudeJson = serde_json::from_str(
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"Let me think..."}]}}"#,
        )
        .unwrap();
        let patches = processor.normalize_entries(&json, "/tmp", &provider);
        let entries = patches_to_entries(&patches);
        assert_eq!(entries.len(), 1);
        assert!(matches!(
            entries[0].entry_type,
            NormalizedEntryType::Thinking
        ));
        assert_eq!(entries[0].content, "Let me think...");
    }

    /// Grok sends the complete `assistant` message only after `message_stop`;
    /// Claude Code sends it before. Either order must update the entries the
    /// deltas already streamed instead of adding a second copy.
    #[test]
    fn final_message_after_message_stop_replaces_streamed_entries() {
        let mut processor = ClaudeLogProcessor::new();
        let provider = EntryIndexProvider::new();
        let lines = [
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_0","role":"assistant","model":"grok-4.7","content":[]}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Plan."}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"Done"}}}"#,
            r#"{"type":"stream_event","event":{"type":"content_block_stop","index":1}}"#,
            r#"{"type":"stream_event","event":{"type":"message_stop"}}"#,
            r#"{"type":"assistant","message":{"id":"msg_0","role":"assistant","model":"grok-4.7","content":[{"type":"thinking","thinking":"Plan.","signature":"s"},{"type":"text","text":"Done."}]}}"#,
            r#"{"type":"result","subtype":"success","is_error":false,"result":"Done."}"#,
        ];
        let mut entries: std::collections::BTreeMap<usize, NormalizedEntry> = Default::default();
        for line in lines {
            let json: ClaudeJson = serde_json::from_str(line).unwrap();
            for patch in processor.normalize_entries(&json, "/tmp", &provider) {
                if let Some((index, entry)) = extract_normalized_entry_from_patch(&patch) {
                    entries.insert(index, entry);
                }
            }
        }
        let shown: Vec<_> = entries
            .values()
            .filter(|e| {
                matches!(
                    e.entry_type,
                    NormalizedEntryType::Thinking | NormalizedEntryType::AssistantMessage
                )
            })
            .map(|e| e.content.as_str())
            .collect();
        assert_eq!(shown, ["Plan.", "Done."]);
        assert!(processor.streaming_messages.is_empty());
    }

    #[test]
    fn test_format_model_display_name() {
        assert_eq!(format_model_display_name("claude-fable-5-1"), "Fable 5.1");
        assert_eq!(format_model_display_name("claude-fable-5-2"), "Fable 5.2");
        assert_eq!(format_model_display_name("claude-fable-5"), "Fable 5");
        assert_eq!(format_model_display_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(format_model_display_name("claude-opus-5"), "Opus 5");
        assert_eq!(format_model_display_name("claude-sonnet-5"), "Sonnet 5");
        assert_eq!(format_model_display_name("claude-sonnet-5-5"), "Sonnet 5.5");
        assert_eq!(format_model_display_name("claude-haiku-5-5"), "Haiku 5.5");
        assert_eq!(format_model_display_name("claude-opus-5-5[1m]"), "Opus 5.5");
        assert_eq!(
            format_model_display_name("anthropic/claude-opus-5.5:batch"),
            "Opus 5.5"
        );
        assert_eq!(
            format_model_display_name("claude-haiku-5-5-20261101"),
            "Haiku 5.5"
        );
        assert_eq!(format_model_display_name("claude-opus-4-8"), "Opus 4.8");
        // Dated single-major snapshots: the YYYYMMDD suffix must not be read as
        // a minor version.
        assert_eq!(
            format_model_display_name("claude-opus-5-20260724"),
            "Opus 5"
        );
        assert_eq!(
            format_model_display_name("claude-opus-4-20250514"),
            "Opus 4"
        );
        assert_eq!(
            format_model_display_name("claude-opus-4-5-20251101"),
            "Opus 4.5"
        );
        assert_eq!(
            format_model_display_name("claude-sonnet-4-5-20251101"),
            "Sonnet 4.5"
        );

        assert_eq!(
            format_model_display_name("claude-3-5-sonnet-20241022"),
            "Sonnet 3.5"
        );
        assert_eq!(
            format_model_display_name("claude-3-5-haiku-20241022"),
            "Haiku 3.5"
        );

        assert_eq!(
            format_model_display_name("claude-3-opus-20240229"),
            "Opus 3"
        );
        assert_eq!(
            format_model_display_name("claude-3-sonnet-20240229"),
            "Sonnet 3"
        );

        assert_eq!(format_model_display_name("gpt-4-turbo"), "gpt-4-turbo");
    }
}
