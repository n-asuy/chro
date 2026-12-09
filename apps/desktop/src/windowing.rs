//! Multi-window coordinator matching the pinned desktop `WindowPool` and
//! `open_project_window` command.
//!
//! Window handles stay on GPUI's foreground thread. The process-wide backend
//! is supplied separately by [`crate::host::services::BackendBroker`], so opening a
//! project window never creates a second server runtime.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{px, size, AnyWindowHandle, App, Entity, WindowOptions};

use ::shell::workspace_shell::{
    normalize_route_path, normalize_workspace_path_for_key, OpenProjectWindow,
};
use ::shell::{ChroShell, ShellOptions};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenProjectWindowResult {
    pub action: OpenProjectWindowAction,
    pub window_id: String,
    /// The pinned WindowPool closes a workspace-less source after focusing an
    /// already-open workspace. The source shell performs its own flush and
    /// accessibility teardown before removing the native window.
    pub close_empty_source: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenProjectWindowAction {
    Focused,
    ReusedCurrent,
    Opened,
}

#[derive(Clone)]
struct WindowRecord {
    id: String,
    handle: AnyWindowHandle,
    workspace_path: Option<String>,
    workspace_key: Option<String>,
    label: String,
    focused: bool,
    status: crate::tray::TrayStatus,
    task_count: u32,
}

thread_local! {
    static WINDOWS: RefCell<Vec<WindowRecord>> = const { RefCell::new(Vec::new()) };
    static EDGE_HIDDEN: RefCell<std::collections::BTreeSet<String>> = const { RefCell::new(std::collections::BTreeSet::new()) };
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OpenDisposition {
    Focus {
        window_id: String,
        close_empty_source: bool,
    },
    ReuseCurrent,
    OpenNew,
}

pub fn register(id: String, handle: AnyWindowHandle, workspace_path: Option<String>) {
    if ::shell::edge::is_auxiliary(&id) {
        return;
    }
    let workspace_key = workspace_path
        .as_deref()
        .and_then(normalize_workspace_path_for_key);
    let label = workspace_label(workspace_path.as_deref());
    WINDOWS.with(|windows| {
        let mut windows = windows.borrow_mut();
        windows.retain(|record| record.id != id);
        windows.push(WindowRecord {
            id,
            handle,
            workspace_path,
            workspace_key,
            label,
            focused: false,
            status: crate::tray::TrayStatus::Waiting,
            task_count: 0,
        });
    });
}

pub fn unregister(id: &str) {
    WINDOWS.with(|windows| windows.borrow_mut().retain(|record| record.id != id));
    WINDOW_SERVICES.with(|windows| windows.borrow_mut().remove(id));
    refresh_native_tray();
}

/// Remove a closed GPUI window from the live registry. The native
/// accessibility adapter is detached before this is called, so AppKit cannot
/// retain a content view whose GPUI handle has already been destroyed.
pub fn unregister_on_close(id: &str) {
    unregister(id);
}

/// Ask the platform window manager to close the window on its next event-loop
/// turn. Calling [`gpui::Window::remove_window`] from a menu/key action only
/// removes GPUI's handle; on macOS that can leave an AppKit window behind, and
/// the rest of the native input callback then observes a stale active handle.
/// A native close request follows GPUI's normal `on_window_should_close` and
/// platform `on_close` path instead.
pub fn request_native_close(window: &mut gpui::Window, _cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        use raw_window_handle::RawWindowHandle;

        let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
            window.remove_window();
            return;
        };
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            window.remove_window();
            return;
        };
        let native_view = handle.ns_view.as_ptr() as usize;
        dispatch::Queue::main().exec_async(move || {
            use objc2::runtime::AnyObject;

            // SAFETY: GPUI owns this live NSView until the main-queue native
            // close completes. `performClose:` runs AppKit's ordinary close
            // path, including the registered should-close and close hooks.
            let view = native_view as *mut AnyObject;
            let native_window: *mut AnyObject = unsafe { objc2::msg_send![view, window] };
            if !native_window.is_null() {
                let sender = std::ptr::null_mut::<AnyObject>();
                let _: () = unsafe { objc2::msg_send![native_window, performClose: sender] };
            }
        });
    }

    #[cfg(target_os = "windows")]
    {
        use raw_window_handle::RawWindowHandle;
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};

        let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(window) else {
            window.remove_window();
            return;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            window.remove_window();
            return;
        };
        let hwnd = handle.hwnd.get();
        // SAFETY: WM_CLOSE is posted to the still-live HWND and is handled
        // asynchronously by GPUI's normal Windows close procedure.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(hwnd as *mut std::ffi::c_void)),
                WM_CLOSE,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        window.remove_window();
    }
}

