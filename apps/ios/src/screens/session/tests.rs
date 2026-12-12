//! The session screen: its rows from a conversation, and the screen itself
//! against a fake desktop (streams pushed by the test, routes recorded).
use super::*;
use crate::screens::sessions::store::ActiveWorkspace;
use crate::services::conversation::{EntryKind, SessionFacts, ToolUse};
use crate::services::Client;
use crate::shell::{Sheets, Toasts};
use gpui::{TestAppContext, VisualTestContext};
use log_types::{ActionType, ToolStatus};
use mobile_link::client::testing::{default_answer, ok, streaming, FakeDesk, Push, Received};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn entry(id: &str, run: &str, kind: EntryKind) -> Entry {
    Entry {
        id: id.into(),
        run_id: run.into(),
        timestamp: None,
        kind,
    }
}

fn running(facts: bool) -> Option<SessionFacts> {
    Some(SessionFacts {
        title: "Fix it".into(),
        project_id: "p".into(),
        branch: None,
        worktree: None,
        is_running: facts,
        awaiting_input: false,
        status: "in_progress".into(),
    })
}

#[test]
fn rows_put_actions_on_finished_replies_and_steps_under_their_prompt() {
    let mut conversation = SessionConversation::new("s");
    conversation.has_earlier_history = true;
    conversation.facts = running(true);
    let bash = EntryKind::Tool(Box::new(ToolUse {
        name: "Bash".into(),
        action: ActionType::CommandRun {
            command: "ls".into(),
            description: None,
            result: None,
        },
        status: ToolStatus::Success,
        content: String::new(),
    }));
    conversation.entries = vec![
        entry("p1", "r1", EntryKind::User("First".into())),
        entry("a1", "r1", EntryKind::Assistant("Done.".into())),
        entry("p2", "r2", EntryKind::User("Second".into())),
        entry("b2", "r2", bash),
        entry("a2", "r2", EntryKind::Assistant("Working on it.".into())),
        entry("l2", "r2", EntryKind::Loading(String::new())),
    ];
    let (rows, prompts) = build_rows(&conversation);
    let keys: Vec<&str> = rows.iter().map(Row::key).collect();
    assert_eq!(
        keys,
        [
            "history-loader",
            "p1",
            "a1",
            "p2",
            "steps:b2",
            "a2",
            "steps:l2",
            "foot"
        ]
    );
    assert_eq!(
        prompts,
        [
            None,
            Some(1),
            Some(1),
            Some(3),
            Some(3),
            Some(3),
            Some(3),
            None
        ]
    );
    let Row::Entry { actions: first, .. } = &rows[2] else {
        panic!()
    };
    assert_eq!(first.as_ref().unwrap().copy, "Done.");
    let Row::Entry {
        actions: running, ..
    } = &rows[5]
    else {
        panic!()
    };
    assert!(running.is_none(), "the turn at work has no actions yet");
    let Row::Steps { steps, .. } = &rows[6] else {
        panic!()
    };
    assert!(steps.is_live);
}

