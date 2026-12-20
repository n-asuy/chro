//! How Antigravity's tool calls render.
//!
//! The CLI names its tools (`run_command`, `edit_file`) and passes their
//! parameters as structured JSON in both of its log formats: the ACP server
//! sends them as `name` and `rawInput`, print mode as `tool_name` and
//! `tool_info.parameters`. One vocabulary maps both.

use log_types::{
    ActionType, CommandExitStatus, CommandRunResult, FileChange, TodoItem, ToolResult,
};
use serde_json::{Value, json};

use crate::executors::{
    acp::{ToolRender, protocol::ToolCallContent, protocol::ToolCallFields},
    claude::{
        QUESTION_TOOL,
        control::{QUESTIONS_SKIPPED, QUESTIONS_TIMED_OUT},
    },
};

/// One tool call, whichever log format it came from.
pub(super) struct ToolCall<'a> {
    pub name: &'a str,
    pub params: &'a Value,
    /// The tool's report once it ran (a command's output block).
    pub output: Option<&'a str>,
    pub error: Option<&'a str>,
    /// File changes the log carried; print mode carries none.
    pub changes: &'a [FileChange],
}

/// The conversation entry for one tool call of the ACP server.
pub fn render(fields: &ToolCallFields, diffs: &[FileChange]) -> ToolRender {
    let name = fields
        .name
        .as_deref()
        .or(fields.kind.as_deref())
        .unwrap_or("tool");
    let params = fields.raw_input.as_ref().unwrap_or(&Value::Null);
    if name == "ask_question" {
        return render_ask_question(params, fields.raw_output.as_ref());
    }
    let finished = matches!(fields.status.as_deref(), Some("completed" | "failed"));
    let report = finished.then(|| acp_report(fields)).flatten();
    let failed = fields.status.as_deref() == Some("failed");
    let call = ToolCall {
        name,
        params,
        output: report.as_deref().filter(|_| !failed),
        error: report.as_deref().filter(|_| failed),
        changes: diffs,
    };
    let action = action_for(&call);
    ToolRender {
        name: name.to_string(),
        summary: summary(name, &action),
        action,
    }
}

/// Convert `ask_question` params (`{ questions: [{ question, options: [str],
/// is_multi_select }] }`) into chro's `AskUserQuestion` shape.
fn ask_question_input(params: &Value) -> Option<Value> {
    let questions = params.get("questions")?.as_array()?;
    let mapped: Vec<Value> = questions
        .iter()
        .filter_map(|q| {
            let question = q.get("question")?.as_str()?;
            let multi_select = q
                .get("is_multi_select")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let options: Vec<Value> = q
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|label| json!({ "label": label, "description": "" }))
                .collect();
            Some(json!({
                "question": question,
                "header": crate::BaseCodingAgent::Antigravity.label(),
                "options": options,
                "multiSelect": multi_select,
            }))
        })
        .collect();
    (!mapped.is_empty()).then(|| json!({ "questions": mapped }))
}

fn first_question_text(params: &Value) -> Option<String> {
    params
        .get("questions")?
        .as_array()?
        .first()?
        .get("question")?
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn render_ask_question(params: &Value, raw_output: Option<&Value>) -> ToolRender {
    let first = first_question_text(params);
    let result = raw_output.and_then(|raw| {
        if let Some(answers) = raw.get("answers").filter(|v| v.is_object()) {
            Some(ToolResult::json(json!({ "answers": answers })))
        } else if raw.get("skipped").and_then(Value::as_bool) == Some(true) {
            Some(ToolResult::markdown(QUESTIONS_SKIPPED))
        } else if raw.get("timed_out").and_then(Value::as_bool) == Some(true) {
            Some(ToolResult::markdown(QUESTIONS_TIMED_OUT))
        } else {
            None
        }
    });
    if let Some(result) = result {
        return ToolRender {
            name: QUESTION_TOOL.to_string(),
            summary: first.unwrap_or_else(|| "Question".to_string()),
            action: ActionType::Tool {
                tool_name: QUESTION_TOOL.to_string(),
                arguments: ask_question_input(params),
                result: Some(result),
            },
        };
    }
    ToolRender {
        name: "ask_question".to_string(),
        summary: first.unwrap_or_else(|| "ask_question".to_string()),
        action: ActionType::Tool {
            tool_name: "ask_question".to_string(),
            arguments: (!params.is_null()).then(|| params.clone()),
            result: None,
        },
    }
}

/// What a finished ACP tool call reported: `rawOutput.output` (a command's
/// report), else its text content.
fn acp_report(fields: &ToolCallFields) -> Option<String> {
    let raw = fields.raw_output.as_ref();
    if let Some(output) = raw
        .and_then(|raw| raw.get("output"))
        .and_then(Value::as_str)
    {
        return Some(output.to_string());
    }
    let text: Vec<&str> = fields
        .content
        .iter()
        .flatten()
        .filter_map(ToolCallContent::text)
        .collect();
    (!text.is_empty()).then(|| text.join("\n"))
}

/// The entry's one-line text for `action`.
pub(super) fn summary(name: &str, action: &ActionType) -> String {
    match action {
        ActionType::FileRead { path } | ActionType::FileEdit { path, .. } => path.clone(),
        ActionType::CommandRun { command, .. } => command.clone(),
        ActionType::Search { query } => query.clone(),
        ActionType::WebFetch { url } => url.clone(),
        _ => name.to_string(),
    }
}

/// The CLI's tool parameters use PascalCase keys (`Path`, `CommandLine`) on
/// its built-in tools and camelCase or snake_case elsewhere.
fn param<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| params.get(*key).and_then(Value::as_str))
}

