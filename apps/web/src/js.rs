//! Small bridges between browser values and host results.

use js_sys::Uint8Array;
use ui_core::host::{HostError, HostFuture};
use wasm_bindgen::{JsCast as _, JsValue, closure::Closure};

pub(crate) fn ready<T: 'static>(result: Result<T, HostError>) -> HostFuture<T> {
    Box::pin(futures::future::ready(result))
}

/// The page's window. Host adapters run on the page's main thread.
pub(crate) fn window() -> Result<web_sys::Window, HostError> {
    web_sys::window().ok_or_else(|| HostError::Io("no browser window in this context".into()))
}

pub(crate) fn document() -> Result<web_sys::Document, HostError> {
    window()?
        .document()
        .ok_or_else(|| HostError::Io("the window has no document".into()))
}

/// Copies bytes into a fresh, unshared JavaScript buffer. Wasm memory is a
/// `SharedArrayBuffer` in the threaded build, and fetch, WebSocket,
/// IndexedDB and the clipboard all refuse views of shared memory.
pub(crate) fn bytes_to_js(bytes: &[u8]) -> Uint8Array {
    let array = Uint8Array::new_with_length(u32::try_from(bytes.len()).unwrap_or(u32::MAX));
    array.copy_from(&bytes[..array.length() as usize]);
    array
}

pub(crate) fn bytes_from_js(value: &JsValue) -> Vec<u8> {
    Uint8Array::new(value).to_vec()
}

/// The `name` of a DOM exception or JavaScript error, such as `AbortError`.
pub(crate) fn error_name(value: &JsValue) -> Option<String> {
    js_sys::Reflect::get(value, &"name".into())
        .ok()
        .and_then(|name| name.as_string())
}

pub(crate) fn error_message(value: &JsValue) -> String {
    if let Some(error) = value.dyn_ref::<js_sys::Error>() {
        return format!("{}: {}", error.name(), error.message());
    }
    if let Some(exception) = value.dyn_ref::<web_sys::DomException>() {
        return format!("{}: {}", exception.name(), exception.message());
    }
    value.as_string().unwrap_or_else(|| format!("{value:?}"))
}

/// Maps a rejected browser operation: refusals by the user agent or the
/// user become `Denied`, aborts `Cancelled`, anything else an I/O error.
pub(crate) fn host_error(value: &JsValue) -> HostError {
    match error_name(value).as_deref() {
        Some("NotAllowedError" | "SecurityError") => HostError::Denied,
        Some("AbortError") => HostError::Cancelled,
        _ => HostError::Io(error_message(value)),
    }
}

/// A `setTimeout` that is cleared when dropped.
pub(crate) struct Timeout {
    id: i32,
    _callback: Closure<dyn FnMut()>,
}

impl Timeout {
    pub(crate) fn new(
        milliseconds: i32,
        callback: impl FnMut() + 'static,
    ) -> Result<Self, HostError> {
        let callback = Closure::<dyn FnMut()>::new(callback);
        let id = window()?
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                callback.as_ref().unchecked_ref(),
                milliseconds,
            )
            .map_err(|error| host_error(&error))?;
        Ok(Self {
            id,
            _callback: callback,
        })
    }
}

impl Drop for Timeout {
    fn drop(&mut self) {
        if let Some(window) = web_sys::window() {
            window.clear_timeout_with_handle(self.id);
        }
    }
}

/// An event listener that is removed when dropped.
pub(crate) struct Listener {
    target: web_sys::EventTarget,
    event: &'static str,
    callback: Closure<dyn FnMut(web_sys::Event)>,
}

impl Listener {
    pub(crate) fn new(
        target: &web_sys::EventTarget,
        event: &'static str,
        callback: impl FnMut(web_sys::Event) + 'static,
    ) -> Result<Self, HostError> {
        let callback = Closure::<dyn FnMut(web_sys::Event)>::new(callback);
        target
            .add_event_listener_with_callback(event, callback.as_ref().unchecked_ref())
            .map_err(|error| host_error(&error))?;
        Ok(Self {
            target: target.clone(),
            event,
            callback,
        })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.target.remove_event_listener_with_callback(
            self.event,
            self.callback.as_ref().unchecked_ref(),
        );
    }
}
