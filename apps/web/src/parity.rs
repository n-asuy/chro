//! The parity probe's page sink (plan W5, E5), compiled only with the
//! `parity-probe` feature, which release bundles never enable.
//!
//! The parity suite opens the page at `/?backend=webgl#<route>` with
//! `window.__chroParityConfig` set before any page script runs. A page
//! without that config is never probed, so the probe cannot attach to a
//! user's session. With it, the client:
//!
//! - renders through the backend the query names (`webgl` or `webgpu`);
//! - runs on shell's `FrozenClock` (tick 0 at the config's wall time, time
//!   zone and locale), with motion landing at once;
//! - presets the config's UI state in the shell before its services start;
//! - opens the route in the address once the window has hydrated (a
//!   session route with its `reveal`, a view route such as `/view/settings`,
//!   or `/view/command-palette`), offering it before each sample until the
//!   shell takes it, since a window that has not hydrated drops a session it
//!   does not know yet; later routes arrive as `hashchange`;
//! - samples its window every 250 ms and keeps the latest snapshot, which
//!   `window.__chroParity.snapshot()` returns (`null` before the first), and
//!   never as settled while the route above is still waiting;
//! - makes `snapshot()` throw why the client did not start when it fails
//!   (no graphics adapter, a version mismatch, an ended session).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, WindowHandle};
use serde::Deserialize;
use shell::ChroShell;
use shell::parity_probe::{FrozenClock, ParitySnapshot, ProbeIdentity};
use ui_core::host::{Clock, HostError};
use wasm_bindgen::{JsCast as _, JsValue, closure::Closure};

const CONFIG_GLOBAL: &str = "__chroParityConfig";
const SINK_GLOBAL: &str = "__chroParity";
const SAMPLE_INTERVAL: Duration = Duration::from_millis(250);

/// What the suite hands the page before a scene (parity-harness
/// `ClientParityConfig`).
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ParityConfig {
    /// Reported back as the snapshot's `fixture_revision`.
    pub fixture_revision: String,
    /// The stopped clock's wall time.
    pub unix_millis: i64,
    /// IANA zone the environment reports.
    pub timezone: String,
    /// Locale the environment reports.
    pub locale: String,
    /// UI state preset in the shell before its services start.
    #[serde(default)]
    pub ui_state: serde_json::Map<String, serde_json::Value>,
}

impl ParityConfig {
    /// The page's config, `None` when the suite set none, an error when it
    /// set one that does not parse.
    pub fn from_page() -> Option<Result<Self, String>> {
        let window = web_sys::window()?;
        let value = js_sys::Reflect::get(&window, &CONFIG_GLOBAL.into()).ok()?;
        if value.is_undefined() || value.is_null() {
            return None;
        }
        Some(Self::from_js(&value))
    }

    fn from_js(value: &JsValue) -> Result<Self, String> {
        let text = js_sys::JSON::stringify(value)
            .map_err(|error| crate::js::error_message(&error))?
            .as_string()
            .unwrap_or_default();
        serde_json::from_str(&text).map_err(|error| format!("{CONFIG_GLOBAL}: {error}"))
    }

    /// The capture's frozen clock over `beneath`; shared UI's motion lands
    /// at once from now on, since nothing can finish on it.
    pub fn frozen_clock(&self, beneath: Rc<dyn Clock>) -> Rc<dyn Clock> {
        shell::motion::land_at_once(true);
        Rc::new(FrozenClock::new(
            beneath,
            self.unix_millis,
            self.timezone.clone(),
            self.locale.clone(),
        ))
    }

    pub fn identity(&self) -> ProbeIdentity {
        ProbeIdentity {
            fixture_revision: self.fixture_revision.clone(),
            binary: format!(
                "host-web {} {}",
                env!("CARGO_PKG_VERSION"),
                server_contract::SOURCE_COMMIT
            ),
        }
    }
}

/// The renderer `search` (the page URL's query, `?backend=webgl`) asks for;
/// `Auto` when it names none.
pub fn backend(search: &str) -> gpui_web::WebBackendPreference {
    let value = search
        .trim_start_matches('?')
        .split('&')
        .find_map(|pair| pair.strip_prefix("backend="));
    match value {
        Some("webgl") => gpui_web::WebBackendPreference::WebGl,
        Some("webgpu") => gpui_web::WebBackendPreference::WebGpu,
        _ => gpui_web::WebBackendPreference::Auto,
    }
}

/// The page's query, `""` when it has none.
pub fn page_search() -> String {
    web_sys::window()
        .and_then(|window| window.location().search().ok())
        .unwrap_or_default()
}

