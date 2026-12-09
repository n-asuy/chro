//! Attaches shared UI's accessibility tree to the platform window. The
//! pinned GPUI release predates built-in accessibility integration, so the
//! tree the shell publishes (`Runtime::accessibility_update`) is served to
//! AccessKit's native adapter. The bridge is lazy (the OS asks for the first
//! tree), diff-suppressed, and event driven; it does not poll while
//! assistive technology is inactive. Requests go back to the shell as
//! `HostEvent::AccessibilityAction`.

use std::sync::{Arc, Mutex, MutexGuard};

use accesskit::{ActionHandler, ActionRequest, ActivationHandler, TreeUpdate};
use futures::channel::mpsc;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeTreeProbe {
    pub platform_roots: usize,
    pub root_children: usize,
}

#[derive(Clone)]
struct SharedTree(Arc<Mutex<TreeUpdate>>);

impl SharedTree {
    fn new(update: TreeUpdate) -> Self {
        Self(Arc::new(Mutex::new(update)))
    }

    fn lock(&self) -> MutexGuard<'_, TreeUpdate> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

struct InitialTreeHandler(SharedTree);

impl ActivationHandler for InitialTreeHandler {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        Some(self.0.lock().clone())
    }
}

struct NativeActionHandler {
    sender: mpsc::UnboundedSender<ActionRequest>,
}

impl ActionHandler for NativeActionHandler {
    fn do_action(&mut self, request: ActionRequest) {
        let _ = self.sender.unbounded_send(request);
    }
}

#[cfg(target_os = "macos")]
type NativeAdapter = accesskit_macos::SubclassingAdapter;
#[cfg(target_os = "windows")]
type NativeAdapter = accesskit_windows::SubclassingAdapter;
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
struct NativeAdapter;

/// The empty application root a window serves before the shell's first
/// tree.
fn initial_tree() -> TreeUpdate {
    shell::accessibility::AccessibilitySnapshot::initial_root()
        .update()
        .clone()
}

pub struct AccessibilityBridge {
    shared: SharedTree,
    adapter: Option<NativeAdapter>,
}

impl AccessibilityBridge {
    pub fn install(
        window: &gpui::Window,
        sender: mpsc::UnboundedSender<ActionRequest>,
    ) -> Result<Self, String> {
        let shared = SharedTree::new(initial_tree());
        let activation = InitialTreeHandler(shared.clone());
        let actions = NativeActionHandler { sender };
        let adapter = install_native_adapter(window, activation, actions)?;
        Ok(Self { shared, adapter })
    }

    pub fn detached() -> Self {
        Self {
            shared: SharedTree::new(initial_tree()),
            adapter: None,
        }
    }

    pub fn update(&mut self, update: TreeUpdate) {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let changed = *self.shared.lock() != update;
        *self.shared.lock() = update;
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if let Some(adapter) = self.adapter.as_mut().filter(|_| changed) {
            let update = self.shared.lock().clone();
            if let Some(events) = adapter.update_if_active(move || update) {
                events.raise();
            }
        }
    }

    pub fn set_window_focused(&mut self, focused: bool) {
        #[cfg(target_os = "macos")]
        if let Some(adapter) = self.adapter.as_mut() {
            if let Some(events) = adapter.update_view_focus_state(focused) {
                events.raise();
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = focused;
    }

    /// Restore the native view's original class before GPUI tears the window
    /// down. `SubclassingAdapter` retains the AppKit content view while it is
    /// installed; allowing that retain to outlive `Window::remove_window`
    /// leaves a visible native window with no GPUI window behind it.
    pub fn detach(&mut self) {
        self.adapter.take();
    }

    /// Exercises the platform accessibility entry point from the owning UI
    /// thread. This is used by packaged smoke tests and developer diagnostics;
    /// unlike inspecting the in-memory snapshot, it proves that the native
    /// window subclass is serving the tree.
    pub fn native_tree_probe(&self, window: &gpui::Window) -> Result<NativeTreeProbe, String> {
        if self.adapter.is_none() {
            return Err("native accessibility adapter is not installed".into());
        }
        native_tree_probe(window)
    }
}

#[cfg(target_os = "macos")]
fn native_tree_probe(window: &gpui::Window) -> Result<NativeTreeProbe, String> {
    use objc2::runtime::AnyObject;

    let handle = HasWindowHandle::window_handle(window)
        .map_err(|error| format!("get native window handle: {error}"))?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return Err("GPUI returned a non-AppKit handle on macOS".into());
    };
    let view = handle.ns_view.as_ptr().cast::<AnyObject>();
    // SAFETY: The raw handle is GPUI's live NSView. AccessKit installed the
    // accessibilityChildren selector on its dynamic subclass before show.
    let children: *mut AnyObject = unsafe { objc2::msg_send![view, accessibilityChildren] };
    if children.is_null() {
        return Err("native accessibilityChildren returned nil".into());
    }
    let platform_roots: usize = unsafe { objc2::msg_send![children, count] };
    if platform_roots == 0 {
        return Err("native accessibilityChildren returned an empty root list".into());
    }
    let root: *mut AnyObject = unsafe { objc2::msg_send![children, objectAtIndex: 0usize] };
    if root.is_null() {
        return Err("native accessibility root object was nil".into());
    }
    let root_children: *mut AnyObject = unsafe { objc2::msg_send![root, accessibilityChildren] };
    if root_children.is_null() {
        return Err("native accessibility root children were nil".into());
    }
    let root_children: usize = unsafe { objc2::msg_send![root_children, count] };
    Ok(NativeTreeProbe {
        platform_roots,
        root_children,
    })
}

#[cfg(target_os = "windows")]
fn native_tree_probe(_window: &gpui::Window) -> Result<NativeTreeProbe, String> {
    // Windows UIA activation occurs through WM_GETOBJECT and therefore needs
    // an external UIA client. The adapter installation itself is still
    // covered by the hosted Windows smoke test.
    Err("Windows accessibility probing requires an external UIA client".into())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn native_tree_probe(_window: &gpui::Window) -> Result<NativeTreeProbe, String> {
    Err("native accessibility probing is unsupported on this platform".into())
}

#[cfg(target_os = "macos")]
fn install_native_adapter(
    window: &gpui::Window,
    activation: InitialTreeHandler,
    actions: NativeActionHandler,
) -> Result<Option<NativeAdapter>, String> {
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|error| format!("get native window handle: {error}"))?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return Err("GPUI returned a non-AppKit handle on macOS".into());
    };
    let view = handle.ns_view.as_ptr();
    // SAFETY: GPUI documents its AppKit raw handle as the retained native
    // NSView. The bridge is owned by the shell and dropped before the window.
    let adapter = unsafe { accesskit_macos::SubclassingAdapter::new(view, activation, actions) };
    Ok(Some(adapter))
}

#[cfg(target_os = "windows")]
fn install_native_adapter(
    window: &gpui::Window,
    activation: InitialTreeHandler,
    actions: NativeActionHandler,
) -> Result<Option<NativeAdapter>, String> {
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|error| format!("get native window handle: {error}"))?;
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return Err("GPUI returned a non-Win32 handle on Windows".into());
    };
    let hwnd = accesskit_windows::HWND(handle.hwnd.get() as *mut _);
    Ok(Some(accesskit_windows::SubclassingAdapter::new(
        hwnd, activation, actions,
    )))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn install_native_adapter(
    _window: &gpui::Window,
    _activation: InitialTreeHandler,
    _actions: NativeActionHandler,
) -> Result<Option<NativeAdapter>, String> {
    Ok(None)
}
