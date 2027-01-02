//! The session screen: its rows from a conversation, and the screen itself
//! against a fake desktop (streams pushed by the test, routes recorded).
use super::relations::tests::relative;
use super::*;
use crate::screens::sessions::layout::RunState;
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
    let (rows, prompts) = build_rows(&conversation, &[]);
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
fn a_delegation_report_is_an_event_that_is_never_pinned_and_a_finished_run_says_how_long() {
    let mut conversation = SessionConversation::new("s");
    conversation.entries = vec![
        entry("p1", "r1", EntryKind::User("Split this up".into())),
        entry("a1", "r1", EntryKind::Assistant("Delegated.".into())),
        entry(
            "p2",
            "r2",
            EntryKind::DelegationReport("A task you delegated has finished.".into()),
        ),
        entry("a2", "r2", EntryKind::Assistant("Merged.".into())),
    ];
    let at = |second| DateTime::from_timestamp(second, 0).unwrap();
    conversation.run_times.insert(
        "r1".into(),
        RunTime {
            started: at(0),
            completed: Some(at(476)),
        },
    );
    let (rows, prompts) = build_rows(&conversation, &[]);
    assert!(matches!(&rows[2], Row::Report { entry, .. } if entry.id == "p2"));
    assert_eq!(prompts, [Some(0), Some(0), None, None, None]);
    let worked = |row: &Row| match row {
        Row::Entry {
            actions: Some(actions),
            ..
        } => actions.worked,
        _ => panic!("a finished reply has actions"),
    };
    assert_eq!(worked(&rows[1]), Some(TimeDelta::seconds(476)));
    assert_eq!(worked(&rows[3]), None, "its run recorded no times");
}

#[test]
fn a_continued_session_shows_its_sources_turns_above_the_boundary_and_continues_only_its_own() {
    use crate::services::conversation::ContinuationOrigin;
    let point = BranchPoint {
        source_session_id: "src".into(),
        source_title: Some("Source".into()),
        fork: None,
        turn_prompt: None,
        turn_ended: None,
        copied: true,
    };
    let mut conversation = SessionConversation::new("s");
    conversation.entries = vec![
        entry("p1", "r1", EntryKind::User("Mine".into())),
        entry("a1", "r1", EntryKind::Assistant("Done.".into())),
    ];
    conversation.continuation = Some(ContinuationOrigin {
        point: point.clone(),
        inherited: vec![
            entry("sp", "s1", EntryKind::User("Theirs".into())),
            entry("sa", "s1", EntryKind::Assistant("Old.".into())),
        ],
    });
    let (rows, prompts) = build_rows(&conversation, &[]);
    let keys: Vec<&str> = rows.iter().map(Row::key).collect();
    assert_eq!(keys, ["sp", "sa", "fork-point", "p1", "a1", "foot"]);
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
    assert!(matches!(&rows[2], Row::ForkPoint { title, .. } if title == "Source"));

    conversation.continuation = Some(ContinuationOrigin {
        point: BranchPoint {
            copied: false,
            ..point
        },
        inherited: Vec::new(),
    });
    let mut source = relative("src", Relation::ContinuedFrom, RunState::Completed, 0);
    source.title = "Renamed since".into();
    let (rows, _) = build_rows(&conversation, &[source]);
    assert!(matches!(&rows[0], Row::ForkPoint { title, .. } if title == "Renamed since"));
    assert_eq!(rows[1].key(), "p1");
}

#[test]
fn a_turn_shows_what_it_delegated_before_its_reply_and_where_it_was_continued_after() {
    use crate::screens::sessions::layout::tests::at;
    use crate::services::conversation::ForkPoint;
    let mut conversation = SessionConversation::new("s");
    let timed = |id: &str, minute: i64, text: &str| Entry {
        timestamp: Some(at(-minute)),
        ..entry(id, "r1", EntryKind::Assistant(text.into()))
    };
    conversation.entries = vec![
        entry("p1", "r1", EntryKind::User("Split this up".into())),
        timed("a1", 1, "I will delegate this."),
        timed("a2", 9, "Delegated."),
        entry("p2", "r2", EntryKind::User("Next".into())),
        entry("a3", "r2", EntryKind::Assistant("Done.".into())),
    ];
    for (run, from, to) in [("r1", 0, 10), ("r2", 20, 30)] {
        conversation.run_times.insert(
            run.into(),
            RunTime {
                started: at(-from),
                completed: Some(at(-to)),
            },
        );
    }
    let mut copy = relative("copy", Relation::ContinuedIn, RunState::Completed, 40);
    copy.fork = Some(ForkPoint {
        run_id: "r1".into(),
        commit: None,
    });
    let relatives = [
        relative("kid1", Relation::DelegatedTo, RunState::Running, 4),
        relative("kid2", Relation::DelegatedTo, RunState::Completed, 5),
        relative("late", Relation::DelegatedTo, RunState::Completed, 25),
        relative("elsewhere", Relation::DelegatedTo, RunState::Completed, 15),
        copy,
    ];
    let (rows, prompts) = build_rows(&conversation, &relatives);
    let keys: Vec<&str> = rows.iter().map(Row::key).collect();
    assert_eq!(
        keys,
        [
            "p1",
            "a1",
            "delegated:r1",
            "a2",
            "related:copy",
            "p2",
            "delegated:r2",
            "a3",
            "foot"
        ]
    );
    assert_eq!(prompts[2], Some(0));
    assert_eq!(prompts[4], Some(0));
    let Row::Delegated { sessions, .. } = &rows[2] else {
        panic!()
    };
    assert_eq!(sessions.len(), 2);
}

