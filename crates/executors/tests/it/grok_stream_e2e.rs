//! End-to-end check of the Grok executor against a scripted fake CLI.
//!
//! The fake replays a `--output-format streaming-messages-json` transcript
//! captured from grok 1.0.5 (deltas, then `message_stop`, then the complete
//! `assistant` line, the order grok 1.0.30 still uses) and records its argv, so the test proves the
//! spawn contract (prompt on argv, headless flags, resume and fork flags) and
//! that the Claude-compatible stream renders Grok's tool dialect correctly.

#[cfg(unix)]
use std::path::{Path, PathBuf};

#[cfg(unix)]
use executors::{ExecutionEnv, Grok, RepoContext, StandardCodingAgentExecutor};
#[cfg(unix)]
use log_types::{
    ActionType, CommandExitStatus, LogEntry, NormalizedEntryType, ToolStatus,
    extract_normalized_entry_from_patch,
};

#[cfg(unix)]
const FAKE_GROK: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$@" > "$FAKE_ARGV_FILE"
printf '%s\n' '{"type":"system","subtype":"init","session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff","apiKeySource":"oauth","model":"grok-4.6","cwd":"/w","permissionMode":"bypassPermissions","tools":["run_terminal_command","read_file"],"slash_commands":[]}'
printf '%s\n' '{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_0","type":"message","role":"assistant","model":"grok-4.6","content":[]}},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff"}'
printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff"}'
printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"List first."}},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff"}'
printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_stop","index":0},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff"}'
printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"call-1","name":"run_terminal_command","input":{}}},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff"}'
printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_stop","index":1},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff"}'
printf '%s\n' '{"type":"stream_event","event":{"type":"message_stop"},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff"}'
printf '%s\n' '{"type":"assistant","message":{"id":"msg_0","type":"message","role":"assistant","model":"grok-4.6","content":[{"type":"thinking","thinking":"List first.","signature":"x"},{"type":"tool_use","id":"call-1","name":"run_terminal_command","input":{"command":"ls","description":"List files in current directory"}}],"stop_reason":"tool_use","stop_sequence":null,"usage":{"input_tokens":1,"output_tokens":1}},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff","uuid":"u1"}'
printf '%s\n' '{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"call-1","content":"{\"type\":\"Bash\",\"output\":[104,101,108,108,111,46,116,120,116,10],\"output_for_prompt\":\"exit: 0\\nhello.txt\\n\",\"exit_code\":0,\"command\":\"ls\",\"truncated\":false}","is_error":false}]},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff","uuid":"u2"}'
printf '%s\n' '{"type":"stream_event","event":{"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"grok-4.6","content":[]}},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff"}'
printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff"}'
printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"done"}},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff"}'
printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_stop","index":0},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff"}'
printf '%s\n' '{"type":"stream_event","event":{"type":"message_stop"},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff"}'
printf '%s\n' '{"type":"assistant","message":{"id":"msg_1","type":"message","role":"assistant","model":"grok-4.6","content":[{"type":"text","text":"done"}],"stop_reason":"end_turn","stop_sequence":null,"usage":{"input_tokens":1,"output_tokens":1}},"parent_tool_use_id":null,"session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff","uuid":"u3"}'
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"duration_ms":10,"num_turns":2,"result":"done","stop_reason":"end_turn","session_id":"01a09e2d-f356-7923-87cf-3a496be8ccff","uuid":"u4"}'
"#;

#[cfg(unix)]
use super::support::{drain, shell_quoted, write_script};

#[cfg(unix)]
fn fake_grok(dir: &Path) -> (Grok, ExecutionEnv, PathBuf) {
    let fake = write_script(dir, "fake-grok.sh", FAKE_GROK);
    let argv_file = dir.join(format!("argv-{}.txt", uuid::Uuid::new_v4()));
    let mut grok = Grok::default();
    // The stand-in is a Bash transcript, not a binary under test. Invoke its
    // interpreter explicitly so immediate execution on Linux overlayfs does
    // not race a recently closed writable script inode (ETXTBSY).
    grok.cmd.base_command_override = Some(format!("bash {}", shell_quoted(&fake)));
    let mut env = ExecutionEnv::new(
        RepoContext::new(dir.to_path_buf(), vec![]),
        false,
        String::new(),
    );
    env.insert("FAKE_ARGV_FILE", argv_file.to_string_lossy().into_owned());
    (grok, env, argv_file)
}