#[test]
fn a_continued_session_shows_its_sources_turns_above_the_boundary_and_continues_only_its_own() {
    use crate::services::conversation::{ContinuationOrigin, OriginHistory};
    let mut conversation = SessionConversation::new("s");
    conversation.entries = vec![
        entry("p1", "r1", EntryKind::User("Mine".into())),
        entry("a1", "r1", EntryKind::Assistant("Done.".into())),
    ];
    conversation.continuation = Some(ContinuationOrigin {
        source_session_id: "src".into(),
        source_title: Some("Source".into()),
        history: OriginHistory::Native(vec![
            entry("sp", "s1", EntryKind::User("Theirs".into())),
            entry("sa", "s1", EntryKind::Assistant("Old.".into())),
        ]),
    });
    let (rows, prompts) = build_rows(&conversation);
    let keys: Vec<&str> = rows.iter().map(Row::key).collect();
    assert_eq!(keys, ["sp", "sa", "fork-boundary", "p1", "a1", "foot"]);
    assert_eq!(prompts[1], Some(0));
    assert_eq!(prompts[2], None);
    assert!(matches!(
        &rows[0],
        Row::Prompt {
            inherited: true,
            ..
        }
    ));
    assert!(matches!(
        &rows[3],
        Row::Prompt {
            inherited: false,
            ..
        }
    ));
    let Row::Entry {
        actions: Some(inherited),
        ..
    } = &rows[1]
    else {
        panic!()
    };
    assert_eq!(
        inherited.continue_run, None,
        "an inherited turn has no anchor"
    );
    let Row::Entry {
        actions: Some(own), ..
    } = &rows[4]
    else {
        panic!()
    };
    assert_eq!(own.continue_run.as_deref(), Some("r1"));
    let Row::ForkBoundary { source_id, title } = &rows[2] else {
        panic!()
    };
    assert_eq!(
        (source_id.as_str(), title.as_str()),
        ("src", "Continued from task")
    );

    conversation.continuation = Some(ContinuationOrigin {
        source_session_id: "src".into(),
        source_title: None,
        history: OriginHistory::Digest {
            user: Some("Q".into()),
            assistant: None,
        },
    });
    let (rows, _) = build_rows(&conversation);
    assert_eq!(rows[0].key(), "origin-digest");
    assert!(
        matches!(&rows[1], Row::ForkBoundary { title, .. } if title == "Continued from task (summary)")
    );
}

const SESSION_ID: &str = "11111111-1111-1111-1111-111111111111";

fn envelope(result: Value) -> Value {
    json!({"status": 200, "body": {"ok": true, "result": result, "meta": {"runtime_id": "r", "contract_rev": "x"}}})
}

fn session_view(state: &str) -> Value {
    json!({
        "id": SESSION_ID, "slug": null, "title": "Fix the build",
        "project": {"id": "22222222-2222-2222-2222-222222222222", "slug": null, "name": "p", "path": "/p"},
        "state": state, "status": "in_progress", "agent": "CLAUDE_CODE", "branch": "chro/fix", "worktree": "/w",
        "note": null, "summary": null, "turn": null, "queue": [], "parent": null, "children": [],
        "created_at": "2026-12-04T10:00:00Z", "updated_at": "2026-12-04T10:00:00Z"
    })
}

struct Desk {
    desk: FakeDesk,
    routes: Arc<Mutex<Vec<(String, Value)>>>,
    _runtime: tokio::runtime::Runtime,
    client: Client,
}

impl Desk {
    fn new() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let desk = FakeDesk::new();
        let routes: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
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
            let reply = answers
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.clone());
            vec![ok(
                &r.id,
                reply.unwrap_or_else(
                    || json!({"status": 404, "contentType": "text/plain", "text": "not here"}),
                ),
            )]
        });
        let link = desk.link(&desk.offer().device_token);
        link.start();
        let client = Client::new(link, runtime.handle().clone());
        Self {
            desk,
            routes,
            _runtime: runtime,
            client,
        }
    }

    fn route(&self, key: &str, reply: Value) {
        self.routes.lock().unwrap().push((key.to_owned(), reply));
    }

    fn subscription(&self, stream: &str, params: Value) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Some(r) = self
                .desk
                .received("subscribe")
                .into_iter()
                .rev()
                .find(|r| r.params["stream"] == stream && r.params["params"] == params)
            {
                return r.id;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no subscription to {stream}");
    }

    fn push(&self, stream: &str, params: Value, data: Value) {
        let id = self.subscription(stream, params);
        self.desk.push(Push::Text(streaming(
            &id,
            json!({"type": "message", "subscriptionId": format!("sub-{id}"), "data": data}),
        )));
    }

    fn requests(&self, method: &str, path: &str) -> Vec<Received> {
        self.desk
            .received("request")
            .into_iter()
            .filter(|r| r.params["method"] == method && r.params["path"] == path)
            .collect()
    }
}

fn patch(path: &str, value: Value) -> Value {
    json!({"type": "json_patch", "payload": [{"op": "replace", "path": path, "value": value}]})
}