#[test]
fn a_delegated_session_names_its_delegator_above_its_first_turn() {
    let mut conversation = SessionConversation::new("s");
    conversation.entries = vec![entry("p1", "r1", EntryKind::User("Check it".into()))];
    let lead = relative("lead", Relation::DelegatedFrom, RunState::Running, 1);
    let (rows, prompts) = build_rows(&conversation, &[lead]);
    assert!(matches!(
        &rows[0],
        Row::Related {
            relation: Relation::DelegatedFrom,
            id,
            ..
        } if id == "lead"
    ));
    assert_eq!(prompts[..2], [None, Some(1)]);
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

// Facts and the cloud check arrive independently. A change in running
// state starts another check on the next render, and submit waits for it.
fn ready_to_submit(s: &SessionScreen) -> bool {
    s.streamed.facts.is_some()
        && s.cloud_read
            .as_ref()
            .is_some_and(|(running, _)| *running == s.streamed.is_running())
        && !s.cloud_result.blocks_send()
}

#[gpui::test]
fn the_screen_shows_a_running_turn_sends_follow_ups_and_answers_questions(cx: &mut TestAppContext) {
    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("running")),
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
    wait_for(cx, &screen, "running turn ready for a follow-up", |s| {
        s.streamed.is_running() && ready_to_submit(s)
    });

    // A follow-up while the turn runs is queued with the composer's
    // runtime; the draft clears at once.
    let queue = format!("/rpc/tasks/{SESSION_ID}/queue");
    desk.route(
        &format!("POST {queue}"),
        json!({"status": 200, "body": {"queued": true, "position": 1}}),
    );
    crate::bridge::haptics::take_counts();
    screen.update_in(cx, |screen, window, cx| {
        type_draft(screen, "Also the docs", cx);
        screen.submit(window, cx);
    });
    assert_eq!(crate::bridge::haptics::take_counts(), [1, 0, 0, 0, 0, 0]);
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
    crate::bridge::haptics::take_counts();
    screen.update(cx, |screen, cx| approvals::pick_for_tests(screen, 1, cx));
    assert_eq!(crate::bridge::haptics::take_counts(), [0, 0, 0, 1, 0, 0]);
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
    crate::bridge::haptics::take_counts();
    screen.update(cx, |screen, cx| screen.stop(cx));
    assert_eq!(crate::bridge::haptics::take_counts(), [0, 1, 0, 0, 0, 0]);
    wait_for(cx, &screen, "the stop", |s| !s.is_stopping);
    assert_eq!(
        desk.requests("POST", &format!("/v1/sessions/{SESSION_ID}/cancel"))
            .len(),
        1
    );
    desk.client.link().stop();
}

