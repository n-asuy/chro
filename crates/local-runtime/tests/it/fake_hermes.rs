//! A stand-in for a remote host's Hermes agent API (0.23 and later),
//! scripted by the test. It records what chro sent (runs and their headers,
//! approval answers, stops), keeps each run's events in a numbered backlog
//! and replays it to a stream that resumes with `Last-Event-ID`, answers
//! status polls with what the test set, and can go offline. It closes every
//! connection after its response, so going offline really leaves nothing to
//! answer.

use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{
        sse::{Event, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use futures::{Stream, StreamExt};
use serde_json::{json, Value};
use tokio::sync::mpsc;

#[derive(Default)]
struct HostState {
    key: String,
    /// Whether capabilities advertise the runs API.
    runs_api: bool,
    /// Whether capabilities advertise durable run idempotency, which Hermes
    /// 0.23 introduced along with resumable event streams.
    current_version: bool,
    runs: Vec<Value>,
    idempotency_keys: Vec<Option<String>>,
    runs_by_key: HashMap<String, String>,
    /// Each run's events so far, `seq` = position.
    backlogs: HashMap<String, Vec<Value>>,
    /// Open event streams per run.
    subscribers: HashMap<String, Vec<mpsc::UnboundedSender<Value>>>,
    /// Runs whose event transport the host has dropped: `events` answers 404.
    expired: Vec<String>,
    resumed_from: Vec<(String, Option<String>)>,
    statuses: HashMap<String, Value>,
    approvals: Vec<(String, Value)>,
    stops: Vec<String>,
    status_polls: usize,
}

type Shared = Arc<Mutex<HostState>>;

pub struct FakeHermes {
    pub url: String,
    state: Shared,
    server: tokio::task::JoinHandle<()>,
}

impl FakeHermes {
    pub async fn start(key: &str) -> Self {
        let state: Shared = Arc::new(Mutex::new(HostState {
            key: key.to_string(),
            runs_api: true,
            current_version: true,
            ..HostState::default()
        }));
        let app = Router::new()
            .route("/v1/capabilities", get(capabilities))
            .route("/v1/runs", post(start_run))
            .route("/v1/runs/:id", get(run_status))
            .route("/v1/runs/:id/events", get(events))
            .route("/v1/runs/:id/approval", post(approval))
            .route("/v1/runs/:id/stop", post(stop))
            .layer(axum::middleware::map_response(close_connection))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self { url, state, server }
    }

    fn with<T>(&self, f: impl FnOnce(&mut HostState) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }

    pub fn set_key(&self, key: &str) {
        self.with(|s| s.key = key.to_string());
    }

    pub fn advertise_runs_api(&self, on: bool) {
        self.with(|s| s.runs_api = on);
    }

    /// Whether capabilities answer as a Hermes older than 0.23 does.
    pub fn answer_as_outdated(&self, outdated: bool) {
        self.with(|s| s.current_version = !outdated);
    }

    /// Stops answering: new connections are refused.
    pub fn go_offline(&self) {
        self.server.abort();
    }

    /// The bodies of the runs started so far.
    pub fn runs(&self) -> Vec<Value> {
        self.with(|s| s.runs.clone())
    }

    /// The `Idempotency-Key` each run was started with.
    pub fn idempotency_keys(&self) -> Vec<Option<String>> {
        self.with(|s| s.idempotency_keys.clone())
    }

    /// Waits for the `n`th run (1-based) and returns its id.
    pub async fn wait_for_run(&self, n: usize) -> String {
        for _ in 0..500 {
            if self.with(|s| s.runs.len()) >= n {
                return format!("run_{n}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("run {n} never started");
    }

    /// Appends `event` to the run's backlog and streams it to every open
    /// event stream of the run.
    pub fn send(&self, run: &str, event: Value) {
        self.with(|s| push_event(s, run, event));
    }

    /// Closes the run's open event streams without the run's end, as a
    /// dropped connection does. The backlog stays, so a resumed stream
    /// replays what came after.
    pub fn drop_stream(&self, run: &str) {
        self.with(|s| s.subscribers.remove(run));
    }

    /// Drops the run's event transport as the host does once nobody has
    /// listened past its buffer lifetime: the stream cannot be resumed.
    pub fn expire_transport(&self, run: &str) {
        self.with(|s| {
            s.subscribers.remove(run);
            s.expired.push(run.to_string());
        });
    }

    /// Waits for an open event stream on the run.
    pub async fn wait_for_stream(&self, run: &str) {
        for _ in 0..500 {
            if self.with(|s| s.subscribers.get(run).is_some_and(|subs| !subs.is_empty())) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no event stream on {run}");
    }

    /// The `Last-Event-ID` each event stream of each run was opened with.
    pub fn resumed_from(&self) -> Vec<(String, Option<String>)> {
        self.with(|s| s.resumed_from.clone())
    }

    pub fn set_status(&self, run: &str, status: Value) {
        self.with(|s| s.statuses.insert(run.to_string(), status));
    }

    /// The bodies of the approval answers, per run.
    pub fn approvals(&self) -> Vec<(String, Value)> {
        self.with(|s| s.approvals.clone())
    }

    pub fn stops(&self) -> Vec<String> {
        self.with(|s| s.stops.clone())
    }

    pub fn status_polls(&self) -> usize {
        self.with(|s| s.status_polls)
    }
}

impl Drop for FakeHermes {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn close_connection(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    response
}

fn unauthorized(state: &Shared, headers: &HeaderMap) -> Option<Response> {
    let expected = format!("Bearer {}", state.lock().unwrap().key);
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok());
    (given != Some(expected.as_str())).then(|| {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "Invalid API key", "code": "invalid_api_key"}})),
        )
            .into_response()
    })
}

fn error(status: StatusCode, message: String, code: &str) -> Response {
    (
        status,
        Json(json!({"error": {"message": message, "type": "invalid_request_error", "code": code}})),
    )
        .into_response()
}

fn not_found(run: &str) -> Response {
    error(
        StatusCode::NOT_FOUND,
        format!("Run not found: {run}"),
        "run_not_found",
    )
}

async fn capabilities(State(state): State<Shared>, headers: HeaderMap) -> Response {
    if let Some(refused) = unauthorized(&state, &headers) {
        return refused;
    }
    let s = state.lock().unwrap();
    let on = s.runs_api;
    let mut features = json!({
        "run_submission": on, "run_events_sse": on, "run_stop": on, "run_approval_response": on,
    });
    if s.current_version {
        features["runs_idempotency"] =
            json!({"supported": true, "durable": true, "retention_seconds": 86400});
    }
    Json(json!({
        "object": "hermes.api_server.capabilities",
        "platform": "hermes-agent",
        "features": features,
    }))
    .into_response()
}

async fn start_run(
    State(state): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Some(refused) = unauthorized(&state, &headers) {
        return refused;
    }
    let key = headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let mut s = state.lock().unwrap();
    if let Some(existing) = key.as_ref().and_then(|key| s.runs_by_key.get(key)) {
        let id = existing.clone();
        return (
            StatusCode::ACCEPTED,
            Json(json!({"run_id": id, "status": "started", "replayed": true})),
        )
            .into_response();
    }
    s.runs.push(body);
    s.idempotency_keys.push(key.clone());
    let id = format!("run_{}", s.runs.len());
    if let Some(key) = key {
        s.runs_by_key.insert(key, id.clone());
    }
    s.statuses.insert(
        id.clone(),
        json!({"object": "hermes.run", "run_id": id, "status": "running"}),
    );
    (
        StatusCode::ACCEPTED,
        Json(json!({"run_id": id, "status": "started", "replayed": false})),
    )
        .into_response()
}

async fn run_status(
    State(state): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Some(refused) = unauthorized(&state, &headers) {
        return refused;
    }
    let mut s = state.lock().unwrap();
    s.status_polls += 1;
    match s.statuses.get(&id) {
        Some(status) => Json(status.clone()).into_response(),
        None => not_found(&id),
    }
}

async fn events(
    State(state): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Some(refused) = unauthorized(&state, &headers) {
        return refused;
    }
    let last = headers
        .get("last-event-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let mut s = state.lock().unwrap();
    if !s.statuses.contains_key(&id) || s.expired.contains(&id) {
        return not_found(&id);
    }
    s.resumed_from.push((id.clone(), last.clone()));
    let after = last.and_then(|last| last.parse::<i64>().ok()).unwrap_or(-1);
    let (tx, rx) = mpsc::unbounded_channel();
    for event in s.backlogs.get(&id).into_iter().flatten() {
        if event["seq"].as_i64().unwrap_or(-1) > after {
            let _ = tx.send(event.clone());
        }
    }
    s.subscribers.entry(id).or_default().push(tx);
    let stream: std::pin::Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>> =
        tokio_stream::wrappers::UnboundedReceiverStream::new(rx)
            .map(|event| {
                Ok(Event::default()
                    .id(event["seq"].to_string())
                    .data(event.to_string()))
            })
            .boxed();
    Sse::new(stream).into_response()
}

/// Answers as Hermes 0.23's session authority does: an approval whose
/// request carried a prompt id and an execution generation must be answered
/// with exactly those and the choice.
async fn approval(
    State(state): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if let Some(refused) = unauthorized(&state, &headers) {
        return refused;
    }
    let mut s = state.lock().unwrap();
    let Some(request) = s
        .backlogs
        .get(&id)
        .and_then(|backlog| {
            backlog
                .iter()
                .rev()
                .find(|e| e["event"] == "approval.request")
        })
        .cloned()
    else {
        return error(
            StatusCode::CONFLICT,
            format!("Run has no pending approval: {id}"),
            "approval_not_pending",
        );
    };
    if let Some(prompt) = request["prompt_id"].as_str() {
        let keys: Vec<&str> = body
            .as_object()
            .map(|o| o.keys().map(String::as_str).collect())
            .unwrap_or_default();
        let mut keys = keys;
        keys.sort_unstable();
        if keys != ["choice", "execution_generation", "request_id"]
            || body["request_id"] != prompt
            || body["execution_generation"] != request["execution_generation"]
        {
            return error(
                StatusCode::BAD_REQUEST,
                "invalid_params".into(),
                "invalid_params",
            );
        }
    }
    s.approvals.push((id.clone(), body.clone()));
    Json(json!({"run_id": id, "status": "resolved"})).into_response()
}

async fn stop(State(state): State<Shared>, Path(id): Path<String>, headers: HeaderMap) -> Response {
    if let Some(refused) = unauthorized(&state, &headers) {
        return refused;
    }
    let mut s = state.lock().unwrap();
    s.stops.push(id.clone());
    s.statuses.insert(
        id.clone(),
        json!({"run_id": id, "status": "cancelled", "last_event": "run.cancelled"}),
    );
    push_event(&mut s, &id, json!({"event": "run.cancelled"}));
    Json(json!({"run_id": id, "status": "stopping"})).into_response()
}

/// Appends `event` to the run's backlog and streams it to the run's open
/// event streams.
fn push_event(s: &mut HostState, run: &str, event: Value) {
    let backlog = s.backlogs.entry(run.to_string()).or_default();
    let mut event = event;
    event["run_id"] = json!(run);
    event["seq"] = json!(backlog.len());
    backlog.push(event.clone());
    if let Some(subscribers) = s.subscribers.get_mut(run) {
        subscribers.retain(|tx| tx.send(event.clone()).is_ok());
    }
}
