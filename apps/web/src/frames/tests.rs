use std::rc::Rc;

use futures::StreamExt as _;
use futures::channel::mpsc;
use ui_core::host::{HostError, Method, Request, SurfaceEvent, SurfaceKind, SurfaceSpec};
use wasm_bindgen_test::wasm_bindgen_test;

use super::*;
use crate::WebTransport;
use crate::events::EventHub;
use crate::test_support::{fixture, get, sleep, within};

fn spec(kind: SurfaceKind, resource: impl Into<String>) -> SurfaceSpec {
    SurfaceSpec {
        kind,
        resource: resource.into(),
        init_script: None,
        scale: 1.0,
        rotation_degrees: 0,
    }
}

fn transport() -> WebTransport {
    WebTransport::new(Rc::new(EventHub::default()))
}

type Events = mpsc::UnboundedReceiver<Result<SurfaceEvent, HostError>>;

/// A frame placed on the test page, as GPUI's native view places it in the
/// app.
struct Placed {
    frame: ChildFrame,
    events: Events,
    /// Events received while waiting for another one, in order.
    backlog: Vec<SurfaceEvent>,
}

async fn place(spec: SurfaceSpec) -> Placed {
    let plan = plan(&spec, &transport()).await.expect("plan");
    let (sender, events) = mpsc::unbounded();
    let frame = ChildFrame::new(plan, sender).expect("frame");
    let element = frame.element().clone();
    let _ = element.set_attribute("style", "border:0;width:800px;height:600px");
    crate::js::document()
        .unwrap()
        .body()
        .unwrap()
        .append_child(&element)
        .unwrap();
    Placed {
        frame,
        events,
        backlog: Vec::new(),
    }
}

impl Drop for Placed {
    fn drop(&mut self) {
        self.frame.element().remove();
    }
}

impl Placed {
    /// The first event `matches` accepts, within `milliseconds`. Events it
    /// passes over stay for later waits: a frame's messages and its load
    /// event arrive in either order.
    async fn wait_for(
        &mut self,
        milliseconds: i32,
        mut matches: impl FnMut(&SurfaceEvent) -> bool,
    ) -> SurfaceEvent {
        if let Some(index) = self.backlog.iter().position(&mut matches) {
            return self.backlog.remove(index);
        }
        within(milliseconds, async {
            loop {
                let event = self
                    .events
                    .next()
                    .await
                    .expect("the stream is open")
                    .expect("not an error");
                if matches(&event) {
                    return event;
                }
                self.backlog.push(event);
            }
        })
        .await
    }

    /// The next content message whose JSON `type` is `kind`.
    async fn message(&mut self, kind: &str) -> serde_json::Value {
        let event = self
            .wait_for(20_000, |event| {
                matches!(event, SurfaceEvent::Message(body)
                    if serde_json::from_str::<serde_json::Value>(body)
                        .is_ok_and(|value| value["type"] == kind))
            })
            .await;
        let SurfaceEvent::Message(body) = event else {
            unreachable!()
        };
        serde_json::from_str(&body).unwrap()
    }

    fn document(&self) -> web_sys::Document {
        self.frame
            .element()
            .content_document()
            .expect("a same-origin document")
    }
}

#[wasm_bindgen_test]
async fn an_edited_code_file_saves_back_through_the_backend() {
    let fixture = fixture().await;
    let project = fixture["project_id"].as_str().unwrap().to_owned();
    let transport = transport();
    let read = |transport: &WebTransport| {
        transport.request(get(&format!(
            "/rpc/projects/{project}/file?relative_path=notes.txt"
        )))
    };
    let file: serde_json::Value =
        serde_json::from_slice(&read(&transport).await.unwrap().body).unwrap();
    let original = file["file"]["content"].as_str().unwrap().to_owned();
    assert_eq!(original, "first line\n");
    let config = serde_json::json!({ "content": original, "filePath": "notes.txt" });

    let mut editor = place(spec(SurfaceKind::Editor, config.to_string())).await;
    editor
        .wait_for(20_000, |event| *event == SurfaceEvent::Ready)
        .await;
    editor.message("editor-ready").await;

    // Typing, then the save shortcut, as the user does in the frame.
    editor
        .frame
        .run_script(
            "window.chroEditorCommand({name: 'focus'});\
             document.execCommand('insertText', false, 'typed ');\
             const mac = /Mac/.test(navigator.platform);\
             document.querySelector('.cm-content').dispatchEvent(new KeyboardEvent('keydown',\
               {key: 's', code: 'KeyS', metaKey: mac, ctrlKey: !mac, bubbles: true, cancelable: true}));",
        )
        .expect("script");
    let change = editor.message("editor-change").await;
    let edited = change["content"].as_str().unwrap().to_owned();
    assert!(edited.contains("typed first line"), "{edited:?}");
    editor.message("save-request").await;

    // The shell's part of a save: write what the editor reported.
    let body = serde_json::json!({ "relative_path": "notes.txt", "content": edited });
    let saved = transport
        .request(Request {
            method: Method::Put,
            path_and_query: format!("/rpc/projects/{project}/file"),
            content_type: Some("application/json".into()),
            body: body.to_string().into_bytes(),
        })
        .await
        .unwrap();
    assert_eq!(
        saved.status,
        200,
        "{}",
        String::from_utf8_lossy(&saved.body)
    );
    let file: serde_json::Value =
        serde_json::from_slice(&read(&transport).await.unwrap().body).unwrap();
    assert_eq!(file["file"]["content"], edited.as_str());
}

