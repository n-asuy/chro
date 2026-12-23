//! A turn run by an agent process on this computer.
//!
//! The agent's protocol decides how the turn ended ([`TurnReport`]); its
//! process ending first, without that verdict, is a crash. A stop request
//! asks the agent to end its turn (its cancel token), gives an agent that
//! settles its own turn its grace, then terminates the process group; the
//! turn is cancelled once the process is gone.

use std::{collections::VecDeque, sync::Arc, time::Duration};

use crate::container::ContainerError;
use db::models::{ProjectRecord, TaskRecord, TaskRun};
use executors::{
    ExecutionEnv, ExecutionProcess, ExecutorApprovalService, ProcessExit, RepoContext, RunOutcome,
    SpawnedChild, StandardCodingAgentExecutor, TurnReport,
};
use futures::{future::BoxFuture, FutureExt};
use log_types::LogEntry;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tracing::{debug, info, warn};

use super::{
    executor_approval_bridge::ExecutorApprovalBridge,
    run_log::RunLog,
    supervisor::{RunContext, RunDriver, RunEnd},
    LocalContainerService,
};

/// How long a process that reported its verdict gets to exit by itself
/// (a one-shot CLI does at once; an app server never does).
const EXIT_AFTER_VERDICT: Duration = Duration::from_millis(500);
/// How long a protocol gets to report what its process printed just
/// before it exited.
const VERDICT_AFTER_EXIT: Duration = Duration::from_secs(2);
/// How long the output readers get to reach the end of the pipes once the
/// process is gone. A grandchild that inherited a pipe can hold it open
/// forever; its output is cut off here instead of keeping the run alive.
const OUTPUT_DRAIN: Duration = Duration::from_secs(5);
/// Stderr lines kept to explain a crash.
const STDERR_TAIL: usize = 10;

pub(crate) struct LocalAgentDriver {
    container: LocalContainerService,
}

impl LocalAgentDriver {
    pub(crate) fn new(container: LocalContainerService) -> Self {
        Self { container }
    }
}

impl RunDriver for LocalAgentDriver {
    fn drive<'a>(&'a self, run: &'a RunContext) -> BoxFuture<'a, RunEnd> {
        async move {
            match self.launch(run).await {
                Ok(spawned) => supervise(run, spawned).await,
                Err(err) => RunEnd::failed(err.to_string()),
            }
        }
        .boxed()
    }
}

