use anyhow::anyhow;
use serde_json::Value;
use tracing::warn;

use super::{
    run_log::RunLog,
    supervisor::{RunContext, RunDriver, RunEnd},
    *,
};
use crate::cloud::{
    self,
    checkout::{self, RepoState},
    lfs,
    transport::{refs, Remote},
    CloudClient,
};
use db::models::{CloudTurn, CloudTurnOutcome};
use executors::session_files::{self, Homes, SessionFile, SessionFileError};
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

use executors::RunOutcome;
use tokio_util::sync::CancellationToken;

#[derive(Deserialize)]
struct Snapshot {
    logs: Vec<LogEntry>,
    log_cursor: u64,
    status: RunStatus,
    settled: bool,
    approvals: Vec<approvals::ApprovalPendingInfo>,
}

/// A turn run by the agent on the session's Cloud machine. The checkout's
/// state goes to the machine, the machine's log comes back into the run's
/// log, its approvals are mirrored here, and its result comes back into the
/// checkout.
pub(crate) struct CloudDriver {
    container: LocalContainerService,
}

impl CloudDriver {
    pub(crate) fn new(container: LocalContainerService) -> Self {
        Self { container }
    }
}

impl RunDriver for CloudDriver {
    fn drive<'a>(&'a self, run: &'a RunContext) -> futures::future::BoxFuture<'a, RunEnd> {
        Box::pin(self.drive_turn(run))
    }
}

impl CloudDriver {
    async fn drive_turn(&self, run: &RunContext) -> RunEnd {
        let container = &self.container;
        let run_id = run.run_id();
        let agent_kind = match container.agent_for_run(run_id).await {
            Ok((_, agent_kind)) => agent_kind,
            Err(err) => return RunEnd::failed(err.to_string()),
        };
        let result = container.cloud_turn(&run.params, &run.log, &run.stop).await;
        // A turn that ended without its result coming back has none.
        if let Ok(Some(turn)) = CloudTurn::find(container.db.pool(), run_id).await {
            if turn.outcome == CloudTurnOutcome::Running {
                let _ =
                    CloudTurn::finish(container.db.pool(), run_id, None, CloudTurnOutcome::Failed)
                        .await;
            }
        }
        match result {
            Ok(outcome) => RunEnd::reported(outcome),
            Err(error) => {
                // Written in the agent's own dialect, so the conversation
                // shows it live and on replay.
                let message = format!("Cloud execution: {error}");
                run.log.record(LogEntry::Stderr(message.clone())).await;
                run.log
                    .record(cloud_error_entry(agent_kind, &message))
                    .await;
                RunEnd::reported(RunOutcome::Failed { reason: message })
            }
        }
    }
}