const PATH_KEYS: &[&str] = &[
    "Path",
    "AbsolutePath",
    "TargetFile",
    "File",
    "path",
    "file_path",
];

pub(super) fn action_for(call: &ToolCall<'_>) -> ActionType {
    let params = call.params;
    let path = || param(params, PATH_KEYS).unwrap_or_default().to_string();
    match call.name {
        "read_file" | "view_file" | "view_file_outline" | "list_dir" => {
            ActionType::FileRead { path: path() }
        }
        "write_file" | "write_to_file" => ActionType::FileEdit {
            path: path(),
            changes: if call.changes.is_empty() {
                param(params, &["Content", "CodeContent", "content"])
                    .map(|content| {
                        vec![FileChange::Write {
                            content: content.to_string(),
                        }]
                    })
                    .unwrap_or_default()
            } else {
                call.changes.to_vec()
            },
        },
        // Print mode carries no diff for an edit; the worktree diff shows it.
        "edit_file"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "sed_file"
        | "notebook_edit" => ActionType::FileEdit {
            path: path(),
            changes: call.changes.to_vec(),
        },
        "run_command" => ActionType::CommandRun {
            description: None,
            command: param(params, &["CommandLine", "command"])
                .unwrap_or_default()
                .to_string(),
            result: call.output.or(call.error).map(command_result),
        },
        "grep_search" | "find_by_name" | "search_web" => ActionType::Search {
            query: param(
                params,
                &["Query", "query", "Pattern", "pattern", "SearchPath"],
            )
            .unwrap_or_default()
            .to_string(),
        },
        "read_url_content" | "open_browser_url" => ActionType::WebFetch {
            url: param(params, &["Url", "url"])
                .unwrap_or_default()
                .to_string(),
        },
        "update_steps" => ActionType::TodoManagement {
            todos: params
                .get("steps")
                .and_then(Value::as_array)
                .map(|steps| steps.iter().filter_map(todo_item).collect())
                .unwrap_or_default(),
            operation: "write".to_string(),
        },
        _ => ActionType::Tool {
            tool_name: call.name.to_string(),
            arguments: (!params.is_null()).then(|| params.clone()),
            result: call.error.or(call.output).map(ToolResult::markdown),
        },
    }
}

fn todo_item(step: &Value) -> Option<TodoItem> {
    Some(TodoItem {
        content: step.get("title").and_then(Value::as_str)?.to_string(),
        status: step
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("pending")
            .to_string(),
        priority: None,
    })
}

/// `run_command` output is a small report:
///
/// ```text
/// Created At: ...
/// Completed At: ...
/// Command exited with code 1.
///
/// Command output:
/// <output, CRLF line ends from the PTY>
/// ```
///
/// A command with no output ends in `No output from the command.` instead.
fn command_result(report: &str) -> CommandRunResult {
    let exit_status = report.lines().find_map(|line| {
        let code = line
            .trim()
            .strip_prefix("Command exited with code ")?
            .trim_end_matches('.');
        code.parse::<i32>()
            .ok()
            .map(|code| CommandExitStatus::ExitCode { code })
    });
    let output = match report.split_once("Command output:\n") {
        Some((_, output)) => output.replace("\r\n", "\n"),
        None if exit_status.is_some() => String::new(),
        None => report.replace("\r\n", "\n"),
    };
    CommandRunResult::new(exit_status, Some(output))
}

