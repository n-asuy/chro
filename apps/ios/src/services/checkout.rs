//! What every right-dock service shares: which checkout a session's dock reads,
//! the `/rpc` request conventions, the run diff stream and the repo-events
//! invalidations.
use super::{stream_frame, Client};
use crate::api::{ApiCode, ApiError};
use backend_protocol::{PatchDocument, StreamFrame};
use mobile_link::client::{LinkError, RawRequest, RawResponse, StreamEvent};
use mobile_link::routes::{self, Scoped};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use server_contract::operator::ErrorCode;
use server_contract::Diff;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Which checkout the dock, the editor and the gallery read: the project's
/// main checkout (`/rpc/projects/:project_id/*`) or the worktree of a
/// session's latest run (`/rpc/task-runs/:id/*`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CheckoutScope {
    Project(String),
    Run(String),
}

impl CheckoutScope {
    pub fn is_run(&self) -> bool {
        matches!(self, Self::Run(_))
    }

    pub fn session_id(&self) -> Option<&str> {
        match self {
            Self::Run(id) => Some(id),
            Self::Project(_) => None,
        }
    }
}

/// The run a session's dock reads: its id and its worktree on the desktop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedRun {
    pub id: String,
    pub worktree_path: Option<String>,
    /// The session has a worktree of its own that still exists.
    pub has_worktree: bool,
}

/// How long a resolved run is reused; a new run of the session shows within it.
const RUN_CACHE: Duration = Duration::from_secs(5);

/// Bursts of repo events collapse into one reload after this long (repo-events.ts).
pub const INVALIDATE_DEBOUNCE: Duration = Duration::from_millis(300);
/// A repo-events subscription that ended is opened again after this long.
const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(2);

/// One change of a run or working tree (log-types `Diff`), keyed by path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileChange {
    pub diff: Diff,
}

impl FileChange {
    /// The path rows and keys use (`Diff::path_key`).
    pub fn path(&self) -> &str {
        self.diff
            .new_path
            .as_deref()
            .or(self.diff.old_path.as_deref())
            .unwrap_or("")
    }

    pub fn old_content(&self) -> &str {
        self.diff.old_content.as_deref().unwrap_or("")
    }

    pub fn new_content(&self) -> &str {
        self.diff.new_content.as_deref().unwrap_or("")
    }
}

/// The shared request plumbing of the right-dock services.
#[derive(Clone)]
pub struct PanelCalls {
    client: Client,
    runs: Arc<Mutex<HashMap<String, (ResolvedRun, Instant)>>>,
}

