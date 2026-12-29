use super::*;
use serde_json::json;

#[test]
fn only_literal_loopback_origins_and_absolute_paths() {
    for bad in [
        "file:///tmp/file",
        "chrome://settings/",
        "http://[::1]:5173/",
        "http://localhost:80/",
        "http://localhost:6768/",
        "http://localhost:5173@outside/",
        "http://localhost:5173.evil/",
        "http://127.1:5173/",
        "http://localhost:5173\\@outside/",
        "//outside",
        "/a/..//outside",
        "https://localhost:5173",
        ":05173/",
        "localhost:5173",
        "http://localhost:5173\n/",
        "http://127.0.0.1:3001/",
    ] {
        assert!(navigation(5173, bad, &[5173, 3000]).is_err(), "{bad:?}");
    }
    for (input, expected) in [
        ("/a?x=1", "http://localhost:5173/a?x=1"),
        (":3000/path", "http://localhost:3000/path"),
        ("http://localhost:3000/", "http://localhost:3000/"),
        ("http://127.0.0.1:5173/path", "http://127.0.0.1:5173/path"),
    ] {
        assert_eq!(
            navigation(5173, input, &[5173, 3000]).unwrap().as_str(),
            expected
        );
    }
}

#[test]
fn open_defaults_and_viewport_limits() {
    let Action::Open { path, viewport, .. } =
        serde_json::from_value(json!({"action":"open","port":5173})).unwrap()
    else {
        panic!()
    };
    assert_eq!(path, "/");
    assert_eq!(viewport.metrics(), (390, 720, 2.0, true));
    for (mode, w, h, expected) in [
        ("mobile", 10, 2000, (320, 1600, 2.0, true)),
        ("mobile", 1300, 0, (1024, 320, 2.0, true)),
        ("desktop", 0, 900, (1280, 1600, 1.25, false)),
        ("desktop", 1920, 200, (1280, 720, 1.25, false)),
        ("desktop", 1000, 800, (1280, 1024, 1.25, false)),
    ] {
        let Action::ViewMode { viewport } = serde_json::from_value(
            json!({"action":"view_mode","view_mode":mode,"viewport_width":w,"viewport_height":h}),
        )
        .unwrap() else {
            panic!()
        };
        assert_eq!(viewport.metrics(), expected);
    }
}

