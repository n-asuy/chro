//! The browser tab as the host view's runtime: route and environment events,
//! system notifications, app badges, tabs and developer events.
//!
//! A page does not own the backend process, the desktop installation, the
//! edge window, a log directory or other tabs' windows, so those lifecycle
//! actions are `Unsupported`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use js_sys::{Function, Reflect};
use ui_core::host::{
    Blob, Capability, Environment, HostError, HostEvent, HostFuture, HostStream, Lifecycle, Method,
    Notification, Platform, Request, Runtime, Transport as _, WindowStatus,
};
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::NotificationPermission;

use crate::WebTransport;
use crate::clock::{REDUCED_MOTION_QUERY, locale, reduced_motion, timezone};
use crate::events::EventHub;
use crate::js::{self, Listener, Timeout};

/// How long developer events gather before one request sends them.
const DEVELOPER_EVENT_BATCH_MILLISECONDS: i32 = 2_000;
/// Most developer events kept while the server cannot take them; older ones
/// are dropped first.
const MAX_PENDING_DEVELOPER_EVENTS: usize = 1_000;

#[derive(Clone)]
pub struct WebRuntime {
    events: Rc<EventHub>,
    transport: WebTransport,
    notifications: Rc<RefCell<HashMap<String, ShownNotification>>>,
    developer_events: Rc<DeveloperEvents>,
    /// The workspace this tab shows, as shared UI last reported it.
    workspace: Rc<RefCell<Option<String>>>,
    accessibility: Rc<Accessibility>,
}

/// Shared UI's accessibility tree on its way to the window, which mirrors it
/// into hidden DOM for assistive technology (GPUI's published tree).
#[derive(Default)]
struct Accessibility {
    window: RefCell<Option<(gpui::AsyncApp, gpui::AnyWindowHandle)>>,
    /// The newest tree not yet published.
    pending: RefCell<Option<accesskit::TreeUpdate>>,
    scheduled: Cell<bool>,
}

impl Accessibility {
    /// Publishes the pending tree on the next foreground turn: shared UI
    /// sends its tree from inside its window's update, so the window cannot
    /// be updated here.
    fn schedule(self: &Rc<Self>) {
        let Some((app, _)) = self.window.borrow().clone() else {
            return;
        };
        if self.scheduled.replace(true) {
            return;
        }
        let this = self.clone();
        app.foreground_executor()
            .spawn(async move {
                this.scheduled.set(false);
                let Some(tree) = this.pending.borrow_mut().take() else {
                    return;
                };
                let Some((mut app, window)) = this.window.borrow().clone() else {
                    return;
                };
                let _ = gpui::AppContext::update_window(&mut app, window, |_, window, _| {
                    let scale = window.scale_factor();
                    window.publish_accessibility_tree(in_device_pixels(tree, scale));
                });
            })
            .detach();
    }
}

/// `tree` with its node bounds, which shared UI gives in logical px, in the
/// window's device px, as GPUI's published trees are.
fn in_device_pixels(mut tree: accesskit::TreeUpdate, scale: f32) -> accesskit::TreeUpdate {
    let scale = f64::from(scale);
    for (_, node) in &mut tree.nodes {
        if let Some(bounds) = node.bounds() {
            node.set_bounds(accesskit::Rect {
                x0: bounds.x0 * scale,
                y0: bounds.y0 * scale,
                x1: bounds.x1 * scale,
                y1: bounds.y1 * scale,
            });
        }
    }
    tree
}

/// Developer events waiting for the next batch to the server's developer
/// event sink, which keeps them where the desktop keeps its own.
struct DeveloperEvents {
    /// Names this page's events in the sink.
    session: String,
    pending: RefCell<Vec<serde_json::Value>>,
    /// The timer of the next batch; it stays here after firing and is
    /// replaced when the next batch is scheduled.
    flush: RefCell<Option<Timeout>>,
    scheduled: Cell<bool>,
}

impl DeveloperEvents {
    /// Sends the gathered events in one request.
    fn flush(&self, transport: &WebTransport) {
        self.scheduled.set(false);
        let events = std::mem::take(&mut *self.pending.borrow_mut());
        if events.is_empty() {
            return;
        }
        let body = serde_json::json!({ "session": self.session, "events": events });
        let sent = transport.request(Request {
            method: Method::Post,
            path_and_query: "/rpc/dev-events".into(),
            content_type: Some("application/json".into()),
            body: body.to_string().into_bytes(),
        });
        // Telemetry never interrupts the user: a refused batch is dropped.
        wasm_bindgen_futures::spawn_local(async move {
            let _ = sent.await;
        });
    }
}