impl PanelCalls {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            runs: Arc::default(),
        }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    /// The run the dock of a session reads (task-run-selection.ts
    /// `selectTargetTaskRun`): the running one, else the newest.
    pub async fn run(&self, session_id: &str) -> Result<ResolvedRun, ApiError> {
        if let Some((run, at)) = self.runs.lock().unwrap().get(session_id) {
            if at.elapsed() < RUN_CACHE {
                return Ok(run.clone());
            }
        }
        #[derive(Deserialize)]
        struct Run {
            id: String,
            status: String,
            #[serde(default)]
            created_at: Option<String>,
            #[serde(default)]
            container_ref: Option<String>,
            #[serde(default)]
            branch_name: Option<String>,
            #[serde(default)]
            worktree_deleted: bool,
        }
        #[derive(Deserialize)]
        struct Runs {
            runs: Vec<Run>,
        }
        let mut runs: Runs = self
            .json(RawRequest::route(&routes::TASK_RUNS, &[session_id]))
            .await?;
        // RFC 3339 stamps of one server sort as text.
        runs.runs.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        let pick = runs
            .runs
            .iter()
            .position(|r| r.status == "running")
            .or((!runs.runs.is_empty()).then_some(0))
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "Run not found."))?;
        let run = &runs.runs[pick];
        let resolved = ResolvedRun {
            id: run.id.clone(),
            worktree_path: run.container_ref.clone(),
            has_worktree: run.container_ref.is_some()
                && run.branch_name.is_some()
                && !run.worktree_deleted,
        };
        self.runs
            .lock()
            .unwrap()
            .insert(session_id.to_owned(), (resolved.clone(), Instant::now()));
        Ok(resolved)
    }

    /// The checkout a session's dock reads (use-active-workspace-scope.ts): its
    /// worktree while it has one, else the project's main checkout.
    pub async fn scope(&self, project_id: &str, session_id: Option<&str>) -> CheckoutScope {
        let Some(session) = session_id else {
            return CheckoutScope::Project(project_id.to_owned());
        };
        match self.run(session).await {
            Ok(run) if !run.has_worktree => CheckoutScope::Project(project_id.to_owned()),
            _ => CheckoutScope::Run(session.to_owned()),
        }
    }

    /// A call to `route` on the checkout `scope` reads: the project's main
    /// checkout, or the worktree of the run the session's dock reads. `params`
    /// fill the template after the project or run id.
    pub async fn scoped(
        &self,
        route: &Scoped,
        scope: &CheckoutScope,
        params: &[&str],
    ) -> Result<RawRequest, ApiError> {
        Ok(match scope {
            CheckoutScope::Project(id) => {
                RawRequest::route(&route.project, &[&[id.as_str()], params].concat())
            }
            CheckoutScope::Run(session) => {
                let run = self.run(session).await?;
                RawRequest::route(&route.run, &[&[run.id.as_str()], params].concat())
            }
        })
    }

    /// One router call; a non-2xx answer is an error with the server's text.
    pub async fn send(&self, request: RawRequest) -> Result<RawResponse, ApiError> {
        let response = self.client.send(request).await?;
        if response.is_success() {
            Ok(response)
        } else {
            Err(refusal(&response))
        }
    }

    /// The JSON body of a 2xx answer, decoded.
    pub async fn json<T: DeserializeOwned>(&self, request: RawRequest) -> Result<T, ApiError> {
        let value = match self.send(request).await? {
            RawResponse::Json { body, .. } => body,
            RawResponse::Text { text, .. } => serde_json::from_str(&text).map_err(unexpected)?,
            RawResponse::Binary { data, .. } => {
                serde_json::from_slice(&data).map_err(unexpected)?
            }
        };
        serde_json::from_value(value).map_err(unexpected)
    }

    /// A file's bytes (`binary-file`) and content type, whichever shape the host answered in.
    pub async fn bytes(&self, request: RawRequest) -> Result<(Vec<u8>, String), ApiError> {
        Ok(match self.send(request).await? {
            RawResponse::Binary {
                data, content_type, ..
            } => (data, content_type),
            RawResponse::Text {
                text, content_type, ..
            } => (text.into_bytes(), content_type),
            RawResponse::Json { body, .. } => {
                (body.to_string().into_bytes(), "application/json".into())
            }
        })
    }

    /// The run's diff (use-diff-stream.ts): `/rpc/task-runs/:id/diff` up to
    /// the empty patch that closes its first snapshot, by path.
    pub async fn diff_snapshot(
        &self,
        run_id: &str,
        stats_only: bool,
    ) -> Result<Vec<FileChange>, ApiError> {
        let params = json!({"id": run_id, "stats_only": stats_only});
        let mut subscription = self
            .client
            .subscribe("/rpc/task-runs/:id/diff", move || params.clone());
        let empty = || PatchDocument::with_root(json!({"diffs": {}, "approvals": {}}));
        let mut document = empty();
        while let Some(event) = subscription.next().await {
            match event.map_err(ApiError::from)? {
                StreamEvent::Started => document = empty(),
                StreamEvent::Message(message) => match stream_frame(message) {
                    StreamFrame::JsonPatch(patch)
                        if patch.as_array().is_some_and(Vec::is_empty) =>
                    {
                        return Ok(changes_in(document.root()));
                    }
                    StreamFrame::JsonPatch(patch) => document.apply(&patch).map_err(|error| {
                        ApiError::new(ErrorCode::Internal, format!("Bad patch: {error}."))
                    })?,
                    StreamFrame::Error(message) => {
                        return Err(ApiError::new(ErrorCode::Internal, message))
                    }
                    _ => {}
                },
            }
        }
        Err(ApiError::new(
            ErrorCode::Internal,
            "The diff stream closed before its first snapshot.",
        ))
    }

    /// Invalidations from `/streams/{task-runs/:id|projects/:project_id}/repo-events`
    /// (repo-events.ts): once at subscription and after every reconnect, then
    /// once per burst of relevant notifications. Ends when the receiver is
    /// dropped or the link stops for good.
    pub fn invalidations(
        &self,
        scope: CheckoutScope,
        channels: &'static [&'static str],
    ) -> mpsc::Receiver<()> {
        let (sender, receiver) = mpsc::channel(1);
        let calls = self.clone();
        self.client.runtime().spawn(async move {
            loop {
                let (stream, params) = match &scope {
                    CheckoutScope::Project(id) => (
                        "/streams/projects/:project_id/repo-events",
                        json!({"project_id": id}),
                    ),
                    CheckoutScope::Run(session) => match calls.run(session).await {
                        Ok(run) => ("/streams/task-runs/:id/repo-events", json!({"id": run.id})),
                        Err(error) if is_terminal(&error) => return,
                        Err(_) => {
                            // Without a run there is nothing to watch; the reader still loads once.
                            if signal(&sender).is_err() {
                                return;
                            }
                            tokio::time::sleep(RESUBSCRIBE_DELAY).await;
                            continue;
                        }
                    },
                };
                let mut subscription = calls.client.subscribe(stream, move || params.clone());
                let mut deadline: Option<tokio::time::Instant> = None;
                let ended = loop {
                    let next = async {
                        match deadline {
                            Some(at) => tokio::time::timeout_at(at, subscription.next()).await,
                            None => Ok(subscription.next().await),
                        }
                    };
                    tokio::select! {
                        biased;
                        _ = sender.closed() => return,
                        event = next => match event {
                            Err(_) => {
                                deadline = None;
                                if signal(&sender).is_err() { return; }
                            }
                            Ok(Some(Ok(StreamEvent::Started))) => {
                                deadline = None;
                                if signal(&sender).is_err() { return; }
                            }
                            Ok(Some(Ok(StreamEvent::Message(message)))) => {
                                if is_relevant(&message, channels) && deadline.is_none() {
                                    deadline = Some(tokio::time::Instant::now() + INVALIDATE_DEBOUNCE);
                                }
                            }
                            Ok(Some(Err(error))) => break Some(error),
                            Ok(None) => break None,
                        }
                    }
                };
                if matches!(
                    ended,
                    Some(LinkError::Stopped | LinkError::AuthFailed | LinkError::IncompatibleApi)
                ) {
                    return;
                }
                tokio::select! {
                    _ = sender.closed() => return,
                    _ = tokio::time::sleep(RESUBSCRIBE_DELAY) => {}
                }
            }
        });
        receiver
    }
}

