//! How Hermes' tool calls render.
//!
//! Hermes' tool calls carry no structured arguments: the title is
//! `<tool>: <preview>`, a command appears only as a `$ <command>` content
//! line, a target only in `locations`, and a finished command's result is a
//! small markdown block. The extraction below follows that rendering.

use log_types::{ActionType, CommandExitStatus, CommandRunResult, FileChange, ToolResult};
use serde_json::Value;

use crate::executors::acp::{
    ToolRender,
    protocol::{ToolCallContent, ToolCallFields},
};

/// The conversation entry for one Hermes tool call.
pub fn render(fields: &ToolCallFields, diffs: &[FileChange]) -> ToolRender {
    let view = ToolView::of(fields);
    ToolRender {
        name: view.name.clone(),
        action: view.action(diffs),
        summary: view.summary(),
    }
}

/// What chro can read out of one of Hermes' rendered tool calls.
struct ToolView<'a> {
    fields: &'a ToolCallFields,
    name: String,
    /// The title's preview: the call's input, not its name.
    target: Option<String>,
    texts: Vec<&'a str>,
}

impl<'a> ToolView<'a> {
    fn of(fields: &'a ToolCallFields) -> Self {
        let (name, target) = match fields.title.as_deref().and_then(split_title) {
            Some((name, target)) => (name.to_string(), target.map(str::to_string)),
            None => (
                fields
                    .title
                    .clone()
                    .or_else(|| fields.kind.clone())
                    .unwrap_or_else(|| "tool".to_string()),
                None,
            ),
        };
        let texts = fields
            .content
            .iter()
            .flatten()
            .filter_map(ToolCallContent::text)
            .collect();
        Self {
            fields,
            name,
            target,
            texts,
        }
    }

    fn raw_str(&self, key: &str) -> Option<String> {
        self.fields
            .raw_input
            .as_ref()?
            .get(key)?
            .as_str()
            .map(str::to_string)
    }

    fn path(&self) -> Option<String> {
        self.fields
            .locations
            .as_ref()
            .and_then(|locations| locations.first())
            .map(|location| location.path.clone())
            .or_else(|| self.raw_str("path"))
    }

    fn command(&self) -> Option<String> {
        self.raw_str("command")
            .or_else(|| {
                self.texts
                    .iter()
                    .find_map(|text| text.strip_prefix("$ ").map(str::to_string))
            })
            .or_else(|| self.target.clone())
    }

    fn finished(&self) -> bool {
        matches!(self.fields.status.as_deref(), Some("completed" | "failed"))
    }

    fn result_text(&self) -> Option<String> {
        if !self.finished() {
            return None;
        }
        let text = self.texts.join("\n");
        if !text.is_empty() {
            return Some(text);
        }
        match self.fields.raw_output.as_ref()? {
            Value::String(text) => Some(text.clone()),
            other => Some(other.to_string()),
        }
    }

    fn action(&self, diffs: &[FileChange]) -> ActionType {
        let target = || self.target.clone().unwrap_or_default();
        match self.fields.kind.as_deref() {
            Some("execute") if self.name == "terminal" || self.name == "process" => {
                ActionType::CommandRun {
                    description: None,
                    command: self.command().unwrap_or_default(),
                    result: self.result_text().map(|text| terminal_result(&text)),
                }
            }
            Some("read") if self.path().is_some() => ActionType::FileRead {
                path: self.path().unwrap_or_default(),
            },
            Some("edit" | "delete" | "move") if self.path().is_some() => ActionType::FileEdit {
                path: self.path().unwrap_or_default(),
                changes: diffs.to_vec(),
            },
            Some("search") => ActionType::Search { query: target() },
            Some("fetch") if self.name == "web_extract" || self.name == "browser_navigate" => {
                ActionType::WebFetch { url: target() }
            }
            _ => ActionType::Tool {
                tool_name: self.name.clone(),
                arguments: self
                    .fields
                    .raw_input
                    .clone()
                    .or_else(|| self.target.clone().map(Value::String)),
                result: self.result_text().map(ToolResult::markdown),
            },
        }
    }

    fn summary(&self) -> String {
        match self.fields.kind.as_deref() {
            Some("execute") if self.name == "terminal" => self.command(),
            Some("read" | "edit" | "delete" | "move") => self.path(),
            _ => None,
        }
        .or_else(|| self.fields.title.clone())
        .unwrap_or_else(|| self.name.clone())
    }
}

/// `terminal: ls -la` → (`terminal`, `ls -la`); a bare `todo` → (`todo`, none).
/// A title that does not start with a tool name is not split.
fn split_title(title: &str) -> Option<(&str, Option<&str>)> {
    let (name, rest) = match title.split_once(':') {
        Some((name, rest)) => (name, Some(rest.trim())),
        None => (title, None),
    };
    let mut chars = name.chars();
    let is_name = chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    is_name.then(|| (name, rest.filter(|rest| !rest.is_empty())))
}