#[wasm_bindgen_test]
async fn a_drawing_loads_its_scene_and_reports_changes() {
    let scene = serde_json::json!({
        "type": "excalidraw",
        "version": 2,
        "source": "host-web test",
        "elements": [{
            "id": "box", "type": "rectangle", "x": 40, "y": 40, "width": 120, "height": 80,
            "angle": 0, "strokeColor": "#1e1e1e", "backgroundColor": "transparent",
            "fillStyle": "solid", "strokeWidth": 2, "strokeStyle": "solid", "roughness": 1,
            "opacity": 100, "groupIds": [], "frameId": null, "roundness": null, "seed": 1,
            "version": 1, "versionNonce": 1, "isDeleted": false, "boundElements": null,
            "updated": 1, "link": null, "locked": false
        }],
        "appState": {},
        "files": {}
    });
    let mut drawing = place(spec(SurfaceKind::Excalidraw, scene.to_string())).await;
    drawing
        .wait_for(20_000, |event| *event == SurfaceEvent::Ready)
        .await;
    within(20_000, async {
        while drawing
            .document()
            .query_selector(".excalidraw")
            .unwrap()
            .is_none()
        {
            sleep(50).await;
        }
    })
    .await;
    sleep(500).await;
    // Draw a rectangle with the pointer, as the user does.
    drawing
        .frame
        .run_script(
            "document.querySelector('[data-testid=\"toolbar-rectangle\"]').click();\
             const canvas = document.querySelector('canvas.interactive');\
             const at = (type, target, x, y) => target.dispatchEvent(new PointerEvent(type,\
               {clientX: x, clientY: y, pointerId: 1, pointerType: 'mouse', isPrimary: true,\
                button: 0, buttons: type === 'pointerup' ? 0 : 1, bubbles: true, cancelable: true}));\
             at('pointerdown', canvas, 300, 300);\
             at('pointermove', window, 360, 340);\
             at('pointermove', window, 420, 380);\
             at('pointerup', window, 420, 380);",
        )
        .expect("script");
    let change = drawing.message("excalidraw-change").await;
    let document: serde_json::Value =
        serde_json::from_str(change["document"].as_str().unwrap()).unwrap();
    assert_eq!(document["type"], "excalidraw");
    let elements = document["elements"].as_array().expect("elements");
    assert_eq!(
        elements.len(),
        2,
        "the box and the drawn rectangle: {document}"
    );
    assert!(
        elements.iter().any(|element| element["id"] == "box"),
        "{document}"
    );
}

#[wasm_bindgen_test]
async fn a_pdf_renders_its_first_page_with_its_worker() {
    let fixture = fixture().await;
    let project = fixture["project_id"].as_str().unwrap();
    let mut pdf = place(spec(
        SurfaceKind::Pdf,
        format!("/rpc/projects/{project}/asset/sample.pdf"),
    ))
    .await;
    pdf.wait_for(20_000, |event| *event == SurfaceEvent::Ready)
        .await;
    let canvas: web_sys::HtmlCanvasElement = within(30_000, async {
        loop {
            if let Some(canvas) = pdf.document().query_selector("canvas").unwrap() {
                let canvas: web_sys::HtmlCanvasElement = canvas.unchecked_into();
                if canvas.width() > 0 && canvas.height() > 0 {
                    return canvas;
                }
            }
            sleep(100).await;
        }
    })
    .await;
    // The fixture's page is 200 by 100 points: wider than tall.
    assert!(
        canvas.width() > canvas.height(),
        "{}x{}",
        canvas.width(),
        canvas.height()
    );
}

