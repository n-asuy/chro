//! The desktop runtime behind `ui_core::host::Runtime`: one per window (its
//! host view), over process-wide services. It publishes the window's tray
//! status, serves its accessibility tree, carries its host events and runs
//! lifecycle actions with the desktop's window registry, backend
//! supervision, updater, CLI registration and skill installer.
//!
//! An action's work runs when its future is first polled, never inside the
//! `lifecycle` call: shared UI may call it from within its own update.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use futures::channel::mpsc;
use gpui::{AnyWindowHandle, AsyncApp};
use shell::updater::{UpdateRelease, UpdaterEvent, UPDATE_STATUS};
use ui_core::host::{
    AttentionStatus, Capability, HostError, HostEvent, HostFuture, HostStream, Lifecycle,
    Notification, Runtime, WindowStatus,
};

use gpui::AppContext as _;

use super::accessibility::AccessibilityBridge;
use super::services::{BackendBroker, OperatorWindows};
use ::shell::metrics::LaunchMetrics;

const UPDATE_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// All windows share a single check and the package it advertises.
#[derive(Default)]
struct Updates {
    last_check: Option<SystemTime>,
    checking: bool,
    downloading: bool,
    /// The release the last check found.
    release: Option<UpdateRelease>,
    /// The verified package the last download staged: version and path.
    staged: Option<(String, PathBuf)>,
}

impl Updates {
    fn begin_check(&mut self, now: SystemTime, manual: bool) -> bool {
        if self.checking {
            return false;
        }
        // Wall time includes sleep on macOS. A clock correction backwards
        // starts a fresh interval instead of blocking checks indefinitely.
        if !manual
            && (self.downloading
                || self.staged.is_some()
                || self.last_check.is_some_and(|last| {
                    now.duration_since(last)
                        .is_ok_and(|elapsed| elapsed < UPDATE_INTERVAL)
                }))
        {
            return false;
        }
        self.last_check = Some(now);
        self.checking = true;
        true
    }
}

/// Desktop services every window shares.
pub(crate) struct DesktopProcess {
    pub(crate) broker: BackendBroker,
    pub(crate) metrics: LaunchMetrics,
    updates_enabled: bool,
    updates: RefCell<Updates>,
    /// Every window's host events, for process-wide statuses.
    windows: RefCell<Vec<std::rc::Weak<HostEvents>>>,
    /// The live workspace windows the local operator API reaches.
    pub(crate) operator_windows: OperatorWindows,
    operator_api_started: std::cell::Cell<bool>,
}

impl DesktopProcess {
    pub(crate) fn new(broker: BackendBroker, metrics: LaunchMetrics) -> Self {
        Self {
            broker,
            metrics,
            updates_enabled: crate::updater::enabled(),
            updates: RefCell::default(),
            windows: RefCell::default(),
            operator_windows: OperatorWindows::default(),
            operator_api_started: std::cell::Cell::new(false),
        }
    }

    /// The first visible window, activation and the desktop's existing
    /// heartbeat all use the same deadline. Manual requests bypass the
    /// deadline or join a running check through its broadcast result.
    pub(crate) fn check_updates(self: &Rc<Self>, manual: bool, cx: &mut gpui::App) {
        if !self.updates_enabled
            || !self
                .updates
                .borrow_mut()
                .begin_check(SystemTime::now(), manual)
        {
            return;
        }
        let process = self.clone();
        cx.spawn(async move |_| {
            let result = match crate::external_io::spawn(crate::updater::check_for_update()) {
                Ok(task) => task
                    .await
                    .unwrap_or_else(|_| Err("The update check stopped.".into())),
                Err(error) => Err(error),
            };
            process.finish_check(result);
        })
        .detach();
    }

    fn finish_check(&self, result: Result<Option<UpdateRelease>, String>) {
        let mut updates = self.updates.borrow_mut();
        updates.checking = false;
        // Only a verified manifest can retract the cached download (including
        // a signed emergency disable). Transport errors leave it usable.
        let withdrawn = updates.release.is_some() && matches!(result, Ok(None));
        if let Ok(release) = &result {
            updates.release = release.clone();
        }
        drop(updates);
        let event = if withdrawn {
            UpdaterEvent::Withdrawn
        } else {
            UpdaterEvent::Checked { result }
        };
        self.publish_to_windows(&HostEvent::NativeResult {
            operation: UPDATE_STATUS.into(),
            json: serde_json::json!(event),
        });
    }

