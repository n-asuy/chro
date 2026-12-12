use std::rc::Rc;

use futures::StreamExt as _;
use ui_core::host::{
    FeedFrame, Handle, HostError, HostEvent, Method, Request, SESSION_ENDED_ROUTE, contract_tests,
};
use wasm_bindgen_test::wasm_bindgen_test;

use super::*;
use crate::WebRuntime;
use crate::events::EventHub;
use crate::test_support::{get, sleep, unique, within};

const TASKS_FEED: &str = "/streams/tasks";

fn transport() -> (WebTransport, Rc<EventHub>) {
    let events = Rc::new(EventHub::default());
    (WebTransport::new(events.clone()), events)
}

fn text(frame: FeedFrame) -> String {
    match frame {
        FeedFrame::Text(text) => text,
        FeedFrame::Binary(bytes) => panic!("expected a text frame, got {} bytes", bytes.len()),
    }
}

#[wasm_bindgen_test]
async fn every_method_validates_its_path_before_any_request() {
    let (transport, _) = transport();
    contract_tests::transport_rejects_non_relative_paths(&transport).await;
    for path in ["//x", "http://127.0.0.1/health", "/health#x"] {
        assert!(matches!(
            transport.request(get(path)).await,
            Err(HostError::InvalidInput(_))
        ));
    }
}

#[wasm_bindgen_test]
async fn requests_carry_the_session_cookie_and_return_every_status() {
    let (transport, events) = transport();
    let health = transport.request(get("/health")).await.expect("health");
    assert_eq!(
        health.status,
        200,
        "{:?}",
        String::from_utf8_lossy(&health.body)
    );

    let missing = transport
        .request(get("/no-such-bundle-file.txt"))
        .await
        .expect("a 404 is a response");
    assert_eq!(missing.status, 404);
    assert!(!events.session_ended());
}

#[wasm_bindgen_test]
async fn a_request_body_and_content_type_reach_the_server() {
    let (transport, _) = transport();
    let key = unique("host-web-transport");
    let body =
        serde_json::to_vec(&serde_json::json!({ key.clone(): "written by the browser" })).unwrap();
    let written = transport
        .request(Request {
            method: Method::Put,
            path_and_query: "/rpc/ui-state".into(),
            content_type: Some("application/json".into()),
            body,
        })
        .await
        .expect("put");
    assert_eq!(
        written.status,
        200,
        "{}",
        String::from_utf8_lossy(&written.body)
    );
    assert_eq!(written.content_type.as_deref(), Some("application/json"));

    let read = transport.request(get("/rpc/ui-state")).await.expect("get");
    let state: serde_json::Value = serde_json::from_slice(&read.body).unwrap();
    assert_eq!(state["ui_state"][&key], "written by the browser", "{state}");

    let cleared = serde_json::to_vec(&serde_json::json!({ key: null })).unwrap();
    let response = transport
        .request(Request {
            method: Method::Put,
            path_and_query: "/rpc/ui-state".into(),
            content_type: Some("application/json".into()),
            body: cleared,
        })
        .await
        .unwrap();
    assert_eq!(response.status, 200);
}

#[wasm_bindgen_test]
async fn assets_return_the_served_bytes() {
    let (transport, _) = transport();
    let stamp = transport.asset("/build.json".into()).await.expect("asset");
    assert_eq!(stamp.status, 200);
    let stamp: serde_json::Value = serde_json::from_slice(&stamp.body).unwrap();
    assert_eq!(stamp["protocol"], crate::WEB_PROTOCOL);
    let bundle = crate::read_bundle_stamp(&transport)
        .await
        .expect("the served bundle speaks this client's protocol");
    // The test driver assembles its bundle as version `host-web-tests`.
    assert_eq!(bundle.version, "host-web-tests");
}

#[wasm_bindgen_test]
fn the_product_version_is_the_bundle_s_version_without_a_tag_prefix() {
    let stamp = |version: &str| crate::BundleStamp {
        version: version.into(),
    };
    // A release bundle carries its tag; any other carries the product
    // version as the desktop app shows it.
    assert_eq!(stamp("v0.1.65").product_version(), "0.1.65");
    assert_eq!(stamp("0.1.65").product_version(), "0.1.65");
}