/// A notification on screen and the listeners that route its click.
struct ShownNotification {
    notification: web_sys::Notification,
    closed: Rc<Cell<bool>>,
    _listeners: [Listener; 2],
}

impl Drop for ShownNotification {
    fn drop(&mut self) {
        self.notification.close();
    }
}

impl WebRuntime {
    /// The runtime of the host view `transport` serves; it shares the
    /// transport's event stream.
    pub fn new(transport: WebTransport) -> Self {
        Self {
            events: transport.event_hub(),
            transport,
            notifications: Rc::default(),
            developer_events: Rc::new(DeveloperEvents {
                session: format!(
                    "web-{}-{}",
                    js_sys::Date::now() as u64,
                    (js_sys::Math::random() * 1e9) as u64
                ),
                pending: RefCell::default(),
                flush: RefCell::default(),
                scheduled: Cell::new(false),
            }),
            workspace: Rc::default(),
            accessibility: Rc::default(),
        }
    }

    /// Binds the runtime to the window it serves: shared UI's accessibility
    /// tree is published there, and actions assistive technology requests
    /// on it come back as [`HostEvent::AccessibilityAction`].
    pub fn attach_window(&self, window: &mut gpui::Window, cx: &mut gpui::App) {
        let events = self.events.clone();
        window.on_published_accessibility_action(move |request, _, _| {
            events.publish(HostEvent::AccessibilityAction(request.clone()));
        });
        *self.accessibility.window.borrow_mut() = Some((cx.to_async(), window.window_handle()));
        self.accessibility.schedule();
    }

    #[cfg(test)]
    pub(crate) fn event_hub(&self) -> Rc<EventHub> {
        self.events.clone()
    }

    /// Shows `route` in this tab: a changed fragment reports it through the
    /// `hashchange` listener; an unchanged one is reported here.
    fn show_route(&self, route: &str) -> Result<(), HostError> {
        if !route.starts_with('/') {
            return Err(HostError::InvalidInput(format!(
                "a route starts with '/': {route:?}"
            )));
        }
        let window = js::window()?;
        let _ = window.focus();
        if current_route() == route {
            self.events.publish(HostEvent::Route(route.to_owned()));
            return Ok(());
        }
        window
            .location()
            .set_hash(route)
            .map_err(|error| js::host_error(&error))
    }

    async fn perform(self, action: Lifecycle) -> Result<(), HostError> {
        match action {
            Lifecycle::OpenWindow {
                route,
                reuse_current,
                ..
            } => {
                // Other tabs are invisible to this one, so a workspace another
                // tab shows opens again in a new one.
                if reuse_current && self.workspace.borrow().is_none() {
                    self.show_route(&route)
                } else {
                    open_tab(&route)
                }
            }
            Lifecycle::ShowInMainWindow { route } => self.show_route(&route),
            Lifecycle::CloseWindow => close_tab(),
            Lifecycle::SetWindowWorkspace { workspace } => {
                *self.workspace.borrow_mut() = workspace;
                Ok(())
            }
            Lifecycle::SetLocale { language } => js::document()?
                .document_element()
                .ok_or_else(|| HostError::Io("the page has no root element".into()))?
                .set_attribute("lang", &language)
                .map_err(|error| HostError::InvalidInput(js::error_message(&error))),
            Lifecycle::ExportDiagnostics { runtime_summary } => {
                let report = diagnostics_report(&runtime_summary);
                crate::interaction::save_download(Blob {
                    name: format!("chro-diagnostics-{}.json", js_sys::Date::now() as u64),
                    mime: "application/json".into(),
                    bytes: report.into_bytes(),
                })
            }
            // A browser keeps no panic report across page loads.
            Lifecycle::PanicHandled => Ok(()),
            Lifecycle::WindowVisible
            | Lifecycle::WindowActive(_)
            | Lifecycle::HideToEdge
            | Lifecycle::RestoreFromEdge
            | Lifecycle::SetEdgeWindow { .. }
            | Lifecycle::ResumeBackend
            | Lifecycle::RestartBackend
            | Lifecycle::ProbeCli
            | Lifecycle::ProbeSkills
            | Lifecycle::ProbeOpenIn
            | Lifecycle::CheckUpdate
            | Lifecycle::DownloadUpdate
            | Lifecycle::InstallUpdate
            | Lifecycle::RegisterCli
            | Lifecycle::UnregisterCli
            | Lifecycle::InstallSkills { .. }
            | Lifecycle::RevealLogs
            | Lifecycle::Quit => Err(HostError::Unsupported),
        }
    }