    /// Starts the local operator API the first time a window is visible, so
    /// it never competes with first paint; later calls do nothing. The
    /// server outlives every window and reaches whichever ones are open.
    pub(crate) fn start_operator_api(&self) {
        if self.operator_api_started.replace(true) {
            return;
        }
        super::services::serve_operator_api(self.operator_windows.clone(), self.broker.clone());
    }

    /// Publishes every change of the supervised backend's phase to every
    /// window's view for the life of the app.
    pub(crate) fn follow_backend(self: &Rc<Self>, cx: &mut gpui::App) {
        let mut states = self.broker.subscribe();
        let process = Rc::downgrade(self);
        cx.spawn(async move |_| {
            while states.changed().await.is_ok() {
                let Some(process) = process.upgrade() else {
                    break;
                };
                let status = backend_status(&states.borrow_and_update().phase);
                process.publish_to_windows(&status);
            }
        })
        .detach();
    }

    /// The supervised backend's phase as a host event.
    fn backend_status(&self) -> HostEvent {
        backend_status(&self.broker.subscribe().borrow().phase)
    }

    fn attach_window(&self, events: &Rc<HostEvents>) {
        self.windows.borrow_mut().push(Rc::downgrade(events));
    }

    fn publish_to_windows(&self, event: &HostEvent) {
        self.windows
            .borrow_mut()
            .retain(|events| match events.upgrade() {
                Some(events) => {
                    events.publish(event.clone());
                    true
                }
                None => false,
            });
    }
}

/// Shared UI's diagnostic summary with what only the desktop knows: its
/// native window count and whether a crash report is kept.
fn with_host_facts(runtime_summary: &str, window_count: usize, crash_report_kept: bool) -> String {
    let facts = serde_json::json!({
        "native_window_count": window_count,
        "crash_report_kept": crash_report_kept,
        "target_os": std::env::consts::OS,
        "target_arch": std::env::consts::ARCH,
    });
    match serde_json::from_str::<serde_json::Value>(runtime_summary) {
        Ok(serde_json::Value::Object(mut summary)) => {
            summary.insert("host".into(), facts);
            serde_json::to_string_pretty(&summary).unwrap_or_else(|_| runtime_summary.to_owned())
        }
        _ => format!("{runtime_summary}\n\nhost: {facts}"),
    }
}

/// `phase` as [`HostEvent::BackendStatus`].
fn backend_status(phase: &backend_protocol::BackendPhase) -> HostEvent {
    use backend_protocol::BackendPhase;
    use ui_core::host::{BACKEND_FAILED, BACKEND_IDLE, BACKEND_READY, BACKEND_STARTING};
    let (phase, message) = match phase {
        BackendPhase::Idle => (BACKEND_IDLE, None),
        BackendPhase::Starting => (BACKEND_STARTING, None),
        BackendPhase::Ready { .. } => (BACKEND_READY, None),
        BackendPhase::Failed { error } => (BACKEND_FAILED, Some(error.clone())),
    };
    HostEvent::BackendStatus {
        phase: phase.into(),
        message,
    }
}

/// The single subscriber of one host view's events.
#[derive(Default)]
pub(crate) struct HostEvents {
    subscriber: RefCell<Option<mpsc::UnboundedSender<Result<HostEvent, HostError>>>>,
}

impl HostEvents {
    /// Deliver `event` to the view's subscriber, if one is listening.
    pub(crate) fn publish(&self, event: HostEvent) {
        let mut subscriber = self.subscriber.borrow_mut();
        if subscriber
            .as_ref()
            .is_some_and(|sender| sender.unbounded_send(Ok(event)).is_err())
        {
            *subscriber = None;
        }
    }