pub fn set_active(id: &str, active: bool) {
    WINDOWS.with(|windows| {
        for record in windows.borrow_mut().iter_mut() {
            if active {
                record.focused = record.id == id;
            } else if record.id == id {
                record.focused = false;
            }
        }
    });
}

pub fn set_workspace(id: &str, workspace_path: Option<String>) {
    WINDOWS.with(|windows| {
        let mut windows = windows.borrow_mut();
        let Some(record) = windows.iter_mut().find(|record| record.id == id) else {
            return;
        };
        record.workspace_key = workspace_path
            .as_deref()
            .and_then(normalize_workspace_path_for_key);
        record.label = workspace_label(workspace_path.as_deref());
        record.workspace_path = workspace_path;
    });
}

/// Points window `id`'s worktree watcher at `workspace_path`, the root of
/// the project it now shows. A window whose services have not started yet
/// attaches its workspace when they start.
pub fn attach_workspace_watcher(
    id: &str,
    workspace_path: Option<&str>,
    metrics: &::shell::metrics::LaunchMetrics,
) {
    let selection = workspace_path.map_or_else(file_index::FileIndexSelection::default, |path| {
        file_index::FileIndexSelection::single(path)
    });
    WINDOW_SERVICES.with(|windows| {
        let mut windows = windows.borrow_mut();
        let Some(services) = windows.get_mut(id) else {
            return;
        };
        if metrics.is_enabled() {
            metrics.mark("project_watcher_attach_started_ms");
        }
        if let Err(error) = services.indexer.attach(selection) {
            tracing::warn!(target: "watcher", %error, "project switch watcher attach failed");
        }
        if metrics.is_enabled() {
            metrics.mark("project_watcher_attach_finished_ms");
        }
    });
}

pub fn update_runtime(id: &str, status: crate::tray::TrayStatus, task_count: u32) {
    WINDOWS.with(|windows| {
        if let Some(record) = windows
            .borrow_mut()
            .iter_mut()
            .find(|record| record.id == id)
        {
            record.status = status;
            record.task_count = task_count;
        }
    });
}

pub fn focus_window(id: &str, cx: &mut App) -> bool {
    let handle = WINDOWS.with(|windows| {
        windows
            .borrow()
            .iter()
            .find(|record| record.id == id)
            .map(|record| record.handle)
    });
    let Some(handle) = handle else {
        return false;
    };
    ::shell::activation::app(cx);
    let was_hidden = EDGE_HIDDEN.with(|hidden| hidden.borrow_mut().remove(id));
    handle
        .update(cx, |_view, window, _cx| {
            if was_hidden {
                crate::host::edge::native::reveal_window(window);
            }
            ::shell::activation::window(window)
        })
        .is_ok()
}

pub fn focus_first_window(cx: &mut App) -> bool {
    restore_from_edge(cx);
    let ids = WINDOWS.with(|windows| {
        let windows = windows.borrow();
        let mut records = windows.iter().collect::<Vec<_>>();
        records.sort_by_key(|record| !record.focused);
        records
            .into_iter()
            .map(|record| record.id.clone())
            .collect::<Vec<_>>()
    });
    for id in ids {
        if focus_window(&id, cx) {
            return true;
        }
        // Discard a stale record before the caller creates a replacement.
        unregister(&id);
    }
    false
}

/// Match the pinned tray click contract: a single window is surfaced, while
/// multiple windows only refresh the chooser and require an explicit menu
/// selection. No guessed `primary` label is used.
pub fn focus_from_tray(cx: &mut App) -> bool {
    let ids = WINDOWS.with(|windows| {
        windows
            .borrow()
            .iter()
            .map(|record| record.id.clone())
            .collect::<Vec<_>>()
    });
    let Some(id) = tray_click_target(&ids) else {
        if ids.len() > 1 {
            refresh_native_tray();
        }
        return false;
    };
    if focus_window(&id, cx) {
        true
    } else {
        unregister(&id);
        false
    }
}