    fn show(&self, spec: Notification) -> Result<(), HostError> {
        let options = web_sys::NotificationOptions::new();
        options.set_body(&spec.body);
        // One notification per key: a newer one replaces it on screen.
        options.set_tag(&spec.key);
        options.set_silent(Some(!spec.sound));
        let notification = web_sys::Notification::new_with_options(&spec.title, &options)
            .map_err(|error| js::host_error(&error))?;
        let closed = Rc::new(Cell::new(false));
        let on_click = Listener::new(&notification, "click", {
            let events = self.events.clone();
            let notification = notification.clone();
            let route = spec.route;
            move |_| {
                if let Some(window) = web_sys::window() {
                    let _ = window.focus();
                }
                events.publish(HostEvent::Route(route.clone()));
                notification.close();
            }
        })?;
        let on_close = Listener::new(&notification, "close", {
            let closed = closed.clone();
            move |_| closed.set(true)
        })?;
        let mut notifications = self.notifications.borrow_mut();
        notifications.retain(|_, shown| !shown.closed.get());
        notifications.insert(
            spec.key,
            ShownNotification {
                notification,
                closed,
                _listeners: [on_click, on_close],
            },
        );
        Ok(())
    }

    #[cfg(test)]
    fn shown(&self, key: &str) -> Option<web_sys::Notification> {
        self.notifications
            .borrow()
            .get(key)
            .map(|shown| shown.notification.clone())
    }
}

/// Shared UI's diagnostic summary with what only the browser knows.
fn diagnostics_report(runtime_summary: &str) -> String {
    let window = web_sys::window();
    let facts = serde_json::json!({
        "platform": "web",
        "user_agent": window.as_ref().and_then(|window| window.navigator().user_agent().ok()),
        "origin": window.as_ref().map(web_sys::Window::origin),
    });
    match serde_json::from_str::<serde_json::Value>(runtime_summary) {
        Ok(serde_json::Value::Object(mut summary)) => {
            summary.insert("host".into(), facts);
            serde_json::to_string_pretty(&summary).unwrap_or_else(|_| runtime_summary.to_owned())
        }
        _ => format!("{runtime_summary}\n\nhost: {facts}"),
    }
}

/// The client route in the URL fragment (`/#/projects/<id>`), `/` when empty.
fn current_route() -> String {
    let hash = web_sys::window()
        .and_then(|window| window.location().hash().ok())
        .unwrap_or_default();
    match hash.strip_prefix('#').unwrap_or(&hash) {
        "" => "/".to_owned(),
        route => route.to_owned(),
    }
}

fn environment() -> Environment {
    Environment {
        locale: locale(),
        timezone: timezone(),
        reduced_motion: reduced_motion(),
        platform: Platform::Web,
    }
}

/// Listeners that live as long as the event subscription. The time zone has
/// no change event; it is compared whenever the tab regains focus.
fn browser_listeners(events: &Rc<EventHub>) -> Vec<Listener> {
    let Some(window) = web_sys::window() else {
        return Vec::new();
    };
    let last = Rc::new(RefCell::new(environment()));
    let environment_changed = {
        let events = events.clone();
        move |_: web_sys::Event| {
            let now = environment();
            if *last.borrow() != now {
                *last.borrow_mut() = now.clone();
                events.publish(HostEvent::EnvironmentChanged(now));
            }
        }
    };
    let mut listeners = Vec::new();
    let mut listen = |target: &web_sys::EventTarget,
                      event: &'static str,
                      callback: Box<dyn FnMut(web_sys::Event)>| {
        if let Ok(listener) = Listener::new(target, event, callback) {
            listeners.push(listener);
        }
    };
    listen(&window, "hashchange", {
        let events = events.clone();
        Box::new(move |_| events.publish(HostEvent::Route(current_route())))
    });
    listen(
        &window,
        "languagechange",
        Box::new(environment_changed.clone()),
    );
    listen(&window, "focus", Box::new(environment_changed.clone()));
    if let Ok(Some(query)) = window.match_media(REDUCED_MOTION_QUERY) {
        listen(&query, "change", Box::new(environment_changed));
    }
    listeners
}

