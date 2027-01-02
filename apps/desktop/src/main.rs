//! GUI entry point. Reproduces the reconstructed startup order: minimal
//! diagnostics and settings, then the native window, then background services.
//! The embedded server boots on its own thread from launch, beside the window;
//! the first window never waits on the DB, the index, or the network.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(test)]
#[path = "../build_support.rs"]
mod build_support;

mod analytics;
mod cli_registration;
mod composer_io;
mod dictation;
mod external_io;
mod host;
mod http_client;
mod native_menu;
mod runtime_diagnostics;
mod single_instance;
mod tray;
mod ui_events;
mod updater;
mod window_state;
mod windowing;

use std::{ffi::OsString, path::PathBuf, sync::Arc};

use clap::Parser as _;
use gpui::App;

use crate::host::services::BackendBroker;

/// Names the web client bundle the embedded server serves.
const WEB_BUNDLE_VARIABLE: &str = "CHRO_WEB_BUNDLE";

/// The web client bundle shipped with the build at `executable`: in
/// `Contents/Resources/bundle-resources/web` when the executable runs from a
/// macOS app's `Contents/MacOS`, in `web` beside the executable otherwise
/// (Windows and Linux packages, and a build run straight from `target/`).
/// A directory without its `build.json` is not a bundle.
fn shipped_web_bundle(executable: &std::path::Path) -> Option<PathBuf> {
    let directory = executable.parent()?;
    let contents = directory
        .parent()
        .filter(|contents| directory.ends_with("MacOS") && contents.ends_with("Contents"));
    let bundle = match contents {
        Some(contents) => contents
            .join("Resources")
            .join("bundle-resources")
            .join("web"),
        None => directory.join("web"),
    };
    bundle.join("build.json").is_file().then_some(bundle)
}