fn tray_click_target(ids: &[String]) -> Option<String> {
    (ids.len() == 1).then(|| ids[0].clone())
}

/// Write what every window still holds before the app exits: unsaved file
/// edits and queued UI state. GPUI waits on the returned future for at most
/// its shutdown timeout.
pub fn flush_writes_for_quit(cx: &mut App) -> impl std::future::Future<Output = ()> {
    let mut handles = WINDOWS.with(|windows| {
        windows
            .borrow()
            .iter()
            .map(|record| record.handle)
            .collect::<Vec<_>>()
    });
    if let Some(edge) = crate::host::edge::window_handle() {
        handles.push(edge.into());
    }
    let flushes = handles
        .into_iter()
        .filter_map(|handle| handle.downcast::<ChroShell>())
        .filter_map(|handle| {
            handle
                .update(cx, |shell, _window, cx| shell.flush_writes_for_quit(cx))
                .ok()
        })
        .collect::<Vec<_>>();
    async move {
        futures::future::join_all(flushes).await;
    }
}

pub fn main_in_front() -> bool {
    WINDOWS.with(|windows| windows.borrow().iter().any(|record| record.focused))
}

/// Keep every main window alive, restoring precisely these windows when the
/// user returns. Closing into the edge must not run normal close teardown.
pub fn switch_to_edge(cx: &mut App) {
    if !crate::host::edge::exists() {
        return;
    }
    ::shell::edge::window_taken();
    let windows = WINDOWS.with(|windows| {
        windows
            .borrow()
            .iter()
            .map(|record| (record.id.clone(), record.handle))
            .collect::<Vec<_>>()
    });
    for (id, handle) in windows {
        let hidden = handle
            .update(cx, |_, window, _| {
                crate::host::edge::native::hide_window(window)
            })
            .unwrap_or(false);
        if hidden {
            set_active(&id, false);
            EDGE_HIDDEN.with(|hidden| {
                hidden.borrow_mut().insert(id);
            });
        }
    }
}

pub fn hide_close_into_edge(window: &mut gpui::Window) -> bool {
    if !crate::host::edge::exists() {
        return false;
    }
    let id = WINDOWS.with(|windows| {
        windows
            .borrow()
            .iter()
            .find(|record| record.handle == window.window_handle())
            .map(|record| record.id.clone())
    });
    let Some(id) = id else {
        return false;
    };
    ::shell::edge::window_taken();
    crate::host::edge::native::hide_window(window);
    set_active(&id, false);
    EDGE_HIDDEN.with(|hidden| {
        hidden.borrow_mut().insert(id);
    });
    true
}

pub fn restore_from_edge(cx: &mut App) {
    let hidden = EDGE_HIDDEN.with(|hidden| std::mem::take(&mut *hidden.borrow_mut()));
    for id in hidden {
        focus_window(&id, cx);
    }
}

/// Brings the main workspace window forward, out of the edge if it was
/// hidden there, and opens `route` in it: the focused workspace window, or
/// the first one.
pub fn show_in_main_window(route: &str, cx: &mut App) {
    let handle = WINDOWS.with(|windows| {
        let windows = windows.borrow();
        windows
            .iter()
            .find(|record| record.focused)
            .or_else(|| windows.first())
            .map(|record| record.handle)
    });
    restore_from_edge(cx);
    if let Some(handle) = handle.and_then(|handle| handle.downcast::<ChroShell>()) {
        let _ = handle.update(cx, |shell, window, cx| shell.open_route(route, window, cx));
    }
}

pub fn window_count() -> usize {
    WINDOWS.with(|windows| windows.borrow().len())
}

pub fn refresh_native_tray() {
    if let Err(error) = crate::tray::update(initial_tray_snapshot()) {
        tracing::warn!(%error, "failed to update system tray");
    }
}