use crate::mobile::{
    dispatch::{admit, device_router},
    link::DeviceGrant,
};
use axum::{
    body::{to_bytes, Body},
    http::Request,
    Router,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use futures::{SinkExt, StreamExt};
use tokio::net::TcpListener;
use tokio_tungstenite::{accept_async, tungstenite::Message};
use tower::ServiceExt;

fn jpeg(width: u32) -> String {
    let mut bytes = vec![];
    image::codecs::jpeg::JpegEncoder::new(&mut bytes)
        .encode(
            &vec![42; width as usize * 3],
            width,
            1,
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    STANDARD.encode(bytes)
}

#[tokio::test]
async fn frames_are_bounded_and_never_replayed_after_close() {
    let frames = frames::Frames::default();
    assert!(!frames.publish(&jpeg(1601)));
    assert!(!frames.publish(&STANDARD.encode(vec![0; 2 * 1024 * 1024 + 1])));
    assert!(!frames.publish("/9g="));
    assert!(frames.publish(&jpeg(1600)));
    assert_eq!(frames.next(false).await.status(), 200);
    assert!(frames.publish(&jpeg(1600)));
    assert_eq!(frames.seq(), 1);
    let (response, ()) = tokio::join!(frames.next(false), async {
        tokio::task::yield_now().await;
        frames.close()
    });
    assert_eq!(response.status(), 204);
}

struct Phone {
    router: Router,
    id: Uuid,
}
impl Phone {
    async fn request(&self, query: &str, action: Option<Value>) -> Response {
        let mut builder = Request::builder().uri(format!("/rpc/localhost-preview{query}"));
        let body = if let Some(value) = action {
            builder = builder
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        } else {
            Body::empty()
        };
        let mut request = builder.body(body).unwrap();
        admit(
            &mut request,
            &DeviceGrant {
                device_id: self.id,
                token: String::new(),
                revision: 1,
                is_ticket: false,
                scopes: vec![],
            },
        );
        self.router.clone().oneshot(request).await.unwrap()
    }
    async fn post(&self, action: Value) -> Value {
        let response = self.request("", Some(action.clone())).await;
        assert_eq!(response.status(), 200, "{action}");
        serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap()).unwrap()
    }
}

// Use a real websocket so request correlation and screencast events race in
// the same way as Chrome. Each connection owns a separate navigation history.
async fn mock_cdp(log: Arc<Mutex<Vec<Value>>>) -> browser::CdpClient {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let stream = listener.accept().await.unwrap().0;
        stream.set_nodelay(true).unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        let mut history: Vec<Value> = vec![];
        let mut index = 0usize;
        while let Some(Ok(Message::Text(message))) = socket.next().await {
            let req: Value = serde_json::from_str(&message).unwrap();
            log.lock().unwrap().push(req.clone());
            let method = req["method"].as_str().unwrap();
            let params = &req["params"];
            let mut events = vec![];
            let result = match method {
                "Target.getTargets" => {
                    json!({"targetInfos":[{"targetId":"page","type":"page","url":"about:blank"}]})
                }
                "Target.createTarget" => json!({"targetId":"page"}),
                "Target.attachToTarget" => json!({"sessionId":"session"}),
                "Target.getTargetInfo" => {
                    json!({"targetInfo":{"targetId":"page","url":history[index]["url"],"title":"Dashboard"}})
                }
                "Page.getNavigationHistory" => json!({"currentIndex":index,"entries":history}),
                "Page.navigate" | "Page.navigateToHistoryEntry" | "Page.reload" => {
                    if method == "Page.navigate" {
                        index = history.len();
                        history.push(json!({"id":index,"url":params["url"]}));
                    } else if method == "Page.navigateToHistoryEntry" {
                        index = params["entryId"].as_u64().unwrap() as usize;
                    }
                    events.push(("Page.loadEventFired", json!({})));
                    json!({})
                }
                "Page.startScreencast" => {
                    events.push((
                        "Page.screencastFrame",
                        json!({"data":jpeg(5),"sessionId":9}),
                    ));
                    for url in [
                        "file:///tmp/file",
                        "http://outside:5173/",
                        "http://localhost:6768/",
                        "http://localhost:5173/api",
                    ] {
                        events.push((
                            "Fetch.requestPaused",
                            json!({"requestId":url,"request":{"url":url}}),
                        ));
                    }
                    json!({})
                }
                "Page.captureScreenshot" => json!({"data":jpeg(10+index as u32)}),
                _ => json!({}),
            };
            for (name, params) in events {
                socket
                    .send(Message::Text(
                        json!({"method":name,"sessionId":"session","params":params}).to_string(),
                    ))
                    .await
                    .unwrap();
            }
            socket
                .send(Message::Text(
                    json!({"id":req["id"],"result":result}).to_string(),
                ))
                .await
                .unwrap();
        }
    });
    browser::CdpClient::connect(&format!("ws://{addr}"))
        .await
        .unwrap()
}

