//! A run's raw log read the way the app shows it: normalized by the agent that
//! wrote it into the conversation's entries. Every reader of what an agent said
//! (the conversation, a session's summary, the last exchange) goes through
//! here, so it holds for every agent alike.

use std::path::Path;

use db::models::TaskRun;
use executors::{ExecutorConfigs, StandardCodingAgentExecutor};
use log_types::{fold_conversation_patches, run_failure_patch, LogEntry, NormalizedEntryType};
use server_contract::{BaseCodingAgent, ExecutorProfileId};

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

/// The agent session id a run's log reports last, as its agent's normalizer
/// reads it.
pub(crate) fn session_id(run: Option<&TaskRun>, raw: &[LogEntry]) -> Option<String> {
    let worktree = run
        .and_then(|run| run.workspace_path.clone())
        .unwrap_or_else(|| ".".to_string());
    let executor = ExecutorConfigs::get_cached().get_coding_agent_or_default(&profile_of(run, raw));
    executor
        .replay_log_entries(raw, Path::new(&worktree))
        .into_iter()
        .rev()
        .find_map(|entry| match entry {
            LogEntry::SessionId(id) => Some(id),
            _ => None,
        })
}

/// The agent that wrote the log: the run's recorded agent. A run that
/// records none predates recording it; such a log is Codex's when it carries
/// Codex's event names, and Claude Code's otherwise (the oldest runs).
fn profile_of(run: Option<&TaskRun>, raw: &[LogEntry]) -> ExecutorProfileId {
    if let Some(profile) = run.and_then(|run| run.executor.as_ref()).cloned() {
        return profile;
    }
    ExecutorProfileId::new(if written_by_codex(raw) {
        BaseCodingAgent::Codex
    } else {
        BaseCodingAgent::ClaudeCode
    })
}

fn written_by_codex(raw: &[LogEntry]) -> bool {
    raw.iter()
        .any(|entry| matches!(entry, LogEntry::Stdout(line) if line.contains("codex/event")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn run_by(agent: BaseCodingAgent) -> TaskRun {
        let mut run = TaskRun::new_local(Uuid::new_v4(), None);
        run.executor = Some(ExecutorProfileId::new(agent));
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
        let hermes = run_by(BaseCodingAgent::Hermes);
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

    /// The recorded agent decides; a log's content never overrides it.
    #[test]
    fn the_agent_is_the_recorded_one() {
        let codex_line = LogEntry::Stdout("{\"method\":\"codex/event\"}".into());
        for agent in [
            BaseCodingAgent::Hermes,
            BaseCodingAgent::Pi,
            BaseCodingAgent::Gemini,
            BaseCodingAgent::Grok,
        ] {
            assert_eq!(
                profile_of(Some(&run_by(agent)), std::slice::from_ref(&codex_line)).executor,
                agent
            );
        }
    }

    /// A run older than recorded agents is read by what its lines are.
    #[test]
    fn a_run_without_a_recorded_agent_is_read_by_its_lines() {
        assert_eq!(profile_of(None, &[]).executor, BaseCodingAgent::ClaudeCode);
        let codex_line = LogEntry::Stdout("{\"method\":\"codex/event\"}".into());
        assert_eq!(
            profile_of(None, &[codex_line]).executor,
            BaseCodingAgent::Codex
        );
    }
}
