//! The Hermes executor against a scripted stand-in for `hermes acp`.
//!
//! The fake speaks just enough ACP (JSON-RPC over stdio) to drive one run:
//! it answers by echoing each request's id, and its behaviour on
//! `session/prompt` is chosen per test through `FAKE_MODE`.

#![cfg(unix)]

use super::support::{shell_quoted, write_script};
use std::time::Duration;

use executors::{
    ExecutionEnv, Hermes, RepoContext, RunOutcome, SpawnedChild, StandardCodingAgentExecutor,
    TurnReport, env::SESSION_IDENTITY_ENV,
};
use tokio::io::{AsyncBufReadExt, BufReader};

const FAKE_HERMES: &str = r#"#!/usr/bin/env bash
env | grep '^CHRO_' > "$FAKE_DIR/identity" || true
reply() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
chunk() { printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-sess","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"%s"}}}}\n' "$1"; }
prompt_id=
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      reply "$id" '{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"resume":{},"fork":{}}}}' ;;
    *'"method":"session/new"'*)
      reply "$id" '{"sessionId":"fake-sess"}' ;;
    *'"method":"session/resume"'*)
      # Hermes replays the stored history before answering a resume.
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-sess","update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"earlier prompt"}}}}'
      printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-sess","update":{"sessionUpdate":"tool_call","toolCallId":"old-call","title":"read: README.md","kind":"read","status":"completed"}}}'
      chunk "earlier reply"
      reply "$id" '{}' ;;
    *'"method":"session/set_mode"'*)
      printf '%s\n' "$line" > "$FAKE_DIR/mode"
      reply "$id" '{}' ;;
    *'"method":"session/prompt"'*)
      prompt_id=$id
      printf '%s\n' "$line" > "$FAKE_DIR/prompt"
      printf 'prompt\n' > /dev/tcp/127.0.0.1/$FAKE_READY_PORT
      case "$FAKE_MODE" in
        reply)
          chunk "hi from fake hermes"
          reply "$prompt_id" '{"stopReason":"end_turn"}' ;;
        hang) ;;
        silent-failure)
          [ "$PYTHONUNBUFFERED" = 1 ] || exit 3
          printf '%s\n' 'Anthropic 401 - authentication failed.' '   Check ANTHROPIC_TOKEN in ~/.hermes/.env'
          reply "$prompt_id" '{"stopReason":"end_turn"}' ;;
        permission)
          printf '%s\n' '{"jsonrpc":"2.0","id":0,"method":"session/request_permission","params":{"sessionId":"fake-sess","toolCall":{"toolCallId":"perm-check-1","title":"rm -rf build","kind":"execute"},"options":[{"optionId":"allow_once","kind":"allow_once","name":"Allow once"},{"optionId":"deny","kind":"reject_once","name":"Deny"}]}}' ;;
      esac ;;
    *'"method":"session/cancel"'*)
      touch "$FAKE_DIR/cancelled"
      reply "$prompt_id" '{"stopReason":"cancelled"}' ;;
    *'"result":{"outcome"'*)
      printf '%s\n' "$line" > "$FAKE_DIR/permission"
      reply "$prompt_id" '{"stopReason":"end_turn"}' ;;
  esac
done
"#;

struct Fixture {
    dir: std::path::PathBuf,
    ready: tokio::net::TcpListener,
}

impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("chro-hermes-e2e-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        write_script(&dir, "fake-hermes.sh", FAKE_HERMES);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        Self {
            dir,
            ready: tokio::net::TcpListener::from_std(listener).unwrap(),
        }
    }

    fn hermes(&self) -> Hermes {
        let mut hermes = Hermes::default();
        hermes.cmd.base_command_override = Some(format!(
            "bash {}",
            shell_quoted(&self.dir.join("fake-hermes.sh"))
        ));
        hermes
    }

    fn env(&self, mode: &str) -> ExecutionEnv {
        let mut env = ExecutionEnv::new(
            RepoContext::new(self.dir.clone(), vec![]),
            false,
            String::new(),
        );
        env.insert("FAKE_DIR", self.dir.to_string_lossy());
        env.insert("FAKE_MODE", mode);
        env.insert(
            "FAKE_READY_PORT",
            self.ready.local_addr().unwrap().port().to_string(),
        );
        for key in SESSION_IDENTITY_ENV {
            env.insert(key, "must-not-reach-hermes");
        }
        env
    }

    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join(name)).ok()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

async fn wait_exit(spawned: &mut SpawnedChild) -> RunOutcome {
    let signal = take_report(spawned);
    tokio::time::timeout(Duration::from_secs(10), signal)
        .await
        .expect("exit signal never fired")
        .expect("the turn ended without an outcome")
}

