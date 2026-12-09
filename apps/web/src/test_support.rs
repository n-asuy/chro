//! Shared helpers for the browser tests. The tests run in headless Chrome on
//! a page served by an isolated chro-server whose browser session the test
//! driver (`tests/run_in_browser.mjs`) established, so relative backend paths
//! reach that server with the session cookie.

use futures::channel::oneshot;
use ui_core::host::{Method, Request};

use crate::js::Timeout;

wasm_bindgen_test::wasm_bindgen_test_configure!(run_in_browser);

/// Waits on the browser's timer, letting its event loop run meanwhile.
pub(crate) async fn sleep(milliseconds: i32) {
    let (sender, receiver) = oneshot::channel();
    let mut sender = Some(sender);
    let _timeout = Timeout::new(milliseconds, move || {
        if let Some(sender) = sender.take() {
            let _ = sender.send(());
        }
    })
    .expect("timer");
    receiver.await.expect("timer fired");
}

/// Awaits `future`, failing the test if it takes longer than `milliseconds`
/// instead of hanging the run.
pub(crate) async fn within<T>(milliseconds: i32, future: impl Future<Output = T>) -> T {
    let future = std::pin::pin!(future);
    let timeout = std::pin::pin!(sleep(milliseconds));
    match futures::future::select(future, timeout).await {
        futures::future::Either::Left((value, _)) => value,
        futures::future::Either::Right(_) => panic!("timed out after {milliseconds} ms"),
    }
}

/// The project the test driver put on the isolated server for these tests,
/// named `host-web fixture`, found through the API the client lists
/// projects with: its directory holds `notes.txt`, `sample.pdf` and
/// `page.html`. Returns `{"project_id": ...}`.
pub(crate) async fn fixture() -> serde_json::Value {
    let transport = crate::WebTransport::new(std::rc::Rc::default());
    let response =
        ui_core::host::Transport::request(&transport, get(server_contract::paths::PROJECTS))
            .await
            .expect("the project list");
    assert_eq!(response.status, 200, "the project list");
    let listed: serde_json::Value = serde_json::from_slice(&response.body).expect("JSON");
    let project = listed["projects"]
        .as_array()
        .and_then(|projects| {
            projects
                .iter()
                .find(|project| project["name"] == "host-web fixture")
        })
        .expect("the driver adds the project `host-web fixture`");
    serde_json::json!({ "project_id": project["id"] })
}

pub(crate) fn get(path: &str) -> Request {
    Request {
        method: Method::Get,
        path_and_query: path.into(),
        content_type: None,
        body: Vec::new(),
    }
}

/// A value no other test run used, for keys and names.
pub(crate) fn unique(prefix: &str) -> String {
    format!(
        "{prefix}-{}-{}",
        js_sys::Date::now() as u64,
        (js_sys::Math::random() * 1e9) as u64
    )
}

/// What a [`Pane`] puts around its surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Enclosure {
    /// Nothing: the surface at its place.
    #[default]
    Bare,
    /// A card shaped like the shell's pane card: rounded, bordered, filled
    /// and clipping.
    Card,
    /// That card inside another rounded, bordered, clipping box.
    CardInCard,
    /// That card under a translucent ancestor.
    TranslucentCard,
}

/// A window that shows one surface at a fixed place, as a workspace pane
/// shows its surface.
pub(crate) struct Pane {
    pub(crate) surfaces: crate::WebSurfaces,
    pub(crate) shown: Option<ui_core::host::Handle>,
    pub(crate) enclosure: Enclosure,
}

impl gpui::Render for Pane {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use browser_view::SurfaceMount as _;
        use gpui::{IntoElement as _, ParentElement as _, Styled as _, px};
        let card = |inner: gpui::AnyElement| {
            gpui::div()
                .size_full()
                .rounded(px(8.))
                .border_1()
                .border_color(gpui::rgb(0xe5e7eb))
                .bg(gpui::white())
                .overflow_hidden()
                .child(inner)
                .into_any_element()
        };
        gpui::div()
            .size_full()
            .relative()
            .children(self.shown.map(|id| {
                let place = gpui::div()
                    .absolute()
                    .left(px(10.))
                    .top(px(20.))
                    .w(px(300.))
                    .h(px(200.));
                let surface = self.surfaces.element(id);
                match self.enclosure {
                    Enclosure::Bare => place.child(surface),
                    Enclosure::Card => place.child(card(surface)),
                    Enclosure::CardInCard => place.child(
                        gpui::div()
                            .size_full()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(gpui::rgb(0xd1d5db))
                            .bg(gpui::rgb(0xf3f4f6))
                            .overflow_hidden()
                            .p(px(4.))
                            .child(card(surface)),
                    ),
                    Enclosure::TranslucentCard => place.opacity(0.99).child(card(surface)),
                }
            }))
    }
}

type GpuiWindow = (gpui::AsyncApp, gpui::WindowHandle<Pane>, crate::WebSurfaces);

thread_local! {
    static GPUI_WINDOW: std::cell::RefCell<Option<GpuiWindow>> = const { std::cell::RefCell::new(None) };
}

/// GPUI on the test page and its one window, started by the first test that
/// asks: the web platform has one window per page.
pub(crate) async fn gpui_window() -> GpuiWindow {
    if let Some(window) = GPUI_WINDOW.with(|window| window.borrow().clone()) {
        return window;
    }
    let (sender, receiver) = oneshot::channel();
    gpui_platform::single_threaded_web().run(move |cx| {
        use gpui::AppContext as _;
        let window = cx
            .open_window(gpui::WindowOptions::default(), |window, cx| {
                let surfaces = crate::WebSurfaces::new(
                    cx.to_async(),
                    window.window_handle(),
                    crate::WebTransport::new(std::rc::Rc::default()),
                );
                cx.new(|_| Pane {
                    surfaces,
                    shown: None,
                    enclosure: Enclosure::Bare,
                })
            })
            .expect("a window");
        let surfaces = window
            .read_with(cx, |pane, _| pane.surfaces.clone())
            .expect("the pane");
        let _ = sender.send((cx.to_async(), window, surfaces));
    });
    let window = within(30_000, receiver).await.expect("GPUI started");
    GPUI_WINDOW.with(|slot| *slot.borrow_mut() = Some(window.clone()));
    window
}
