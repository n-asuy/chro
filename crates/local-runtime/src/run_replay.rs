//! A run's raw log read the way the app shows it: normalized by the agent that
//! wrote it into the conversation's entries. Every reader of what an agent said
//! (the conversation, a session's summary, the last exchange) goes through
//! here, so it holds for every agent alike.

use std::path::Path;

use db::models::TaskRun;
use executors::{BaseCodingAgent, ExecutorConfigs, ExecutorProfileId, StandardCodingAgentExecutor};
use log_types::{fold_conversation_patches, run_failure_patch, LogEntry, NormalizedEntryType};

/// The conversation patches of a finished run, ending with `Finished`. A run
/// chro failed itself ends with the reason it recorded.
pub(crate) fn replay_run(run: Option<&TaskRun>, raw: &[LogEntry]) -> Vec<LogEntry> {
    let worktree = run
        .and_then(|run| run.workspace_path.clone())
        .unwrap_or_else(|| ".".to_string());
    let executor = ExecutorConfigs::get_cached().get_coding_agent_or_default(&profile_of(run, raw));
    let mut normalized = executor.replay_log_entries(raw, Path::new(&worktree));
    normalized.retain(|entry| matches!(entry, LogEntry::JsonPatch(_)));
    if let Some(reason) = run.and_then(|run| run.failure.as_deref()) {
        let failure = run_failure_patch(&normalized, reason);
        normalized.push(LogEntry::from(failure));
    }
    normalized.push(LogEntry::Finished);
    normalized
}

/// The agent's last reply in a run, as the conversation shows it.
pub(crate) fn final_reply(run: Option<&TaskRun>, raw: &[LogEntry]) -> Option<String> {
    if raw.is_empty() {
        return None;
    }
    let replay = replay_run(run, raw);
    let patches = replay.iter().filter_map(|entry| match entry {
        LogEntry::JsonPatch(patch) => Some(patch),
        _ => None,
    });
    fold_conversation_patches(patches)
        .into_iter()
        .rev()
        .find(|entry| {
            entry.entry_type == NormalizedEntryType::AssistantMessage
                && !entry.content.trim().is_empty()
        })
        .map(|entry| entry.content.trim().to_string())
}

/// The agent that wrote the log: the run's recorded profile, else what its
/// label or its lines say, else Claude Code (the oldest runs carry no label).
fn profile_of(run: Option<&TaskRun>, raw: &[LogEntry]) -> ExecutorProfileId {
    let label = run.and_then(|run| run.executor_label.as_deref());
    let recorded = label.and_then(|label| serde_json::from_str::<ExecutorProfileId>(label).ok());
    let mut kind = recorded
        .as_ref()
        .map(|profile| profile.executor)
        .or_else(|| kind_from_label(label))
        .unwrap_or(BaseCodingAgent::ClaudeCode);
    if written_by_codex(raw) {
        kind = BaseCodingAgent::Codex;
    }
    recorded
        .filter(|profile| profile.executor == kind)
        .unwrap_or_else(|| ExecutorProfileId::new(kind))
}

fn kind_from_label(label: Option<&str>) -> Option<BaseCodingAgent> {
    let raw = label?.trim();
    let decoded = if raw.starts_with('"') {
        serde_json::from_str::<String>(raw).unwrap_or_else(|_| raw.to_string())
    } else {
        raw.to_string()
    };
    let label = decoded.trim();
    if label.is_empty() {
        return None;
    }
    if label.starts_with('{') {
        if let Ok(profile) = serde_json::from_str::<ExecutorProfileId>(label) {
            return Some(profile.executor);
        }
    }
    let base = label
        .split(':')
        .next()
        .unwrap_or(label)
        .replace('-', "_")
        .to_ascii_lowercase();
    match base.as_str() {
        "claude" | "claude_code" => Some(BaseCodingAgent::ClaudeCode),
        "codex" => Some(BaseCodingAgent::Codex),
        "pi" => Some(BaseCodingAgent::Pi),
        "gemini" => Some(BaseCodingAgent::Gemini),
        "grok" => Some(BaseCodingAgent::Grok),
        "antigravity" | "agy" => Some(BaseCodingAgent::Antigravity),
        "hermes" => Some(BaseCodingAgent::Hermes),
        _ => None,
    }
}

fn written_by_codex(raw: &[LogEntry]) -> bool {
    raw.iter()
        .any(|entry| matches!(entry, LogEntry::Stdout(line) if line.contains("codex/event")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn run_by(label: &str) -> TaskRun {
        let mut run = TaskRun::new_local(Uuid::new_v4(), None);
        run.executor_label = Some(label.to_string());
        run
    }

    fn claude_reply(text: &str) -> LogEntry {
        LogEntry::Stdout(format!(
            "{}\n",
            serde_json::json!({
                "type": "assistant",
                "message": {"role": "assistant", "content": [{"type": "text", "text": text}]},
            })
        ))
    }

    fn hermes_chunk(text: &str) -> LogEntry {
        LogEntry::Stdout(
            serde_json::json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {"sessionId": "s", "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": text},
                }},
            })
            .to_string(),
        )
    }

    #[test]
    fn the_last_reply_is_read_for_every_agent() {
        let hermes = run_by(r#"{"executor":"HERMES"}"#);
        let raw = [
            LogEntry::UserPrompt("check".into()),
            hermes_chunk("tokio "),
            hermes_chunk("1.48.3 is listed."),
        ];
        assert_eq!(
            final_reply(Some(&hermes), &raw).as_deref(),
            Some("tokio 1.48.3 is listed.")
        );
        let raw = [claude_reply("First"), claude_reply("Second")];
        assert_eq!(final_reply(None, &raw).as_deref(), Some("Second"));
    }

    #[test]
    fn a_run_without_a_reply_has_none() {
        assert_eq!(final_reply(None, &[]), None);
        assert_eq!(
            final_reply(None, &[LogEntry::UserPrompt("go".into())]),
            None
        );
    }

    #[test]
    fn the_agent_comes_from_the_profile_the_label_or_the_lines() {
        assert_eq!(
            profile_of(Some(&run_by("hermes")), &[]).executor,
            BaseCodingAgent::Hermes
        );
        assert_eq!(
            profile_of(Some(&run_by("\"pi:default\"")), &[]).executor,
            BaseCodingAgent::Pi
        );
        for (label, agent) in [
            ("gemini", BaseCodingAgent::Gemini),
            ("grok", BaseCodingAgent::Grok),
        ] {
            assert_eq!(profile_of(Some(&run_by(label)), &[]).executor, agent);
        }
        assert_eq!(profile_of(None, &[]).executor, BaseCodingAgent::ClaudeCode);
        let codex_line = LogEntry::Stdout("{\"method\":\"codex/event\"}".into());
        assert_eq!(
            profile_of(None, &[codex_line]).executor,
            BaseCodingAgent::Codex
        );
    }
}