#[cfg(test)]
mod tests {
    use log_types::{NormalizedEntry, ToolStatus};
    use serde_json::json;

    use super::*;
    use crate::executors::{
        acp::normalize_logs::tests::{UnboxedTool, run_lines, tool_action, unboxed, update},
        antigravity::PROFILE,
    };

    fn run(lines: &[String]) -> Vec<(usize, NormalizedEntry)> {
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        run_lines(&PROFILE, &lines)
    }

    /// The `tool_call` / `tool_call_update` pair the CLI sends for one call,
    /// as recorded from `agy acp` 1.5.18.
    fn call(name: &str, kind: &str, raw_input: Value, done: Value) -> Vec<String> {
        let mut start = json!({
            "sessionUpdate": "tool_call", "toolCallId": "c1", "name": name,
            "args": raw_input, "status": "in_progress", "kind": kind, "rawInput": raw_input,
        });
        if let Some(path) = raw_input.get("Path") {
            start["locations"] = json!([{ "path": path }]);
        }
        let mut finish = start.clone();
        finish["sessionUpdate"] = json!("tool_call_update");
        for (key, value) in done.as_object().unwrap() {
            finish[key] = value.clone();
        }
        vec![update(start), update(finish)]
    }

    fn last(entries: &[(usize, NormalizedEntry)]) -> &NormalizedEntry {
        &entries.last().unwrap().1
    }

    #[test]
    fn a_command_keeps_its_output_and_exit_code() {
        let lines = call(
            "run_command",
            "execute",
            json!({"CommandLine": "false", "WaitMsBeforeAsync": 5000}),
            json!({
                "status": "completed",
                "rawOutput": {"output": "Created At: x\nCompleted At: y\nCommand exited with code 1.\n\nNo output from the command.", "exit_code": 1},
            }),
        );
        let entries = run(&lines);
        assert_eq!(entries[0].0, entries[1].0, "replaced in place");
        let entry = last(&entries);
        assert_eq!(entry.content, "false");
        match &unboxed(&entry.entry_type) {
            UnboxedTool {
                tool_name,
                action_type:
                    ActionType::CommandRun {
                        command,
                        result: Some(result),
                        ..
                    },
                status,
            } => {
                assert_eq!(tool_name, "run_command");
                assert_eq!(command, "false");
                assert_eq!(status, &ToolStatus::Success);
                assert_eq!(
                    result.exit_status,
                    Some(CommandExitStatus::ExitCode { code: 1 })
                );
            }
            other => panic!("unexpected entry: {other:?}"),
        }
    }

    #[test]
    fn command_output_drops_the_report_header_and_crlf() {
        let lines = call(
            "run_command",
            "execute",
            json!({"CommandLine": "ls"}),
            json!({
                "status": "completed",
                "rawOutput": {"output": "Created At: x\nCommand exited with code 0.\n\nCommand output:\nprobe.txt\r\n"},
            }),
        );
        let entries = run(&lines);
        assert!(matches!(
            tool_action(last(&entries)),
            ActionType::CommandRun { result: Some(result), .. }
                if result.output.as_deref() == Some("probe.txt\n")
        ));
    }

    #[test]
    fn an_edit_shows_the_diff_the_completion_carries() {
        let lines = call(
            "edit_file",
            "edit",
            json!({"Path": "/w/notes.txt", "Target": "line two", "Replacement": "line 2"}),
            json!({
                "status": "completed", "rawOutput": {},
                "content": [{"type": "diff", "path": "/w/notes.txt", "oldText": "line one\nline two\n", "newText": "line one\nline 2\n"}],
            }),
        );
        let entries = run(&lines);
        let entry = last(&entries);
        assert_eq!(entry.content, "/w/notes.txt");
        assert!(matches!(
            tool_action(entry),
            ActionType::FileEdit { path, changes }
                if path == "/w/notes.txt"
                    && matches!(&changes[..], [FileChange::Edit { unified_diff, .. }] if unified_diff.contains("+line 2"))
        ));
    }

