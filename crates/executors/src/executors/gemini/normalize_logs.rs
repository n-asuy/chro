//! Normalize Gemini CLI `stream-json` output into chro conversation entries.
//!
//! Assistant text streams into one entry per message (replaced in place as
//! `delta` chunks arrive); a tool call ends the current message so the text
//! that follows it starts a fresh entry. Tool calls are rendered from
//! `tool_use` / `tool_result` pairs keyed by `tool_id`.

use std::{collections::HashMap, path::Path, sync::Arc};

use events::MsgStore;
use futures::StreamExt;
use json_patch::Patch;
use log_types::{
    ActionType, CommandExitStatus, CommandRunResult, ConversationPatch, EntryIndexProvider,
    FileChange, LogEntry, NormalizedEntry, NormalizedEntryError, NormalizedEntryType, ToolResult,
    ToolStatus, create_unified_diff, should_suppress_system_message,
};
use serde_json::Value;

use super::protocol::GeminiEvent;

/// A single emission from the line processor.
enum Emit {
    Patch(Patch),
    SessionId(String),
}

#[derive(Default)]
struct LogState {
    /// Entry index and accumulated text of the assistant message in progress.
    assistant: Option<(usize, String)>,
    tools: HashMap<String, ToolCallInfo>,
}

struct ToolCallInfo {
    entry_index: usize,
    tool_name: String,
    parameters: Value,
}

impl LogState {
    fn end_assistant(&mut self) {
        self.assistant = None;
    }
}

/// Stream-process the live message store into conversation patches.
pub fn normalize_logs(msg_store: Arc<MsgStore>, worktree_path: &Path) {
    let history = msg_store.history();
    let entry_index = EntryIndexProvider::start_from_history(&history);
    let worktree = worktree_path.to_string_lossy().into_owned();
    tokio::spawn(async move {
        let mut state = LogState::default();
        let mut stream = msg_store.history_plus_stream();

        while let Some(entry) = stream.next().await {
            let line = match &entry {
                LogEntry::Stdout(line) => line.clone(),
                LogEntry::UserPrompt(prompt) => {
                    let idx = entry_index.next();
                    msg_store.push_patch(ConversationPatch::add_normalized_entry(
                        idx,
                        user_entry(prompt.clone()),
                    ));
                    continue;
                }
                LogEntry::Finished => break,
                _ => continue,
            };

            for chunk in line.lines() {
                for emit in process_line(chunk, &mut state, &entry_index, &worktree) {
                    match emit {
                        Emit::Patch(patch) => msg_store.push_patch(patch),
                        Emit::SessionId(session_id) => msg_store.push_session_id(session_id),
                    }
                }
            }
        }
    });
}

/// Reconstruct conversation patches from persisted log entries (history replay).
pub fn replay_log_entries(entries: &[LogEntry], worktree_path: &Path) -> Vec<LogEntry> {
    let entry_index = EntryIndexProvider::new();
    let worktree = worktree_path.to_string_lossy().into_owned();
    let mut state = LogState::default();
    let mut result = log_types::ReplayLog::new();

    for entry in entries {
        let line = match entry {
            LogEntry::Stdout(line) => line.clone(),
            LogEntry::UserPrompt(prompt) => {
                let idx = entry_index.next();
                result.push(patch_entry(ConversationPatch::add_normalized_entry(
                    idx,
                    user_entry(prompt.clone()),
                )));
                continue;
            }
            LogEntry::SessionId(id) => {
                result.push(LogEntry::SessionId(id.clone()));
                continue;
            }
            LogEntry::Finished => {
                result.push(LogEntry::Finished);
                break;
            }
            _ => continue,
        };

        for chunk in line.lines() {
            for emit in process_line(chunk, &mut state, &entry_index, &worktree) {
                match emit {
                    Emit::Patch(patch) => result.push(patch_entry(patch)),
                    Emit::SessionId(session_id) => result.push(LogEntry::SessionId(session_id)),
                }
            }
        }
    }

    result.into_entries()
}

fn patch_entry(patch: Patch) -> LogEntry {
    let value = serde_json::to_value(&patch).unwrap_or(Value::Null);
    LogEntry::JsonPatch(value)
}