#[gpui::test]
fn automatic_tail_following_and_empty_submissions_are_silent(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (screen, cx) = open_screen(cx, &desk);
    crate::bridge::haptics::take_counts();
    screen.update_in(cx, |screen, window, cx| {
        screen.follow_tail(cx);
        screen.submit(window, cx);
    });
    assert_eq!(crate::bridge::haptics::take_counts(), [0; 6]);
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
    wait_for(cx, &screen, "ready for a follow-up", ready_to_submit);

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
    wait_for(cx, &screen, "ready for a follow-up", ready_to_submit);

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

/// The AskUserQuestion entry of run `r1`: pending, or answered with `answers`.
fn question_entry(status: Value, answers: Option<Value>) -> Value {
    let mut action = json!({
        "action": "tool", "tool_name": "AskUserQuestion",
        "arguments": {"questions": [{
            "question": "Which target?", "header": "Target", "multiSelect": false,
            "options": [
                {"label": "debug", "description": ""},
                {"label": "release", "description": "slower"}
            ]
        }]}
    });
    if let Some(answers) = answers {
        action["result"] = json!({"type": "json", "value": {"answers": answers}});
    }
    normalized(
        json!({"type": "tool_use", "tool_name": "AskUserQuestion", "action_type": action, "status": status}),
        "",
    )
}

#[gpui::test]
fn a_waiting_question_takes_the_composers_place_and_leaves_a_decision_once_answered(
    cx: &mut TestAppContext,
) {
    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("running")),
    );
    let (screen, cx) = open_screen(cx, &desk);
    let task = json!({"task_id": SESSION_ID, "window": server_contract::TURN_PAGE_SIZE});
    desk.push(
        RUNS,
        task.clone(),
        patch(
            "/task_runs",
            json!({"r1": {"id": "r1", "status": "running", "created_at": "2026-12-04T10:00:00Z"}}),
        ),
    );
    desk.push(
        SESSIONS,
        task,
        patch(
            "/task_sessions",
            json!({"s1": {"id": "s1", "task_run_id": "r1", "prompt": "Deploy"}}),
        ),
    );
    wait_for(cx, &screen, "the live turn", |s| s.rows.len() >= 3);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("prompt-composer").is_some(),
        "the composer is there while nothing is asked"
    );

    let pending = json!({"status": "pending_approval", "approval_id": "a1",
        "requested_at": "2026-12-04T10:01:00Z", "timeout_at": "2026-12-04T11:01:00Z"});
    desk.push(
        LOGS,
        json!({"id": "r1"}),
        json!({"JsonPatch": [{"op": "replace", "path": "/entries", "value": [
            normalized(json!({"type": "assistant_message"}), "Checking."),
            question_entry(pending, None),
        ]}, {"op": "add", "path": "/approvals/a1", "value": {
            "id": "a1", "task_run_id": "r1", "status": {"status": "pending"},
            "tool_name": "AskUserQuestion", "created_at": "2026-12-04T10:01:00Z",
            "tool_input": {"questions": [{
                "question": "Which target?", "header": "Target", "multiSelect": false,
                "options": [
                    {"label": "debug", "description": ""},
                    {"label": "release", "description": "slower"}
                ]
            }]}
        }}]}),
    );
    wait_for(cx, &screen, "the question card", |s| s.question.is_some());
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    // One card in the composer's place: no composer, no branch or refs chips.
    assert!(cx.debug_bounds("prompt-composer").is_none());
    assert!(cx.debug_bounds("context-chips").is_none());
    // A single-select reads as numbered rows that answer on a tap.
    assert!(cx.debug_bounds("choice-number").is_some());
    assert!(cx.debug_bounds("choice-chevron").is_some());
    assert!(cx.debug_bounds("choice-check").is_none());
    assert!(cx.debug_bounds("question-hint").is_some());
    assert!(cx.debug_bounds("question-confirm").is_none());
    // The conversation says the turn waits, naming the question, not the tool.
    assert!(cx.debug_bounds("waiting-label").is_some());
    assert!(cx.debug_bounds("waiting-stop").is_some());
    screen.read_with(cx, |screen, _| {
        let steps = screen
            .rows
            .iter()
            .find_map(|row| match row {
                Row::Steps { steps, .. } if steps.is_live => Some(steps),
                _ => None,
            })
            .expect("the waiting timeline");
        assert_eq!(steps.header_text(), "Target");
        assert!(!steps.expanded_by_default(), "the card stands for it");
        assert_eq!(
            screen
                .streamed
                .approval_requested_at
                .map(|at| at.timestamp()),
            Some(1_796_378_460)
        );
    });

    desk.route(
        "POST /v1/approvals/a1/respond",
        envelope(json!({"status": "approved"})),
    );
    screen.update(cx, |screen, cx| approvals::pick_for_tests(screen, 1, cx));
    wait_for(cx, &screen, "the answer", |_| {
        !desk.requests("POST", "/v1/approvals/a1/respond").is_empty()
    });
    desk.push(
        LOGS,
        json!({"id": "r1"}),
        json!({"JsonPatch": [{"op": "replace", "path": "/entries/1", "value":
            question_entry(json!({"status": "success"}), Some(json!({"Which target?": "release"}))),
        }, {"op": "replace", "path": "/approvals/a1", "value": {
            "id": "a1", "task_run_id": "r1", "status": {"status": "approved"},
            "tool_name": "AskUserQuestion", "created_at": "2026-12-04T10:01:00Z"
        }}]}),
    );
    wait_for(cx, &screen, "the decision", |s| {
        s.rows.iter().any(|row| matches!(row, Row::Decision(_)))
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    screen.read_with(cx, |screen, _| {
        let decision = screen
            .rows
            .iter()
            .find_map(|row| match row {
                Row::Decision(decision) => Some(decision),
                _ => None,
            })
            .unwrap();
        assert_eq!(decision.outcome, layout::Outcome::Answered);
        assert_eq!(decision.subject, "Target: release");
        assert!(screen.question.is_none());
    });
    assert!(
        cx.debug_bounds("prompt-composer").is_some(),
        "the composer is back once answered"
    );
    assert!(
        cx.debug_bounds("decision-details").is_none(),
        "it starts folded"
    );
    let header = cx.debug_bounds("decision-header").unwrap();
    cx.simulate_click(header.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("decision-details").is_some(),
        "a tap opens it"
    );
    let header = cx.debug_bounds("decision-header").unwrap();
    cx.simulate_click(header.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("decision-details").is_none(),
        "and folds it again"
    );
    desk.client.link().stop();
}

#[gpui::test]
fn ask_user_question_other_field_focuses_for_uikit_keyboard_and_submits_on_ios_return(
    cx: &mut TestAppContext,
) {
    use gpui::{EntityInputHandler, TouchEvent, TouchId, TouchPhase};

    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("running")),
    );
    let (screen, cx) = open_screen(cx, &desk);
    let task = json!({"task_id": SESSION_ID, "window": server_contract::TURN_PAGE_SIZE});
    desk.push(
        RUNS,
        task.clone(),
        patch(
            "/task_runs",
            json!({"r1": {"id": "r1", "status": "running", "created_at": "2026-12-04T10:00:00Z"}}),
        ),
    );
    desk.push(
        SESSIONS,
        task,
        patch(
            "/task_sessions",
            json!({"s1": {"id": "s1", "task_run_id": "r1", "prompt": "Deploy"}}),
        ),
    );
    wait_for(cx, &screen, "the live turn", |s| s.rows.len() >= 3);
    desk.push(
        LOGS,
        json!({"id": "r1"}),
        json!({"JsonPatch": [{"op": "replace", "path": "/entries", "value": [
            normalized(json!({"type": "assistant_message"}), "Checking."),
        ]}, {"op": "add", "path": "/approvals/a1", "value": {
            "id": "a1",
            "task_run_id": "r1",
            "status": {"status": "pending"},
            "tool_name": "AskUserQuestion",
            "tool_input": {"questions": [{
                "question": "Which target?",
                "header": "Target",
                "options": [
                    {"label": "debug", "description": ""},
                    {"label": "release", "description": "slower"}
                ],
                "multiSelect": false
            }]}
        }}]}),
    );
    wait_for(cx, &screen, "the question card", |s| s.question.is_some());
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    let other_input = screen.read_with(cx, |s, _| s.other_input.clone());
    let input_bounds = other_input
        .read_with(cx, |input, _| input.painted_bounds())
        .expect("other_input painted inside question card");

    // Tap the outer padding of `#question-other-row` (outside the inner text
    // box, over the trailing number chip) to verify the whole 48pt row focuses
    // `other_input`, then tap inside `other_input` itself.
    let chip_point = gpui::point(input_bounds.right() + px(16.0), input_bounds.center().y);
    for phase in [TouchPhase::Started, TouchPhase::Ended] {
        cx.simulate_event(TouchEvent {
            id: TouchId(1),
            phase,
            position: chip_point,
            predicted_position: None,
            force: None,
        });
    }
    other_input.update_in(cx, |input, window, cx| {
        assert!(input.focus_handle().is_focused(window));
        window.blur(cx);
    });

    let input_center = input_bounds.center();
    for phase in [TouchPhase::Started, TouchPhase::Ended] {
        cx.simulate_event(TouchEvent {
            id: TouchId(2),
            phase,
            position: input_center,
            predicted_position: None,
            force: None,
        });
    }

    other_input.update_in(cx, |input, window, cx| {
        assert!(input.focus_handle().is_focused(window));
        assert!(input.accepts_text_input(window, cx));
        assert_eq!(input.text_length_utf16(window, cx), Some(0));

        input.replace_text_in_range(None, "staging cluster", window, cx);
    });
    cx.run_until_parked();
    screen.read_with(cx, |s, _| {
        let (_, flow) = s.question.as_ref().expect("question active");
        assert_eq!(flow.other_text(), "staging cluster");
    });

    desk.route(
        "POST /v1/approvals/a1/respond",
        envelope(json!({"status": "approved"})),
    );
    other_input.update_in(cx, |input, window, cx| {
        input.replace_text_in_range(None, "\n", window, cx);
    });
    wait_for(cx, &screen, "the custom answer", |_| {
        !desk.requests("POST", "/v1/approvals/a1/respond").is_empty()
    });
    assert_eq!(
        desk.requests("POST", "/v1/approvals/a1/respond")[0].params["body"],
        json!({"decision": "approve", "answers": {"Which target?": "staging cluster"}})
    );
    desk.client.link().stop();
}

