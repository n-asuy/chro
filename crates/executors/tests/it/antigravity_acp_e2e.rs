//! The Antigravity executor against a scripted stand-in for `agy acp`.
//!
//! The fake answers each request by echoing its id, in the shapes recorded
//! from `agy acp` 1.5.18: permission requests carry string ids and the
//! options `allow` / `deny`, and `session/fork` is not a method it knows.
//! Its behaviour on `session/prompt` is chosen per test through `FAKE_MODE`.

#![cfg(unix)]

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use approvals::ApprovalStatus;
use async_trait::async_trait;
use executors::{
    Antigravity, ExecutionEnv, RepoContext, RunOutcome, SpawnedChild, StandardCodingAgentExecutor,
    TurnReport,
    approvals::{ExecutorApprovalError, ExecutorApprovalService, QuestionStatus},
};
use log_types::{LogEntry, NormalizedEntry, NormalizedEntryType};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio_util::sync::CancellationToken;

use crate::support::bash_command;

const FAKE_AGY: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$*" > "$FAKE_DIR/args"
reply() { printf '{"jsonrpc":"2.0","result":%s,"id":%s}\n' "$2" "$1"; }
update() { printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-sess","update":%s}}\n' "$1"; }
models='{"availableModels":[{"modelId":"gemini-4-neon-high","name":"Gemini 4 Neon (High)"},{"modelId":"gemini-3.8-flash-low","name":"Gemini 3.8 Flash (Low)"}],"currentModelId":"gemini-4-neon-high"}'
prompt_id=
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' "$line" > "$FAKE_DIR/init"
      reply "$id" '{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"resume":{},"close":{},"load":{},"list":{}}}}' ;;
    *'"method":"session/new"'*)
      reply "$id" "{\"sessionId\":\"agy-sess\",\"models\":$models}" ;;
    *'"method":"session/resume"'*)
      printf '%s\n' "$line" > "$FAKE_DIR/resume"
      reply "$id" "{\"sessionId\":\"agy-sess\",\"models\":$models}" ;;
    *'"method":"session/fork"'*)
      printf '{"jsonrpc":"2.0","error":{"code":-32601,"message":"Method not found: session/fork"},"id":%s}\n' "$id" ;;
    *'"method":"session/set_mode"'*)
      printf '%s\n' "$line" > "$FAKE_DIR/mode"
      reply "$id" '{}' ;;
    *'"method":"session/set_model"'*)
      printf '%s\n' "$line" > "$FAKE_DIR/model"
      reply "$id" '{}' ;;
    *'"method":"session/prompt"'*)
      prompt_id=$id
      touch "$FAKE_DIR/prompted"
      case "$FAKE_MODE" in
        reply)
          update '{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Thinking it over.\n\n"}}'
          update '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi from fake agy"}}'
          reply "$prompt_id" '{"stopReason":"end_turn"}' ;;
        command)
          update '{"sessionUpdate":"tool_call","toolCallId":"call_1","name":"run_command","args":{"CommandLine":"ls"},"status":"in_progress","kind":"execute","title":"ls","rawInput":{"CommandLine":"ls"}}'
          printf '%s\n' '{"jsonrpc":"2.0","method":"session/request_permission","params":{"sessionId":"agy-sess","toolCall":{"sessionUpdate":"tool_call","toolCallId":"call_1","name":"run_command","status":"pending","kind":"execute","title":"ls","rawInput":{"CommandLine":"ls"}},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]},"id":"1"}' ;;
        question)
          update '{"sessionUpdate":"tool_call","toolCallId":"call_q","name":"ask_question","args":{"questions":[{"is_multi_select":false,"options":["(Recommended) Red","Blue"],"question":"Color?"}]},"status":"in_progress","kind":"other","title":"Run ask_question","rawInput":{"questions":[{"is_multi_select":false,"options":["(Recommended) Red","Blue"],"question":"Color?"}]}}'
          update '{"sessionUpdate":"tool_call_update","toolCallId":"call_q","name":"ask_question","status":"pending","kind":"other","title":"Run ask_question","rawInput":{"questions":[{"is_multi_select":false,"options":["(Recommended) Red","Blue"],"question":"Color?"}]}}'
          printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"elicitation/create","params":{"sessionId":"agy-sess","toolCallId":"call_q","mode":"form","message":"The agent has a question.","requestedSchema":{"type":"object","properties":{"q1":{"type":"string","title":"Color?","oneOf":[{"const":"1","title":"(Recommended) Red"},{"const":"2","title":"Blue"}]},"q1_other":{"type":"string","title":"Other","description":"Optional free-form answer to: Color?"}}}}}' ;;
        signed-out)
          printf '{"jsonrpc":"2.0","error":{"code":-32000,"message":"Authentication required"},"id":%s}\n' "$prompt_id" ;;
        hang) ;;
      esac ;;
    *'"method":"session/cancel"'*)
      touch "$FAKE_DIR/cancelled"
      reply "$prompt_id" '{"stopReason":"cancelled"}' ;;
    *'"result":{"action"'*)
      printf '%s\n' "$line" > "$FAKE_DIR/elicitation"
      update '{"sessionUpdate":"tool_call_update","toolCallId":"call_q","name":"ask_question","status":"completed","kind":"other","title":"Run ask_question","rawInput":{"questions":[{"is_multi_select":false,"options":["(Recommended) Red","Blue"],"question":"Color?"}]}}'
      update '{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Got Blue"}}'
      reply "$prompt_id" '{"stopReason":"end_turn"}' ;;
    *'"result":{"outcome"'*)
      printf '%s\n' "$line" > "$FAKE_DIR/permission"
      update '{"sessionUpdate":"tool_call_update","toolCallId":"call_1","name":"run_command","status":"completed","kind":"execute","title":"ls","rawInput":{"CommandLine":"ls"},"rawOutput":{"output":"Command exited with code 0.\n\nCommand output:\nREADME.md\r\n","exit_code":0}}'
      reply "$prompt_id" '{"stopReason":"end_turn"}' ;;
  esac