fn normalized(kind: Value, content: &str) -> Value {
    json!({"type": "NORMALIZED_ENTRY", "content": {"type": kind, "content": content}})
}

fn open_screen<'a>(
    cx: &'a mut TestAppContext,
    desk: &Desk,
) -> (Entity<SessionScreen>, &'a mut VisualTestContext) {
    open_screen_with(cx, desk, false)
}

/// The screen, with the desktop's flags read first when `with_flags`.
fn open_screen_with<'a>(
    cx: &'a mut TestAppContext,
    desk: &Desk,
    with_flags: bool,
) -> (Entity<SessionScreen>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        crate::theme::Theme::install_for_tests(cx);
        fluid_ui::init(fluid_ui::Appearance::Light, true, cx);
    });
    let client = desk.client.clone();
    cx.add_window_view(move |window, cx| {
        let shell = Shell {
            sheets: cx.new(|_| Sheets::new(None)),
            toasts: cx.new(|_| Toasts::default()),
        };
        let system = with_flags.then(|| {
            let defaults = Arc::new(crate::store::MemoryDefaults::default());
            let (system, _) = SystemContext::new(client.clone(), shell.clone(), defaults);
            futures::executor::block_on(system.flags.load(&client));
            system
        });
        // The screen's composer belongs to the active desktop's workspace.
        let workspace = cx.new(|cx| Workspace::new(client.clone(), shell.clone(), cx));
        cx.set_global(ActiveWorkspace(workspace.downgrade()));
        cx.set_global(HeldWorkspace(workspace));
        SessionScreen::new(
            SESSION_ID.into(),
            SessionContext {
                service: ConversationService::new(client.clone()),
                shell,
                on_back: std::rc::Rc::new(|_, _| {}),
                panels: None,
                system,
            },
            window,
            cx,
        )
    })
}

