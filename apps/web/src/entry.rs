//! The web client's start: the steps of the W4 design's "host-web entry",
//! each finished before the next.
//!
//! 1. Panic hook and logging; on a page the parity suite opened, its probe
//!    (which reports a failed start as well as samples).
//! 2. The bundle's `build.json` names the protocol compiled into this
//!    client (otherwise the page says the versions differ) and the release
//!    it was assembled as, recorded as the product version.
//! 3. An identity probe through the transport; a 401 is the session-ended
//!    page (the browser session cannot be renewed from the page).
//! 4. The bundled fonts, fetched before any text is laid out.
//! 5. Stored preferences from IndexedDB.
//! 6. GPUI on the page, `shell::init`, the one window, `shell::open` over a
//!    [`WebHost`], and the shell's services. Browser graphics that do not
//!    come up within [`GRAPHICS_DEADLINE`] fail the start.
//!
//! A failed step replaces the page with what went wrong.

use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;

use gpui::WindowOptions;
use ui_core::host::{Method, Request, Storage as _, StoredValue, Transport as _};

use crate::resources::BackendResources;
use crate::{
    BundleMismatch, WebClock, WebHost, WebInteraction, WebMedia, WebRuntime, WebStorage,
    WebSurfaces, WebTerminals, WebTransport, read_bundle_stamp,
};

/// How long GPUI may take to bring up browser graphics (an adapter and a
/// surface for the page's canvas) before the page says it could not; it
/// takes well under a second where a renderer exists.
const GRAPHICS_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

/// Why the client did not start, as the page tells the user.
#[derive(Debug)]
enum Failure {
    Versions(String),
    SessionEnded,
    Startup(String),
    /// No renderer came up for the page's canvas.
    Graphics(String),
}

impl Failure {
    fn page(&self) -> (String, String) {
        match self {
            Self::Versions(detail) => (
                "Server and web client versions differ".into(),
                format!("Reload the page after updating; {detail}."),
            ),
            Self::SessionEnded => (
                "Session ended".into(),
                "Run `chro web` to open a new browser session.".into(),
            ),
            Self::Startup(detail) => ("The web client could not start".into(), detail.clone()),
            Self::Graphics(detail) => ("Browser graphics are unavailable".into(), detail.clone()),
        }
    }
}

/// Where a failed start shows: the page, and the parity probe when the
/// suite opened the page, so a capture stops on the cause.
#[derive(Clone, Default)]
struct Witness {
    #[cfg(feature = "parity-probe")]
    probe: Option<crate::parity::Sink>,
}

impl Witness {
    fn for_page() -> Self {
        Self {
            #[cfg(feature = "parity-probe")]
            probe: crate::parity::Sink::for_page(),
        }
    }

    fn fail(&self, failure: &Failure) {
        log::error!("web client start failed: {failure:?}");
        show_failure(failure);
        #[cfg(feature = "parity-probe")]
        if let Some(probe) = &self.probe {
            let (title, detail) = failure.page();
            probe.fail(format!("{title}: {detail}"));
        }
    }
}

/// Fails the start when GPUI has not launched within the graphics deadline:
/// gpui_web waits on the browser's adapter request, which some browsers
/// never answer, and reports a refusal only as text on the page.
async fn watch_graphics(
    launched: Rc<std::cell::Cell<bool>>,
    clock: Rc<dyn ui_core::host::Clock>,
    witness: Witness,
) {
    let deadline = clock.monotonic().saturating_add(GRAPHICS_DEADLINE);
    let _ = clock.sleep_until(deadline).await;
    if launched.get() {
        return;
    }
    // What gpui_web wrote on the page when the browser refused a renderer.
    let refusal = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.body())
        .map(|body| body.inner_text().trim().to_owned())
        .filter(|text| !text.is_empty());
    witness.fail(&Failure::Graphics(refusal.unwrap_or_else(|| {
        format!(
            "No renderer started within {} s: the browser never answered the request for a \
             WebGPU or WebGL2 adapter.",
            GRAPHICS_DEADLINE.as_secs()
        )
    })));
}