#[wasm_bindgen_test]
async fn a_served_preview_is_sandboxed_and_reports_link_clicks() {
    let fixture = fixture().await;
    let project = fixture["project_id"].as_str().unwrap();
    let mut preview = place(spec(
        SurfaceKind::Html,
        format!("/rpc/projects/{project}/asset/page.html"),
    ))
    .await;
    let element = preview.frame.element().clone();
    assert_eq!(
        element.get_attribute("sandbox").as_deref(),
        Some(PREVIEW_SANDBOX)
    );
    assert!(element.src().contains("/rpc/preview/"), "{}", element.src());
    assert!(
        element.src().ends_with("page.html?preview_bridge=1"),
        "{}",
        element.src()
    );
    assert!(
        element.content_document().is_none(),
        "the app cannot reach into it"
    );
    // Two bounded stages, so a stall names itself: the frame loads, then
    // the page clicks its own outbound link and the server's bridge reports
    // it.
    preview
        .wait_for(15_000, |event| *event == SurfaceEvent::Ready)
        .await;
    let link = preview.message("chro:preview-link").await;
    assert_eq!(link["url"], "https://example.com/elsewhere");
    assert_eq!(link["local"], false);
    assert!(matches!(
        preview.frame.run_script("1"),
        Err(HostError::InvalidInput(_))
    ));
}

#[wasm_bindgen_test]
async fn an_offline_preview_forwards_escape_and_presses() {
    let mut preview = place(spec(
        SurfaceKind::Html,
        "chro-offline-html:<p>offline</p><script>\
         addEventListener('load', () => {\
           document.dispatchEvent(new PointerEvent('pointerdown', {bubbles: true}));\
           document.dispatchEvent(new KeyboardEvent('keydown', {key: 'Escape', bubbles: true}));\
         });</script>",
    ))
    .await;
    assert!(preview.frame.element().get_attribute("sandbox").is_some());
    preview
        .wait_for(10_000, |event| *event == SurfaceEvent::Focused)
        .await;
    preview
        .wait_for(10_000, |event| *event == SurfaceEvent::Escape)
        .await;
}

#[wasm_bindgen_test]
async fn messages_from_other_frames_are_not_taken() {
    let mut first = place(spec(SurfaceKind::Html, "chro-offline-html:<p>quiet</p>")).await;
    let _second = place(spec(
        SurfaceKind::Html,
        "chro-offline-html:<script>window.ipc.postMessage('from the second frame')</script>",
    ))
    .await;
    first
        .wait_for(10_000, |event| *event == SurfaceEvent::Ready)
        .await;
    sleep(300).await;
    while let Some(Some(event)) = futures::FutureExt::now_or_never(first.events.next()) {
        assert!(
            !matches!(event, Ok(SurfaceEvent::Message(_))),
            "the first frame got another frame's message: {event:?}"
        );
    }
}

#[wasm_bindgen_test]
async fn the_shim_is_the_first_script_of_every_document() {
    for kind in [SurfaceKind::Editor, SurfaceKind::Excalidraw] {
        let resource = if kind == SurfaceKind::Editor {
            r#"{"content":"","filePath":"a.txt"}"#
        } else {
            "{}"
        };
        let plan = plan(&spec(kind, resource), &transport()).await.unwrap();
        let FrameDocument::Inline(markup) = plan.document else {
            panic!("an inline document")
        };
        let first_script = markup.find("<script").unwrap();
        assert!(
            markup[first_script..].starts_with("<script>window.ipc="),
            "{kind:?}"
        );
        assert!(
            markup.contains("/surfaces/"),
            "{kind:?} loads served bundles"
        );
        assert!(!plan.opaque);
    }
    let offline = plan(
        &spec(SurfaceKind::Html, "chro-offline-html:<b>x</b>"),
        &transport(),
    )
    .await
    .unwrap();
    let FrameDocument::Inline(markup) = offline.document else {
        panic!("an inline document")
    };
    assert!(markup.starts_with("<!doctype html><meta http-equiv=\"Content-Security-Policy\""));
    assert!(
        markup.contains("'*'"),
        "an opaque document posts to any origin"
    );
}