    fn subscribe(&self) -> HostStream<HostEvent> {
        let mut slot = self.subscriber.borrow_mut();
        if slot.as_ref().is_some_and(|sender| !sender.is_closed()) {
            return Box::pin(futures::stream::once(futures::future::ready(Err(
                HostError::InvalidInput("host events already have a subscriber".into()),
            ))));
        }
        let (sender, receiver) = mpsc::unbounded();
        *slot = Some(sender);
        Box::pin(receiver)
    }
}

/// The runtime of one window.
#[derive(Clone)]
pub(crate) struct DesktopRuntime {
    process: Rc<DesktopProcess>,
    app: AsyncApp,
    window: AnyWindowHandle,
    window_id: String,
    events: Rc<HostEvents>,
    accessibility: Rc<RefCell<AccessibilityBridge>>,
    /// Set by `CHRO_ACCESSIBILITY_SELF_TEST`: the first published tree is
    /// read back through the platform entry point and the outcome logged,
    /// for packaged smoke tests.
    accessibility_probe_pending: std::cell::Cell<bool>,
}

impl DesktopRuntime {
    pub(crate) fn new(
        process: Rc<DesktopProcess>,
        app: AsyncApp,
        window: AnyWindowHandle,
        window_id: String,
        accessibility: AccessibilityBridge,
    ) -> Self {
        let events: Rc<HostEvents> = Rc::default();
        process.attach_window(&events);
        Self {
            process,
            app,
            window,
            window_id,
            events,
            accessibility: Rc::new(RefCell::new(accessibility)),
            accessibility_probe_pending: std::cell::Cell::new(
                std::env::var_os("CHRO_ACCESSIBILITY_SELF_TEST").is_some(),
            ),
        }
    }

    /// Where desktop producers (deep links, notification clicks, native
    /// results, accessibility requests) deliver this view's events.
    pub(crate) fn events(&self) -> Rc<HostEvents> {
        self.events.clone()
    }

    /// The view's single event subscription; its first event is the
    /// backend's current status.
    pub(crate) fn events_stream(&self) -> HostStream<HostEvent> {
        let stream = self.events.subscribe();
        self.events.publish(self.process.backend_status());
        if let Some(release) = self.process.updates.borrow().release.clone() {
            self.update_status(UpdaterEvent::Checked {
                result: Ok(Some(release)),
            });
        }
        stream
    }

    /// Restores the native view's class before GPUI tears the window down.
    pub(crate) fn detach_accessibility(&self) {
        self.accessibility.borrow_mut().detach();
    }

    fn native_result<T: serde::Serialize>(&self, operation: &str, result: &T) {
        match serde_json::to_value(result) {
            Ok(json) => self.events.publish(HostEvent::NativeResult {
                operation: operation.into(),
                json,
            }),
            Err(error) => tracing::error!(%error, operation, "native result encoding failed"),
        }
    }

    fn update_status(&self, event: UpdaterEvent) {
        self.native_result(UPDATE_STATUS, &event);
    }

