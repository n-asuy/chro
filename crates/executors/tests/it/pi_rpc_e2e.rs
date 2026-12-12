//! Regression test for the pi executor's run lifecycle against a fake
//! `pi --mode rpc` process.
//!
//! The container finalizes a run only after the executor's synthetic stdout
//! pipe reaches EOF, which requires every `PiClient` handle (and thus the
//! pipe's write end) to be dropped once the run ends. A task that outlives the
//! process while holding a handle wedges the run in "loading" forever. This
//! test drives a real `Pi::spawn` against a scripted fake and asserts the
//! synthetic stdout closes promptly after `agent_end`.

#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use executors::{
    ExecutionEnv, Pi, RepoContext, RunOutcome, StandardCodingAgentExecutor, TurnReport,
};
#[cfg(unix)]
use tokio::io::{AsyncBufReadExt, BufReader};

/// A minimal `pi --mode rpc` stand-in: answers `get_state`, acknowledges
/// `prompt`, streams one assistant message, then ends the turn. It keeps
/// reading stdin afterwards (like real pi, which stays alive between turns) so
/// the test proves EOF comes from handle drops, not from the process exiting.
#[cfg(unix)]
const FAKE_PI: &str = r#"#!/usr/bin/env bash
while IFS= read -r line; do
  case "$line" in
    *'"get_state"'*)
      printf '%s\n' '{"type":"response","id":"1","command":"get_state","success":true,"data":{"sessionId":"fake-sess"}}'
      ;;
    *'"prompt"'*)
      printf '%s\n' '{"type":"response","id":"2","command":"prompt","success":true}'
      printf '%s\n' '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"hi from fake pi"}]}}'
      printf '%s\n' '{"type":"agent_end","willRetry":false,"messages":[]}'
      ;;
  esac
done
"#;

#[cfg(unix)]
use super::support::{shell_quoted, write_script};

#[cfg(unix)]
fn pi_with_fake(fake_path: &std::path::Path) -> Pi {
    let mut pi = Pi::default();
    // The override is split like a shell command line, so a temp path
    // containing spaces (macOS sidecar `TMPDIR`s do) must be quoted.
    pi.cmd.base_command_override = Some(shell_quoted(fake_path));
    pi
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn run_settles_after_agent_end_without_wedging_stdout() {
    let dir = std::env::temp_dir().join(format!("chro-pi-e2e-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = write_script(&dir, "fake-pi.sh", FAKE_PI);

    let pi = pi_with_fake(&fake);
    let env = ExecutionEnv::new(RepoContext::new(dir.clone(), vec![]), false, String::new());

    let mut spawned = pi.spawn(&dir, "say hi", &env).await.expect("spawn");
    let TurnReport::Protocol(exit_signal) =
        std::mem::replace(&mut spawned.report, TurnReport::ExitStatus)
    else {
        panic!("pi reports its turn's outcome over its protocol");
    };
    let stdout = spawned.child.take_stdout().expect("synthetic stdout");

    // Drain the synthetic stdout to EOF. If any task leaks a PiClient handle,
    // the pipe's write end never closes and this loop hangs until the timeout —
    // the exact failure mode that wedged the UI in a loading state.
    let drain = async {
        let mut reader = BufReader::new(stdout).lines();
        let mut lines = Vec::new();
        while let Some(line) = reader.next_line().await.expect("read synthetic stdout") {
            if !line.trim().is_empty() {
                lines.push(line);
            }
        }
        lines
    };

    let lines = tokio::time::timeout(Duration::from_secs(20), drain)
        .await
        .expect("synthetic stdout never reached EOF: a PiClient handle leaked");

    assert!(
        lines.iter().any(|l| l.contains("\"agent_end\"")),
        "expected agent_end in stream: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.contains("fake-sess")),
        "expected the get_state response to be mirrored: {lines:?}"
    );

    let exit = tokio::time::timeout(Duration::from_secs(5), exit_signal)
        .await
        .expect("exit signal never fired")
        .expect("exit signal channel dropped");
    assert_eq!(exit, RunOutcome::Succeeded);

    let _ = spawned.child.terminate().await;
    std::fs::remove_dir_all(&dir).ok();
}

/// pi ends a turn that failed with an assistant message whose stop reason is
/// `error`; the run fails with pi's message instead of succeeding.
#[cfg(unix)]
const FAKE_PI_ERROR: &str = r#"#!/usr/bin/env bash
while IFS= read -r line; do
  case "$line" in
    *'"get_state"'*)
      printf '%s\n' '{"type":"response","id":"1","command":"get_state","success":true,"data":{"sessionId":"fake-sess"}}'
      ;;
    *'"prompt"'*)
      printf '%s\n' '{"type":"response","id":"2","command":"prompt","success":true}'
      printf '%s\n' '{"type":"agent_end","willRetry":false,"messages":[{"role":"user","content":"hi"},{"role":"assistant","content":[],"stopReason":"error","errorMessage":"429 rate limited"}]}'
      ;;
  esac
done
"#;

/// pi exits after acknowledging the prompt without ever ending the turn.
#[cfg(unix)]
const FAKE_PI_DIES: &str = r#"#!/usr/bin/env bash
while IFS= read -r line; do
  case "$line" in
    *'"get_state"'*)
      printf '%s\n' '{"type":"response","id":"1","command":"get_state","success":true,"data":{"sessionId":"fake-sess"}}'
      ;;
    *'"prompt"'*)
      printf '%s\n' '{"type":"response","id":"2","command":"prompt","success":true}'
      exit 0
      ;;
  esac
done
"#;

#[cfg(unix)]
async fn outcome_of(script: &str) -> Result<RunOutcome, tokio::sync::oneshot::error::RecvError> {
    let dir = std::env::temp_dir().join(format!("chro-pi-e2e-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = write_script(&dir, "fake-pi.sh", script);
    let pi = pi_with_fake(&fake);
    let env = ExecutionEnv::new(RepoContext::new(dir.clone(), vec![]), false, String::new());
    let mut spawned = pi.spawn(&dir, "say hi", &env).await.expect("spawn");
    let TurnReport::Protocol(receiver) =
        std::mem::replace(&mut spawned.report, TurnReport::ExitStatus)
    else {
        panic!("pi reports its turn's outcome over its protocol");
    };
    let stdout = spawned.child.take_stdout().expect("synthetic stdout");
    let drain = tokio::spawn(super::support::drain(stdout));
    let outcome = tokio::time::timeout(Duration::from_secs(20), receiver)
        .await
        .expect("the outcome channel must settle");
    let _ = spawned.child.terminate().await;
    let _ = drain.await;
    std::fs::remove_dir_all(&dir).ok();
    outcome
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_pi_ends_with_an_error_fails_with_its_message() {
    assert_eq!(
        outcome_of(FAKE_PI_ERROR).await,
        Ok(RunOutcome::Failed {
            reason: "429 rate limited".to_string()
        })
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn pi_exiting_before_the_turn_ends_reports_no_outcome() {
    assert!(outcome_of(FAKE_PI_DIES).await.is_err());
}