pub fn initial_tray_snapshot() -> crate::tray::TraySnapshot {
    WINDOWS.with(|windows| {
        let mut records = windows.borrow().clone();
        records.sort_by(|left, right| {
            right
                .focused
                .cmp(&left.focused)
                .then_with(|| left.label.to_lowercase().cmp(&right.label.to_lowercase()))
                .then_with(|| left.id.cmp(&right.id))
        });
        let status = records
            .iter()
            .map(|record| record.status)
            .max_by_key(|status| match status {
                crate::tray::TrayStatus::Connected => 0,
                crate::tray::TrayStatus::Waiting => 1,
                crate::tray::TrayStatus::Error => 2,
            })
            .unwrap_or(crate::tray::TrayStatus::Waiting);
        crate::tray::TraySnapshot {
            task_count: records
                .iter()
                .map(|record| record.task_count)
                .max()
                .unwrap_or(0),
            status,
            windows: records
                .into_iter()
                .map(|record| crate::tray::TrayWindow {
                    id: record.id,
                    label: record.label,
                    focused: record.focused,
                })
                .collect(),
        }
    })
}

fn disposition(
    source_window_id: &str,
    workspace_path: &str,
    reuse_current: bool,
) -> OpenDisposition {
    let target_key = normalize_workspace_path_for_key(workspace_path);
    WINDOWS.with(|windows| {
        let windows = windows.borrow();
        let records = windows
            .iter()
            .map(|record| {
                (
                    record.id.as_str(),
                    record.workspace_key.as_deref(),
                    record.workspace_path.is_none(),
                )
            })
            .collect::<Vec<_>>();
        disposition_for_records(
            &records,
            source_window_id,
            target_key.as_deref(),
            reuse_current,
        )
    })
}

fn disposition_for_records(
    records: &[(&str, Option<&str>, bool)],
    source_window_id: &str,
    target_key: Option<&str>,
    reuse_current: bool,
) -> OpenDisposition {
    if let Some(existing) = records
        .iter()
        .find(|(_, workspace_key, _)| *workspace_key == target_key && target_key.is_some())
    {
        let close_empty_source = existing.0 != source_window_id
            && records
                .iter()
                .find(|(id, _, _)| *id == source_window_id)
                .is_some_and(|(_, _, empty)| *empty);
        return OpenDisposition::Focus {
            window_id: existing.0.to_owned(),
            close_empty_source,
        };
    }
    if reuse_current
        && records
            .iter()
            .find(|(id, _, _)| *id == source_window_id)
            .is_some_and(|(_, _, empty)| *empty)
    {
        OpenDisposition::ReuseCurrent
    } else {
        OpenDisposition::OpenNew
    }
}

pub fn open_project_window(
    source_window_id: &str,
    request: &OpenProjectWindow,
    cx: &mut App,
) -> Result<OpenProjectWindowResult, String> {
    let workspace_path = request.workspace_path.trim();
    if workspace_path.is_empty() {
        return Err("A workspace path is required.".into());
    }
    let route_path = normalize_route_path(request.route_path.as_deref());
    match disposition(
        source_window_id,
        workspace_path,
        request.reuse_current_window.unwrap_or(true),
    ) {
        OpenDisposition::Focus {
            window_id,
            close_empty_source,
        } => {
            if focus_window(&window_id, cx) {
                Ok(OpenProjectWindowResult {
                    action: OpenProjectWindowAction::Focused,
                    window_id,
                    close_empty_source,
                })
            } else {
                // Match the pinned command's fallthrough: a stale pool entry
                // is discarded, then an empty source may still be reused.
                unregister(&window_id);
                open_project_window(source_window_id, request, cx)
            }
        }
        OpenDisposition::ReuseCurrent => {
            // Reserve the key before asynchronous project hydration so two
            // near-simultaneous requests cannot open duplicate windows.
            set_workspace(source_window_id, Some(workspace_path.to_owned()));
            Ok(OpenProjectWindowResult {
                action: OpenProjectWindowAction::ReusedCurrent,
                window_id: source_window_id.to_owned(),
                close_empty_source: false,
            })
        }
        OpenDisposition::OpenNew => open_new_window(workspace_path.to_owned(), route_path, cx),
    }
}