done
"#;

struct Fixture {
    command: String,
    dir: std::path::PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("chro-agy-e2e-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let command = bash_command(&dir, "fake-agy.sh", FAKE_AGY);
        Self { command, dir }
    }

    fn agent(&self) -> Antigravity {
        let mut agent = Antigravity::default();
        agent.cmd.base_command_override = Some(self.command.clone());
        agent
    }

    fn env(&self, mode: &str) -> ExecutionEnv {
        let mut env = ExecutionEnv::new(
            RepoContext::new(self.dir.clone(), vec![]),
            false,
            String::new(),
        );
        env.insert("FAKE_DIR", self.dir.to_string_lossy());
        env.insert("FAKE_MODE", mode);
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

/// An approval service that answers every tool approval with `answer` and
/// records what it was asked.
struct ScriptedApprovals {
    answer: ApprovalStatus,
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl ExecutorApprovalService for ScriptedApprovals {
    async fn create_tool_approval(&self, tool_name: &str) -> Result<String, ExecutorApprovalError> {
        self.asked.lock().unwrap().push(tool_name.to_string());
        Ok("approval-1".to_string())
    }

    async fn create_question_approval(
        &self,
        _tool_name: &str,
        _tool_input: serde_json::Value,
    ) -> Result<String, ExecutorApprovalError> {
        panic!("Antigravity never asks a person a question");
    }

    async fn wait_tool_approval(
        &self,
        _approval_id: &str,
        _cancel: CancellationToken,
    ) -> Result<ApprovalStatus, ExecutorApprovalError> {
        Ok(self.answer.clone())
    }

    async fn wait_question_answer(
        &self,
        _approval_id: &str,
        _cancel: CancellationToken,
    ) -> Result<QuestionStatus, ExecutorApprovalError> {
        unreachable!()
    }
}

struct ScriptedQuestions {
    asked: Mutex<Vec<(String, serde_json::Value)>>,
    answer: QuestionStatus,
}

#[async_trait]
impl ExecutorApprovalService for ScriptedQuestions {
    async fn create_tool_approval(
        &self,
        _tool_name: &str,
    ) -> Result<String, ExecutorApprovalError> {
        panic!("unexpected tool approval");
    }

    async fn create_question_approval(
        &self,
        tool_name: &str,
        tool_input: serde_json::Value,
    ) -> Result<String, ExecutorApprovalError> {
        self.asked
            .lock()
            .unwrap()
            .push((tool_name.to_string(), tool_input));
        Ok("q-approval-1".to_string())
    }

    async fn wait_tool_approval(
        &self,
        _approval_id: &str,
        _cancel: CancellationToken,
    ) -> Result<ApprovalStatus, ExecutorApprovalError> {
        unreachable!()
    }

    async fn wait_question_answer(
        &self,
        _approval_id: &str,
        _cancel: CancellationToken,
    ) -> Result<QuestionStatus, ExecutorApprovalError> {
        Ok(self.answer.clone())
    }
}

/// A started run whose synthetic stdout is drained while it runs, as the
/// container does: a real CLI writes more than a pipe buffer holds.
struct Running {
    spawned: SpawnedChild,
    drain: tokio::task::JoinHandle<Vec<String>>,
}

fn drained(mut spawned: SpawnedChild) -> Running {
    let stdout = spawned.child.take_stdout().expect("synthetic stdout");
    let drain = tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        let mut out = Vec::new();
        while let Some(line) = lines.next_line().await.unwrap() {
            out.push(line);
        }
        out
    });
    Running { spawned, drain }
}

impl Running {
    async fn wait_exit(&mut self, limit: Duration) -> RunOutcome {
        let signal = take_report(&mut self.spawned);
        tokio::time::timeout(limit, signal)
            .await
            .expect("exit signal never fired")
            .expect("the turn ended without an outcome")
    }