/// The page's probe, `window.__chroParity`: `snapshot()` returns the latest
/// sample (`null` before the first) and throws why the client did not start
/// once it failed, so a capture stops on the cause instead of waiting.
#[derive(Clone)]
pub struct Sink {
    latest: Rc<RefCell<Option<String>>>,
    failure: Rc<RefCell<Option<String>>>,
}

impl Sink {
    /// The probe of a page the suite opened (one with
    /// `window.__chroParityConfig`), installed for the rest of the page's
    /// life before anything else starts; `None` on any other page.
    pub fn for_page() -> Option<Self> {
        let window = web_sys::window()?;
        let config = js_sys::Reflect::get(&window, &CONFIG_GLOBAL.into()).ok()?;
        if config.is_undefined() || config.is_null() {
            return None;
        }
        match Self::install() {
            Ok(sink) => Some(sink),
            Err(error) => {
                log::error!("the parity sink could not be installed: {error}");
                None
            }
        }
    }

    fn install() -> Result<Self, HostError> {
        let sink = Self {
            latest: Rc::default(),
            failure: Rc::default(),
        };
        let (latest, failure) = (sink.latest.clone(), sink.failure.clone());
        let snapshot = Closure::<dyn Fn() -> Result<JsValue, JsValue>>::new(move || {
            if let Some(failure) = &*failure.borrow() {
                return Err(js_sys::Error::new(failure).into());
            }
            Ok(match &*latest.borrow() {
                Some(json) => js_sys::JSON::parse(json).unwrap_or(JsValue::NULL),
                None => JsValue::NULL,
            })
        });
        let object = js_sys::Object::new();
        js_sys::Reflect::set(
            &object,
            &"snapshot".into(),
            snapshot.as_ref().unchecked_ref(),
        )
        .map_err(|error| crate::js::host_error(&error))?;
        let page: JsValue = crate::js::window()?.into();
        js_sys::Reflect::set(&page, &SINK_GLOBAL.into(), &object)
            .map_err(|error| crate::js::host_error(&error))?;
        // The page owns the function from here on.
        snapshot.forget();
        Ok(sink)
    }

    /// From now on `snapshot()` throws `message`.
    pub fn fail(&self, message: String) {
        *self.failure.borrow_mut() = Some(message);
    }
}

/// Opens `route` in `window` once it can (see the module notes), then
/// samples it every 250 ms into the page sink.
pub fn start(
    sink: &Sink,
    identity: ProbeIdentity,
    route: Option<String>,
    window: WindowHandle<ChroShell>,
    cx: &mut App,
) {
    let latest = sink.latest.clone();
    let sampling = Rc::new(Cell::new(false));
    let mut route = route;
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(SAMPLE_INTERVAL).await;
            if sampling.get() {
                continue;
            }
            sampling.set(true);
            let latest = latest.clone();
            let finished = sampling.clone();
            let identity = identity.clone();
            let sampled = window.update(cx, |shell, window, cx| {
                if route
                    .as_deref()
                    .is_some_and(|pending| shell.parity_open_route(pending, window, cx))
                {
                    route = None;
                }
                let route_pending = route.is_some();
                shell.parity_sample(identity, window, cx, move |snapshot: ParitySnapshot, _| {
                    match serde_json::to_string(&published(snapshot, route_pending)) {
                        Ok(json) => *latest.borrow_mut() = Some(json),
                        Err(error) => log::error!("parity snapshot not encoded: {error}"),
                    }
                    finished.set(false);
                });
            });
            if sampled.is_err() {
                break;
            }
        }
    })
    .detach();
}

/// What the page publishes of `snapshot`: while the address's route waits
/// for the window to take it, the capture has not reached its scene, so the
/// sample is never settled whatever the window reports.
fn published(mut snapshot: ParitySnapshot, route_pending: bool) -> ParitySnapshot {
    snapshot.settled &= !route_pending;
    snapshot
}

#[cfg(test)]
mod tests {
    use wasm_bindgen_test::wasm_bindgen_test;

    use super::*;

    fn quiet_snapshot() -> ParitySnapshot {
        ParitySnapshot {
            fixture_revision: "abc".into(),
            binary: "host-web".into(),
            platform: "web".into(),
            theme: "light".into(),
            locale: "en".into(),
            viewport: (1440., 900.),
            scale: 2.,
            tick_us: 0,
            settled: true,
            settle: shell::parity_probe::SettleReport {
                streak: 3,
                required: 3,
                frames_since: 0,
                changed: Vec::new(),
            },
            sample: 4,
            focused: None,
            text: None,
            elements: Vec::new(),
            surfaces: Vec::new(),
        }
    }

