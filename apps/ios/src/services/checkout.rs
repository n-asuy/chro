//! What every right-dock service shares (SwiftUI app: ChroServices
//! `PanelLiveCalls`, `CheckoutScope`): which checkout a session's dock reads,
//! the `/rpc` request conventions, the run diff stream and the repo-events
//! invalidations.
use super::Client;
use crate::api::{ApiCode, ApiError};
use mobile_link::client::{HttpMethod, LinkError, RawRequest, RawResponse, StreamEvent};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};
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
            .json(
                HttpMethod::Get,
                &["rpc", "tasks", session_id, "runs"],
                &[],
                None,
            )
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

    /// `/rpc/projects/:project_id` or `/rpc/task-runs/:id` as path segments.
    pub async fn base(&self, scope: &CheckoutScope) -> Result<Vec<String>, ApiError> {
        Ok(match scope {
            CheckoutScope::Project(id) => vec!["rpc".into(), "projects".into(), id.clone()],
            CheckoutScope::Run(session) => {
                vec![
                    "rpc".into(),
                    "task-runs".into(),
                    self.run(session).await?.id,
                ]
            }
        })
    }

    /// One router call; a non-2xx answer is an error with the server's text.
    pub async fn send(
        &self,
        method: HttpMethod,
        segments: &[impl AsRef<str>],
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<RawResponse, ApiError> {
        let mut request = RawRequest::new(method, RawRequest::path(segments));
        for (key, value) in query {
            request = request.query(*key, *value);
        }
        if let Some(body) = body {
            request = request.body(body);
        }
        let response = self.client.send(request).await?;
        if response.is_success() {
            Ok(response)
        } else {
            Err(refusal(&response))
        }
    }

    /// The JSON body of a 2xx answer, decoded.
    pub async fn json<T: DeserializeOwned>(
        &self,
        method: HttpMethod,
        segments: &[impl AsRef<str>],
        query: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<T, ApiError> {
        let value = match self.send(method, segments, query, body).await? {
            RawResponse::Json { body, .. } => body,
            RawResponse::Text { text, .. } => serde_json::from_str(&text).map_err(unexpected)?,
            RawResponse::Binary { data, .. } => {
                serde_json::from_slice(&data).map_err(unexpected)?
            }
        };
        serde_json::from_value(value).map_err(unexpected)
    }

    /// A file's bytes (`binary-file`) and content type, whichever shape the host answered in.
    pub async fn bytes(
        &self,
        segments: &[impl AsRef<str>],
        query: &[(&str, &str)],
    ) -> Result<(Vec<u8>, String), ApiError> {
        Ok(
            match self.send(HttpMethod::Get, segments, query, None).await? {
                RawResponse::Binary {
                    data, content_type, ..
                } => (data, content_type),
                RawResponse::Text {
                    text, content_type, ..
                } => (text.into_bytes(), content_type),
                RawResponse::Json { body, .. } => {
                    (body.to_string().into_bytes(), "application/json".into())
                }
            },
        )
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
        let empty = json!({"diffs": {}, "approvals": {}});
        let mut document = empty.clone();
        while let Some(event) = subscription.next().await {
            match event.map_err(ApiError::from)? {
                StreamEvent::Started => document = empty.clone(),
                StreamEvent::Message(message) => match StreamMessage::parse(message)? {
                    StreamMessage::Patch(operations) if operations.is_empty() => {
                        return Ok(changes_in(&document));
                    }
                    StreamMessage::Patch(operations) => apply_patch(&mut document, &operations)?,
                    StreamMessage::Failure(message) => {
                        return Err(ApiError::new(ErrorCode::Internal, message))
                    }
                    StreamMessage::Other { .. } | StreamMessage::Finished => {}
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

/// The text of an error answer, as the desktop shows it (`desktopFetch` throws the body text).
pub fn refusal(response: &RawResponse) -> ApiError {
    let status = response.status();
    let text = match response {
        RawResponse::Text { text, .. } => text.clone(),
        RawResponse::Json { body, .. } => match body {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            Value::Object(object) => object
                .get("message")
                .or_else(|| object.get("error"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| body.to_string()),
            other => other.to_string(),
        },
        RawResponse::Binary { .. } => String::new(),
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
        code: ApiCode::Known(code),
        message: text,
    }
}

/// One message of a `/streams/*` or `/rpc/*` stream (log-types `LogEntry`,
/// tagged `{type, payload}`), or the `{"error"}` a failing stream sends.
#[derive(Debug, PartialEq)]
pub enum StreamMessage {
    Patch(Vec<Value>),
    Finished,
    Failure(String),
    Other { kind: String, payload: Value },
}

impl StreamMessage {
    pub fn parse(message: Value) -> Result<Self, ApiError> {
        let malformed = || ApiError::new(ErrorCode::Internal, "Unexpected stream message.");
        let Value::Object(mut object) = message else {
            return Err(malformed());
        };
        if let Some(Value::String(error)) = object.get("error") {
            return Ok(Self::Failure(error.clone()));
        }
        let kind = object
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(malformed)?
            .to_owned();
        let payload = object.remove("payload").unwrap_or(Value::Null);
        Ok(match kind.as_str() {
            "json_patch" => match payload {
                Value::Array(operations) => Self::Patch(operations),
                _ => return Err(malformed()),
            },
            "finished" => Self::Finished,
            _ => Self::Other { kind, payload },
        })
    }
}

/// `repoEventMatches`: a `repo_event` on a wanted channel, or a resync.
pub fn is_relevant(message: &Value, channels: &[&str]) -> bool {
    match StreamMessage::parse(message.clone()) {
        Ok(StreamMessage::Other { kind, payload }) if kind == "repo_event" => payload
            .get("channel")
            .and_then(Value::as_str)
            .is_some_and(|c| c == "resync" || channels.contains(&c)),
        _ => false,
    }
}

/// RFC 6902 `add`, `replace` and `remove` (the operations the desktop's
/// streams emit) with RFC 6901 pointers. A `replace` of a missing object
/// member sets it: every stream opens with `replace /<collection>`.
pub fn apply_patch(document: &mut Value, operations: &[Value]) -> Result<(), ApiError> {
    let malformed = |what: &str| ApiError::new(ErrorCode::Internal, format!("Bad patch: {what}."));
    for operation in operations {
        let op = operation["op"].as_str().ok_or_else(|| malformed("op"))?;
        let path = operation["path"]
            .as_str()
            .ok_or_else(|| malformed("path"))?;
        let mut tokens: Vec<String> = if path.is_empty() {
            Vec::new()
        } else if let Some(rest) = path.strip_prefix('/') {
            rest.split('/')
                .map(|t| t.replace("~1", "/").replace("~0", "~"))
                .collect()
        } else {
            return Err(malformed("pointer"));
        };
        let Some(last) = tokens.pop() else {
            match op {
                "add" | "replace" => *document = operation["value"].clone(),
                _ => return Err(malformed("remove of the root")),
            }
            continue;
        };
        let mut node = &mut *document;
        for token in &tokens {
            node = match node {
                Value::Object(map) => map
                    .entry(token.clone())
                    .or_insert_with(|| Value::Object(Map::new())),
                Value::Array(items) => token
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| items.get_mut(i))
                    .ok_or_else(|| malformed("index"))?,
                _ => return Err(malformed("parent")),
            };
        }
        match (node, op) {
            (Value::Object(map), "add" | "replace") => {
                map.insert(last, operation["value"].clone());
            }
            (Value::Object(map), "remove") => {
                map.remove(&last);
            }
            (Value::Array(items), "add") => {
                let value = operation["value"].clone();
                if last == "-" {
                    items.push(value);
                } else {
                    let index = last.parse::<usize>().map_err(|_| malformed("index"))?;
                    if index > items.len() {
                        return Err(malformed("index"));
                    }
                    items.insert(index, value);
                }
            }
            (Value::Array(items), "replace") => {
                let index = last.parse::<usize>().map_err(|_| malformed("index"))?;
                *items.get_mut(index).ok_or_else(|| malformed("index"))? =
                    operation["value"].clone();
            }
            (Value::Array(items), "remove") => {
                let index = last.parse::<usize>().map_err(|_| malformed("index"))?;
                if index >= items.len() {
                    return Err(malformed("index"));
                }
                items.remove(index);
            }
            _ => return Err(malformed(op)),
        }
    }
    Ok(())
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
        assert_eq!(
            calls.base(&CheckoutScope::Run("s1".into())).await.unwrap(),
            vec!["rpc", "task-runs", "live"]
        );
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
    fn patches_set_missing_members_and_edit_arrays() {
        let mut document = json!({});
        apply_patch(
            &mut document,
            &[
                json!({"op": "replace", "path": "/diffs", "value": {}}),
                json!({"op": "add", "path": "/diffs/a~1b", "value": 1}),
                json!({"op": "add", "path": "/list", "value": [1]}),
                json!({"op": "add", "path": "/list/-", "value": 2}),
                json!({"op": "remove", "path": "/list/0"}),
            ],
        )
        .unwrap();
        assert_eq!(document, json!({"diffs": {"a/b": 1}, "list": [2]}));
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
}
