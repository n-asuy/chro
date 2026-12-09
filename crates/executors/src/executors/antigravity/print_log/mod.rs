//! Read the run logs of `agy --print --output-format stream-json`, the format
//! chro recorded Antigravity runs in before it drove the CLI over ACP. New
//! runs never write it; these logs are only replayed.
//!
//! The CLI numbers every step of a conversation (`step_index`, continuing
//! across resumed turns), so each agent response and each tool call maps to
//! one conversation entry keyed by its step: an agent response grows in place
//! as `text_delta` chunks arrive, a tool call is added when it starts and
//! replaced when it ends.
//!
//! Failures reach chro two ways: a `result` line with `status: ERROR`, and an
//! `error:` line on stderr (the only signal when the CLI refuses its arguments
//! before a turn starts). The same failure usually arrives both ways, so an
//! error message is rendered once per distinct text.

mod events;

use std::collections::HashMap;

use json_patch::Patch;
use log_types::{
    ConversationPatch, EntryIndexProvider, LogEntry, NormalizedEntry, NormalizedEntryType,
    ReplayLog, ToolStatus,
};
use serde_json::Value;

use self::events::{AgyEvent, StepState, StepType, StepUpdate, ToolInfo, TurnResult};
use super::{
    error_kind,
    tools::{self, ToolCall},
};

/// Whether `entries` are a print-mode run's log: its stdout lines are events
/// tagged by `event`, where an ACP run's are JSON-RPC messages and markers.
pub fn is_print_log(entries: &[LogEntry]) -> bool {
    entries
        .iter()
        .find_map(|entry| match entry {
            LogEntry::Stdout(line) => serde_json::from_str::<Value>(line).ok(),
            _ => None,
        })
        .is_some_and(|line| line.get("event").is_some())
}

/// A single emission from the line processor.
enum Emit {
    Patch(Patch),
    SessionId(String),
}

#[derive(Default)]
struct LogState {
    session_id_sent: bool,
    /// Accumulated text and entry index of each agent-response step.
    responses: HashMap<u64, (usize, String)>,
    /// Entry index of each tool-call step.
    tools: HashMap<u64, usize>,
    /// Rendered errors by first line, with their entry index and text, so
    /// stderr and `result` show one entry (the fuller text wins).
    errors: HashMap<String, (usize, String)>,
}

/// Reconstruct conversation patches from persisted log entries (history replay).
pub fn replay_log_entries(entries: &[LogEntry]) -> Vec<LogEntry> {
    let entry_index = EntryIndexProvider::new();
    let mut state = LogState::default();
    let mut result = ReplayLog::new();
    for entry in entries {
        if matches!(entry, LogEntry::Finished) {
            result.push(LogEntry::Finished);
            break;
        }
        for emit in process_entry(entry, &mut state, &entry_index) {
            result.push(match emit {
                Emit::Patch(patch) => {
                    LogEntry::JsonPatch(serde_json::to_value(&patch).unwrap_or(Value::Null))
                }
                Emit::SessionId(id) => LogEntry::SessionId(id),
            });
        }
    }
    result.into_entries()
}

fn process_entry(entry: &LogEntry, state: &mut LogState, idx: &EntryIndexProvider) -> Vec<Emit> {
    match entry {
        LogEntry::UserPrompt(prompt) => {
            vec![add(idx, entry_of(NormalizedEntryType::UserMessage, prompt))]
        }
        LogEntry::Stdout(line) => process_line(line, state, idx),
        LogEntry::Stderr(line) => process_stderr(line, state, idx),
        _ => Vec::new(),
    }
}

fn process_line(line: &str, state: &mut LogState, idx: &EntryIndexProvider) -> Vec<Emit> {
    let Ok(event) = serde_json::from_str::<AgyEvent>(line) else {
        return Vec::new();
    };
    let mut emits = Vec::new();
    match event {
        AgyEvent::Init { conversation_id } => state.session_id(conversation_id, &mut emits),
        AgyEvent::StepUpdate { step_update } => {
            state.session_id(step_update.conversation_id.clone(), &mut emits);
            process_step(step_update, state, idx, &mut emits);
        }
        AgyEvent::Result { result } => {
            state.session_id(result.conversation_id.clone(), &mut emits);
            process_result(&result, state, idx, &mut emits);
        }
        AgyEvent::Other => {}
    }
    emits
}