/// Recreate the canonical primary window after the user has closed the last
/// window but kept the macOS application alive in the Dock.  The process-wide
/// backend broker deliberately survives the close, so the replacement window
/// attaches to the existing sidecar instead of launching a duplicate.
pub fn reopen_primary_window(cx: &mut App) -> Result<(), String> {
    if focus_first_window(cx) {
        return Ok(());
    }
    let bounds = crate::window_state::initial_window_bounds(cx);
    let window = open_shell_window(
        ShellWindow {
            id: "primary".into(),
            bounds,
            workspace_path: None,
            route_path: None,
            previous_panic_report: None,
        },
        cx,
    )
    .map_err(|error| format!("reopen primary window: {error}"))?;
    let _ = window.update(cx, |_shell, window, _cx| {
        ::shell::activation::window(window)
    });
    start_window_services("primary", window, cx);
    refresh_native_tray();
    Ok(())
}

fn open_new_window(
    workspace_path: String,
    route_path: String,
    cx: &mut App,
) -> Result<OpenProjectWindowResult, String> {
    let window_id = format!("window-{}", uuid::Uuid::new_v4().simple());
    let bounds = crate::window_state::new_window_bounds(cx);
    let window = open_shell_window(
        ShellWindow {
            id: window_id.clone(),
            bounds,
            workspace_path: Some(workspace_path.clone()),
            route_path: Some(route_path.clone()),
            previous_panic_report: None,
        },
        cx,
    )
    .map_err(|error| format!("open project window: {error}"))?;
    let _ = window.update(cx, |_shell, window, _cx| {
        ::shell::activation::window(window)
    });
    start_window_services(&window_id, window, cx);
    tracing::debug!(%route_path, %workspace_path, %window_id, "opened project window");
    Ok(OpenProjectWindowResult {
        action: OpenProjectWindowAction::Opened,
        window_id,
        close_empty_source: false,
    })
}

/// A local path with its symlinks resolved, or as given when it cannot be.
fn canonical_path(path: &std::path::Path) -> std::path::PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// No platform shows a system title bar: macOS overlays its traffic lights
/// on the shell's title bar, which draws everything else.
fn titlebar_options() -> gpui::TitlebarOptions {
    gpui::TitlebarOptions {
        title: Some("Chro".into()),
        appears_transparent: true,
        traffic_light_position: Some(gpui::point(px(16.0), px(15.0))),
    }
}

/// A workspace window's options. The shell owns every title-bar press: its
/// drag regions move the window themselves, so macOS must not also drag it
/// natively from a press on a tab or a button lying in the title bar.
fn shell_window_options(bounds: gpui::WindowBounds) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(bounds),
        window_min_size: Some(size(px(1100.0), px(720.0))),
        // AccessKit's native subclass adapters must be attached before
        // the window is ever shown or focused.
        show: false,
        focus: false,
        titlebar: Some(titlebar_options()),
        app_owns_titlebar_drag: true,
        window_decorations: decorations(),
        ..Default::default()
    }
}

/// Linux asks the window manager to let the shell draw the frame. Elsewhere
/// the title bar options alone decide the chrome.
fn decorations() -> Option<gpui::WindowDecorations> {
    cfg!(any(target_os = "linux", target_os = "freebsd")).then_some(gpui::WindowDecorations::Client)
}

/// A workspace window to open.
pub struct ShellWindow {
    pub id: String,
    pub bounds: gpui::WindowBounds,
    pub workspace_path: Option<String>,
    pub route_path: Option<String>,
    pub previous_panic_report: Option<String>,
}

thread_local! {
    /// Each open window's attachment to the backend; dropping it detaches
    /// the window's drivers.
    static WINDOW_SERVICES: RefCell<std::collections::HashMap<String, crate::host::services::RuntimeServices>> =
        RefCell::default();
}