struct RemountHost {
    client: Client,
    shell: Shell,
    screen: Option<Entity<SessionScreen>>,
}

impl RemountHost {
    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<SessionScreen> {
        let client = self.client.clone();
        let shell = self.shell.clone();
        let screen = cx.new(|cx| {
            SessionScreen::new(
                SESSION_ID.into(),
                SessionContext {
                    service: ConversationService::new(client),
                    shell,
                    on_back: std::rc::Rc::new(|_, _| {}),
                    panels: None,
                    system: None,
                },
                window,
                cx,
            )
        });
        self.screen = Some(screen.clone());
        cx.notify();
        screen
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.screen = None;
        cx.notify();
    }
}

impl Render for RemountHost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(393.))
            .h(px(852.))
            .flex()
            .flex_col()
            .when_some(self.screen.clone(), |d, screen| d.child(screen))
    }
}

fn open_remount_host<'a>(
    cx: &'a mut TestAppContext,
    desk: &Desk,
) -> (
    Entity<RemountHost>,
    Entity<SessionScreen>,
    &'a mut VisualTestContext,
) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        crate::theme::Theme::install_for_tests(cx);
        fluid_ui::init(fluid_ui::Appearance::Light, true, cx);
    });
    let client = desk.client.clone();
    let (host, cx) = cx.add_window_view(move |window, cx| {
        let shell = Shell {
            sheets: cx.new(|_| Sheets::new(None)),
            toasts: cx.new(|_| Toasts::default()),
        };
        let workspace = cx.new(|cx| Workspace::new(client.clone(), shell.clone(), cx));
        cx.set_global(ActiveWorkspace(workspace.downgrade()));
        cx.set_global(HeldWorkspace(workspace));
        let mut host = RemountHost {
            client,
            shell,
            screen: None,
        };
        host.open(window, cx);
        host
    });
    let screen = host.read_with(cx, |h, _| h.screen.clone().unwrap());
    (host, screen, cx)
}