/// Keeps the test's workspace alive (the app's root owns it).
struct HeldWorkspace(#[allow(dead_code)] Entity<Workspace>);

impl Global for HeldWorkspace {}

fn type_draft(screen: &mut SessionScreen, text: &str, cx: &mut Context<SessionScreen>) {
    let input = screen.composer.read(cx).input.clone();
    input.update(cx, |input, cx| input.set_content(text, cx));
}

fn draft(screen: &SessionScreen, cx: &App) -> String {
    screen.composer.read(cx).text(cx)
}

/// Runs the app until `done` holds; the desk answers on its own threads.
fn wait_for(
    cx: &mut VisualTestContext,
    screen: &Entity<SessionScreen>,
    what: &str,
    done: impl Fn(&SessionScreen) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        cx.run_until_parked();
        if screen.read_with(cx, |screen, _| done(screen)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

fn keys(screen: &SessionScreen) -> Vec<String> {
    screen.rows.iter().map(|r| r.key().to_owned()).collect()
}

#[gpui::test]
fn the_screen_shows_a_running_turn_sends_follow_ups_and_answers_questions(cx: &mut TestAppContext) {
    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("running")),
    );
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}/refs"),
        envelope(json!({"refs": []})),
    );
    let (screen, cx) = open_screen(cx, &desk);

    let task = json!({"task_id": SESSION_ID, "window": server_contract::TURN_PAGE_SIZE});
    desk.push(RUNS, task.clone(), patch("/task_runs", json!({"r1": {"id": "r1", "status": "running", "created_at": "2026-12-04T10:00:00Z", "container_ref": "/w"}})));
    desk.push(
        SESSIONS,
        task.clone(),
        patch(
            "/task_sessions",
            json!({"s1": {"id": "s1", "task_run_id": "r1", "prompt": "Fix the build"}}),
        ),
    );
    desk.push(
        LOGS,
        json!({"id": "r1"}),
        json!({"JsonPatch": [{"op": "replace", "path": "/entries", "value": [
            normalized(json!({"type": "assistant_message"}), "Looking."),
        ]}]}),
    );
    wait_for(cx, &screen, "the live turn", |s| s.rows.len() == 4);
    screen.read_with(cx, |screen, _| {
        assert_eq!(
            keys(screen),
            [
                "r1:synthetic-user-s1",
                "r1:stream-entry:0",
                "steps:r1:loading",
                "foot"
            ]
        );
        assert!(matches!(&screen.rows[0], Row::Prompt { .. }));
        assert!(matches!(&screen.rows[2], Row::Steps { steps, .. } if steps.is_live));
    });
    wait_for(cx, &screen, "the facts", |s| s.streamed.is_running());

    // A follow-up while the turn runs is queued with the composer's
    // runtime; the draft clears at once.
    let queue = format!("/rpc/tasks/{SESSION_ID}/queue");
    desk.route(
        &format!("POST {queue}"),
        json!({"status": 200, "body": {"queued": true, "position": 1}}),
    );
    screen.update_in(cx, |screen, window, cx| {
        type_draft(screen, "Also the docs", cx);
        screen.submit(window, cx);
    });
    screen.read_with(cx, |screen, cx| {
        assert!(draft(screen, cx).is_empty());
        assert!(
            screen.pending.is_none(),
            "a queued message is not shown as the next turn"
        );
    });
    wait_for(cx, &screen, "the send", |_| {
        !desk.requests("POST", &queue).is_empty()
    });
    let sent = desk.requests("POST", &queue);
    assert_eq!(
        sent[0].params["body"],
        json!({
            "prompt": "Also the docs", "mode": "auto",
            "executor_profile_id": {"executor": "CLAUDE_CODE"},
            "image_ids": null, "use_worktree": true, "target_branch": null,
            "selected_skill_ids": [], "context_refs": []
        })
    );

    // The agent asks; picking the only answer responds with it.
    desk.push(LOGS, json!({"id": "r1"}), json!({"JsonPatch": [{"op": "add", "path": "/approvals/a1", "value": {
        "id": "a1", "task_run_id": "r1", "status": {"status": "pending"}, "tool_name": "AskUserQuestion",
        "tool_input": {"questions": [{"question": "Which target?", "header": "Target",
            "options": [{"label": "debug", "description": ""}, {"label": "release", "description": "slower"}], "multiSelect": false}]}}}]}));
    wait_for(cx, &screen, "the question", |s| s.question.is_some());
    desk.route(
        "POST /v1/approvals/a1/respond",
        envelope(json!({"status": "approved"})),
    );
    screen.update(cx, |screen, cx| approvals::pick_for_tests(screen, 1, cx));
    wait_for(cx, &screen, "the answer", |_| {
        !desk.requests("POST", "/v1/approvals/a1/respond").is_empty()
    });
    assert_eq!(
        desk.requests("POST", "/v1/approvals/a1/respond")[0].params["body"],
        json!({"decision": "approve", "answers": {"Which target?": "release"}})
    );

    // Stop cancels the session's turn.
    desk.route(
        &format!("POST /v1/sessions/{SESSION_ID}/cancel"),
        envelope(session_view("idle")),
    );
    screen.update(cx, |screen, cx| screen.stop(cx));
    wait_for(cx, &screen, "the stop", |s| !s.is_stopping);
    assert_eq!(
        desk.requests("POST", &format!("/v1/sessions/{SESSION_ID}/cancel"))
            .len(),
        1
    );
    desk.client.link().stop();
}

