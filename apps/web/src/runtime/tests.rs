use futures::StreamExt as _;
use ui_core::host::{
    AttentionStatus, BACKEND_READY, HostError, HostEvent, HostStream, Lifecycle, Notification,
    SESSION_ENDED_ROUTE, WindowStatus, contract_tests,
};
use wasm_bindgen_test::wasm_bindgen_test;

use super::*;
use crate::test_support::{sleep, within};

fn runtime() -> WebRuntime {
    WebRuntime::new(WebTransport::new(Rc::default()))
}

/// The view's subscription, past its first event: the backend's status,
/// ready because this page's server is the backend.
async fn subscribe(runtime: &WebRuntime) -> HostStream<HostEvent> {
    let mut events = runtime.events();
    assert_eq!(
        within(5_000, events.next()).await,
        Some(Ok(HostEvent::BackendStatus {
            phase: BACKEND_READY.into(),
            message: None,
        }))
    );
    events
}

#[wasm_bindgen_test]
async fn capabilities_and_subscribers_follow_the_host_contract() {
    contract_tests::runtime_respects_capabilities(&runtime()).await;
    contract_tests::runtime_events_allow_one_subscriber(&runtime()).await;
}

#[wasm_bindgen_test]
async fn a_fragment_change_is_a_route_event() {
    let runtime = runtime();
    let mut events = subscribe(&runtime).await;
    let location = web_sys::window().unwrap().location();
    location.set_hash("/projects/p1/session/s1").unwrap();
    assert_eq!(
        within(5_000, events.next()).await,
        Some(Ok(HostEvent::Route("/projects/p1/session/s1".into())))
    );
    location.set_hash("").unwrap();
    assert_eq!(
        within(5_000, events.next()).await,
        Some(Ok(HostEvent::Route("/".into())))
    );
}

#[wasm_bindgen_test]
async fn a_dropped_subscription_removes_its_listeners() {
    let runtime = runtime();
    drop(runtime.events());
    let location = web_sys::window().unwrap().location();
    location.set_hash("/unobserved").unwrap();
    sleep(50).await;
    let mut events = subscribe(&runtime).await;
    location.set_hash("").unwrap();
    // Only the change after subscribing arrives.
    assert_eq!(
        within(5_000, events.next()).await,
        Some(Ok(HostEvent::Route("/".into())))
    );
}

#[wasm_bindgen_test]
async fn an_unchanged_environment_publishes_nothing_on_focus() {
    let runtime = runtime();
    let mut events = subscribe(&runtime).await;
    web_sys::window()
        .unwrap()
        .dispatch_event(&web_sys::Event::new("focus").unwrap())
        .unwrap();
    assert!(futures::FutureExt::now_or_never(events.next()).is_none());
}

#[wasm_bindgen_test]
async fn a_session_that_ended_before_subscribing_is_reported_on_subscribe() {
    let runtime = runtime();
    runtime.event_hub().end_session();
    let mut events = subscribe(&runtime).await;
    assert_eq!(
        within(5_000, events.next()).await,
        Some(Ok(HostEvent::Route(SESSION_ENDED_ROUTE.into())))
    );
}

#[wasm_bindgen_test]
async fn a_notification_click_routes_to_its_target() {
    let runtime = runtime();
    let mut events = subscribe(&runtime).await;
    runtime
        .notify(Notification {
            key: "task-1".into(),
            title: "Approval needed".into(),
            body: "Session one waits for you".into(),
            route: "/projects/p1/session/s1".into(),
            sound: false,
        })
        .await
        .expect("the driver granted notifications");
    let shown = runtime.shown("task-1").expect("shown");
    assert_eq!(shown.title(), "Approval needed");
    assert_eq!(shown.body().as_deref(), Some("Session one waits for you"));
    assert_eq!(shown.tag().as_deref(), Some("task-1"));
    assert_eq!(shown.silent(), Some(true));
    shown
        .dispatch_event(&web_sys::Event::new("click").unwrap())
        .unwrap();
    assert_eq!(
        within(5_000, events.next()).await,
        Some(Ok(HostEvent::Route("/projects/p1/session/s1".into())))
    );
}

fn open_window(route: &str, reuse_current: bool) -> Lifecycle {
    Lifecycle::OpenWindow {
        workspace: "/work/project".into(),
        route: route.into(),
        reuse_current,
    }
}