impl LocalContainerService {
    async fn cloud_turn(
        &self,
        params: &ExecutionStartParams,
        log: &RunLog,
        stop: &CancellationToken,
    ) -> anyhow::Result<RunOutcome> {
        let client = CloudClient::connect().await?;
        let run = TaskRun::get(self.db.pool(), params.task_run_id).await?;
        self.record_run_start_commit(run.id, &params.workspace_path)
            .await;
        log.record(LogEntry::Stderr("Preparing cloud environment…".into()))
            .await;
        let session_id = run.task_id.to_string();
        let instance = tokio::select! {
            value = client.instance(&session_id) => value?,
            () = stop.cancelled() => return Ok(RunOutcome::Cancelled),
        };
        sqlx::query("UPDATE session_execution_locations SET instance_id = ?, endpoint = ? WHERE task_id = ?")
            .bind(&instance.id).bind(&instance.endpoint).bind(run.task_id).execute(self.db.pool()).await?;
        let base = &instance.endpoint;
        let session = run.task_id;
        let workspace = params.workspace_path.as_path();
        // From here until the result is back, the checkout is the machine's.
        let _hold = self.hold_for_cloud(workspace);
        let start_states = checkout::capture(workspace).await?;
        let snapshot_ref = refs::snapshot(session, run.id);
        let snapshot_nested = refs::snapshot_nested(session, run.id);
        cloud::git(
            workspace,
            &["update-ref", &snapshot_ref, &start_states[0].commit],
        )
        .await?;
        checkout::gather(workspace, &start_states, &snapshot_nested).await?;
        CloudTurn::start(
            self.db.pool(),
            run.id,
            session,
            &serde_json::to_string(&start_states)?,
        )
        .await?;
        let remote = client.remote(base, session)?;
        let outgoing: Vec<(String, String)> = start_states
            .iter()
            .map(|state| {
                let dst = if state.path.is_empty() {
                    snapshot_ref.clone()
                } else {
                    checkout::nested_ref(&snapshot_nested, &state.path)
                };
                (state.commit.clone(), dst)
            })
            .collect();
        remote.push_all(workspace, &outgoing).await?;
        send_lfs_objects(&remote, workspace, &start_states).await?;
        let profile = run_profile(&run)?;
        if let Some(resume) = params.resume_session_id.as_deref() {
            if self.previous_turn_in_cloud(&run).await? == Some(false) {
                let (agent, id, cwd) = (
                    profile.executor,
                    resume.to_string(),
                    workspace.to_path_buf(),
                );
                let file = tokio::task::spawn_blocking(move || {
                    session_files::export(&Homes::of_this_machine(), agent, &id, &cwd)
                })
                .await?;
                match file {
                    Ok(file) => {
                        client
                            .request(
                                base,
                                Method::PUT,
                                &format!("/rpc/cloud/sessions/{session}/agent-session"),
                                Some(json!(file)),
                            )
                            .await?;
                        log.record(LogEntry::Stderr(
                            "This conversation continues in Cloud.".into(),
                        ))
                        .await;
                    }
                    // Nothing to carry: the agent starts its record there.
                    Err(SessionFileError::NotFound) => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        let started: Value = client.json(base, Method::POST, &format!("/rpc/cloud/repositories/{}/start", run.task_id), Some(json!({
            "prompt": params.prompt, "executor_profile_id": profile, "resume_session_id": params.resume_session_id,
            "snapshot": snapshot_ref,
        }))).await?;
        let remote_id = started["run_id"]
            .as_str()
            .ok_or_else(|| anyhow!("Cloud server returned no run id"))?;
        let remote_id = Uuid::parse_str(remote_id)?;
        sqlx::query("UPDATE task_runs SET executor_job_id = ? WHERE id = ?")
            .bind(remote_id.to_string())
            .bind(run.id)
            .execute(self.db.pool())
            .await?;
        self.events.run_changed(run.id).await;
        log.record(LogEntry::Stderr("Agent is running in Cloud.".into()))
            .await;
        let mut cursor = 0;
        let mut pending = HashSet::new();
        // A stop is asked of the machine once; the turn then ends when the
        // machine reports its run settled, with what it did fetched back.
        let mut stop_sent = false;
        loop {
            if stop.is_cancelled() && !stop_sent {
                stop_sent = true;
                client
                    .request(
                        base,
                        Method::POST,
                        &format!("/rpc/task-runs/{remote_id}/cancel"),
                        Some(json!({})),
                    )
                    .await?;
            }
            let snapshot_path = format!("/rpc/cloud/runs/{remote_id}/snapshot?cursor={cursor}");
            let snapshot: Snapshot = client.json(base, Method::GET, &snapshot_path, None).await?;
            for entry in &snapshot.logs {
                if !matches!(entry, LogEntry::Finished) {
                    log.record(entry.clone()).await;
                }
            }
            cursor = snapshot.log_cursor;
            for approval in snapshot.approvals {
                if !pending.insert(approval.approval_id.clone()) {
                    continue;
                }
                let detail: Value = client
                    .json(
                        base,
                        Method::GET,
                        &format!("/rpc/approvals/{}", approval.approval_id),
                        None,
                    )
                    .await?;
                let mut request: approvals::ApprovalRequest =
                    serde_json::from_value(detail["request"].clone())?;
                let is_question = request.tool_input.get("questions").is_some();
                request.task_run_id = run.id;
                let (local_request, waiter) = self.approvals.forward_with_waiter(request).await?;
                if is_question {
                    TaskRecord::set_awaiting_input(self.db.pool(), run.task_id, true).await?;
                    self.events.task_changed(run.task_id).await;
                }
                let _ = local_request;
                let client = client.clone();
                let base = base.clone();
                let task_id = run.task_id;
                let db = self.db.clone();
                let events = self.events.clone();
                let logs = log.clone();
                tokio::spawn(async move {
                    if let Ok(answer) = waiter.await {
                        if is_question
                            && TaskRecord::set_awaiting_input(db.pool(), task_id, false)
                                .await
                                .is_ok()
                        {
                            events.task_changed(task_id).await;
                        }
                        let body = json!({"status": answer.status, "answers": answer.answers, "responded_by": {"kind": "user"}});
                        if let Err(error) = client
                            .request(
                                &base,
                                Method::POST,
                                &format!("/rpc/approvals/{}/respond", approval.approval_id),
                                Some(body),
                            )
                            .await
                        {
                            logs.record(LogEntry::Stderr(format!("Could not deliver cloud approval: {error}. Sign in again and retry the turn."))).await;
                            warn!(%error, "Could not deliver cloud approval");
                        }
                    }
                });
            }
            if snapshot.settled
                && matches!(
                    snapshot.status,
                    RunStatus::Completed | RunStatus::Failed | RunStatus::Cancelled
                )
            {
                // Fetched even after a failure: what the agent did stays reviewable.
                let answer: Value = client
                    .json(
                        base,
                        Method::POST,
                        &format!("/rpc/cloud/runs/{remote_id}/result"),
                        Some(json!({})),
                    )
                    .await?;
                let (Some(remote_ref), Some(commit), Some(remote_nested)) = (
                    answer["ref"].as_str(),
                    answer["commit"].as_str(),
                    answer["nested"].as_str(),
                ) else {
                    return Err(anyhow!("Cloud returned no result"));
                };
                let reported: Vec<RepoState> = serde_json::from_value(answer["states"].clone())?;
                if cloud::transport::session_of(remote_ref) != Some(session)
                    || cloud::transport::session_of(remote_nested) != Some(session)
                {
                    return Err(anyhow!("Cloud returned another session's result"));
                }
                let result_ref = refs::result(session, run.id);
                let result_nested = refs::result_nested(session, run.id);
                remote
                    .fetch_all(
                        workspace,
                        &[
                            (remote_ref.to_string(), result_ref.clone()),
                            (format!("{remote_nested}/*"), format!("{result_nested}/*")),
                        ],
                    )
                    .await?;
                let fetched =
                    cloud::git(workspace, &["rev-parse", "--verify", &result_ref]).await?;
                let end_states = checkout::listed(workspace, &fetched, &result_nested).await?;
                if fetched != commit || end_states != reported {
                    return Err(anyhow!("The fetched result is not the one Cloud recorded"));
                }
                bring_lfs_objects(&remote, workspace, &end_states).await?;
                let outcome = if checkout::matches(workspace, &start_states).await? {
                    checkout::restore(workspace, &end_states, &result_nested).await?;
                    log.record(LogEntry::Stderr(
                        "Cloud result imported into this session’s branch.".into(),
                    ))
                    .await;
                    CloudTurnOutcome::Applied
                } else {
                    log.record(LogEntry::Stderr(
                        "This session’s files changed while the turn ran in Cloud. The result is kept aside until you choose what to do with it.".into(),
                    ))
                    .await;
                    CloudTurnOutcome::Diverged
                };
                CloudTurn::finish(
                    self.db.pool(),
                    run.id,
                    Some(&serde_json::to_string(&end_states)?),
                    outcome,
                )
                .await?;
                let head = cloud::git(workspace, &["rev-parse", "HEAD"]).await?;
                sqlx::query("UPDATE task_runs SET after_head_commit = ? WHERE id = ?")
                    .bind(&head)
                    .bind(run.id)
                    .execute(self.db.pool())
                    .await?;
                self.events.run_changed(run.id).await;
                self.settle_home_dir(run.task_id, workspace, &head).await;
                return Ok(match snapshot.status {
                    RunStatus::Completed => RunOutcome::Succeeded,
                    RunStatus::Cancelled => RunOutcome::Cancelled,
                    _ => RunOutcome::Failed {
                        reason: "The turn failed in Cloud.".to_string(),
                    },
                });
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_millis(300)) => {}
                () = stop.cancelled(), if !stop_sent => {}
            }
        }
    }
}

impl LocalContainerService {
    /// Whether the session's turn before `run` ran in Cloud; `None` when
    /// `run` is its first.
    pub(super) async fn previous_turn_in_cloud(
        &self,
        run: &TaskRun,
    ) -> Result<Option<bool>, sqlx::Error> {
        let previous: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM task_runs WHERE task_id = ? AND id != ? AND created_at <= ?
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(run.task_id)
        .bind(run.id)
        .bind(run.created_at)
        .fetch_optional(self.db.pool())
        .await?;
        match previous {
            Some(id) => Ok(Some(CloudTurn::find(self.db.pool(), id).await?.is_some())),
            None => Ok(None),
        }
    }

    /// Before a turn on this computer that follows one in Cloud: brings the
    /// agent's record of the conversation back from the session's machine,
    /// so the agent here continues where the one there stopped.
    pub(super) async fn bring_conversation_back(
        &self,
        run_id: Uuid,
        agent: BaseCodingAgent,
        resume: &str,
        workspace: &Path,
    ) -> Result<(), ContainerError> {
        let run = TaskRun::get(self.db.pool(), run_id).await?;
        if self.previous_turn_in_cloud(&run).await? != Some(true) {
            return Ok(());
        }
        let fetch = async {
            let client = CloudClient::connect().await?;
            let instance = client.instance(&run.task_id.to_string()).await?;
            let path = format!(
                "/rpc/cloud/sessions/{}/agent-session?agent={agent}&id={}",
                run.task_id,
                urlencoding_component(resume)
            );
            let response = client
                .request(&instance.endpoint, Method::GET, &path, None)
                .await;
            match response {
                Ok(response) => anyhow::Ok(Some(response.json::<SessionFile>().await?)),
                // The agent never kept a record there.
                Err(error) if error.to_string().contains("was not found") => Ok(None),
                Err(error) => Err(error),
            }
        };
        let file = fetch.await.map_err(|error| {
            ContainerError::Other(anyhow!(
                "Could not bring the conversation back from Cloud: {error}"
            ))
        })?;
        if let Some(file) = file {
            let cwd = workspace.to_path_buf();
            tokio::task::spawn_blocking(move || {
                session_files::import(&Homes::of_this_machine(), &file, &cwd)
            })
            .await?
            .map_err(|error| ContainerError::Other(error.into()))?;
        }
        Ok(())
    }
}

fn state_dir(workspace: &Path, state: &RepoState) -> PathBuf {
    if state.path.is_empty() {
        workspace.to_path_buf()
    } else {
        workspace.join(&state.path)
    }
}

/// Sends the LFS objects the states point to that are here and not on the
/// machine yet.
async fn send_lfs_objects(
    remote: &Remote,
    workspace: &Path,
    states: &[RepoState],
) -> anyhow::Result<()> {
    let mut seen = HashSet::new();
    for state in states {
        let dir = state_dir(workspace, state);
        let storage = lfs::storage(&dir).await?;
        for pointer in lfs::pointers(&dir, &state.commit).await? {
            if !seen.insert(pointer.oid.clone()) {
                continue;
            }
            let object = lfs::object_path(&storage, &pointer.oid);
            if object.is_file() && !remote.lfs_has(&pointer.oid).await? {
                remote.lfs_upload(&pointer.oid, &object).await?;
            }
        }
    }
    Ok(())
}

/// Brings the LFS objects the fetched states point to that are missing here.
/// Every state's commit is in the top repository after the fetch; a nested
/// repository chro makes here shares the top's storage.
async fn bring_lfs_objects(
    remote: &Remote,
    workspace: &Path,
    states: &[RepoState],
) -> anyhow::Result<()> {
    let mut seen = HashSet::new();
    for state in states {
        let dir = state_dir(workspace, state);
        let storage = if dir.join(".git").exists() {
            lfs::storage(&dir).await?
        } else {
            lfs::storage(workspace).await?
        };
        for pointer in lfs::pointers(workspace, &state.commit).await? {
            if !seen.insert((storage.clone(), pointer.oid.clone())) {
                continue;
            }
            if !lfs::object_path(&storage, &pointer.oid).is_file()
                && remote.lfs_has(&pointer.oid).await?
            {
                remote.lfs_download(&pointer.oid, &storage).await?;
            }
        }
    }
    Ok(())
}

fn urlencoding_component(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// What to do with a cloud result that came back to a checkout which had
/// changed while the turn ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CloudResultChoice {
    /// Merge the result into this computer's changes.
    Merge,
    /// Take the result; this computer's changes are set aside under a ref.
    Replace,
    /// Keep this computer's changes; the result stays under its ref.
    Keep,
}

/// What a diverged cloud result and this computer each changed since the
/// turn started: what a person weighs before choosing.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CloudResultChanges {
    /// Files the cloud turn changed.
    pub result: Vec<String>,
    /// Files changed in this computer's checkout while the turn ran.
    pub local: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CloudResolution {
    pub outcome: CloudTurnOutcome,
    /// Paths the merge left with conflict markers.
    pub conflicts: Vec<String>,
}

impl LocalContainerService {
    /// The files each side changed since the diverged turn started. Reading
    /// this computer's side records its working state as objects, as every
    /// cloud turn does, and writes no refs.
    pub async fn cloud_result_changes(
        &self,
        run_id: Uuid,
    ) -> Result<CloudResultChanges, ContainerError> {
        let turn = CloudTurn::find(self.db.pool(), run_id)
            .await?
            .filter(|turn| turn.outcome == CloudTurnOutcome::Diverged)
            .ok_or_else(|| ContainerError::BadRequest("This turn has no cloud result waiting"))?;
        let result = turn
            .result
            .ok_or_else(|| ContainerError::BadRequest("This turn has no cloud result waiting"))?;
        let run = TaskRun::get(self.db.pool(), run_id).await?;
        let workspace = PathBuf::from(
            run.workspace_path
                .ok_or_else(|| ContainerError::BadRequest("The session has no checkout"))?,
        );
        let start: Vec<RepoState> =
            serde_json::from_str(&turn.snapshot).map_err(anyhow::Error::from)?;
        let result: Vec<RepoState> = serde_json::from_str(&result).map_err(anyhow::Error::from)?;
        let local = checkout::capture(&workspace).await?;
        Ok(CloudResultChanges {
            result: checkout::changed_files(&workspace, &start, &result).await?,
            local: checkout::changed_files(&workspace, &start, &local).await?,
        })
    }

    /// Carries out the choice made about a diverged cloud result. Nothing is
    /// lost whatever the choice: the result keeps its ref, and changes it
    /// replaces are set aside under the session's local ref.
    pub async fn resolve_cloud_result(
        &self,
        run_id: Uuid,
        choice: CloudResultChoice,
    ) -> Result<CloudResolution, ContainerError> {
        let turn = CloudTurn::find(self.db.pool(), run_id)
            .await?
            .filter(|turn| turn.outcome == CloudTurnOutcome::Diverged)
            .ok_or_else(|| ContainerError::BadRequest("This turn has no cloud result waiting"))?;
        let result = turn
            .result
            .clone()
            .ok_or_else(|| ContainerError::BadRequest("This turn has no cloud result waiting"))?;
        let run = TaskRun::get(self.db.pool(), run_id).await?;
        let workspace = PathBuf::from(
            run.workspace_path
                .clone()
                .ok_or_else(|| ContainerError::BadRequest("The session has no checkout"))?,
        );
        if self.cloud_holds(&workspace) {
            return Err(ContainerError::BadRequest(
                "A turn is running in this checkout",
            ));
        }
        let _hold = self.hold_for_cloud(&workspace);
        let start: Vec<RepoState> =
            serde_json::from_str(&turn.snapshot).map_err(anyhow::Error::from)?;
        let result: Vec<RepoState> = serde_json::from_str(&result).map_err(anyhow::Error::from)?;
        let result_nested = refs::result_nested(turn.task_id, run_id);
        let set_aside = async {
            let local = checkout::capture(&workspace).await?;
            cloud::git(
                &workspace,
                &[
                    "update-ref",
                    &refs::local(turn.task_id, run_id),
                    &local[0].commit,
                ],
            )
            .await?;
            checkout::gather(
                &workspace,
                &local,
                &refs::local_nested(turn.task_id, run_id),
            )
            .await?;
            anyhow::Ok(())
        };
        let (outcome, conflicts) = match choice {
            CloudResultChoice::Keep => (CloudTurnOutcome::Kept, Vec::new()),
            CloudResultChoice::Replace => {
                set_aside.await?;
                checkout::restore(&workspace, &result, &result_nested).await?;
                (CloudTurnOutcome::Replaced, Vec::new())
            }
            CloudResultChoice::Merge => {
                set_aside.await?;
                let conflicts =
                    checkout::merge(&workspace, &start, &result, &result_nested).await?;
                (CloudTurnOutcome::Merged, conflicts)
            }
        };
        if !CloudTurn::resolve(self.db.pool(), run_id, outcome, &conflicts).await? {
            return Err(ContainerError::BadRequest(
                "The cloud result was already dealt with",
            ));
        }
        let head = cloud::git(&workspace, &["rev-parse", "HEAD"]).await?;
        self.settle_home_dir(run.task_id, &workspace, &head).await;
        Ok(CloudResolution { outcome, conflicts })
    }

    pub(super) async fn cloud_diff_stream(
        &self,
        run_id: Uuid,
        stats_only: bool,
    ) -> Result<BoxStream<'static, Result<LogEntry, std::io::Error>>, ContainerError> {
        let client = CloudClient::connect().await?;
        let output = stream::unfold(
            (client, self.db.pool().clone(), false),
            move |(client, pool, done)| async move {
                if done {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
                let mapping = sqlx::query_as::<_, (Option<String>, Option<String>)>("SELECT r.executor_job_id, l.endpoint FROM task_runs r JOIN session_execution_locations l ON l.task_id = r.task_id WHERE r.id = ?")
                    .bind(run_id).fetch_optional(&pool).await;
                let (remote_id, endpoint) = match mapping {
                    Ok(Some((Some(remote_id), Some(endpoint)))) => (remote_id, endpoint),
                    Ok(_) => {
                        let terminal: Option<RunStatus> = sqlx::query_scalar("SELECT status FROM task_runs WHERE id = ?").bind(run_id).fetch_optional(&pool).await.ok().flatten();
                        let done = matches!(terminal, None | Some(RunStatus::Failed | RunStatus::Cancelled | RunStatus::Completed));
                        let entries = if done { vec![Ok(diff_stream::snapshot_complete()), Ok(LogEntry::Finished)] } else { vec![Ok(diff_stream::snapshot_complete())] };
                        return Some((stream::iter(entries), (client, pool, done)));
                    }
                    Err(error) => return Some((stream::iter(vec![Err(std::io::Error::other(error.to_string()))]), (client, pool, true))),
                };
                let result = client
                    .json::<Value>(
                        &endpoint,
                        Method::GET,
                        &format!("/rpc/cloud/runs/{remote_id}/diff"),
                        None,
                    )
                    .await;
                let (entries, done) = match result {
                    Ok(value) => {
                        let mut entry = value["entry"].clone();
                        if stats_only {
                            if let Some(diffs) = entry
                                .pointer_mut("/payload/0/value")
                                .and_then(Value::as_object_mut)
                            {
                                for diff in diffs.values_mut() {
                                    if let Some(content) =
                                        diff.get_mut("content").and_then(Value::as_object_mut)
                                    {
                                        content.insert("old_content".into(), Value::Null);
                                        content.insert("new_content".into(), Value::Null);
                                        content.insert("content_omitted".into(), Value::Bool(true));
                                    }
                                }
                            }
                        }
                        let done = value["settled"].as_bool().unwrap_or(false);
                        let entry: LogEntry =
                            serde_json::from_value(entry).unwrap_or(LogEntry::Finished);
                        let mut entries = vec![Ok(entry), Ok(diff_stream::snapshot_complete())];
                        if done {
                            entries.push(Ok(LogEntry::Finished));
                        }
                        (entries, done)
                    }
                    Err(error) => (vec![Err(std::io::Error::other(error.to_string()))], true),
                };
                Some((stream::iter(entries), (client, pool, done)))
            },
        )
        .flatten()
        .boxed();
        Ok(output)
    }
}

/// Infrastructure failures must enter the same persisted raw protocol as CLI
/// failures, so both live normalization and replay display the explanation.
fn cloud_error_entry(kind: BaseCodingAgent, message: &str) -> LogEntry {
    let raw = match kind {
        BaseCodingAgent::Codex => {
            executors::executors::codex::normalize_logs::Error::launch_error(message.to_string())
                .raw()
        }
        BaseCodingAgent::Pi => {
            executors::executors::pi::normalize_logs::PiError::launch_error(message.to_string())
                .raw()
        }
        BaseCodingAgent::Hermes => executors::executors::hermes::error_line(message),
        BaseCodingAgent::ClaudeCode | BaseCodingAgent::Grok => {
            json!({"type": "result", "is_error": true, "error": message}).to_string()
        }
        BaseCodingAgent::Gemini => {
            json!({"type": "result", "status": "error", "error": {"type": "infrastructure", "message": message}}).to_string()
        }
        BaseCodingAgent::Antigravity => executors::executors::antigravity::error_line(message),
    };
    LogEntry::Stdout(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cloud_failures_remain_visible_after_transcript_replay() {
        let agents = [
            (
                BaseCodingAgent::Codex,
                CodingAgent::Codex(serde_json::from_value(json!({})).unwrap()),
            ),
            (BaseCodingAgent::ClaudeCode, CodingAgent::default()),
            (
                BaseCodingAgent::Gemini,
                CodingAgent::Gemini(Default::default()),
            ),
            (BaseCodingAgent::Grok, CodingAgent::Grok(Default::default())),
            (
                BaseCodingAgent::Pi,
                CodingAgent::Pi(executors::executors::pi::Pi::default()),
            ),
            (
                BaseCodingAgent::Antigravity,
                CodingAgent::Antigravity(Default::default()),
            ),
            (
                BaseCodingAgent::Hermes,
                CodingAgent::Hermes(executors::executors::hermes::Hermes::default()),
            ),
        ];
        for (kind, agent) in agents {
            let entries = [
                cloud_error_entry(kind, "Cloud sign-in expired. Sign in again."),
                LogEntry::Finished,
            ];
            let replay = agent.replay_log_entries(&entries, Path::new("."));
            assert!(serde_json::to_string(&replay)
                .unwrap()
                .contains("Cloud sign-in expired"));
        }
    }
}