/// Calls `navigator.<name>(arguments)` when this browser has it. The badging
/// methods exist only where the page can show a badge.
fn call_navigator(name: &str, arguments: &[JsValue]) -> Option<JsValue> {
    let navigator = web_sys::window()?.navigator();
    let method: Function = Reflect::get(&navigator, &name.into())
        .ok()?
        .dyn_into()
        .ok()?;
    let arguments = arguments.iter().collect::<js_sys::Array>();
    method.apply(&navigator, &arguments).ok()
}

impl Runtime for WebRuntime {
    fn window_status(&self, status: WindowStatus) -> Result<(), HostError> {
        // The badge carries the task count where the browser can show one
        // (an installed web app); a tab without badging shows nothing more.
        let pending = if status.task_count == 0 {
            call_navigator("clearAppBadge", &[])
        } else {
            call_navigator("setAppBadge", &[JsValue::from(status.task_count)])
        };
        if let Some(promise) = pending.and_then(|value| value.dyn_into::<js_sys::Promise>().ok()) {
            // A refusal outside an installed app is expected and harmless;
            // awaiting it keeps it from surfacing as an unhandled rejection.
            wasm_bindgen_futures::spawn_local(async move {
                let _ = JsFuture::from(promise).await;
            });
        }
        Ok(())
    }

    /// Keeps the newest tree and publishes it to the window (see
    /// [`WebRuntime::attach_window`]); a tree sent before the window is
    /// attached is published when it is.
    fn accessibility_update(&self, update: accesskit::TreeUpdate) -> Result<(), HostError> {
        *self.accessibility.pending.borrow_mut() = Some(update);
        self.accessibility.schedule();
        Ok(())
    }

    fn capabilities(&self) -> Vec<Capability> {
        crate::CAPABILITIES.to_vec()
    }

    fn events(&self) -> HostStream<HostEvent> {
        let events = self.events.clone();
        self.events.subscribe(move || browser_listeners(&events))
    }

    fn lifecycle(&self, action: Lifecycle) -> HostFuture<()> {
        Box::pin(self.clone().perform(action))
    }

    fn notify(&self, notification: Notification) -> HostFuture<()> {
        let runtime = self.clone();
        Box::pin(async move {
            let permission = match web_sys::Notification::permission() {
                NotificationPermission::Default => {
                    let asked = web_sys::Notification::request_permission()
                        .map_err(|error| js::host_error(&error))?;
                    JsFuture::from(asked)
                        .await
                        .map_err(|error| js::host_error(&error))?
                        .as_string()
                        .unwrap_or_default()
                }
                NotificationPermission::Granted => "granted".into(),
                _ => "denied".into(),
            };
            if permission != "granted" {
                return Err(HostError::Denied);
            }
            runtime.show(notification)
        })
    }

    fn developer_event(&self, name: &'static str, props: serde_json::Value) {
        {
            let mut pending = self.developer_events.pending.borrow_mut();
            if pending.len() >= MAX_PENDING_DEVELOPER_EVENTS {
                pending.remove(0);
            }
            pending.push(serde_json::json!({
                "event": name,
                "ts": js_sys::Date::new_0().to_iso_string().as_string(),
                "props": props,
            }));
        }
        if !self.developer_events.scheduled.replace(true) {
            let events = Rc::downgrade(&self.developer_events);
            let transport = self.transport.clone();
            let timer = Timeout::new(DEVELOPER_EVENT_BATCH_MILLISECONDS, move || {
                if let Some(events) = events.upgrade() {
                    events.flush(&transport);
                }
            });
            *self.developer_events.flush.borrow_mut() = timer.ok();
        }
    }
}

/// Opens a route of this client in a new tab, which becomes its own host
/// view with the same cookie.
fn open_tab(route: &str) -> Result<(), HostError> {
    if !route.starts_with('/') {
        return Err(HostError::InvalidInput(format!(
            "a route starts with '/': {route:?}"
        )));
    }
    js::window()?
        .open_with_url_and_target(&format!("/#{route}"), "_blank")
        .map_err(|error| js::host_error(&error))?
        .map(drop)
        .ok_or(HostError::Denied)
}

/// Browsers close only tabs that a script opened.
fn close_tab() -> Result<(), HostError> {
    let window = js::window()?;
    window.close().map_err(|error| js::host_error(&error))?;
    if window.closed().unwrap_or(false) {
        Ok(())
    } else {
        Err(HostError::Unsupported)
    }
}

#[cfg(test)]
mod tests;