#[tokio::test]
async fn device_controls_frames_and_idle_reaping() {
    let app = crate::test_support::app().await;
    let previews = &app.state.previews;
    previews.ports.seed(5173).await;
    let log = Arc::default();
    let cdp = mock_cdp(Arc::clone(&log)).await;
    *previews.mock.lock().unwrap() = Some(cdp);
    let phone = Phone {
        router: device_router(app.state.clone()),
        id: Uuid::new_v4(),
    };
    let other = Phone {
        router: phone.router.clone(),
        id: Uuid::new_v4(),
    };
    let opened = phone.post(json!({"action":"open","port":5173})).await;
    assert_eq!(opened["view_mode"], "mobile");
    assert_eq!(opened["viewport_width"], 390);
    assert_eq!(opened["can_go_back"], false);
    assert_eq!(opened["title"], "Dashboard");
    assert!(opened["seq"].as_u64().unwrap() > 0);
    assert_eq!(other.request("?frame=1", None).await.status(), 204);
    let frame = phone.request("?frame=1", None).await;
    assert_eq!(frame.headers()[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(frame.headers()[header::CACHE_CONTROL], "no-store");
    assert!(to_bytes(frame.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap()
        .starts_with(&[255, 216]));
    for action in [
        json!({"action":"tap","nx":0.5,"ny":0.25}),
        json!({"action":"wheel","nx":0.5,"ny":0.5,"dx":0,"dy":240}),
        json!({"action":"type","text":"hello","submit":true}),
        json!({"action":"key","key":"Space"}),
        json!({"action":"view_mode","view_mode":"desktop","viewport_width":800,"viewport_height":600}),
    ] {
        phone.post(action).await;
    }
    for action in [
        json!({"action":"tap","nx":1.1,"ny":0}),
        json!({"action":"navigate","input":"file:///tmp/file"}),
    ] {
        assert_eq!(phone.request("", Some(action)).await.status(), 400);
    }
    let nav = phone
        .post(json!({"action":"navigate","input":"/dashboard"}))
        .await;
    assert_eq!(nav["view_mode"], "desktop");
    assert_eq!(nav["can_go_back"], true);
    assert_eq!(nav["url"], "http://localhost:5173/dashboard");
    assert_eq!(
        phone.post(json!({"action":"back"})).await["can_go_forward"],
        true
    );
    assert_eq!(
        phone.post(json!({"action":"forward"})).await["can_go_forward"],
        false
    );
    phone.post(json!({"action":"reload"})).await;
    let get = phone.request("", None).await;
    let state: Value =
        serde_json::from_slice(&to_bytes(get.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(state["session"]["url"], nav["url"]);
    assert_eq!(phone.request("?frame=1", None).await.status(), 200);
    assert_eq!(phone.request("?frame=1", None).await.status(), 202);
    assert_eq!(phone.request("?frame=1&force=1", None).await.status(), 200);
    let slot = previews.slot(phone.id);
    let path = slot
        .lock()
        .await
        .as_ref()
        .unwrap()
        ._profile
        .path()
        .to_path_buf();
    assert!(path.is_dir());
    expire(Arc::downgrade(&slot), Duration::from_millis(10)).await;
    assert!(!path.exists());
    assert_eq!(phone.request("?frame=1", None).await.status(), 204);
    let log = log.lock().unwrap();
    let calls = |method: &str| {
        log.iter()
            .filter(|v| v["method"] == method)
            .map(|v| v["params"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        calls("Page.startScreencast"),
        [json!({"format":"jpeg","quality":78,"maxWidth":1280,"maxHeight":1600})]
    );
    assert_eq!(calls("Page.screencastFrameAck"), [json!({"sessionId":9})]);
    assert_eq!(calls("Fetch.failRequest").len(), 3);
    assert_eq!(
        calls("Fetch.continueRequest")[0]["requestId"],
        "http://localhost:5173/api"
    );
    // Only open, view mode, navigate, back, forward and reload capture
    // synchronously. Input must not race a form redirect with a capture.
    assert_eq!(calls("Page.captureScreenshot").len(), 6);
    assert_eq!(
        calls("Emulation.setTouchEmulationEnabled"),
        [json!({"enabled":true}), json!({"enabled":false})]
    );
    assert_eq!(
        calls("Emulation.setDeviceMetricsOverride")[1],
        json!({"width":1280,"height":960,"deviceScaleFactor":1.25,"mobile":false})
    );
    let mouse = calls("Input.dispatchMouseEvent");
    assert_eq!(mouse[0]["x"], 195.0);
    assert_eq!(mouse[0]["y"], 180.0);
    assert_eq!(mouse[1]["type"], "mouseReleased");
    assert_eq!(mouse[2]["type"], "mouseWheel");
    assert_eq!(mouse[2]["deltaY"], 240.0);
    assert_eq!(calls("Input.insertText")[0]["text"], "hello");
    assert_eq!(calls("Input.dispatchKeyEvent")[0]["key"], "Enter");
    assert_eq!(calls("Input.dispatchKeyEvent")[2]["code"], "Space");
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires Chromium inside an isolated Linux container"]
async fn real_preview_cookie_post_and_input() {
    use axum::{
        http::HeaderMap,
        response::Html,
        routing::{get, post},
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let site = Router::new()
        .route(
            "/",
            get(|| async {
                (
                    [(header::SET_COOKIE, "preview=ok; HttpOnly; Path=/")],
                    Html(
                        r#"<!doctype html>
<meta name="viewport" content="width=device-width,initial-scale=1">
<body style="height:4000px;margin:0"><input style="height:160px;width:100%">
<script>
document.querySelector('input').oninput = async event => {
  const res = await fetch('/api',{method:'POST',body:event.target.value});
  document.title = await res.text();
};
window.onscroll = () => document.title = 'scrolled';
</script>"#,
                    ),
                )
            }),
        )
        .route(
            "/api",
            post(|headers: HeaderMap, text: String| async move {
                if headers
                    .get(header::COOKIE)
                    .is_some_and(|v| v == "preview=ok")
                {
                    text
                } else {
                    "no cookie".into()
                }
            }),
        )
        .route(
            "/next",
            get(|headers: HeaderMap| async move {
                if headers.contains_key(header::COOKIE) {
                    Html("<title>retained</title>")
                } else {
                    Html("<title>lost</title>")
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, site).await.unwrap() });
    let app = crate::test_support::app().await;
    app.state.previews.ports.seed(port).await;
    let phone = Phone {
        router: device_router(app.state.clone()),
        id: Uuid::new_v4(),
    };
    let opened = phone.post(json!({"action":"open","port":port})).await;
    assert_eq!(opened["can_go_back"], false);
    let frame = phone.request("?frame=1", None).await;
    let bytes = to_bytes(frame.into_body(), 2 * 1024 * 1024).await.unwrap();
    assert!(bytes.starts_with(&[255, 216]));
    phone.post(json!({"action":"tap","nx":0.5,"ny":0.1})).await;
    phone.post(json!({"action":"type","text":"hello"})).await;
    let wait_title = |title: &'static str| {
        let phone = &phone;
        async move {
            for _ in 0..30 {
                let get = phone.request("", None).await;
                let state: Value =
                    serde_json::from_slice(&to_bytes(get.into_body(), 65536).await.unwrap())
                        .unwrap();
                if state["session"]["title"] == title {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("missing page title {title}");
        }
    };
    wait_title("hello").await;
    phone
        .post(json!({"action":"wheel","nx":0.5,"ny":0.5,"dx":0,"dy":240}))
        .await;
    wait_title("scrolled").await;
    let desktop = phone
        .post(json!({"action":"view_mode","view_mode":"desktop"}))
        .await;
    assert_eq!(desktop["view_mode"], "desktop");
    app.state.previews.ports.seed(port).await;
    let next = phone
        .post(json!({"action":"navigate","input":"/next"}))
        .await;
    assert_eq!(next["title"], "retained");
    assert_eq!(next["can_go_back"], true);
    let path = app
        .state
        .previews
        .slot(phone.id)
        .lock()
        .await
        .as_ref()
        .unwrap()
        ._profile
        .path()
        .to_path_buf();
    assert_eq!(phone.post(json!({"action":"close"})).await["closed"], true);
    assert!(!path.exists());
    assert!(browser::debug_ports().is_empty());
    server.abort();
}