#[gpui::test]
fn a_follow_up_to_a_finished_turn_shows_at_once_and_a_refusal_takes_it_back(
    cx: &mut TestAppContext,
) {
    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("idle")),
    );
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}/refs"),
        envelope(json!({"refs": []})),
    );
    let (screen, cx) = open_screen(cx, &desk);
    let task = json!({"task_id": SESSION_ID, "window": server_contract::TURN_PAGE_SIZE});
    desk.push(RUNS, task.clone(), patch("/task_runs", json!({"r1": {"id": "r1", "status": "completed", "created_at": "2026-12-04T10:00:00Z"}})));
    desk.push(
        SESSIONS,
        task,
        patch(
            "/task_sessions",
            json!({"s1": {"id": "s1", "task_run_id": "r1", "prompt": "Hello"}}),
        ),
    );
    desk.push(
        LOGS,
        json!({"id": "r1"}),
        json!({"JsonPatch": [{"op": "replace", "path": "/entries", "value": [
            normalized(json!({"type": "assistant_message"}), "Hi."),
        ]}]}),
    );
    desk.push(LOGS, json!({"id": "r1"}), json!({"finished": true}));
    wait_for(cx, &screen, "the history", |s| {
        s.streamed.history == History::Loaded && s.rows.len() == 3
    });
    wait_for(cx, &screen, "the facts", |s| s.streamed.facts.is_some());

    // No route answers the send: the turn shows until the refusal takes it back.
    screen.update_in(cx, |screen, window, cx| {
        type_draft(screen, "Thanks", cx);
        screen.submit(window, cx);
        let keys = keys(screen);
        assert_eq!(
            keys[keys.len() - 3..],
            [
                format!("{SESSION_ID}:pending-prompt"),
                format!("steps:{SESSION_ID}:pending-loading"),
                "foot".into()
            ]
        );
    });
    wait_for(cx, &screen, "the refusal", |s| !s.is_submitting);
    screen.read_with(cx, |screen, cx| {
        assert!(screen.pending.is_none());
        assert_eq!(draft(screen, cx), "Thanks", "the draft comes back");
        assert_eq!(screen.rows.len(), 3);
    });
    screen.read_with(cx, |screen, cx| {
        let toast = screen
            .shell
            .toasts
            .read(cx)
            .current()
            .map(|t| t.title.to_string());
        assert_eq!(toast.as_deref(), Some("Failed to send message"));
    });
    desk.client.link().stop();
}