#[cfg(unix)]
fn argv(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .expect("fake recorded argv")
        .lines()
        .map(str::to_owned)
        .collect()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn prompt_travels_on_argv_and_transcript_normalizes() {
    let dir = std::env::temp_dir().join(format!("chro-grok-e2e-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let (grok, env, argv_file) = fake_grok(&dir);

    let mut spawned = grok
        .spawn(&dir, "list the files", &env)
        .await
        .expect("spawn");
    let stdout = spawned.child.take_stdout().expect("stdout");
    let lines = tokio::time::timeout(std::time::Duration::from_secs(20), drain(stdout))
        .await
        .expect("fake grok never exited");
    let _ = spawned.child.terminate().await;
    let executors::TurnReport::Protocol(outcome) = spawned.report else {
        panic!("grok reports its turn's outcome from its result line");
    };
    assert_eq!(outcome.await, Ok(executors::RunOutcome::Succeeded));

    let argv = argv(&argv_file);
    assert!(
        argv.windows(2)
            .any(|w| w == ["--output-format", "streaming-messages-json"]),
        "{argv:?}"
    );
    assert!(
        argv.iter().any(|a| a == "--include-partial-messages"),
        "{argv:?}"
    );
    assert!(
        argv.windows(2)
            .any(|w| w == ["--permission-mode", "bypassPermissions"]),
        "{argv:?}"
    );
    assert!(
        argv.windows(2).any(|w| w == ["--single", "list the files"]),
        "{argv:?}"
    );
    assert!(!argv.iter().any(|a| a == "--resume"), "{argv:?}");

    let entries: Vec<LogEntry> = std::iter::once(LogEntry::UserPrompt("list the files".into()))
        .chain(lines.iter().map(|l| LogEntry::Stdout(l.clone())))
        .chain(std::iter::once(LogEntry::Finished))
        .collect();
    let replayed = grok.replay_log_entries(&entries, &dir);
    assert!(
        replayed.iter().any(
            |e| matches!(e, LogEntry::SessionId(id) if id == "01a09e2d-f356-7923-87cf-3a496be8ccff")
        ),
        "session id must be surfaced from the stream"
    );
    let rendered: Vec<_> = replayed
        .iter()
        .filter_map(|e| match e {
            LogEntry::JsonPatch(value) => serde_json::from_value(value.clone())
                .ok()
                .and_then(|patch| extract_normalized_entry_from_patch(&patch)),
            _ => None,
        })
        .collect();

    let tool = rendered
        .iter()
        .rev()
        .find(|(_, e)| matches!(e.entry_type, NormalizedEntryType::ToolUse { .. }))
        .map(|(_, e)| e.clone())
        .expect("tool entry");
    match tool.entry_type {
        NormalizedEntryType::ToolUse {
            tool_name,
            action_type,
            status,
        } => {
            assert_eq!(tool_name, "Bash");
            assert_eq!(status, ToolStatus::Success);
            let ActionType::CommandRun {
                command,
                result: Some(run),
                ..
            } = *action_type
            else {
                panic!("expected command run with result");
            };
            assert_eq!(command, "ls");
            assert_eq!(
                run.exit_status,
                Some(CommandExitStatus::ExitCode { code: 0 })
            );
            assert_eq!(run.output.as_deref(), Some("hello.txt\n"));
        }
        other => panic!("unexpected: {other:?}"),
    }
    // Streamed blocks and the complete message that follows them are one
    // entry each, not two.
    let shown: std::collections::BTreeMap<usize, _> = rendered
        .iter()
        .filter(|(_, e)| {
            matches!(
                e.entry_type,
                NormalizedEntryType::Thinking | NormalizedEntryType::AssistantMessage
            )
        })
        .map(|(index, e)| (*index, e.content.as_str()))
        .collect();
    assert_eq!(
        shown.into_values().collect::<Vec<_>>(),
        ["List first.", "done"],
        "{rendered:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn follow_up_resumes_and_fork_branches_the_session() {
    let dir = std::env::temp_dir().join(format!("chro-grok-e2e-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();

    let (grok, env, argv_file) = fake_grok(&dir);
    let mut spawned = grok
        .spawn_follow_up(&dir, "continue", "sess-1", None, &env)
        .await
        .expect("spawn follow-up");
    let _ = drain(spawned.child.take_stdout().expect("stdout")).await;
    let _ = spawned.child.terminate().await;
    let follow_up = argv(&argv_file);
    assert!(
        follow_up.windows(2).any(|w| w == ["--resume", "sess-1"]),
        "{follow_up:?}"
    );
    assert!(
        !follow_up.iter().any(|a| a == "--fork-session"),
        "{follow_up:?}"
    );

    let (grok, env, argv_file) = fake_grok(&dir);
    let mut spawned = grok
        .spawn_fork(&dir, "branch", "sess-1", &env)
        .await
        .expect("spawn fork");
    let _ = drain(spawned.child.take_stdout().expect("stdout")).await;
    let _ = spawned.child.terminate().await;
    let fork = argv(&argv_file);
    assert!(
        fork.windows(2).any(|w| w == ["--resume", "sess-1"]),
        "{fork:?}"
    );
    assert!(fork.iter().any(|a| a == "--fork-session"), "{fork:?}");
    assert!(
        fork.windows(2).any(|w| w == ["--single", "branch"]),
        "{fork:?}"
    );

    std::fs::remove_dir_all(&dir).ok();
}