    async fn perform(mut self, action: Lifecycle) -> Result<(), HostError> {
        match action {
            // The desktop shows a window when it opens it.
            Lifecycle::WindowVisible => Ok(()),
            Lifecycle::WindowActive(active) => {
                crate::windowing::set_active(&self.window_id, active);
                // Whether a main window is in front decides the edge's
                // presence, and the edge window's own focus its text entry.
                self.app.update(crate::host::edge::wake);
                self.accessibility.borrow_mut().set_window_focused(active);
                if active {
                    self.app.update(|cx| self.process.check_updates(false, cx));
                    self.process.operator_windows.activate(&self.window_id);
                    self.sync_menus();
                }
                Ok(())
            }
            Lifecycle::SetLocale { language } => {
                crate::native_menu::set_locale(ui_core::i18n::Locale::from_language_tag(&language));
                self.sync_menus();
                Ok(())
            }
            Lifecycle::OpenWindow {
                workspace,
                route,
                reuse_current,
            } => self.open_window(workspace, route, reuse_current),
            Lifecycle::CloseWindow => self
                .app
                .update_window(self.window, |_, window, cx| {
                    crate::windowing::request_native_close(window, cx)
                })
                .map_err(|_| HostError::StaleHandle(ui_core::host::Handle(0))),
            Lifecycle::HideToEdge => self.edge_only(crate::windowing::switch_to_edge),
            Lifecycle::RestoreFromEdge => self.edge_only(crate::windowing::restore_from_edge),
            Lifecycle::SetEdgeWindow { enabled } => {
                if !crate::host::edge::native::supported() {
                    return Err(HostError::Unsupported);
                }
                self.app.update(|cx| {
                    crate::host::edge::sync(enabled, cx);
                    cx.refresh_windows();
                });
                Ok(())
            }
            Lifecycle::ShowInMainWindow { route } => {
                self.app
                    .update(|cx| crate::windowing::show_in_main_window(&route, cx));
                Ok(())
            }
            Lifecycle::ResumeBackend => {
                self.process.broker.resume();
                Ok(())
            }
            Lifecycle::RestartBackend => {
                self.process.broker.request_restart();
                Ok(())
            }
            Lifecycle::ProbeCli => self.cli_registration(None).await,
            Lifecycle::RegisterCli => self.cli_registration(Some(true)).await,
            Lifecycle::UnregisterCli => self.cli_registration(Some(false)).await,
            Lifecycle::ProbeSkills => self.skill_install(true).await,
            Lifecycle::InstallSkills { dry_run } => self.skill_install(dry_run).await,
            // Desktop "Open in" applications are fixed per platform.
            Lifecycle::ProbeOpenIn => Ok(()),
            Lifecycle::CheckUpdate => {
                Self::require_updates()?;
                self.app.update(|cx| self.process.check_updates(true, cx));
                Ok(())
            }
            Lifecycle::DownloadUpdate => self.download_update().await,
            Lifecycle::InstallUpdate => self.install_update().await,
            Lifecycle::Quit => {
                self.app.update(crate::windowing::quit_application);
                Ok(())
            }
            Lifecycle::ExportDiagnostics { runtime_summary } => {
                self.export_diagnostics(runtime_summary).await
            }
            Lifecycle::SetWindowWorkspace { workspace } => {
                crate::windowing::set_workspace(&self.window_id, workspace);
                Ok(())
            }
            Lifecycle::PanicHandled => {
                crate::runtime_diagnostics::mark_current_panic_reported();
                Ok(())
            }
            Lifecycle::RevealLogs => {
                let logs = crate::runtime_diagnostics::logs_directory();
                self.app.update(|cx| cx.reveal_path(&logs));
                Ok(())
            }
        }
    }

    /// The menu bar follows this window while it is the active one.
    fn sync_menus(&mut self) {
        let _ = self.app.update_window(self.window, |_, window, cx| {
            crate::native_menu::sync_window_menu(window, cx)
        });
    }

    fn edge_only(&self, action: fn(&mut gpui::App)) -> Result<(), HostError> {
        if !crate::host::edge::native::supported() {
            return Err(HostError::Unsupported);
        }
        self.app.update(action);
        Ok(())
    }

    /// Focuses, reuses or opens a window for `workspace`. Reusing this
    /// window hands the workspace to its shell; focusing another window
    /// closes this one when it shows nothing.
    fn open_window(
        &self,
        workspace: String,
        route: String,
        reuse_current: bool,
    ) -> Result<(), HostError> {
        let request = ::shell::workspace_shell::OpenProjectWindow {
            workspace_path: workspace,
            route_path: Some(route),
            reuse_current_window: Some(reuse_current),
        };
        let window_id = self.window_id.clone();
        let source = self.window;
        self.app
            .update(|cx| {
                let result = crate::windowing::open_project_window(&window_id, &request, cx)?;
                if result.close_empty_source {
                    let _ = source.update(cx, |_, window, cx| {
                        crate::windowing::request_native_close(window, cx)
                    });
                } else if result.action == crate::windowing::OpenProjectWindowAction::ReusedCurrent
                {
                    if let Some(shell) = source.downcast::<::shell::shell::ChroShell>() {
                        let _ = shell.update(cx, |shell, _window, cx| {
                            shell.reuse_for_workspace(&request, cx)
                        });
                    }
                }
                Ok(())
            })
            .map_err(HostError::InvalidInput)
    }