impl LocalAgentDriver {
    /// Start the agent for the turn, with the run's prompt recorded.
    async fn launch(&self, run: &RunContext) -> Result<SpawnedChild, ContainerError> {
        let container = &self.container;
        let params = &run.params;
        let run_id = params.task_run_id;
        info!(%run_id, workspace = %params.workspace_path.display(), "starting agent");

        // Pin the commit this run starts from before the agent can move HEAD,
        // so the ledger reflects the true base even on a run that ends
        // without committing.
        container
            .record_run_start_commit(run_id, &params.workspace_path)
            .await;

        let (mut agent, kind) = container.agent_for_run(run_id).await?;
        if let Some(resume) = params.resume_session_id.as_deref() {
            container
                .bring_conversation_back(run_id, kind, resume, &params.workspace_path)
                .await?;
        }

        let task_id = TaskRun::get(container.db.pool(), run_id).await?.task_id;
        let mut prompt = params.prompt.clone();
        if let Some(shared) = &run.shared {
            // The preceding writer may have switched branches during the wait.
            let task = TaskRecord::get(container.db.pool(), task_id).await?;
            let project = ProjectRecord::get(container.db.pool(), task.project_id).await?;
            shared
                .validate(&container.git, &project, &task)
                .map_err(|err| anyhow::anyhow!(err))?;
            if params.workspace_path != std::path::Path::new(&shared.path) {
                return Err(ContainerError::BadRequest("shared checkout changed"));
            }
            let instruction = if shared.read_only {
                let executors::CodingAgent::Codex(codex) = &mut agent else {
                    return Err(ContainerError::BadRequest(
                        "read-only review requires Codex",
                    ));
                };
                codex.restrict_to_review();
                "Read-only review of a live shared checkout. Do not modify files, Git, or external state."
            } else {
                "You have the edit turn in a shared checkout. Preserve others' changes. No automatic commit or separate merge. Do not switch branches."
            };
            prompt = format!("{instruction}\n\n{prompt}");
        }
        let approvals: Arc<dyn ExecutorApprovalService> = ExecutorApprovalBridge::new(
            container.approvals.clone(),
            run_id,
            task_id,
            container.db.clone(),
            container.events.clone(),
        );
        agent.use_approvals(approvals);

        let repo_names =
            LocalContainerService::collect_workspace_repo_names(&params.workspace_path);
        let repo_context = RepoContext::new(params.workspace_path.clone(), repo_names);
        let mut env = ExecutionEnv::new(repo_context, false, String::new());
        // The session's identity and this turn's credential. The `chro` CLI
        // presents the token, and the server resolves `self` and attributes
        // the call from it; the name is only for people and prompts.
        let session = TaskRecord::find_by_id(container.db.pool(), task_id)
            .await?
            .and_then(|task| task.slug)
            .unwrap_or_else(|| task_id.to_string());
        env.insert(crate::session_processes::SESSION_ENV, session);
        env.insert(
            executors::env::SESSION_TOKEN_ENV,
            container.session_tokens.issue(task_id, run_id),
        );

        // Only a run that opens a session carries a request to name it.
        if let Some(request) = params.session_title_request.clone() {
            container.spawn_session_titling(run_id, task_id, agent.clone(), request, env.clone());
        }

        let spawned = match params.resume_session_id.as_deref() {
            Some(session_id) if params.fork_session => agent
                .spawn_fork(&params.workspace_path, &prompt, session_id, &env)
                .await
                .map_err(|err| anyhow::anyhow!("failed to spawn agent fork: {err}"))?,
            Some(session_id) => agent
                .spawn_follow_up(&params.workspace_path, &prompt, session_id, None, &env)
                .await
                .map_err(|err| anyhow::anyhow!("failed to spawn agent follow-up: {err}"))?,
            None => agent
                .spawn(&params.workspace_path, &prompt, &env)
                .await
                .map_err(|err| anyhow::anyhow!("failed to spawn agent: {err}"))?,
        };
        crate::perf::record_event(
            "execution_spawned",
            serde_json::json!({
                "task_run_id": run_id,
                "agent_kind": format!("{kind:?}"),
                "is_follow_up": params.resume_session_id.is_some(),
            }),
        );

        run.log
            .record(LogEntry::UserPrompt(params.prompt.clone()))
            .await;
        Ok(spawned)
    }
}

/// What ended the wait for the turn.
enum First {
    Verdict(Option<RunOutcome>),
    Exited(std::io::Result<ProcessExit>),
    Stop,
}

