//! The approvals behind the Inbox and its answer sheet, against a fake desktop.
use super::*;
use crate::services::conversation::McpDecision;
use crate::shell::{Sheets, Shell, Toasts};
use crate::theme::Theme;
use chrono::TimeZone;
use gpui::{TestAppContext, VisualTestContext};
use mobile_link::client::testing::{default_answer, ok, FakeDesk, Received};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const ASKING: &str = "11111111-1111-1111-1111-111111111111";
const APPROVING: &str = "22222222-2222-2222-2222-222222222222";

#[test]
fn a_result_shows_the_clock_today_and_the_day_before_that() {
    let at = |day, hour| Local.with_ymd_and_hms(2026, 12, day, hour, 5, 0).unwrap();
    assert_eq!(result_time(at(23, 9), at(23, 18)), "9:05");
    assert_eq!(result_time(at(22, 23), at(23, 0)), "Dec 22");
}

fn approval(id: &str, session: &str, tool: &str, input: Value) -> Value {
    json!({
        "id": id, "session": {"id": session, "slug": null, "title": "S"},
        "turn": "33333333-3333-3333-3333-333333333333", "tool": tool, "input": input,
        "status": "pending", "requested_at": "2026-12-23T10:00:00Z",
        "timeout_at": "2026-12-23T11:00:00Z"
    })
}

/// A desktop whose pending approvals leave the list once they are answered.
struct Desk {
    desk: FakeDesk,
    pending: Arc<Mutex<Vec<Value>>>,
    client: Client,
    _runtime: tokio::runtime::Runtime,
}

impl Desk {
    fn new(pending: Vec<Value>) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let desk = FakeDesk::new();
        let pending = Arc::new(Mutex::new(pending));
        let held = pending.clone();
        desk.answer(move |r: &Received| {
            if r.method != "request" {
                return default_answer(r);
            }
            let path = r.params["path"].as_str().unwrap_or_default();
            if path == "/rpc/approvals/a2" {
                return vec![ok(&r.id, json!({"status":200, "body":{"request":{
                    "id":"a2", "rule_matches":[{"title":"Check commands", "plugin_id":"acme.shell"}]
                }}}))];
            }
            let result = if path == "/v1/approvals" {
                json!({"approvals": *held.lock().unwrap()})
            } else if let Some(id) = path
                .strip_prefix("/v1/approvals/")
                .and_then(|rest| rest.strip_suffix("/respond"))
            {
                held.lock().unwrap().retain(|a| a["id"] != id);
                json!({"status": "approved"})
            } else {
                return vec![ok(
                    &r.id,
                    json!({"status": 404, "contentType": "text/plain", "text": "not here"}),
                )];
            };
            vec![ok(
                &r.id,
                json!({"status": 200, "body": {"ok": true, "result": result,
                    "meta": {"runtime_id": "r", "contract_rev": "x"}}}),
            )]
        });
        let link = desk.link(&desk.offer().device_token);
        link.start();
        let client = Client::new(link, runtime.handle().clone());
        Self {
            desk,
            pending,
            client,
            _runtime: runtime,
        }
    }

    fn answers(&self) -> Vec<(String, Value)> {
        self.desk
            .received("request")
            .into_iter()
            .filter(|r| r.params["method"] == "POST")
            .map(|r| {
                let path = r.params["path"].as_str().unwrap_or_default().to_owned();
                (path, r.params["body"].clone())
            })
            .collect()
    }
}

struct Host {
    sheets: Entity<Sheets>,
    waiting: Entity<WaitingApprovals>,
    _workspace: Entity<Workspace>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().relative().size_full().child(self.sheets.clone())
    }
}

fn open<'a>(cx: &'a mut TestAppContext, desk: &Desk) -> (Entity<Host>, &'a mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::install_for_tests(cx);
        fluid_ui::init(fluid_ui::Appearance::Light, true, cx);
    });
    let client = desk.client.clone();
    cx.add_window_view(move |_, cx| {
        let shell = Shell {
            sheets: cx.new(|_| Sheets::new(None)),
            toasts: cx.new(|_| Toasts::default()),
        };
        let sheets = shell.sheets.clone();
        let workspace = cx.new(|cx| Workspace::new(client.clone(), shell, cx));
        let service = ConversationService::new(client);
        let waiting = cx.new(|_| WaitingApprovals::new(service, workspace.downgrade()));
        Host {
            sheets,
            waiting,
            _workspace: workspace,
        }
    })
}