/// Turn one raw stdout line into zero or more emissions.
fn process_line(
    line: &str,
    state: &mut LogState,
    idx: &EntryIndexProvider,
    worktree: &str,
) -> Vec<Emit> {
    let mut emits = Vec::new();
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return emits;
    }

    let Ok(event) = serde_json::from_str::<GeminiEvent>(trimmed) else {
        // Anything that is not protocol JSON is CLI chatter worth surfacing
        // (the stream itself is pure NDJSON, so this is the exception path).
        if !should_suppress_system_message(trimmed) {
            emits.push(add(
                idx,
                NormalizedEntry {
                    timestamp: None,
                    entry_type: NormalizedEntryType::SystemMessage,
                    content: trimmed.to_string(),
                    metadata: None,
                },
            ));
        }
        return emits;
    };

    match event {
        GeminiEvent::Init { session_id, .. } => {
            if let Some(session_id) = session_id {
                emits.push(Emit::SessionId(session_id));
            }
        }
        GeminiEvent::Message {
            role,
            content,
            delta,
        } => {
            // User prompts are surfaced upstream from chro's own record.
            if role != "assistant" {
                return emits;
            }
            let text = match state.assistant.take() {
                Some((entry_index, mut buffer)) => {
                    if delta {
                        buffer.push_str(&content);
                    } else {
                        buffer = content;
                    }
                    state.assistant = Some((entry_index, buffer.clone()));
                    emits.push(Emit::Patch(ConversationPatch::replace(
                        entry_index,
                        assistant_entry(buffer),
                    )));
                    return emits;
                }
                None => content,
            };
            if text.trim().is_empty() {
                return emits;
            }
            let entry_index = idx.next();
            state.assistant = Some((entry_index, text.clone()));
            emits.push(Emit::Patch(ConversationPatch::add_normalized_entry(
                entry_index,
                assistant_entry(text),
            )));
        }
        GeminiEvent::ToolUse {
            tool_name,
            tool_id,
            parameters,
        } => {
            state.end_assistant();
            let action = tool_action(&tool_name, &parameters, None, worktree);
            let entry = tool_entry(&tool_name, &parameters, action, ToolStatus::Created);
            let entry_index = idx.next();
            emits.push(Emit::Patch(ConversationPatch::add_normalized_entry(
                entry_index,
                entry,
            )));
            state.tools.insert(
                tool_id,
                ToolCallInfo {
                    entry_index,
                    tool_name,
                    parameters,
                },
            );
        }
        GeminiEvent::ToolResult {
            tool_id,
            status,
            output,
        } => {
            let Some(info) = state.tools.get(&tool_id) else {
                return emits;
            };
            let succeeded = status.as_deref() != Some("error");
            let outcome = ToolOutcome {
                succeeded,
                output: output.unwrap_or_default(),
            };
            let action = tool_action(&info.tool_name, &info.parameters, Some(&outcome), worktree);
            let tool_status = if succeeded {
                ToolStatus::Success
            } else {
                ToolStatus::Failed
            };
            let entry = tool_entry(&info.tool_name, &info.parameters, action, tool_status);
            emits.push(Emit::Patch(ConversationPatch::replace(
                info.entry_index,
                entry,
            )));
        }
        GeminiEvent::Error { severity, message } => {
            state.end_assistant();
            let entry_type = if severity.as_deref() == Some("warning") {
                NormalizedEntryType::SystemMessage
            } else {
                NormalizedEntryType::ErrorMessage {
                    error_type: error_kind(&message),
                }
            };
            emits.push(add(
                idx,
                NormalizedEntry {
                    timestamp: None,
                    entry_type,
                    content: message,
                    metadata: None,
                },
            ));
        }
        GeminiEvent::Result { status, error } => {
            state.end_assistant();
            if status.as_deref() == Some("error") {
                let message = error
                    .map(|error| error.message)
                    .filter(|message| !message.trim().is_empty())
                    .unwrap_or_else(|| "The Gemini CLI turn ended with an error.".to_string());
                emits.push(add(
                    idx,
                    NormalizedEntry {
                        timestamp: None,
                        entry_type: NormalizedEntryType::ErrorMessage {
                            error_type: error_kind(&message),
                        },
                        content: message,
                        metadata: None,
                    },
                ));
            }
        }
        GeminiEvent::Other => {}
    }

    emits
}

