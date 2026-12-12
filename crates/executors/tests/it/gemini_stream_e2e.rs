//! End-to-end check of the Gemini executor against a scripted fake CLI.
//!
//! The fake replays a `--output-format stream-json` transcript captured from
//! gemini 0.50.0 and echoes what it received (argv, stdin prompt, trust env),
//! so the test proves the spawn contract and the normalizer together: the
//! prompt travels over stdin, the headless flags are set, and the captured
//! events render into the expected conversation entries.

#[cfg(unix)]
use executors::{
    ExecutionEnv, Gemini, RepoContext, RunOutcome, StandardCodingAgentExecutor, TurnReport,
};
#[cfg(unix)]
use log_types::{
    ActionType, LogEntry, NormalizedEntryType, ToolStatus, extract_normalized_entry_from_patch,
};

#[cfg(unix)]
const FAKE_GEMINI: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$@" > "$FAKE_ARGV_FILE"
prompt=$(cat)
printf '%s\n' '{"type":"init","timestamp":"2026-09-14T04:26:41.909Z","session_id":"2edee550-b61f-4555-a36e-742470e9137e","model":"auto"}'
printf '{"type":"message","timestamp":"t","role":"user","content":"%s"}\n' "$prompt"
printf '%s\n' "trust=$GEMINI_CLI_TRUST_WORKSPACE"
printf '%s\n' '{"type":"tool_use","timestamp":"t","tool_name":"run_shell_command","tool_id":"run_shell_command__call_1","parameters":{"command":"ls","description":"List files"}}'
printf '%s\n' '{"type":"tool_result","timestamp":"t","tool_id":"run_shell_command__call_1","status":"success","output":"hello.txt\nREADME.md"}'
printf '%s\n' '{"type":"message","timestamp":"t","role":"assistant","content":"O","delta":true}'
printf '%s\n' '{"type":"message","timestamp":"t","role":"assistant","content":"K","delta":true}'
printf '%s\n' '{"type":"result","timestamp":"t","status":"success","stats":{"total_tokens":42,"tool_calls":1}}'
"#;

#[cfg(unix)]
use super::support::{drain, shell_quoted, write_script};

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn prompt_travels_over_stdin_and_transcript_normalizes() {
    let dir = std::env::temp_dir().join(format!("chro-gemini-e2e-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = write_script(&dir, "fake-gemini.sh", FAKE_GEMINI);
    let argv_file = dir.join("argv.txt");

    let mut gemini = Gemini::default();
    gemini.cmd.base_command_override = Some(shell_quoted(&fake));
    let mut env = ExecutionEnv::new(RepoContext::new(dir.clone(), vec![]), false, String::new());
    env.insert("FAKE_ARGV_FILE", argv_file.to_string_lossy().into_owned());

    let mut spawned = gemini
        .spawn_follow_up(
            &dir,
            "say ok",
            "2edee550-b61f-4555-a36e-742470e9137e",
            None,
            &env,
        )
        .await
        .expect("spawn");
    let stdout = spawned.child.take_stdout().expect("stdout");
    let lines = tokio::time::timeout(std::time::Duration::from_secs(20), drain(stdout))
        .await
        .expect("fake gemini never exited");
    let _ = spawned.child.terminate().await;
    let TurnReport::Protocol(outcome) = spawned.report else {
        panic!("gemini reports its turn's outcome from its result event");
    };
    assert_eq!(outcome.await, Ok(RunOutcome::Succeeded));

    let argv = std::fs::read_to_string(&argv_file).expect("fake recorded argv");
    let argv: Vec<&str> = argv.lines().collect();
    assert!(argv.windows(2).any(|w| w == ["--prompt", ""]), "{argv:?}");
    assert!(
        argv.windows(2)
            .any(|w| w == ["--output-format", "stream-json"]),
        "{argv:?}"
    );
    assert!(
        argv.windows(2).any(|w| w == ["--approval-mode", "yolo"]),
        "{argv:?}"
    );
    assert!(
        argv.windows(2)
            .any(|w| w == ["--resume", "2edee550-b61f-4555-a36e-742470e9137e"]),
        "{argv:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains(r#""role":"user","content":"say ok""#)),
        "prompt must arrive on stdin: {lines:?}"
    );
    assert!(lines.iter().any(|l| l == "trust=true"), "{lines:?}");

    let entries: Vec<LogEntry> = std::iter::once(LogEntry::UserPrompt("say ok".into()))
        .chain(lines.iter().map(|l| LogEntry::Stdout(l.clone())))
        .chain(std::iter::once(LogEntry::Finished))
        .collect();
    let replayed = gemini.replay_log_entries(&entries, &dir);

    assert!(
        replayed.iter().any(
            |e| matches!(e, LogEntry::SessionId(id) if id == "2edee550-b61f-4555-a36e-742470e9137e")
        ),
        "session id must be surfaced from init"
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
    let last_by_index = |idx: usize| {
        rendered
            .iter()
            .rev()
            .find(|(i, _)| *i == idx)
            .map(|(_, e)| e.clone())
    };

    assert!(matches!(
        last_by_index(0).unwrap().entry_type,
        NormalizedEntryType::UserMessage
    ));
    assert!(matches!(
        last_by_index(1).unwrap().entry_type,
        NormalizedEntryType::SystemMessage
    ));
    let tool = last_by_index(2).unwrap();
    match tool.entry_type {
        NormalizedEntryType::ToolUse {
            action_type,
            status,
            ..
        } => {
            assert_eq!(status, ToolStatus::Success);
            let ActionType::CommandRun {
                command,
                result: Some(run),
                ..
            } = *action_type
            else {
                panic!("expected command run");
            };
            assert_eq!(command, "ls");
            assert_eq!(run.output.as_deref(), Some("hello.txt\nREADME.md"));
        }
        other => panic!("unexpected: {other:?}"),
    }
    let answer = last_by_index(3).unwrap();
    assert!(matches!(
        answer.entry_type,
        NormalizedEntryType::AssistantMessage
    ));
    assert_eq!(answer.content, "OK");

    std::fs::remove_dir_all(&dir).ok();
}