fn main() {
    let process_started = std::time::Instant::now();
    ::shell::product::set_version(env!("CARGO_PKG_VERSION"));
    syntax_tables::ensure_linked();
    if speech_to_text::worker::run_if_requested(updater::native_pack_config) {
        return;
    }
    // The embedded server, in this process or the re-executed one, serves the
    // web client from the bundle this build ships unless one is named. Set
    // before any thread or runtime starts.
    if std::env::var_os(WEB_BUNDLE_VARIABLE).is_none() {
        if let Some(bundle) = std::env::current_exe()
            .ok()
            .and_then(|executable| shipped_web_bundle(&executable))
        {
            std::env::set_var(WEB_BUNDLE_VARIABLE, bundle);
        }
    }
    // Every role and every session it spawns inherits this; set before any
    // thread starts.
    chro_server::repair_temp_dir();
    // Before any role of this binary opens a file, a socket or a child
    // process: the desktop process hits the macOS default of 256 descriptors
    // long before the workspace runs out of anything else.
    let open_file_limit = chro_server::raise_fd_limit();
    match backend_client::process::run_sidecar_watchdog_from_args() {
        Ok(true) => return,
        Ok(false) => {}
        Err(error) => {
            eprintln!("Chro sidecar watchdog failed: {error:#}");
            std::process::exit(2);
        }
    }
    match run_embedded_server_from_args() {
        Ok(true) => return,
        Ok(false) => {}
        Err(error) => {
            eprintln!("Chro embedded backend failed: {error:#}");
            std::process::exit(4);
        }
    }
    #[cfg(target_os = "windows")]
    match updater::run_windows_installer_helper_from_args() {
        Ok(true) => return,
        Ok(false) => {}
        Err(error) => {
            eprintln!("Chro update helper failed: {error}");
            std::process::exit(3);
        }
    }
    #[cfg(windows)]
    unsafe {
        if let Err(error) = windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(
            windows::core::w!("com.chro-ai.desktop"),
        ) {
            eprintln!("Chro application identity registration failed: {error}");
        }
    }
    let process_args = std::env::args_os().collect::<Vec<_>>();
    match data_dir_override_from_args(
        process_args.clone(),
        std::env::current_dir().ok().as_deref(),
    ) {
        Ok(Some(path)) => {
            let _ = settings::set_app_data_dir_override(path);
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!("Chro: {error}");
            std::process::exit(2);
        }
    }
    if process_args
        .get(1)
        .is_some_and(|arg| arg == settings::BACKEND_LOGIN_ARG)
    {
        if let Err(error) = host::services::start_at_login() {
            eprintln!("Chro backend login failed: {error:#}");
            std::process::exit(4);
        }
        return;
    }
    let _single_instance = match single_instance::claim_or_forward(&process_args) {
        Ok(single_instance::Claim::Primary(guard)) => Some(guard),
        Ok(single_instance::Claim::Forwarded) => return,
        Ok(single_instance::Claim::Disabled) => None,
        Err(error) => {
            eprintln!("Chro single-instance coordination failed: {error:#}");
            // Starting another full instance after an indeterminate lock
            // failure can point two sidecars at the same SQLite database.
            // Coordination is fail-closed unless explicitly disabled.
            single_instance::show_handoff_failure();
            std::process::exit(1);
        }
    };
    ::shell::deep_link::enqueue_urls(::shell::deep_link::urls_from_args(process_args));

    // Phase 0 — process init: logging + a panic hook. Nothing heavy.
    runtime_diagnostics::init_tracing(open_file_limit);
    if let Err(error) = settings::migrate_legacy_server_data() {
        tracing::warn!(%error, "legacy data migration failed");
    }
    updater::cleanup_stale_artifacts();
    runtime_diagnostics::install_panic_hook();
    analytics::init_local_sink();
    let previous_panic_report = runtime_diagnostics::take_previous_panic_report();

    let metrics = host::perf_reports::launch_metrics(process_started);
    metrics.mark("process_start_ms");
    // Start local supervision alongside GPUI. Only remote endpoints need the platform keychain.
    // One clock for the process: shared UI and every window's service drivers
    // read ticks from the same origin, the moment the process started.
    let process_clock = host::clock::DesktopClock::new(process_started);
    let backend_broker = BackendBroker::new(process_clock.clone());
    let backend_settings = settings::BackendSettings::load();
    let remote = match &backend_settings {
        Ok(preferences) => {
            if let Err(error) = host::services::backend::sync_login(preferences) {
                tracing::warn!(%error, "failed to sync backend login item");
            }
            match &preferences.endpoint {
                settings::BackendEndpointConfig::Local => {
                    backend_broker
                        .start_supervision(metrics.clone(), backend_client::Endpoint::Local);
                    None
                }
                settings::BackendEndpointConfig::Remote { url } => Some(url.clone()),
            }
        }
        Err(error) => {
            backend_broker.fail(format!("Cannot read backend settings: {error}"));
            None
        }
    };

    let origin_broker = backend_broker.clone();
    let http_client = http_client::GpuiHttpClient::new(Box::new(move || {
        origin_broker.backend_response().base_url
    }))
    .unwrap_or_else(|error| panic!("initialize GPUI HTTP client: {error:#}"));

    let application = desktop_application()
        .with_assets(::shell::icons::Icons)
        .with_http_client(Arc::new(http_client));
    application.on_open_urls(::shell::deep_link::enqueue_urls);
    application.on_reopen(move |cx| {
        ::shell::activation::app(cx);
        if windowing::focus_first_window(cx) {
            return;
        }
        if let Err(error) = windowing::reopen_primary_window(cx) {
            tracing::error!(%error, "failed to reopen primary window");
        }
    });
    application.run(move |cx: &mut App| {
        metrics.mark("gpui_app_created_ms");
        if let Some(url) = remote {
            let credential = cx.read_credentials(&settings::backend_token_key(&url));
            let broker = backend_broker.clone();
            let launch = metrics.clone();
            cx.spawn(async move |_| {
                match credential.await.and_then(settings::read_backend_token) {
                    Ok(token) => broker
                        .start_supervision(launch, backend_client::Endpoint::Remote { url, token }),
                    Err(error) => broker.fail(format!("Cannot read backend credential: {error}")),
                }
            })
            .detach();
        }
        #[cfg(target_os = "macos")]
        cx.register_url_scheme("chro").detach();
        if let Err(error) = cx
            .text_system()
            .add_fonts(editor_view::native::bundled_text_fonts())
        {
            tracing::warn!(%error, "failed to register bundled Inter UI fonts");
        }
        // Shared UI reads the process clock, or a parity capture's frozen one.
        let shell_clock: std::rc::Rc<dyn ui_core::host::Clock> =
            std::rc::Rc::new(process_clock.clone());
        #[cfg(feature = "parity-probe")]
        let parity = host::parity::ClientConfig::load(&settings::app_data_dir());
        #[cfg(feature = "parity-probe")]
        let shell_clock = match &parity {
            Some(config) => {
                // A capture never takes the foreground (see host::parity).
                ::shell::activation::suppress();
                config.frozen_clock(shell_clock)
            }
            None => shell_clock,
        };
        ::shell::init(
            shell_clock.clone(),
            settings::AppSettings::load_minimal().appearance.theme,
            cx,
        );
        native_menu::init(cx);
        let quit_broker = backend_broker.clone();
        cx.on_app_quit(move |cx| {
            ui_events::flush();
            windowing::on_app_quit(cx, quit_broker.clone())
        })
        .detach();
        cx.set_menus(native_menu::menus());

        // The process's host adapters, shared by every window's host view.
        let broker_for_transport = backend_broker.clone();
        let process = std::rc::Rc::new(host::runtime::DesktopProcess::new(
            backend_broker.clone(),
            metrics.clone(),
        ));
        process.follow_backend(cx);
        host::DesktopServices::install(
            std::rc::Rc::new(host::DesktopServices {
                process: process.clone(),
                storage: host::storage::DesktopStorage::shared(),
                clock: shell_clock,
                terminals: std::rc::Rc::new(host::terminals::DesktopTerminals::new(|| {
                    std::time::Duration::from_millis(
                        settings::AppSettings::load_minimal()
                            .shell
                            .capture_timeout_ms
                            .max(1),
                    )
                })),
                media: std::rc::Rc::new(host::media::DesktopMedia::new(dictation::engine())),
                transport: std::rc::Rc::new(
                    host::foreground_transport::ForegroundTransport::start(move || {
                        broker_for_transport.backend_response().base_url
                    }),
                ),
            }),
            cx,
        );
        host::services::backend::install_backend(cx, backend_settings.unwrap_or_default());
        host::services::dictation::install_dictation(cx);
        // Phase 1 — first window. macOS overlays its traffic lights; other
        // platforms retain the native caption buttons and drag region.
        let initial_window_bounds = window_state::initial_window_bounds(cx);
        #[cfg(feature = "parity-probe")]
        let initial_window_bounds = match &parity {
            Some(config) => config.window_bounds(initial_window_bounds),
            None => initial_window_bounds,
        };
        let window = windowing::open_shell_window(
            windowing::ShellWindow {
                id: "primary".into(),
                bounds: initial_window_bounds,
                workspace_path: None,
                route_path: None,
                previous_panic_report: previous_panic_report.clone(),
            },
            cx,
        )
        .expect("open window");
        #[cfg(feature = "parity-probe")]
        if let Some(config) = parity {
            let _ = window.update(cx, |_, window, _| host::parity::show_in_background(window));
            host::parity::start(config, settings::app_data_dir(), window, cx);
        }
        let first_frame_metrics = metrics.clone();
        let _ = window.update(cx, |_shell, window, _cx| {
            window.on_next_frame(move |_window, _cx| {
                first_frame_metrics.mark("first_window_visible_ms");
            });
            ::shell::activation::window(window);
        });

        if let Err(error) = tray::install(windowing::initial_tray_snapshot()) {
            tracing::warn!(%error, "failed to install system tray");
        }
        // Reuse the activation poll so even a still-focused window catches
        // up on the first tick after sleep, without another wakeup timer.
        let updates = process.clone();
        cx.spawn(async move |cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
            let _profile = ::shell::metrics::idle::scope("activation.poll");
            // The task is dropped with the app, so the loop ends with it.
            cx.update(|cx| {
                updates.check_updates(false, cx);
                windowing::sync_running_turns(updates.broker.running_turns(), cx);
                let tray_reopen = tray::apply_actions(cx);
                let window_count = windowing::window_count();
                let no_windows = window_count == 0;
                // A second launch with windows open focuses the first one.
                if !no_windows && single_instance::take_activation_request() {
                    windowing::focus_first_window(cx);
                }
                let activation = no_windows
                    && (::shell::deep_link::has_pending_urls()
                        || single_instance::take_activation_request());
                if ::shell::workspace_shell::activation_needs_window(
                    window_count,
                    tray_reopen,
                    activation,
                    false,
                ) {
                    if let Err(error) = windowing::reopen_primary_window(cx) {
                        tracing::error!(%error, "failed to reopen workspace window");
                    }
                }
            });
        })
        .detach();
        #[cfg(debug_assertions)]
        if let Some(delay_ms) = std::env::var("CHRO_E2E_TRAY_EXIT_AFTER_MS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
        {
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(delay_ms))
                    .await;
                cx.update(|_| tray::enqueue_e2e_action(tray::TrayAction::Exit));
            })
            .detach();
        }

        // Phase 2 — start background services now the shell is visible.
        windowing::start_window_services(window, cx);
        process.check_updates(false, cx);

        // Deterministic native-window E2E hook. It exercises the same typed
        // action and registry as the desktop bridge while remaining inert in
        // normal runs.
        if let Some(workspace_path) = std::env::var_os("CHRO_E2E_SECONDARY_WORKSPACE")
            .filter(|path| !path.is_empty())
            .and_then(|path| path.into_string().ok())
        {
            let route_path = std::env::var("CHRO_E2E_SECONDARY_ROUTE").ok();
            let refocus_existing =
                host::perf_reports::env_flag_enabled("CHRO_E2E_REFOCUS_SECONDARY_WORKSPACE");
            let _ = window.update(cx, |shell, _window, cx| {
                let request = ::shell::workspace_shell::OpenProjectWindow {
                    workspace_path,
                    route_path,
                    reuse_current_window: Some(false),
                };
                shell.request_project_window(&request, cx);
                if refocus_existing {
                    // First call creates the secondary workspace window. The
                    // second exercises the pinned focus-existing path, which
                    // must flush and close this still-empty source window.
                    shell.request_project_window(&request, cx);
                }
            });
            if let Some(report_path) = std::env::var_os("CHRO_E2E_WINDOW_REPORT").map(PathBuf::from)
            {
                let report = serde_json::json!({
                    "schema_version": 1,
                    "native_window_count": windowing::window_count(),
                    "refocused_existing_workspace": refocus_existing,
                });
                if let Err(error) = std::fs::write(&report_path, report.to_string()) {
                    tracing::warn!(
                        %error,
                        path = %report_path.display(),
                        "failed to write multi-window E2E report"
                    );
                }
            }
        }

        ::shell::activation::app(cx);

        // Deterministic E2E hook for the Screen Recording drag-and-drop guide.
        // Inert in normal runs.
        #[cfg(target_os = "macos")]
        if host::perf_reports::env_flag_enabled("CHRO_E2E_PRIVACY_GUIDE") {
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let _ = cx.update(|cx| {
                    host::privacy_guide::open(host::privacy_guide::PrivacyPane::ScreenRecording, cx)
                });
            })
            .detach();
        }
    });
}