fn add(idx: &EntryIndexProvider, entry: NormalizedEntry) -> Emit {
    Emit::Patch(ConversationPatch::add_normalized_entry(idx.next(), entry))
}

/// Auth and quota failures need setup rather than a retry.
fn error_kind(message: &str) -> NormalizedEntryError {
    let lowered = message.to_lowercase();
    if lowered.contains("api key")
        || lowered.contains("authenticat")
        || lowered.contains("login")
        || lowered.contains("credential")
    {
        NormalizedEntryError::SetupRequired
    } else {
        NormalizedEntryError::Other
    }
}

fn user_entry(content: String) -> NormalizedEntry {
    NormalizedEntry {
        timestamp: None,
        entry_type: NormalizedEntryType::UserMessage,
        content,
        metadata: None,
    }
}

fn assistant_entry(content: String) -> NormalizedEntry {
    NormalizedEntry {
        timestamp: None,
        entry_type: NormalizedEntryType::AssistantMessage,
        content,
        metadata: None,
    }
}

struct ToolOutcome {
    succeeded: bool,
    output: String,
}

fn tool_entry(
    tool_name: &str,
    parameters: &Value,
    action_type: ActionType,
    status: ToolStatus,
) -> NormalizedEntry {
    let content = concise_content(tool_name, &action_type);
    NormalizedEntry {
        timestamp: None,
        entry_type: NormalizedEntryType::ToolUse {
            tool_name: tool_name.to_string(),
            action_type: Box::new(action_type),
            status,
        },
        content,
        metadata: Some(parameters.clone()),
    }
}