    #[wasm_bindgen_test]
    fn a_sample_is_never_settled_while_the_route_waits() {
        assert!(!published(quiet_snapshot(), true).settled);
        assert!(published(quiet_snapshot(), false).settled);
        let busy = ParitySnapshot {
            settled: false,
            ..quiet_snapshot()
        };
        assert!(
            !published(busy, false).settled,
            "a busy window stays unsettled"
        );
    }

    #[wasm_bindgen_test]
    fn the_query_names_the_renderer() {
        use gpui_web::WebBackendPreference::{Auto, WebGl, WebGpu};
        assert!(matches!(backend("?backend=webgl"), WebGl));
        assert!(matches!(backend("?x=1&backend=webgpu"), WebGpu));
        assert!(matches!(backend(""), Auto));
        assert!(matches!(backend("?backend=other"), Auto));
    }

    #[wasm_bindgen_test]
    fn the_suite_s_config_is_read_from_the_page() {
        let window = crate::js::window().unwrap();
        assert_eq!(ParityConfig::from_page(), None, "no config, no probe");
        let config = js_sys::JSON::parse(
            r#"{"fixture_revision":"abc","unix_millis":1764000000000,"timezone":"UTC",
                "locale":"ja","ui_state":{"chro:onboarding:v1:complete":true}}"#,
        )
        .unwrap();
        js_sys::Reflect::set(&window, &CONFIG_GLOBAL.into(), &config).unwrap();
        let read = ParityConfig::from_page().expect("set").expect("parses");
        js_sys::Reflect::delete_property(&window, &CONFIG_GLOBAL.into()).unwrap();
        assert_eq!(read.fixture_revision, "abc");
        assert_eq!(read.ui_state["chro:onboarding:v1:complete"], true);
        assert_eq!(read.identity().fixture_revision, "abc");
        assert!(read.identity().binary.starts_with("host-web "));
        assert!(ParityConfig::from_js(&JsValue::from_str("not an object")).is_err());
    }

    #[wasm_bindgen_test]
    fn the_sink_returns_the_latest_snapshot_and_throws_a_failed_start() {
        let window = crate::js::window().unwrap();
        assert!(
            Sink::for_page().is_none(),
            "a page without a config has no probe"
        );
        js_sys::Reflect::set(&window, &CONFIG_GLOBAL.into(), &js_sys::Object::new()).unwrap();
        let sink = Sink::for_page().expect("a capture page has a probe");
        js_sys::Reflect::delete_property(&window, &CONFIG_GLOBAL.into()).unwrap();
        let read = || {
            let object = js_sys::Reflect::get(&window, &SINK_GLOBAL.into()).unwrap();
            let snapshot: js_sys::Function = js_sys::Reflect::get(&object, &"snapshot".into())
                .unwrap()
                .unchecked_into();
            snapshot.call0(&object)
        };
        assert!(read().unwrap().is_null(), "null before the first sample");
        *sink.latest.borrow_mut() = Some(r#"{"settled":true,"tick_us":0}"#.into());
        let value = read().unwrap();
        assert_eq!(
            js_sys::Reflect::get(&value, &"settled".into()).unwrap(),
            true
        );
        sink.fail("Browser graphics are unavailable: no adapter".into());
        let thrown: js_sys::Error = read().expect_err("a failed start throws").unchecked_into();
        assert_eq!(
            String::from(thrown.message()),
            "Browser graphics are unavailable: no adapter"
        );
    }

    #[wasm_bindgen_test]
    fn a_capture_runs_on_the_shared_frozen_clock() {
        let config = ParityConfig {
            fixture_revision: "abc".into(),
            unix_millis: 1_764_000_000_000,
            timezone: "UTC".into(),
            locale: "ja".into(),
            ui_state: serde_json::Map::new(),
        };
        let clock = config.frozen_clock(Rc::new(crate::WebClock::new()));
        assert!(shell::motion::lands_at_once(), "motion lands at once on it");
        shell::motion::land_at_once(false);
        assert_eq!(clock.monotonic(), ui_core::host::Tick(0));
        assert_eq!(clock.unix_millis(), 1_764_000_000_000);
        let environment = clock.environment();
        assert_eq!(
            (environment.locale.as_str(), environment.timezone.as_str()),
            ("ja", "UTC")
        );
    }
}
