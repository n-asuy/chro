//! Translate provider payloads before running the same rules as dry-run.
use serde_json::Value;
use server_contract::{
    plugins::{ActionKind, PolicyAction},
    AutomationTrigger,
};
use std::path::Path;

pub(crate) fn origin(trigger: &AutomationTrigger) -> String {
    if let Some(selected) = trigger.as_plugin() {
        return format!("plugin:{}", selected.plugin);
    }
    match trigger {
        AutomationTrigger::SlackMention { .. } => "slack".into(),
        _ => trigger.as_str().to_owned(),
    }
}

pub(crate) fn external(
    action: &str,
    destination: &str,
    contents: &str,
    origin: &str,
) -> Vec<PolicyAction> {
    let mut proposal = PolicyAction::new(ActionKind::ExternalWrite, origin);
    proposal.destination = destination.into();
    proposal.contents = contents.into();
    let mut actions = vec![proposal.clone()];
    let words = action.split_whitespace().collect::<Vec<_>>();
    if action == "push" || action == "git_push" || words.windows(2).any(|w| w == ["git", "push"]) {
        proposal.kind = ActionKind::Push;
        actions.push(proposal.clone());
    }
    if matches!(action, "pr_create" | "create_pr" | "create_pull_request")
        || words.windows(3).any(|w| w == ["gh", "pr", "create"])
    {
        proposal.kind = ActionKind::PrCreate;
        actions.push(proposal);
    }
    actions
}

fn file(path: &str, change: &Value, origin: &str, root: &str) -> PolicyAction {
    let mut a = PolicyAction::new(ActionKind::FileChange, origin);
    a.path = Path::new(path)
        .strip_prefix(root)
        .unwrap_or(Path::new(path))
        .to_string_lossy()
        .trim_start_matches("./")
        .into();
    let diff = change["diff"]
        .as_str()
        .or_else(|| change["unified_diff"].as_str())
        .or_else(|| change["unifiedDiff"].as_str());
    a.added = if let Some(content) = change["content"]
        .as_str()
        .or_else(|| change["new_string"].as_str())
    {
        content.into()
    } else if change["kind"]["type"] == "add" {
        diff.unwrap_or_default().into()
    } else {
        diff.unwrap_or_default()
            .lines()
            .filter_map(|s| s.strip_prefix('+'))
            .collect::<Vec<_>>()
            .join("\n")
    };
    a
}

pub(crate) fn tool_actions(
    tool: &str,
    input: &Value,
    origin: &str,
    root: &str,
) -> Vec<PolicyAction> {
    let mut actions = vec![];
    match tool.to_ascii_lowercase().as_str() {
        "bash" | "exec_command" | "shell" => {
            let mut command = PolicyAction::new(ActionKind::Command, origin);
            command.command = match &input["command"] {
                Value::String(s) => s.clone(),
                Value::Array(values) => values
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => input["commandActions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["command"].as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            };
            let writes = external(&command.command, &command.command, "", origin);
            if writes.len() > 1 {
                actions.extend(writes.into_iter().map(|mut a| {
                    a.command = command.command.clone();
                    a
                }))
            }
            actions.push(command);
        }
        "edit" | "write" | "multiedit" | "apply_patch" => {
            let path = input["file_path"]
                .as_str()
                .or_else(|| input["path"].as_str())
                .unwrap_or_default();
            if let Some(changes) = input["changes"].as_array() {
                for c in changes {
                    actions.push(file(
                        c["path"].as_str().unwrap_or_default(),
                        c,
                        origin,
                        root,
                    ))
                }
            } else if let Some(changes) = input["fileChanges"]
                .as_object()
                .or_else(|| input["file_changes"].as_object())
                .or_else(|| input["changes"].as_object())
            {
                for (path, c) in changes {
                    actions.push(file(path, c, origin, root))
                }
            } else if let Some(edits) = input["edits"].as_array() {
                for c in edits {
                    actions.push(file(path, c, origin, root))
                }
            }
            if actions.is_empty() {
                actions.push(file(path, input, origin, root))
            }
        }
        name if name.starts_with("mcp__") || name == "codex.mcp_tool_call" => {
            let operation = if name.ends_with("create_pull_request") {
                "pr_create"
            } else {
                name
            };
            actions = external(operation, tool, &input.to_string(), origin);
        }
        _ => (),
    }
    actions
}