/// Map a Gemini built-in tool call to a structured action for rich rendering.
///
/// Tool names and parameter keys follow the CLI's built-in tool declarations
/// (`read_file`, `write_file`, `replace`, `run_shell_command`, `grep_search`,
/// `glob`, `list_directory`, `web_fetch`, `google_web_search`).
fn tool_action(
    tool_name: &str,
    parameters: &Value,
    outcome: Option<&ToolOutcome>,
    worktree: &str,
) -> ActionType {
    let str_param = |key: &str| {
        parameters
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let relative = |path: String| make_path_relative(&path, worktree);

    match tool_name {
        "read_file" => ActionType::FileRead {
            path: relative(str_param("file_path").unwrap_or_default()),
        },
        "write_file" => ActionType::FileEdit {
            path: relative(str_param("file_path").unwrap_or_default()),
            changes: vec![FileChange::Write {
                content: str_param("content").unwrap_or_default(),
            }],
        },
        "replace" => {
            let path = relative(str_param("file_path").unwrap_or_default());
            let old = str_param("old_string");
            let new = str_param("new_string");
            let changes = if old.is_some() || new.is_some() {
                vec![FileChange::Edit {
                    unified_diff: create_unified_diff(
                        &path,
                        old.as_deref().unwrap_or(""),
                        new.as_deref().unwrap_or(""),
                    ),
                    has_line_numbers: false,
                }]
            } else {
                Vec::new()
            };
            ActionType::FileEdit { path, changes }
        }
        "run_shell_command" => ActionType::CommandRun {
            command: str_param("command").unwrap_or_default(),
            description: str_param("description"),
            result: outcome.map(|outcome| {
                CommandRunResult::new(
                    Some(CommandExitStatus::Success {
                        success: outcome.succeeded,
                    }),
                    Some(outcome.output.clone()),
                )
            }),
        },
        "grep_search" | "search_file_content" | "glob" => ActionType::Search {
            query: str_param("pattern").unwrap_or_default(),
        },
        "google_web_search" => ActionType::Search {
            query: str_param("query").unwrap_or_default(),
        },
        "list_directory" => ActionType::Other {
            description: format!(
                "List directory: {}",
                relative(str_param("path").unwrap_or_default())
            ),
        },
        "web_fetch" => ActionType::WebFetch {
            url: str_param("url")
                .or_else(|| str_param("prompt"))
                .unwrap_or_default(),
        },
        _ => ActionType::Tool {
            tool_name: tool_name.to_string(),
            arguments: Some(parameters.clone()),
            result: outcome.map(|outcome| ToolResult::markdown(outcome.output.clone())),
        },
    }
}

fn concise_content(tool_name: &str, action: &ActionType) -> String {
    match action {
        ActionType::FileRead { path } | ActionType::FileEdit { path, .. } => format!("`{path}`"),
        ActionType::CommandRun { command, .. } => format!("`{command}`"),
        ActionType::Search { query } => format!("`{query}`"),
        ActionType::WebFetch { url } => format!("`{url}`"),
        ActionType::Other { description } => description.clone(),
        _ => tool_name.to_string(),
    }
}

/// Strip the worktree prefix from an absolute path so entries render the same
/// whether the CLI reported a workspace-relative or an absolute path. macOS
/// reports `/tmp` paths under `/private`, so that alias is accepted too.
fn make_path_relative(path: &str, worktree: &str) -> String {
    let worktree = worktree.trim_end_matches('/');
    if worktree.is_empty() {
        return path.to_string();
    }
    let candidates = [
        worktree.to_string(),
        format!("/private{worktree}"),
        worktree
            .strip_prefix("/private")
            .unwrap_or(worktree)
            .to_string(),
    ];
    for prefix in candidates {
        if let Some(rest) = path.strip_prefix(&prefix) {
            let rest = rest.trim_start_matches('/');
            return if rest.is_empty() {
                ".".to_string()
            } else {
                rest.to_string()
            };
        }
    }
    path.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use log_types::extract_normalized_entry_from_patch;

    fn run(lines: &[&str], worktree: &str) -> (Vec<(usize, NormalizedEntry)>, Vec<String>) {
        let mut state = LogState::default();
        let idx = EntryIndexProvider::new();
        let mut rendered = Vec::new();
        let mut session_ids = Vec::new();
        for line in lines {
            for emit in process_line(line, &mut state, &idx, worktree) {
                match emit {
                    Emit::Patch(patch) => {
                        rendered.extend(extract_normalized_entry_from_patch(&patch))
                    }
                    Emit::SessionId(id) => session_ids.push(id),
                }
            }
        }
        (rendered, session_ids)
    }

    #[test]
    fn init_surfaces_session_id_without_rendering() {
        let (rendered, ids) = run(
            &[r#"{"type":"init","session_id":"2edee550-b61f","model":"auto"}"#],
            "/w",
        );
        assert!(rendered.is_empty());
        assert_eq!(ids, vec!["2edee550-b61f".to_string()]);
    }

    #[test]
    fn user_message_is_not_rendered_twice() {
        let (rendered, _) = run(
            &[r#"{"type":"message","role":"user","content":"Reply OK"}"#],
            "/w",
        );
        assert!(rendered.is_empty());
    }

    #[test]
    fn assistant_deltas_accumulate_into_one_entry() {
        let (rendered, _) = run(
            &[
                r#"{"type":"message","role":"assistant","content":"P","delta":true}"#,
                r#"{"type":"message","role":"assistant","content":"ONG","delta":true}"#,
            ],
            "/w",
        );
        assert_eq!(rendered.len(), 2);
        assert_eq!(rendered[0].0, rendered[1].0, "replaced in place");
        assert_eq!(rendered[1].1.content, "PONG");
        assert!(matches!(
            rendered[1].1.entry_type,
            NormalizedEntryType::AssistantMessage
        ));
    }

    #[test]
    fn tool_call_splits_assistant_messages() {
        let (rendered, _) = run(
            &[
                r#"{"type":"message","role":"assistant","content":"I will read.","delta":true}"#,
                r#"{"type":"tool_use","tool_name":"read_file","tool_id":"r1","parameters":{"file_path":"README.md"}}"#,
                r#"{"type":"tool_result","tool_id":"r1","status":"success","output":""}"#,
                r#"{"type":"message","role":"assistant","content":"OK","delta":true}"#,
            ],
            "/w",
        );
        let indices: Vec<usize> = rendered.iter().map(|(idx, _)| *idx).collect();
        assert_eq!(indices, vec![0, 1, 1, 2]);
        assert_eq!(rendered[3].1.content, "OK");
        match &rendered[2].1.entry_type {
            NormalizedEntryType::ToolUse {
                tool_name,
                action_type,
                status,
            } => {
                assert_eq!(tool_name, "read_file");
                assert_eq!(status, &ToolStatus::Success);
                assert!(
                    matches!(action_type.as_ref(), ActionType::FileRead { path } if path == "README.md")
                );
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn shell_command_result_carries_output_and_status() {
        let (rendered, _) = run(
            &[
                r#"{"type":"tool_use","tool_name":"run_shell_command","tool_id":"s1","parameters":{"command":"ls","description":"List files"}}"#,
                r#"{"type":"tool_result","tool_id":"s1","status":"error","output":"boom"}"#,
            ],
            "/w",
        );
        assert_eq!(rendered.len(), 2);
        let (_, entry) = &rendered[1];
        assert_eq!(entry.content, "`ls`");
        match &entry.entry_type {
            NormalizedEntryType::ToolUse {
                action_type,
                status,
                ..
            } => {
                assert_eq!(status, &ToolStatus::Failed);
                let ActionType::CommandRun {
                    command,
                    description,
                    result: Some(run),
                } = action_type.as_ref()
                else {
                    panic!("expected command run with result: {action_type:?}");
                };
                assert_eq!(command, "ls");
                assert_eq!(description.as_deref(), Some("List files"));
                assert_eq!(run.output.as_deref(), Some("boom"));
                assert_eq!(
                    run.exit_status,
                    Some(CommandExitStatus::Success { success: false })
                );
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn write_and_replace_render_file_edits_with_relative_paths() {
        let (rendered, _) = run(
            &[
                r#"{"type":"tool_use","tool_name":"write_file","tool_id":"w1","parameters":{"content":"hello","file_path":"/private/w/hello.txt"}}"#,
                r#"{"type":"tool_use","tool_name":"replace","tool_id":"e1","parameters":{"old_string":"hello","file_path":"/w/hello.txt","new_string":"hello world","instruction":"x"}}"#,
            ],
            "/w",
        );
        match &rendered[0].1.entry_type {
            NormalizedEntryType::ToolUse { action_type, .. } => {
                let ActionType::FileEdit { path, changes } = action_type.as_ref() else {
                    panic!("expected file edit: {action_type:?}");
                };
                assert_eq!(path, "hello.txt");
                assert!(matches!(&changes[0], FileChange::Write { content } if content == "hello"));
            }
            other => panic!("unexpected: {other:?}"),
        }
        match &rendered[1].1.entry_type {
            NormalizedEntryType::ToolUse { action_type, .. } => {
                let ActionType::FileEdit { path, changes } = action_type.as_ref() else {
                    panic!("expected file edit: {action_type:?}");
                };
                assert_eq!(path, "hello.txt");
                match &changes[0] {
                    FileChange::Edit { unified_diff, .. } => {
                        assert!(unified_diff.contains("-hello"));
                        assert!(unified_diff.contains("+hello world"));
                    }
                    other => panic!("unexpected change: {other:?}"),
                }
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn search_and_unknown_tools_render_generically() {
        let (rendered, _) = run(
            &[
                r#"{"type":"tool_use","tool_name":"grep_search","tool_id":"g1","parameters":{"pattern":"world"}}"#,
                r#"{"type":"tool_use","tool_name":"update_topic","tool_id":"u1","parameters":{"summary":"s"}}"#,
                r#"{"type":"tool_result","tool_id":"u1","status":"success","output":"Topic summary"}"#,
            ],
            "/w",
        );
        assert!(matches!(
            &rendered[0].1.entry_type,
            NormalizedEntryType::ToolUse { action_type, .. }
                if matches!(action_type.as_ref(), ActionType::Search { query } if query == "world")
        ));
        match &rendered[2].1.entry_type {
            NormalizedEntryType::ToolUse { action_type, .. } => {
                let ActionType::Tool {
                    tool_name,
                    result: Some(result),
                    ..
                } = action_type.as_ref()
                else {
                    panic!("expected generic tool with result: {action_type:?}");
                };
                assert_eq!(tool_name, "update_topic");
                assert_eq!(result.value, Value::String("Topic summary".into()));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn error_result_renders_error_entry_with_setup_hint_for_auth() {
        let (rendered, _) = run(
            &[
                r#"{"type":"result","status":"error","error":{"type":"auth","message":"No API key configured"}}"#,
            ],
            "/w",
        );
        assert_eq!(rendered.len(), 1);
        assert!(matches!(
            rendered[0].1.entry_type,
            NormalizedEntryType::ErrorMessage {
                error_type: NormalizedEntryError::SetupRequired
            }
        ));
        let (rendered, _) = run(
            &[r#"{"type":"error","severity":"error","message":"Model overloaded"}"#],
            "/w",
        );
        assert!(matches!(
            rendered[0].1.entry_type,
            NormalizedEntryType::ErrorMessage {
                error_type: NormalizedEntryError::Other
            }
        ));
    }

    #[test]
    fn non_json_lines_surface_as_system_messages() {
        let (rendered, _) = run(&["Loaded cached credentials.", ""], "/w");
        assert_eq!(rendered.len(), 1);
        assert!(matches!(
            rendered[0].1.entry_type,
            NormalizedEntryType::SystemMessage
        ));
    }

    #[test]
    fn replay_reconstructs_patches_and_session_id() {
        let entries = vec![
            LogEntry::UserPrompt("hi".into()),
            LogEntry::Stdout(r#"{"type":"init","session_id":"s-1","model":"auto"}"#.into()),
            LogEntry::Stdout(
                r#"{"type":"message","role":"assistant","content":"hello","delta":true}"#.into(),
            ),
            LogEntry::Finished,
        ];
        let replayed = replay_log_entries(&entries, Path::new("/w"));
        assert!(matches!(&replayed[0], LogEntry::JsonPatch(_)));
        assert!(matches!(&replayed[1], LogEntry::SessionId(id) if id == "s-1"));
        assert!(matches!(&replayed[2], LogEntry::JsonPatch(_)));
        assert!(matches!(replayed.last(), Some(LogEntry::Finished)));
    }

    #[test]
    fn replay_folds_streamed_text_without_changing_the_conversation() {
        let entries: Vec<_> = (0..1_000)
            .map(|_| {
                LogEntry::Stdout(
                    r#"{"type":"message","role":"assistant","content":"hello","delta":true}"#
                        .into(),
                )
            })
            .collect();
        let replayed = replay_log_entries(&entries, Path::new("/w"));
        assert_eq!(replayed.len(), 1);
        let LogEntry::JsonPatch(patch) = &replayed[0] else {
            panic!("expected patch")
        };
        assert_eq!(patch[0]["op"], "add");
        let patch: Patch = serde_json::from_value(patch.clone()).unwrap();
        let (_, entry) = log_types::extract_normalized_entry_from_patch(&patch).unwrap();
        assert_eq!(entry.content, "hello".repeat(1_000));
    }

    #[test]
    fn shell_output_keeps_a_bounded_marked_tail() {
        let output = "x".repeat(log_types::COMMAND_OUTPUT_LIMIT * 3) + "tail";
        let result = serde_json::json!({
            "type": "tool_result", "tool_id": "s1", "status": "success", "output": output
        })
        .to_string();
        let (rendered, _) = run(
            &[
                r#"{"type":"tool_use","tool_name":"run_shell_command","tool_id":"s1","parameters":{"command":"ls"}}"#,
                &result,
            ],
            "/w",
        );
        let NormalizedEntryType::ToolUse { action_type, .. } =
            &rendered.last().unwrap().1.entry_type
        else {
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
    fn relative_paths_handle_private_alias_and_root() {
        assert_eq!(make_path_relative("/w/a.txt", "/w"), "a.txt");
        assert_eq!(make_path_relative("/private/w/a.txt", "/w"), "a.txt");
        assert_eq!(make_path_relative("/w/a.txt", "/private/w"), "a.txt");
        assert_eq!(make_path_relative("/w", "/w"), ".");
        assert_eq!(make_path_relative("b.txt", "/w"), "b.txt");
        assert_eq!(make_path_relative("/elsewhere/x", "/w"), "/elsewhere/x");
    }
}