#[wasm_bindgen_test]
async fn the_server_snapshot_is_the_first_frame_even_when_read_late() {
    let (transport, _) = transport();
    let mut frames = transport
        .subscribe(TASKS_FEED.into())
        .await
        .expect("subscribe");
    // Frames that arrive before the first poll are kept, in order.
    sleep(300).await;
    let first = text(
        within(10_000, frames.next())
            .await
            .expect("a frame")
            .expect("not an error"),
    );
    let first: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert_eq!(first["type"], "json_patch", "{first}");
    let operations = first["payload"].as_array().expect("a patch payload");
    assert_eq!(operations[0]["op"], "replace", "{first}");
    assert_eq!(operations[0]["path"], "/tasks", "{first}");
}

#[wasm_bindgen_test]
async fn dropping_a_feed_closes_its_socket() {
    let (transport, _) = transport();
    let socket = transport.open(TASKS_FEED.into()).await.expect("open");
    let frames = Frames(socket.clone());
    assert_eq!(socket.ready_state(), WebSocket::OPEN);
    let browser_socket = socket.socket.clone();
    drop(frames);
    drop(socket);
    assert!(
        matches!(
            browser_socket.ready_state(),
            WebSocket::CLOSING | WebSocket::CLOSED
        ),
        "{}",
        browser_socket.ready_state()
    );
    assert!(
        browser_socket.onmessage().is_none(),
        "listeners are removed"
    );
    sleep(200).await;
    assert_eq!(browser_socket.ready_state(), WebSocket::CLOSED);
}

#[wasm_bindgen_test]
async fn dropping_a_socket_before_it_opens_abandons_the_upgrade() {
    let socket = Socket::connect(TASKS_FEED).expect("socket");
    let browser_socket = socket.socket.clone();
    assert_eq!(browser_socket.ready_state(), WebSocket::CONNECTING);
    drop(socket);
    assert!(matches!(
        browser_socket.ready_state(),
        WebSocket::CLOSING | WebSocket::CLOSED
    ));
    assert!(browser_socket.onopen().is_none(), "listeners are removed");
}

#[wasm_bindgen_test]
async fn connections_send_in_call_order_and_retire_their_handle_when_dropped() {
    let (transport, _) = transport();
    let (handle, frames) = transport.connect(TASKS_FEED.into()).await.expect("connect");
    for index in 0..3 {
        transport
            .send(handle, FeedFrame::Text(format!("frame {index}")))
            .await
            .expect("send");
    }
    transport
        .send(handle, FeedFrame::Binary(vec![1, 2, 3]))
        .await
        .expect("send binary");
    drop(frames);
    assert_eq!(
        transport.send(handle, FeedFrame::Text("late".into())).await,
        Err(HostError::Disconnected)
    );
    assert_eq!(
        transport
            .send(Handle(u64::MAX), FeedFrame::Text("never issued".into()))
            .await,
        Err(HostError::Disconnected)
    );

    let (second, _frames) = transport.connect(TASKS_FEED.into()).await.unwrap();
    assert!(second.0 > handle.0, "handles are never reused");
}