#[wasm_bindgen_test]
async fn windows_are_tabs_of_this_client() {
    let runtime = runtime();
    let mut events = subscribe(&runtime).await;
    // The driver disables the pop-up blocker.
    assert_eq!(
        runtime.lifecycle(open_window("/projects/p1", false)).await,
        Ok(())
    );
    assert!(matches!(
        runtime
            .lifecycle(open_window("https://example.com/", false))
            .await,
        Err(HostError::InvalidInput(_))
    ));
    // A tab that shows no workspace is reused: the route lands here.
    assert_eq!(
        runtime.lifecycle(open_window("/projects/p2", true)).await,
        Ok(())
    );
    assert_eq!(
        within(5_000, events.next()).await,
        Some(Ok(HostEvent::Route("/projects/p2".into())))
    );
    // Once it shows one, a reusing open goes to a new tab instead.
    runtime
        .lifecycle(Lifecycle::SetWindowWorkspace {
            workspace: Some("/work/project".into()),
        })
        .await
        .unwrap();
    assert_eq!(
        runtime.lifecycle(open_window("/projects/p3", true)).await,
        Ok(())
    );
    sleep(100).await;
    assert!(futures::FutureExt::now_or_never(events.next()).is_none());
    // The main window is this tab; the same route is reported again.
    assert_eq!(
        runtime
            .lifecycle(Lifecycle::ShowInMainWindow {
                route: "/projects/p2".into(),
            })
            .await,
        Ok(())
    );
    assert_eq!(
        within(5_000, events.next()).await,
        Some(Ok(HostEvent::Route("/projects/p2".into())))
    );
    web_sys::window().unwrap().location().set_hash("").unwrap();
    assert_eq!(
        runtime.lifecycle(Lifecycle::CloseWindow).await,
        Err(HostError::Unsupported),
        "a tab the user opened stays open"
    );
}