/// Sends a reload signal; a pending one already covers it. Errs when the reader is gone.
fn signal(sender: &mpsc::Sender<()>) -> Result<(), ()> {
    match sender.try_send(()) {
        Ok(()) | Err(mpsc::error::TrySendError::Full(())) => Ok(()),
        Err(mpsc::error::TrySendError::Closed(())) => Err(()),
    }
}

fn is_terminal(error: &ApiError) -> bool {
    error.is(ErrorCode::Unauthorized) || error.is(ErrorCode::ContractMismatch)
}

/// The answer the dock shows for a failed call made over a live link but lost
/// on the way: it may have taken effect.
pub fn is_outcome_unknown(error: &ApiError) -> bool {
    error.is(ErrorCode::Timeout) || error.is(ErrorCode::Unreachable)
}

fn unexpected(_: serde_json::Error) -> ApiError {
    ApiError::new(ErrorCode::Internal, "Unexpected response from the desktop.")
}

/// The text of an error answer, as the desktop shows it, with the Git
/// failure the desktop named.
pub fn refusal(response: &RawResponse) -> ApiError {
    let status = response.status();
    let (text, git) = match response {
        RawResponse::Text { text, .. } => (text.clone(), None),
        RawResponse::Json { body, .. } => {
            match serde_json::from_value::<server_contract::RpcErrorBody>(body.clone()) {
                Ok(refusal) => (refusal.error.message, refusal.error.git),
                Err(_) => (body_text(body), None),
            }
        }
        RawResponse::Binary { .. } => (String::new(), None),
    };
    let text = if text.trim().is_empty() {
        format!("Request failed with status {status}")
    } else {
        text
    };
    let code = match status {
        400 | 422 => ErrorCode::InvalidRequest,
        401 | 403 => ErrorCode::Unauthorized,
        404 => ErrorCode::NotFound,
        408 => ErrorCode::Timeout,
        409 => ErrorCode::GitConflict,
        _ => ErrorCode::Internal,
    };
    ApiError {
        code: if status == 413 {
            ApiCode::parse("reply_too_large")
        } else {
            ApiCode::Known(code)
        },
        message: text,
        git,
    }
}

