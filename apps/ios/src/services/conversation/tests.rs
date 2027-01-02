//! The conversation feed against a fake desktop: streams are answered by
//! pushing messages onto the subscriptions the feed opened.
use super::*;
use mobile_link::client::testing::{default_answer, ok, streaming, FakeDesk, Push, Received};
use serde_json::json;
use std::sync::Mutex as StdMutex;

const SESSION_ID: &str = "11111111-1111-1111-1111-111111111111";

fn session_view(state: &str, title: &str) -> Value {
    json!({
        "id": SESSION_ID, "slug": null, "title": title,
        "project": {"id": "22222222-2222-2222-2222-222222222222", "slug": null, "name": "p", "path": "/p"},
        "state": state, "status": if state == "idle" { "completed" } else { "in_progress" },
        "agent": "CLAUDE_CODE", "branch": "chro/abc", "worktree": "/w", "note": null, "summary": null,
        "turn": null, "queue": [], "parent": null, "children": [],
        "created_at": "2026-12-04T10:00:00Z", "updated_at": "2026-12-04T10:00:00Z"
    })
}

fn envelope(result: Value) -> Value {
    json!({"status": 200, "body": {"ok": true, "result": result, "meta": {"runtime_id": "r", "contract_rev": "x"}}})
}

/// The desk's answers to router calls, changeable while the test runs.
#[derive(Clone, Default)]
struct Routes(Arc<StdMutex<HashMap<String, Value>>>);

impl Routes {
    fn set(&self, key: &str, reply: Value) {
        self.0.lock().unwrap().insert(key.to_owned(), reply);
    }
}

struct World {
    desk: FakeDesk,
    routes: Routes,
    service: ConversationService,
    client: Client,
}

impl World {
    async fn new() -> Self {
        let desk = FakeDesk::new();
        let routes = Routes::default();
        routes.set(
            &format!("GET /v1/sessions/{SESSION_ID}"),
            envelope(session_view("running", "Fix it")),
        );
        for direction in ["context-refs", "referenced-by"] {
            routes.set(
                &format!("GET /rpc/tasks/{SESSION_ID}/{direction}"),
                ok_body(json!({"refs": []})),
            );
        }
        let answers = routes.clone();
        desk.answer(move |r: &Received| {
            if r.method != "request" {
                return default_answer(r);
            }
            let key = format!(
                "{} {}",
                r.params["method"].as_str().unwrap_or_default(),
                r.params["path"].as_str().unwrap_or_default()
            );
            let reply = answers.0.lock().unwrap().get(&key).cloned();
            vec![ok(
                &r.id,
                reply.unwrap_or_else(
                    || json!({"status": 404, "contentType": "text/plain", "text": "not here"}),
                ),
            )]
        });
        let link = desk.link(&desk.offer().device_token);
        link.start();
        let client = Client::new(link, tokio::runtime::Handle::current());
        Self {
            desk,
            routes,
            service: ConversationService::new(client.clone()),
            client,
        }
    }