    /// Terminate the process as the container does after the exit signal,
    /// then read the synthetic stdout to EOF. A leaked client handle hangs
    /// this.
    async fn finish(mut self) -> Vec<String> {
        self.spawned.child.terminate().await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), self.drain)
            .await
            .expect("synthetic stdout never reached EOF: a client handle leaked")
            .unwrap()
    }
}

/// Run to its end: the exit result and the run's output lines.
async fn run(spawned: SpawnedChild) -> (RunOutcome, Vec<String>) {
    let mut running = drained(spawned);
    let exit = running.wait_exit(Duration::from_secs(10)).await;
    (exit, running.finish().await)
}

async fn wait_for(fixture: &Fixture, name: &str) -> String {
    for _ in 0..100 {
        if let Some(contents) = fixture.read(name) {
            return contents;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{name} was never written");
}

/// The conversation the app shows for a run's output lines, and the session
/// it records.
fn conversation(lines: &[String]) -> (Vec<NormalizedEntry>, Option<String>) {
    let entries: Vec<LogEntry> = lines.iter().cloned().map(LogEntry::Stdout).collect();
    let replay = Antigravity::default().replay_log_entries(&entries, std::path::Path::new("/"));
    let session = replay.iter().find_map(|entry| match entry {
        LogEntry::SessionId(id) => Some(id.clone()),
        _ => None,
    });
    let patches = replay.iter().filter_map(|entry| match entry {
        LogEntry::JsonPatch(patch) => Some(patch),
        _ => None,
    });
    (log_types::fold_conversation_patches(patches), session)
}

fn replies(entries: &[NormalizedEntry]) -> Vec<&str> {
    entries
        .iter()
        .filter(|entry| entry.entry_type == NormalizedEntryType::AssistantMessage)
        .map(|entry| entry.content.as_str())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_launches_the_acp_server_and_streams_the_reply() {
    let fixture = Fixture::new();
    let spawned = fixture
        .agent()
        .spawn(&fixture.dir, "say hi", &fixture.env("reply"))
        .await
        .expect("spawn");
    let (exit, lines) = run(spawned).await;
    assert!(matches!(exit, RunOutcome::Succeeded), "{lines:#?}");
    assert_eq!(fixture.read("args").unwrap().trim(), "acp");
    let (entries, session) = conversation(&lines);
    assert_eq!(session.as_deref(), Some("agy-sess"));
    assert_eq!(replies(&entries), vec!["hi from fake agy"]);
    assert!(
        entries
            .iter()
            .any(|e| e.entry_type == NormalizedEntryType::Thinking),
        "the reasoning renders: {entries:#?}"
    );
    assert!(
        fixture
            .read("mode")
            .unwrap()
            .contains(r#""modeId":"default""#),
        "the server asks before edits and commands"
    );
    assert!(fixture.read("model").is_none(), "no model chosen, none set");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chosen_model_is_set_on_the_session() {
    let fixture = Fixture::new();
    let mut agent = fixture.agent();
    agent.model = Some("gemini-3.8-flash-low".into());
    let spawned = agent
        .spawn(&fixture.dir, "say hi", &fixture.env("reply"))
        .await
        .expect("spawn");
    let (exit, lines) = run(spawned).await;
    assert!(matches!(exit, RunOutcome::Succeeded), "{lines:#?}");
    let model = fixture.read("model").expect("set_model sent");
    assert!(
        model.contains(r#""modelId":"gemini-3.8-flash-low""#),
        "{model}"
    );
    assert!(model.contains(r#""sessionId":"agy-sess""#), "{model}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_the_account_lacks_fails_before_the_prompt() {
    let fixture = Fixture::new();
    let mut agent = fixture.agent();
    agent.model = Some("gemini-2-retired".into());
    let spawned = agent
        .spawn(&fixture.dir, "say hi", &fixture.env("reply"))
        .await
        .expect("spawn");
    let (exit, lines) = run(spawned).await;
    assert!(matches!(exit, RunOutcome::Failed { .. }), "{lines:#?}");
    assert!(fixture.read("prompted").is_none(), "no turn ran");
    let (entries, _) = conversation(&lines);
    let error = entries
        .iter()
        .find(|e| matches!(e.entry_type, NormalizedEntryType::ErrorMessage { .. }))
        .unwrap_or_else(|| panic!("no error entry: {lines:#?}"));
    assert!(
        error.content.contains("gemini-2-retired"),
        "{}",
        error.content
    );
    assert!(
        error.content.contains("gemini-4-neon-high"),
        "{}",
        error.content
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unattended_run_allows_a_command_with_the_requests_id() {
    let fixture = Fixture::new();
    let spawned = fixture
        .agent()
        .spawn(&fixture.dir, "list files", &fixture.env("command"))
        .await
        .expect("spawn");
    let (exit, lines) = run(spawned).await;
    assert!(matches!(exit, RunOutcome::Succeeded), "{lines:#?}");
    let answer = fixture.read("permission").expect("permission answered");
    assert!(answer.contains(r#""optionId":"allow""#), "{answer}");
    assert!(
        answer.contains(r#""id":"1""#),
        "the string id is echoed: {answer}"
    );
    let (entries, _) = conversation(&lines);
    assert!(
        entries.iter().any(|e| matches!(
            &e.entry_type,
            NormalizedEntryType::ToolUse { action_type, .. }
                if matches!(action_type.as_ref(), log_types::ActionType::CommandRun { command, result: Some(result), .. }
                    if command == "ls" && result.output.as_deref() == Some("README.md\n"))
        )),
        "{entries:#?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gated_run_asks_chro_and_passes_on_the_denial() {
    let fixture = Fixture::new();
    let approvals = Arc::new(ScriptedApprovals {
        answer: ApprovalStatus::Denied { reason: None },
        asked: Mutex::new(Vec::new()),
    });
    let mut agent = fixture.agent();
    agent.approvals = Some(true);
    agent.use_approvals(approvals.clone());
    let spawned = agent
        .spawn(&fixture.dir, "list files", &fixture.env("command"))
        .await
        .expect("spawn");
    run(spawned).await;
    assert_eq!(*approvals.asked.lock().unwrap(), vec!["ls".to_string()]);
    let answer = fixture.read("permission").expect("permission answered");
    assert!(answer.contains(r#""optionId":"deny""#), "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_out_cli_fails_as_setup_required() {
    let fixture = Fixture::new();
    let spawned = fixture
        .agent()
        .spawn(&fixture.dir, "say hi", &fixture.env("signed-out"))
        .await
        .expect("spawn");
    let (exit, lines) = run(spawned).await;
    assert!(matches!(exit, RunOutcome::Failed { .. }), "{lines:#?}");
    let (entries, _) = conversation(&lines);
    assert!(
        entries.iter().any(|e| matches!(
            e.entry_type,
            NormalizedEntryType::ErrorMessage {
                error_type: log_types::NormalizedEntryError::SetupRequired
            }
        ) && e.content.contains("agy")),
        "{entries:#?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_follow_up_resumes_the_conversation_it_names() {
    let fixture = Fixture::new();
    let spawned = fixture
        .agent()
        .spawn_follow_up(
            &fixture.dir,
            "again",
            "agy-sess",
            None,
            &fixture.env("reply"),
        )
        .await
        .expect("spawn");
    let (exit, lines) = run(spawned).await;
    assert!(matches!(exit, RunOutcome::Succeeded), "{lines:#?}");
    let resume = fixture.read("resume").expect("session/resume sent");
    assert!(resume.contains(r#""sessionId":"agy-sess""#), "{resume}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fork_is_refused_without_starting_the_cli() {
    let fixture = Fixture::new();
    let result = fixture
        .agent()
        .spawn_fork(&fixture.dir, "branch", "agy-sess", &fixture.env("reply"))
        .await;
    assert!(result.is_err());
    assert!(fixture.read("args").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_cancels_the_turn_before_the_run_ends() {
    let fixture = Fixture::new();
    let spawned = fixture
        .agent()
        .spawn(&fixture.dir, "work forever", &fixture.env("hang"))
        .await
        .expect("spawn");
    assert!(spawned.stop_grace.is_some());
    let mut running = drained(spawned);
    wait_for(&fixture, "prompted").await;
    running
        .spawned
        .cancel
        .as_ref()
        .expect("cancel token")
        .cancel();
    assert!(matches!(
        running.wait_exit(Duration::from_secs(10)).await,
        RunOutcome::Cancelled
    ));
    assert!(
        fixture.read("cancelled").is_some(),
        "session/cancel never reached the CLI"
    );
    running.finish().await;
}

/// Drives the installed `agy acp`: a new session that runs a command under
/// chro's approval, then a follow-up that resumes it. Run with `-- --ignored`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a signed-in agy CLI; spends tokens"]
async fn a_real_agy_asks_for_a_command_answers_and_resumes() {
    let dir = std::env::temp_dir().join(format!("chro-agy-real-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("notes.txt"), "chro-ok\n").unwrap();
    let env = ExecutionEnv::new(RepoContext::new(dir.clone(), vec![]), false, String::new());
    let approvals = Arc::new(ScriptedApprovals {
        answer: ApprovalStatus::Approved,
        asked: Mutex::new(Vec::new()),
    });
    let mut agent = Antigravity::default();
    agent.model = Some("gemini-3.8-flash-low".into());
    agent.approvals = Some(true);
    agent.use_approvals(approvals.clone());

    let first = agent
        .spawn(
            &dir,
            "Run the shell command `cat notes.txt`, then reply with exactly the file's content and nothing else.",
            &env,
        )
        .await
        .expect("spawn");
    let mut first = drained(first);
    let exit = first.wait_exit(Duration::from_secs(300)).await;
    let lines = first.finish().await;
    let (entries, session) = conversation(&lines);
    println!(
        "first turn: exit={exit:?} session={session:?} asked={:?} replies={:?}",
        approvals.asked.lock().unwrap(),
        replies(&entries)
    );
    assert!(matches!(exit, RunOutcome::Succeeded), "{lines:#?}");
    assert!(
        !approvals.asked.lock().unwrap().is_empty(),
        "the command went through chro's approval"
    );
    assert!(
        entries.iter().any(|e| matches!(
            &e.entry_type,
            NormalizedEntryType::ToolUse { action_type, .. }
                if matches!(action_type.as_ref(), log_types::ActionType::CommandRun { command, .. } if command.contains("cat"))
        )),
        "{entries:#?}"
    );
    assert!(
        replies(&entries).iter().any(|r| r.contains("chro-ok")),
        "{entries:#?}"
    );
    let session = session.expect("session id");

    let second = agent
        .spawn_follow_up(
            &dir,
            "Repeat the word you replied with last time in uppercase letters only. Do not use tools.",
            &session,
            None,
            &env,
        )
        .await
        .expect("spawn follow-up");
    let mut second = drained(second);
    let exit = second.wait_exit(Duration::from_secs(300)).await;
    let lines = second.finish().await;
    let (entries, resumed) = conversation(&lines);
    println!(
        "follow-up: exit={exit:?} session={resumed:?} replies={:?}",
        replies(&entries)
    );
    assert!(matches!(exit, RunOutcome::Succeeded), "{lines:#?}");
    assert_eq!(resumed.as_deref(), Some(session.as_str()));
    assert!(
        replies(&entries).iter().any(|r| r.contains("CHRO-OK")),
        "{entries:#?}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_elicitation_asks_the_person_even_when_unattended_and_replays_answers() {
    let fixture = Fixture::new();
    let approvals = Arc::new(ScriptedQuestions {
        asked: Mutex::new(Vec::new()),
        answer: QuestionStatus::Answered {
            answers: std::collections::HashMap::from([("Color?".to_string(), "Blue".to_string())]),
        },
    });
    let mut agent = fixture.agent();
    assert!(agent.approvals.is_none(), "default run is unattended");
    agent.use_approvals(approvals.clone());

    let spawned = agent
        .spawn(&fixture.dir, "ask me", &fixture.env("question"))
        .await
        .expect("spawn");
    let (exit, lines) = run(spawned).await;
    assert!(matches!(exit, RunOutcome::Succeeded), "{lines:#?}");

    let init: serde_json::Value = serde_json::from_str(&fixture.read("init").unwrap()).unwrap();
    assert_eq!(
        init["params"]["clientCapabilities"]["elicitation"],
        serde_json::json!({ "form": {} })
    );

    let asked = approvals.asked.lock().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, "AskUserQuestion");
    assert_eq!(asked[0].1["questions"][0]["header"], "Antigravity");
    assert_eq!(asked[0].1["questions"][0]["question"], "Color?");
    drop(asked);

    let elicitation: serde_json::Value =
        serde_json::from_str(&fixture.read("elicitation").unwrap()).unwrap();
    assert_eq!(
        elicitation["result"],
        serde_json::json!({ "action": "accept", "content": { "q1": "2" } })
    );

    let (entries, _) = conversation(&lines);
    assert!(
        entries.iter().any(|entry| matches!(
            &entry.entry_type,
            NormalizedEntryType::ToolUse {
                tool_name,
                action_type,
                status: log_types::ToolStatus::Success,
            } if tool_name == "AskUserQuestion"
                && matches!(
                    action_type.as_ref(),
                    log_types::ActionType::Tool { result: Some(res), .. }
                        if res.value == serde_json::json!({ "answers": { "Color?": "Blue" } })
                )
        )),
        "{entries:#?}"
    );
    assert!(replies(&entries).contains(&"Got Blue"), "{entries:#?}");
}

/// The channel an ACP run reports its turn's outcome on.
fn take_report(spawned: &mut SpawnedChild) -> executors::OutcomeReceiver {
    match std::mem::replace(&mut spawned.report, TurnReport::ExitStatus) {
        TurnReport::Protocol(receiver) => receiver,
        TurnReport::ExitStatus => panic!("an ACP agent reports its outcome over the protocol"),
    }
}
