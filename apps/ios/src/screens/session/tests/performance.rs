//! In-memory phases and a headless GPUI interaction trace. No display timing.
use super::*;
use crate::screens::sessions::layout::{tests::*, LayoutInput, Nesting, SessionListLayout};
use crate::services::projects::ProjectSummary;
use crate::services::sessions::SessionSummary;
use crate::services::ui_state::{ChatOrder, SessionGroupMode, SessionSortMode, SidebarFilters};
use std::hint::black_box;

fn profile<T, R>(phase: &str, size: usize, prepare: impl Fn() -> T, mut run: impl FnMut(T) -> R) {
    let mut ns = Vec::with_capacity(101);
    for i in 0..111 {
        let input = prepare();
        let start = Instant::now();
        let result = black_box(run(input));
        let elapsed = start.elapsed().as_nanos();
        drop(result);
        if i >= 10 {
            ns.push(elapsed);
        }
    }
    ns.sort_unstable();
    println!(
        "phase={phase} size={size} n=101 p50_ns={} p95_ns={}",
        ns[50], ns[95]
    );
}

fn conversation(count: usize) -> SessionConversation {
    let mut value = SessionConversation::new(SESSION_ID);
    value.facts = running(false);
    value.history = History::Loaded;
    value.is_loaded = true;
    for i in 0..count {
        let run = format!("00000000-0000-0000-0000-{i:012}");
        let mut reply = "Review the changes. ".repeat(6);
        if i % 3 == 0 {
            reply.push_str("![Preview](chart.png)");
        }
        let tool = ToolUse {
            name: "Read".into(),
            action: ActionType::FileRead {
                path: "README.md".into(),
            },
            status: ToolStatus::Success,
            content: "Read README.md".into(),
        };
        value.entries.extend([
            entry(
                &format!("{run}:0"),
                &run,
                EntryKind::User(format!("Review {i}")),
            ),
            entry(&format!("{run}:1"), &run, EntryKind::Tool(Box::new(tool))),
            entry(&format!("{run}:2"), &run, EntryKind::Assistant(reply)),
        ]);
    }
    value
}

fn list_fixture() -> (Vec<ProjectSummary>, Vec<SessionSummary>) {
    let projects: Vec<_> = (0..22)
        .map(|i| ProjectSummary {
            id: format!("p{i}"),
            name: format!("Project {i}"),
            path: format!("/p{i}"),
            is_git_repository: true,
            badge_color: None,
        })
        .collect();
    let mut sessions = Vec::new();
    for project in &projects {
        for i in 0..6 {
            let mut item = session(&format!("{}-{i}", project.id), &project.id, "Review", i);
            if i == 1 || i == 2 {
                item.delegated_from_id = Some(format!("{}-0", project.id));
            }
            sessions.push(item);
        }
    }
    (projects, sessions)
}

#[test]
#[ignore = "timing probe, run alone with --ignored --nocapture"]
fn profile_list() {
    let (projects, sessions) = list_fixture();
    let empty = HashSet::new();
    let build = || {
        SessionListLayout::build(LayoutInput {
            sessions: &sessions,
            open_projects: &projects,
            scratch_project_ids: &Default::default(),
            pins: &HashMap::new(),
            viewed_at: &HashMap::new(),
            quiet_session_ids: &empty,
            sort_mode: SessionSortMode::Recent,
            group_mode: SessionGroupMode::Project,
            chat_order: ChatOrder::Updated,
            filters: &SidebarFilters::default(),
            nesting: Some(Nesting {
                collapsed: &empty,
                unfolded: &empty,
            }),
            now: at(0),
        })
    };
    profile("list", sessions.len(), || (), |_| build());
    let layout = build();
    profile(
        "preview",
        sessions.len(),
        || (),
        |_| {
            for group in &layout.projects {
                black_box(crate::screens::sessions::layout::preview(
                    &group.rows,
                    None,
                    0,
                ));
            }
        },
    );
}