impl LogState {
    fn session_id(&mut self, id: String, emits: &mut Vec<Emit>) {
        if !self.session_id_sent && !id.is_empty() {
            self.session_id_sent = true;
            emits.push(Emit::SessionId(id));
        }
    }

    /// Render an error once. The CLI writes a failure's first line to stderr
    /// and the whole text (e.g. followed by the valid choices) to `result`,
    /// in either order; the same first line names the same failure.
    fn error(&mut self, message: &str, idx: &EntryIndexProvider, emits: &mut Vec<Emit>) {
        let message = message.trim();
        let Some(first_line) = message.lines().next().map(str::trim) else {
            return;
        };
        let entry = entry_of(
            NormalizedEntryType::ErrorMessage {
                error_type: error_kind(message),
            },
            message,
        );
        match self.errors.get_mut(first_line) {
            Some((entry_idx, shown)) => {
                if message.len() > shown.len() {
                    *shown = message.to_string();
                    emits.push(Emit::Patch(ConversationPatch::replace(*entry_idx, entry)));
                }
            }
            None => {
                let entry_idx = idx.next();
                emits.push(Emit::Patch(ConversationPatch::add_normalized_entry(
                    entry_idx, entry,
                )));
                self.errors
                    .insert(first_line.to_string(), (entry_idx, message.to_string()));
            }
        }
    }
}

fn process_step(
    step: StepUpdate,
    state: &mut LogState,
    idx: &EntryIndexProvider,
    emits: &mut Vec<Emit>,
) {
    match step.step_type {
        StepType::AgentResponse => {
            let Some(delta) = step.text_delta.as_deref().filter(|d| !d.is_empty()) else {
                return;
            };
            match state.responses.get_mut(&step.step_index) {
                Some((entry_idx, text)) => {
                    text.push_str(delta);
                    let entry = entry_of(NormalizedEntryType::AssistantMessage, text.trim_end());
                    emits.push(Emit::Patch(ConversationPatch::replace(*entry_idx, entry)));
                }
                None => {
                    // Leading whitespace-only chunks carry nothing to show yet.
                    if delta.trim().is_empty() {
                        return;
                    }
                    let entry_idx = idx.next();
                    let entry = entry_of(NormalizedEntryType::AssistantMessage, delta.trim_end());
                    emits.push(Emit::Patch(ConversationPatch::add_normalized_entry(
                        entry_idx, entry,
                    )));
                    state
                        .responses
                        .insert(step.step_index, (entry_idx, delta.to_string()));
                }
            }
        }
        StepType::Tool => {
            let Some(info) = step.tool_info.as_ref() else {
                return;
            };
            let name = step
                .tool_name
                .as_deref()
                .or(info.name.as_deref())
                .unwrap_or("tool");
            let failed = step.state.is_failure() || info.error.is_some();
            let status = match step.state {
                StepState::Done if !failed => ToolStatus::Success,
                _ if failed => ToolStatus::Failed,
                _ => ToolStatus::Created,
            };
            let entry = tool_entry(name, info, status);
            match state.tools.get(&step.step_index) {
                Some(entry_idx) => {
                    emits.push(Emit::Patch(ConversationPatch::replace(*entry_idx, entry)))
                }
                None => {
                    let entry_idx = idx.next();
                    emits.push(Emit::Patch(ConversationPatch::add_normalized_entry(
                        entry_idx, entry,
                    )));
                    state.tools.insert(step.step_index, entry_idx);
                }
            }
        }
        StepType::ErrorMessage => {
            let message = step.error.or(step.text_delta).unwrap_or_default();
            state.error(&message, idx, emits);
        }
        StepType::UserInput | StepType::SystemMessage | StepType::Other => {}
    }
}