    /// Probe (`None`), register (`Some(true)`) or remove (`Some(false)`) the
    /// bundled command, reporting a `cli_status` result.
    async fn cli_registration(&self, action: Option<bool>) -> Result<(), HostError> {
        let result = self
            .app
            .background_executor()
            .spawn(async move {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| error.to_string())?;
                let path = runtime.block_on(crate::cli_registration::login_shell_path());
                let installer = crate::cli_registration::CliInstaller::for_app(path);
                match action {
                    None => Ok(installer.status()),
                    Some(true) => installer.install().map_err(|error| format!("{error:#}")),
                    Some(false) => installer.remove().map_err(|error| format!("{error:#}")),
                }
            })
            .await;
        self.native_result(
            shell::cli_registration::CLI_STATUS,
            &shell::cli_registration::CliStatusResult { action, result },
        );
        Ok(())
    }

    /// Dry-run, or install the agent skill and then dry-run it so the
    /// report shows the state the install left, reporting a `skill_report`.
    async fn skill_install(&self, dry_run: bool) -> Result<(), HostError> {
        let result = self
            .app
            .background_executor()
            .spawn(async move {
                if !dry_run {
                    super::agent_status::run_skill_install(false)?;
                }
                super::agent_status::run_skill_install(true)
            })
            .await;
        self.native_result(
            shell::agent_status::SKILL_REPORT,
            &shell::agent_status::SkillReportResult {
                install: !dry_run,
                result,
            },
        );
        Ok(())
    }

    fn require_updates() -> Result<(), HostError> {
        if crate::updater::enabled() {
            Ok(())
        } else {
            Err(HostError::Unsupported)
        }
    }

    async fn download_update(&self) -> Result<(), HostError> {
        Self::require_updates()?;
        let Some(release) = self.process.updates.borrow().release.clone() else {
            return Err(HostError::InvalidInput("no release to download".into()));
        };
        if self.process.updates.borrow().downloading {
            return Err(HostError::InvalidInput(
                "download already in progress".into(),
            ));
        }
        let (progress, mut reports) = mpsc::unbounded();
        let (sender, receiver) = futures::channel::oneshot::channel();
        let staging = release.clone();
        crate::external_io::spawn(async move {
            let result = crate::updater::download_and_stage(&staging, move |downloaded, total| {
                let _ = progress.unbounded_send((downloaded, total));
            })
            .await;
            let _ = sender.send(result);
        })
        .map_err(HostError::Io)?;
        self.process.updates.borrow_mut().downloading = true;
        use futures::StreamExt as _;
        while let Some((downloaded, total)) = reports.next().await {
            self.update_status(UpdaterEvent::DownloadProgress { downloaded, total });
        }
        let result = receiver
            .await
            .unwrap_or_else(|_| Err("The download stopped.".into()));
        self.process.updates.borrow_mut().downloading = false;
        let outcome = result.map(|path| {
            self.process.updates.borrow_mut().staged = Some((release.version.clone(), path));
        });
        self.update_status(UpdaterEvent::Downloaded(outcome));
        Ok(())
    }

    /// A Mac can swap the bundle under a live server. Windows waits for
    /// the server to release its running executable first.
    async fn install_update(&self) -> Result<(), HostError> {
        Self::require_updates()?;
        let Some((version, package)) = self.process.updates.borrow().staged.clone() else {
            return Err(HostError::InvalidInput("no downloaded update".into()));
        };
        let writes = self.app.update(crate::windowing::flush_writes_for_quit);
        #[cfg(windows)]
        let broker = self.process.broker.clone();
        let (sender, receiver) = futures::channel::oneshot::channel();
        let installing = version.clone();
        crate::external_io::spawn(async move {
            let result = crate::updater::prepare_install(
                writes,
                async {
                    #[cfg(windows)]
                    broker
                        .shutdown(super::services::QuitScope::ForUpdate)
                        .await?;
                    Ok(())
                },
                || crate::updater::install_and_restart(&package, &installing),
            )
            .await;
            let _ = sender.send(result);
        })
        .map_err(HostError::Io)?;
        match receiver
            .await
            .unwrap_or_else(|_| Err("The install stopped.".into()))
        {
            Ok(()) => self.app.update(crate::windowing::finish_quit),
            Err(message) => {
                #[cfg(windows)]
                self.process.broker.resume();
                self.update_status(UpdaterEvent::InstallFailed { version, message });
            }
        }
        Ok(())
    }

    async fn export_diagnostics(&self, runtime_summary: String) -> Result<(), HostError> {
        let directory = directories::UserDirs::new()
            .and_then(|directories| directories.download_dir().map(std::path::Path::to_path_buf))
            .unwrap_or_else(std::env::temp_dir);
        let suggested = crate::runtime_diagnostics::diagnostics_bundle_default_name();
        let chosen = self
            .app
            .update(|cx| cx.prompt_for_new_path(&directory, Some(&suggested)));
        let path = match chosen.await {
            Ok(Ok(Some(path))) => path,
            Ok(Ok(None)) | Err(_) => return Err(HostError::Cancelled),
            Ok(Err(error)) => return Err(HostError::Io(format!("{error:#}"))),
        };
        let export_path = path.clone();
        let runtime_summary = with_host_facts(
            &runtime_summary,
            crate::windowing::window_count(),
            crate::runtime_diagnostics::reported_panic_path().exists(),
        );
        self.app
            .background_executor()
            .spawn(async move {
                crate::runtime_diagnostics::export_diagnostic_bundle(&export_path, &runtime_summary)
            })
            .await
            .map_err(|error| HostError::Io(error.to_string()))?;
        self.app.update(|cx| cx.reveal_path(&path));
        Ok(())
    }

    fn capabilities_for_platform() -> Vec<Capability> {
        let mut capabilities = vec![
            Capability::Pty,
            Capability::Notification,
            Capability::CliInstall,
        ];
        capabilities.extend(super::interaction::DesktopInteraction::capabilities());
        if speech_to_text::SUPPORTED {
            capabilities.push(Capability::Speech);
        }
        if super::capture::ScreenCapture::supported() {
            capabilities.push(Capability::ScreenCapture);
        }
        if crate::host::edge::native::supported() {
            capabilities.push(Capability::EdgeWindow);
        }
        if crate::updater::enabled() {
            capabilities.push(Capability::Update);
        }
        capabilities
    }
}