/// Dispatch the current executable into its headless backend mode before any
/// GPUI or single-instance state is initialized. This is what makes a plain
/// `cargo run` self-contained while preserving process isolation.
fn run_embedded_server_from_args() -> anyhow::Result<bool> {
    let Some(args) = embedded_server_args(std::env::args_os())? else {
        return Ok(false);
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(chro_server::run(args))?;
    Ok(true)
}

fn embedded_server_args(
    process_args: impl IntoIterator<Item = OsString>,
) -> anyhow::Result<Option<chro_server::args::ServerArgs>> {
    let mut process_args = process_args.into_iter();
    let executable = process_args
        .next()
        .unwrap_or_else(|| OsString::from("chro-gpui"));
    if process_args.next().as_deref()
        != Some(std::ffi::OsStr::new(
            backend_client::process::EMBEDDED_SERVER_ARG,
        ))
    {
        return Ok(None);
    }
    let cli =
        chro_server::args::Cli::try_parse_from(std::iter::once(executable).chain(process_args))?;
    anyhow::ensure!(
        cli.command.is_none(),
        "embedded backend mode accepts server arguments only"
    );
    Ok(Some(cli.server))
}

/// The GPUI application on the platform's display server. On Linux the
/// desktop never starts headless: with no X11 or Wayland display to reach it
/// stops at startup, saying so, rather than running with no window.
fn desktop_application() -> gpui::Application {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        gpui_platform::linux(gpui::WindowingModes::X11 | gpui::WindowingModes::WAYLAND)
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        gpui_platform::application()
    }
}