#[gpui::test]
#[ignore = "timing probe, run alone with --ignored --nocapture"]
fn profile_conversation(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (screen, cx) = open_screen(cx, &desk);
    screen.update(cx, |s, cx| {
        for count in [3, 50, 220] {
            let loaded = conversation(count);
            s.receive(loaded.clone(), cx);
            assert_eq!(s.rows.len(), count * 3 + 1);
            profile("rows", count, || (), |_| build_rows(&loaded, &[]));
            profile("shown", count, || (), |_| s.effective_shown(cx));
            profile("update", count, || loaded.clone(), |v| s.receive(v, cx));
            // A replay with a missing log keeps that run from the previous visit.
            let mut partial = loaded.clone();
            partial.history = History::Failed("missing log".into());
            partial.entries.drain(..3);
            profile(
                "merge",
                count,
                || partial.clone(),
                |v| loaded.keeping_loaded_turns(v),
            );
            profile(
                "partial_update",
                count,
                || partial.clone(),
                |v| s.receive(v, cx),
            );
            assert_eq!(s.streamed.entries, loaded.entries);
        }
    });
}

#[gpui::test]
fn render_reads_share_history_and_local_overlays_leave_it_intact(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (screen, cx) = open_screen(cx, &desk);
    screen.update(cx, |s, cx| {
        s.receive(conversation(3), cx);
        let saved = s.effective_shown(cx);
        assert!(Rc::ptr_eq(&saved, &s.streamed));
        s.pending = Some(PendingFollowUp::new("next", &s.streamed));
        assert_eq!(s.effective_shown(cx).entries.len(), 11);
        assert_eq!(s.streamed.entries.len(), 9);
        s.pending = None;
        let mut incoming = conversation(3);
        incoming.facts = running(true);
        s.receive(incoming, cx);
        let live = s.effective_shown(cx);
        assert_eq!(live.entries.len(), 10);
        assert_eq!(s.streamed.entries.len(), 9);
        assert!(live.is_running());
        assert!(!saved.is_running());
    });
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

// Six 437 pt strokes in the same directions as the simulator driver.
// Count CPU budget overruns, since the test platform has no display clock.
fn scroll(cx: &mut VisualTestContext, name: &str, direction: f32) {
    let mut us = Vec::new();
    let mut extra = Vec::new();
    for _ in 0..6 * 57 {
        let start = Instant::now();
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(209.), px(420.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(direction * 437. / 57.))),
            ..Default::default()
        });
        // GPUI's test mode already draws dirty windows on the input path.
        us.push(start.elapsed().as_micros());
        let refresh = Instant::now();
        draw(cx);
        extra.push(refresh.elapsed().as_micros());
    }
    us.sort_unstable();
    extra.sort_unstable();
    let p95 = (us.len() * 95).div_ceil(100) - 1;
    println!("forced_refresh={name} p95_us={}", extra[p95]);
    println!(
        "scroll={name} n={} p95_us={} over_60hz={}",
        us.len(),
        us[p95],
        us.iter().filter(|&&t| t * 60 > 1_000_000).count()
    );
}