    /// The newest subscription to `stream` with `params`, once the feed opened it.
    async fn subscription(&self, stream: &str, params: Value) -> String {
        for _ in 0..200 {
            if let Some(request) = self
                .desk
                .received("subscribe")
                .into_iter()
                .rev()
                .find(|r| r.params["stream"] == stream && r.params["params"] == params)
            {
                return request.id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("no subscription to {stream} {params}");
    }

    async fn push(&self, stream: &str, params: Value, data: Value) {
        let id = self.subscription(stream, params).await;
        self.desk.push(Push::Text(streaming(
            &id,
            json!({"type": "message", "subscriptionId": format!("sub-{id}"), "data": data}),
        )));
    }

    async fn end(&self, stream: &str, params: Value) {
        let id = self.subscription(stream, params).await;
        self.desk.push(Push::Text(
            json!({"id": id, "ok": true, "result": {"type": "end", "subscriptionId": format!("sub-{id}")}}),
        ));
    }

    async fn runs(&self, runs: Value) {
        self.push(RUNS_STREAM, window_params(), patch("/task_runs", runs))
            .await;
    }

    async fn sessions(&self, sessions: Value) {
        self.push(
            SESSIONS_STREAM,
            window_params(),
            patch("/task_sessions", sessions),
        )
        .await;
    }

    async fn log(&self, run: &str, message: Value) {
        self.push(LOG_STREAM, json!({"id": run}), message).await;
    }
}

/// What the feed subscribes to the session's run and session streams with.
fn window_params() -> Value {
    json!({"task_id": SESSION_ID, "window": TURN_PAGE_SIZE})
}

fn patch(path: &str, value: Value) -> Value {
    json!({"type": "json_patch", "payload": [{"op": "replace", "path": path, "value": value}]})
}

fn run(id: &str, status: &str, at: &str) -> Value {
    json!({"id": id, "status": status, "created_at": at, "container_ref": "/w", "target_branch": "main"})
}

fn entries(values: Vec<Value>) -> Value {
    json!({"JsonPatch": [{"op": "replace", "path": "/entries", "value": values}]})
}

fn assistant(text: &str) -> Value {
    json!({"type": "NORMALIZED_ENTRY", "content": {"type": {"type": "assistant_message"}, "content": text}})
}

fn tool(name: &str, status: Value) -> Value {
    json!({"type": "NORMALIZED_ENTRY", "content": {"type": {"type": "tool_use", "tool_name": name,
        "action_type": {"action": "command_run", "command": "cargo test"}, "status": status}, "content": "cargo test"}})
}

/// Waits until the feed's conversation satisfies `done`.
async fn until(
    feed: &mut ConversationFeed,
    what: &str,
    done: impl Fn(&SessionConversation) -> bool,
) -> SessionConversation {
    let wait = async {
        loop {
            let current = feed.current();
            if done(&current) {
                return current;
            }
            assert!(feed.changed().await, "the feed stopped");
        }
    };
    tokio::time::timeout(Duration::from_secs(300), wait)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}: {:#?}", feed.current()))
}

fn kinds(conversation: &SessionConversation) -> Vec<String> {
    conversation
        .entries
        .iter()
        .map(|e| match &e.kind {
            EntryKind::User(t) => format!("user:{t}"),
            EntryKind::Assistant(t) => format!("assistant:{t}"),
            EntryKind::Loading(_) => "loading".into(),
            EntryKind::Tool(t) => format!("tool:{}", t.name),
            other => format!("{other:?}"),
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_finished_session_replays_its_runs_with_their_prompts() {
    let world = World::new().await;
    world.routes.set(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("idle", "Fix it")),
    );
    let mut feed = world.service.open(SESSION_ID);
    world
        .runs(json!({"r1": run("r1", "completed", "2026-12-04T10:00:00Z")}))
        .await;
    world
        .sessions(json!({"s1": {"id": "s1", "task_run_id": "r1", "prompt": "Fix the build"}}))
        .await;
    let loading = until(&mut feed, "the runs", |c| c.is_loaded).await;
    assert_eq!(
        loading.history,
        History::Loading,
        "the replay has not arrived"
    );

    world.log("r1", entries(vec![assistant("Fixed.")])).await;
    world.log("r1", json!({"finished": true})).await;
    let loaded = until(&mut feed, "the history", |c| c.history == History::Loaded).await;
    assert_eq!(kinds(&loaded), ["user:Fix the build", "assistant:Fixed."]);
    assert!(!loaded.has_earlier_history);
    let facts = until(&mut feed, "the facts", |c| c.facts.is_some())
        .await
        .facts
        .unwrap();
    assert_eq!(facts.title, "Fix it");
    assert!(!facts.is_running);
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn a_running_turn_streams_and_ends_in_the_working_sentinel_until_its_log_finishes() {
    let world = World::new().await;
    let mut feed = world.service.open(SESSION_ID);
    world
        .runs(json!({"r1": run("r1", "running", "2026-12-04T10:00:00Z")}))
        .await;
    world
        .sessions(json!({"s1": {"id": "s1", "task_run_id": "r1", "prompt": "Run the tests"}}))
        .await;
    let started = until(&mut feed, "the live turn", |c| c.history == History::Loaded).await;
    assert_eq!(kinds(&started), ["user:Run the tests", "loading"]);

    world
        .log(
            "r1",
            entries(vec![tool("Bash", json!({"status": "created"}))]),
        )
        .await;
    let working = until(&mut feed, "the tool call", |c| c.entries.len() == 3).await;
    assert_eq!(
        kinds(&working),
        ["user:Run the tests", "tool:Bash", "loading"]
    );
    assert!(feed.current().is_running());

    // The runs stream says it ended before the log does: the run stays live.
    world
        .runs(json!({"r1": run("r1", "completed", "2026-12-04T10:00:00Z")}))
        .await;
    world.log("r1", json!({"JsonPatch": [{"op": "add", "path": "/entries/1", "value": assistant("All green.")}]})).await;
    let still = until(&mut feed, "the reply", |c| c.entries.len() == 4).await;
    assert_eq!(kinds(&still).last().unwrap(), "loading");
    world.log("r1", json!({"finished": true})).await;
    let done = until(&mut feed, "the end", |c| {
        !c.entries
            .iter()
            .any(|e| matches!(e.kind, EntryKind::Loading(_)))
    })
    .await;
    assert_eq!(
        kinds(&done),
        ["user:Run the tests", "tool:Bash", "assistant:All green."]
    );
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn older_runs_load_three_at_a_time() {
    let world = World::new().await;
    let mut feed = world.service.open(SESSION_ID);
    let runs: serde_json::Map<String, Value> = (1..=5)
        .map(|n| {
            (
                format!("r{n}"),
                run(
                    &format!("r{n}"),
                    "completed",
                    &format!("2026-12-04T10:00:0{n}Z"),
                ),
            )
        })
        .collect();
    world.runs(Value::Object(runs)).await;
    world.sessions(json!({})).await;
    for n in 3..=5 {
        let run = format!("r{n}");
        world
            .log(&run, entries(vec![assistant(&format!("reply {n}"))]))
            .await;
        world.log(&run, json!({"finished": true})).await;
    }
    let first = until(&mut feed, "the first page", |c| {
        c.history == History::Loaded
    })
    .await;
    assert_eq!(
        kinds(&first),
        [
            "assistant:reply 3",
            "assistant:reply 4",
            "assistant:reply 5"
        ]
    );
    assert!(first.has_earlier_history);
    assert!(world
        .desk
        .received("subscribe")
        .iter()
        .all(|r| r.params["params"]["id"] != "r1" && r.params["params"]["id"] != "r2"));

    let earlier = feed.load_earlier_history();
    let answer = async {
        for n in 1..=2 {
            let run = format!("r{n}");
            world
                .log(&run, entries(vec![assistant(&format!("reply {n}"))]))
                .await;
            world.log(&run, json!({"finished": true})).await;
        }
    };
    futures::join!(earlier, answer);
    let all = feed.current();
    assert_eq!(all.entries.len(), 5);
    assert_eq!(kinds(&all)[0], "assistant:reply 1");
    assert!(!all.has_earlier_history);
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn a_replay_that_never_completes_fails_the_history_after_its_retries() {
    let world = World::new().await;
    let mut feed = world.service.open(SESSION_ID);
    world
        .runs(json!({"r1": run("r1", "completed", "2026-12-04T10:00:00Z")}))
        .await;
    world.sessions(json!({})).await;
    let opened = Instant::now();
    let failed = until(&mut feed, "the failure", |c| {
        matches!(c.history, History::Failed(_))
    })
    .await;
    assert_eq!(failed.history, History::Failed(LOAD_FAILED.into()));
    assert!(
        failed.has_earlier_history,
        "a failed run can be asked for again"
    );
    // Three silent replays, with the backoffs between them.
    let tried = REPLAY_IDLE_LIMIT * 3 + REPLAY_BACKOFF[0] + REPLAY_BACKOFF[1];
    assert!(opened.elapsed() >= tried, "{:?}", opened.elapsed());
    assert!(
        opened.elapsed() < tried + RESUBSCRIBE_DELAY,
        "{:?}",
        opened.elapsed()
    );
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn a_document_stream_that_never_answers_says_so() {
    let world = World::new().await;
    let mut feed = world.service.open(SESSION_ID);
    let failed = until(&mut feed, "the timeout", |c| {
        matches!(c.history, History::Failed(_))
    })
    .await;
    assert_eq!(
        failed.history,
        History::Failed("Stream stalled: no data received".into())
    );
    world.end(RUNS_STREAM, window_params()).await;
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn pending_questions_come_from_the_selected_runs_log() {
    let world = World::new().await;
    let mut feed = world.service.open(SESSION_ID);
    world
        .runs(json!({"r1": run("r1", "running", "2026-12-04T10:00:00Z")}))
        .await;
    world.sessions(json!({})).await;
    world.log("r1", json!({"JsonPatch": [{"op": "add", "path": "/approvals/a1", "value": {
        "id": "a1", "task_run_id": "r1", "status": {"status": "pending"}, "tool_name": "AskUserQuestion",
        "tool_input": {"questions": [{"question": "Which file?", "header": "File",
            "options": [{"label": "a.rs", "description": ""}], "multiSelect": false}]}}}]})).await;
    let asked = until(&mut feed, "the question", |c| c.pending_approval.is_some()).await;
    assert_eq!(asked.pending_approval.as_ref().unwrap().approval_id(), "a1");
    world.log("r1", json!({"JsonPatch": [{"op": "replace", "path": "/approvals/a1/status", "value": {"status": "approved"}}]})).await;
    world
        .log(
            "r1",
            json!({"JsonPatch": [{"op": "add", "path": "/approvals/a1", "value": {
        "id": "a1", "status": {"status": "approved"}, "tool_name": "AskUserQuestion"}}]}),
        )
        .await;
    until(&mut feed, "the answer", |c| c.pending_approval.is_none()).await;
    world.client.link().stop();
}

/// A context-ref edge from `from` to `to`.
fn edge(kind: &str, from: &str, to: Option<&str>) -> Value {
    json!({
        "id": "44444444-4444-4444-4444-444444444444", "task_id": from,
        "task_session_id": null, "task_run_id": null, "kind": kind,
        "target_task_id": to, "target_session_id": null, "path": null, "branch": null,
        "mode": "link", "label": null, "metadata_json": null,
        "sort_order": 0, "created_at": "2026-12-04T10:00:00Z", "updated_at": "2026-12-04T10:00:00Z"
    })
}

#[tokio::test(start_paused = true)]
async fn references_join_both_directions_with_each_sessions_state() {
    let world = World::new().await;
    let copy = "55555555-5555-5555-5555-555555555555";
    let mut file = edge("file", SESSION_ID, None);
    file["path"] = json!("src/main.rs");
    world.routes.set(
        &format!("GET /rpc/tasks/{SESSION_ID}/context-refs"),
        ok_body(json!({"refs": [file, edge("session", SESSION_ID, Some(SOURCE_ID))]})),
    );
    let mut fork = edge("fork", copy, Some(SESSION_ID));
    fork["metadata_json"] = json!(r#"{"run_id":"r1","commit":"1ee09e47"}"#);
    world.routes.set(
        &format!("GET /rpc/tasks/{SESSION_ID}/referenced-by"),
        ok_body(json!({"refs": [edge("delegate", SOURCE_ID, Some(SESSION_ID)), fork]})),
    );
    for (id, title) in [(SOURCE_ID, "Child"), (copy, "Copy")] {
        let mut view = session_view("idle", title);
        view["id"] = json!(id);
        world
            .routes
            .set(&format!("GET /v1/sessions/{id}"), envelope(view));
    }
    let mut feed = world.service.open(SESSION_ID);
    world.runs(json!({})).await;
    let loaded = until(&mut feed, "the references", |c| {
        c.references_state == ReferencesState::Loaded
    })
    .await;
    // The child is both used and delegated to: it keeps the stronger relation.
    let [Reference::Session {
        session, relation, ..
    }, Reference::Session {
        relation: continued,
        fork,
        ..
    }, Reference::Path { path, .. }] = loaded.references.as_slice()
    else {
        panic!("{:#?}", loaded.references)
    };
    assert_eq!(
        (session.title.as_str(), *relation),
        ("Child", Relation::DelegatedTo)
    );
    assert_eq!(session.status, "completed");
    assert_eq!(session.agent.as_deref(), Some("CLAUDE_CODE"));
    assert_eq!(*continued, Relation::ContinuedIn);
    let fork = fork.as_ref().expect("where it branched off");
    assert_eq!(
        (fork.run_id.as_str(), fork.commit.as_deref()),
        ("r1", Some("1ee09e47"))
    );
    assert_eq!(path, "src/main.rs");
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn send_stop_and_answers_use_the_operator_routes() {
    let world = World::new().await;
    world.routes.set(
        &format!("POST /v1/sessions/{SESSION_ID}/messages"),
        envelope(json!({"queued": true, "position": 1, "turn": null})),
    );
    world.routes.set(
        &format!("POST /v1/sessions/{SESSION_ID}/cancel"),
        envelope(session_view("idle", "Fix it")),
    );
    world.routes.set(
        "POST /v1/approvals/a1/respond",
        envelope(json!({"status": "approved"})),
    );
    world.routes.set(
        &format!("DELETE /v1/sessions/{SESSION_ID}/queue/q1"),
        envelope(session_view("running", "Fix it")),
    );
    let accepted = world
        .service
        .send(SESSION_ID, "and the docs".into())
        .await
        .unwrap();
    assert!(accepted.queued);
    world.service.stop(SESSION_ID).await.unwrap();
    world.service.unqueue(SESSION_ID, "q1").await.unwrap();
    world
        .service
        .respond("a1", &ApprovalResponse::Mcp(McpDecision::AllowAlways))
        .await
        .unwrap();
    let failure = world
        .service
        .respond("a2", &ApprovalResponse::Skipped)
        .await
        .unwrap_err();
    assert!(failure.message.contains("not here"), "{failure:?}");

    let sent = world.desk.received("request");
    let body = |path: &str| {
        sent.iter()
            .find(|r| r.params["path"] == path)
            .map(|r| r.params["body"].clone())
            .unwrap()
    };
    assert_eq!(
        body(&format!("/v1/sessions/{SESSION_ID}/messages")),
        json!({"prompt": "and the docs", "when_busy": "queue"})
    );
    assert_eq!(
        body("/v1/approvals/a1/respond"),
        json!({"decision": "approve", "answers": {"decision": "allow_always"}})
    );
    assert_eq!(
        body("/v1/approvals/a2/respond"),
        json!({"decision": "deny", "reason": question::SKIPPED_MESSAGE})
    );
    world.client.link().stop();
}

/// The desktop drops a queue operation it cannot apply and applies the rest of the frame.
#[tokio::test(start_paused = true)]
async fn an_unapplicable_queue_operation_does_not_hold_back_the_rest_of_its_frame() {
    let world = World::new().await;
    let mut feed = world.service.open(SESSION_ID);
    let queue = json!({"task_id": SESSION_ID});
    world
        .push(
            QUEUE_STREAM,
            queue.clone(),
            patch(
                "/session_queue",
                json!({"q1": {"id": "q1", "prompt": "first", "seq": 1}}),
            ),
        )
        .await;
    until(&mut feed, "the queue snapshot", |c| c.queue.len() == 1).await;
    world
        .push(
            QUEUE_STREAM,
            queue,
            json!({"type": "json_patch", "payload": [
                {"op": "replace", "path": "/session_queue/gone/prompt", "value": "edited"},
                {"op": "add", "path": "/session_queue/q2", "value": {"id": "q2", "prompt": "second", "seq": 2}}
            ]}),
        )
        .await;
    let queued = until(&mut feed, "the second message", |c| c.queue.len() == 2).await;
    assert_eq!(
        queued
            .queue
            .iter()
            .map(|q| q.prompt.as_str())
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn dropping_the_feed_unsubscribes_its_streams() {
    let world = World::new().await;
    let feed = world.service.open(SESSION_ID);
    world.subscription(RUNS_STREAM, window_params()).await;
    world
        .subscription(QUEUE_STREAM, json!({"task_id": SESSION_ID}))
        .await;
    drop(feed);
    for _ in 0..200 {
        if world.desk.received("subscribe.unsubscribe").len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(world.desk.received("subscribe.unsubscribe").len() >= 3);
    world.client.link().stop();
}

const SOURCE_ID: &str = "33333333-3333-3333-3333-333333333333";

fn ok_body(body: Value) -> Value {
    json!({"status": 200, "body": body})
}

/// The run stream opens on a window of the newest runs; once those are all
/// shown, earlier history reads the page of runs just older than the window.
#[tokio::test(start_paused = true)]
async fn earlier_history_reads_runs_older_than_the_window() {
    let world = World::new().await;
    world.routes.set(
        &format!("GET /rpc/tasks/{SESSION_ID}/turns"),
        ok_body(json!({
            "runs": (1..=3).map(|n| run(&format!("r{n}"), "completed", &format!("2026-12-04T10:00:0{n}Z"))).collect::<Vec<_>>(),
            "sessions": [{"id": "s1", "task_run_id": "r1", "prompt": "First turn"}],
            "has_older": false
        })),
    );
    let mut feed = world.service.open(SESSION_ID);
    world
        .push(
            RUNS_STREAM,
            window_params(),
            json!({"type": "json_patch", "payload": [
                {"op": "replace", "path": "/task_runs", "value": {
                    "r4": run("r4", "completed", "2026-12-04T10:00:04Z"),
                    "r5": run("r5", "completed", "2026-12-04T10:00:05Z")
                }},
                {"op": "add", "path": "/run_window", "value": {"has_older": true}}
            ]}),
        )
        .await;
    world.sessions(json!({})).await;
    for n in 4..=5 {
        let run = format!("r{n}");
        world
            .log(&run, entries(vec![assistant(&format!("reply {n}"))]))
            .await;
        world.log(&run, json!({"finished": true})).await;
    }
    let first = until(&mut feed, "the window", |c| c.history == History::Loaded).await;
    assert_eq!(kinds(&first), ["assistant:reply 4", "assistant:reply 5"]);
    assert!(
        first.has_earlier_history,
        "older runs exist past the window"
    );

    let earlier = feed.load_earlier_history();
    let answer = async {
        for n in 1..=3 {
            let run = format!("r{n}");
            world
                .log(&run, entries(vec![assistant(&format!("reply {n}"))]))
                .await;
            world.log(&run, json!({"finished": true})).await;
        }
    };
    futures::join!(earlier, answer);
    let all = feed.current();
    assert_eq!(kinds(&all)[0], "user:First turn");
    assert_eq!(all.entries.len(), 6);
    assert!(!all.has_earlier_history);
    let page = world
        .desk
        .received("request")
        .into_iter()
        .find(|r| r.params["path"] == format!("/rpc/tasks/{SESSION_ID}/turns"))
        .expect("a page was read");
    assert_eq!(page.params["query"]["before"], "r4");
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn a_jump_to_a_run_older_than_the_window_reads_back_to_it() {
    let world = World::new().await;
    let finished = |n: usize| {
        run(
            &format!("r{n}"),
            "completed",
            &format!("2026-12-04T10:00:0{n}Z"),
        )
    };
    world.routes.set(
        &format!("GET /rpc/tasks/{SESSION_ID}/turns"),
        ok_body(json!({
            "runs": (1..=4).map(finished).collect::<Vec<_>>(), "sessions": [], "has_older": true
        })),
    );
    let feed = world.service.open(SESSION_ID);
    // Asked for before the session's runs are known.
    let jump = feed.load_history_through("r1");
    let desk = async {
        world
            .push(
                RUNS_STREAM,
                window_params(),
                json!({"type": "json_patch", "payload": [
                    {"op": "replace", "path": "/task_runs", "value": {"r5": finished(5)}},
                    {"op": "add", "path": "/run_window", "value": {"has_older": true}}
                ]}),
            )
            .await;
        world.sessions(json!({})).await;
        for n in 1..=5 {
            let run = format!("r{n}");
            let reply = entries(vec![assistant(&format!("reply {n}"))]);
            world.log(&run, reply).await;
            world.log(&run, json!({"finished": true})).await;
        }
    };
    futures::join!(jump, desk);
    assert_eq!(kinds(&feed.current())[0], "assistant:reply 1");
    // A page that brings nothing new ends the search.
    feed.load_history_through("gone").await;
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn a_jump_asked_for_just_before_the_runs_arrive_finds_its_run_among_them() {
    let world = World::new().await;
    let mut feed = world.service.open(SESSION_ID);
    let jump = feed.load_history_through("r1");
    let runs: serde_json::Map<String, Value> = (1..=6)
        .map(|n| {
            let id = format!("r{n}");
            let row = run(&id, "completed", &format!("2026-12-04T10:00:0{n}Z"));
            (id, row)
        })
        .collect();
    world.runs(Value::Object(runs)).await;
    world.sessions(json!({})).await;
    until(&mut feed, "the runs", |c| c.is_loaded).await;
    let desk = async {
        for n in 1..=6 {
            let run = format!("r{n}");
            let reply = entries(vec![assistant(&format!("reply {n}"))]);
            world.log(&run, reply).await;
            world.log(&run, json!({"finished": true})).await;
        }
    };
    futures::join!(jump, desk);
    assert_eq!(kinds(&feed.current())[0], "assistant:reply 1");
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn queue_edits_rename_continue_and_abort_use_the_desktops_routes() {
    let world = World::new().await;
    world.routes.set(
        &format!("PATCH /v1/sessions/{SESSION_ID}"),
        envelope(session_view("idle", "Renamed")),
    );
    for key in [
        format!("PATCH /rpc/tasks/{SESSION_ID}/queue/q1"),
        format!("PUT /rpc/tasks/{SESSION_ID}/queue"),
        format!("POST /rpc/tasks/{SESSION_ID}/queue/q2/send"),
        "POST /rpc/task-runs/r1/conflicts/abort".to_owned(),
    ] {
        world.routes.set(&key, ok_body(json!({})));
    }
    world.routes.set(
        "POST /rpc/task-runs/r1/fork",
        ok_body(json!({"task": {"id": SOURCE_ID}, "mode": "native"})),
    );
    let service = &world.service;
    service.rename(SESSION_ID, "  Renamed ").await.unwrap();
    let empty = service.rename(SESSION_ID, "   ").await.unwrap_err();
    assert_eq!(empty.message, "A title is required.");
    service
        .update_queued(SESSION_ID, "q1", "<context>x</context>\nnew".into())
        .await
        .unwrap();
    let order = ["q1".to_owned(), "q2".to_owned(), "q3".to_owned()];
    let moved = domain_rules::queue::move_queue_item(&order, "q3".to_owned(), "q1".to_owned());
    service
        .reorder_queue(SESSION_ID, moved.unwrap())
        .await
        .unwrap();
    service.send_queued_now(SESSION_ID, "q2").await.unwrap();
    service.abort_conflict("r1").await.unwrap();
    assert_eq!(
        service.continue_from_run("r1", false).await.unwrap(),
        SOURCE_ID
    );
    let refused = service.continue_from_run("r2", true).await.unwrap_err();
    assert_eq!(refused.message, "Could not continue in a new session");

    let sent = world.desk.received("request");
    let body = |method: &str, path: &str| {
        sent.iter()
            .find(|r| r.params["method"] == method && r.params["path"] == path)
            .map(|r| r.params["body"].clone())
            .unwrap_or_else(|| panic!("no {method} {path}"))
    };
    assert_eq!(
        body("PATCH", &format!("/v1/sessions/{SESSION_ID}")),
        json!({"title": "Renamed"})
    );
    assert_eq!(
        body("PATCH", &format!("/rpc/tasks/{SESSION_ID}/queue/q1")),
        json!({"prompt": "<context>x</context>\nnew"})
    );
    assert_eq!(
        body("PUT", &format!("/rpc/tasks/{SESSION_ID}/queue")),
        json!({"item_ids": ["q3", "q1", "q2"]})
    );
    assert_eq!(
        body("POST", "/rpc/task-runs/r1/fork"),
        json!({"workspace": "same"})
    );
    assert_eq!(body("POST", "/rpc/task-runs/r2/fork"), json!({}));
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn the_branch_status_carries_a_conflict_and_the_selected_run_is_the_active_one() {
    let world = World::new().await;
    world.routes.set(
        "GET /rpc/task-runs/r2/branch-status",
        ok_body(json!({
            "commits_behind": 1, "target_branch": "main",
            "conflict_op": "merge", "conflicted_files": ["src/a.rs"]
        })),
    );
    let mut feed = world.service.open(SESSION_ID);
    world
        .runs(json!({
            "r1": run("r1", "completed", "2026-12-04T10:00:00Z"),
            "r2": run("r2", "running", "2026-12-04T11:00:00Z")
        }))
        .await;
    let shown = until(&mut feed, "the conflict", |c| c.branch.conflict.is_some()).await;
    let conflict = shown.branch.conflict.unwrap();
    assert_eq!(conflict.operation, ConflictOperation::Merge);
    assert_eq!(conflict.files, ["src/a.rs"]);
    assert_eq!(shown.active_run.as_deref(), Some("r2"));
    world.client.link().stop();
}

fn fork_edge(mode: &str, anchor: &str) -> Value {
    json!({"refs": [{
        "id": "44444444-4444-4444-4444-444444444444", "task_id": SESSION_ID,
        "task_session_id": null, "task_run_id": null, "kind": "fork",
        "target_task_id": SOURCE_ID, "target_session_id": null, "path": null, "branch": null,
        "mode": mode, "label": "The source", "metadata_json": format!("{{\"run_id\":\"{anchor}\"}}"),
        "sort_order": 0, "created_at": "2026-12-04T10:00:00Z", "updated_at": "2026-12-04T10:00:00Z"
    }]})
}

#[tokio::test(start_paused = true)]
async fn a_continued_session_inlines_its_sources_turns_up_to_the_anchor() {
    let world = World::new().await;
    world.routes.set(
        &format!("GET /rpc/tasks/{SESSION_ID}/context-refs"),
        ok_body(fork_edge("native", "s1")),
    );
    // A page reading back through the anchor holds the anchor and the runs
    // before it.
    world.routes.set(
        &format!("GET /rpc/tasks/{SOURCE_ID}/turns"),
        ok_body(json!({"runs": [
            run("s1", "completed", "2026-12-04T08:00:00Z")
        ], "sessions": [{"id": "t1", "task_run_id": "s1", "prompt": "Look into it"}], "has_older": false})),
    );
    let mut feed = world.service.open(SESSION_ID);
    world
        .runs(json!({"r1": run("r1", "completed", "2026-12-04T10:00:00Z")}))
        .await;
    world
        .log("s1", entries(vec![assistant("From the source.")]))
        .await;
    world.log("s1", json!({"finished": true})).await;
    let shown = until(&mut feed, "the origin", |c| c.continuation.is_some()).await;
    let origin = shown.continuation.unwrap();
    let point = origin.point;
    assert_eq!(point.source_session_id, SOURCE_ID);
    assert_eq!(point.source_title.as_deref(), Some("The source"));
    assert_eq!(point.fork.unwrap().run_id, "s1");
    assert_eq!(point.turn_prompt.as_deref(), Some("Look into it"));
    assert!(point.copied);
    let inherited = origin.inherited;
    assert_eq!(inherited.len(), 1);
    assert_eq!(
        inherited[0].kind,
        EntryKind::Assistant("From the source.".into())
    );
    assert!(
        world
            .desk
            .received("subscribe")
            .iter()
            .all(|r| r.params["params"] != json!({"id": "s2"})),
        "runs after the anchor are not read"
    );
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn a_continuation_from_a_summary_names_its_turn_and_copies_nothing() {
    let world = World::new().await;
    world.routes.set(
        &format!("GET /rpc/tasks/{SESSION_ID}/context-refs"),
        ok_body(fork_edge("digest", "s1")),
    );
    world.routes.set(
        &format!("GET /rpc/tasks/{SOURCE_ID}/turns"),
        ok_body(json!({"runs": [
            run("s1", "failed", "2026-12-04T08:00:00Z")
        ], "sessions": [{"id": "t1", "task_run_id": "s1", "prompt": "Do it"}], "has_older": true})),
    );
    let mut feed = world.service.open(SESSION_ID);
    world
        .runs(json!({"r1": run("r1", "completed", "2026-12-04T10:00:00Z")}))
        .await;
    let origin = until(&mut feed, "the origin", |c| c.continuation.is_some())
        .await
        .continuation
        .unwrap();
    assert!(!origin.point.copied);
    assert_eq!(origin.point.turn_prompt.as_deref(), Some("Do it"));
    assert!(origin.inherited.is_empty());
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn path_references_resolve_against_the_worktree_then_the_project() {
    let world = World::new().await;
    world.routes.set(
        &format!("POST /rpc/tasks/{SESSION_ID}/probe-paths"),
        ok_body(json!({"results": [
            {"exists": true, "kind": "file", "absolute_path": "/w/src/a.rs", "line": 3},
            {"exists": true, "kind": "directory", "absolute_path": "/repo/docs"},
            {"exists": false}
        ]})),
    );
    world.routes.set(
        &format!("GET /rpc/tasks/{SESSION_ID}/runs"),
        ok_body(json!({"runs": [run("r1", "completed", "2026-12-04T10:00:00Z")]})),
    );
    world.routes.set(
        "GET /rpc/projects/p1",
        ok_body(json!({"project": {"git_repo_path": "/repo"}})),
    );
    let links = world.service.path_links(links::LinkScope {
        project_id: "p1".into(),
        session_id: Some(SESSION_ID.into()),
    });
    let texts = ["src/a.rs:3", "docs/", "gone.md", "useState"].map(str::to_owned);
    assert_eq!(links.resolution("src/a.rs:3"), links::Answer::Unknown);
    links.resolve(texts.clone()).expect("asked").await;
    let file = links.target("src/a.rs:3").unwrap();
    assert_eq!(file.session_id.as_deref(), Some(SESSION_ID));
    assert_eq!((file.path.as_str(), file.line), ("src/a.rs", Some(3)));
    assert!(links.target("docs/").unwrap().is_directory);
    assert_eq!(links.resolution("gone.md"), links::Answer::Missing);
    assert_eq!(links.resolution("useState"), links::Answer::Missing);
    assert!(links.resolve(texts).is_none(), "answered once");
    let probe = world
        .desk
        .received("request")
        .into_iter()
        .find(|r| r.params["path"] == format!("/rpc/tasks/{SESSION_ID}/probe-paths"))
        .unwrap();
    assert_eq!(
        probe.params["body"],
        json!({"paths": ["src/a.rs:3", "docs/", "gone.md"]})
    );
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn an_active_run_whose_log_opens_before_its_executor_starts_stays_live_and_resubscribes() {
    let world = World::new().await;
    let mut feed = world.service.open(SESSION_ID);
    world
        .runs(json!({"r1": run("r1", "pending", "2026-12-04T10:00:00Z")}))
        .await;
    world
        .sessions(json!({"s1": {"id": "s1", "task_run_id": "r1", "prompt": "Ship it"}}))
        .await;
    let initial = until(&mut feed, "pending turn", |c| c.entries.len() == 2).await;
    assert_eq!(kinds(&initial), ["user:Ship it", "loading"]);

    // Server returns an empty Finished replay before the executor registers its live log stream.
    let first_sub = world.subscription(LOG_STREAM, json!({"id": "r1"})).await;
    world.log("r1", json!({"finished": true})).await;
    tokio::time::advance(Duration::from_millis(350)).await;
    for _ in 0..40 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        kinds(&feed.current()),
        ["user:Ship it", "loading"],
        "the active run keeps its working sentinel across an empty startup replay"
    );

    // Wait for follow_log to open a fresh subscription and deliver the live entries once running.
    let mut second_sub = first_sub.clone();
    for _ in 0..200 {
        second_sub = world.subscription(LOG_STREAM, json!({"id": "r1"})).await;
        if second_sub != first_sub {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_ne!(
        second_sub, first_sub,
        "follow_log resubscribes for the active run"
    );
    world
        .runs(json!({"r1": run("r1", "running", "2026-12-04T10:00:00Z")}))
        .await;
    world
        .log("r1", entries(vec![assistant("Working now.")]))
        .await;
    let streaming = until(&mut feed, "live assistant output", |c| c.entries.len() == 3).await;
    assert_eq!(
        kinds(&streaming),
        ["user:Ship it", "assistant:Working now.", "loading"]
    );
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn warm_open_and_reopen_share_the_loaded_body_across_services() {
    let world = World::new().await;
    world.service.warm(&[SESSION_ID.to_owned()]);
    world
        .runs(json!({"r1": run("r1", "completed", "2026-12-04T10:00:00Z")}))
        .await;
    world
        .sessions(json!({"s1": {"id": "s1", "task_run_id": "r1", "prompt": "Fix it"}}))
        .await;
    world.log("r1", entries(vec![assistant("Done.")])).await;
    world.log("r1", json!({"finished": true})).await;
    let mut receiver = world.service.pool.state.lock().unwrap().entries[0]
        .feed
        .receiver();
    tokio::time::timeout(
        Duration::from_secs(2),
        receiver.wait_for(|c| c.history == History::Loaded),
    )
    .await
    .unwrap()
    .unwrap();
    let screen = ConversationService::new(world.client.clone());
    for _ in 0..2 {
        let now = Instant::now();
        let feed = screen.open(SESSION_ID);
        let snapshot = feed.current();
        assert_eq!(Instant::now(), now);
        assert!(snapshot.is_loaded);
        assert_eq!(kinds(&snapshot), ["user:Fix it", "assistant:Done."]);
        assert!(receiver.same_channel(&feed.receiver()));
    }
    world.client.link().stop();
}

async fn subscribed_world() -> World {
    let world = World::new().await;
    world.service.warm(&[SESSION_ID.to_owned()]);
    world.subscription(RUNS_STREAM, window_params()).await;
    world.subscription(SESSIONS_STREAM, window_params()).await;
    world
        .subscription(QUEUE_STREAM, json!({"task_id": SESSION_ID}))
        .await;
    world
}

async fn assert_unsubscribed(world: &World) {
    tokio::time::timeout(Duration::from_secs(1), async {
        while world.desk.received("subscribe.unsubscribe").len() < 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn warm_limit_evicts_the_least_recently_opened_feed_and_stops_streams() {
    let world = subscribed_world().await;
    for i in 1..WARM_LIMIT {
        world.service.open(&i.to_string());
    }
    world.service.open("1");
    world.service.open("new");
    {
        let state = world.service.pool.state.lock().unwrap();
        assert_eq!(state.entries.len(), WARM_LIMIT);
        assert_eq!(state.entries[0].feed.shared.session_id, "2");
        assert!(!state
            .entries
            .iter()
            .any(|e| e.feed.shared.session_id == SESSION_ID));
    }
    assert_unsubscribed(&world).await;
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn eviction_releases_warm_streams_immediately_and_cancels_pending_work() {
    let world = subscribed_world().await;
    world
        .service
        .warm(&[SESSION_ID.to_owned(), SOURCE_ID.to_owned()]);
    world.service.evict(SOURCE_ID);
    world.service.evict(SESSION_ID);
    assert!(world.service.pool.state.lock().unwrap().entries.is_empty());
    assert_unsubscribed(&world).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(world.desk.received("subscribe").len(), 3);
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn idle_pool_expires_without_another_list_update() {
    let world = subscribed_world().await;
    tokio::time::sleep(WARM_TTL + Duration::from_secs(1)).await;
    assert!(world.service.pool.state.lock().unwrap().entries.is_empty());
    world.client.link().stop();
}

#[tokio::test(start_paused = true)]
async fn feeds_are_isolated_by_link_and_clear_leaves_an_open_screen_alive() {
    let world = subscribed_world().await;
    let second = World::new().await;
    let feed = world.service.open(SESSION_ID);
    let other = second.service.open(SESSION_ID);
    assert!(!feed.receiver.same_channel(&other.receiver));
    tokio::time::sleep(WARM_TTL - Duration::from_secs(1)).await;
    let receiver = feed.receiver();
    drop(feed);
    tokio::time::sleep(Duration::from_secs(2)).await;
    let reopened = world.service.open(SESSION_ID);
    assert!(receiver.same_channel(&reopened.receiver));
    world.service.clear_warm();
    assert!(world.service.pool.state.lock().unwrap().entries.is_empty());
    assert!(receiver.has_changed().is_ok());
    let fresh = world.service.open(SESSION_ID);
    assert!(!receiver.same_channel(&fresh.receiver));
    world.client.link().stop();
    second.client.link().stop();
}