fn tray_status(attention: AttentionStatus) -> crate::tray::TrayStatus {
    match attention {
        AttentionStatus::Connected => crate::tray::TrayStatus::Connected,
        AttentionStatus::Waiting => crate::tray::TrayStatus::Waiting,
        AttentionStatus::Error => crate::tray::TrayStatus::Error,
    }
}

impl Runtime for DesktopRuntime {
    fn window_status(&self, status: WindowStatus) -> Result<(), HostError> {
        crate::windowing::update_runtime(
            &self.window_id,
            tray_status(status.attention),
            status.task_count,
        );
        crate::windowing::refresh_native_tray();
        Ok(())
    }

    fn accessibility_update(&self, update: accesskit::TreeUpdate) -> Result<(), HostError> {
        self.accessibility.borrow_mut().update(update);
        if self.accessibility_probe_pending.replace(false) {
            // The shell publishes from inside its window's update, so the
            // probe reads the window on the next foreground turn.
            let bridge = self.accessibility.clone();
            let window = self.window;
            let mut app = self.app.clone();
            self.app
                .foreground_executor()
                .spawn(async move {
                    let probe = app.update_window(window, |_, window, _| {
                        bridge.borrow().native_tree_probe(window)
                    });
                    match probe {
                        Ok(Ok(probe)) => tracing::info!(
                            target: "accessibility",
                            platform_roots = probe.platform_roots,
                            root_children = probe.root_children,
                            "native accessibility tree probe passed"
                        ),
                        Ok(Err(error)) => tracing::error!(
                            target: "accessibility",
                            %error,
                            "native accessibility tree probe failed"
                        ),
                        Err(error) => tracing::error!(
                            target: "accessibility",
                            %error,
                            "native accessibility tree probe found no window"
                        ),
                    }
                })
                .detach();
        }
        Ok(())
    }