/// The host view's options for a window built in `open_window`'s closure.
pub fn shell_options(
    id: &str,
    workspace_path: Option<String>,
    route_path: Option<String>,
    previous_panic_report: Option<String>,
    window: &mut gpui::Window,
    cx: &mut App,
) -> (ShellOptions, Rc<crate::host::DesktopHost>) {
    let services = crate::host::DesktopServices::global(cx);
    let host = Rc::new(crate::host::DesktopHost::new(
        services.clone(),
        cx.to_async(),
        window,
        id.to_owned(),
    ));
    let stored_workspace_ui = futures::executor::block_on(ui_core::host::Storage::load(
        &services.storage,
        ::shell::persistence::WORKSPACE_UI_KEY.into(),
    ))
    .unwrap_or_else(|error| {
        tracing::warn!(%error, "workspace UI state could not be read");
        None
    });
    let stored_beta_features = load_beta_features(&services.storage);
    let stored_edge_preferences = futures::executor::block_on(ui_core::host::Storage::load(
        &services.storage,
        ::shell::edge::PREFERENCES_KEY.into(),
    ))
    .unwrap_or_else(|error| {
        tracing::warn!(%error, "edge preferences could not be read");
        None
    });
    let options = ShellOptions {
        stored_workspace_ui,
        stored_beta_features,
        stored_edge_preferences,
        crash_report_location: Some(
            crate::runtime_diagnostics::reported_panic_path()
                .display()
                .to_string(),
        ),
        terminal_snapshot_directory: Some(settings::app_data_dir().join("terminal-snapshots")),
        performance: crate::host::perf_reports::DesktopPerformanceHost::from_environment()
            .map(|host| Rc::new(host) as Rc<dyn ::shell::performance_host::PerformanceHost>),
        canonical_path: Some(canonical_path),
        e2e: ::shell::shell::E2eHooks {
            render_panic: std::env::var_os("CHRO_E2E_RENDER_PANIC").is_some(),
            native_editor_fallback: std::env::var_os("CHRO_E2E_NATIVE_EDITOR_FALLBACK").is_some(),
        },
        edge_platform: Some(Rc::new(crate::host::edge::DesktopEdgePlatform)),
        app_settings: settings::AppSettings::load_minimal(),
        metrics: services.process.metrics.clone(),
        previous_panic_report,
        window_id: id.to_owned(),
        initial_workspace_path: workspace_path,
        initial_route_path: route_path,
    };
    (options, host)
}

/// The stored beta switches. A profile whose older settings file kept
/// switches turned off has them moved into storage the first time.
fn load_beta_features(
    storage: &crate::host::storage::DesktopStorage,
) -> Option<ui_core::host::StoredValue> {
    use ui_core::host::Storage as _;
    let key = ::shell::beta_features::BETA_FEATURES_KEY;
    let stored = futures::executor::block_on(storage.load(key.into())).unwrap_or_else(|error| {
        tracing::warn!(%error, "beta switches could not be read");
        None
    });
    if stored.is_some() {
        return stored;
    }
    let legacy = settings::AppSettings::load_minimal().disabled_beta_features;
    if legacy.is_empty() {
        return None;
    }
    let bytes = ::shell::beta_features::Switches::disabled(legacy).to_bytes();
    match futures::executor::block_on(storage.compare_and_swap(ui_core::host::StorageWrite {
        key: key.into(),
        expected_revision: None,
        bytes: bytes.clone(),
    })) {
        Ok(revision) => Some(ui_core::host::StoredValue { bytes, revision }),
        Err(error) => {
            tracing::warn!(%error, "older beta switches could not be moved");
            None
        }
    }
}

/// Opens a workspace window: its shell over a fresh host view, its close
/// handling and registry entry, and, once visible, its services.
pub fn open_shell_window(
    spec: ShellWindow,
    cx: &mut App,
) -> anyhow::Result<gpui::WindowHandle<ChroShell>> {
    let ShellWindow {
        id,
        bounds,
        workspace_path,
        route_path,
        previous_panic_report,
    } = spec;
    let window = cx.open_window(shell_window_options(bounds), {
        let id = id.clone();
        let workspace_path = workspace_path.clone();
        move |window, cx| {
            let (options, host) = shell_options(
                &id,
                workspace_path.clone(),
                route_path.clone(),
                previous_panic_report.clone(),
                window,
                cx,
            );
            let shell: Entity<ChroShell> =
                ::shell::open(host.clone(), host.surface_mount(), options, window, cx);
            // The window's bounds are restored at the next launch.
            shell.update(cx, |_, cx| {
                cx.observe_window_bounds(window, |_, window, cx| {
                    crate::window_state::queue(window.window_bounds());
                    // Entering or leaving fullscreen changes the menu.
                    crate::native_menu::sync_window_menu(window, cx);
                })
                .detach()
            });
            register(id.clone(), window.window_handle(), workspace_path.clone());
            let api = shell.read(cx).api();
            let close_shell = shell.downgrade();
            let closing_id = id.clone();
            window.on_window_should_close(cx, move |window, cx| {
                if hide_close_into_edge(window) {
                    return false;
                }
                if close_shell
                    .update(cx, |shell, cx| shell.prepare_window_close(window, cx))
                    .is_err()
                {
                    api.request_ui_flush();
                }
                crate::window_state::flush(window.window_bounds());
                host.runtime().detach_accessibility();
                unregister_on_close(&closing_id);
                true
            });
            shell
        }
    })?;
    Ok(window)
}