#[gpui::test]
fn a_large_queue_stays_bounded_in_phone_viewport_and_collapses_across_visits(
    cx: &mut TestAppContext,
) {
    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("running")),
    );
    let (host, screen, cx) = open_remount_host(cx, &desk);

    let task = json!({"task_id": SESSION_ID, "window": server_contract::TURN_PAGE_SIZE});
    desk.push(
        RUNS,
        task.clone(),
        patch(
            "/task_runs",
            json!({"r1": {"id": "r1", "status": "running", "created_at": "2026-12-04T10:00:00Z"}}),
        ),
    );
    desk.push(
        SESSIONS,
        task,
        patch(
            "/task_sessions",
            json!({"s1": {"id": "s1", "task_run_id": "r1", "prompt": "vorpal craft PMO"}}),
        ),
    );
    let mut queued = serde_json::Map::new();
    for seq in 1..=32 {
        let id = format!("q{seq}");
        queued.insert(
            id.clone(),
            json!({"id": id, "seq": seq, "prompt": format!("Queued task #{seq}")}),
        );
    }
    desk.push(
        "/streams/tasks/:task_id/queue",
        json!({"task_id": SESSION_ID}),
        patch("/session_queue", Value::Object(queued)),
    );
    wait_for(cx, &screen, "32 queued items", |s| {
        s.rows.len() >= 3 && s.streamed.queue.len() == 32
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    // What the floating composer leaves of the conversation.
    let readable = |s: &SessionScreen| s.list.viewport_bounds().size.height - s.covered_bottom;
    let expanded_height = screen.read_with(cx, |s, _| readable(s));
    assert!(
        expanded_height > px(350.),
        "32 queued items must never crush the conversation viewport (got {expanded_height:?})"
    );

    screen.update(cx, |s, cx| s.toggle_queue_collapsed(cx));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    let collapsed_height = screen.read_with(cx, |s, _| {
        assert!(s.memory.queue_collapsed);
        readable(s)
    });
    assert!(
        collapsed_height > expanded_height + px(100.),
        "collapsing the queue reclaims vertical space ({expanded_height:?} -> {collapsed_height:?})"
    );

    // Editing a queued item temporarily reveals the list; toggling again cancels and collapses.
    screen.update_in(cx, |s, window, cx| {
        let prompt = s.streamed.queue[0].prompt.clone();
        s.begin_queue_edit("q1".into(), &prompt, window, cx);
        assert!(s.queue_edit.is_some());
        s.toggle_queue_collapsed(cx);
        assert!(s.queue_edit.is_none());
        assert!(s.memory.queue_collapsed);
    });

    // Leaving and reopening the session preserves the collapsed queue state.
    drop(screen);
    host.update(cx, |h, cx| h.close(cx));
    cx.run_until_parked();
    let reopened = host.update_in(cx, |h, window, cx| h.open(window, cx));
    reopened.read_with(cx, |s, _| {
        assert!(s.memory.queue_collapsed);
    });
    desk.client.link().stop();
}

#[gpui::test]
fn reopening_a_session_after_sending_or_while_running_keeps_live_progress_and_follows_tail(
    cx: &mut TestAppContext,
) {
    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("idle")),
    );
    let messages = format!("/rpc/tasks/{SESSION_ID}/messages");
    desk.route(
        &format!("POST {messages}"),
        json!({"status": 200, "body": {}}),
    );
    let (host, screen, cx) = open_remount_host(cx, &desk);

    let task = json!({"task_id": SESSION_ID, "window": server_contract::TURN_PAGE_SIZE});
    desk.push(
        RUNS,
        task.clone(),
        patch(
            "/task_runs",
            json!({"r1": {"id": "r1", "status": "completed", "created_at": "2026-12-04T10:00:00Z"}}),
        ),
    );
    desk.push(
        SESSIONS,
        task,
        patch(
            "/task_sessions",
            json!({"s1": {"id": "s1", "task_run_id": "r1", "prompt": "First prompt"}}),
        ),
    );
    desk.push(
        LOGS,
        json!({"id": "r1"}),
        json!({"JsonPatch": [{"op": "replace", "path": "/entries", "value": [
            normalized(json!({"type": "assistant_message"}), "First reply."),
        ]}]}),
    );
    desk.push(LOGS, json!({"id": "r1"}), json!({"finished": true}));
    wait_for(cx, &screen, "initial turn ready for a follow-up", |s| {
        s.streamed.history == History::Loaded && ready_to_submit(s) && s.rows.len() == 3
    });

    // Scroll away, send a follow-up, and immediately leave the screen before streams deliver r2.
    screen.update_in(cx, |s, window, cx| {
        s.jump_to("r1:synthetic-user-s1", cx);
        assert!(!s.list.is_following_tail());
        type_draft(s, "Second prompt", cx);
        s.submit(window, cx);
        assert!(s.list.is_following_tail());
        assert!(s.pending.is_some());
    });
    drop(screen);
    host.update(cx, |h, cx| h.close(cx));
    cx.run_until_parked();

    // Wait for the detached send request to complete while the screen is closed!
    let deadline = Instant::now() + Duration::from_secs(5);
    while desk.requests("POST", &messages).is_empty() && Instant::now() < deadline {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        desk.requests("POST", &messages).len(),
        1,
        "leaving the screen must not abort an in-flight message send"
    );

    // Reopen before RUNS_STREAM replays r2: pending prompt + live shimmer stay visible at tail.
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("running")),
    );
    let reopened = host.update_in(cx, |h, window, cx| h.open(window, cx));
    reopened.read_with(cx, |s, _| {
        assert!(s.arrivals.prompt.is_none());
        assert!(
            s.pending.is_some(),
            "pending follow-up survives screen transition"
        );
        assert!(
            s.list.is_following_tail(),
            "active turn opens following tail"
        );
        let k = keys(s);
        assert_eq!(
            k[k.len() - 3..],
            [
                format!("{SESSION_ID}:pending-prompt"),
                format!("steps:{SESSION_ID}:pending-loading"),
                "foot".into()
            ]
        );
    });

    // Now test reopening when a turn started remotely/from queue while away (pending == None)
    // and facts report running before RUNS_STREAM delivers the new run.
    reopened.update(cx, |s, cx| {
        s.pending = None;
        s.jump_to("r1:synthetic-user-s1", cx);
        assert!(!s.list.is_following_tail());
    });
    drop(reopened);
    host.update(cx, |h, cx| h.close(cx));
    cx.run_until_parked();

    let reopened2 = host.update_in(cx, |h, window, cx| h.open(window, cx));
    wait_for(cx, &reopened2, "running facts on re-entry", |s| {
        s.streamed.is_running()
    });
    reopened2.update(cx, |s, cx| {
        assert!(
            s.list.is_following_tail(),
            "discovering an active turn on re-entry re-engages tail following"
        );
        let k = keys(s);
        assert_eq!(
            k[k.len() - 2..],
            [format!("steps:{SESSION_ID}:live-working"), "foot".into()],
            "a running session with cached turns shows a live working shimmer before RUNS_STREAM catches up"
        );
        // Scrolling up during a running turn reveals the floating live progress pill; tapping follow_tail hides it.
        s.jump_to("r1:synthetic-user-s1", cx);
        assert!(!s.list.is_following_tail());
        let shown = s.effective_shown(cx);
        assert!(s.jump_to_latest_pill(&shown, cx).is_some());
        s.follow_tail(cx);
        assert!(s.list.is_following_tail());
        assert!(s.jump_to_latest_pill(&shown, cx).is_none());
    });

    desk.client.link().stop();
}