/// The `--data-dir` profile, as an absolute path: a relative one is taken
/// from `working_directory`, since every part of the app (the server, the
/// speech engine's pack cache) needs the same absolute directory. A relative
/// path with no known working directory is an error.
fn data_dir_override_from_args(
    args: impl IntoIterator<Item = OsString>,
    working_directory: Option<&std::path::Path>,
) -> Result<Option<PathBuf>, String> {
    let mut args = args.into_iter().skip(1);
    let mut path = None;
    while let Some(argument) = args.next() {
        if argument == "--data-dir" {
            path = args
                .next()
                .filter(|value| !value.is_empty())
                .map(PathBuf::from);
            break;
        }
        if let Some(value) = argument
            .to_str()
            .and_then(|argument| argument.strip_prefix("--data-dir="))
            .filter(|value| !value.is_empty())
        {
            path = Some(PathBuf::from(value));
            break;
        }
    }
    match path {
        Some(path) if path.is_relative() => match working_directory {
            Some(directory) => Ok(Some(directory.join(path))),
            None => Err(format!(
                "--data-dir {} is relative and the working directory is unknown; pass an absolute path",
                path.display()
            )),
        },
        path => Ok(path),
    }
}

#[cfg(test)]
mod release_tests {
    /// The changelog bundled with shared UI describes this build.
    #[test]
    fn bundled_changelog_keeps_current_and_imported_releases() {
        ::shell::product::set_version(env!("CARGO_PKG_VERSION"));
        let releases = ::shell::changelog::releases();
        assert_eq!(
            releases.first().map(|release| release.version.as_str()),
            Some(env!("CARGO_PKG_VERSION"))
        );
        for expected in ["0.1.58", "0.1.59", "0.1.61", "0.1.62", "0.1.63"] {
            assert!(
                releases
                    .iter()
                    .any(|release| release.version == expected && !release.notes.is_empty()),
                "missing {expected}"
            );
        }
        assert!(releases
            .iter()
            .any(|release| release.version == env!("CARGO_PKG_VERSION")));
        assert!(::shell::changelog::is_current_version(&format!(
            "v{}",
            env!("CARGO_PKG_VERSION")
        )));
    }
}