#[wasm_bindgen_test]
async fn unsupported_and_invalid_resources_are_refused() {
    let transport = transport();
    assert_eq!(
        plan(
            &spec(SurfaceKind::Browser, "https://example.com/"),
            &transport
        )
        .await,
        Err(HostError::Unsupported),
        "the web client shows the browser as a stream view"
    );
    for (kind, resource) in [
        (SurfaceKind::Pdf, "https://example.com/a.pdf"),
        (SurfaceKind::Video, "//example.com/a.mp4"),
        (SurfaceKind::Html, "http://127.0.0.1:1/page.html"),
    ] {
        assert!(
            matches!(
                plan(&spec(kind, resource), &transport).await,
                Err(HostError::InvalidInput(_))
            ),
            "{kind:?} {resource}"
        );
    }
    assert!(matches!(
        plan(
            &spec(
                SurfaceKind::Html,
                "/rpc/projects/p/file?relative_path=a.html"
            ),
            &transport
        )
        .await,
        Err(HostError::InvalidInput(_))
    ));
}

#[wasm_bindgen_test]
fn asset_roots_follow_the_server_s_names() {
    fn root(path: &str) -> Option<&str> {
        asset_root_prefix(path).map(|end| &path[..end])
    }
    assert_eq!(
        root("/rpc/projects/p1/asset/a/b.html"),
        Some("/rpc/projects/p1/asset/")
    );
    assert_eq!(
        root("/rpc/task-runs/r1/asset/x.html"),
        Some("/rpc/task-runs/r1/asset/")
    );
    assert_eq!(
        root("/rpc/filesystem/workspace-asset/w1/x.html"),
        Some("/rpc/filesystem/workspace-asset/w1/")
    );
    assert_eq!(root("/rpc/projects//asset/x.html"), None);
}

#[wasm_bindgen_test]
async fn the_bundle_serves_every_viewer_bundle_and_the_fonts() {
    let transport = transport();
    for asset in browser_view::SurfaceAsset::ALL {
        let path = format!(
            "{}{}",
            browser_view::SURFACE_ASSET_PREFIX,
            asset.file_name()
        );
        let response = transport.asset(path.clone()).await.unwrap();
        assert_eq!(response.status, 200, "{path}");
        assert!(!response.body.is_empty(), "{path}");
    }
    for font in [
        "NotoSansJP-Variable.ttf",
        "Inter-Regular.ttf",
        "Inter-Bold.ttf",
    ] {
        let response = transport.asset(format!("/fonts/{font}")).await.unwrap();
        assert_eq!(response.status, 200, "{font}");
        assert_eq!(
            &response.body[..4],
            &[0, 1, 0, 0],
            "{font} is a TrueType font"
        );
    }
    let stamp: serde_json::Value =
        serde_json::from_slice(&transport.asset("/build.json".into()).await.unwrap().body).unwrap();
    assert_eq!(stamp["protocol"], crate::WEB_PROTOCOL);
    assert_eq!(stamp["rustc"], "nightly-2026-12-03");
}

#[wasm_bindgen_test]
async fn a_media_document_takes_its_transform_on_load_and_on_command() {
    let mut video = place(SurfaceSpec {
        kind: SurfaceKind::Video,
        resource: "/no-such-video.mp4".into(),
        init_script: Some("window.initialized = true;".into()),
        scale: 2.0,
        rotation_degrees: 90,
    })
    .await;
    video
        .wait_for(20_000, |event| *event == SurfaceEvent::Ready)
        .await;
    let style = |placed: &Placed| {
        let media: web_sys::HtmlElement = placed
            .document()
            .get_element_by_id("media")
            .expect("the player")
            .unchecked_into();
        (
            media.style().get_property_value("transform").unwrap(),
            media.style().get_property_value("max-width").unwrap(),
        )
    };
    assert_eq!(style(&video), ("rotate(90deg)".into(), "200%".into()));
    let window = video.frame.element().content_window().unwrap();
    assert_eq!(
        js_sys::Reflect::get(&window, &"initialized".into()).unwrap(),
        true,
        "the init script ran once the document loaded"
    );
    video.frame.transform(1.0, 180).unwrap();
    assert_eq!(style(&video), ("rotate(180deg)".into(), "100%".into()));
    assert!(matches!(
        video.frame.transform(0.0, 0),
        Err(HostError::InvalidInput(_))
    ));
    assert!(matches!(
        plan(
            &SurfaceSpec {
                init_script: Some("1".into()),
                ..spec(SurfaceKind::Html, "chro-offline-html:<p>x</p>")
            },
            &transport()
        )
        .await,
        Err(HostError::InvalidInput(_))
    ));
}