/// Hermes renders a finished command as
/// `terminal result\n- **output:** <text>\n- **exit_code:** <n>` with optional
/// note lines after it. Anything else is kept as Hermes rendered it.
fn terminal_result(text: &str) -> CommandRunResult {
    const EXIT: &str = "\n- **exit_code:** ";
    let parsed = text
        .strip_prefix("terminal result")
        // Output that itself prints the exit-code line is ambiguous.
        .filter(|body| body.matches(EXIT).count() == 1)
        .and_then(|body| {
            let (head, tail) = body.split_once(EXIT)?;
            let code: i32 = tail.lines().next()?.trim().parse().ok()?;
            let output = head.strip_prefix("\n- **output:** ").unwrap_or("");
            Some((output.to_string(), code))
        });
    match parsed {
        Some((output, code)) => {
            CommandRunResult::new(Some(CommandExitStatus::ExitCode { code }), Some(output))
        }
        None => CommandRunResult::new(None, Some(text.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use log_types::{NormalizedEntry, ToolStatus};
    use serde_json::json;

    use super::*;
    use crate::executors::acp::normalize_logs::tests::{
        UnboxedTool, run_lines, tool_action, unboxed, update,
    };
    use crate::executors::hermes::PROFILE;

    fn run(lines: &[&str]) -> Vec<(usize, NormalizedEntry)> {
        run_lines(&PROFILE, lines)
    }

    #[test]
    fn terminal_call_reads_command_from_preview_and_result_block() {
        let start = update(json!({
            "sessionUpdate":"tool_call","toolCallId":"t1","title":"terminal: ls -la","kind":"execute","status":"pending",
            "content":[{"type":"content","content":{"type":"text","text":"$ ls -la"}}]
        }));
        let done = update(json!({
            "sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed",
            "content":[{"type":"content","content":{"type":"text","text":"terminal result\n- **output:** total 0\n- **exit_code:** 0"}}]
        }));
        let entries = run(&[&start, &done]);
        assert_eq!(entries[0].0, entries[1].0);
        let (_, finished) = &entries[1];
        assert_eq!(finished.content, "ls -la");
        match &unboxed(&finished.entry_type) {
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
                assert_eq!(tool_name, "terminal");
                assert_eq!(command, "ls -la");
                assert_eq!(status, &ToolStatus::Success);
                assert_eq!(result.output.as_deref(), Some("total 0"));
                assert_eq!(
                    result.exit_status,
                    Some(CommandExitStatus::ExitCode { code: 0 })
                );
            }
            other => panic!("unexpected entry: {other:?}"),
        }
    }

    #[test]
    fn unparseable_terminal_result_keeps_hermes_rendering() {
        let result = terminal_result(
            "terminal result\n- **output:** a\n- **exit_code:** 1\n- **exit_code:** 2",
        );
        assert_eq!(result.exit_status, None);
        assert!(result.output.unwrap().contains("**exit_code:** 2"));
    }

    #[test]
    fn edits_render_their_location_and_diff() {
        let start = update(json!({
            "sessionUpdate":"tool_call","toolCallId":"e1","title":"patch: src/a.rs","kind":"edit","status":"pending",
            "locations":[{"path":"/w/src/a.rs"}],
            "content":[{"type":"diff","path":"/w/src/a.rs","oldText":"foo","newText":"bar"}]
        }));
        let entries = run(&[&start]);
        assert_eq!(entries[0].1.content, "/w/src/a.rs");
        assert!(matches!(
            tool_action(&entries[0].1),
            ActionType::FileEdit { path, changes }
                if path == "/w/src/a.rs" && changes.len() == 1
        ));
    }

    #[test]
    fn unknown_tool_keeps_its_title_target_as_arguments() {
        let start = update(
            json!({"sessionUpdate":"tool_call","toolCallId":"m1","title":"memory: remember the port","kind":"other","status":"pending"}),
        );
        let entries = run(&[&start]);
        assert!(matches!(
            &unboxed(&entries[0].1.entry_type),
            UnboxedTool { tool_name, action_type: ActionType::Tool { arguments: Some(Value::String(target)), .. }, .. }
                if tool_name == "memory" && target == "remember the port"
        ));
    }

    #[test]
    fn title_split_requires_a_tool_name() {
        assert_eq!(split_title("terminal: ls"), Some(("terminal", Some("ls"))));
        assert_eq!(split_title("todo"), Some(("todo", None)));
        assert_eq!(split_title("Run tests: now"), None);
    }
}