    fn capabilities(&self) -> Vec<Capability> {
        Self::capabilities_for_platform()
    }

    fn events(&self) -> HostStream<HostEvent> {
        self.events_stream()
    }

    fn lifecycle(&self, action: Lifecycle) -> HostFuture<()> {
        let runtime = self.clone();
        Box::pin(async move { runtime.perform(action).await })
    }

    fn notify(&self, notification: Notification) -> HostFuture<()> {
        let events = self.events.clone();
        let (clicked, mut clicks) = mpsc::unbounded::<String>();
        let route = notification.route.clone();
        super::task_notifications::show(
            super::task_notifications::NativeNotification {
                title: notification.title,
                body: notification.body,
                // The desktop plays the toast sound on Windows only.
                sound: notification.sound && cfg!(target_os = "windows"),
            },
            Box::new(move || {
                let _ = clicked.unbounded_send(route);
            }),
        );
        // A click arrives on a platform thread; it becomes this view's route.
        let app = self.app.clone();
        app.foreground_executor()
            .spawn(async move {
                use futures::StreamExt as _;
                if let Some(route) = clicks.next().await {
                    events.publish(HostEvent::Route(route));
                }
            })
            .detach();
        Box::pin(futures::future::ready(Ok(())))
    }

    /// A developer event: a render failure is recorded at once, the rest
    /// go through the buffered local interaction log.
    fn developer_event(&self, name: &'static str, props: serde_json::Value) {
        match name {
            "error_boundary" => {
                let field = |key: &str| props[key].as_str().unwrap_or_default().to_owned();
                crate::analytics::AnalyticsEvent::ErrorBoundary {
                    label: field("label"),
                    message: field("message"),
                }
                .record_locally();
            }
            _ => crate::ui_events::record(name, props),
        }
    }
}

#[cfg(test)]
mod tests {
    use futures::{FutureExt as _, StreamExt as _};
    use gpui::TestAppContext;

    use super::*;

    #[test]
    fn update_checks_share_one_hourly_deadline_across_focus_and_sleep() {
        let start = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000);
        let mut updates = Updates::default();
        assert!(updates.begin_check(start, false));
        assert!(!updates.begin_check(start, true));
        assert!(!updates.begin_check(start + UPDATE_INTERVAL, false));
        updates.checking = false;
        assert!(!updates.begin_check(start + Duration::from_secs(3599), false));
        assert!(updates.begin_check(start + Duration::from_secs(3600), false));
        updates.checking = false;