    #[test]
    fn a_new_file_without_a_diff_shows_its_content() {
        let lines = call(
            "write_file",
            "edit",
            json!({"Path": "/w/probe.txt", "Content": "hello\n"}),
            json!({"status": "in_progress"}),
        );
        let entries = run(&lines);
        assert!(matches!(
            tool_action(last(&entries)),
            ActionType::FileEdit { changes, .. }
                if matches!(&changes[..], [FileChange::Write { content }] if content == "hello\n")
        ));
    }

    #[test]
    fn reads_and_step_lists_use_their_parameters() {
        let read = call(
            "read_file",
            "read",
            json!({"Path": "/w/notes.txt"}),
            json!({"status": "completed"}),
        );
        assert!(matches!(
            tool_action(last(&run(&read))),
            ActionType::FileRead { path } if path == "/w/notes.txt"
        ));

        let steps = call(
            "update_steps",
            "other",
            json!({"steps": [{"status": "done", "title": "Update notes"}, {"title": "Search"}]}),
            json!({"status": "completed"}),
        );
        assert!(matches!(
            tool_action(last(&run(&steps))),
            ActionType::TodoManagement { todos, .. }
                if todos.len() == 2 && todos[0].status == "done" && todos[1].status == "pending"
        ));
    }

    #[test]
    fn an_unknown_tool_keeps_its_arguments_and_failure() {
        let lines = call(
            "browser_subagent",
            "other",
            json!({"Task": "open the docs"}),
            json!({"status": "failed", "content": [{"type": "content", "content": {"type": "text", "text": "browser unavailable"}}]}),
        );
        let entries = run(&lines);
        match &unboxed(&last(&entries).entry_type) {
            UnboxedTool {
                tool_name,
                action_type:
                    ActionType::Tool {
                        arguments: Some(arguments),
                        result: Some(_),
                        ..
                    },
                status,
            } => {
                assert_eq!(tool_name, "browser_subagent");
                assert_eq!(arguments["Task"], "open the docs");
                assert_eq!(status, &ToolStatus::Failed);
            }
            other => panic!("unexpected entry: {other:?}"),
        }
    }

    #[test]
    fn ask_question_renders_answers_skipped_and_legacy_summary() {
        let params = json!({
            "questions": [{
                "question": "Which color?",
                "is_multi_select": false,
                "options": ["(Recommended) Red", "Blue"]
            }]
        });
        let legacy = call(
            "ask_question",
            "other",
            params.clone(),
            json!({"status": "pending"}),
        );
        let entries = run(&legacy);
        let entry = last(&entries);
        assert_eq!(entry.content, "Which color?");
        assert!(matches!(
            &unboxed(&entry.entry_type),
            UnboxedTool { tool_name, .. } if tool_name == "ask_question"
        ));

        let mut with_answer = legacy.clone();
        with_answer.push(crate::executors::acp::question_answer_line(
            "c1",
            json!({"answers": {"Which color?": "Blue"}}),
        ));
        let entries = run(&with_answer);
        let entry = last(&entries);
        assert_eq!(entry.content, "Which color?");
        match &unboxed(&entry.entry_type) {
            UnboxedTool {
                tool_name,
                action_type:
                    ActionType::Tool {
                        arguments: Some(arguments),
                        result: Some(result),
                        ..
                    },
                status,
            } => {
                assert_eq!(tool_name, QUESTION_TOOL);
                assert_eq!(arguments["questions"][0]["header"], "Antigravity");
                assert_eq!(
                    arguments["questions"][0]["options"][0]["label"],
                    "(Recommended) Red"
                );
                assert_eq!(arguments["questions"][0]["multiSelect"], false);
                assert_eq!(result.value, json!({"answers": {"Which color?": "Blue"}}));
                assert_eq!(status, &ToolStatus::Success);
            }
            other => panic!("unexpected entry: {other:?}"),
        }

        let mut skipped = legacy;
        skipped.push(crate::executors::acp::question_answer_line(
            "c1",
            json!({"skipped": true}),
        ));
        let entries = run(&skipped);
        assert!(matches!(
            &unboxed(&last(&entries).entry_type),
            UnboxedTool {
                tool_name,
                status: ToolStatus::Denied { reason: Some(reason) },
                ..
            } if tool_name == QUESTION_TOOL && reason == QUESTIONS_SKIPPED
        ));
    }
}