#[cfg(test)]
mod startup_tests {
    use super::{data_dir_override_from_args, embedded_server_args, shipped_web_bundle};
    use std::{
        ffi::OsString,
        path::{Path, PathBuf},
    };

    #[test]
    fn the_shipped_web_bundle_is_found_where_each_package_puts_it() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("Chro.app/Contents");
        let executable = app.join("MacOS/chro-gpui");
        let bundle = app.join("Resources/bundle-resources/web");
        std::fs::create_dir_all(&bundle).unwrap();
        assert_eq!(
            shipped_web_bundle(&executable),
            None,
            "a directory without build.json is not a bundle"
        );
        std::fs::write(bundle.join("build.json"), "{}").unwrap();
        assert_eq!(shipped_web_bundle(&executable), Some(bundle));

        let install = root.path().join("chro");
        let executable = install.join("chro-gpui");
        std::fs::create_dir_all(install.join("web")).unwrap();
        assert_eq!(shipped_web_bundle(&executable), None);
        std::fs::write(install.join("web/build.json"), "{}").unwrap();
        assert_eq!(shipped_web_bundle(&executable), Some(install.join("web")));

        // A macOS build run straight from `target/`, outside any app.
        let target = root.path().join("target/aarch64-apple-darwin/preview");
        let executable = target.join("chro-gpui");
        std::fs::create_dir_all(target.join("web")).unwrap();
        std::fs::write(target.join("web/build.json"), "{}").unwrap();
        assert_eq!(shipped_web_bundle(&executable), Some(target.join("web")));
    }

    #[test]
    fn packaged_app_accepts_split_and_joined_isolated_data_directory_arguments() {
        let parse = |args: [&str; 3]| {
            data_dir_override_from_args(args.map(OsString::from), Some(Path::new("/work")))
        };
        let absolute = std::env::temp_dir().join("chro-a");
        let absolute_arg = absolute.to_str().unwrap();
        assert_eq!(
            parse(["chro", "--data-dir", absolute_arg]),
            Ok(Some(absolute.clone()))
        );
        assert_eq!(
            data_dir_override_from_args(
                ["chro", &format!("--data-dir={absolute_arg}")].map(OsString::from),
                None
            ),
            Ok(Some(absolute))
        );
        assert_eq!(parse(["chro", "--data-dir", ""]), Ok(None));
    }

    /// A relative `--data-dir` is resolved against the working directory at
    /// startup: the speech engine's pack cache panicked on a relative one
    /// ("Pack cache must be an absolute path").
    #[test]
    fn a_relative_data_directory_is_resolved_or_rejected() {
        let working = std::env::temp_dir();
        let resolved = data_dir_override_from_args(
            ["chro", "--data-dir", "profiles/parity"].map(OsString::from),
            Some(&working),
        )
        .unwrap()
        .unwrap();
        assert!(resolved.is_absolute());
        assert_eq!(resolved, working.join("profiles/parity"));
        assert_eq!(
            data_dir_override_from_args(
                ["chro", "--data-dir=profile"].map(OsString::from),
                Some(&working)
            ),
            Ok(Some(working.join("profile")))
        );
        let rejected = data_dir_override_from_args(
            ["chro", "--data-dir", "profile"].map(OsString::from),
            None,
        )
        .unwrap_err();
        assert!(
            rejected.contains("--data-dir profile is relative"),
            "{rejected}"
        );
    }

    #[test]
    fn embedded_backend_mode_parses_only_after_the_private_dispatch_flag() {
        assert!(
            embedded_server_args(["chro", "--data-dir", "/tmp/chro"].map(OsString::from))
                .unwrap()
                .is_none()
        );

        let args = embedded_server_args(
            [
                "chro",
                backend_client::process::EMBEDDED_SERVER_ARG,
                "--host",
                "127.0.0.1",
                "--port",
                "4312",
                "--db-path",
                "/tmp/chro/server.db",
                "--no-open",
            ]
            .map(OsString::from),
        )
        .unwrap()
        .unwrap();

        assert_eq!(args.host, "127.0.0.1");
        assert_eq!(args.port, 4312);
        assert_eq!(args.db_path, Some(PathBuf::from("/tmp/chro/server.db")));
        assert!(args.no_open);
    }
}