#[wasm_bindgen_test]
async fn a_send_past_the_buffer_limit_fails_and_ends_the_connection() {
    let (transport, _) = transport();
    let (handle, mut frames) = transport.connect(TASKS_FEED.into()).await.expect("connect");
    let mebibyte = vec![7_u8; 1024 * 1024];
    // Sends happen synchronously, so nothing drains between them: the
    // browser's buffer holds all of them when the limit is checked.
    let results = (0..9)
        .map(|_| transport.send(handle, FeedFrame::Binary(mebibyte.clone())))
        .collect::<Vec<_>>();
    let mut outcomes = Vec::new();
    for result in results {
        outcomes.push(result.await);
    }
    assert!(outcomes[..8].iter().all(Result::is_ok), "{outcomes:?}");
    assert_eq!(outcomes[8], Err(HostError::Disconnected));
    assert_eq!(
        transport
            .send(handle, FeedFrame::Text("after".into()))
            .await,
        Err(HostError::Disconnected)
    );
    let mut ended_with = None;
    while let Some(item) = within(10_000, frames.next()).await {
        if let Err(error) = item {
            ended_with = Some(error);
        }
    }
    assert_eq!(ended_with, Some(HostError::Disconnected));

    let (single, _frames) = transport.connect(TASKS_FEED.into()).await.unwrap();
    assert_eq!(
        transport
            .send(
                single,
                FeedFrame::Binary(vec![0; SEND_BUFFER_LIMIT as usize + 1])
            )
            .await,
        Err(HostError::Disconnected),
        "a frame larger than the whole buffer is refused"
    );
}

#[wasm_bindgen_test]
async fn an_upgrade_the_server_refuses_reports_its_status() {
    let (transport, events) = transport();
    let refused = transport
        .subscribe("/streams/tasks/not-a-task/runs".into())
        .await
        .map(drop);
    assert!(
        matches!(refused, Err(HostError::Io(ref message)) if message.contains("HTTP 4")),
        "{refused:?}"
    );
    assert!(!events.session_ended());
}

#[wasm_bindgen_test]
async fn feedback_never_carries_the_session_cookie_and_never_ends_the_session() {
    let events = Rc::new(EventHub::default());
    let origin = crate::js::window().unwrap().location().origin().unwrap();
    // A backend path that requires the session: without the cookie it is 401.
    let transport =
        WebTransport::with_feedback_endpoint(events.clone(), format!("{origin}/rpc/ui-state"));
    let response = transport
        .submit_feedback(serde_json::json!({ "message": "from the browser test" }))
        .await
        .expect("feedback response");
    assert_eq!(response.status, 401);
    assert!(!events.session_ended(), "feedback is not a backend request");
}

#[wasm_bindgen_test]
async fn feedback_reports_an_unreachable_endpoint() {
    let events = Rc::new(EventHub::default());
    let transport =
        WebTransport::with_feedback_endpoint(events, "http://127.0.0.1:9/feedback".into());
    let result = transport
        .submit_feedback(serde_json::json!({"message":"hello"}))
        .await;
    assert!(matches!(result, Err(HostError::Io(_))), "{result:?}");
}

// The driver runs these two after it has ended the page's browser session
// (`run_in_browser.mjs` evicts it from the server); with a live session they
// would fail, so the default run skips them.

#[wasm_bindgen_test]
#[ignore = "run by the test driver after it ends the browser session"]
async fn session_ended_a_401_response_publishes_the_session_ended_route() {
    let transport = WebTransport::new(Rc::default());
    let runtime = WebRuntime::new(transport.clone());
    let mut events = ui_core::host::Runtime::events(&runtime);
    assert!(matches!(
        events.next().await,
        Some(Ok(HostEvent::BackendStatus { .. }))
    ));
    let response = transport.request(get("/health")).await.expect("response");
    assert_eq!(response.status, 401);
    assert_eq!(
        within(5_000, events.next()).await,
        Some(Ok(HostEvent::Route(SESSION_ENDED_ROUTE.into())))
    );
    // Published once, however many requests are refused.
    let again = transport.request(get("/health")).await.unwrap();
    assert_eq!(again.status, 401);
    assert!(futures::FutureExt::now_or_never(events.next()).is_none());
}

#[wasm_bindgen_test]
#[ignore = "run by the test driver after it ends the browser session"]
async fn session_ended_a_refused_upgrade_is_denied_and_ends_the_session() {
    let (transport, events) = transport();
    let subscribed = transport.subscribe(TASKS_FEED.into()).await.map(drop);
    assert_eq!(subscribed, Err(HostError::Denied));
    let connected = transport.connect(TASKS_FEED.into()).await.map(drop);
    assert_eq!(connected, Err(HostError::Denied));
    assert!(events.session_ended());
}