#[gpui::test]
fn pinned_prompt_renders_over_tall_replies_and_message_nav_jumps_to_unloaded_earlier_prompts(
    cx: &mut TestAppContext,
) {
    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("idle")),
    );
    let (_host, screen, cx) = open_remount_host(cx, &desk);

    let task = json!({"task_id": SESSION_ID, "window": server_contract::TURN_PAGE_SIZE});
    let mut runs = serde_json::Map::new();
    let mut sessions = serde_json::Map::new();
    for n in 1..=5 {
        let rid = format!("r{n}");
        let sid = format!("s{n}");
        runs.insert(
            rid.clone(),
            json!({
                "id": rid,
                "status": "completed",
                "created_at": format!("2026-12-04T10:0{n}:00Z")
            }),
        );
        sessions.insert(
            sid.clone(),
            json!({
                "id": sid,
                "task_run_id": format!("r{n}"),
                "prompt": format!("Prompt #{n}")
            }),
        );
    }
    desk.push(RUNS, task.clone(), patch("/task_runs", Value::Object(runs)));
    desk.push(
        SESSIONS,
        task,
        patch("/task_sessions", Value::Object(sessions)),
    );
    let tall_reply = (1..=140)
        .map(|line| format!("Line {line} of a tall final report."))
        .collect::<Vec<_>>()
        .join("\n\n");
    for n in 3..=5 {
        let rid = format!("r{n}");
        let body = if n == 5 {
            tall_reply.as_str()
        } else {
            "Short reply."
        };
        desk.push(
            LOGS,
            json!({"id": rid}),
            json!({"JsonPatch": [{"op": "replace", "path": "/entries", "value": [
                normalized(json!({"type": "assistant_message"}), body),
            ]}]}),
        );
        desk.push(
            LOGS,
            json!({"id": format!("r{n}")}),
            json!({"finished": true}),
        );
    }
    wait_for(cx, &screen, "initial three turns", |s| {
        s.streamed.history == History::Loaded
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    screen.update_in(cx, |s, window, cx| {
        let shown = s.effective_shown(cx);
        assert_eq!(
            shown
                .earlier_prompts
                .iter()
                .map(|p| p.prompt.as_str())
                .collect::<Vec<_>>(),
            ["Prompt #1", "Prompt #2"],
            "older turns in the window expose their prompts before log replay"
        );
        let prompt_ix = s
            .rows
            .iter()
            .position(|r| r.key() == "r5:synthetic-user-s5")
            .expect("r5 prompt present");
        assert_eq!(
            s.list.measured_heights(prompt_ix..prompt_ix + 1),
            vec![None],
            "r5 prompt lies above OVERDRAW when opened at the tail of a tall reply"
        );
        assert!(
            s.pinned_prompt(window, cx).is_some(),
            "pinned prompt must still render at the top when its row is above OVERDRAW"
        );
    });

    // A jump lands under the header, with the row above it named as the list's top.
    screen.update(cx, |s, cx| s.jump_to("r5:synthetic-user-s5", cx));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    screen.update_in(cx, |s, window, cx| {
        let row = s
            .rows
            .iter()
            .position(|r| r.key() == "r5:synthetic-user-s5")
            .unwrap();
        let top = s.list.logical_scroll_top();
        assert!(top.offset_in_item >= px(0.) && top.item_ix < row);
        let landed = s.list.bounds_for_item(row).unwrap().top();
        let edge = s.list.viewport_bounds().top() + s.covered_top();
        assert!((landed - edge).abs() < px(1.), "{landed:?} at {edge:?}");
        assert_eq!(s.first_visible_row(), row);
        assert!(
            s.pinned_prompt(window, cx).is_none(),
            "the prompt itself shows"
        );
    });

    let arrow = cx.debug_bounds("jump-to-latest").expect("return to latest");
    crate::bridge::haptics::take_counts();
    cx.simulate_click(arrow.center(), gpui::Modifiers::none());
    assert_eq!(crate::bridge::haptics::take_counts(), [0, 0, 0, 1, 0, 0]);
    cx.run_until_parked();
    screen.read_with(cx, |s, _| {
        assert!(s.list.is_following_tail());
        let foot = s.rows.len() - 1;
        assert_eq!(s.rows[foot], Row::Foot);
        let bounds = s.list.bounds_for_item(foot).unwrap();
        assert!(bounds.bottom() <= s.list.viewport_bounds().bottom());
        assert!(bounds.top() >= s.list.viewport_bounds().top());
    });
    screen.update(cx, |s, cx| s.jump_to("r5:synthetic-user-s5", cx));
    cx.run_until_parked();

    // The rail of past prompts is there only while the reader scrolls.
    screen.read_with(cx, |s, _| assert!(s.rail_shown.is_none()));
    let middle = gpui::point(px(200.), px(400.));
    cx.simulate_event(gpui::ScrollEvent {
        position: middle,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-40.))),
        ..Default::default()
    });
    screen.read_with(cx, |s, _| assert!(s.rail_shown.is_some()));
    cx.executor().advance_clock(RAIL_LINGER * 2);
    cx.run_until_parked();
    screen.read_with(cx, |s, _| assert!(s.rail_shown.is_none()));

    // Jumping to unloaded r1 replays r1..r2 and scrolls straight to r1's prompt.
    screen.update(cx, |s, cx| s.jump_to_earlier_run("r1".into(), cx));
    for n in 1..=2 {
        let rid = format!("r{n}");
        desk.push(
            LOGS,
            json!({"id": rid}),
            json!({"JsonPatch": [{"op": "replace", "path": "/entries", "value": [
                normalized(json!({"type": "assistant_message"}), &format!("Reply #{n}")),
            ]}]}),
        );
        desk.push(
            LOGS,
            json!({"id": format!("r{n}")}),
            json!({"finished": true}),
        );
    }
    wait_for(cx, &screen, "earlier jump to r1", |s| {
        !s.is_loading_earlier && s.rows.iter().any(|r| r.key() == "r1:synthetic-user-s1")
    });
    screen.read_with(cx, |s, cx| {
        assert!(s.effective_shown(cx).earlier_prompts.is_empty());
        let r1_ix = s
            .rows
            .iter()
            .position(|r| r.key() == "r1:synthetic-user-s1")
            .unwrap();
        assert_eq!(s.list.logical_scroll_top().item_ix, r1_ix);
        assert!(!s.list.is_following_tail());
    });

    desk.client.link().stop();
}

#[gpui::test]
fn a_dropped_connection_keeps_the_conversation_and_the_draft_and_holds_the_send(
    cx: &mut TestAppContext,
) {
    use crate::services::connection::{BLIP, GRACE};
    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("idle")),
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
    wait_for(cx, &screen, "the prompt", |s| !s.rows.is_empty());
    let rows = screen.read_with(cx, |s, _| keys(s));
    let shows = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        ["connecting-label", "composer-offline"].map(|name| cx.debug_bounds(name).is_some())
    };
    assert_eq!(shows(cx), [false, false]);

    desk.desk.hang_next(1000);
    desk.desk.push(Push::Close(1001));
    let deadline = Instant::now() + Duration::from_secs(10);
    while desk.client.link().state() == mobile_link::client::LinkState::Connected {
        assert!(Instant::now() < deadline, "never dropped");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(shows(cx), [false, false], "a blip is not shown");
    for wait in [BLIP, GRACE] {
        cx.executor().advance_clock(wait);
        assert_eq!(shows(cx), [true, true]);
        screen.read_with(cx, |s, _| assert_eq!(keys(s), rows));
    }
    screen.update_in(cx, |screen, window, cx| {
        type_draft(screen, "Thanks", cx);
        screen.submit(window, cx);
        assert!(!screen.is_submitting);
        assert!(screen.pending.is_none());
        assert_eq!(draft(screen, cx), "Thanks");
    });

    desk.desk.hang_next(0);
    desk.client.link().stop();
}

mod performance;