/// Starts the client when the module loads.
#[cfg_attr(not(test), wasm_bindgen::prelude::wasm_bindgen(start))]
pub fn start() {
    gpui_platform::web_init();
    let witness = Witness::for_page();
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(failure) = launch(witness.clone()).await {
            witness.fail(&failure);
        }
    });
}

/// Replaces the page with what went wrong.
fn show_failure(failure: &Failure) {
    let (title, detail) = failure.page();
    let Some(body) = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.body())
    else {
        return;
    };
    body.set_inner_html("");
    let document = body.owner_document().expect("a body has a document");
    let main = document.create_element("main").expect("an element");
    let _ = main.set_attribute(
        "style",
        "font:14px system-ui;max-width:32rem;margin:20vh auto;padding:0 1.5rem;color:#1f232a",
    );
    let heading = document.create_element("h1").expect("an element");
    heading.set_text_content(Some(&title));
    let paragraph = document.create_element("p").expect("an element");
    paragraph.set_text_content(Some(&detail));
    let _ = main.append_child(&heading);
    let _ = main.append_child(&paragraph);
    let _ = body.append_child(&main);
}

async fn stored(storage: &WebStorage, key: &str) -> Option<StoredValue> {
    storage.load(key.into()).await.unwrap_or_else(|error| {
        log::warn!("{key} could not be read: {error}");
        None
    })
}

/// The route the page was opened at (`/#/projects/<id>`), if any.
fn initial_route() -> Option<String> {
    let hash = web_sys::window()?.location().hash().ok()?;
    let route = hash.strip_prefix('#').unwrap_or(&hash);
    (route.starts_with('/') && route != "/").then(|| route.to_owned())
}