#[wasm_bindgen_test]
async fn locale_and_diagnostics_reach_the_page() {
    let runtime = runtime();
    runtime
        .lifecycle(Lifecycle::SetLocale {
            language: "ja".into(),
        })
        .await
        .unwrap();
    let root = crate::js::document().unwrap().document_element().unwrap();
    assert_eq!(root.get_attribute("lang").as_deref(), Some("ja"));
    root.remove_attribute("lang").unwrap();
    assert_eq!(runtime.lifecycle(Lifecycle::PanicHandled).await, Ok(()));
    assert_eq!(
        runtime
            .lifecycle(Lifecycle::ExportDiagnostics {
                runtime_summary: r#"{"surfaces":{"pane_count":2}}"#.into(),
            })
            .await,
        Ok(()),
        "handed to the browser's downloads"
    );
    let report = diagnostics_report(r#"{"surfaces":{"pane_count":2}}"#);
    let report: serde_json::Value = serde_json::from_str(&report).unwrap();
    assert_eq!(report["surfaces"]["pane_count"], 2);
    assert_eq!(report["host"]["platform"], "web");
}

#[wasm_bindgen_test]
async fn what_a_page_does_not_own_is_unsupported() {
    let runtime = runtime();
    for action in [
        Lifecycle::RestartBackend,
        Lifecycle::ResumeBackend,
        Lifecycle::RevealLogs,
        Lifecycle::SetEdgeWindow { enabled: true },
        Lifecycle::DownloadUpdate,
        Lifecycle::Quit,
    ] {
        assert_eq!(
            runtime.lifecycle(action.clone()).await,
            Err(HostError::Unsupported),
            "{action:?}"
        );
    }
}

#[wasm_bindgen_test]
async fn developer_events_go_to_the_server_in_batches() {
    let runtime = runtime();
    runtime.developer_event("ui.route", serde_json::json!({ "route": "/" }));
    runtime.developer_event("ui.key", serde_json::json!({ "key": "a" }));
    assert_eq!(runtime.developer_events.pending.borrow().len(), 2);
    within(DEVELOPER_EVENT_BATCH_MILLISECONDS + 3_000, async {
        while !runtime.developer_events.pending.borrow().is_empty() {
            sleep(100).await;
        }
    })
    .await;
    for index in 0..MAX_PENDING_DEVELOPER_EVENTS + 5 {
        runtime.developer_event("ui.click", serde_json::json!({ "index": index }));
    }
    let pending = runtime.developer_events.pending.borrow();
    assert_eq!(pending.len(), MAX_PENDING_DEVELOPER_EVENTS);
    assert_eq!(pending[0]["props"]["index"], 5, "the oldest go first");
}

#[wasm_bindgen_test]
fn window_status_is_accepted() {
    let runtime = runtime();
    for task_count in [3, 0] {
        assert_eq!(
            runtime.window_status(WindowStatus {
                task_count,
                attention: AttentionStatus::Waiting,
            }),
            Ok(())
        );
    }
}

/// Shared UI's tree, as its accessibility snapshot builds it: a window with
/// one button, bounds in logical px.
fn tree_with_a_button(label: &str) -> accesskit::TreeUpdate {
    use accesskit::{Action, Node, NodeId, Rect, Role, Tree, TreeId, TreeUpdate};
    let mut root = Node::new(Role::Window);
    root.set_label("Chro");
    root.set_bounds(Rect::new(0.0, 0.0, 800.0, 600.0));
    root.set_children(vec![NodeId(2)]);
    let mut button = Node::new(Role::Button);
    button.set_label(label);
    button.set_bounds(Rect::new(10.0, 20.0, 110.0, 60.0));
    button.add_action(Action::Click);
    TreeUpdate {
        nodes: vec![(NodeId(1), root), (NodeId(2), button)],
        tree: Some(Tree::new(NodeId(1))),
        tree_id: TreeId::ROOT,
        focus: NodeId(1),
    }
}

#[wasm_bindgen_test]
async fn the_accessibility_tree_is_in_the_page_and_its_actions_come_back() {
    let (mut app, window, _) = crate::test_support::gpui_window().await;
    let runtime = runtime();
    let mut events = subscribe(&runtime).await;
    // A tree sent before the window is attached waits for it.
    assert_eq!(
        runtime.accessibility_update(tree_with_a_button("Send")),
        Ok(())
    );
    gpui::AppContext::update_window(&mut app, window.into(), |_, window, cx| {
        runtime.attach_window(window, cx)
    })
    .unwrap();
    let document = crate::js::document().unwrap();
    // A page cannot tell whether a screen reader runs; the reader turns
    // the mirror on through its button, as this does.
    let enable: web_sys::HtmlElement = within(10_000, async {
        loop {
            if let Some(button) = document
                .query_selector("[data-gpui-accessibility] button")
                .unwrap()
            {
                return button.unchecked_into();
            }
            sleep(50).await;
        }
    })
    .await;
    enable.click();
    let node: web_sys::HtmlElement = within(10_000, async {
        loop {
            if let Some(node) = document.get_element_by_id("gpui-a11y-2") {
                return node.unchecked_into();
            }
            sleep(50).await;
        }
    })
    .await;
    assert_eq!(node.get_attribute("role").as_deref(), Some("button"));
    assert_eq!(node.get_attribute("aria-label").as_deref(), Some("Send"));
    // Placed where shared UI said, in CSS px of the window.
    let canvas = document
        .query_selector("canvas")
        .unwrap()
        .expect("GPUI's canvas")
        .get_bounding_client_rect();
    let placed = node.get_bounding_client_rect();
    assert!(
        (placed.left() - canvas.left() - 10.0).abs() < 1.0,
        "{}",
        placed.left()
    );
    assert!((placed.width() - 100.0).abs() < 1.0, "{}", placed.width());

    node.click();
    let action = within(5_000, async {
        loop {
            match events.next().await {
                Some(Ok(HostEvent::AccessibilityAction(request))) => return request,
                Some(Ok(_)) => continue,
                other => panic!("the event stream ended: {other:?}"),
            }
        }
    })
    .await;
    assert_eq!(action.action, accesskit::Action::Click);
    assert_eq!(action.target_node, accesskit::NodeId(2));

    // A later tree replaces it.
    runtime
        .accessibility_update(tree_with_a_button("Stop"))
        .unwrap();
    within(5_000, async {
        while node.get_attribute("aria-label").as_deref() != Some("Stop") {
            sleep(50).await;
        }
    })
    .await;
    gpui::AppContext::update_window(&mut app, window.into(), |_, window, _| {
        window.stop_publishing_accessibility_tree()
    })
    .unwrap();
}