/// Follow the agent's process to the end of its turn.
async fn supervise(run: &RunContext, spawned: SpawnedChild) -> RunEnd {
    let run_id = run.run_id();
    let SpawnedChild {
        mut child,
        report,
        cancel,
        stop_grace,
    } = spawned;
    let tail = Arc::new(std::sync::Mutex::new(VecDeque::with_capacity(STDERR_TAIL)));
    let readers = [
        child
            .take_stdout()
            .map(|pipe| tokio::spawn(record_lines(pipe, run.log.clone(), None))),
        child
            .take_stderr()
            .map(|pipe| tokio::spawn(record_lines(pipe, run.log.clone(), Some(Arc::clone(&tail))))),
    ];

    let reports_protocol = matches!(report, TurnReport::Protocol(_));
    let mut verdict = match report {
        TurnReport::Protocol(receiver) => receiver.map(Result::ok).boxed(),
        TurnReport::ExitStatus => futures::future::pending().boxed(),
    };
    let first = tokio::select! {
        reported = &mut verdict => First::Verdict(reported),
        exit = child.wait() => First::Exited(exit),
        () = run.stop.cancelled() => First::Stop,
    };

    let (verdict, exit) = match first {
        First::Verdict(Some(outcome)) => {
            debug!(%run_id, ?outcome, "the agent reported how its turn ended");
            // Unblock anything of the turn still waiting (a question).
            if let Some(cancel) = &cancel {
                cancel.cancel();
            }
            (Some(outcome), end_process(&mut child).await)
        }
        // The protocol ended without a verdict: the process is going away
        // (or hangs); its exit decides.
        First::Verdict(None) => (None, end_process(&mut child).await),
        First::Exited(exit) => {
            let reported = tokio::time::timeout(VERDICT_AFTER_EXIT, &mut verdict)
                .await
                .ok()
                .flatten();
            (reported, exit)
        }
        First::Stop => {
            info!(%run_id, "stopping the agent");
            if let Some(cancel) = &cancel {
                cancel.cancel();
            }
            // Let an agent that settles its own turn do so first.
            if let Some(grace) = stop_grace {
                let _ = tokio::time::timeout(grace, async {
                    tokio::select! {
                        _ = &mut verdict => {}
                        _ = child.wait() => {}
                    }
                })
                .await;
            }
            let _ = child.terminate().await;
            (Some(RunOutcome::Cancelled), child.wait().await)
        }
    };

    for reader in readers.into_iter().flatten() {
        let abort = reader.abort_handle();
        if tokio::time::timeout(OUTPUT_DRAIN, reader).await.is_err() {
            warn!(%run_id, "agent output stayed open after its process ended; cutting it off");
            abort.abort();
        }
    }

    let exit = match exit {
        Ok(exit) => Some(exit),
        Err(err) => {
            warn!(%run_id, error = %err, "failed to wait for the agent process");
            None
        }
    };
    let exit_code = exit.as_ref().and_then(|exit| exit.code);
    let tail: Vec<String> = tail
        .lock()
        .map(|tail| tail.iter().cloned().collect())
        .unwrap_or_default();
    let mut end = match (verdict, exit) {
        (Some(outcome), _) => RunEnd::reported(outcome),
        (None, Some(exit)) if !reports_protocol => {
            let outcome = RunOutcome::from_exit_status(exit.clone());
            let failure = (outcome != RunOutcome::Succeeded).then(|| crash_message(&exit, &tail));
            RunEnd {
                outcome,
                failure,
                exit_code: None,
            }
        }
        (None, Some(exit)) => RunEnd {
            failure: Some(crash_message(&exit, &tail)),
            outcome: RunOutcome::Crashed { exit },
            exit_code: None,
        },
        (None, None) => RunEnd::failed("chro lost track of the agent process."),
    };
    end.exit_code = exit_code;
    end
}

/// End a process whose turn is over: one that exits by itself goes; one
/// that stays up (an app server between turns) is terminated.
async fn end_process(child: &mut ExecutionProcess) -> std::io::Result<ProcessExit> {
    if let Ok(exit) = tokio::time::timeout(EXIT_AFTER_VERDICT, child.wait()).await {
        return exit;
    }
    let _ = child.terminate().await;
    child.wait().await
}

/// Record every non-empty line of `pipe` into the run's log, in order. A
/// stderr reader also keeps the last lines to explain a crash.
async fn record_lines(
    pipe: impl AsyncRead + Unpin,
    log: RunLog,
    tail: Option<Arc<std::sync::Mutex<VecDeque<String>>>>,
) {
    let mut lines = BufReader::new(pipe).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let entry = match &tail {
            Some(tail) => {
                if let Ok(mut tail) = tail.lock() {
                    if tail.len() == STDERR_TAIL {
                        tail.pop_front();
                    }
                    tail.push_back(line.clone());
                }
                LogEntry::Stderr(line)
            }
            None => LogEntry::Stdout(line),
        };
        log.record(entry).await;
    }
}

/// Why a turn ended without its agent saying so: how the process ended and
/// the last thing it wrote to stderr.
fn crash_message(exit: &ProcessExit, stderr_tail: &[String]) -> String {
    let how = match (exit.code, &exit.signal) {
        (_, Some(signal)) => format!("was killed by signal {signal}"),
        (Some(code), None) => format!("exited with code {code}"),
        (None, None) => "exited".to_string(),
    };
    let mut message = format!("The agent {how} before finishing its turn.");
    if !stderr_tail.is_empty() {
        message.push_str("\n\n");
        message.push_str(&stderr_tail.join("\n"));
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_says_how_the_process_ended_and_what_it_wrote_last() {
        let killed = ProcessExit {
            code: None,
            signal: Some("9".into()),
        };
        assert_eq!(
            crash_message(&killed, &[]),
            "The agent was killed by signal 9 before finishing its turn."
        );
        let exited = ProcessExit {
            code: Some(1),
            signal: None,
        };
        assert_eq!(
            crash_message(&exited, &["Error: no credentials".to_string()]),
            "The agent exited with code 1 before finishing its turn.\n\nError: no credentials"
        );
    }
}