/// Attaches a visible window to the process backend, detects the agent
/// tools on this machine for it, and starts its shell's loops.
pub fn start_window_services(id: &str, window: gpui::WindowHandle<ChroShell>, cx: &mut App) {
    let services = crate::host::DesktopServices::global(cx);
    let Ok((api, indexer)) = window.update(cx, |shell, _window, cx| {
        shell.start_services(cx);
        (
            shell.api(),
            crate::worktree_watchers::attach(&shell.workspace),
        )
    }) else {
        return;
    };
    let attached = crate::host::services::RuntimeServices::spawn_after_window_visible(
        services.process.metrics.clone(),
        indexer,
        api,
        services.process.broker.clone(),
    );
    if attached.serves_host_api {
        let _ = window.update(cx, |shell, _window, _cx| shell.keep_backend_drivers());
    }
    WINDOW_SERVICES.with(|windows| windows.borrow_mut().insert(id.to_owned(), attached));
    let detection = cx
        .background_executor()
        .spawn(async { settings::ToolStatusCache::detect() });
    cx.spawn(async move |cx| {
        let tools = detection.await;
        let _ = window.update(cx, |shell, _window, cx| shell.set_tool_status(tools, cx));
    })
    .detach();
}

fn workspace_basename(workspace_path: &str) -> Option<String> {
    let normalized = workspace_path.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    let last = trimmed.rsplit('/').next().unwrap_or(trimmed);
    (!last.is_empty()).then(|| last.to_owned())
}

fn workspace_label(workspace_path: Option<&str>) -> String {
    workspace_path
        .and_then(workspace_basename)
        .unwrap_or_else(|| "Workspace".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_platform_shows_a_system_title_bar() {
        let options = titlebar_options();
        assert!(options.appears_transparent);
        assert_eq!(options.title, Some("Chro".into()));
        assert_eq!(
            decorations(),
            cfg!(any(target_os = "linux", target_os = "freebsd"))
                .then_some(gpui::WindowDecorations::Client)
        );
    }

    #[test]
    fn title_bar_presses_belong_to_the_shell() {
        let options = shell_window_options(gpui::WindowBounds::Windowed(gpui::Bounds::default()));
        assert!(options.app_owns_titlebar_drag);
        assert!(options.is_movable);
    }

    #[test]
    fn window_labels_match_the_pinned_pool() {
        assert_eq!(workspace_basename("C:\\work\\chro\\"), Some("chro".into()));
        assert_eq!(workspace_label(None), "Workspace");
        assert_eq!(workspace_label(Some("/work/chro/")), "chro");
    }

    #[test]
    fn disposition_matches_focus_close_reuse_and_new_window_contract() {
        let records = [("empty", None, true), ("active", Some("/work/chro"), false)];
        assert_eq!(
            disposition_for_records(&records, "empty", Some("/work/chro"), true),
            OpenDisposition::Focus {
                window_id: "active".into(),
                close_empty_source: true,
            }
        );
        assert_eq!(
            disposition_for_records(&records, "active", Some("/work/chro"), true),
            OpenDisposition::Focus {
                window_id: "active".into(),
                close_empty_source: false,
            }
        );
        assert_eq!(
            disposition_for_records(&records, "empty", Some("/work/other"), true),
            OpenDisposition::ReuseCurrent
        );
        assert_eq!(
            disposition_for_records(&records, "empty", Some("/work/other"), false),
            OpenDisposition::OpenNew
        );
    }

    #[test]
    fn tray_click_focuses_only_a_single_unambiguous_window() {
        assert_eq!(tray_click_target(&[]), None);
        assert_eq!(
            tray_click_target(&["primary".into()]),
            Some("primary".into())
        );
        assert_eq!(
            tray_click_target(&["primary".into(), "workspace-2".into()]),
            None
        );
    }
}