async fn launch(witness: Witness) -> Result<(), Failure> {
    let transport = WebTransport::new(Rc::default());
    let bundle = read_bundle_stamp(&transport)
        .await
        .map_err(|mismatch| match mismatch {
            BundleMismatch::Protocol { bundle } => Failure::Versions(format!(
                "the bundle speaks protocol {bundle}, this client {}",
                crate::WEB_PROTOCOL
            )),
            BundleMismatch::Unreadable(detail) => Failure::Startup(detail),
        })?;
    // Shared UI shows and reports the product version; on the web that is
    // the release the served bundle was assembled as.
    shell::product::set_version(bundle.product_version());
    let probe = transport
        .request(Request {
            method: Method::Get,
            path_and_query: "/health".into(),
            content_type: None,
            body: Vec::new(),
        })
        .await
        .map_err(|error| Failure::Startup(format!("the server did not answer: {error}")))?;
    match probe.status {
        200..=299 => {}
        401 => return Err(Failure::SessionEnded),
        status => {
            return Err(Failure::Startup(format!(
                "the server answered HTTP {status}"
            )));
        }
    }
    let fonts = crate::media::bundled_fonts(&transport)
        .await
        .map_err(|error| Failure::Startup(format!("the bundled fonts: {error}")))?;
    let storage = Rc::new(
        WebStorage::open()
            .await
            .map_err(|error| Failure::Startup(format!("browser storage: {error}")))?,
    );
    let stored_workspace_ui = stored(&storage, shell::persistence::WORKSPACE_UI_KEY).await;
    let stored_beta_features = stored(&storage, shell::beta_features::BETA_FEATURES_KEY).await;
    let page_origin = crate::js::window()
        .map_err(|error| Failure::Startup(error.to_string()))?
        .origin();

    // A parity capture (plan W5) runs on its config's frozen clock and the
    // renderer its URL names; everything else uses the real clock and lets
    // the platform pick the renderer.
    #[cfg(feature = "parity-probe")]
    let parity = match crate::parity::ParityConfig::from_page() {
        Some(Ok(config)) => Some(config),
        Some(Err(error)) => return Err(Failure::Startup(error)),
        None => None,
    };
    let real_clock: Rc<dyn ui_core::host::Clock> = Rc::new(WebClock::new());
    #[cfg(feature = "parity-probe")]
    let (clock, backend) = match &parity {
        Some(config) => (
            config.frozen_clock(real_clock),
            crate::parity::backend(&crate::parity::page_search()),
        ),
        None => (real_clock, gpui_web::WebBackendPreference::Auto),
    };
    // A capture's route opens through the probe once the window has
    // hydrated; any other page opens its address the shell's own way.
    #[cfg(feature = "parity-probe")]
    let (initial_route_path, parity_route) = match &parity {
        Some(_) => (None, initial_route()),
        None => (initial_route(), None),
    };
    #[cfg(not(feature = "parity-probe"))]
    let initial_route_path = initial_route();
    #[cfg(not(feature = "parity-probe"))]
    let (clock, backend) = (real_clock, gpui_web::WebBackendPreference::Auto);
    let platform = Rc::new(gpui_web::WebPlatform::new_with_backend_and_font_fallback(
        true,
        backend,
        gpui_web::CanvasFontFallback::Emoji,
    ));
    let application = gpui::Application::with_platform(platform);
    let fetch = gpui_web::FetchHttpClient::new(application.foreground_executor().to_send());
    let application = application
        .with_assets(shell::icons::Icons)
        .with_http_client(Arc::new(BackendResources::new(fetch, page_origin)));
    let settings = settings::AppSettings::default();
    let launched = Rc::new(std::cell::Cell::new(false));
    wasm_bindgen_futures::spawn_local(watch_graphics(
        launched.clone(),
        Rc::new(WebClock::new()),
        witness.clone(),
    ));
    application.run(move |cx| {
        launched.set(true);
        let faces = fonts
            .into_iter()
            .map(|font| Cow::Owned(font.bytes))
            .collect::<Vec<_>>();
        if let Err(error) = cx.text_system().add_fonts(faces) {
            log::error!("the bundled fonts could not be added: {error:#}");
        }
        shell::init(clock.clone(), settings.appearance.theme, cx);
        let options = shell::ShellOptions {
            stored_workspace_ui,
            stored_beta_features,
            stored_edge_preferences: None,
            crash_report_location: None,
            terminal_snapshot_directory: None,
            performance: None,
            canonical_path: None,
            e2e: shell::shell::E2eHooks::default(),
            edge_platform: None,
            app_settings: settings,
            metrics: shell::metrics::LaunchMetrics::disabled(),
            previous_panic_report: None,
            window_id: "main".into(),
            initial_workspace_path: None,
            initial_route_path,
        };
        #[cfg(feature = "parity-probe")]
        let preset_ui_state = parity.as_ref().map(|config| config.ui_state.clone());
        let opened = cx.open_window(WindowOptions::default(), move |window, cx| {
            let surfaces =
                WebSurfaces::new(cx.to_async(), window.window_handle(), transport.clone());
            let host = Rc::new(WebHost {
                transport: transport.clone(),
                storage,
                clock,
                interaction: WebInteraction::new(),
                terminals: WebTerminals,
                surfaces: surfaces.clone(),
                media: WebMedia::new(transport.clone()),
                runtime: WebRuntime::new(transport),
            });
            host.runtime.attach_window(window, cx);
            let shell = shell::open(host, Rc::new(surfaces), options, window, cx);
            shell.update(cx, |shell, cx| {
                #[cfg(feature = "parity-probe")]
                if let Some(ui_state) = preset_ui_state {
                    shell.preset_ui_state(ui_state);
                }
                shell.start_services(cx);
            });
            shell
        });
        #[cfg(feature = "parity-probe")]
        if let (Ok(window), Some(config), Some(probe)) = (&opened, &parity, &witness.probe) {
            crate::parity::start(probe, config.identity(), parity_route, *window, cx);
        }
        if let Err(error) = opened {
            witness.fail(&Failure::Startup(format!(
                "the window could not open: {error:#}"
            )));
        }
    });
    Ok(())
}