fn process_result(
    result: &TurnResult,
    state: &mut LogState,
    idx: &EntryIndexProvider,
    emits: &mut Vec<Emit>,
) {
    if !result.denied_actions.is_empty() {
        let denied = result
            .denied_actions
            .iter()
            .map(|action| match action {
                Value::String(text) => format!("- {text}"),
                other => format!("- {other}"),
            })
            .collect::<Vec<_>>()
            .join("\n");
        let content = format!("Antigravity refused these actions:\n{denied}");
        emits.push(add(
            idx,
            entry_of(NormalizedEntryType::SystemMessage, &content),
        ));
    }
    if !result.succeeded() {
        let message = result
            .error
            .clone()
            .filter(|e| !e.trim().is_empty())
            .unwrap_or_else(|| format!("Antigravity ended the turn with status {}", result.status));
        state.error(&message, idx, emits);
    }
}

/// The CLI reports fatal errors on stderr behind a stable `error:` marker
/// (`Error:` on a few auth paths); every other stderr line is diagnostics.
fn process_stderr(line: &str, state: &mut LogState, idx: &EntryIndexProvider) -> Vec<Emit> {
    let trimmed = line.trim();
    let message = trimmed
        .strip_prefix("error:")
        .or_else(|| trimmed.strip_prefix("Error:"));
    let mut emits = Vec::new();
    if let Some(message) = message {
        state.error(message, idx, &mut emits);
    }
    emits
}

fn add(idx: &EntryIndexProvider, entry: NormalizedEntry) -> Emit {
    Emit::Patch(ConversationPatch::add_normalized_entry(idx.next(), entry))
}