#[test]
fn latest_plan_survives_prose_and_completion_but_progress_stays_in_the_active_turn() {
    let plan = |id: &str| {
        entry(
            id,
            "r",
            EntryKind::Tool(Box::new(ToolUse {
                name: "TodoWrite".into(),
                content: String::new(),
                status: ToolStatus::Success,
                action: ActionType::TodoManagement {
                    operation: "write".into(),
                    todos: vec![log_types::TodoItem {
                        content: "Ship".into(),
                        status: "active".into(),
                        priority: None,
                    }],
                },
            })),
        )
    };
    let mut conversation = SessionConversation::new("s");
    conversation.entries = vec![
        entry("prompt", "r", EntryKind::User("Work".into())),
        plan("first"),
        entry("text", "r", EntryKind::Assistant("Progress".into())),
        plan("second"),
        plan("last"),
    ];
    conversation.facts = running(true);
    let rows = build_rows(&conversation, &[]).0;
    let (steps, id, _) = activity::live_plan(&rows).unwrap();
    assert!(steps.expanded_by_default());
    assert_eq!(id, "last");
    assert!(matches!(&rows[1],Row::Steps{steps,..} if steps.pinned_plan().is_none()));
    conversation.facts = running(false);
    conversation.pending_approval = Some(PendingApproval::Question {
        approval_id: "q".into(),
        questions: Vec::new(),
    });
    assert_eq!(
        activity::live_plan(&build_rows(&conversation, &[]).0)
            .unwrap()
            .1,
        "last"
    );
    conversation.pending_approval = None;
    let rows = build_rows(&conversation, &[]).0;
    assert!(activity::live_plan(&rows).is_none());
    assert!(
        matches!(&rows[1],Row::Steps{steps,..} if !steps.expanded_by_default() && steps.pinned_plan().unwrap().0 == "last")
    );
    conversation
        .entries
        .push(entry("next", "r2", EntryKind::User("More".into())));
    conversation.facts = running(true);
    assert!(activity::live_plan(&build_rows(&conversation, &[]).0).is_none());
}

fn command(id: &str) -> Entry {
    entry(
        id,
        "r",
        EntryKind::Tool(Box::new(ToolUse {
            name: "Bash".into(),
            action: ActionType::CommandRun {
                command: format!("run {id}"),
                description: None,
                result: None,
            },
            status: ToolStatus::Success,
            content: String::new(),
        })),
    )
}

fn turn_with_interim_reply() -> Vec<Entry> {
    let mut entries = vec![entry("prompt", "r", EntryKind::User("Add GA4".into()))];
    entries.extend((0..5).map(|i| command(&format!("c{i}"))));
    entries.push(entry(
        "interim",
        "r",
        EntryKind::Assistant("I wrote the failing test first.".into()),
    ));
    entries.extend((5..10).map(|i| command(&format!("c{i}"))));
    entries.push(entry(
        "answer",
        "r",
        EntryKind::Assistant("Added the GA4 read to the daily job.".into()),
    ));
    entries
}

#[test]
fn a_finished_turn_folds_its_interim_reply_and_all_its_work_under_one_timeline() {
    let mut conversation = SessionConversation::new("s");
    conversation.entries = turn_with_interim_reply();
    conversation.facts = running(false);
    let rows = build_rows(&conversation, &[]).0;
    let keys: Vec<&str> = rows.iter().map(Row::key).collect();
    assert_eq!(keys, ["prompt", "work:c0", "answer", "foot"]);
    let Row::Steps { steps, .. } = &rows[1] else {
        panic!()
    };
    assert!(!steps.running && !steps.is_live);
    assert!(
        !steps.expanded_by_default(),
        "a finished turn starts folded"
    );
    let order: Vec<&str> = steps.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(
        order,
        ["c0", "c1", "c2", "c3", "c4", "interim", "c5", "c6", "c7", "c8", "c9"]
    );
    let Row::Entry { actions, .. } = &rows[2] else {
        panic!()
    };
    assert!(actions.is_some(), "the answer carries the message actions");
}

#[test]
fn a_running_turn_keeps_its_interim_reply_between_live_timelines() {
    let mut conversation = SessionConversation::new("s");
    conversation.entries = turn_with_interim_reply();
    conversation.entries.pop();
    conversation
        .entries
        .push(entry("l", "r", EntryKind::Loading(String::new())));
    conversation.facts = running(true);
    let rows = build_rows(&conversation, &[]).0;
    let keys: Vec<&str> = rows.iter().map(Row::key).collect();
    assert_eq!(keys, ["prompt", "steps:c0", "interim", "steps:c5", "foot"]);
}

#[test]
fn a_finished_turn_leaves_trailing_errors_outside_and_folds_a_turn_without_an_answer() {
    let mut conversation = SessionConversation::new("s");
    conversation.entries = turn_with_interim_reply();
    conversation.entries.push(entry(
        "error",
        "r",
        EntryKind::Error {
            text: "Rate limited".into(),
            kind: crate::services::conversation::ErrorKind::ApiError,
        },
    ));
    conversation.facts = running(false);
    let keys: Vec<String> = build_rows(&conversation, &[])
        .0
        .iter()
        .map(|row| row.key().to_owned())
        .collect();
    assert_eq!(keys, ["prompt", "work:c0", "answer", "error", "foot"]);

    conversation.entries = turn_with_interim_reply();
    conversation.entries.pop();
    let keys: Vec<String> = build_rows(&conversation, &[])
        .0
        .iter()
        .map(|row| row.key().to_owned())
        .collect();
    assert_eq!(keys, ["prompt", "work:c0", "foot"]);
}