/// Runs the app until `done` holds; the desk answers on its own threads.
fn wait_for(cx: &mut VisualTestContext, what: &str, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        cx.run_until_parked();
        if cx.read(|cx| done(cx)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

fn follow(waiting: &Entity<WaitingApprovals>, sessions: &[&str], cx: &mut VisualTestContext) {
    let sessions = sessions
        .iter()
        .map(|id| ((*id).to_owned(), InboxState::Waiting))
        .collect();
    waiting.update(cx, |waiting, cx| waiting.follow(sessions, cx));
}

#[gpui::test]
fn running_sessions_only_appear_in_inbox_when_an_approval_is_pending(cx: &mut TestAppContext) {
    let desk = Desk::new(vec![approval(
        "a2",
        APPROVING,
        "Bash",
        json!({"command":"ls"}),
    )]);
    let (host, cx) = open(cx, &desk);
    let waiting = host.read_with(cx, |host, _| host.waiting.clone());
    let items = [ASKING, APPROVING].map(|id| InboxItem {
        id: id.to_owned(),
        state: InboxState::Running,
        updated_at: chrono::Utc::now(),
    });
    waiting.update(cx, |w, cx| {
        w.follow(items.iter().map(|i| (i.id.clone(), i.state)).collect(), cx)
    });
    wait_for(cx, "the tool approval", |cx| {
        waiting.read(cx).approval(APPROVING).is_some()
    });
    let sections = waiting.read_with(cx, |w, _| w.sections(items.to_vec()));
    assert_eq!(sections.waiting.len(), 1);
    assert_eq!(sections.waiting[0].id, APPROVING);
    assert_eq!(sections.waiting[0].state, InboxState::Waiting);
    assert!(sections.unread.is_empty());
}

#[gpui::test]
fn a_choice_is_sent_only_when_asked_to_and_leaves_the_list(cx: &mut TestAppContext) {
    let desk = Desk::new(vec![
        approval(
            "a1",
            ASKING,
            "AskUserQuestion",
            json!({"questions": [{"question": "Format?", "options": [
                {"label": "WebP (Recommended)"}, {"label": "PNG"}]}]}),
        ),
        approval("a2", APPROVING, "Bash", json!({"command": "ls"})),
    ]);
    let (host, cx) = open(cx, &desk);
    let waiting = host.read_with(cx, |host, _| host.waiting.clone());
    assert!(desk.answers().is_empty());
    follow(&waiting, &[ASKING, APPROVING], cx);
    wait_for(cx, "the approvals", |cx| {
        let waiting = waiting.read(cx);
        waiting.flow("a1").is_some() && waiting.approval(APPROVING).is_some()
    });
    waiting.read_with(cx, |waiting, _| {
        let PendingApproval::Mcp { prompt, .. } = &waiting.approval(APPROVING).unwrap().approval
        else {
            panic!()
        };
        assert_eq!(
            prompt.policy.as_ref().unwrap().label(false),
            "Policy: Check commands (acme.shell)"
        );
        let timeout_at = waiting.approval(ASKING).unwrap().timeout_at.unwrap();
        assert_eq!(timeout_at.to_rfc3339(), "2026-12-23T11:00:00+00:00");
    });

    waiting.update(cx, |waiting, cx| {
        waiting.step(
            ASKING,
            |flow| {
                flow.choose(0);
                None
            },
            cx,
        );
        assert!(!waiting.is_responding("a1"), "a choice is not an answer");
        waiting.step(ASKING, QuestionFlow::confirm, cx);
        assert!(waiting.is_responding("a1"));
        waiting.decide("a2", McpDecision::Deny, cx);
    });
    wait_for(cx, "the answer", |cx| waiting.read(cx).is_answered(ASKING));
    assert_eq!(
        desk.answers(),
        [(
            "/v1/approvals/a1/respond".to_owned(),
            json!({"decision": "approve", "answers": {"Format?": "WebP (Recommended)"}})
        )]
    );
    waiting.read_with(cx, |waiting, _| {
        assert_eq!(waiting.decision("a2"), Some(McpDecision::Deny));
    });

    // The same session asks again, then the list says it waits for nothing.
    desk.pending.lock().unwrap().push(approval(
        "a3",
        ASKING,
        "AskUserQuestion",
        json!({"questions": [{"question": "Size?", "options": [{"label": "S"}]}]}),
    ));
    follow(&waiting, &[ASKING], cx);
    wait_for(cx, "the next question", |cx| {
        waiting.read(cx).flow("a3").is_some()
    });
    waiting.read_with(cx, |waiting, _| {
        assert!(!waiting.is_answered(ASKING));
        assert!(waiting.approval(APPROVING).is_some() || waiting.decision("a2").is_none());
    });
    follow(&waiting, &[], cx);
    waiting.read_with(cx, |waiting, _| assert!(waiting.approval(ASKING).is_none()));
    desk.client.link().stop();
}

#[gpui::test]
fn the_sheet_continues_the_flow_and_closes_when_the_question_is_gone(cx: &mut TestAppContext) {
    let questions = json!({"questions": [
        {"question": "Scope?", "header": "Scope", "options": [
            {"label": "All", "description": "Everything"}, {"label": "Some", "description": "A part"}]},
        {"question": "When?", "header": "When", "options": [{"label": "Now", "description": ""}]}
    ]});
    let desk = Desk::new(vec![approval("a1", ASKING, "AskUserQuestion", questions)]);
    let (host, cx) = open(cx, &desk);
    let (waiting, sheets) =
        host.read_with(cx, |host, _| (host.waiting.clone(), host.sheets.clone()));
    follow(&waiting, &[ASKING], cx);
    wait_for(cx, "the question", |cx| {
        waiting.read(cx).flow("a1").is_some()
    });
    let present = |cx: &mut VisualTestContext| {
        let (waiting, sheets) = (waiting.clone(), sheets.clone());
        cx.update(|window, cx| {
            AnswerSheet::present(
                waiting,
                ASKING.into(),
                "a1".into(),
                "Codex".into(),
                false,
                sheets,
                window,
                cx,
            )
        });
        cx.run_until_parked();
    };
    present(cx);
    waiting.update(cx, |waiting, cx| {
        waiting.step(ASKING, |flow| flow.pick(1), cx)
    });
    // Lowering the sheet keeps what was entered.
    sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
    present(cx);
    waiting.read_with(cx, |waiting, _| {
        assert_eq!(waiting.flow("a1").unwrap().index(), 1);
    });
    assert!(sheets.read_with(cx, |sheets, _| sheets.is_presented()));
    waiting.update(cx, |waiting, cx| {
        waiting.step(ASKING, |flow| flow.pick(0), cx)
    });
    wait_for(cx, "the sheet to close", |cx| {
        !sheets.read(cx).is_presented()
    });
    assert_eq!(
        desk.answers()[0].1,
        json!({"decision": "approve", "answers": {"Scope?": "Some", "When?": "Now"}})
    );
    // The answer starts another read, which must not outlive the desk's runtime.
    follow(&waiting, &[], cx);
    desk.client.link().stop();
}

#[gpui::test]
fn the_title_and_its_menu_share_one_line(cx: &mut TestAppContext) {
    let desk = Desk::new(Vec::new());
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::install_for_tests(cx);
        fluid_ui::init(fluid_ui::Appearance::Light, true, cx);
    });
    let client = desk.client.clone();
    let (_inbox, cx) = cx.add_window_view(move |_, cx| {
        let shell = Shell {
            sheets: cx.new(|_| Sheets::new(None)),
            toasts: cx.new(|_| Toasts::default()),
        };
        let workspace = cx.new(|cx| Workspace::new(client.clone(), shell, cx));
        InboxScreen::new(workspace, client, cx)
    });
    cx.simulate_resize(gpui::size(gpui::px(402.), gpui::px(874.)));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    let header = cx.debug_bounds("tab-header").expect("the header");
    let title = cx.debug_bounds("tab-title").expect("its title");
    let menu = cx.debug_bounds("inbox-menu").expect("its menu");
    assert_eq!(header.top(), gpui::px(0.));
    assert_eq!(header.size.height, gpui::px(crate::ui::TAB_HEADER_HEIGHT));
    assert_eq!(title.left(), gpui::px(20.));
    assert_eq!(menu.right(), gpui::px(402. - 6.));
    assert!(f32::from(title.center().y - menu.center().y).abs() <= 1.);
}