/// Terminate the process as the container does after the exit signal, then
/// read the synthetic stdout to EOF. A leaked client handle hangs this.
async fn finish(mut spawned: SpawnedChild) -> Vec<String> {
    let stdout = spawned.child.take_stdout().expect("synthetic stdout");
    spawned.child.terminate().await.unwrap();
    let drain = async {
        let mut lines = BufReader::new(stdout).lines();
        let mut out = Vec::new();
        while let Some(line) = lines.next_line().await.unwrap() {
            out.push(line);
        }
        out
    };
    tokio::time::timeout(Duration::from_secs(10), drain)
        .await
        .expect("synthetic stdout never reached EOF: a client handle leaked")
}

async fn wait_for_prompt(fixture: &Fixture) {
    use tokio::io::AsyncReadExt;
    tokio::time::timeout(Duration::from_secs(5), async {
        let (mut stream, _) = fixture.ready.accept().await.unwrap();
        let mut event = String::new();
        stream.read_to_string(&mut event).await.unwrap();
        assert_eq!(event, "prompt\n");
    })
    .await
    .expect("fake never received the active prompt");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_opens_a_session_streams_the_reply_and_settles() {
    let fixture = Fixture::new();
    let mut spawned = fixture
        .hermes()
        .spawn(&fixture.dir, "say hi", &fixture.env("reply"))
        .await
        .expect("spawn");

    assert!(matches!(
        wait_exit(&mut spawned).await,
        RunOutcome::Succeeded
    ));
    let lines = finish(spawned).await;
    assert!(
        lines
            .iter()
            .any(|l| l.contains(r#""chro_hermes_session_id":"fake-sess""#)),
        "session id marker missing: {lines:?}"
    );
    assert!(lines.iter().any(|l| l.contains("hi from fake hermes")));
    assert!(
        fixture
            .read("mode")
            .unwrap()
            .contains(r#""modeId":"dont_ask""#),
        "an unattended run lets Hermes edit without asking"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn hermes_never_inherits_the_session_identity() {
    let fixture = Fixture::new();
    let mut spawned = fixture
        .hermes()
        .spawn(&fixture.dir, "say hi", &fixture.env("reply"))
        .await
        .expect("spawn");
    wait_exit(&mut spawned).await;
    finish(spawned).await;
    let seen = fixture.read("identity").expect("environment recorded");
    for key in SESSION_IDENTITY_ENV {
        assert!(
            !seen
                .lines()
                .any(|line| line.starts_with(&format!("{key}="))),
            "{key} reached hermes: {seen}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_cancels_the_turn_in_hermes_before_the_run_ends() {
    let fixture = Fixture::new();
    let mut spawned = fixture
        .hermes()
        .spawn(&fixture.dir, "work forever", &fixture.env("hang"))
        .await
        .expect("spawn");
    assert!(
        spawned.stop_grace.is_some(),
        "the container must wait for the cancel"
    );
    // Opening the session still awaits set_mode's reply after the fake records
    // "mode". Cancel only once a prompt is in flight; stopping during opening
    // correctly has no active turn to send session/cancel to.
    wait_for_prompt(&fixture).await;

    spawned.cancel.as_ref().expect("cancel token").cancel();
    assert!(matches!(
        wait_exit(&mut spawned).await,
        RunOutcome::Cancelled
    ));
    assert!(
        fixture.read("cancelled").is_some(),
        "session/cancel never reached hermes"
    );
    finish(spawned).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unattended_run_allows_a_flagged_command_once() {
    let fixture = Fixture::new();
    let mut spawned = fixture
        .hermes()
        .spawn(&fixture.dir, "clean up", &fixture.env("permission"))
        .await
        .expect("spawn");
    assert!(matches!(
        wait_exit(&mut spawned).await,
        RunOutcome::Succeeded
    ));
    let answer = fixture.read("permission").expect("permission answered");
    assert!(answer.contains(r#""optionId":"allow_once""#), "{answer}");
    assert!(
        answer.contains(r#""id":0"#),
        "answered with the request's id: {answer}"
    );
    finish(spawned).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_ends_silently_fails_with_what_hermes_printed() {
    let fixture = Fixture::new();
    let mut spawned = fixture
        .hermes()
        .spawn(&fixture.dir, "say hi", &fixture.env("silent-failure"))
        .await
        .expect("spawn");
    assert!(matches!(
        wait_exit(&mut spawned).await,
        RunOutcome::Failed { .. }
    ));
    let lines = finish(spawned).await;
    let error = lines
        .iter()
        .find(|l| l.contains("chro_hermes_error"))
        .unwrap_or_else(|| panic!("no error marker: {lines:?}"));
    assert!(error.contains("401 - authentication failed"), "{error}");
    assert!(
        error.contains("ANTHROPIC_TOKEN"),
        "the whole report is kept: {error}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_follow_up_resumes_the_session_it_names() {
    let fixture = Fixture::new();
    let mut spawned = fixture
        .hermes()
        .spawn_follow_up(
            &fixture.dir,
            "again",
            "fake-sess",
            None,
            &fixture.env("reply"),
        )
        .await
        .expect("spawn");
    assert!(matches!(
        wait_exit(&mut spawned).await,
        RunOutcome::Succeeded
    ));
    let lines = finish(spawned).await;
    assert!(
        lines
            .iter()
            .any(|l| l.contains(r#""chro_hermes_session_id":"fake-sess""#))
    );
    assert!(lines.iter().any(|l| l.contains("hi from fake hermes")));
    for replayed in ["earlier prompt", "old-call", "earlier reply"] {
        assert!(
            !lines.iter().any(|l| l.contains(replayed)),
            "the replayed history is not this run's output: {lines:#?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_follow_up_that_ends_silently_fails_despite_the_replayed_history() {
    let fixture = Fixture::new();
    let mut spawned = fixture
        .hermes()
        .spawn_follow_up(
            &fixture.dir,
            "again",
            "fake-sess",
            None,
            &fixture.env("silent-failure"),
        )
        .await
        .expect("spawn");
    assert!(matches!(
        wait_exit(&mut spawned).await,
        RunOutcome::Failed { .. }
    ));
    let lines = finish(spawned).await;
    assert!(
        lines.iter().any(|l| l.contains("chro_hermes_error")),
        "{lines:#?}"
    );
}

/// The replies the normalizer renders from a run's output lines.
fn assistant_replies(lines: &[String]) -> (Vec<String>, Option<String>) {
    use executors::executors::{acp::normalize_logs::replay_log_entries, hermes::PROFILE};
    use log_types::{LogEntry, NormalizedEntryType, extract_normalized_entry_from_patch};
    let entries: Vec<LogEntry> = lines.iter().cloned().map(LogEntry::Stdout).collect();
    let mut replies = Vec::new();
    let mut session = None;
    for entry in replay_log_entries(&PROFILE, &entries) {
        match entry {
            LogEntry::SessionId(id) => session = Some(id),
            LogEntry::JsonPatch(value) => {
                let patch = serde_json::from_value(value).unwrap();
                if let Some((_, entry)) = extract_normalized_entry_from_patch(&patch)
                    && entry.entry_type == NormalizedEntryType::AssistantMessage
                {
                    replies.push(entry.content);
                }
            }
            _ => {}
        }
    }
    (replies, session)
}

/// Drives the installed `hermes acp` with the profile's own model: a new
/// session, then a follow-up that resumes it. Run with `-- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires an installed hermes CLI with a model provider; spends tokens"]
async fn a_real_hermes_answers_and_resumes_its_session() {
    let dir = std::env::temp_dir().join(format!("chro-hermes-real-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let env = ExecutionEnv::new(RepoContext::new(dir.clone(), vec![]), false, String::new());
    let hermes = Hermes::default();

    let mut first = hermes
        .spawn(
            &dir,
            "Reply with exactly the word chro-ok and nothing else. Do not use tools.",
            &env,
        )
        .await
        .expect("spawn");
    let signal = take_report(&mut first);
    let exit = tokio::time::timeout(Duration::from_secs(240), signal)
        .await
        .unwrap()
        .unwrap();
    let lines = finish(first).await;
    let (replies, session) = assistant_replies(&lines);
    println!("first turn: exit={exit:?} session={session:?} replies={replies:?}");
    assert!(matches!(exit, RunOutcome::Succeeded), "{lines:#?}");
    assert!(replies.iter().any(|r| r.contains("chro-ok")), "{lines:#?}");
    let session = session.expect("session id");

    let mut second = hermes
        .spawn_follow_up(&dir, "Repeat the word you replied with last time in uppercase letters only. Do not use tools.", &session, None, &env)
        .await
        .expect("spawn follow-up");
    let signal = take_report(&mut second);
    let exit = tokio::time::timeout(Duration::from_secs(240), signal)
        .await
        .unwrap()
        .unwrap();
    let lines = finish(second).await;
    let (replies, resumed) = assistant_replies(&lines);
    println!("follow-up: exit={exit:?} session={resumed:?} replies={replies:?}");
    assert!(matches!(exit, RunOutcome::Succeeded), "{lines:#?}");
    assert_eq!(resumed.as_deref(), Some(session.as_str()));
    assert!(replies.iter().any(|r| r.contains("CHRO-OK")), "{lines:#?}");
    assert!(
        !replies.iter().any(|r| r.contains("chro-ok")),
        "the first turn's reply came back as this run's output: {lines:#?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// The channel an ACP run reports its turn's outcome on.
fn take_report(spawned: &mut SpawnedChild) -> executors::OutcomeReceiver {
    match std::mem::replace(&mut spawned.report, TurnReport::ExitStatus) {
        TurnReport::Protocol(receiver) => receiver,
        TurnReport::ExitStatus => panic!("an ACP agent reports its outcome over the protocol"),
    }
}