fn tool_entry(name: &str, info: &ToolInfo, status: ToolStatus) -> NormalizedEntry {
    let action_type = tools::action_for(&ToolCall {
        name,
        params: &info.parameters,
        output: info.output.as_deref(),
        error: info.error.as_deref(),
        changes: &[],
    });
    let content = tools::summary(name, &action_type);
    NormalizedEntry {
        timestamp: None,
        entry_type: NormalizedEntryType::ToolUse {
            tool_name: name.to_string(),
            action_type: Box::new(action_type),
            status,
        },
        content,
        metadata: Some(info.parameters.clone()),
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

#[cfg(test)]
mod tests {
    use super::*;
    use log_types::{
        ActionType, CommandExitStatus, NormalizedEntryError, extract_normalized_entry_from_patch,
    };

    use crate::executors::acp::normalize_logs::tests::{UnboxedTool, unboxed};

    fn run(lines: &[LogEntry]) -> (Vec<(usize, NormalizedEntry)>, Vec<String>) {
        let mut state = LogState::default();
        let idx = EntryIndexProvider::new();
        let mut entries = Vec::new();
        let mut sessions = Vec::new();
        for line in lines {
            for emit in process_entry(line, &mut state, &idx) {
                match emit {
                    Emit::Patch(patch) => {
                        entries.extend(extract_normalized_entry_from_patch(&patch))
                    }
                    Emit::SessionId(id) => sessions.push(id),
                }
            }
        }
        (entries, sessions)
    }

    fn out(line: &str) -> LogEntry {
        LogEntry::Stdout(line.to_string())
    }

    /// Lines recorded from `agy` 1.5.18 (`run_command` writing then listing).
    const RECORDED_TURN: &[&str] = &[
        r#"{"event":"init","conversation_id":"c-1","init":{"cwd":"/tmp/p","tools":["run_command"],"permission_mode":"always-proceed"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":0,"state":"DONE","step_type":"user_input"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":1,"state":"DONE","step_type":"agent_response","duration_seconds":5.3,"usage":{"input_tokens":17195}}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"write_file","tool_info":{"name":"write_file","parameters":{"Path":"/tmp/p/hello.txt"}}}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":2,"state":"DONE","step_type":"tool","tool_name":"write_file","duration_seconds":1.1,"tool_info":{"name":"write_file","parameters":{"Path":"/tmp/p/hello.txt"}}}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":4,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"ls"}}}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":4,"state":"DONE","step_type":"tool","tool_name":"run_command","duration_seconds":0.25,"tool_info":{"name":"run_command","parameters":{"CommandLine":"ls"},"output":"Created At: 2026-11-27T21:48:34+09:00\nCompleted At: 2026-11-27T21:48:34+09:00\nCommand exited with code 0.\n\nCommand output:\nhello.txt\r\n"}}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":5,"state":"DONE","step_type":"system_message","duration_seconds":0.00003}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":6,"state":"ACTIVE","step_type":"agent_response","text_delta":"do"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":6,"state":"ACTIVE","step_type":"agent_response","text_delta":"ne"}}"#,
        r#"{"event":"step_update","step_update":{"conversation_id":"c-1","step_index":6,"state":"DONE","step_type":"agent_response","text_delta":"\n","duration_seconds":3.8}}"#,
        r#"{"event":"result","result":{"conversation_id":"c-1","status":"SUCCESS","response":"done\n","duration_seconds":13.9,"num_turns":1}}"#,
    ];

    #[test]
    fn recorded_turn_renders_tools_and_the_streamed_answer() {
        let lines: Vec<_> = std::iter::once(LogEntry::UserPrompt("make a file".into()))
            .chain(RECORDED_TURN.iter().map(|l| out(l)))
            .collect();
        let (entries, sessions) = run(&lines);
        assert_eq!(sessions, vec!["c-1"]);

        // Last state of each entry index.
        let mut last: HashMap<usize, NormalizedEntry> = HashMap::new();
        for (i, entry) in entries {
            last.insert(i, entry);
        }
        let mut ordered: Vec<_> = last.into_iter().collect();
        ordered.sort_by_key(|(i, _)| *i);
        let ordered: Vec<_> = ordered.into_iter().map(|(_, e)| e).collect();
        assert_eq!(ordered.len(), 4, "{ordered:#?}");

        assert_eq!(ordered[0].entry_type, NormalizedEntryType::UserMessage);
        match &unboxed(&ordered[1].entry_type) {
            UnboxedTool {
                action_type: ActionType::FileEdit { path, .. },
                status: ToolStatus::Success,
                ..
            } => assert_eq!(path, "/tmp/p/hello.txt"),
            other => panic!("unexpected: {other:?}"),
        }
        match &unboxed(&ordered[2].entry_type) {
            UnboxedTool {
                action_type:
                    ActionType::CommandRun {
                        command,
                        result: Some(result),
                        ..
                    },
                status: ToolStatus::Success,
                ..
            } => {
                assert_eq!(command, "ls");
                assert_eq!(
                    result.exit_status,
                    Some(CommandExitStatus::ExitCode { code: 0 })
                );
                assert_eq!(result.output.as_deref(), Some("hello.txt\n"));
            }
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(ordered[3].entry_type, NormalizedEntryType::AssistantMessage);
        assert_eq!(ordered[3].content, "done");
    }

    #[test]
    fn tool_call_is_replaced_in_place_when_it_ends() {
        let (entries, _) = run(&[out(RECORDED_TURN[5]), out(RECORDED_TURN[6])]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].0, entries[1].0);
        assert!(matches!(
            entries[0].1.entry_type,
            NormalizedEntryType::ToolUse {
                status: ToolStatus::Created,
                ..
            }
        ));
    }

    #[test]
    fn failing_command_keeps_its_exit_code() {
        let line = r#"{"event":"step_update","step_update":{"step_index":12,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"false"},"output":"Created At: x\nCompleted At: x\nCommand exited with code 1.\n\nNo output from the command."}}}"#;
        let (entries, _) = run(&[out(line)]);
        match &unboxed(&entries[0].1.entry_type) {
            UnboxedTool {
                action_type:
                    ActionType::CommandRun {
                        result: Some(result),
                        ..
                    },
                ..
            } => {
                assert_eq!(
                    result.exit_status,
                    Some(CommandExitStatus::ExitCode { code: 1 })
                );
                assert_eq!(result.output.as_deref(), Some(""));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn failed_tool_state_marks_the_entry_failed() {
        let line = r#"{"event":"step_update","step_update":{"step_index":2,"state":"ERROR","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/x"}}}}"#;
        let (entries, _) = run(&[out(line)]);
        assert!(matches!(
            entries[0].1.entry_type,
            NormalizedEntryType::ToolUse {
                status: ToolStatus::Failed,
                ..
            }
        ));
    }

    #[test]
    fn step_list_becomes_a_todo_list() {
        let line = r#"{"event":"step_update","step_update":{"step_index":14,"state":"DONE","step_type":"tool","tool_name":"update_steps","tool_info":{"name":"update_steps","parameters":{"steps":[{"status":"done","title":"View"},{"status":"in_progress","title":"Edit"}]}}}}"#;
        let (entries, _) = run(&[out(line)]);
        match &unboxed(&entries[0].1.entry_type) {
            UnboxedTool {
                action_type: ActionType::TodoManagement { todos, .. },
                ..
            } => {
                assert_eq!(todos.len(), 2);
                assert_eq!(todos[0].content, "View");
                assert_eq!(todos[0].status, "done");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn auth_failure_renders_once_as_setup_required() {
        // Recorded from a signed-out `agy` 1.5.18.
        let lines = [
            LogEntry::Stderr(
                "Error: authentication required. Run 'antigravity' to log in, then retry.".into(),
            ),
            LogEntry::Stderr("error: authentication failed or timed out".into()),
            out(
                r#"{"event":"result","result":{"conversation_id":"","status":"ERROR","response":"","error":"authentication failed or timed out","num_turns":0,"finished_reason":"error"}}"#,
            ),
        ];
        let (entries, sessions) = run(&lines);
        assert!(
            sessions.is_empty(),
            "an empty conversation id is not a session"
        );
        assert_eq!(entries.len(), 2, "{entries:#?}");
        for (_, entry) in &entries {
            assert_eq!(
                entry.entry_type,
                NormalizedEntryType::ErrorMessage {
                    error_type: NormalizedEntryError::SetupRequired
                }
            );
        }
    }

    #[test]
    fn the_fuller_result_text_replaces_the_stderr_line() {
        // Recorded from `agy --model no-such-model` 1.5.18.
        let first =
            "invalid model selection (--model \"x\" --effort \"\"): model x is not recognized";
        let lines = [
            LogEntry::Stderr(format!("error: {first}")),
            LogEntry::Stderr("Available models:".into()),
            out(&serde_json::json!({
                "event": "result",
                "result": {
                    "conversation_id": "",
                    "status": "ERROR",
                    "error": format!("{first}\nAvailable models:\n  Gemini 4 Neon (High)\n"),
                },
            })
            .to_string()),
        ];
        let (entries, _) = run(&lines);
        assert_eq!(entries.len(), 2, "{entries:#?}");
        assert_eq!(entries[0].0, entries[1].0, "replaced in place");
        assert!(entries[1].1.content.ends_with("Gemini 4 Neon (High)"));
    }

    #[test]
    fn argument_errors_on_stderr_are_shown() {
        let lines = [
            LogEntry::Stderr(
                "error: invalid model selection (--model \"x\"): model x is not recognized".into(),
            ),
            LogEntry::Stderr("Available models:".into()),
        ];
        let (entries, _) = run(&lines);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].1.content.starts_with("invalid model selection"));
    }

    #[test]
    fn replay_matches_live_normalization() {
        let mut lines: Vec<_> = RECORDED_TURN.iter().map(|l| out(l)).collect();
        lines.push(LogEntry::Finished);
        assert!(is_print_log(&lines));
        let replay = replay_log_entries(&lines);
        assert!(
            replay
                .iter()
                .any(|e| matches!(e, LogEntry::SessionId(id) if id == "c-1"))
        );
        assert!(matches!(replay.last(), Some(LogEntry::Finished)));
        let text = serde_json::to_string(&replay).unwrap();
        assert!(text.contains("hello.txt"));
    }

    #[test]
    fn an_acp_run_log_is_not_a_print_log() {
        let acp = [
            LogEntry::UserPrompt("hi".to_string()),
            out(r#"{"chro_antigravity_session_id":"s"}"#),
            out(r#"{"jsonrpc":"2.0","method":"session/update","params":{}}"#),
        ];
        assert!(!is_print_log(&acp));
        assert!(!is_print_log(&[]));
    }
}