#[gpui::test]
#[ignore = "headless GPUI trace, run with debug assertions and --nocapture"]
fn profile_interaction(cx: &mut TestAppContext) {
    use crate::screens::sessions::list::SessionListScreen;
    use crate::shell::{Navigator, Route, ScreenFactory};
    use gpui::{TouchEvent, TouchId, TouchPhase};

    let desk = Desk::new();
    let (projects, sessions) = list_fixture();
    cx.executor().allow_parking();
    cx.update(|cx| {
        crate::theme::Theme::install_for_tests(cx);
        fluid_ui::init(fluid_ui::Appearance::Light, true, cx);
    });
    let client = desk.client.clone();
    let launch = Instant::now();
    let (nav, cx) = cx.add_window_view(move |_, cx| {
        let shell = Shell {
            sheets: cx.new(|_| Sheets::new(None)),
            toasts: cx.new(|_| Toasts::default()),
        };
        let navigator = cx.entity().downgrade();
        let workspace = cx.new(|cx| {
            let mut w = Workspace::new(client.clone(), shell.clone(), cx);
            w.install_list_fixture(projects, sessions);
            w.set_navigator(navigator);
            w
        });
        cx.set_global(ActiveWorkspace(workspace.downgrade()));
        let root = cx.new(|cx| SessionListScreen::new(workspace, cx));
        let factory = ScreenFactory {
            has: Rc::new(|route, _| matches!(route, Route::Session { .. })),
            build: Rc::new(move |route, window, cx| {
                let Route::Session { id } = route else {
                    return None;
                };
                let context = SessionContext {
                    service: ConversationService::new(client.clone()),
                    shell: shell.clone(),
                    on_back: Rc::new(|_, _| {}),
                    panels: None,
                    system: None,
                };
                Some(
                    cx.new(|cx| SessionScreen::new(id.clone(), context, window, cx))
                        .into(),
                )
            }),
        };
        Navigator::new(root.into(), factory).with_motion_scale(Some(0.001))
    });
    cx.simulate_resize(gpui::size(px(402.), px(874.)));
    draw(cx);
    let row = cx.debug_bounds("session-p0-0").expect("first session");
    println!("workspace_to_list_us={}", launch.elapsed().as_micros());
    scroll(cx, "list", -1.);
    assert_ne!(cx.debug_bounds("session-p0-0"), Some(row));
    cx.simulate_event(gpui::ScrollEvent {
        position: gpui::point(px(209.), px(420.)),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(4000.))),
        ..Default::default()
    });
    draw(cx);
    let position = cx.debug_bounds("session-p0-0").unwrap().center();
    let touch = |phase| TouchEvent {
        id: TouchId(1),
        phase,
        position,
        predicted_position: None,
        force: None,
    };
    cx.simulate_event(touch(TouchPhase::Started));
    let tap = Instant::now();
    cx.simulate_event(touch(TouchPhase::Ended));
    draw(cx);
    let screen = nav.read_with(cx, |n, _| {
        n.top_view()
            .unwrap()
            .clone()
            .downcast::<SessionScreen>()
            .unwrap_or_else(|_| panic!("expected a conversation"))
    });
    let action = tap.elapsed();
    let task = json!({"task_id": "p0-0", "window": server_contract::TURN_PAGE_SIZE});
    desk.push(RUNS, task.clone(), patch("/task_runs", json!({"r1": {
        "id": "r1", "status": "running", "created_at": "2026-12-04T10:00:00Z", "container_ref": "/w"
    }})));
    desk.push(
        SESSIONS,
        task,
        patch(
            "/task_sessions",
            json!({"s1": {
                "id": "s1", "task_run_id": "r1", "prompt": "Review"
            }}),
        ),
    );
    let reply = "Review the changes to this document.\n\n".repeat(80);
    for suffix in ["first", "updated"] {
        let text = format!("{reply}{suffix}");
        let data = json!({"JsonPatch": [{"op": "replace", "path": "/entries", "value": [
            normalized(json!({"type": "assistant_message"}), &text),
        ]}]});
        let sent = Instant::now();
        desk.push(LOGS, json!({"id":"r1"}), data);
        loop {
            cx.run_until_parked();
            if screen.read_with(cx, |s, _| {
                s.rows.iter().any(|r| {
                    matches!(r, Row::Entry { entry, .. }
                    if entry.kind.assistant_content() == Some(text.as_str()))
                })
            }) {
                break;
            }
            assert!(sent.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        draw(cx);
        if suffix == "first" {
            let open = tap.elapsed();
            println!("tap_us={} open_us={}", action.as_micros(), open.as_micros());
            assert!(action <= Duration::from_millis(100));
            assert!(open <= Duration::from_millis(500));
        } else {
            println!("fake_update_us={}", sent.elapsed().as_micros());
        }
    }
    let before = screen.read_with(cx, |s, _| s.list.logical_scroll_top());
    scroll(cx, "conversation", 1.);
    screen.read_with(cx, |s, _| assert_ne!(before, s.list.logical_scroll_top()));
    desk.client.link().stop();
}