#[gpui::test]
fn a_held_result_requires_mac_review_before_the_draft_can_leave(cx: &mut TestAppContext) {
    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("idle")),
    );
    let path = format!("/rpc/cloud/sessions/{SESSION_ID}");
    desk.route(
        &format!("GET {path}"),
        json!({"status": 200, "body": {"location": "cloud"}}),
    );
    let waiting = format!("GET {path}/waiting-result");
    desk.route(
        &waiting,
        json!({"status": 200, "body": {"task_run_id": "r1"}}),
    );
    let (screen, cx) = open_screen(cx, &desk);
    wait_for(cx, &screen, "Mac review", |s| {
        s.cloud_result.on_hold() && s.memory.location.as_deref() == Some("Cloud")
    });
    screen.update_in(cx, |s, window, cx| {
        type_draft(s, "Next turn", cx);
        s.submit(window, cx);
        s.retry("retry", window, cx);
        assert!(!s.is_submitting);
        assert_eq!(draft(s, cx), "Next turn");
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("cloud-result-on-hold").is_some());
    assert!(cx.debug_bounds("cloud-review-hint").is_some());
    let messages = format!("/rpc/tasks/{SESSION_ID}/messages");
    assert!(desk.requests("POST", &messages).is_empty());
    assert!(desk
        .requests("POST", &format!("/rpc/tasks/{SESSION_ID}/queue"))
        .is_empty());
    desk.route(&waiting, json!({"status": 200, "body": null}));
    desk.route(
        &format!("POST {messages}"),
        json!({"status": 200, "body": {}}),
    );
    cx.executor().advance_clock(Duration::from_secs(6));
    wait_for(cx, &screen, "Mac review completed", |s| {
        !s.cloud_result.blocks_send()
    });
    assert!(cx.debug_bounds("cloud-result-on-hold").is_none());
    screen.update_in(cx, |s, window, cx| s.submit(window, cx));
    wait_for(cx, &screen, "next turn", |_| {
        !desk.requests("POST", &messages).is_empty()
    });
    let sent = desk.requests("POST", &messages);
    assert_eq!(sent[0].params["body"]["prompt"], "Next turn");
    assert!(sent[0].params["body"].get("execution_location").is_none());
}

#[gpui::test]
fn sent_prompt_keeps_one_glide_and_streaming_preserves_the_reader(cx: &mut TestAppContext) {
    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("idle")),
    );
    let (screen, cx) = open_screen(cx, &desk);
    wait_for(cx, &screen, "ready for a follow-up", ready_to_submit);
    screen.update_in(cx, |s, window, cx| {
        assert!(!s.is_offline(cx));
        let mut value = SessionConversation::new(SESSION_ID);
        value.is_loaded = true;
        value.history = History::Loaded;
        value.facts = running(false);
        value
            .entries
            .push(entry("old", "r1", EntryKind::User("Same".into())));
        s.receive(value.clone(), cx);
        assert!(s.arrivals.prompt.is_none());
        type_draft(s, "Same", cx);
        s.submit(window, cx);
        assert!(draft(s, cx).is_empty());
        let (id, start) = s.arrivals.prompt.clone().unwrap();
        assert_eq!(id, format!("{SESSION_ID}:pending-prompt"));
        value.facts = running(true);
        value
            .entries
            .push(entry("new", "r2", EntryKind::User("Same".into())));
        s.receive(value.clone(), cx);
        assert_eq!(s.arrivals.prompt, Some(("new".into(), start)));
        s.jump_to("old", cx);
        let top = s.list.logical_scroll_top();
        value
            .entries
            .push(entry("reply", "r2", EntryKind::Assistant("A".into())));
        s.receive(value.clone(), cx);
        let arrival = s.arrivals.reply.clone().unwrap();
        value.entries.last_mut().unwrap().kind = EntryKind::Assistant("AB".into());
        s.receive(value, cx);
        assert_eq!(s.arrivals.reply, Some(arrival));
        assert_eq!(s.list.logical_scroll_top(), top);
        assert!(!s.list.is_following_tail());
        assert!(matches!(s.rows.last(), Some(Row::Foot)));
        s.follow_tail(cx);
        assert!(s.list.is_following_tail());
        assert_eq!(s.list.logical_scroll_top().item_ix, s.rows.len());
    });
    desk.client.link().stop();
}

#[gpui::test]
fn frame_wait_delivers_latest_text_and_yields_to_approval_and_completion(cx: &mut TestAppContext) {
    use futures::FutureExt;
    let executor = cx.executor();
    let mut value = SessionConversation::new(SESSION_ID);
    value.is_loaded = true;
    value.facts = running(true);
    value
        .entries
        .push(entry("reply", "r", EntryKind::Assistant("A".into())));
    let (tx, mut rx) = tokio::sync::watch::channel(value.clone());
    tx.send(value.clone()).unwrap();
    let first = motion::next_snapshot(&mut rx, None, &executor)
        .now_or_never()
        .unwrap()
        .unwrap();
    assert_eq!(first.entries, value.entries);
    for change in 0..3 {
        let last = Some(("reply".into(), Instant::now()));
        tx.send(value.clone()).unwrap();
        let mut next = Box::pin(motion::next_snapshot(&mut rx, last, &executor));
        assert!(next.as_mut().now_or_never().is_none());
        value.entries[0].kind = EntryKind::Assistant(format!("AB{change}"));
        tx.send(value.clone()).unwrap();
        assert!(next.as_mut().now_or_never().is_none());
        match change {
            0 => {
                cx.run_until_parked();
                executor.advance_clock(Duration::from_millis(17));
                cx.run_until_parked();
            }
            1 => {
                value.pending_approval = Some(PendingApproval::Question {
                    approval_id: "q".into(),
                    questions: vec![],
                })
            }
            _ => value.facts = running(false),
        }
        if change != 0 {
            tx.send(value.clone()).unwrap();
        }
        let result = next.now_or_never().unwrap().unwrap();
        assert_eq!(result.entries, value.entries);
        assert_eq!(result.is_running(), value.is_running());
        assert_eq!(
            result.pending_approval.is_some(),
            value.pending_approval.is_some()
        );
        value.pending_approval = None;
    }
}

#[gpui::test]
fn composer_grows_above_its_bottom_edge(cx: &mut TestAppContext) {
    let desk = Desk::new();
    desk.route(
        &format!("GET /v1/sessions/{SESSION_ID}"),
        envelope(session_view("idle")),
    );
    let (screen, cx) = open_screen(cx, &desk);
    wait_for(cx, &screen, "idle facts", |s| s.streamed.facts.is_some());
    let mut measure = |text: &str| {
        screen.update(cx, |s, cx| type_draft(s, text, cx));
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds("prompt-composer").unwrap()
    };
    let single = measure("One");
    let multiple = measure("One\nTwo\nThree");
    assert!(multiple.top() < single.top());
    assert_eq!(multiple.bottom(), single.bottom());
    assert_eq!(measure(""), single);
    desk.client.link().stop();
}