        // A long sleep costs one request, even with simultaneous focus and timer events.
        let wake = start + UPDATE_INTERVAL * 8;
        assert!(updates.begin_check(wake, false));
        assert!(!updates.begin_check(wake, false));
        updates.checking = false;
        assert!(!updates.begin_check(wake, false));
        assert!(updates.begin_check(wake + Duration::from_secs(1), true));
        updates.checking = false;
        assert!(!updates.begin_check(wake + UPDATE_INTERVAL, false));
        assert!(updates.begin_check(start, false));
        updates.checking = false;
        assert!(!updates.begin_check(start, false));
    }

    #[test]
    fn update_checks_wait_for_downloads_and_leave_staged_packages_alone() {
        let now = SystemTime::UNIX_EPOCH;
        let mut updates = Updates {
            downloading: true,
            ..Updates::default()
        };
        assert!(!updates.begin_check(now, false));
        updates.downloading = false;
        updates.staged = Some(("1.2.3".into(), "staged".into()));
        assert!(!updates.begin_check(now, false));
        assert!(updates.last_check.is_none());
        updates.staged = None;
        assert!(updates.begin_check(now, false));
    }

    #[test]
    fn update_checks_reach_all_windows_and_offline_retries_keep_the_offer() {
        let broker = BackendBroker::new(super::super::clock::DesktopClock::new(
            std::time::Instant::now(),
        ));
        let process = DesktopProcess::new(broker, LaunchMetrics::disabled());
        let windows = [
            Rc::new(HostEvents::default()),
            Rc::new(HostEvents::default()),
        ];
        let mut streams = windows.each_ref().map(|window| {
            process.attach_window(window);
            window.subscribe()
        });
        let release = UpdateRelease {
            version: "1.2.3".into(),
            release_notes: None,
            download_url: "https://example.com/update".into(),
            signature: "signature".into(),
            disabled: false,
            allow_downgrade: false,
        };
        let now = SystemTime::UNIX_EPOCH;
        assert!(process.updates.borrow_mut().begin_check(now, false));
        process.finish_check(Ok(Some(release.clone())));
        let retry = now + UPDATE_INTERVAL;
        assert!(process.updates.borrow_mut().begin_check(retry, false));
        process.finish_check(Err("offline".into()));
        assert!(!process.updates.borrow_mut().begin_check(retry, false));
        assert_eq!(process.updates.borrow().release.as_ref(), Some(&release));
        assert!(process.updates.borrow_mut().begin_check(retry, true));
        process.finish_check(Ok(None));
        assert!(process.updates.borrow().release.is_none());
        for stream in &mut streams {
            let mut state = shell::updater::UpdaterState::new(true);
            let available = shell::updater::UpdateView::Available(release.clone());
            for expected in [
                available.clone(),
                available,
                shell::updater::UpdateView::Hidden,
            ] {
                let Some(Some(Ok(HostEvent::NativeResult { operation, json }))) =
                    stream.next().now_or_never()
                else {
                    panic!("missing update result");
                };
                assert_eq!(operation, UPDATE_STATUS);
                state.apply(serde_json::from_value(json).unwrap());
                assert_eq!(state.view, expected);
            }
            assert!(stream.next().now_or_never().is_none());
        }
    }

    fn status(phase: &str, message: Option<&str>) -> Option<Result<HostEvent, HostError>> {
        Some(Ok(HostEvent::BackendStatus {
            phase: phase.into(),
            message: message.map(Into::into),
        }))
    }

    #[test]
    fn the_exported_summary_carries_the_desktop_facts() {
        let summary = with_host_facts(r#"{"surfaces":{"pane_count":2}}"#, 3, true);
        let summary: serde_json::Value = serde_json::from_str(&summary).unwrap();
        assert_eq!(summary["host"]["native_window_count"], 3);
        assert_eq!(summary["host"]["crash_report_kept"], true);
        assert_eq!(summary["surfaces"]["pane_count"], 2);
        assert!(with_host_facts("not json", 1, false).contains("native_window_count"));
    }

    /// Supervision runs from launch, and every window projects its state: a
    /// window that subscribes after the backend became ready still sees it,
    /// then every change; a window that closed is no longer told.
    #[gpui::test]
    fn every_window_sees_the_current_backend_phase_and_its_changes(cx: &mut TestAppContext) {
        let broker = BackendBroker::new(super::super::clock::DesktopClock::new(
            std::time::Instant::now(),
        ));
        let process = Rc::new(DesktopProcess::new(
            broker.clone(),
            LaunchMetrics::disabled(),
        ));
        cx.update(|cx| process.follow_backend(cx));
        broker.publish(
            local_api::BackendResponse::default(),
            backend_protocol::BackendPhase::Ready {
                base_url: "http://127.0.0.1:9".into(),
            },
        );
        cx.run_until_parked();

        let window = Rc::new(HostEvents::default());
        process.attach_window(&window);
        let mut events = window.subscribe();
        window.publish(process.backend_status());
        assert_eq!(
            events.next().now_or_never().flatten(),
            status("ready", None)
        );

        let closed = Rc::new(HostEvents::default());
        process.attach_window(&closed);
        drop(closed);
        broker.publish(
            local_api::BackendResponse::default(),
            backend_protocol::BackendPhase::Failed {
                error: "port in use".into(),
            },
        );
        cx.run_until_parked();
        assert_eq!(
            events.next().now_or_never().flatten(),
            status("failed", Some("port in use"))
        );
        assert_eq!(process.windows.borrow().len(), 1);
    }
}