#[gpui::test]
fn a_photo_uploads_when_picked_and_goes_with_the_next_turn_and_its_model(cx: &mut TestAppContext) {
    use crate::bridge::photos::{ImageType, PickedPhoto};
    use crate::screens::home::composer::PhotoState;
    use crate::services::composer::static_models;

    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("idle")),
    );
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}/refs"),
        envelope(json!({"refs": []})),
    );
    desk.route(
        "POST /rpc/images/upload",
        json!({"status": 200, "body": {"image": {"id": "6f1e0c4a-0000-4000-8000-000000000001", "file_path": ".chro/images/p.png"}}}),
    );
    let messages = format!("/rpc/tasks/{SESSION_ID}/messages");
    desk.route(
        &format!("POST {messages}"),
        json!({"status": 200, "body": {}}),
    );
    let (screen, cx) = open_screen(cx, &desk);
    let task = json!({"task_id": SESSION_ID, "window": server_contract::TURN_PAGE_SIZE});
    desk.push(RUNS, task.clone(), patch("/task_runs", json!({"r1": {"id": "r1", "status": "completed", "created_at": "2026-12-04T10:00:00Z"}})));
    desk.push(
        SESSIONS,
        task,
        patch(
            "/task_sessions",
            json!({"s1": {"id": "s1", "task_run_id": "r1", "prompt": "Hello"}}),
        ),
    );
    desk.push(LOGS, json!({"id": "r1"}), json!({"finished": true}));
    wait_for(cx, &screen, "the facts", |s| s.streamed.facts.is_some());

    // A picked photo uploads at once; nothing is sent until it is up.
    screen.update(cx, |screen, cx| {
        screen.composer.update(cx, |model, cx| {
            model.attach_photos(
                vec![PickedPhoto {
                    data: vec![0x89, b'P', b'N', b'G', 1],
                    image_type: ImageType::Png,
                    name: "photo-1.png".into(),
                    identifier: "A1".into(),
                }],
                cx,
            )
        });
        let composer = screen.composer.read(cx);
        assert!(composer.is_uploading());
        assert_eq!(
            composer::SendControls::resolve(false, false, composer.is_empty(cx), true),
            composer::SendControls::Send { enabled: false }
        );
    });
    wait_for(cx, &screen, "the upload", |_| {
        !desk.requests("POST", "/rpc/images/upload").is_empty()
    });
    let uploaded = |screen: &SessionScreen, cx: &App| {
        matches!(
            screen.composer.read(cx).photos.first().map(|p| &p.state),
            Some(PhotoState::Uploaded(_))
        )
    };
    for _ in 0..500 {
        cx.run_until_parked();
        if screen.read_with(cx, |screen, cx| uploaded(screen, cx)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(screen.read_with(cx, |screen, cx| uploaded(screen, cx)));

    // The model picked in the pill goes with the turn, the photo before the
    // text; the run has no worktree of its own, so neither has the turn.
    screen.update_in(cx, |screen, window, cx| {
        let opus = static_models()[1].clone();
        screen
            .composer
            .update(cx, |model, cx| model.pick_model(&opus, cx));
        type_draft(screen, "What is this?", cx);
        screen.submit(window, cx);
        let composer = screen.composer.read(cx);
        assert!(composer.photos.is_empty() && draft(screen, cx).is_empty());
        assert!(screen.pending.is_some(), "the turn shows at once");
    });
    wait_for(cx, &screen, "the send", |_| {
        !desk.requests("POST", &messages).is_empty()
    });
    assert_eq!(
        desk.requests("POST", &messages)[0].params["body"],
        json!({
            "prompt": "![photo-1.png](.chro/images/p.png)\nWhat is this?", "mode": "auto",
            "executor_profile_id": {"executor": "CLAUDE_CODE", "model": "opus"},
            "image_ids": ["6f1e0c4a-0000-4000-8000-000000000001"], "use_worktree": false, "target_branch": null,
            "selected_skill_ids": [], "context_refs": []
        })
    );
    desk.client.link().stop();
}

const RUNS: &str = "/streams/tasks/:task_id/runs";
const SESSIONS: &str = "/streams/tasks/:task_id/sessions";
const LOGS: &str = "/streams/task-runs/:id/logs";

#[gpui::test]
fn the_header_renames_and_finds_and_the_prompt_area_edits_the_queue_and_aborts_a_conflict(
    cx: &mut TestAppContext,
) {
    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("running")),
    );
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}/refs"),
        envelope(json!({"refs": []})),
    );
    desk.route(
        "GET /rpc/flags/registry",
        json!({"status": 200, "body": {"flags": [{"key": "session_references_popover", "enabled": true}]}}),
    );
    desk.route(
        "GET /rpc/task-runs/r1/branch-status",
        json!({"status": 200, "body": {"target_branch": "main", "conflict_op": "rebase", "conflicted_files": ["src/a.rs"]}}),
    );
    let (screen, cx) = open_screen_with(cx, &desk, true);
    screen.read_with(cx, |screen, _| assert!(screen.offers_references()));

    let task = json!({"task_id": SESSION_ID, "window": server_contract::TURN_PAGE_SIZE});
    desk.push(RUNS, task.clone(), patch("/task_runs", json!({"r1": {"id": "r1", "status": "running", "created_at": "2026-12-04T10:00:00Z", "container_ref": "/w"}})));
    desk.push(
        SESSIONS,
        task.clone(),
        patch(
            "/task_sessions",
            json!({"s1": {"id": "s1", "task_run_id": "r1", "prompt": "Fix the bug"}}),
        ),
    );
    desk.push(
        LOGS,
        json!({"id": "r1"}),
        json!({"JsonPatch": [{"op": "replace", "path": "/entries", "value": [
            normalized(json!({"type": "assistant_message"}), "The bug is fixed; one more bug remains."),
        ]}]}),
    );
    desk.push(
        "/streams/tasks/:task_id/queue",
        json!({"task_id": SESSION_ID}),
        patch(
            "/session_queue",
            json!({"q1": {"id": "q1", "seq": 1, "prompt": "<context>\n<file path=\"a.rs\" />\n</context>\nThen the docs"}}),
        ),
    );
    wait_for(cx, &screen, "the turn, the queue and the conflict", |s| {
        s.rows.len() == 4 && s.streamed.queue.len() == 1 && s.streamed.branch.conflict.is_some()
    });

    // Find: three matches across the prompt and the reply; Return steps and wraps.
    screen.update_in(cx, |screen, window, cx| {
        screen.toggle_find(window, cx);
        let input = screen.find.as_ref().unwrap().input.clone();
        input.update(cx, |input, cx| input.set_content("BUG", cx));
    });
    cx.run_until_parked();
    screen.update(cx, |screen, cx| {
        assert_eq!(screen.find_matches("BUG").len(), 3);
        let prompt = screen.rows[0].key().to_owned();
        assert_eq!(
            screen.find_highlight(&prompt, cx).and_then(|h| h.active),
            Some(0)
        );
        screen.step_find(-1, cx);
        let reply = screen.rows[1].key().to_owned();
        assert_eq!(
            screen.find_highlight(&reply, cx).and_then(|h| h.active),
            Some(1)
        );
        assert_eq!(
            screen.find_highlight(&prompt, cx).and_then(|h| h.active),
            None
        );
    });

    // Rename: an unchanged title cancels; another is saved.
    desk.route(
        &format!("PATCH /v1/sessions/{SESSION_ID}"),
        envelope(session_view("running")),
    );
    wait_for(cx, &screen, "the facts", |s| s.streamed.facts.is_some());
    screen.update_in(cx, |screen, window, cx| {
        screen.begin_title_edit("Fix the build".into(), window, cx);
        screen.commit_title(cx);
        screen.begin_title_edit("Fix the build".into(), window, cx);
        let (field, _) = screen.title_edit.as_ref().unwrap();
        field.update(cx, |field, cx| field.set_content("  Renamed  ", cx));
        screen.commit_title(cx);
        assert!(screen.title_edit.is_none());
    });
    wait_for(cx, &screen, "the rename", |_| {
        !desk
            .requests("PATCH", &format!("/v1/sessions/{SESSION_ID}"))
            .is_empty()
    });
    let renames = desk.requests("PATCH", &format!("/v1/sessions/{SESSION_ID}"));
    assert_eq!(renames.len(), 1, "the unchanged title was not sent");
    assert_eq!(renames[0].params["body"], json!({"title": "Renamed"}));

    // Queue: an edit keeps the attachments and replaces the text.
    desk.route(
        &format!("PATCH /rpc/tasks/{SESSION_ID}/queue/q1"),
        json!({"status": 200, "body": {}}),
    );
    screen.update_in(cx, |screen, window, cx| {
        let prompt = screen.streamed.queue[0].prompt.clone();
        screen.begin_queue_edit("q1".into(), &prompt, window, cx);
        let field = screen.queue_edit.as_ref().unwrap().field.clone();
        assert_eq!(field.read(cx).content(), "Then the docs");
        field.update(cx, |field, cx| field.set_content("Then the README", cx));
        screen.save_queue_edit(cx);
    });
    wait_for(cx, &screen, "the queue edit", |s| s.queue_edit.is_none());
    assert_eq!(
        desk.requests("PATCH", &format!("/rpc/tasks/{SESSION_ID}/queue/q1"))[0].params["body"],
        json!({"prompt": "<context>\n<file path=\"a.rs\" />\n</context>\nThen the README"})
    );

    // The conflict's abort goes to the selected run.
    desk.route(
        "POST /rpc/task-runs/r1/conflicts/abort",
        json!({"status": 200, "body": {}}),
    );
    screen.update(cx, |screen, cx| {
        let conflict = screen.streamed.branch.conflict.clone().unwrap();
        let banner = ConflictBanner {
            operation: conflict.operation,
            branch: Some("chro/fix".into()),
            target: "main".into(),
            files: conflict.files,
        };
        assert_eq!(banner.abort_title(), "Abort Rebase");
        screen.abort_conflict(banner, cx);
        assert!(screen.is_aborting);
    });
    wait_for(cx, &screen, "the abort", |s| !s.is_aborting);
    assert_eq!(
        desk.requests("POST", "/rpc/task-runs/r1/conflicts/abort")
            .len(),
        1
    );
    desk.client.link().stop();
}