fn body_text(body: &Value) -> String {
    match body {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Object(object) => object
            .get("message")
            .or_else(|| object.get("error"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| body.to_string()),
        other => other.to_string(),
    }
}

/// `repoEventMatches`: a `repo_event` on a wanted channel, or a resync.
pub fn is_relevant(message: &Value, channels: &[&str]) -> bool {
    message["type"] == "repo_event"
        && message["payload"]["channel"]
            .as_str()
            .is_some_and(|c| c == "resync" || channels.contains(&c))
}

/// `{diffs: {path: {type: "DIFF", content}}}` as changes, by path.
pub fn changes_in(document: &Value) -> Vec<FileChange> {
    let Some(diffs) = document.get("diffs").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut keys: Vec<&String> = diffs.keys().collect();
    keys.sort();
    keys.into_iter()
        .filter_map(|key| {
            let entry = &diffs[key];
            let content = if entry["type"] == "DIFF" && entry["content"].is_object() {
                &entry["content"]
            } else {
                entry
            };
            decode_diff(content.clone()).map(|diff| FileChange { diff })
        })
        .collect()
}

/// A log-types `Diff`, tolerating the fields older servers leave out.
pub fn decode_diff(mut value: Value) -> Option<Diff> {
    let object = value.as_object_mut()?;
    if !object.contains_key("change") {
        let kind = object.get("kind").cloned()?;
        object.insert("change".into(), kind);
    }
    for key in [
        "old_path",
        "new_path",
        "old_content",
        "new_content",
        "additions",
        "deletions",
    ] {
        object.entry(key).or_insert(Value::Null);
    }
    object
        .entry("content_omitted")
        .or_insert(Value::Bool(false));
    serde_json::from_value(value).ok()
}

#[cfg(test)]
pub(crate) mod testing {
    //! A fake desktop that answers router calls and streams by route.
    use super::*;
    use mobile_link::client::testing::{default_answer, ok, streaming, Answer, FakeDesk, Received};

    /// What a route answers: a JSON body with a status.
    pub fn reply(status: u16, body: Value) -> Option<(u16, Value)> {
        Some((status, body))
    }

    /// A desk whose `request` calls go to `routes(method, path, query, body)`
    /// (unanswered routes 404) and whose subscriptions to `stream` deliver
    /// `streams(stream, params)` after the ready message.
    pub fn desk(
        routes: impl Fn(&str, &str, &Value, &Value) -> Option<(u16, Value)> + Send + Sync + 'static,
        streams: impl Fn(&str, &Value) -> Vec<Value> + Send + Sync + 'static,
    ) -> FakeDesk {
        let desk = FakeDesk::new();
        desk.answer(move |r: &Received| match r.method.as_str() {
            "request" => {
                let p = &r.params;
                let answer = routes(
                    p["method"].as_str().unwrap_or(""),
                    p["path"].as_str().unwrap_or(""),
                    &p["query"],
                    &p["body"],
                );
                let (status, body) =
                    answer.unwrap_or((404, json!({"message": "path does not exist"})));
                vec![ok(&r.id, json!({"status": status, "body": body}))]
            }
            "subscribe" => {
                let stream = r.params["stream"].as_str().unwrap_or("");
                let id = mobile_link::client::testing::subscription_id(&r.id);
                let mut answers = vec![Answer::Envelope(streaming(
                    &r.id,
                    json!({"type": "ready", "subscriptionId": id}),
                ))];
                for message in streams(stream, &r.params["params"]) {
                    answers.push(Answer::Envelope(streaming(
                        &r.id,
                        json!({"type": "message", "subscriptionId": id, "data": message}),
                    )));
                }
                answers
            }
            _ => default_answer(r),
        });
        desk
    }

    pub fn client(desk: &FakeDesk) -> Client {
        let link = desk.link(&desk.offer().device_token);
        link.start();
        Client::new(link, tokio::runtime::Handle::current())
    }

    /// `/rpc/tasks/:id/runs` with one run.
    pub fn runs(run_id: &str, worktree: Option<&str>) -> Value {
        json!({"runs": [{
            "id": run_id, "status": "completed", "created_at": "2026-12-01T00:00:00Z",
            "container_ref": worktree, "branch_name": worktree.map(|_| "chro/s"), "worktree_deleted": false
        }]})
    }

    /// A diff stream's first snapshot of `diffs` (path → Diff JSON).
    pub fn diff_snapshot(diffs: &[(&str, Value)]) -> Vec<Value> {
        let mut operations = vec![json!({"op": "replace", "path": "/diffs", "value": {}})];
        for (path, diff) in diffs {
            operations.push(json!({
                "op": "add",
                "path": format!("/diffs/{}", path.replace('~', "~0").replace('/', "~1")),
                "value": {"type": "DIFF", "content": diff},
            }));
        }
        vec![
            json!({"type": "json_patch", "payload": operations}),
            json!({"type": "json_patch", "payload": []}),
        ]
    }

    pub fn diff_json(change: &str, path: &str, old: Option<&str>, new: Option<&str>) -> Value {
        json!({
            "change": change, "old_path": if change == "added" { None } else { Some(path) },
            "new_path": if change == "deleted" { None } else { Some(path) },
            "old_content": old, "new_content": new, "content_omitted": false,
            "additions": null, "deletions": null,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_session_reads_its_running_run_else_the_newest() {
        let desk = desk(
            |_, path, _, _| match path {
                "/rpc/tasks/s1/runs" => reply(
                    200,
                    json!({"runs": [
                        {"id": "old", "status": "completed", "created_at": "2026-11-01T00:00:00Z", "container_ref": "/w", "branch_name": "b", "worktree_deleted": false},
                        {"id": "live", "status": "running", "created_at": "2026-10-01T00:00:00Z", "container_ref": "/w", "branch_name": "b", "worktree_deleted": false},
                    ]}),
                ),
                "/rpc/tasks/s2/runs" => reply(
                    200,
                    json!({"runs": [
                        {"id": "a", "status": "completed", "created_at": "2026-11-01T00:00:00Z", "container_ref": null, "worktree_deleted": false},
                        {"id": "b", "status": "failed", "created_at": "2026-11-02T00:00:00Z", "container_ref": null, "worktree_deleted": false},
                    ]}),
                ),
                _ => None,
            },
            |_, _| vec![],
        );
        let calls = PanelCalls::new(client(&desk));
        assert_eq!(calls.run("s1").await.unwrap().id, "live");
        assert_eq!(calls.run("s2").await.unwrap().id, "b");
        // Without a worktree the session reads the project's checkout.
        assert_eq!(
            calls.scope("p", Some("s2")).await,
            CheckoutScope::Project("p".into())
        );
        assert_eq!(
            calls.scope("p", Some("s1")).await,
            CheckoutScope::Run("s1".into())
        );
        assert_eq!(
            calls.scope("p", None).await,
            CheckoutScope::Project("p".into())
        );
        let request = calls
            .scoped(&routes::FILE, &CheckoutScope::Run("s1".into()), &[])
            .await
            .unwrap();
        assert_eq!(request.path(), "/rpc/task-runs/live/file");
        // The second resolution of s1 came from the cache.
        assert_eq!(desk.received("request").len(), 2);
        calls.client().link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn the_diff_snapshot_ends_at_the_empty_patch() {
        let desk = desk(
            |_, _, _, _| None,
            |stream, params| {
                assert_eq!(stream, "/rpc/task-runs/:id/diff");
                assert_eq!(params["id"], "r1");
                diff_snapshot(&[
                    (
                        "src/b.ts",
                        diff_json("modified", "src/b.ts", Some("a\n"), Some("b\n")),
                    ),
                    ("a.md", diff_json("added", "a.md", None, Some("x"))),
                ])
            },
        );
        let calls = PanelCalls::new(client(&desk));
        let changes = calls.diff_snapshot("r1", false).await.unwrap();
        let paths: Vec<&str> = changes.iter().map(FileChange::path).collect();
        assert_eq!(paths, ["a.md", "src/b.ts"]);
        assert_eq!(changes[1].old_content(), "a\n");
        calls.client().link().stop();
    }

    /// The desktop drops a diff operation it cannot apply and applies the rest of the frame.
    #[tokio::test(start_paused = true)]
    async fn an_unapplicable_diff_operation_does_not_hold_back_the_rest_of_its_frame() {
        let desk = desk(
            |_, _, _, _| None,
            |_, _| {
                let [snapshot, end] =
                    diff_snapshot(&[("a.md", diff_json("added", "a.md", None, Some("x")))])
                        .try_into()
                        .unwrap();
                vec![
                    snapshot,
                    json!({"type": "json_patch", "payload": [
                        {"op": "replace", "path": "/diffs/a.md/type/kind", "value": "x"},
                        {"op": "add", "path": "/diffs/b.md", "value": {
                            "type": "DIFF", "content": diff_json("added", "b.md", None, Some("y"))
                        }}
                    ]}),
                    end,
                ]
            },
        );
        let calls = PanelCalls::new(client(&desk));
        let changes = calls.diff_snapshot("r1", false).await.unwrap();
        let paths: Vec<&str> = changes.iter().map(FileChange::path).collect();
        assert_eq!(paths, ["a.md", "b.md"]);
        calls.client().link().stop();
    }

    #[tokio::test(start_paused = true)]
    async fn repo_events_signal_once_per_burst_of_relevant_events() {
        let desk = desk(
            |_, _, _, _| None,
            |stream, params| {
                assert_eq!(stream, "/streams/projects/:project_id/repo-events");
                assert_eq!(params["project_id"], "p");
                vec![
                    json!({"type": "repo_event", "payload": {"channel": "files"}}),
                    json!({"type": "repo_event", "payload": {"channel": "files"}}),
                    json!({"type": "repo_event", "payload": {"channel": "cbase"}}),
                ]
            },
        );
        let calls = PanelCalls::new(client(&desk));
        let mut signals = calls.invalidations(CheckoutScope::Project("p".into()), &["files"]);
        // Once at subscription, once for the burst.
        assert_eq!(signals.recv().await, Some(()));
        assert_eq!(signals.recv().await, Some(()));
        let more = tokio::time::timeout(Duration::from_secs(1), signals.recv()).await;
        assert!(more.is_err(), "the irrelevant event signals nothing");
        calls.client().link().stop();
    }

    #[test]
    fn error_answers_carry_the_servers_text() {
        let text = refusal(&RawResponse::Text {
            status: 400,
            content_type: "text/plain".into(),
            text: "bad request: rebase in progress".into(),
        });
        assert!(text.is(ErrorCode::InvalidRequest));
        assert_eq!(text.message, "bad request: rebase in progress");
        let empty = refusal(&RawResponse::Json {
            status: 500,
            body: Value::Null,
        });
        assert_eq!(empty.message, "Request failed with status 500");
    }

    #[test]
    fn a_git_refusal_keeps_the_failure_the_desktop_named() {
        let error = refusal(&RawResponse::Json {
            status: 409,
            body: json!({"error": {
                "message": "worktree has uncommitted changes: a.rs",
                "git": "worktree_dirty"
            }}),
        });
        assert!(error.is(ErrorCode::GitConflict));
        assert_eq!(error.message, "worktree has uncommitted changes: a.rs");
        assert_eq!(error.git, Some(server_contract::GitFailure::WorktreeDirty));
    }
}
